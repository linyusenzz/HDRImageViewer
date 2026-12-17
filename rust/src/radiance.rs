//! Radiance RGBE / XYZE, decoded one scanline at a time into linear scRGB.
use super::{Image, Pixels, pixel_count};
use std::io::{self, BufRead, Error, ErrorKind::InvalidData, Read};

fn bad(message: impl Into<String>) -> Error {
    Error::new(InvalidData, message.into())
}

pub(super) fn decode(mut input: impl BufRead) -> io::Result<Image> {
    let mut header = input.by_ref().take(64 * 1024);
    let mut line = String::new();
    let mut exposure = 1.0_f64;
    let mut format = None;
    let mut signature = false;
    loop {
        let first = line.is_empty();
        line.clear();
        header.read_line(&mut line)?;
        if !line.ends_with('\n') {
            return Err(bad("Truncated or oversized Radiance header"));
        }
        if first && line.starts_with("#?") {
            signature = true;
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = line.trim().split_once('=') {
            if key.trim().eq_ignore_ascii_case("FORMAT") {
                format = Some(match value.trim().to_ascii_lowercase().as_str() {
                    "32-bit_rle_rgbe" => false,
                    "32-bit_rle_xyze" => true,
                    _ => return Err(bad("Unsupported Radiance format")),
                });
            } else if key.trim().eq_ignore_ascii_case("EXPOSURE") {
                exposure *= value
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| bad("Invalid exposure"))?;
            }
        }
    }
    if (!signature && format.is_none()) || !exposure.is_finite() || exposure <= 0.0 {
        return Err(bad("Invalid Radiance header"));
    }
    line.clear();
    header.read_line(&mut line)?;
    let tokens: Vec<_> = line.split_ascii_whitespace().collect();
    let [major, rows, minor, cols] = tokens[..] else {
        return Err(bad("Invalid Radiance dimensions"));
    };
    let axis = |name: &str| match name {
        "+X" => Ok((true, false)),
        "-X" => Ok((true, true)),
        "-Y" => Ok((false, false)),
        "+Y" => Ok((false, true)),
        _ => Err(bad("Invalid Radiance axis")),
    };
    let (transpose, flip_rows) = axis(major)?;
    let (minor_x, flip_cols) = axis(minor)?;
    if transpose == minor_x || !line.ends_with('\n') {
        return Err(bad("Invalid Radiance resolution line"));
    }
    let rows: u32 = rows.parse().map_err(|_| bad("Invalid row count"))?;
    let cols: u32 = cols.parse().map_err(|_| bad("Invalid column count"))?;
    let (width, height) = if transpose {
        (rows, cols)
    } else {
        (cols, rows)
    };
    let count = pixel_count(width, height, 16).map_err(bad)?;

    // Avoid evaluating exponentials per pixel. RGBE shares one exponent per triplet.
    let scales: [f32; 256] = std::array::from_fn(|i| {
        if i == 0 {
            0.0
        } else {
            (2.0_f64.powi(i as i32 - 136) / exposure).min(65504.0) as f32
        }
    });
    let mut row = vec![[0; 4]; cols as usize];
    let mut pixels = vec![[0.0; 4]; count];
    for r in 0..rows {
        scanline(&mut input, &mut row)?;
        let a = if flip_rows { rows - 1 - r } else { r };
        for (c, &[x, y, z, e]) in row.iter().enumerate() {
            let b = if flip_cols {
                cols - 1 - c as u32
            } else {
                c as u32
            };
            let (u, v) = if transpose { (a, b) } else { (b, a) };
            let [x, y, z] = [x, y, z].map(|m| {
                if m == 0 {
                    0.0
                } else {
                    (m as f32 + 0.5) * scales[e as usize]
                }
            });
            let rgb = if format == Some(true) {
                [
                    3.2404542 * x - 1.5371385 * y - 0.4985314 * z,
                    -0.969266 * x + 1.8760108 * y + 0.041556 * z,
                    0.0556434 * x - 0.2040259 * y + 1.0572252 * z,
                ]
            } else {
                [x, y, z]
            };
            let [red, green, blue] = rgb.map(|v| v.clamp(-65504.0, 65504.0));
            pixels[(v * width + u) as usize] = [red, green, blue, 1.0];
        }
    }
    Ok(Image {
        width,
        height,
        pixels: Pixels::ScRgb(pixels),
    })
}

