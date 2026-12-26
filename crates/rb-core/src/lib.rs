pub mod color;
mod triple_buf;
#[cfg(target_os = "linux")]
pub mod v4l2_sys;

use std::fmt;

pub use triple_buf::{triple_buffer, TripleConsumer, TripleProducer};

/// Pixel formats actively handled by RustBooth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    Rgba8,
    Bgra8,
    Bgrx8,
    Yuy2,
    Mjpg,
}

impl PixelFormat {
    /// Bytes per row for packed uncompressed formats, or `None` for compressed formats.
    pub fn stride_for(self, width: u32) -> Option<u32> {
        match self {
            Self::Rgba8 | Self::Bgra8 | Self::Bgrx8 => width.checked_mul(4),
            Self::Yuy2 => width.checked_add(width & 1).and_then(|w| w.checked_mul(2)),
            Self::Mjpg => None,
        }
    }

    pub fn byte_len(self, width: u32, height: u32) -> Option<usize> {
        self.stride_for(width)
            .and_then(|s| (s as usize).checked_mul(height as usize))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rgba8 => "RGBA",
            Self::Bgra8 => "BGRA",
            Self::Bgrx8 => "BGRx",
            Self::Yuy2 => "YUY2",
            Self::Mjpg => "MJPG",
        }
    }
}

impl fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Video geometry and framerate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VideoMode {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
}

impl VideoMode {
    pub const HD_720P30: Self = Self {
        width: 1280,
        height: 720,
        fps_num: 30,
        fps_den: 1,
    };

    pub const VGA_480P30: Self = Self {
        width: 640,
        height: 480,
        fps_num: 30,
        fps_den: 1,
    };

    pub fn fps_f32(self) -> f32 {
        if self.fps_den == 0 {
            0.0
        } else {
            self.fps_num as f32 / self.fps_den as f32
        }
    }
}

impl fmt::Display for VideoMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.fps_den == 1 {
            write!(f, "{}x{}@{}fps", self.width, self.height, self.fps_num)
        } else {
            write!(
                f,
                "{}x{}@{:.1}fps",
                self.width,
                self.height,
                self.fps_f32()
            )
        }
    }
}

/// Reusable video frame buffer. Internally RustBooth stores `Rgba8` frames.
#[derive(Clone, Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub seq: u64,
    pub pts_ns: u64,
    pub data: Vec<u8>,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            format: PixelFormat::Rgba8,
            seq: 0,
            pts_ns: 0,
            data: Vec::new(),
        }
    }
}

impl Frame {
    pub fn ensure_rgba_capacity(&mut self, width: u32, height: u32) {
        let needed = (width as usize) * (height as usize) * 4;
        if self.data.len() != needed {
            self.data.resize(needed, 0);
        }
        self.width = width;
        self.height = height;
        self.format = PixelFormat::Rgba8;
    }

    pub fn copy_from(&mut self, src: &Frame) {
        self.width = src.width;
        self.height = src.height;
        self.format = src.format;
        self.seq = src.seq;
        self.pts_ns = src.pts_ns;
        if self.data.len() != src.data.len() {
            self.data.resize(src.data.len(), 0);
        }
        self.data.copy_from_slice(&src.data);
    }

    pub fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self
                .format
                .byte_len(self.width, self.height)
                .is_some_and(|len| self.data.len() >= len)
    }
}

/// Metadata describing an available physical capture device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraInfo {
    pub path: String,
    pub name: String,
    pub modes: Vec<(VideoMode, PixelFormat)>,
}

impl fmt::Display for CameraInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name, self.path)
    }
}

/// Runtime state of a virtual camera output backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SinkState {
    NotDetected,
    Stopped,
    WaitingForConsumer,
    Paused,
    Streaming { detail: String },
    Error(String),
}

impl fmt::Display for SinkState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotDetected => f.write_str("Not detected"),
            Self::Stopped => f.write_str("Stopped"),
            Self::WaitingForConsumer => f.write_str("Ready (no consumer)"),
            Self::Paused => f.write_str("Consumer connected (paused)"),
            Self::Streaming { detail } => write!(f, "Streaming ({detail})"),
            Self::Error(msg) => write!(f, "Error: {msg}"),
        }
    }
}

/// Status snapshot for both virtual camera outputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputStatus {
    pub pipewire: SinkState,
    pub v4l2loopback: SinkState,
}

impl Default for OutputStatus {
    fn default() -> Self {
        Self {
            pipewire: SinkState::Stopped,
            v4l2loopback: SinkState::NotDetected,
        }
    }
}

/// Basic error type shared across core interfaces.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported format: {0}")]
    UnsupportedFormat(String),
    #[error("device error: {0}")]
    Device(String),
}

/// Asks glibc to return freed multi-MB heap arenas back to the OS when idle.
pub fn trim_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim(0)` is thread-safe in glibc and releases unused top-of-heap memory.
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}
