mod pipewire_sink;
mod pod;
mod v4l2loopback;

use pipewire_sink::PipeWireSink;
pub use v4l2loopback::detect_loopback_device;
use v4l2loopback::V4l2LoopbackSink;

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use rb_core::{Frame, OutputStatus, SinkState, TripleConsumer, VideoMode};

/// Coordinates PipeWire (primary) and optional auto-detected `v4l2loopback` outputs.
pub struct OutputManager {
    pipewire: Option<PipeWireSink>,
    loopback: Option<V4l2LoopbackSink>,
}

impl OutputManager {
    pub fn start(
        mode: VideoMode,
        pw_consumer: TripleConsumer<Frame>,
        loopback: Option<(String, TripleConsumer<Frame>)>,
    ) -> Self {
        let pipewire = match PipeWireSink::start(mode, pw_consumer) {
            Ok(sink) => Some(sink),
            Err(err) => {
                tracing::error!("PipeWire output unavailable: {err}");
                None
            }
        };

        let loopback = loopback.and_then(|(path, consumer)| {
            match V4l2LoopbackSink::start(path.clone(), mode, consumer) {
                Ok(sink) => {
                    tracing::info!("Auto-enabled v4l2loopback output on {path}");
                    Some(sink)
                }
                Err(err) => {
                    tracing::warn!("v4l2loopback output skipped ({path}): {err}");
                    None
                }
            }
        });

        Self { pipewire, loopback }
    }

    pub fn pw_active_flag(&self) -> Option<Arc<AtomicBool>> {
        self.pipewire.as_ref().map(PipeWireSink::active_flag)
    }

    pub fn has_loopback(&self) -> bool {
        self.loopback.is_some()
    }

    pub fn has_any_output(&self) -> bool {
        self.pipewire.is_some() || self.loopback.is_some()
    }

    pub fn pipewire_ok(&self) -> bool {
        self.pipewire.is_some()
    }

    pub fn status(&self) -> OutputStatus {
        OutputStatus {
            pipewire: self
                .pipewire
                .as_ref()
                .map_or(SinkState::Stopped, PipeWireSink::state),
            v4l2loopback: self
                .loopback
                .as_ref()
                .map_or(SinkState::NotDetected, V4l2LoopbackSink::state),
        }
    }

    /// Reports the highest frame count across active sinks (avoids double-counting dual outputs).
    pub fn output_frames(&self) -> u64 {
        let pw = self.pipewire.as_ref().map_or(0, PipeWireSink::frames_out);
        let lb = self
            .loopback
            .as_ref()
            .map_or(0, V4l2LoopbackSink::frames_out);
        pw.max(lb)
    }

    pub fn stop(&mut self) {
        if let Some(mut pw) = self.pipewire.take() {
            pw.stop();
        }
        if let Some(mut lb) = self.loopback.take() {
            lb.stop();
        }
    }
}

impl Drop for OutputManager {
    fn drop(&mut self) {
        self.stop();
    }
}
