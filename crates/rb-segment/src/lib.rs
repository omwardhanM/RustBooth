mod preprocess;
mod rvm;

pub use preprocess::LetterboxRect;

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rb_core::{Frame, PixelFormat, TripleConsumer};

use crate::preprocess::Preprocessor;
use crate::rvm::RvmRunner;

const SIG_W: usize = 16;
const SIG_H: usize = 9;
const SIG_LEN: usize = SIG_W * SIG_H;
/// Mean absolute luma difference (`0..=255`) across the 16×9 grid that triggers
/// an immediate zero-lag segmentation wakeup after the active cooldown window.
const MOTION_MAD_THRESHOLD: u32 = 3;

/// Segmentation performance / quality preset persisted in `rustbooth.conf`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PerfMode {
    /// Fastest / lowest CPU (`384×256 ds=0.25`, `10 Hz` active / `3 Hz` still).
    Performance,
    /// Tuned everyday default (`512×256 ds=0.25`, `12 Hz` active / `4 Hz` still).
    #[default]
    Balanced,
    /// Finest semantic backbone (`384×224 ds=0.50`, `15 Hz` active / `6 Hz` still).
    Quality,
}

impl PerfMode {
    pub const ALL: &'static [(PerfMode, &'static str)] = &[
        (Self::Performance, "Performance"),
        (Self::Balanced, "Balanced"),
        (Self::Quality, "Quality"),
    ];

    pub const fn rvm_config(self) -> (usize, usize, f32) {
        match self {
            Self::Performance => (384, 256, 0.25),
            Self::Balanced => (512, 256, 0.25),
            Self::Quality => (384, 224, 0.50),
        }
    }

    pub const fn active_interval(self) -> Duration {
        match self {
            Self::Performance => Duration::from_millis(100), // 10 Hz
            Self::Balanced => Duration::from_millis(83),     // 12 Hz
            Self::Quality => Duration::from_millis(67),      // 15 Hz
        }
    }

    pub const fn still_interval(self) -> Duration {
        match self {
            Self::Performance => Duration::from_millis(333), // 3 Hz
            Self::Balanced => Duration::from_millis(250),    // 4 Hz
            Self::Quality => Duration::from_millis(167),     // 6 Hz
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Performance => "performance",
            Self::Balanced => "balanced",
            Self::Quality => "quality",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Performance => "Performance",
            Self::Balanced => "Balanced",
            Self::Quality => "Quality",
        }
    }

    pub fn from_config_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "performance" | "perf" | "low" => Self::Performance,
            "quality" | "high" => Self::Quality,
            _ => Self::Balanced,
        }
    }
}

/// Lock-free motion & rate gate shared between `rb-capture` and `rb-segment`.
///
/// Prevents `rb-capture` from copying `3.68 MB` frames while RVM is busy or while the
/// scene is static, yet wakes `rb-segment` in `< 1 ms` on the very webcam frame where
/// motion (`MAD >= MOTION_MAD_THRESHOLD`) occurs.
pub struct SegFrameGate {
    epoch: Instant,
    enabled_and_active: AtomicBool,
    busy: AtomicBool,
    force_next: AtomicBool,
    needs_frames: Arc<AtomicBool>,
    next_active_ns: AtomicU64,
    sig_valid: AtomicBool,
    last_sig: [AtomicU8; SIG_LEN],
    frame_ready: AtomicBool,
    ctrl: Arc<(Mutex<SharedControl>, Condvar)>,
}

impl SegFrameGate {
    fn new(needs_frames: Arc<AtomicBool>, ctrl: Arc<(Mutex<SharedControl>, Condvar)>) -> Self {
        Self {
            epoch: Instant::now(),
            enabled_and_active: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            force_next: AtomicBool::new(true),
            needs_frames,
            next_active_ns: AtomicU64::new(0),
            sig_valid: AtomicBool::new(false),
            last_sig: std::array::from_fn(|_| AtomicU8::new(0)),
            frame_ready: AtomicBool::new(false),
            ctrl,
        }
    }

