use rcrcpy_core::{CoreError, Frame, PixelFormat};

use crate::error::CaptureError;

/// Convert a frame to packed RGB888 bytes. Alpha is dropped.
///
/// The output is `width * height * 3` bytes with no line padding.
pub fn frame_to_rgb(frame: &Frame) -> Result<Vec<u8>, CaptureError> {
    let width = frame.width() as usize;
    let height = frame.height() as usize;
    let mut out = vec![0u8; width * height * 3];

    for y in 0..height {
        let row = frame_row(frame, y)?;
        let dst = &mut out[y * width * 3..(y + 1) * width * 3];
        for x in 0..width {
            let [r, g, b] = rgb_at(frame.format(), row, x);
            dst[x * 3] = r;
            dst[x * 3 + 1] = g;
            dst[x * 3 + 2] = b;
        }
    }

    Ok(out)
}

/// Convert a frame to packed RGBA8888 bytes with full opacity.
///
/// The output is `width * height * 4` bytes with no line padding. The GUI
/// renderer takes RGBA image data, and recovery screens never show
/// framebuffer alpha, so every pixel gets alpha 255.
pub fn frame_to_rgba(frame: &Frame) -> Result<Vec<u8>, CaptureError> {
    let width = frame.width() as usize;
    let height = frame.height() as usize;
    let mut out = vec![0u8; width * height * 4];

    for y in 0..height {
        let row = frame_row(frame, y)?;
        let dst = &mut out[y * width * 4..(y + 1) * width * 4];
        for x in 0..width {
            let [r, g, b] = rgb_at(frame.format(), row, x);
            dst[x * 4] = r;
            dst[x * 4 + 1] = g;
            dst[x * 4 + 2] = b;
            dst[x * 4 + 3] = 255;
        }
    }

    Ok(out)
}

fn frame_row(frame: &Frame, y: usize) -> Result<&[u8], CaptureError> {
    frame.row(y as u32).ok_or_else(|| {
        CaptureError::Core(CoreError::InvalidGeometry(format!(
            "row {y} is outside the frame"
        )))
    })
}

/// Read one pixel as R, G, B.
fn rgb_at(format: PixelFormat, row: &[u8], x: usize) -> [u8; 3] {
    match format {
        PixelFormat::Rgba8888 => {
            let px = &row[x * 4..x * 4 + 4];
            [px[0], px[1], px[2]]
        }
        PixelFormat::Bgra8888 => {
            let px = &row[x * 4..x * 4 + 4];
            [px[2], px[1], px[0]]
        }
        PixelFormat::Rgb565 => {
            let value = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
            let r = (value >> 11) & 0x1f;
            let g = (value >> 5) & 0x3f;
            let b = value & 0x1f;
            [
                ((r * 255 + 15) / 31) as u8,
                ((g * 255 + 31) / 63) as u8,
                ((b * 255 + 15) / 31) as u8,
            ]
        }
    }
}
