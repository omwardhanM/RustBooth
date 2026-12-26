use std::io::Cursor;

use pipewire as pw;
use pw::spa::{
    param::{
        format::{FormatProperties, MediaSubtype, MediaType},
        video::VideoFormat,
        ParamType,
    },
    pod::{serialize::PodSerializer, ChoiceValue, Object, Pod, Property, PropertyFlags, Value},
    utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes},
};
use rb_core::PixelFormat;

pub const MAX_BUFFERS: u32 = 8;

/// Formats advertised by the PipeWire virtual camera node.
const ADVERTISED_FORMATS: &[PixelFormat] = &[
    PixelFormat::Yuy2,
    PixelFormat::Bgrx8,
    PixelFormat::Rgba8,
    PixelFormat::Bgra8,
];

/// Negotiated PipeWire stream geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NegotiatedFormat {
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub stride: u32,
}

impl NegotiatedFormat {
    pub fn period_ns(&self) -> u64 {
        let num = self.fps_num.max(1) as u64;
        let den = self.fps_den.max(1) as u64;
        den * 1_000_000_000 / num
    }
}

fn to_spa_video_format(fmt: PixelFormat) -> Option<VideoFormat> {
    match fmt {
        PixelFormat::Rgba8 => Some(VideoFormat::RGBA),
        PixelFormat::Bgra8 => Some(VideoFormat::BGRA),
        PixelFormat::Bgrx8 => Some(VideoFormat::BGRx),
        PixelFormat::Yuy2 => Some(VideoFormat::YUY2),
        PixelFormat::Mjpg => None,
    }
}

fn from_spa_video_format(fmt: VideoFormat) -> Option<PixelFormat> {
    match fmt {
        VideoFormat::RGBA => Some(PixelFormat::Rgba8),
        VideoFormat::BGRA => Some(PixelFormat::Bgra8),
        VideoFormat::BGRx => Some(PixelFormat::Bgrx8),
        VideoFormat::YUY2 => Some(PixelFormat::Yuy2),
        _ => None,
    }
}

/// Builds the full list of serialized POD params advertised when connecting the stream.
///
/// PipeWire compatibility notes:
/// - No `VideoModifier` property (presence causes GStreamer PipeWire clients to demand DMA-BUF).
/// - Plain fixed `Rectangle` sizes (OBS camera portal ignores Range/Choice sizes).
/// - `YUY2` advertises limited range 16-235 + BT.601 matrix (required by Chrome).
pub fn advertised_param_blobs(width: u32, height: u32, fps: u32) -> Vec<Vec<u8>> {
    let modes = if width == 640 && height == 480 {
        vec![(640u32, 480u32)]
    } else {
        vec![(width, height), (640, 480)]
    };

    let mut blobs = Vec::with_capacity(ADVERTISED_FORMATS.len() * modes.len() + 1);
    for &(w, h) in &modes {
        for &fmt in ADVERTISED_FORMATS {
            blobs.push(enum_format_pod(fmt, w, h, fps));
        }
    }
    blobs.push(meta_header_pod());
    blobs
}

fn enum_format_pod(format: PixelFormat, width: u32, height: u32, fps: u32) -> Vec<u8> {
    let spa_fmt = to_spa_video_format(format).expect("advertised format must map to SPA");
    let color_range = match format {
        PixelFormat::Yuy2 => pw::spa::sys::SPA_VIDEO_COLOR_RANGE_16_235,
        _ => pw::spa::sys::SPA_VIDEO_COLOR_RANGE_0_255,
    };

    let properties = vec![
        Property {
            key: FormatProperties::MediaType.as_raw(),
            flags: PropertyFlags::empty(),
            value: Value::Id(Id(MediaType::Video.as_raw())),
        },
        Property {
            key: FormatProperties::MediaSubtype.as_raw(),
            flags: PropertyFlags::empty(),
            value: Value::Id(Id(MediaSubtype::Raw.as_raw())),
        },
        Property {
            key: FormatProperties::VideoFormat.as_raw(),
            flags: PropertyFlags::empty(),
            value: Value::Id(Id(spa_fmt.as_raw())),
        },
        Property {
            key: FormatProperties::VideoSize.as_raw(),
            flags: PropertyFlags::empty(),
            value: Value::Rectangle(Rectangle { width, height }),
        },
        Property {
            key: FormatProperties::VideoFramerate.as_raw(),
            flags: PropertyFlags::empty(),
            value: Value::Fraction(Fraction {
                num: fps.max(1),
                denom: 1,
            }),
        },
        Property {
            key: FormatProperties::VideoColorRange.as_raw(),
            flags: PropertyFlags::empty(),
            value: Value::Id(Id(color_range)),
        },
        Property {
            key: FormatProperties::VideoColorMatrix.as_raw(),
            flags: PropertyFlags::empty(),
            value: Value::Id(Id(pw::spa::sys::SPA_VIDEO_COLOR_MATRIX_BT601)),
        },
        Property {
            key: FormatProperties::VideoTransferFunction.as_raw(),
            flags: PropertyFlags::empty(),
            value: Value::Id(Id(pw::spa::sys::SPA_VIDEO_TRANSFER_BT709)),
        },
        Property {
            key: FormatProperties::VideoColorPrimaries.as_raw(),
            flags: PropertyFlags::empty(),
            value: Value::Id(Id(pw::spa::sys::SPA_VIDEO_COLOR_PRIMARIES_BT709)),
        },
    ];

    serialize_pod(Value::Object(Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties,
    }))
}

