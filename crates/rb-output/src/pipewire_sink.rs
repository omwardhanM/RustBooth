use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use libspa::buffer::Data;
use pipewire as pw;
use pw::loop_::Timeout;
use pw::spa::param::ParamType;
use pw::spa::utils::Direction;
use rb_core::{color, Frame, SinkState, TripleConsumer, VideoMode};

use crate::pod::{self, NegotiatedFormat, MAX_BUFFERS};

const PW_NODE_NAME: &str = "rustbooth_virtual_cam";
const PW_NODE_DESCRIPTION: &str = "RustBooth Virtual Camera";

#[derive(Clone)]
struct Pacing {
    streaming: Arc<AtomicBool>,
    period_ns: Arc<AtomicU64>,
    next_due_ns: Arc<AtomicU64>,
    start: Instant,
}

impl Pacing {
    fn new(default_fps: u32) -> Self {
        Self {
            streaming: Arc::new(AtomicBool::new(false)),
            period_ns: Arc::new(AtomicU64::new(1_000_000_000 / default_fps.max(1) as u64)),
            next_due_ns: Arc::new(AtomicU64::new(0)),
            start: Instant::now(),
        }
    }

    fn now_ns(&self) -> u64 {
        self.start.elapsed().as_nanos() as u64
    }
}

struct StreamStateData {
    pacing: Pacing,
    negotiated: Option<NegotiatedFormat>,
    seq: u64,
    consumer: TripleConsumer<Frame>,
    has_frame: bool,
    converted_cache: Vec<u8>,
    cache_neg: Option<NegotiatedFormat>,
    cache_has_frame: bool,
    last_state: Option<SinkState>,
    status: Arc<Mutex<SinkState>>,
    frames_out: Arc<AtomicU64>,
}

/// PipeWire virtual camera output node (`media.class = Video/Source`, `media.role = Camera`).
pub struct PipeWireSink {
    quit_tx: Option<pw::channel::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    active: Arc<AtomicBool>,
    status: Arc<Mutex<SinkState>>,
    frames_out: Arc<AtomicU64>,
}

impl PipeWireSink {
    pub fn start(mode: VideoMode, consumer: TripleConsumer<Frame>) -> Result<Self, String> {
        let status = Arc::new(Mutex::new(SinkState::WaitingForConsumer));
        let frames_out = Arc::new(AtomicU64::new(0));
        let active = Arc::new(AtomicBool::new(false));
        let (quit_tx, quit_rx) = pw::channel::channel::<()>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

        let status_bg = Arc::clone(&status);
        let frames_bg = Arc::clone(&frames_out);
        let active_bg = Arc::clone(&active);

        let thread = thread::Builder::new()
            .name("rb-pw-out".into())
            .spawn(move || {
                if let Err(err) = run_pipewire_loop(
                    mode,
                    consumer,
                    quit_rx,
                    active_bg,
                    Arc::clone(&status_bg),
                    frames_bg,
                    &ready_tx,
                ) {
                    tracing::error!("PipeWire virtual camera failed: {err}");
                    set_status(&status_bg, SinkState::Error(err.clone()));
                    let _ = ready_tx.send(Err(err));
                }
            })
            .map_err(|e| format!("failed to spawn PipeWire thread: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                quit_tx: Some(quit_tx),
                thread: Some(thread),
                active,
                status,
                frames_out,
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(e) => {
                let _ = quit_tx.send(());
                let _ = thread.join();
                Err(format!("PipeWire startup timed out: {e}"))
            }
        }
    }

    pub fn active_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.active)
    }

    pub fn frames_out(&self) -> u64 {
        self.frames_out.load(Ordering::Relaxed)
    }

    pub fn state(&self) -> SinkState {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|_| SinkState::Error("status lock poisoned".into()))
    }

    pub fn stop(&mut self) {
        self.active.store(false, Ordering::Release);
        if let Some(tx) = self.quit_tx.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        set_status(&self.status, SinkState::Stopped);
    }
}