    fn now_ns(&self) -> u64 {
        self.epoch.elapsed().as_nanos().min(u64::MAX as u128) as u64
    }

    /// Evaluates whether `rb-capture` should copy this frame into the segmentation tap.
    /// Called once per webcam frame from `on_clean` (`< 1 µs` when in the still window,
    /// `~2 ns` when disabled, busy, or inside the active cooldown window).
    pub fn evaluate_frame(&self, rgba: &[u8], width: usize, height: usize) -> bool {
        if !self.enabled_and_active.load(Ordering::Acquire) || self.busy.load(Ordering::Acquire) {
            self.needs_frames.store(false, Ordering::Release);
            return false;
        }
        if self.force_next.load(Ordering::Acquire) || !self.sig_valid.load(Ordering::Acquire) {
            self.needs_frames.store(true, Ordering::Release);
            return true;
        }
        let now = self.now_ns();
        if now < self.next_active_ns.load(Ordering::Acquire) {
            self.needs_frames.store(false, Ordering::Release);
            return false;
        }
        let mut sig = [0u8; SIG_LEN];
        compute_luma_sig(rgba, width, height, &mut sig);
        let mut diff_sum = 0u32;
        for (i, &v) in sig.iter().enumerate() {
            diff_sum += v.abs_diff(self.last_sig[i].load(Ordering::Relaxed)) as u32;
        }
        let push = diff_sum >= MOTION_MAD_THRESHOLD * SIG_LEN as u32;
        self.needs_frames.store(push, Ordering::Release);
        push
    }

    /// Called by `rb-capture` immediately after publishing a clean frame to the tap.
    pub fn on_frame_published(&self) {
        self.needs_frames.store(false, Ordering::Release);
        self.force_next.store(false, Ordering::Release);
        self.frame_ready.store(true, Ordering::Release);
        let (lock, cv) = &*self.ctrl;
        if let Ok(_g) = lock.lock() {
            cv.notify_all();
        }
    }

    fn store_sig(&self, sig: &[u8; SIG_LEN]) {
        for (slot, &v) in self.last_sig.iter().zip(sig.iter()) {
            slot.store(v, Ordering::Relaxed);
        }
        self.sig_valid.store(true, Ordering::Release);
    }

    fn clear_sig(&self) {
        self.sig_valid.store(false, Ordering::Release);
        self.force_next.store(true, Ordering::Release);
        self.next_active_ns.store(0, Ordering::Release);
    }

    fn set_enabled_and_active(&self, active: bool) {
        self.enabled_and_active.store(active, Ordering::Release);
        if active {
            self.force_next.store(true, Ordering::Release);
            self.next_active_ns.store(0, Ordering::Release);
        } else {
            self.needs_frames.store(false, Ordering::Release);
            self.frame_ready.store(false, Ordering::Release);
        }
    }
}

fn compute_luma_sig(rgba: &[u8], width: usize, height: usize, out: &mut [u8; SIG_LEN]) {
    if width == 0 || height == 0 || rgba.len() < width * height * 4 {
        out.fill(0);
        return;
    }
    let row_bytes = width * 4;
    for sy in 0..SIG_H {
        let y = (sy * 2 + 1) * height / (SIG_H * 2);
        let row = &rgba[y.min(height - 1) * row_bytes..];
        let base = sy * SIG_W;
        for sx in 0..SIG_W {
            let x = (sx * 2 + 1) * width / (SIG_W * 2);
            let p = x.min(width - 1) * 4;
            out[base + sx] =
                ((row[p] as u32 + 2 * row[p + 1] as u32 + row[p + 2] as u32) >> 2) as u8;
        }
    }
}

/// Published person-segmentation alpha matte (`0.0 = background`, `1.0 = foreground`).
#[derive(Clone, Debug, Default)]
pub struct SegMask {
    pub width: u32,
    pub height: u32,
    /// Active (unpadded) rectangle matching the input camera's aspect ratio.
    pub content_rect: LetterboxRect,
    pub seq: u64,
    pub data: Vec<f32>,
}

