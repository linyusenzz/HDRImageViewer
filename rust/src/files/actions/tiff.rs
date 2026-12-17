//! Uncompressed linear scRGB TIFF matching the release writer. The Windows
//! BitmapEncoder TIFF path accepts RGBA16 UNORM but would lose HDR values.
use super::{Bitmap, Write, io};

pub(super) fn write(output: &mut impl Write, image: Bitmap) -> io::Result<()> {
    let (w, h) = (image.width, image.height);
    let count = u64::from(w) * u64::from(h);
    if count == 0
        || count > (u32::MAX - IMAGE) as u64 / 12
        || count * 16 != image.pixels.len() as u64
    {
        return Err(io::Error::other("浮点 TIFF 像素缓冲区无效"));
    }
    // One little-endian directory, followed by two triples of SHORT
    // values, two RATIONALs and a single contiguous RGB strip.
    const SHORT: u16 = 3;
    const LONG: u16 = 4;
    const RATIONAL: u16 = 5;
    const ENTRIES: u16 = 14;
    const BITS: u32 = 8 + 2 + ENTRIES as u32 * 12 + 4;
    const SAMPLE: u32 = BITS + 6;
    const X_RES: u32 = SAMPLE + 6;
    const Y_RES: u32 = X_RES + 8;
    const IMAGE: u32 = Y_RES + 8;
    let tags: [(u16, u16, u32, u32); ENTRIES as usize] = [
        (256, LONG, 1, w),
        (257, LONG, 1, h),
        (258, SHORT, 3, BITS),
        (259, SHORT, 1, 1), // no compression
        (262, SHORT, 1, 2), // RGB
        (273, LONG, 1, IMAGE),
        (277, SHORT, 1, 3),
        (278, LONG, 1, h),
        (279, LONG, 1, count as u32 * 12),
        (282, RATIONAL, 1, X_RES),
        (283, RATIONAL, 1, Y_RES),
        (284, SHORT, 1, 1), // interleaved
        (296, SHORT, 1, 2), // inches
        (339, SHORT, 3, SAMPLE),
    ];
    let mut writer = io::BufWriter::with_capacity(256 * 1024, output);
    writer.write_all(b"II*\0\x08\0\0\0")?;
    writer.write_all(&ENTRIES.to_le_bytes())?;
    for (tag, kind, size, value) in tags {
        writer.write_all(&tag.to_le_bytes())?;
        writer.write_all(&kind.to_le_bytes())?;
        writer.write_all(&size.to_le_bytes())?;
        writer.write_all(&value.to_le_bytes())?;
    }
    writer.write_all(&0u32.to_le_bytes())?; // no next directory
    for word in [32u16, 32, 32, 3, 3, 3] {
        writer.write_all(&word.to_le_bytes())?;
    }
    for word in [96u32, 1, 96, 1] {
        writer.write_all(&word.to_le_bytes())?;
    }
    // Strip the unused fourth component without another full image.
    let mut row = vec![0u8; w as usize * 12];
    for scan in image.pixels.chunks_exact(w as usize * 16) {
        for (dst, src) in row
            .as_chunks_mut::<12>()
            .0
            .iter_mut()
            .zip(scan.as_chunks::<16>().0)
        {
            dst.copy_from_slice(&src[..12]);
        }
        writer.write_all(&row)?;
    }
    writer.flush()
}
