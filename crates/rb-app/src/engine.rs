use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use rb_capture::{
    enumerate_cameras, pick_default_camera_idx, select_best_mode, CaptureWorker, OutputTarget,
};
use rb_core::{triple_buffer, CameraInfo, Frame, OutputStatus, TripleConsumer, VideoMode};
use rb_fx::{
    BgImage, BgMode, FxPipeline, FxSettings, SegViewMode, SharedBgImage, SharedFxSettings,
};
use rb_output::{detect_loopback_device, OutputManager};
use rb_segment::{PerfMode, SegFrameGate, SegMask, SegStats, SegmentWorker};

use crate::bg_loader::{
    downsample_cover_rgba, load_image_file, load_preset_image, BgPreset, THUMB_H, THUMB_W,
};
use crate::ui::theme::MAX_CUSTOM_BGS;

#[derive(Clone, Debug)]
pub struct CustomBgEntry {
    pub id: u64,
    pub path: PathBuf,
    pub label: String,
}

const CAPTURE_RETRY_BACKOFF: Duration = Duration::from_secs(2);
/// Holds the webcam open briefly after a consumer disconnects so portal/browser
/// probe-and-retry blips do not thrash `/dev/video*` (~250 ms open latency).
const CAPTURE_RELEASE_GRACE: Duration = Duration::from_millis(300);

/// Owns the virtual camera outputs, async RVM segmentation worker, and demand-driven capture.
pub struct Engine {
    cameras: Vec<CameraInfo>,
    selected_idx: usize,
    preview_enabled: bool,
    window_visible: bool,
    preview_flag: Arc<AtomicBool>,
    perf_mode: PerfMode,
    fx_settings: FxSettings,
    fx_shared: SharedFxSettings,
    shared_bg_image: SharedBgImage,
    bg_img_seq: u64,
    active_bg_preset: Option<BgPreset>,
    active_bg_label: Option<String>,
    active_custom_bg_id: Option<u64>,
    custom_bgs: Vec<CustomBgEntry>,
    next_custom_bg_id: u64,
    pending_thumbs: Vec<(u64, Vec<u8>)>,
    last_bg_error: Option<String>,
    seg_enabled: bool,
    seg_worker: Option<SegmentWorker>,
    seg_gate: Option<Arc<SegFrameGate>>,
    seg_mask_handle: Option<Arc<RwLock<Option<Arc<SegMask>>>>>,
    capture: Option<CaptureWorker>,
    parked_seg_target: Option<OutputTarget>,
    parked_targets: Option<Vec<OutputTarget>>,
    outputs: Option<OutputManager>,
    preview_rx: Option<TripleConsumer<Frame>>,
    last_error: Option<String>,
    last_open_failure: Option<Instant>,
    stop_deadline: Option<Instant>,
    last_demand: bool,
    loopback_available: bool,
    last_stat_at: Instant,
    last_cap_count: u64,
    last_out_count: u64,
    capture_fps: f32,
    output_fps: f32,
}

impl Engine {
    pub fn new(
        preferred_device: Option<&str>,
        initial_fx: FxSettings,
        initial_seg_enabled: bool,
    ) -> Self {
        let cameras = enumerate_cameras();
        let selected_idx = preferred_device
            .and_then(|dev| cameras.iter().position(|c| c.path == dev))
            .unwrap_or_else(|| pick_default_camera_idx(&cameras));
        Self {
            cameras,
            selected_idx,
            preview_enabled: false,
            window_visible: true,
            preview_flag: Arc::new(AtomicBool::new(false)),
            perf_mode: PerfMode::default(),
            fx_settings: initial_fx,
            fx_shared: SharedFxSettings::new(initial_fx),
            shared_bg_image: SharedBgImage::default(),
            bg_img_seq: 0,
            active_bg_preset: None,
            active_bg_label: None,
            active_custom_bg_id: None,
            custom_bgs: Vec::new(),
            next_custom_bg_id: 1,
            pending_thumbs: Vec::new(),
            last_bg_error: None,
            seg_enabled: initial_seg_enabled,
            seg_worker: None,
            seg_gate: None,
            seg_mask_handle: None,
            capture: None,
            parked_seg_target: None,
            parked_targets: None,
            outputs: None,
            preview_rx: None,
            last_error: None,
            last_open_failure: None,
            stop_deadline: None,
            last_demand: false,
            loopback_available: detect_loopback_device().is_some(),
            last_stat_at: Instant::now(),
            last_cap_count: 0,
            last_out_count: 0,
            capture_fps: 0.0,
            output_fps: 0.0,
        }
    }

