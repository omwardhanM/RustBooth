use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::ptr;

use rb_core::v4l2_sys::{
    cstr_trim, sort_video_device_names, V4l2Capability, V4l2Format, V4L2_BUF_TYPE_VIDEO_CAPTURE,
    V4L2_CAP_STREAMING, V4L2_CAP_VIDEO_CAPTURE, V4L2_FIELD_ANY, V4L2_PIX_FMT_MJPEG,
    V4L2_PIX_FMT_YUYV, VIDIOC_QUERYCAP, VIDIOC_S_FMT,
};
use rb_core::{color, CameraInfo, CoreError, Frame, PixelFormat, VideoMode};

use crate::mjpg::MjpgDecoder;

const VIDIOC_ENUM_FMT: libc::c_ulong = 0xc040_5602;
const VIDIOC_REQBUFS: libc::c_ulong = 0xc014_5608;
const VIDIOC_QUERYBUF: libc::c_ulong = 0xc058_5609;
const VIDIOC_QBUF: libc::c_ulong = 0xc058_560f;
const VIDIOC_DQBUF: libc::c_ulong = 0xc058_5611;
const VIDIOC_STREAMON: libc::c_ulong = 0x4004_5612;
const VIDIOC_STREAMOFF: libc::c_ulong = 0x4004_5613;
const VIDIOC_S_PARM: libc::c_ulong = 0xc0cc_5616;
const VIDIOC_ENUM_FRAMESIZES: libc::c_ulong = 0xc02c_564a;
const VIDIOC_ENUM_FRAMEINTERVALS: libc::c_ulong = 0xc034_564b;

const V4L2_MEMORY_MMAP: u32 = 1;
const V4L2_FRMSIZE_TYPE_DISCRETE: u32 = 1;
const V4L2_FRMIVAL_TYPE_DISCRETE: u32 = 1;

#[repr(C)]
struct V4l2FmtDesc {
    index: u32,
    type_: u32,
    flags: u32,
    description: [u8; 32],
    pixelformat: u32,
    mbus_code: u32,
    reserved: [u32; 3],
}

#[repr(C)]
struct V4l2FrmSizeDiscrete {
    width: u32,
    height: u32,
}

#[repr(C)]
struct V4l2FrmSizeEnum {
    index: u32,
    pixel_format: u32,
    type_: u32,
    discrete: V4l2FrmSizeDiscrete,
    _rest: [u8; 44 - 20],
}

#[repr(C)]
struct V4l2Fract {
    numerator: u32,
    denominator: u32,
}

#[repr(C)]
struct V4l2FrmIvalEnum {
    index: u32,
    pixel_format: u32,
    width: u32,
    height: u32,
    type_: u32,
    discrete: V4l2Fract,
    _rest: [u8; 52 - 28],
}

#[repr(C)]
struct V4l2CaptureParm {
    capability: u32,
    capturemode: u32,
    timeperframe: V4l2Fract,
    extendedmode: u32,
    readbuffers: u32,
    reserved: [u32; 4],
}

#[repr(C)]
struct V4l2StreamParm {
    type_: u32,
    capture: V4l2CaptureParm,
    _rest: [u8; 200 - std::mem::size_of::<V4l2CaptureParm>()],
}

#[repr(C)]
struct V4l2RequestBuffers {
    count: u32,
    type_: u32,
    memory: u32,
    capabilities: u32,
    flags: u8,
    reserved: [u8; 3],
}

