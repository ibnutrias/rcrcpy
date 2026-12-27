use std::sync::Arc;

use crate::error::CoreError;

/// Pixel layout of a captured frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// Bytes in memory are R, G, B, A.
    Rgba8888,
    /// Bytes in memory are B, G, R, A.
    Bgra8888,
    /// 16-bit 5-6-5 packed pixel.
    Rgb565,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Rgba8888 | Self::Bgra8888 => 4,
            Self::Rgb565 => 2,
        }
    }

    /// Default 32-bit layout. Devices must be checked at runtime; on the
    /// tested TWRP devices 32 bpp framebuffers use R, G, B, A byte order.
    pub const fn from_bits_per_pixel(bpp: u32) -> Option<Self> {
        match bpp {
            32 => Some(Self::Rgba8888),
            16 => Some(Self::Rgb565),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Rgba8888 => "RGBA8888",
            Self::Bgra8888 => "BGRA8888",
            Self::Rgb565 => "RGB565",
        }
    }
}

/// One captured frame of the device screen.
///
/// `stride` is the byte distance between two lines in `data`. It can be
/// larger than `width * bytes_per_pixel` when the framebuffer pads lines.
#[derive(Debug, Clone)]
pub struct Frame {
    width: u32,
    height: u32,
    stride: u32,
    format: PixelFormat,
    seq: u64,
    data: Arc<[u8]>,
}

impl Frame {
    pub fn new(
        width: u32,
        height: u32,
        stride: u32,
        format: PixelFormat,
        seq: u64,
        data: impl Into<Arc<[u8]>>,
    ) -> Result<Self, CoreError> {
        if width == 0 || height == 0 {
            return Err(CoreError::InvalidGeometry(
                "width and height must be non-zero".into(),
            ));
        }

        let fmt = format.name();
        let min_stride = width
            .checked_mul(format.bytes_per_pixel())
            .ok_or_else(|| CoreError::InvalidGeometry("row size overflows".into()))?;
        if stride < min_stride {
            return Err(CoreError::InvalidGeometry(format!(
                "stride {stride} is smaller than {width} px of {fmt}"
            )));
        }

        let needed = (stride as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| CoreError::InvalidGeometry("frame size overflows".into()))?;
        let data: Arc<[u8]> = data.into();
        if data.len() < needed {
            return Err(CoreError::FrameTooSmall {
                needed,
                actual: data.len(),
            });
        }

        Ok(Self {
            width,
            height,
            stride,
            format,
            seq,
            data,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn stride(&self) -> u32 {
        self.stride
    }

    pub fn format(&self) -> PixelFormat {
        self.format
    }

    /// Frame counter. Increases by one for each new frame sent by the source.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Pixels of line `y` without the stride padding.
    pub fn row(&self, y: u32) -> Option<&[u8]> {
        if y >= self.height {
            return None;
        }
        let row_bytes = self.width as usize * self.format.bytes_per_pixel() as usize;
        let start = y as usize * self.stride as usize;
        self.data.get(start..start + row_bytes)
    }
}