    pub fn refresh_cameras(&mut self) {
        let prev_path = self.selected_camera().map(|c| c.path.clone());
        self.cameras = enumerate_cameras();
        self.selected_idx = prev_path
            .and_then(|p| self.cameras.iter().position(|c| c.path == p))
            .unwrap_or_else(|| pick_default_camera_idx(&self.cameras));
        self.loopback_available = detect_loopback_device().is_some();
    }

    pub fn loopback_available(&self) -> bool {
        self.loopback_available
    }

    pub fn cameras(&self) -> &[CameraInfo] {
        &self.cameras
    }

    pub fn selected_idx(&self) -> usize {
        self.selected_idx
    }

    pub fn set_selected_idx(&mut self, idx: usize) {
        if idx < self.cameras.len() {
            self.selected_idx = idx;
        }
    }

    pub fn selected_camera(&self) -> Option<&CameraInfo> {
        self.cameras.get(self.selected_idx)
    }

    pub fn is_running(&self) -> bool {
        self.outputs.is_some()
    }

    pub fn is_capturing(&self) -> bool {
        self.capture.is_some()
    }

    pub fn preview_enabled(&self) -> bool {
        self.preview_enabled
    }

    pub fn set_preview_enabled(&mut self, enabled: bool) {
        if self.preview_enabled == enabled {
            return;
        }
        self.preview_enabled = enabled;
        self.preview_flag
            .store(enabled && self.window_visible, Ordering::Release);
        self.last_open_failure = None;
        self.sync_capture();
    }

    /// Pauses preview demand and frame copies while hidden to tray without altering the
    /// user's `preview_enabled` toggle, so preview resumes seamlessly when reopened.
    pub fn set_window_visible(&mut self, visible: bool) {
        if self.window_visible == visible {
            return;
        }
        self.window_visible = visible;
        self.preview_flag
            .store(self.preview_enabled && visible, Ordering::Release);
        if visible {
            self.last_open_failure = None;
        }
        self.sync_capture();
    }

    pub fn set_perf_mode(&mut self, mode: PerfMode) {
        if self.perf_mode == mode {
            return;
        }
        self.perf_mode = mode;
        if let Some(worker) = &self.seg_worker {
            worker.set_perf_mode(mode);
        }
    }

    pub fn fx_settings(&self) -> FxSettings {
        self.fx_settings
    }

    pub fn set_fx_settings(&mut self, settings: FxSettings) {
        if self.fx_settings == settings {
            return;
        }
        self.fx_settings = settings;
        self.fx_shared.store(settings);
    }

    pub fn set_seg_enabled(&mut self, enabled: bool) {
        if self.seg_enabled == enabled {
            return;
        }
        self.seg_enabled = enabled;
        if let Some(worker) = &self.seg_worker {
            worker.set_enabled(enabled);
        }
    }

    pub fn set_bg_preset(&mut self, preset: BgPreset) -> Result<(), String> {
        let next_seq = self.bg_img_seq.wrapping_add(1).max(1);
        let res = load_preset_image(preset, next_seq);
        self.install_bg_image(res, next_seq, Some(preset), preset.label().to_string())
    }

    pub fn set_bg_image_file(&mut self, path: &Path) -> Result<(), String> {
        let next_seq = self.bg_img_seq.wrapping_add(1).max(1);
        let label = bg_file_label(path);
        let img = load_image_file(path, next_seq).inspect_err(|err| {
            self.last_bg_error = Some(err.clone());
        })?;
        let thumb = downsample_cover_rgba(
            &img.data,
            img.width as usize,
            img.height as usize,
            THUMB_W,
            THUMB_H,
        );
        self.install_bg_image(Ok(img), next_seq, None, label.clone())?;
        let id = self.upsert_custom_bg(path, label);
        self.active_custom_bg_id = Some(id);
        self.pending_thumbs.retain(|(existing, _)| *existing != id);
        self.pending_thumbs.push((id, thumb));
        Ok(())
    }