#[repr(C)]
struct V4l2Timeval {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
struct V4l2Buffer {
    index: u32,
    type_: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    _pad: u32,
    timestamp: V4l2Timeval,
    timecode: [u8; 16],
    sequence: u32,
    memory: u32,
    m_offset: u64,
    length: u32,
    reserved2: u32,
    request_fd: i32,
    _tail_pad: u32,
}

// Compile-time ABI checks verified against Linux x86_64 videodev2.h.
const _: () = assert!(std::mem::size_of::<V4l2FmtDesc>() == 64);
const _: () = assert!(std::mem::size_of::<V4l2FrmSizeEnum>() == 44);
const _: () = assert!(std::mem::size_of::<V4l2FrmIvalEnum>() == 52);
const _: () = assert!(std::mem::size_of::<V4l2StreamParm>() == 204);
const _: () = assert!(std::mem::size_of::<V4l2RequestBuffers>() == 20);
const _: () = assert!(std::mem::size_of::<V4l2Buffer>() == 88);

/// Returns true if a capture device should be excluded to avoid self-capture feedback loops.
fn is_excluded_device(driver: &str, card: &str) -> bool {
    driver == "v4l2 loopback" || card.to_ascii_lowercase().contains("rustbooth")
}

/// Enumerates physical V4L2 video capture devices under `/dev/video*`.
pub fn enumerate_cameras() -> Vec<CameraInfo> {
    let Ok(read_dir) = fs::read_dir("/dev") else {
        return Vec::new();
    };
    let mut names: Vec<String> = read_dir
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("video"))
        .collect();
    sort_video_device_names(&mut names);

    let mut out = Vec::new();
    for name in names {
        let path = format!("/dev/{name}");
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        let mut cap: V4l2Capability = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_QUERYCAP, &mut cap) } < 0 {
            continue;
        }
        let caps = cap.effective_caps();
        if caps & V4L2_CAP_VIDEO_CAPTURE == 0 || caps & V4L2_CAP_STREAMING == 0 {
            continue;
        }
        let driver = cstr_trim(&cap.driver);
        let card = cstr_trim(&cap.card);
        if is_excluded_device(&driver, &card) {
            continue;
        }
        let modes = probe_modes(&file);
        if modes.is_empty() {
            continue;
        }
        out.push(CameraInfo {
            path,
            name: if card.is_empty() { driver } else { card },
            modes,
        });
    }
    out
}

fn probe_modes(file: &File) -> Vec<(VideoMode, PixelFormat)> {
    let mut modes = Vec::new();
    for idx in 0..32u32 {
        let mut desc: V4l2FmtDesc = unsafe { std::mem::zeroed() };
        desc.index = idx;
        desc.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_ENUM_FMT, &mut desc) } < 0 {
            break;
        }
        let fmt = match desc.pixelformat {
            V4L2_PIX_FMT_MJPEG => PixelFormat::Mjpg,
            V4L2_PIX_FMT_YUYV => PixelFormat::Yuy2,
            _ => continue,
        };
        for sidx in 0..32u32 {
            let mut fs_enum: V4l2FrmSizeEnum = unsafe { std::mem::zeroed() };
            fs_enum.index = sidx;
            fs_enum.pixel_format = desc.pixelformat;
            if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_ENUM_FRAMESIZES, &mut fs_enum) } < 0 {
                break;
            }
            if fs_enum.type_ != V4L2_FRMSIZE_TYPE_DISCRETE {
                continue;
            }
            let (w, h) = (fs_enum.discrete.width, fs_enum.discrete.height);
            let (fps_num, fps_den) = probe_best_fps(file, desc.pixelformat, w, h);
            modes.push((
                VideoMode {
                    width: w,
                    height: h,
                    fps_num,
                    fps_den,
                },
                fmt,
            ));
        }
    }
    modes
}

/// Queries discrete frame intervals and picks the highest framerate up to 30 fps (or highest available).
fn probe_best_fps(file: &File, pixel_format: u32, width: u32, height: u32) -> (u32, u32) {
    let mut best: Option<(u32, u32)> = None;
    let mut best_fps = 0.0f32;
    for idx in 0..32u32 {
        let mut iv: V4l2FrmIvalEnum = unsafe { std::mem::zeroed() };
        iv.index = idx;
        iv.pixel_format = pixel_format;
        iv.width = width;
        iv.height = height;
        if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_ENUM_FRAMEINTERVALS, &mut iv) } < 0 {
            break;
        }
        if iv.type_ != V4L2_FRMIVAL_TYPE_DISCRETE || iv.discrete.numerator == 0 {
            continue;
        }
        let fps = iv.discrete.denominator as f32 / iv.discrete.numerator as f32;
        if fps <= 30.5 && fps > best_fps {
            best_fps = fps;
            best = Some((iv.discrete.denominator, iv.discrete.numerator));
        } else if best.is_none() && fps > best_fps {
            best_fps = fps;
            best = Some((iv.discrete.denominator, iv.discrete.numerator));
        }
    }
    best.unwrap_or((30, 1))
}

