//! Minimal shared Linux V4L2 ABI definitions with compile-time size assertions (x86_64/aarch64).

pub const VIDIOC_QUERYCAP: libc::c_ulong = 0x8068_5600;
pub const VIDIOC_S_FMT: libc::c_ulong = 0xc0d0_5605;

pub const V4L2_CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
pub const V4L2_CAP_VIDEO_OUTPUT: u32 = 0x0000_0002;
pub const V4L2_CAP_STREAMING: u32 = 0x0400_0000;
pub const V4L2_CAP_DEVICE_CAPS: u32 = 0x8000_0000;

pub const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
pub const V4L2_BUF_TYPE_VIDEO_OUTPUT: u32 = 2;

pub const V4L2_FIELD_ANY: u32 = 0;
pub const V4L2_FIELD_NONE: u32 = 1;

pub const V4L2_PIX_FMT_MJPEG: u32 = u32::from_le_bytes(*b"MJPG");
pub const V4L2_PIX_FMT_YUYV: u32 = u32::from_le_bytes(*b"YUYV");

#[repr(C)]
pub struct V4l2Capability {
    pub driver: [u8; 16],
    pub card: [u8; 32],
    pub bus_info: [u8; 32],
    pub version: u32,
    pub capabilities: u32,
    pub device_caps: u32,
    pub reserved: [u32; 3],
}

impl V4l2Capability {
    pub fn effective_caps(&self) -> u32 {
        if self.capabilities & V4L2_CAP_DEVICE_CAPS != 0 {
            self.device_caps
        } else {
            self.capabilities
        }
    }
}

#[repr(C)]
pub struct V4l2PixFormat {
    pub width: u32,
    pub height: u32,
    pub pixelformat: u32,
    pub field: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
    pub colorspace: u32,
    pub priv_: u32,
    pub flags: u32,
    pub enc_or_ycbcr: u32,
    pub quantization: u32,
    pub xfer_func: u32,
}

#[repr(C)]
pub struct V4l2Format {
    pub type_: u32,
    pub _pad: u32,
    pub pix: V4l2PixFormat,
    pub _rest: [u8; 200 - std::mem::size_of::<V4l2PixFormat>()],
}

// Compile-time ABI checks verified against Linux x86_64 videodev2.h.
const _: () = assert!(std::mem::size_of::<V4l2Capability>() == 104);
const _: () = assert!(std::mem::size_of::<V4l2PixFormat>() == 48);
const _: () = assert!(std::mem::size_of::<V4l2Format>() == 208);

pub fn cstr_trim(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

/// Sorts `/dev/video*` basenames numerically so `video2` precedes `video10`.
pub fn sort_video_device_names(names: &mut [String]) {
    names.sort_by_key(|n| {
        n.strip_prefix("video")
            .and_then(|s| s.parse::<u32>().ok())
            .map_or((1, u32::MAX), |num| (0, num))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v4l2_abi_offsets_and_constants_match_linux_64bit() {
        assert_eq!(std::mem::size_of::<V4l2Capability>(), 104);
        assert_eq!(std::mem::offset_of!(V4l2Capability, version), 80);
        assert_eq!(std::mem::offset_of!(V4l2Capability, capabilities), 84);
        assert_eq!(std::mem::offset_of!(V4l2Capability, device_caps), 88);

        assert_eq!(std::mem::size_of::<V4l2PixFormat>(), 48);
        assert_eq!(std::mem::offset_of!(V4l2PixFormat, bytesperline), 16);
        assert_eq!(std::mem::offset_of!(V4l2PixFormat, sizeimage), 20);
        assert_eq!(std::mem::offset_of!(V4l2PixFormat, colorspace), 24);

        assert_eq!(std::mem::size_of::<V4l2Format>(), 208);
        assert_eq!(std::mem::offset_of!(V4l2Format, pix), 8);
        assert_eq!(VIDIOC_QUERYCAP, 0x8068_5600);
        assert_eq!(VIDIOC_S_FMT, 0xc0d0_5605);
    }

    #[test]
    fn effective_caps_and_cstr_trim_handle_edge_cases() {
        let mut cap = V4l2Capability {
            driver: [0; 16],
            card: [0; 32],
            bus_info: [0; 32],
            version: 0,
            capabilities: V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_VIDEO_OUTPUT,
            device_caps: V4L2_CAP_VIDEO_CAPTURE,
            reserved: [0; 3],
        };
        assert_eq!(
            cap.effective_caps(),
            V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_VIDEO_OUTPUT
        );
        cap.capabilities |= V4L2_CAP_DEVICE_CAPS;
        assert_eq!(cap.effective_caps(), V4L2_CAP_VIDEO_CAPTURE);

        assert_eq!(cstr_trim(b"usb-cam\0junk"), "usb-cam");
        assert_eq!(cstr_trim(b"  no-nul-bytes  "), "no-nul-bytes");
        assert_eq!(cstr_trim(&[0xFF, 0xFE, 0x00]), "\u{FFFD}\u{FFFD}");
    }

    #[test]
    fn sorts_video_nodes_numerically() {
        let mut names = vec![
            "video10".into(),
            "video2".into(),
            "vbi0".into(),
            "video".into(),
            "video0".into(),
            "video1".into(),
            "video100".into(),
        ];
        sort_video_device_names(&mut names);
        assert_eq!(
            &names[..5],
            &["video0", "video1", "video2", "video10", "video100"]
        );
    }
}