/// Builds `ParamBuffers` reply without restricting `SPA_PARAM_BUFFERS_dataType`,
/// letting PipeWire negotiate `MemFd`/`MemPtr` freely (required for Chrome).
pub fn buffers_pod(stride: u32, height: u32, max_buffers: u32) -> Vec<u8> {
    let min = 2i32;
    let max = max_buffers.clamp(2, 16) as i32;
    let default = 4i32.clamp(min, max);
    let size = stride.saturating_mul(height) as i32;

    let properties = vec![
        Property {
            key: pw::spa::sys::SPA_PARAM_BUFFERS_buffers,
            flags: PropertyFlags::empty(),
            value: Value::Choice(ChoiceValue::Int(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Range { default, min, max },
            ))),
        },
        Property {
            key: pw::spa::sys::SPA_PARAM_BUFFERS_blocks,
            flags: PropertyFlags::empty(),
            value: Value::Int(1),
        },
        Property {
            key: pw::spa::sys::SPA_PARAM_BUFFERS_size,
            flags: PropertyFlags::empty(),
            value: Value::Int(size),
        },
        Property {
            key: pw::spa::sys::SPA_PARAM_BUFFERS_stride,
            flags: PropertyFlags::empty(),
            value: Value::Int(stride as i32),
        },
    ];

    serialize_pod(Value::Object(Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties,
    }))
}

pub fn meta_header_pod() -> Vec<u8> {
    let properties = vec![
        Property {
            key: pw::spa::sys::SPA_PARAM_META_type,
            flags: PropertyFlags::empty(),
            value: Value::Id(Id(pw::spa::sys::SPA_META_Header)),
        },
        Property {
            key: pw::spa::sys::SPA_PARAM_META_size,
            flags: PropertyFlags::empty(),
            value: Value::Int(std::mem::size_of::<pw::spa::sys::spa_meta_header>() as i32),
        },
    ];

    serialize_pod(Value::Object(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties,
    }))
}

pub fn parse_negotiated(param: &Pod) -> Option<NegotiatedFormat> {
    if param.type_().as_raw() != SpaTypes::Object.as_raw() {
        return None;
    }
    let mut info = libspa::param::video::VideoInfoRaw::default();
    if info.parse(param).is_err() {
        return None;
    }
    let format = from_spa_video_format(info.format())?;
    let size = info.size();
    if size.width == 0 || size.height == 0 {
        return None;
    }
    let stride = format.stride_for(size.width)?;
    let fps = info.framerate();
    Some(NegotiatedFormat {
        format,
        width: size.width,
        height: size.height,
        fps_num: fps.num.max(1),
        fps_den: fps.denom.max(1),
        stride,
    })
}

fn serialize_pod(value: Value) -> Vec<u8> {
    let mut buf = Vec::with_capacity(256);
    PodSerializer::serialize(Cursor::new(&mut buf), &value)
        .expect("SPA POD serialization must succeed");
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_format_round_trips_and_omits_modifier() {
        let blob = enum_format_pod(PixelFormat::Yuy2, 1280, 720, 30);
        let pod = Pod::from_bytes(&blob).expect("valid pod");
        let neg = parse_negotiated(pod).expect("parseable negotiated format");
        assert_eq!(neg.format, PixelFormat::Yuy2);
        assert_eq!((neg.width, neg.height), (1280, 720));
        assert_eq!((neg.fps_num, neg.fps_den), (30, 1));
        assert_eq!(neg.stride, 2560);
    }

    #[test]
    fn buffers_pod_is_valid_pod_without_datatype_restriction() {
        let blob = buffers_pod(2560, 720, MAX_BUFFERS);
        let pod = Pod::from_bytes(&blob).expect("valid buffers pod");
        let mut iter = unsafe {
            pw::spa::sys::spa_pod_prop_first(
                pod.as_raw_ptr() as *const pw::spa::sys::spa_pod_object_body,
            )
        };
        let obj = pod.as_raw_ptr() as *const pw::spa::sys::spa_pod_object;
        let body = unsafe { &(*obj).body };
        let body_size = unsafe { (*obj).pod.size };
        while unsafe { pw::spa::sys::spa_pod_prop_is_inside(body, body_size, iter) } {
            assert_ne!(
                unsafe { (*iter).key },
                pw::spa::sys::SPA_PARAM_BUFFERS_dataType
            );
            iter = unsafe { pw::spa::sys::spa_pod_prop_next(iter) };
        }
    }
}