impl Drop for PipeWireSink {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_pipewire_loop(
    mode: VideoMode,
    consumer: TripleConsumer<Frame>,
    quit_rx: pw::channel::Receiver<()>,
    active: Arc<AtomicBool>,
    status: Arc<Mutex<SinkState>>,
    frames_out: Arc<AtomicU64>,
    ready_tx: &std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|e| format!("MainLoop creation failed: {e}"))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|e| format!("Context creation failed: {e}"))?;
    let core = context
        .connect_rc(None)
        .map_err(|e| format!("PipeWire daemon connect failed: {e}"))?;

    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Camera",
        *pw::keys::MEDIA_CLASS => "Video/Source",
        *pw::keys::NODE_NAME => PW_NODE_NAME,
        *pw::keys::NODE_DESCRIPTION => PW_NODE_DESCRIPTION,
        *pw::keys::NODE_NICK => "RustBooth",
    };

    let stream = pw::stream::StreamRc::new(core, PW_NODE_NAME, props)
        .map_err(|e| format!("Stream creation failed: {e}"))?;

    let pacing = Pacing {
        streaming: active,
        ..Pacing::new(mode.fps_num.max(1))
    };
    let user_data = StreamStateData {
        pacing: pacing.clone(),
        negotiated: None,
        seq: 0,
        consumer,
        has_frame: false,
        converted_cache: Vec::new(),
        cache_neg: None,
        cache_has_frame: false,
        last_state: None,
        status,
        frames_out,
    };

    let _listener = stream
        .add_local_listener_with_user_data(user_data)
        .state_changed(|stream, data, _old, new| {
            on_state_changed(stream, data, new);
        })
        .param_changed(|stream, data, id, param| {
            on_param_changed(stream, data, id, param);
        })
        .process(|stream, data| {
            on_process(stream, data);
        })
        .register()
        .map_err(|e| format!("Stream listener registration failed: {e}"))?;

    let param_blobs = pod::advertised_param_blobs(mode.width, mode.height, mode.fps_num.max(1));
    let mut pod_ptrs: Vec<*const pw::spa::sys::spa_pod> = param_blobs
        .iter()
        .map(|b| b.as_ptr() as *const pw::spa::sys::spa_pod)
        .collect();

    // SAFETY: `pod_ptrs` point to valid serialized SPA PODs in `param_blobs`, which outlive this call.
    // `DRIVER`: RustBooth paces the video graph via its monotonic loop.
    // `MAP_BUFFERS`: required by Chromium/WebRTC consumers to map buffers cleanly.
    // `RT_PROCESS`: keeps PipeWire >= 1.2 on synchronous data-loop scheduling so
    // Chromium consumers do not hit async driver crash/retry loops.
    let rc = unsafe {
        pw::sys::pw_stream_connect(
            stream.as_raw_ptr(),
            Direction::Output.as_raw(),
            pw::constants::ID_ANY,
            (pw::stream::StreamFlags::DRIVER
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS)
                .bits(),
            pod_ptrs.as_mut_ptr(),
            pod_ptrs.len() as u32,
        )
    };
    if rc < 0 {
        return Err(format!("pw_stream_connect failed with code {rc}"));
    }

    let quit_flag = Arc::new(AtomicBool::new(false));
    let quit_cb = Arc::clone(&quit_flag);
    let _quit_source = quit_rx.attach(mainloop.loop_(), move |_| {
        quit_cb.store(true, Ordering::Release);
    });

    tracing::info!(
        "PipeWire virtual camera registered: {} ({})",
        PW_NODE_DESCRIPTION,
        PW_NODE_NAME
    );
    let _ = ready_tx.send(Ok(()));

    // Zero wakeups when idle (`Timeout::Infinite`); paced at exact negotiated fps while streaming.
    let loop_ = mainloop.loop_();
    while !quit_flag.load(Ordering::Acquire) {
        if pacing.streaming.load(Ordering::Acquire) {
            let now = pacing.now_ns();
            let next = pacing.next_due_ns.load(Ordering::Acquire);
            if now >= next {
                let period = pacing.period_ns.load(Ordering::Acquire).max(1_000_000);
                let missed = (now - next) / period;
                pacing
                    .next_due_ns
                    .store(next + (missed + 1) * period, Ordering::Release);
                let _ = stream.trigger_process();
            }
            let remaining_ns = pacing
                .next_due_ns
                .load(Ordering::Acquire)
                .saturating_sub(pacing.now_ns());
            let wait_ms = remaining_ns.div_ceil(1_000_000).clamp(1, 100);
            let _ = loop_.iterate(Timeout::Finite(Duration::from_millis(wait_ms)));
        } else {
            let _ = loop_.iterate(Timeout::Infinite);
        }
    }

    drop(_quit_source);
    Ok(())
}

