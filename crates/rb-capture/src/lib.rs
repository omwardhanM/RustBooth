mod mjpg;
mod v4l2;

use v4l2::V4l2Camera;
pub use v4l2::{enumerate_cameras, pick_default_camera_idx, select_best_mode};

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use rb_core::{CameraInfo, Frame, PixelFormat, TripleProducer, VideoMode};

/// Destination buffer plus optional active flag and post-publish wake callback.
/// When `active` is `Some(flag)` and false, the capture thread skips copying frames into `tx`.
pub struct OutputTarget {
    pub tx: TripleProducer<Frame>,
    pub active: Option<Arc<AtomicBool>>,
    pub on_publish: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl OutputTarget {
    pub fn always(tx: TripleProducer<Frame>) -> Self {
        Self {
            tx,
            active: None,
            on_publish: None,
        }
    }

    pub fn gated(tx: TripleProducer<Frame>, active: Arc<AtomicBool>) -> Self {
        Self {
            tx,
            active: Some(active),
            on_publish: None,
        }
    }

    pub fn gated_with_notify(
        tx: TripleProducer<Frame>,
        active: Arc<AtomicBool>,
        on_publish: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            tx,
            active: Some(active),
            on_publish: Some(on_publish),
        }
    }

    fn should_publish(&self) -> bool {
        self.active
            .as_ref()
            .is_none_or(|flag| flag.load(Ordering::Acquire))
    }
}

/// Background capture thread reading from a physical V4L2 webcam and fanning
/// decoded `Rgba8` frames into an optional pre-effect tap (e.g. segmentation)
/// and active post-effect output triple buffers.
pub struct CaptureWorker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<(Option<OutputTarget>, Vec<OutputTarget>)>>,
    frames_captured: Arc<AtomicU64>,
    mode: VideoMode,
    format: PixelFormat,
}

impl CaptureWorker {
    /// Starts capture with a strict two-stage pipeline so downstream vision workers
    /// never see masked/composited output pixels:
    /// 1. `on_clean` runs geometry transforms (mirror/flip) and publishes to `clean_target`.
    /// 2. `on_output` applies compositing/overlays and publishes to `outputs`.
    ///
    /// On open error, returns `(error_msg, clean_target, outputs)` so callers can recycle
    /// buffers for later retries without disconnecting running sinks.
    pub fn start<F1, F2>(
        camera_info: &CameraInfo,
        mut clean_target: Option<OutputTarget>,
        mut outputs: Vec<OutputTarget>,
        mut on_clean: F1,
        mut on_output: F2,
    ) -> Result<Self, (String, Option<OutputTarget>, Vec<OutputTarget>)>
    where
        F1: FnMut(&mut Frame) + Send + 'static,
        F2: FnMut(&mut Frame) + Send + 'static,
    {
        let mut cam = match V4l2Camera::open(camera_info) {
            Ok(cam) => cam,
            Err(err) => return Err((err.to_string(), clean_target, outputs)),
        };
        let mode = cam.active_mode();
        let format = cam.active_format();
        let stop = Arc::new(AtomicBool::new(false));
        let frames_captured = Arc::new(AtomicU64::new(0));

        let stop_bg = Arc::clone(&stop);
        let frames_bg = Arc::clone(&frames_captured);

        let thread = thread::Builder::new()
            .name("rb-capture".into())
            .spawn(move || {
                let mut frame = Frame::default();
                while !stop_bg.load(Ordering::Acquire) {
                    match cam.next_frame_timeout(&mut frame, 50) {
                        Ok(true) => {
                            process_and_fan_out(
                                &mut frame,
                                &mut clean_target,
                                &mut outputs,
                                &mut on_clean,
                                &mut on_output,
                            );
                            frames_bg.fetch_add(1, Ordering::Relaxed);
                        }
                        Ok(false) => {}
                        Err(err) => {
                            tracing::error!("Capture error: {err}");
                            break;
                        }
                    }
                }
                (clean_target, outputs)
            });

        match thread {
            Ok(handle) => Ok(Self {
                stop,
                thread: Some(handle),
                frames_captured,
                mode,
                format,
            }),
            Err(e) => Err((
                format!("failed to spawn capture thread: {e}"),
                None,
                Vec::new(),
            )),
        }
    }