/// Chooses the best default camera index, preferring built-in/front/integrated
/// cameras over capture cards and tie-breaking by lowest `/dev/videoN` number.
pub fn pick_default_camera_idx(cameras: &[CameraInfo]) -> usize {
    if cameras.is_empty() {
        return 0;
    }
    const NEEDLES: [&str; 4] = ["front", "integrated", "built-in", "camera"];
    let score = |idx: usize, cam: &CameraInfo| {
        let hay = format!("{} {}", cam.name, cam.path).to_ascii_lowercase();
        let matched = NEEDLES.iter().any(|n| hay.contains(n));
        let dev_num = cam
            .path
            .strip_prefix("/dev/video")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(u32::MAX);
        (matched, u32::MAX - dev_num, usize::MAX - idx)
    };
    cameras
        .iter()
        .enumerate()
        .max_by_key(|&(i, c)| score(i, c))
        .map_or(0, |(i, _)| i)
}

/// Picks the best mode targeting `1280x720@30`:
/// 1. exact `1280x720` (`MJPG` preferred over `YUY2`),
/// 2. area closest to `1280x720` among modes `>= 24 fps` (`MJPG` preferred on ties),
/// 3. area closest to `1280x720` regardless of fps.
pub fn select_best_mode(modes: &[(VideoMode, PixelFormat)]) -> (VideoMode, PixelFormat) {
    if let Some(&m) = modes
        .iter()
        .find(|&&(m, f)| f == PixelFormat::Mjpg && m.width == 1280 && m.height == 720)
    {
        return m;
    }
    if let Some(&m) = modes
        .iter()
        .find(|&&(m, f)| f == PixelFormat::Yuy2 && m.width == 1280 && m.height == 720)
    {
        return m;
    }
    let target_area = 1280i64 * 720i64;
    let rank = |&(m, f): &(VideoMode, PixelFormat)| {
        let area_diff = ((m.width as i64 * m.height as i64) - target_area).abs();
        let fmt_rank = if f == PixelFormat::Mjpg { 1u8 } else { 0u8 };
        let fps_i = (m.fps_f32() * 10.0).round() as u32;
        (std::cmp::Reverse(area_diff), fmt_rank, fps_i)
    };
    if let Some(&m) = modes
        .iter()
        .filter(|&&(m, _)| m.fps_f32() >= 23.9)
        .max_by_key(|item| rank(item))
    {
        return m;
    }
    if let Some(&m) = modes.iter().max_by_key(|item| rank(item)) {
        return m;
    }
    (VideoMode::VGA_480P30, PixelFormat::Yuy2)
}

struct MmapBuffer {
    ptr: *mut c_void,
    len: usize,
}

// SAFETY: only accessed from the owning `V4l2Camera` thread.
unsafe impl Send for MmapBuffer {}

impl Drop for MmapBuffer {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            unsafe {
                libc::munmap(self.ptr, self.len);
            }
        }
    }
}

/// Pure-Rust V4L2 MMAP capture device.
pub struct V4l2Camera {
    file: File,
    mode: VideoMode,
    format: PixelFormat,
    bytes_per_line: usize,
    buffers: Vec<MmapBuffer>,
    mjpg: MjpgDecoder,
    streaming: bool,
}