fn on_state_changed(
    stream: &pw::stream::Stream,
    data: &mut StreamStateData,
    new: pw::stream::StreamState,
) {
    let next = match new {
        pw::stream::StreamState::Unconnected | pw::stream::StreamState::Connecting => {
            data.pacing.streaming.store(false, Ordering::Release);
            data.seq = 0;
            data.has_frame = false;
            data.cache_has_frame = false;
            let _ = data.consumer.take_latest();
            SinkState::WaitingForConsumer
        }
        pw::stream::StreamState::Paused => {
            data.pacing.streaming.store(false, Ordering::Release);
            data.seq = 0;
            data.has_frame = false;
            data.cache_has_frame = false;
            let _ = data.consumer.take_latest();
            SinkState::Paused
        }
        pw::stream::StreamState::Streaming => {
            let driving = stream.is_driving();
            data.pacing
                .next_due_ns
                .store(data.pacing.now_ns(), Ordering::Release);
            data.pacing.streaming.store(driving, Ordering::Release);
            let detail = match data.negotiated {
                Some(n) => format!("{}x{}@{} {}", n.width, n.height, n.fps_num, n.format),
                None => "active".into(),
            };
            SinkState::Streaming { detail }
        }
        pw::stream::StreamState::Error(msg) => {
            data.pacing.streaming.store(false, Ordering::Release);
            data.seq = 0;
            data.has_frame = false;
            data.cache_has_frame = false;
            let _ = data.consumer.take_latest();
            tracing::warn!("PipeWire stream error: {msg}");
            SinkState::Error(msg)
        }
    };

    if data.last_state.as_ref() != Some(&next) {
        if let SinkState::Streaming { ref detail } = next {
            tracing::info!(
                "PipeWire virtual camera streaming ({detail}, driving={})",
                data.pacing.streaming.load(Ordering::Acquire)
            );
        }
        set_status(&data.status, next.clone());
        data.last_state = Some(next);
    }
}

fn on_param_changed(
    stream: &pw::stream::Stream,
    data: &mut StreamStateData,
    id: u32,
    param: Option<&pw::spa::pod::Pod>,
) {
    if id != ParamType::Format.as_raw() {
        return;
    }
    let Some(param) = param else {
        return;
    };
    let Some(neg) = pod::parse_negotiated(param) else {
        return;
    };

    tracing::info!(
        "PipeWire negotiated format: {}x{}@{}/{} {} (stride {})",
        neg.width,
        neg.height,
        neg.fps_num,
        neg.fps_den,
        neg.format,
        neg.stride
    );
    data.pacing
        .period_ns
        .store(neg.period_ns(), Ordering::Release);
    data.negotiated = Some(neg);
    data.cache_neg = None;

    let blobs = [
        pod::buffers_pod(neg.stride, neg.height, MAX_BUFFERS),
        pod::meta_header_pod(),
    ];
    let mut ptrs: Vec<*const pw::spa::sys::spa_pod> = blobs
        .iter()
        .map(|b| b.as_ptr() as *const pw::spa::sys::spa_pod)
        .collect();
    // SAFETY: `ptrs` borrow valid serialized POD blobs that outlive the call.
    unsafe {
        let _ = pw::sys::pw_stream_update_params(
            stream.as_raw_ptr(),
            ptrs.as_mut_ptr(),
            ptrs.len() as u32,
        );
    }
}

