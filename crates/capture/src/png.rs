use std::fs;
use std::path::Path;

use crate::error::CaptureError;

/// Write packed RGB888 pixels to a PNG file.
///
/// The encoder stores deflate blocks without compression. That keeps rcrcpy
/// free of a compression dependency; dump files are bigger than normal PNGs
/// but exact and quick to produce.
pub fn write_png(path: &Path, width: u32, height: u32, rgb: &[u8]) -> Result<(), CaptureError> {
    let png = encode_png(width, height, rgb)?;
    fs::write(path, png)?;
    Ok(())
}

fn encode_png(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>, CaptureError> {
    let row_bytes = width as usize * 3;
    let expected = row_bytes * height as usize;
    if width == 0 || height == 0 || rgb.len() != expected {
        return Err(CaptureError::Unsupported(format!(
            "RGB buffer is {} bytes, expected {expected} for {width}x{height}",
            rgb.len()
        )));
    }

    // Filter type 0 (none) in front of each line.
    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    for line in rgb.chunks_exact(row_bytes) {
        raw.push(0);
        raw.extend_from_slice(line);
    }

    let zlib = zlib_stored(&raw);
    let mut out = Vec::with_capacity(zlib.len() + 64);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB, deflate, no interlace
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &zlib);
    push_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// Wrap data in a zlib stream made of stored (uncompressed) deflate blocks.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 16);
    out.push(0x78); // zlib header: deflate, 32K window
    out.push(0x01);

    let mut chunks = data.chunks(65535).peekable();
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    }
    while let Some(chunk) = chunks.next() {
        let last = chunks.peek().is_none();
        out.push(if last { 0x01 } else { 0x00 });
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }

    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(kind, data).to_be_bytes());
}

fn crc32(first: &[u8], second: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (index, slot) in table.iter_mut().enumerate() {
        let mut c = index as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }

    let mut crc = 0xffff_ffffu32;
    for &byte in first.iter().chain(second.iter()) {
        crc = table[((crc ^ byte as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut a = 1u32;
    let mut b = 0u32;
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += byte as u32;
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    (b << 16) | a
}
