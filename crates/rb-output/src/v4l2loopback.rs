use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rb_core::v4l2_sys::{
    cstr_trim, sort_video_device_names, V4l2Capability, V4l2Format, V4L2_BUF_TYPE_VIDEO_OUTPUT,
    V4L2_CAP_VIDEO_OUTPUT, V4L2_FIELD_NONE, V4L2_PIX_FMT_YUYV, VIDIOC_QUERYCAP, VIDIOC_S_FMT,
};
use rb_core::{color, Frame, PixelFormat, SinkState, TripleConsumer, VideoMode};

/// Searches `/dev/video*` for an available `v4l2loopback` output device.
pub fn detect_loopback_device() -> Option<String> {
    let mut entries: Vec<String> = fs::read_dir("/dev")
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("video"))
        .collect();
    sort_video_device_names(&mut entries);

    for name in entries {
        let path = format!("/dev/{name}");
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        if is_v4l2loopback_output(&file) {
            return Some(path);
        }
    }
    None
}

fn is_v4l2loopback_output(file: &File) -> bool {
    let mut cap: V4l2Capability = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_QUERYCAP, &mut cap) } < 0 {
        return false;
    }
    cstr_trim(&cap.driver) == "v4l2 loopback" && (cap.effective_caps() & V4L2_CAP_VIDEO_OUTPUT != 0)
}

/// Optional pure-Rust `v4l2loopback` writer (`YUY2`) for unmodified Chrome/Electron/Zoom.
pub struct V4l2LoopbackSink {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    status: Arc<Mutex<SinkState>>,
    frames_out: Arc<AtomicU64>,
}

impl V4l2LoopbackSink {
    pub fn start(
        path: String,
        mode: VideoMode,
        mut consumer: TripleConsumer<Frame>,
    ) -> Result<Self, String> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("failed to open {path}: {e}"))?;

        let req_stride = mode.width * 2;
        let req_size = req_stride * mode.height;
        let mut fmt: V4l2Format = unsafe { std::mem::zeroed() };
        fmt.type_ = V4L2_BUF_TYPE_VIDEO_OUTPUT;
        fmt.pix.width = mode.width;
        fmt.pix.height = mode.height;
        fmt.pix.pixelformat = V4L2_PIX_FMT_YUYV;
        fmt.pix.field = V4L2_FIELD_NONE;
        fmt.pix.bytesperline = req_stride;
        fmt.pix.sizeimage = req_size;

        if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_S_FMT, &mut fmt) } < 0 {
            return Err(format!(
                "VIDIOC_S_FMT YUYV failed on {path}: {}",
                std::io::Error::last_os_error()
            ));
        }
        if fmt.pix.pixelformat != V4L2_PIX_FMT_YUYV {
            return Err(format!(
                "{path} rejected YUYV format (returned fourcc 0x{:08x})",
                fmt.pix.pixelformat
            ));
        }

        let actual_w = fmt.pix.width.max(2);
        let actual_h = fmt.pix.height.max(2);
        let stride = (fmt.pix.bytesperline as usize).max((actual_w as usize) * 2);
        let sizeimage = (fmt.pix.sizeimage as usize).max(stride * actual_h as usize);

        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(SinkState::Streaming {
            detail: format!("{path} {actual_w}x{actual_h}@{} YUY2", mode.fps_num),
        }));
        let frames_out = Arc::new(AtomicU64::new(0));

        let stop_bg = Arc::clone(&stop);
        let status_bg = Arc::clone(&status);
        let frames_bg = Arc::clone(&frames_out);

        let thread = thread::Builder::new()
            .name("rb-v4l2-out".into())
            .spawn(move || {
                let period = Duration::from_nanos(
                    mode.fps_den.max(1) as u64 * 1_000_000_000 / mode.fps_num.max(1) as u64,
                );
                let mut yuy2 = vec![0u8; sizeimage];
                color::fill_black(PixelFormat::Yuy2, &mut yuy2, stride, actual_h);
                let mut next_tick = Instant::now();

                while !stop_bg.load(Ordering::Acquire) {
                    if let Some(frame) = consumer.take_latest() {
                        color::convert_rgba_frame(
                            frame,
                            PixelFormat::Yuy2,
                            actual_w,
                            actual_h,
                            &mut yuy2,
                            stride,
                        );
                    }
                    if let Err(err) = file.write_all(&yuy2) {
                        tracing::warn!("v4l2loopback write failed on {path}: {err}");
                        if let Ok(mut s) = status_bg.lock() {
                            *s = SinkState::Error(err.to_string());
                        }
                        break;
                    }
                    frames_bg.fetch_add(1, Ordering::Relaxed);
                    next_tick += period;
                    let now = Instant::now();
                    if next_tick > now {
                        thread::sleep(next_tick - now);
                    } else {
                        next_tick = now;
                    }
                }
            })
            .map_err(|e| format!("failed to spawn v4l2loopback thread: {e}"))?;

        Ok(Self {
            stop,
            thread: Some(thread),
            status,
            frames_out,
        })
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
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Ok(mut s) = self.status.lock() {
            *s = SinkState::Stopped;
        }
    }
}

impl Drop for V4l2LoopbackSink {
    fn drop(&mut self) {
        self.stop();
    }
}