fn on_process(stream: &pw::stream::Stream, data: &mut StreamStateData) {
    // SAFETY: called on the PipeWire main-loop thread while `stream` is valid.
    let buf = unsafe { pw::sys::pw_stream_dequeue_buffer(stream.as_raw_ptr()) };
    if buf.is_null() {
        return;
    }

    // SAFETY: `buf` is owned by the stream until queued back at the end of this function.
    unsafe {
        fill_buffer(data, buf);
        pw::sys::pw_stream_queue_buffer(stream.as_raw_ptr(), buf);
    }
}

unsafe fn fill_buffer(data: &mut StreamStateData, buf: *mut pw::sys::pw_buffer) {
    let sbuf = (*buf).buffer;
    if sbuf.is_null() || (*sbuf).n_datas == 0 || (*sbuf).datas.is_null() {
        return;
    }
    let raw_chunk = (*(*sbuf).datas).chunk;
    let Some(neg) = data.negotiated else {
        if !raw_chunk.is_null() {
            (*raw_chunk).size = 0;
        }
        return;
    };

    let stride = neg.stride as usize;
    let frame_bytes = stride.saturating_mul(neg.height as usize);
    let datas =
        std::slice::from_raw_parts_mut((*sbuf).datas as *mut Data, (*sbuf).n_datas as usize);
    let Some(plane) = datas[0].data() else {
        if !raw_chunk.is_null() {
            (*raw_chunk).size = 0;
        }
        return;
    };
    if plane.len() < frame_bytes {
        if !raw_chunk.is_null() {
            (*raw_chunk).size = 0;
        }
        return;
    }

    let seq = data.seq;
    data.seq = data.seq.wrapping_add(1);
    let pts = data.pacing.now_ns();
    write_header_meta(sbuf, seq, pts);

    let has_new = data.consumer.take_latest().is_some();
    if has_new {
        data.has_frame = true;
    }

    let cache_stale = data.cache_neg != Some(neg)
        || data.converted_cache.len() != frame_bytes
        || data.cache_has_frame != data.has_frame;
    if has_new || cache_stale {
        if data.converted_cache.len() != frame_bytes {
            data.converted_cache.resize(frame_bytes, 0);
        }
        if data.has_frame {
            color::convert_rgba_frame(
                data.consumer.current(),
                neg.format,
                neg.width,
                neg.height,
                &mut data.converted_cache,
                stride,
            );
        } else {
            color::fill_black(neg.format, &mut data.converted_cache, stride, neg.height);
        }
        data.cache_neg = Some(neg);
        data.cache_has_frame = data.has_frame;
    }

    plane[..frame_bytes].copy_from_slice(&data.converted_cache);

    if !raw_chunk.is_null() {
        (*raw_chunk).offset = 0;
        (*raw_chunk).stride = neg.stride as i32;
        (*raw_chunk).size = frame_bytes as u32;
        (*raw_chunk).flags = 0;
    }

    data.frames_out.fetch_add(1, Ordering::Relaxed);
}

unsafe fn write_header_meta(sbuf: *mut pw::spa::sys::spa_buffer, seq: u64, pts: u64) {
    if (*sbuf).n_metas == 0 || (*sbuf).metas.is_null() {
        return;
    }
    let min_size = std::mem::size_of::<pw::spa::sys::spa_meta_header>() as u32;
    let metas = std::slice::from_raw_parts((*sbuf).metas, (*sbuf).n_metas as usize);
    for m in metas {
        if m.type_ == pw::spa::sys::SPA_META_Header && !m.data.is_null() && m.size >= min_size {
            let hdr = m.data as *mut pw::spa::sys::spa_meta_header;
            (*hdr).flags = 0;
            (*hdr).offset = 0;
            (*hdr).pts = pts as i64;
            (*hdr).dts_offset = 0;
            (*hdr).seq = seq;
            return;
        }
    }
}

fn set_status(status: &Arc<Mutex<SinkState>>, next: SinkState) {
    if let Ok(mut s) = status.lock() {
        *s = next;
    }
}