impl V4l2Camera {
    pub fn open(info: &CameraInfo) -> Result<Self, CoreError> {
        let file = OpenOptions::new().read(true).write(true).open(&info.path)?;
        let (target_mode, target_fmt) = select_best_mode(&info.modes);
        let fourcc = match target_fmt {
            PixelFormat::Mjpg => V4L2_PIX_FMT_MJPEG,
            PixelFormat::Yuy2 => V4L2_PIX_FMT_YUYV,
            other => {
                return Err(CoreError::UnsupportedFormat(format!(
                    "cannot capture format {other}"
                )));
            }
        };

        let mut fmt: V4l2Format = unsafe { std::mem::zeroed() };
        fmt.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        fmt.pix.width = target_mode.width;
        fmt.pix.height = target_mode.height;
        fmt.pix.pixelformat = fourcc;
        fmt.pix.field = V4L2_FIELD_ANY;

        if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_S_FMT, &mut fmt) } < 0 {
            return Err(CoreError::Io(std::io::Error::last_os_error()));
        }

        if fmt.pix.width == 0 || fmt.pix.height == 0 {
            return Err(CoreError::Device(
                "camera negotiated zero-sized frame".into(),
            ));
        }
        let actual_fmt = match fmt.pix.pixelformat {
            V4L2_PIX_FMT_MJPEG => PixelFormat::Mjpg,
            V4L2_PIX_FMT_YUYV => PixelFormat::Yuy2,
            other => {
                return Err(CoreError::UnsupportedFormat(format!(
                    "camera returned unexpected fourcc 0x{other:08x}"
                )));
            }
        };

        let mut parm: V4l2StreamParm = unsafe { std::mem::zeroed() };
        parm.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        parm.capture.timeperframe = V4l2Fract {
            numerator: target_mode.fps_den.max(1),
            denominator: target_mode.fps_num.max(1),
        };
        let parm_rc = unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_S_PARM, &mut parm) };
        let (fps_num, fps_den) = if parm_rc >= 0
            && parm.capture.timeperframe.numerator > 0
            && parm.capture.timeperframe.denominator > 0
        {
            (
                parm.capture.timeperframe.denominator,
                parm.capture.timeperframe.numerator,
            )
        } else {
            (target_mode.fps_num.max(1), target_mode.fps_den.max(1))
        };

        let actual_mode = VideoMode {
            width: fmt.pix.width,
            height: fmt.pix.height,
            fps_num,
            fps_den,
        };
        let bytes_per_line = fmt.pix.bytesperline as usize;

        let mut req: V4l2RequestBuffers = unsafe { std::mem::zeroed() };
        req.count = 4;
        req.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        req.memory = V4L2_MEMORY_MMAP;
        if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_REQBUFS, &mut req) } < 0 {
            return Err(CoreError::Io(std::io::Error::last_os_error()));
        }
        if req.count < 2 {
            return Err(CoreError::Device(
                "camera allocated fewer than 2 MMAP buffers".into(),
            ));
        }

        let mut buffers = Vec::with_capacity(req.count as usize);
        for i in 0..req.count {
            let mut buf: V4l2Buffer = unsafe { std::mem::zeroed() };
            buf.index = i;
            buf.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            buf.memory = V4L2_MEMORY_MMAP;
            if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_QUERYBUF, &mut buf) } < 0 {
                return Err(CoreError::Io(std::io::Error::last_os_error()));
            }
            let ptr = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    buf.length as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    buf.m_offset as i64,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err(CoreError::Io(std::io::Error::last_os_error()));
            }
            buffers.push(MmapBuffer {
                ptr,
                len: buf.length as usize,
            });

            if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_QBUF, &mut buf) } < 0 {
                return Err(CoreError::Io(std::io::Error::last_os_error()));
            }
        }

        let mut ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_STREAMON, &mut ty) } < 0 {
            return Err(CoreError::Io(std::io::Error::last_os_error()));
        }

        tracing::info!(
            "Opened {} ({}) at {} {}",
            info.name,
            info.path,
            actual_mode,
            actual_fmt
        );

        Ok(Self {
            file,
            mode: actual_mode,
            format: actual_fmt,
            bytes_per_line,
            buffers,
            mjpg: MjpgDecoder::new(),
            streaming: true,
        })
    }

    pub fn active_mode(&self) -> VideoMode {
        self.mode
    }

    pub fn active_format(&self) -> PixelFormat {
        self.format
    }

    /// Waits up to `timeout_ms` for the next frame and decodes it as `Rgba8` into `out`.
    /// Returns `Ok(false)` on poll timeout or dropped corrupt MJPEG frame.
    pub fn next_frame_timeout(&mut self, out: &mut Frame, timeout_ms: i32) -> Result<bool, CoreError> {
        let mut pfd = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok(false);
            }
            return Err(CoreError::Io(err));
        }
        if ready == 0 || (pfd.revents & libc::POLLIN == 0) {
            return Ok(false);
        }

        let mut buf: V4l2Buffer = unsafe { std::mem::zeroed() };
        buf.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        buf.memory = V4L2_MEMORY_MMAP;
        if unsafe { libc::ioctl(self.file.as_raw_fd(), VIDIOC_DQBUF, &mut buf) } < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock {
                return Ok(false);
            }
            return Err(CoreError::Io(err));
        }

        let idx = buf.index as usize;
        if idx >= self.buffers.len() {
            return Err(CoreError::Device(format!(
                "driver returned out-of-range buffer index {idx} (len {})",
                self.buffers.len()
            )));
        }
        let used = (buf.bytesused as usize).min(self.buffers[idx].len);
        let decode_result = {
            let raw =
                unsafe { std::slice::from_raw_parts(self.buffers[idx].ptr as *const u8, used) };
            match self.format {
                PixelFormat::Mjpg => match self.mjpg.decode_into(raw, &mut out.data) {
                    Ok((w, h)) => {
                        out.width = w;
                        out.height = h;
                        out.format = PixelFormat::Rgba8;
                        Ok(true)
                    }
                    Err(msg) => {
                        tracing::debug!("Dropped corrupt MJPEG frame: {msg}");
                        Ok(false)
                    }
                },
                PixelFormat::Yuy2 => {
                    let stride = self.bytes_per_line.max((self.mode.width as usize) * 2);
                    if raw.len() < stride.saturating_mul(self.mode.height as usize) {
                        Ok(false)
                    } else {
                        out.ensure_rgba_capacity(self.mode.width, self.mode.height);
                        color::yuy2_to_rgba(
                            raw,
                            stride,
                            self.mode.width,
                            self.mode.height,
                            &mut out.data,
                        );
                        Ok(true)
                    }
                }
                _ => Ok(false),
            }
        };

        if unsafe { libc::ioctl(self.file.as_raw_fd(), VIDIOC_QBUF, &mut buf) } < 0 {
            return Err(CoreError::Io(std::io::Error::last_os_error()));
        }

        if matches!(decode_result, Ok(true)) {
            out.seq = buf.sequence as u64;
            out.pts_ns = (buf.timestamp.tv_sec.max(0) as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add((buf.timestamp.tv_usec.max(0) as u64).saturating_mul(1_000));
        }
        decode_result
    }
}