    pub fn restore_custom_bg_paths(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if self.custom_bgs.len() >= MAX_CUSTOM_BGS {
                break;
            }
            if !path.is_file() {
                continue;
            }
            let key = canonical_or_raw(path);
            if self
                .custom_bgs
                .iter()
                .any(|e| canonical_or_raw(&e.path) == key)
            {
                continue;
            }
            let id = self.next_custom_bg_id;
            self.next_custom_bg_id += 1;
            self.custom_bgs.push(CustomBgEntry {
                id,
                path: path.clone(),
                label: bg_file_label(path),
            });
        }
    }

    pub fn select_custom_bg(&mut self, id: u64) -> Result<(), String> {
        let (path, label) = self
            .custom_bgs
            .iter()
            .find(|e| e.id == id)
            .map(|e| (e.path.clone(), e.label.clone()))
            .ok_or_else(|| "Custom background not found".to_string())?;
        let next_seq = self.bg_img_seq.wrapping_add(1).max(1);
        let img = load_image_file(&path, next_seq).inspect_err(|err| {
            self.last_bg_error = Some(err.clone());
        })?;
        self.install_bg_image(Ok(img), next_seq, None, label)?;
        self.active_custom_bg_id = Some(id);
        Ok(())
    }

    pub fn remove_custom_bg(&mut self, id: u64) -> bool {
        let before = self.custom_bgs.len();
        self.custom_bgs.retain(|e| e.id != id);
        self.pending_thumbs.retain(|(tid, _)| *tid != id);
        let removed = self.custom_bgs.len() != before;
        if removed && self.active_custom_bg_id == Some(id) {
            self.active_custom_bg_id = None;
            let _ = self.set_bg_preset(BgPreset::Office);
        }
        removed
    }

    pub fn custom_bg_entries(&self) -> &[CustomBgEntry] {
        &self.custom_bgs
    }

    pub fn custom_bg_paths(&self) -> Vec<PathBuf> {
        self.custom_bgs.iter().map(|e| e.path.clone()).collect()
    }

    pub fn active_custom_bg_id(&self) -> Option<u64> {
        self.active_custom_bg_id
    }

    pub fn take_pending_thumbs(&mut self) -> Vec<(u64, Vec<u8>)> {
        std::mem::take(&mut self.pending_thumbs)
    }

    fn upsert_custom_bg(&mut self, path: &Path, label: String) -> u64 {
        let key = canonical_or_raw(path);
        if let Some(pos) = self
            .custom_bgs
            .iter()
            .position(|e| canonical_or_raw(&e.path) == key)
        {
            let mut entry = self.custom_bgs.remove(pos);
            entry.path = path.to_path_buf();
            entry.label = label;
            let id = entry.id;
            self.custom_bgs.insert(0, entry);
            return id;
        }
        let id = self.next_custom_bg_id;
        self.next_custom_bg_id += 1;
        self.custom_bgs.insert(
            0,
            CustomBgEntry {
                id,
                path: path.to_path_buf(),
                label,
            },
        );
        self.custom_bgs.truncate(MAX_CUSTOM_BGS);
        id
    }

    fn install_bg_image(
        &mut self,
        res: Result<BgImage, String>,
        next_seq: u64,
        preset: Option<BgPreset>,
        label: String,
    ) -> Result<(), String> {
        match res {
            Ok(img) => {
                self.bg_img_seq = next_seq;
                self.shared_bg_image.set(Some(Arc::new(img)));
                self.active_bg_preset = preset;
                self.active_bg_label = Some(label);
                if preset.is_some() {
                    self.active_custom_bg_id = None;
                }
                self.last_bg_error = None;
                Ok(())
            }
            Err(err) => {
                self.last_bg_error = Some(err.clone());
                Err(err)
            }
        }
    }

    pub fn ensure_bg_image_loaded(&mut self) {
        if self.shared_bg_image.seq() == 0 {
            let _ = self.set_bg_preset(BgPreset::Office);
        }
    }

    pub fn active_bg_preset(&self) -> Option<BgPreset> {
        self.active_bg_preset
    }

    pub fn active_bg_label(&self) -> Option<&str> {
        self.active_bg_label.as_deref()
    }

    pub fn last_bg_error(&self) -> Option<&str> {
        self.last_bg_error.as_deref()
    }

    pub fn seg_stats(&self) -> SegStats {
        self.seg_worker
            .as_ref()
            .map(SegmentWorker::stats)
            .unwrap_or_else(|| SegStats {
                status: Cow::Borrowed(if self.seg_enabled {
                    "Standby (webcam off)"
                } else {
                    "Off"
                }),
                ..Default::default()
            })
    }

    pub fn has_streaming_consumer(&self) -> bool {
        self.outputs
            .as_ref()
            .and_then(OutputManager::pw_active_flag)
            .is_some_and(|f| f.load(Ordering::Acquire))
            || self
                .outputs
                .as_ref()
                .is_some_and(OutputManager::has_loopback)
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn clear_error(&mut self) {
        self.last_error = None;
    }

    pub fn clear_bg_error(&mut self) {
        self.last_bg_error = None;
    }

    /// Registers virtual camera outputs immediately. Physical webcam capture and segmentation
    /// stay off until Preview is enabled, a PipeWire consumer streams, or loopback is active.
    pub fn start(&mut self, enable_preview: bool) -> Result<(), String> {
        self.stop();
        self.last_error = None;
        self.last_open_failure = None;
        self.last_demand = false;

        let cam = self
            .selected_camera()
            .cloned()
            .ok_or_else(|| "No webcam detected".to_string())?;
        let (target_mode, _) = select_best_mode(&cam.modes);

        let (pw_tx, pw_rx) = triple_buffer::<Frame>();
        let loopback = detect_loopback_device().map(|path| {
            let (tx, rx) = triple_buffer::<Frame>();
            (path, tx, rx)
        });
        self.loopback_available = loopback.is_some();
        let (lb_tx, lb_arg) = match loopback {
            Some((path, tx, rx)) => (Some(tx), Some((path, rx))),
            None => (None, None),
        };

        let outputs = OutputManager::start(target_mode, pw_rx, lb_arg);
        if !outputs.has_any_output() {
            let msg = "No virtual camera output could be started".to_string();
            self.last_error = Some(msg.clone());
            return Err(msg);
        }

        let (seg_tx, seg_rx) = triple_buffer::<Frame>();
        let seg_worker =
            SegmentWorker::start_with_mode(seg_rx, self.perf_mode).inspect_err(|err| {
                self.last_error = Some(err.clone());
            })?;
        seg_worker.set_enabled(self.seg_enabled);
        let seg_mask_handle = seg_worker.mask_handle();
        let seg_gate = seg_worker.frame_gate();
        let seg_notify_gate = Arc::clone(&seg_gate);
        let seg_target = OutputTarget::gated_with_notify(
            seg_tx,
            seg_worker.needs_frames_flag(),
            Arc::new(move || seg_notify_gate.on_frame_published()),
        );

        let mut targets = Vec::with_capacity(3);
        if let Some(active) = outputs.pw_active_flag() {
            targets.push(OutputTarget::gated(pw_tx, active));
        }
        if let Some(tx) = lb_tx {
            targets.push(OutputTarget::always(tx));
        }
        let preview_rx = if enable_preview {
            let (tx, rx) = triple_buffer::<Frame>();
            self.preview_flag.store(
                self.preview_enabled && self.window_visible,
                Ordering::Release,
            );
            targets.push(OutputTarget::gated(tx, Arc::clone(&self.preview_flag)));
            Some(rx)
        } else {
            None
        };

        self.outputs = Some(outputs);
        self.seg_worker = Some(seg_worker);
        self.seg_gate = Some(seg_gate);
        self.seg_mask_handle = Some(seg_mask_handle);
        self.parked_seg_target = Some(seg_target);
        self.parked_targets = Some(targets);
        self.preview_rx = preview_rx;
        self.last_stat_at = Instant::now();
        self.last_cap_count = 0;
        self.last_out_count = 0;
        self.capture_fps = 0.0;
        self.output_fps = 0.0;

        self.sync_capture();
        Ok(())
    }

    /// Starts outputs only (no physical webcam required) — used for `--smoke-test`.
    pub fn start_outputs_only(&mut self, mode: VideoMode) -> bool {
        self.stop();
        let (_pw_tx, pw_rx) = triple_buffer::<Frame>();
        let outputs = OutputManager::start(mode, pw_rx, None);
        let ok = outputs.pipewire_ok();
        self.outputs = Some(outputs);
        ok
    }

    /// Reconciles physical webcam capture and segmentation worker with live demand.
    pub fn sync_capture(&mut self) {
        if self.outputs.is_none() {
            return;
        }
        let demand = (self.preview_enabled && self.window_visible) || self.has_streaming_consumer();
        if demand && !self.last_demand {
            self.last_open_failure = None;
        }
        self.last_demand = demand;

        if demand {
            self.stop_deadline = None;
        }

        if demand && self.capture.is_none() {
            if let Some(failed_at) = self.last_open_failure {
                if failed_at.elapsed() < CAPTURE_RETRY_BACKOFF {
                    return;
                }
            }
            let Some(cam) = self.selected_camera().cloned() else {
                return;
            };
            let Some(targets) = self.parked_targets.take() else {
                return;
            };
            let clean_target = self.parked_seg_target.take();

            let fx_out = self.fx_shared.clone();
            let bg_shared = self.shared_bg_image.clone();
            let mask_handle = self.seg_mask_handle.clone();
            let seg_gate_clean = self.seg_gate.clone();
            let mut out_fx = FxPipeline::new();
            let mut cached_bg_seq = 0u64;
            let mut cached_bg: Option<Arc<BgImage>> = None;

            match CaptureWorker::start(
                &cam,
                clean_target,
                targets,
                move |frame| {
                    // Keep the segmentation tap strictly raw/unflipped so toggling Mirror or Flip
                    // never resets RVM's recurrent state, and skip 3.68 MB copies when busy/still.
                    if let Some(gate) = &seg_gate_clean {
                        gate.evaluate_frame(
                            &frame.data,
                            frame.width as usize,
                            frame.height as usize,
                        );
                    }
                },
                move |frame| {
                    let s = fx_out.load();
                    out_fx.apply_geometry_in_place(frame, s);
                    let flip_mask = (s.mirror, s.flip_vertical);
                    let apply_debug = s.apply_seg_to_output && s.seg_view != SegViewMode::Off;
                    let color_active = !apply_debug && !s.color.is_identity();
                    let color_needs_mask = color_active && !s.color.apply_to_bg;
                    let bg_needs_mask = match s.bg_mode {
                        BgMode::None => false,
                        BgMode::Blur => s.blur_strength > 0,
                        BgMode::Color => true,
                        BgMode::Image => bg_shared.seq() != 0,
                    };
                    let needs_mask = apply_debug || bg_needs_mask || color_needs_mask;
                    let mask_opt = if needs_mask {
                        mask_handle
                            .as_ref()
                            .and_then(|h| h.read().ok().and_then(|g| g.clone()))
                    } else {
                        None
                    };
                    let mut bg_refined = false;
                    let (fw, fh) = (frame.width as usize, frame.height as usize);
                    if let Some(mask) = &mask_opt {
                        let rect = mask.content_rect.as_tuple();
                        let (mw, mh) = (mask.width as usize, mask.height as usize);
                        if apply_debug {
                            out_fx.apply_seg_view_in_place(
                                &mut frame.data,
                                fw,
                                fh,
                                &mask.data,
                                mw,
                                mh,
                                rect,
                                s.seg_view,
                                flip_mask,
                            );
                        } else {
                            match s.bg_mode {
                                BgMode::None => {}
                                BgMode::Blur => {
                                    out_fx.apply_blur_in_place(
                                        &mut frame.data,
                                        fw,
                                        fh,
                                        &mask.data,
                                        mw,
                                        mh,
                                        rect,
                                        mask.seq,
                                        s.blur_strength_f32(),
                                        flip_mask,
                                    );
                                    bg_refined = s.blur_strength > 0;
                                }
                                BgMode::Color => {
                                    out_fx.apply_bg_color_in_place(
                                        &mut frame.data,
                                        fw,
                                        fh,
                                        &mask.data,
                                        mw,
                                        mh,
                                        rect,
                                        mask.seq,
                                        s.bg_color,
                                        flip_mask,
                                    );
                                    bg_refined = true;
                                }
                                BgMode::Image => {
                                    let seq = bg_shared.seq();
                                    if seq != cached_bg_seq {
                                        cached_bg = bg_shared.get();
                                        cached_bg_seq = seq;
                                    }
                                    if let Some(img) = &cached_bg {
                                        out_fx.apply_bg_image_in_place(
                                            &mut frame.data,
                                            fw,
                                            fh,
                                            &mask.data,
                                            mw,
                                            mh,
                                            rect,
                                            mask.seq,
                                            img,
                                            s.bg_image_blur,
                                            flip_mask,
                                        );
                                        bg_refined = true;
                                    }
                                }
                            }
                        }
                    }
                    if color_active {
                        if s.color.apply_to_bg {
                            out_fx.apply_color_grade_in_place(&mut frame.data, fw, fh, s.color);
                        } else if bg_refined {
                            out_fx.apply_color_grade_cached_mask_in_place(
                                &mut frame.data,
                                fw,
                                fh,
                                s.color,
                            );
                        } else if let Some(mask) = &mask_opt {
                            out_fx.apply_color_grade_with_mask_in_place(
                                &mut frame.data,
                                fw,
                                fh,
                                &mask.data,
                                mask.width as usize,
                                mask.height as usize,
                                mask.content_rect.as_tuple(),
                                mask.seq,
                                s.color,
                                flip_mask,
                            );
                        }
                    }
                },
            ) {
                Ok(c) => {
                    self.capture = Some(c);
                    self.last_error = None;
                    self.last_open_failure = None;
                    self.last_cap_count = 0;
                    if let Some(worker) = &self.seg_worker {
                        worker.set_active(true);
                    }
                }
                Err((err, returned_clean, returned_targets)) => {
                    if returned_clean.is_some() {
                        self.parked_seg_target = returned_clean;
                    }
                    if !returned_targets.is_empty() {
                        self.parked_targets = Some(returned_targets);
                    }
                    self.last_error = Some(err);
                    self.last_open_failure = Some(Instant::now());
                    if let Some(worker) = &self.seg_worker {
                        worker.set_active(false);
                    }
                }
            }
        } else if !demand && self.capture.is_some() {
            let deadline = *self
                .stop_deadline
                .get_or_insert_with(|| Instant::now() + CAPTURE_RELEASE_GRACE);
            if Instant::now() < deadline {
                return;
            }
            self.stop_deadline = None;
            if let Some(worker) = &self.seg_worker {
                worker.set_active(false);
            }
            if let Some(mut c) = self.capture.take() {
                let (returned_clean, returned_targets) = c.stop_returning();
                self.parked_seg_target = returned_clean;
                self.parked_targets = Some(returned_targets);
                self.last_cap_count = 0;
                self.capture_fps = 0.0;
                rb_core::trim_heap();
                tracing::info!("No preview or active consumer — physical webcam closed");
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(worker) = &self.seg_worker {
            worker.set_active(false);
        }
        if let Some(mut c) = self.capture.take() {
            let _ = c.stop_returning();
        }
        if let Some(mut w) = self.seg_worker.take() {
            w.stop();
        }
        self.seg_gate = None;
        self.seg_mask_handle = None;
        self.parked_seg_target = None;
        self.parked_targets = None;
        if let Some(mut o) = self.outputs.take() {
            o.stop();
        }
        self.preview_rx = None;
        self.last_open_failure = None;
        self.stop_deadline = None;
        self.last_demand = false;
        self.capture_fps = 0.0;
        self.output_fps = 0.0;
        rb_core::trim_heap();
    }

    pub fn take_preview_frame(&mut self) -> Option<&Frame> {
        if !self.preview_enabled || !self.window_visible {
            return None;
        }
        let rx = self.preview_rx.as_mut()?;
        rx.take_latest()
    }

    pub fn output_status(&self) -> OutputStatus {
        self.outputs
            .as_ref()
            .map(OutputManager::status)
            .unwrap_or_default()
    }

    pub fn poll_fps(&mut self) -> (f32, f32) {
        let elapsed = self.last_stat_at.elapsed().as_secs_f32();
        if elapsed >= 0.5 {
            let cap_now = self
                .capture
                .as_ref()
                .map_or(0, CaptureWorker::frames_captured);
            let out_now = self
                .outputs
                .as_ref()
                .map_or(0, OutputManager::output_frames);
            self.capture_fps = cap_now.saturating_sub(self.last_cap_count) as f32 / elapsed;
            self.output_fps = out_now.saturating_sub(self.last_out_count) as f32 / elapsed;
            self.last_cap_count = cap_now;
            self.last_out_count = out_now;
            self.last_stat_at = Instant::now();
        }
        (self.capture_fps, self.output_fps)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn bg_file_label(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| path.display().to_string())
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_bg_orders_newest_first_dedups_switches_and_removes() {
        let dir =
            std::env::temp_dir().join(format!("rustbooth_custom_bg_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("alpha.png");
        let b = dir.join("beta.png");
        let img_bytes = include_bytes!("../../../assets/icons/rustbooth-64.png");
        std::fs::write(&a, img_bytes).unwrap();
        std::fs::write(&b, img_bytes).unwrap();

        let mut engine = Engine::new(None, FxSettings::default(), false);
        engine.set_bg_image_file(&a).unwrap();
        let id_a = engine.active_custom_bg_id().unwrap();
        engine.set_bg_image_file(&b).unwrap();
        let id_b = engine.active_custom_bg_id().unwrap();
        assert_ne!(id_a, id_b);
        assert_eq!(engine.custom_bg_entries()[0].id, id_b);
        assert_eq!(engine.custom_bg_entries()[1].id, id_a);

        // Re-adding alpha moves it to front without creating a duplicate.
        engine.set_bg_image_file(&a).unwrap();
        assert_eq!(engine.custom_bg_entries().len(), 2);
        assert_eq!(engine.custom_bg_entries()[0].id, id_a);

        // Switching to preset clears active_custom_bg_id; re-selecting restores it without reordering.
        engine.set_bg_preset(BgPreset::Home).unwrap();
        assert_eq!(engine.active_custom_bg_id(), None);
        engine.select_custom_bg(id_b).unwrap();
        assert_eq!(engine.active_custom_bg_id(), Some(id_b));
        assert_eq!(engine.active_bg_preset(), None);
        assert_eq!(engine.custom_bg_entries()[0].id, id_a);

        // Removing the active custom background falls back to Office.
        assert!(engine.remove_custom_bg(id_b));
        assert_eq!(engine.active_custom_bg_id(), None);
        assert_eq!(engine.active_bg_preset(), Some(BgPreset::Office));
        assert_eq!(engine.custom_bg_entries().len(), 1);

        // Pending thumbnails include entries loaded via set_bg_image_file.
        assert!(!engine.take_pending_thumbs().is_empty());

        // Restore ignores nonexistent files and avoids duplicates.
        engine.restore_custom_bg_paths(&[a.clone(), dir.join("missing.png"), b.clone()]);
        assert_eq!(engine.custom_bg_entries().len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_window_visible_gates_preview_flag_without_clearing_toggle() {
        let mut engine = Engine::new(None, FxSettings::default(), false);
        engine.set_preview_enabled(true);
        assert!(engine.preview_enabled());
        assert!(engine.preview_flag.load(Ordering::Acquire));

        engine.set_window_visible(false);
        assert!(engine.preview_enabled(), "user toggle must stay preserved");
        assert!(!engine.preview_flag.load(Ordering::Acquire));

        engine.set_window_visible(true);
        assert!(engine.preview_enabled());
        assert!(engine.preview_flag.load(Ordering::Acquire));
    }
}