fn scanline(input: &mut impl Read, row: &mut [[u8; 4]]) -> io::Result<()> {
    let mut packet = [0; 4];
    input.read_exact(&mut packet)?;
    if row.len() >= 8 && packet[..2] == [2, 2] && packet[2] < 128 {
        if u16::from_be_bytes([packet[2], packet[3]]) as usize != row.len() {
            return Err(bad("Radiance scanline width mismatch"));
        }
        // Adaptive RLE has an independent stream for each channel.
        let mut buf = [0; 128];
        for channel in 0..4 {
            let mut remaining = &mut row[..];
            while !remaining.is_empty() {
                input.read_exact(&mut buf[..1])?;
                let code = buf[0] as usize;
                let len = if code > 128 { code - 128 } else { code };
                if len == 0 || len > remaining.len() {
                    return Err(bad("Invalid Radiance RLE packet"));
                }
                let (run, tail) = remaining.split_at_mut(len);
                remaining = tail;
                if code > 128 {
                    input.read_exact(&mut buf[..1])?;
                    let value = buf[0];
                    buf[..len].fill(value);
                } else {
                    input.read_exact(&mut buf[..len])?;
                }
                for (pixel, value) in run.iter_mut().zip(&buf) {
                    pixel[channel] = *value;
                }
            }
        }
    } else {
        // Flat pixels and legacy RLE use the same four-byte packets.
        let (mut pos, mut shift) = (0, 0);
        loop {
            if packet[..3] == [1, 1, 1] {
                if pos == 0 || shift > 8 {
                    return Err(bad("Invalid Radiance repeat"));
                }
                let len = (packet[3] as usize) << shift;
                if len > row.len() - pos {
                    return Err(bad("Radiance repeat exceeds scanline"));
                }
                let previous = row[pos - 1];
                row[pos..pos + len].fill(previous);
                pos += len;
                shift += 8;
            } else {
                row[pos] = packet;
                pos += 1;
                shift = 0;
            }
            if pos == row.len() {
                break;
            }
            input.read_exact(&mut packet)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_flat_and_legacy_repeat_respect_exposure_and_axis_order() {
        let data = b"#?RADIANCE\nEXPOSURE=2\n\n+X 1 +Y 3\n\x80\0\0\x83\x01\x01\x01\x01\0\0\0\0";
        let image = decode(&data[..]).unwrap();
        assert_eq!((image.width, image.height), (1, 3));
        let Pixels::ScRgb(rgb) = image.pixels else {
            panic!()
        };
        assert_eq!(rgb[0], [0., 0., 0., 1.]);
        assert_eq!(rgb[1], [2.0078125, 0., 0., 1.]);
        assert_eq!(rgb[2], rgb[1]);
    }

    #[test]
    fn adaptive_xyze_and_truncated_input() {
        let mut data = b"#?RADIANCE\r\nFORMAT=32-bit_rle_xyze\r\n\r\n-Y 1 +X 8\r\n".to_vec();
        data.extend_from_slice(&[
            2, 2, 0, 8, 136, 128, 136, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 136, 129,
        ]);
        let Pixels::ScRgb(rgb) = decode(data.as_slice()).unwrap().pixels else {
            panic!()
        };
        assert!(rgb[7][0] > 3.0 && rgb[7][1] < 0.0);
        for end in 0..data.len() {
            assert!(decode(&data[..end]).is_err());
        }
    }

    #[test]
    fn rejects_oversized_or_corrupt_images() {
        assert!(decode(&b"#?RGBE\n\n-Y 72000 +X 100000\n"[..]).is_err());
        assert!(decode(&b"#?RGBE\n\n-Y 1 +X 1\n\x01\x01\x01\xff"[..]).is_err());
        assert!(decode(&b"#?RGBE\n\n-Y 1 +X 8\n\x02\x02\0\x08\x89\0"[..]).is_err());
    }
}