    pub fn mode(&self) -> VideoMode {
        self.mode
    }

    pub fn capture_format(&self) -> PixelFormat {
        self.format
    }

    pub fn frames_captured(&self) -> u64 {
        self.frames_captured.load(Ordering::Relaxed)
    }

    /// Stops capture (closing `/dev/video*` so the webcam LED turns off) and returns
    /// the clean tap and output targets for reuse without disconnecting sinks.
    pub fn stop_returning(&mut self) -> (Option<OutputTarget>, Vec<OutputTarget>) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            return t.join().unwrap_or((None, Vec::new()));
        }
        (None, Vec::new())
    }
}

fn process_and_fan_out<F1, F2>(
    frame: &mut Frame,
    clean_target: &mut Option<OutputTarget>,
    outputs: &mut [OutputTarget],
    on_clean: &mut F1,
    on_output: &mut F2,
) where
    F1: FnMut(&mut Frame),
    F2: FnMut(&mut Frame),
{
    if !outputs.iter().any(OutputTarget::should_publish) {
        return;
    }
    on_clean(frame);
    if let Some(tap) = clean_target {
        if tap.should_publish() {
            tap.tx.write_buf().copy_from(frame);
            tap.tx.publish();
            if let Some(cb) = &tap.on_publish {
                cb();
            }
        }
    }
    on_output(frame);
    for target in outputs {
        if target.should_publish() {
            target.tx.write_buf().copy_from(frame);
            target.tx.publish();
            if let Some(cb) = &target.on_publish {
                cb();
            }
        }
    }
}

impl Drop for CaptureWorker {
    fn drop(&mut self) {
        let _ = self.stop_returning();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rb_core::triple_buffer;

    #[test]
    fn clean_target_receives_unmasked_frame_while_outputs_receive_fx() {
        let (clean_tx, mut clean_rx) = triple_buffer::<Frame>();
        let (out_tx, mut out_rx) = triple_buffer::<Frame>();
        let mut clean_target = Some(OutputTarget::always(clean_tx));
        let mut outputs = vec![OutputTarget::always(out_tx)];

        let mut frame = Frame {
            width: 1,
            height: 1,
            format: PixelFormat::Rgba8,
            seq: 7,
            pts_ns: 42,
            data: vec![10, 20, 30, 255],
        };

        process_and_fan_out(
            &mut frame,
            &mut clean_target,
            &mut outputs,
            &mut |f| {
                // Geometry stage keeps real pixels intact.
                f.data[0] = 100;
            },
            &mut |f| {
                // Output stage masks background to black.
                f.data[..3].fill(0);
            },
        );

        let clean = clean_rx.take_latest().expect("clean tap got frame");
        let out = out_rx.take_latest().expect("output got frame");
        assert_eq!(clean.data, vec![100, 20, 30, 255]);
        assert_eq!(out.data, vec![0, 0, 0, 255]);
    }

    #[test]
    fn skips_clean_tap_when_no_output_is_active() {
        let (clean_tx, mut clean_rx) = triple_buffer::<Frame>();
        let (out_tx, mut out_rx) = triple_buffer::<Frame>();
        let mut clean_target = Some(OutputTarget::always(clean_tx));
        let mut outputs = vec![OutputTarget::gated(
            out_tx,
            Arc::new(AtomicBool::new(false)),
        )];
        let mut frame = Frame {
            width: 1,
            height: 1,
            format: PixelFormat::Rgba8,
            seq: 1,
            pts_ns: 0,
            data: vec![10, 20, 30, 255],
        };
        let mut called_clean = false;
        let mut called_out = false;
        process_and_fan_out(
            &mut frame,
            &mut clean_target,
            &mut outputs,
            &mut |_| called_clean = true,
            &mut |_| called_out = true,
        );
        assert!(!called_clean);
        assert!(!called_out);
        assert!(clean_rx.take_latest().is_none());
        assert!(out_rx.take_latest().is_none());
    }
}