impl Drop for V4l2Camera {
    fn drop(&mut self) {
        if self.streaming {
            let mut ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            let _ = unsafe { libc::ioctl(self.file.as_raw_fd(), VIDIOC_STREAMOFF, &mut ty) };
            self.streaming = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_loopback_and_rustbooth_nodes() {
        assert!(is_excluded_device("v4l2 loopback", "OBS Virtual Camera"));
        assert!(is_excluded_device("uvcvideo", "RustBooth Virtual Camera"));
        assert!(!is_excluded_device("uvcvideo", "Integrated_Webcam_HD"));
    }

    #[test]
    fn prefers_720p_mjpg_over_vga_yuy2() {
        let modes = vec![
            (VideoMode::VGA_480P30, PixelFormat::Yuy2),
            (VideoMode::HD_720P30, PixelFormat::Mjpg),
        ];
        assert_eq!(
            select_best_mode(&modes),
            (VideoMode::HD_720P30, PixelFormat::Mjpg)
        );
    }

    #[test]
    fn fallback_gates_on_smooth_fps_and_closest_area() {
        let slow_hd = VideoMode {
            width: 1280,
            height: 800,
            fps_num: 10,
            fps_den: 1,
        };
        let smooth_vga = VideoMode::VGA_480P30;
        assert_eq!(
            select_best_mode(&[(slow_hd, PixelFormat::Yuy2), (smooth_vga, PixelFormat::Yuy2)]),
            (smooth_vga, PixelFormat::Yuy2)
        );
    }

    #[test]
    fn picks_integrated_camera_with_lowest_node_number() {
        let cams = vec![
            CameraInfo {
                path: "/dev/video8".into(),
                name: "HDMI Capture".into(),
                modes: vec![],
            },
            CameraInfo {
                path: "/dev/video4".into(),
                name: "Integrated Webcam".into(),
                modes: vec![],
            },
            CameraInfo {
                path: "/dev/video2".into(),
                name: "Front Camera".into(),
                modes: vec![],
            },
        ];
        assert_eq!(pick_default_camera_idx(&cams), 2);
    }
}