/// Live telemetry snapshot exposed to the GUI / headless logs.
#[derive(Clone, Debug, Default)]
pub struct SegStats {
    pub status: Cow<'static, str>,
    pub avg_ms: f32,
    pub p95_ms: f32,
    pub seg_fps: f32,
    pub mask_w: u32,
    pub mask_h: u32,
    pub load_ms: f32,
}

struct SharedControl {
    stop: bool,
    active: bool,
    enabled: bool,
    perf_mode: PerfMode,
    reset_seq: u64,
}

/// Async segmentation worker running embedded RobustVideoMatting (MobileNetV3 FP16).
///
/// Relies on RVM's built-in ConvGRU recurrent states (`r1..r4`) for temporal stability,
/// caps inference rate and adapts to scene motion with zero-lag wakeup via `SegFrameGate`,
/// parks at 0% CPU when disabled, inactive, or failed, and recycles `Arc<SegMask>` buffers.
pub struct SegmentWorker {
    ctrl: Arc<(Mutex<SharedControl>, Condvar)>,
    gate: Arc<SegFrameGate>,
    latest_mask: Arc<RwLock<Option<Arc<SegMask>>>>,
    stats: Arc<Mutex<SegStats>>,
    needs_frames: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SegmentWorker {
    pub fn start(frame_rx: TripleConsumer<Frame>) -> Result<Self, String> {
        Self::start_with_mode(frame_rx, PerfMode::default())
    }

    pub fn start_with_mode(
        mut frame_rx: TripleConsumer<Frame>,
        initial_mode: PerfMode,
    ) -> Result<Self, String> {
        let ctrl = Arc::new((
            Mutex::new(SharedControl {
                stop: false,
                active: false,
                enabled: false,
                perf_mode: initial_mode,
                reset_seq: 0,
            }),
            Condvar::new(),
        ));
        let latest_mask: Arc<RwLock<Option<Arc<SegMask>>>> = Arc::new(RwLock::new(None));
        let stats = Arc::new(Mutex::new(SegStats {
            status: Cow::Borrowed("Off"),
            ..Default::default()
        }));
        let needs_frames = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(SegFrameGate::new(
            Arc::clone(&needs_frames),
            Arc::clone(&ctrl),
        ));

        let ctrl_bg = Arc::clone(&ctrl);
        let gate_bg = Arc::clone(&gate);
        let mask_bg = Arc::clone(&latest_mask);
        let stats_bg = Arc::clone(&stats);

        let thread = thread::Builder::new()
            .name("rb-segment".into())
            .spawn(move || {
                worker_loop(&mut frame_rx, &ctrl_bg, &gate_bg, &mask_bg, &stats_bg);
            })
            .map_err(|e| format!("failed to spawn segmentation thread: {e}"))?;

        Ok(Self {
            ctrl,
            gate,
            latest_mask,
            stats,
            needs_frames,
            thread: Some(thread),
        })
    }

    /// Cheap lock-free handle telling `CaptureWorker` whether to push clean frames here.
    pub fn needs_frames_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.needs_frames)
    }

    /// Lock-free motion/rate gate called by `CaptureWorker` before copying clean frames.
    pub fn frame_gate(&self) -> Arc<SegFrameGate> {
        Arc::clone(&self.gate)
    }

    /// Shared read handle returning the latest published segmentation matte (if any).
    pub fn mask_handle(&self) -> Arc<RwLock<Option<Arc<SegMask>>>> {
        Arc::clone(&self.latest_mask)
    }

    pub fn set_enabled(&self, enabled: bool) {
        let (lock, cv) = &*self.ctrl;
        if let Ok(mut c) = lock.lock() {
            if c.enabled != enabled {
                c.enabled = enabled;
                self.gate.set_enabled_and_active(c.active && enabled);
                if !enabled {
                    self.gate.clear_sig();
                    if let Ok(mut m) = self.latest_mask.write() {
                        *m = None;
                    }
                }
                cv.notify_all();
            }
        }
    }

    pub fn set_active(&self, active: bool) {
        let (lock, cv) = &*self.ctrl;
        if let Ok(mut c) = lock.lock() {
            if c.active != active {
                c.active = active;
                self.gate.set_enabled_and_active(active && c.enabled);
                if !active {
                    c.reset_seq = c.reset_seq.wrapping_add(1);
                    self.gate.clear_sig();
                    if let Ok(mut m) = self.latest_mask.write() {
                        *m = None;
                    }
                }
                cv.notify_all();
            }
        }
    }

    pub fn set_perf_mode(&self, mode: PerfMode) {
        let (lock, cv) = &*self.ctrl;
        if let Ok(mut c) = lock.lock() {
            if c.perf_mode != mode {
                c.perf_mode = mode;
                self.gate.force_next.store(true, Ordering::Release);
                self.gate.next_active_ns.store(0, Ordering::Release);
                cv.notify_all();
            }
        }
    }

    pub fn stats(&self) -> SegStats {
        self.stats.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn stop(&mut self) {
        let (lock, cv) = &*self.ctrl;
        if let Ok(mut c) = lock.lock() {
            c.stop = true;
            c.active = false;
            self.gate.set_enabled_and_active(false);
            cv.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for SegmentWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn worker_loop(
    frame_rx: &mut TripleConsumer<Frame>,
    ctrl: &(Mutex<SharedControl>, Condvar),
    gate: &SegFrameGate,
    latest_mask: &RwLock<Option<Arc<SegMask>>>,
    stats: &Mutex<SegStats>,
) {
    let mut runner: Option<RvmRunner> = None;
    let mut loaded_mode: Option<PerfMode> = None;
    let mut pre = Preprocessor::new(512, 256);
    let mut failed = false;
    let mut last_enabled = false;
    let mut last_reset_seq = 0u64;
    let mut last_rect: Option<LetterboxRect> = None;
    let mut mask_pool: Vec<Arc<SegMask>> = Vec::with_capacity(3);
    let mut samples_ms: VecDeque<f32> = VecDeque::with_capacity(60);
    let mut mask_seq = 0u64;
    let mut fps_start = Instant::now();
    let mut fps_frames = 0u64;
    let mut cur_fps = 0.0f32;
    let mut avg_ms = 0.0f32;
    let mut p95_ms = 0.0f32;
    let mut load_ms = 0.0f32;
    let mut next_still_at: Option<Instant> = None;
    let mut frame_sig = [0u8; SIG_LEN];

    loop {
        let (stop, active, enabled, perf_mode, reset_seq) = {
            let (lock, cv) = ctrl;
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while !guard.stop && (!guard.active || !guard.enabled || failed) {
                if guard.enabled != last_enabled {
                    break;
                }
                if !guard.active && guard.reset_seq != last_reset_seq {
                    break;
                }
                guard = match cv.wait(guard) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            (
                guard.stop,
                guard.active,
                guard.enabled,
                guard.perf_mode,
                guard.reset_seq,
            )
        };

        if stop {
            break;
        }

        if reset_seq != last_reset_seq {
            last_reset_seq = reset_seq;
            last_rect = None;
            samples_ms.clear();
            fps_start = Instant::now();
            fps_frames = 0;
            cur_fps = 0.0;
            avg_ms = 0.0;
            p95_ms = 0.0;
            next_still_at = None;
            gate.clear_sig();
            if let Some(r) = &mut runner {
                r.reset_state();
            }
            if let Ok(mut m) = latest_mask.write() {
                *m = None;
            }
        }

        if !enabled {
            last_enabled = false;
            runner = None;
            loaded_mode = None;
            failed = false;
            last_rect = None;
            next_still_at = None;
            mask_pool.clear();
            samples_ms.clear();
            gate.set_enabled_and_active(false);
            gate.clear_sig();
            update_stats(
                stats,
                SegStats {
                    status: Cow::Borrowed("Off"),
                    ..Default::default()
                },
            );
            continue;
        }

        last_enabled = true;
        if !active {
            next_still_at = None;
            if !failed {
                update_stats(
                    stats,
                    SegStats {
                        status: Cow::Borrowed("Standby (paused)"),
                        load_ms,
                        ..Default::default()
                    },
                );
            }
            continue;
        }

        if failed {
            continue;
        }

        if runner.is_none() || loaded_mode != Some(perf_mode) {
            let (in_w, in_h, ds_ratio) = perf_mode.rvm_config();
            update_stats(
                stats,
                SegStats {
                    status: Cow::Borrowed("Loading RVM FP16..."),
                    ..Default::default()
                },
            );
            let t0 = Instant::now();
            match RvmRunner::load_embedded_with(in_w, in_h, ds_ratio) {
                Ok(r) => {
                    load_ms = t0.elapsed().as_secs_f32() * 1000.0;
                    tracing::info!(
                        "Loaded RVM FP16 [{}] ({in_w}x{in_h}, ds={ds_ratio:.2}) in {load_ms:.1} ms",
                        perf_mode.label()
                    );
                    runner = Some(r);
                    loaded_mode = Some(perf_mode);
                    pre = Preprocessor::new(in_w, in_h);
                    last_rect = None;
                    samples_ms.clear();
                    fps_start = Instant::now();
                    fps_frames = 0;
                    cur_fps = 0.0;
                    avg_ms = 0.0;
                    p95_ms = 0.0;
                    next_still_at = None;
                    gate.clear_sig();
                }
                Err(err) => {
                    tracing::error!("Failed to load embedded RVM FP16: {err}");
                    failed = true;
                    gate.set_enabled_and_active(false);
                    update_stats(
                        stats,
                        SegStats {
                            status: Cow::Owned(format!("Load error: {err}")),
                            ..Default::default()
                        },
                    );
                    continue;
                }
            }
        }

        // Wait cleanly on the Condvar with zero busy-spinning until:
        // - a motion or forced frame arrives (`frame_ready == true`), OR
        // - the gentle `still_interval` refresh deadline expires (sets `force_next`), OR
        // - stop / disable / pause / perf_mode change fires.
        if !gate.frame_ready.swap(false, Ordering::AcqRel) {
            let now = Instant::now();
            let timeout = match next_still_at {
                Some(deadline) if deadline > now => deadline - now,
                Some(_) => {
                    gate.force_next.store(true, Ordering::Release);
                    next_still_at = None;
                    Duration::from_millis(250)
                }
                None => Duration::from_millis(250),
            };
            let (lock, cv) = ctrl;
            if let Ok(guard) = lock.lock() {
                if !guard.stop
                    && guard.active
                    && guard.enabled
                    && guard.perf_mode == perf_mode
                    && guard.reset_seq == last_reset_seq
                    && !gate.frame_ready.load(Ordering::Acquire)
                {
                    let (guard, wait_res) = match cv.wait_timeout(guard, timeout) {
                        Ok(res) => res,
                        Err(_) => return,
                    };
                    drop(guard);
                    if wait_res.timed_out() {
                        gate.force_next.store(true, Ordering::Release);
                        next_still_at = None;
                    }
                }
            }
            if !gate.frame_ready.swap(false, Ordering::AcqRel) {
                continue;
            }
        }

        let Some(frame) = frame_rx.take_latest() else {
            continue;
        };
        if !frame.is_valid() || frame.format != PixelFormat::Rgba8 {
            continue;
        }

        let Some(r) = &mut runner else {
            continue;
        };

        gate.busy.store(true, Ordering::Release);
        let t_inf = Instant::now();
        compute_luma_sig(
            &frame.data,
            frame.width as usize,
            frame.height as usize,
            &mut frame_sig,
        );
        let rect = r.with_input_buf(|buf| {
            pre.fill_nchw_f32(
                &frame.data,
                frame.width as usize,
                frame.height as usize,
                buf,
            )
        });
        if last_rect != Some(rect) {
            if last_rect.is_some() {
                r.reset_state();
            }
            last_rect = Some(rect);
        }

        // Reuse an exclusively-owned recycled mask buffer to avoid per-frame allocations.
        let mut next_arc = mask_pool
            .iter()
            .position(|a| Arc::strong_count(a) == 1)
            .map(|i| mask_pool.swap_remove(i))
            .unwrap_or_else(|| Arc::new(SegMask::default()));
        let mask_slot = Arc::get_mut(&mut next_arc).expect("recycled mask must be exclusive");

        let run_res = r.run(&mut mask_slot.data);
        gate.store_sig(&frame_sig);
        let elapsed_since_epoch = gate.now_ns();
        gate.next_active_ns.store(
            elapsed_since_epoch.saturating_add(perf_mode.active_interval().as_nanos() as u64),
            Ordering::Release,
        );
        next_still_at = Some(t_inf + perf_mode.still_interval());
        gate.busy.store(false, Ordering::Release);

        match run_res {
            Ok((mw, mh)) => {
                let elapsed_ms = t_inf.elapsed().as_secs_f32() * 1000.0;
                // Guard against publishing a stale mask after Stop, Disable, Pause, or Mode switch.
                let still_valid = ctrl.0.lock().is_ok_and(|g| {
                    !g.stop
                        && g.active
                        && g.enabled
                        && g.perf_mode == perf_mode
                        && g.reset_seq == last_reset_seq
                });
                if !still_valid {
                    if mask_pool.len() < 3 {
                        mask_pool.push(next_arc);
                    }
                    continue;
                }

                mask_seq = mask_seq.wrapping_add(1);
                mask_slot.width = mw;
                mask_slot.height = mh;
                mask_slot.content_rect = rect;
                mask_slot.seq = mask_seq;
                if let Ok(mut slot) = latest_mask.write() {
                    if let Some(old) = slot.replace(next_arc) {
                        if mask_pool.len() < 3 {
                            mask_pool.push(old);
                        }
                    }
                }

                if samples_ms.len() >= 60 {
                    samples_ms.pop_front();
                }
                samples_ms.push_back(elapsed_ms);
                fps_frames += 1;
                let fps_elapsed = fps_start.elapsed().as_secs_f32();
                if fps_elapsed >= 0.5 {
                    cur_fps = fps_frames as f32 / fps_elapsed;
                    fps_frames = 0;
                    fps_start = Instant::now();
                    (avg_ms, p95_ms) = compute_percentiles(&samples_ms);
                }
                update_stats(
                    stats,
                    SegStats {
                        status: Cow::Borrowed("Running"),
                        avg_ms,
                        p95_ms,
                        seg_fps: cur_fps,
                        mask_w: mw,
                        mask_h: mh,
                        load_ms,
                    },
                );
            }
            Err(err) => {
                if mask_pool.len() < 3 {
                    mask_pool.push(next_arc);
                }
                tracing::error!("RVM inference error: {err}");
                failed = true;
                gate.set_enabled_and_active(false);
                update_stats(
                    stats,
                    SegStats {
                        status: Cow::Owned(format!("Run error: {err}")),
                        load_ms,
                        ..Default::default()
                    },
                );
            }
        }
    }
}

fn compute_percentiles(samples: &VecDeque<f32>) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let sum: f32 = samples.iter().sum();
    let avg = sum / samples.len() as f32;
    let mut sorted: Vec<f32> = samples.iter().copied().collect();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = ((sorted.len() as f32 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    (avg, sorted[idx])
}

fn update_stats(stats: &Mutex<SegStats>, next: SegStats) {
    if let Ok(mut s) = stats.lock() {
        *s = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_mode_round_trips_and_loads_exact_configs() {
        for &(mode, label) in PerfMode::ALL {
            assert_eq!(PerfMode::from_config_str(mode.as_str()), mode);
            assert_eq!(mode.label(), label);
            let (w, h, ds) = mode.rvm_config();
            let dw = (w as f32 * ds).round() as usize;
            let dh = (h as f32 * ds).round() as usize;
            assert_eq!(dw % 16, 0, "{mode:?} dw={dw} not divisible by 16");
            assert_eq!(dh % 16, 0, "{mode:?} dh={dh} not divisible by 16");
            assert!(mode.active_interval() < mode.still_interval());
        }
    }

    #[test]
    fn motion_gate_skips_still_frames_and_wakes_immediately_on_motion() {
        let ctrl = Arc::new((
            Mutex::new(SharedControl {
                stop: false,
                active: true,
                enabled: true,
                perf_mode: PerfMode::Balanced,
                reset_seq: 0,
            }),
            Condvar::new(),
        ));
        let needs = Arc::new(AtomicBool::new(false));
        let gate = SegFrameGate::new(Arc::clone(&needs), ctrl);
        let static_frame = vec![100u8; 32 * 18 * 4];

        // Disabled/inactive => never pushes.
        assert!(!gate.evaluate_frame(&static_frame, 32, 18));

        // First frame after enable => forced push.
        gate.set_enabled_and_active(true);
        assert!(gate.evaluate_frame(&static_frame, 32, 18));
        assert!(needs.load(Ordering::Acquire));

        // Publish clears `force_next` and `needs_frames`.
        gate.on_frame_published();
        assert!(!needs.load(Ordering::Acquire));

        // Store signature and pretend active cooldown expired.
        let mut sig = [0u8; SIG_LEN];
        compute_luma_sig(&static_frame, 32, 18, &mut sig);
        gate.store_sig(&sig);
        gate.next_active_ns.store(0, Ordering::Release);

        // Identical frame => skipped (no 3.68 MB memcpy).
        assert!(!gate.evaluate_frame(&static_frame, 32, 18));

        // Busy => always skipped even if moving.
        let moved_frame = vec![180u8; 32 * 18 * 4];
        gate.busy.store(true, Ordering::Release);
        assert!(!gate.evaluate_frame(&moved_frame, 32, 18));
        gate.busy.store(false, Ordering::Release);

        // Motion after cooldown => immediate push (zero lag).
        assert!(gate.evaluate_frame(&moved_frame, 32, 18));
        assert!(needs.load(Ordering::Acquire));
    }

    #[test]
    fn loads_embedded_rvm_fp16_and_runs_one_frame() {
        let (in_w, in_h, ds) = PerfMode::Balanced.rvm_config();
        let mut runner =
            RvmRunner::load_embedded_with(in_w, in_h, ds).expect("embedded RVM FP16 must load");
        runner.with_input_buf(|buf| buf.fill(0.5));
        let mut mask = Vec::new();
        let (mw, mh) = runner
            .run(&mut mask)
            .expect("embedded RVM FP16 inference must succeed");
        assert_eq!((mw, mh), (in_w as u32, in_h as u32));
        assert_eq!(mask.len(), in_w * in_h);
        assert!(mask
            .iter()
            .all(|&v| v.is_finite() && (0.0..=1.0).contains(&v)));
    }

    #[test]
    fn rvm_reset_restores_initial_state_deterministically() {
        let (in_w, in_h, ds) = PerfMode::Balanced.rvm_config();
        let mut runner =
            RvmRunner::load_embedded_with(in_w, in_h, ds).expect("embedded RVM FP16 must load");
        let mut first = Vec::new();
        let mut second = Vec::new();
        let mut after_reset = Vec::new();

        runner.with_input_buf(|buf| buf.fill(0.25));
        runner.run(&mut first).expect("first frame must succeed");
        runner.with_input_buf(|buf| buf.fill(0.85));
        runner.run(&mut second).expect("second frame must succeed");

        runner.reset_state();
        runner.with_input_buf(|buf| buf.fill(0.25));
        runner
            .run(&mut after_reset)
            .expect("post-reset frame must succeed");

        assert_eq!(first.len(), after_reset.len());
        let max_diff = first
            .iter()
            .zip(&after_reset)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_diff <= 1e-5,
            "reset_state did not restore initial RVM output (max_diff={max_diff})"
        );
    }
}
