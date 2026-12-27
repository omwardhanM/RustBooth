mod preprocess;
mod rvm;

pub use preprocess::LetterboxRect;

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rb_core::{Frame, PixelFormat, TripleConsumer};

use crate::preprocess::Preprocessor;
use crate::rvm::{RvmRunner, RVM_INPUT_H, RVM_INPUT_W};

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
    reset_seq: u64,
}

/// Async segmentation worker running embedded RobustVideoMatting (MobileNetV3 FP16).
///
/// Relies on RVM's built-in ConvGRU recurrent states (`r1..r4`) for temporal stability,
/// parks at 0% CPU when disabled, inactive, or failed, resets states on pause/aspect/flip
/// changes, and recycles `Arc<SegMask>` buffers to avoid per-frame 589 KB allocations.
pub struct SegmentWorker {
    ctrl: Arc<(Mutex<SharedControl>, Condvar)>,
    latest_mask: Arc<RwLock<Option<Arc<SegMask>>>>,
    stats: Arc<Mutex<SegStats>>,
    needs_frames: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SegmentWorker {
    pub fn start(mut frame_rx: TripleConsumer<Frame>) -> Result<Self, String> {
        let ctrl = Arc::new((
            Mutex::new(SharedControl {
                stop: false,
                active: false,
                enabled: false,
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

        let ctrl_bg = Arc::clone(&ctrl);
        let mask_bg = Arc::clone(&latest_mask);
        let stats_bg = Arc::clone(&stats);
        let needs_bg = Arc::clone(&needs_frames);

        let thread = thread::Builder::new()
            .name("rb-segment".into())
            .spawn(move || {
                worker_loop(&mut frame_rx, &ctrl_bg, &mask_bg, &stats_bg, &needs_bg);
            })
            .map_err(|e| format!("failed to spawn segmentation thread: {e}"))?;

        Ok(Self {
            ctrl,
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

    /// Shared read handle returning the latest published segmentation matte (if any).
    pub fn mask_handle(&self) -> Arc<RwLock<Option<Arc<SegMask>>>> {
        Arc::clone(&self.latest_mask)
    }

    pub fn set_enabled(&self, enabled: bool) {
        let (lock, cv) = &*self.ctrl;
        if let Ok(mut c) = lock.lock() {
            if c.enabled != enabled {
                c.enabled = enabled;
                self.needs_frames
                    .store(c.active && enabled, Ordering::Release);
                if !enabled {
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
                self.needs_frames
                    .store(active && c.enabled, Ordering::Release);
                if !active {
                    c.reset_seq = c.reset_seq.wrapping_add(1);
                    if let Ok(mut m) = self.latest_mask.write() {
                        *m = None;
                    }
                }
                cv.notify_all();
            }
        }
    }

    /// Clears the published mask and resets RVM recurrent state (e.g. on mirror/flip toggle).
    pub fn request_reset(&self) {
        let (lock, cv) = &*self.ctrl;
        if let Ok(mut c) = lock.lock() {
            c.reset_seq = c.reset_seq.wrapping_add(1);
            if let Ok(mut m) = self.latest_mask.write() {
                *m = None;
            }
            cv.notify_all();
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
            self.needs_frames.store(false, Ordering::Release);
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
    latest_mask: &RwLock<Option<Arc<SegMask>>>,
    stats: &Mutex<SegStats>,
    needs_frames: &AtomicBool,
) {
    let mut runner: Option<RvmRunner> = None;
    let mut pre = Preprocessor::new(RVM_INPUT_W, RVM_INPUT_H);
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
    let mut load_ms = 0.0f32;

    loop {
        let (stop, active, enabled, reset_seq) = {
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
            (guard.stop, guard.active, guard.enabled, guard.reset_seq)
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
            failed = false;
            last_rect = None;
            mask_pool.clear();
            samples_ms.clear();
            needs_frames.store(false, Ordering::Release);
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

        if runner.is_none() {
            update_stats(
                stats,
                SegStats {
                    status: Cow::Borrowed("Loading RVM FP16..."),
                    ..Default::default()
                },
            );
            let t0 = Instant::now();
            match RvmRunner::load_embedded() {
                Ok(r) => {
                    load_ms = t0.elapsed().as_secs_f32() * 1000.0;
                    tracing::info!("Loaded embedded RVM MobileNetV3 FP16 in {:.1} ms", load_ms);
                    runner = Some(r);
                    samples_ms.clear();
                    fps_start = Instant::now();
                    fps_frames = 0;
                    cur_fps = 0.0;
                }
                Err(err) => {
                    tracing::error!("Failed to load embedded RVM FP16: {err}");
                    failed = true;
                    needs_frames.store(false, Ordering::Release);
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

        let Some(frame) = frame_rx.take_latest() else {
            thread::sleep(Duration::from_millis(4));
            continue;
        };
        if !frame.is_valid() || frame.format != PixelFormat::Rgba8 {
            continue;
        }

        let Some(r) = &mut runner else {
            continue;
        };
        let t_inf = Instant::now();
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

        // Reuse an exclusively-owned recycled mask buffer to avoid per-frame 589 KB mmap/munmap.
        let mut next_arc = mask_pool
            .iter()
            .position(|a| Arc::strong_count(a) == 1)
            .map(|i| mask_pool.swap_remove(i))
            .unwrap_or_else(|| Arc::new(SegMask::default()));
        let mask_slot = Arc::get_mut(&mut next_arc).expect("recycled mask must be exclusive");

        match r.run(&mut mask_slot.data) {
            Ok((mw, mh)) => {
                let elapsed_ms = t_inf.elapsed().as_secs_f32() * 1000.0;
                // Guard against publishing a stale mask after Stop, Disable, Pause, or Mirror/Flip.
                let still_valid = ctrl.0.lock().is_ok_and(|g| {
                    !g.stop && g.active && g.enabled && g.reset_seq == last_reset_seq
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
                }
                let (avg_ms, p95_ms) = compute_percentiles(&samples_ms);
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
                needs_frames.store(false, Ordering::Release);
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
    fn loads_embedded_rvm_fp16_and_runs_one_frame() {
        let mut runner = RvmRunner::load_embedded().expect("embedded RVM FP16 must load");
        runner.with_input_buf(|buf| buf.fill(0.5));
        let mut mask = Vec::new();
        let (mw, mh) = runner
            .run(&mut mask)
            .expect("embedded RVM FP16 inference must succeed");
        assert_eq!((mw, mh), (RVM_INPUT_W as u32, RVM_INPUT_H as u32));
        assert_eq!(mask.len(), RVM_INPUT_W * RVM_INPUT_H);
        assert!(mask
            .iter()
            .all(|&v| v.is_finite() && (0.0..=1.0).contains(&v)));
    }

    #[test]
    fn rvm_reset_restores_initial_state_deterministically() {
        let mut runner = RvmRunner::load_embedded().expect("embedded RVM FP16 must load");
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
