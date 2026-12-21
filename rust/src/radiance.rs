//! Radiance RGBE / XYZE, decoded one scanline at a time into scene-linear RGBA16F.
use super::{
    Image, Load, MAX_SOURCE_SIDE, Pixels, Scratch, partition, pixel_count, pixel_workers,
    plane_size,
};
use crate::exr::f32_to_half;
use std::io::{self, BufRead, Error, ErrorKind::InvalidData, Read};
use std::mem::MaybeUninit;

const MAX_HEADER_BYTES: u64 = 64 * 1024;
const MAX_PREVIEW_SOURCE_PIXELS: u64 = 268_435_456;
const OPAQUE_ALPHA_HALF: u16 = 0x3c00;

fn bad(message: impl Into<String>) -> Error {
    Error::new(InvalidData, message.into())
}

fn read_header_line(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> io::Result<()> {
    buf.clear();
    let n = reader.read_until(b'\n', buf)?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return Err(bad("Truncated or oversized Radiance header"));
    }
    buf.pop();
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct BoxSpan {
    i0: u32,
    w0: f32,
    i1: u32,
    w1: f32,
}

fn build_box_spans(src_len: u32, dst_len: u32) -> Vec<BoxSpan> {
    let inv_scale = f64::from(dst_len) / f64::from(src_len);
    (0..src_len)
        .map(|i| {
            let u0 = f64::from(i) * inv_scale;
            let u1 = f64::from(i + 1) * inv_scale;
            let d0 = (u0.floor() as u32).min(dst_len - 1);
            let boundary = f64::from(d0 + 1);
            if u1 <= boundary || d0 >= dst_len - 1 {
                BoxSpan {
                    i0: d0,
                    w0: (u1 - u0) as f32,
                    i1: d0,
                    w1: 0.0,
                }
            } else {
                BoxSpan {
                    i0: d0,
                    w0: (boundary - u0).max(0.0) as f32,
                    i1: d0 + 1,
                    w1: (u1 - boundary).max(0.0) as f32,
                }
            }
        })
        .collect()
}

pub(super) fn decode(
    mut input: impl BufRead,
    max_side: Option<u32>,
    limit: Option<u64>,
    scratch: &Scratch,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Load<Image>> {
    let mut header = input.by_ref().take(MAX_HEADER_BYTES);
    let mut line = Vec::with_capacity(128);
    let mut exposure = 1.0_f64;
    let mut format = None;
    let mut signature = false;
    let mut line_index = 0usize;
    loop {
        read_header_line(&mut header, &mut line)?;
        if line.is_empty() {
            break;
        }
        if line_index == 0 && line.starts_with(b"#?") {
            signature = true;
            line_index += 1;
            continue;
        }
        line_index += 1;
        if line.starts_with(b"#") {
            continue;
        }
        if let Some(eq) = line.iter().position(|&b| b == b'=') {
            let key = line[..eq].trim_ascii();
            let value = line[eq + 1..].trim_ascii();
            if key.eq_ignore_ascii_case(b"FORMAT") {
                format = Some(if value.eq_ignore_ascii_case(b"32-bit_rle_rgbe") {
                    false
                } else if value.eq_ignore_ascii_case(b"32-bit_rle_xyze") {
                    true
                } else {
                    return Err(bad("Unsupported Radiance format"));
                });
            } else if key.eq_ignore_ascii_case(b"EXPOSURE")
                && let Ok(text) = std::str::from_utf8(value)
                && let Ok(parsed) = text.parse::<f64>()
                && parsed.is_finite()
                && parsed > 0.0
            {
                let next = exposure * parsed;
                if next.is_finite() && next > 0.0 {
                    exposure = next;
                }
            }
        }
    }
    if !signature && format.is_none() {
        return Err(bad("Invalid Radiance header"));
    }
    read_header_line(&mut header, &mut line)?;
    let res = std::str::from_utf8(&line).map_err(|_| bad("Invalid Radiance resolution line"))?;
    let tokens: Vec<_> = res.split_ascii_whitespace().collect();
    let [major, rows_str, minor, cols_str] = tokens[..] else {
        return Err(bad("Invalid Radiance dimensions"));
    };
    let axis = |name: &str| match name.as_bytes() {
        [b'+', b'X' | b'x'] => Ok((true, false)),
        [b'-', b'X' | b'x'] => Ok((true, true)),
        [b'-', b'Y' | b'y'] => Ok((false, false)),
        [b'+', b'Y' | b'y'] => Ok((false, true)),
        _ => Err(bad("Invalid Radiance axis")),
    };
    let (transpose, flip_rows) = axis(major)?;
    let (minor_x, flip_cols) = axis(minor)?;
    if transpose == minor_x {
        return Err(bad("Invalid Radiance resolution line"));
    }
    let parse_dim = |s: &str, msg: &str| -> io::Result<u32> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad(msg));
        }
        s.parse::<u32>()
            .ok()
            .filter(|&v| v > 0)
            .ok_or_else(|| bad(msg))
    };
    let rows = parse_dim(rows_str, "Invalid row count")?;
    let cols = parse_dim(cols_str, "Invalid column count")?;
    let (width, height) = if transpose {
        (rows, cols)
    } else {
        (cols, rows)
    };
    let target = max_side
        .filter(|&side| side > 0 && width.max(height) > side)
        .map(|side| {
            let max = width.max(height);
            let scale = f64::from(side) / f64::from(max);
            (
                ((f64::from(width) * scale).round() as u32).max(1),
                ((f64::from(height) * scale).round() as u32).max(1),
            )
        });
    let (out_width, out_height) = target.unwrap_or((width, height));
    if target.is_some()
        && (!(1..=MAX_SOURCE_SIDE).contains(&width)
            || !(1..=MAX_SOURCE_SIDE).contains(&height)
            || u64::from(width) * u64::from(height) > MAX_PREVIEW_SOURCE_PIXELS)
    {
        return Err(bad(format!(
            "Image dimensions exceed preview limits ({width} × {height})"
        )));
    }
    let count = pixel_count(out_width, out_height, 8).map_err(bad)?;
    if let Some(available) = limit {
        let bytes = plane_size(out_width, out_height, 8, false);
        if bytes > available {
            return Ok(Load::OverBudget(bytes));
        }
    }

    let xyze = format == Some(true);
    // Avoid evaluating exponentials per pixel. RGBE shares one exponent per triplet.
    let scales: [f32; 256] = std::array::from_fn(|i| {
        if i == 0 {
            0.0
        } else {
            (2.0_f64.powi(i as i32 - 136) / exposure).min(65504.0) as f32
        }
    });
    let mut half = scratch.word_buffer(count * 4);
    let pixels = half.spare_capacity_mut()[..count * 4]
        .as_chunks_mut::<4>()
        .0;
    let layout = Layout {
        rows: rows as usize,
        cols: cols as usize,
        transpose,
        flip_rows,
        flip_cols,
    };
    if target.is_some() {
        let mut row = vec![[MaybeUninit::uninit(); 4]; cols as usize];
        let decode_rgb = if xyze { rgb::<true> } else { rgb::<false> };
        let x_map = build_box_spans(width, out_width);
        let y_map = build_box_spans(height, out_height);
        let mut accum = vec![[0.0_f32; 4]; count];
        for r in 0..rows {
            // Preserve the source order of additions for the preview filter.
            let row = layout.read_rows(&mut input, r as usize, &mut row, false, cancelled)?;
            let a = if flip_rows { rows - 1 - r } else { r };
            for (c, &rgbe) in row.iter().enumerate() {
                let b = if flip_cols {
                    cols - 1 - c as u32
                } else {
                    c as u32
                };
                let (u, v) = if transpose { (a, b) } else { (b, a) };
                let [red, green, blue] = decode_rgb(rgbe, &scales);
                let xs = x_map[u as usize];
                let ys = y_map[v as usize];
                let mut add = |dx: u32, dy: u32, w: f32| {
                    if w > 0.0 {
                        let cell = &mut accum[(dy * out_width + dx) as usize];
                        cell[0] += red * w;
                        cell[1] += green * w;
                        cell[2] += blue * w;
                        cell[3] += w;
                    }
                };
                add(xs.i0, ys.i0, xs.w0 * ys.w0);
                if xs.w1 > 0.0 {
                    add(xs.i1, ys.i0, xs.w1 * ys.w0);
                }
                if ys.w1 > 0.0 {
                    add(xs.i0, ys.i1, xs.w0 * ys.w1);
                    if xs.w1 > 0.0 {
                        add(xs.i1, ys.i1, xs.w1 * ys.w1);
                    }
                }
            }
        }
        for (dst, &[sr, sg, sb, sw]) in pixels.iter_mut().zip(&accum) {
            let inv_w = if sw > 0.0 { 1.0 / sw } else { 0.0 };
            *dst = [
                f32_to_half(sr * inv_w),
                f32_to_half(sg * inv_w),
                f32_to_half(sb * inv_w),
                OPAQUE_ALPHA_HALF,
            ]
            .map(MaybeUninit::new);
        }
    } else if xyze {
        layout.full::<true>(pixels, &scales, &mut input, cancelled)?;
    } else {
        layout.full::<false>(pixels, &scales, &mut input, cancelled)?;
    }
    // SAFETY: the preview initializes every accumulator's RGBA output. Full
    // decode fills each row exactly once, including transposed/flipped axes.
    // Truncation, cancellation and worker failure all exit before this point.
    unsafe { half.set_len(count * 4) };
    Ok(Load::Ready(Image {
        width: out_width,
        height: out_height,
        has_alpha: false,
        pixels: Pixels::Half(half, 0.0),
    }))
}

#[inline]
fn rgb<const XYZE: bool>([x, y, z, e]: [u8; 4], scales: &[f32; 256]) -> [f32; 3] {
    let scale = scales[e as usize];
    if scale == 0.0 {
        return [0.0; 3];
    }
    let x = if x == 0 {
        0.0
    } else {
        (x as f32 + 0.5) * scale
    };
    let y = if y == 0 {
        0.0
    } else {
        (y as f32 + 0.5) * scale
    };
    let z = if z == 0 {
        0.0
    } else {
        (z as f32 + 0.5) * scale
    };
    let rgb = if XYZE {
        [
            3.2404542 * x - 1.5371385 * y - 0.4985314 * z,
            -0.969266 * x + 1.8760108 * y + 0.041556 * z,
            0.0556434 * x - 0.2040259 * y + 1.0572252 * z,
        ]
    } else {
        [x, y, z]
    };
    rgb.map(|v| v.clamp(-65504.0, 65504.0))
}

type Pixel = [MaybeUninit<u16>; 4];
type Rgbe = [MaybeUninit<u8>; 4];

struct Layout {
    rows: usize,
    cols: usize,
    transpose: bool,
    flip_rows: bool,
    flip_cols: bool,
}

impl Layout {
    fn read_rows<'a>(
        &self,
        input: &mut impl BufRead,
        start: usize,
        buffer: &'a mut [Rgbe],
        orient: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<&'a [[u8; 4]]> {
        let n = buffer.len() / self.cols;
        assert_eq!(buffer.len(), n * self.cols);
        for i in 0..n {
            if (start + i).is_multiple_of(64) && cancelled() {
                return Err(io::Error::other(tr!(LoadingCancelled)));
            }
            let j = if orient && self.flip_rows {
                n - 1 - i
            } else {
                i
            };
            let row = &mut buffer[j * self.cols..(j + 1) * self.cols];
            scanline(input, row)?;
            if orient && self.flip_cols {
                row.reverse();
            }
        }
        // SAFETY: every scanline either returns an error or writes all four
        // channels of each pixel. Reversing the row order is a permutation.
        Ok(unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), buffer.len()) })
    }

    fn full<const XYZE: bool>(
        &self,
        pixels: &mut [Pixel],
        scales: &[f32; 256],
        input: &mut impl BufRead,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let Self {
            rows,
            cols,
            transpose,
            flip_rows,
            ..
        } = *self;
        let workers = pixel_workers(pixels.len());
        // Decode RLE serially into bounded groups of complete scanlines.
        // For a single worker keep the one-row footprint.
        let batch = if workers == 1 {
            1
        } else {
            (1_048_576 / cols).min(rows)
        };
        let mut buffer = vec![[MaybeUninit::uninit(); 4]; batch * cols];
        let convert = |p| {
            let [r, g, b] = rgb::<XYZE>(p, scales);
            [
                f32_to_half(r),
                f32_to_half(g),
                f32_to_half(b),
                OPAQUE_ALPHA_HALF,
            ]
            .map(MaybeUninit::new)
        };
        for start in (0..rows).step_by(batch) {
            let n = batch.min(rows - start);
            let buf = self.read_rows(input, start, &mut buffer[..n * cols], true, cancelled)?;
            let offset = if flip_rows { rows - start - n } else { start };
            if transpose {
                // Destination rows are independent, even when the scanlines
                // are columns. Write only this group's contiguous span.
                partition(pixels, cols.div_ceil(workers) * rows, |index, part| {
                    for (j, row) in part.chunks_exact_mut(rows).enumerate() {
                        let col = index / rows + j;
                        for (i, dst) in row[offset..offset + n].iter_mut().enumerate() {
                            *dst = convert(buf[i * cols + col]);
                        }
                    }
                });
            } else {
                let dst = &mut pixels[offset * cols..(offset + n) * cols];
                partition(dst, buf.len().div_ceil(workers), |index, part| {
                    for (dst, &src) in part.iter_mut().zip(&buf[index..]) {
                        *dst = convert(src);
                    }
                });
            }
        }
        Ok(())
    }
}

#[inline]
fn read_packet<const N: usize>(input: &mut impl BufRead) -> io::Result<[u8; N]> {
    if let Some(&bytes) = input.fill_buf()?.first_chunk::<N>() {
        input.consume(N);
        return Ok(bytes);
    }
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn scanline(input: &mut impl BufRead, row: &mut [Rgbe]) -> io::Result<()> {
    let mut packet = read_packet::<4>(input)?;
    if (8..=0x7fff).contains(&row.len()) && packet[..2] == [2, 2] && packet[2] < 128 {
        if u16::from_be_bytes([packet[2], packet[3]]) as usize != row.len() {
            return Err(bad("Radiance scanline width mismatch"));
        }
        // Adaptive RLE has an independent stream for each channel.
        for channel in 0..4 {
            let mut remaining = &mut row[..];
            while !remaining.is_empty() {
                let code = read_packet::<1>(input)?[0] as usize;
                let len = if code > 128 { code - 128 } else { code };
                if len == 0 || len > remaining.len() {
                    return Err(bad("Invalid Radiance RLE packet"));
                }
                let (run, tail) = remaining.split_at_mut(len);
                remaining = tail;
                if code > 128 {
                    let [value] = read_packet(input)?;
                    for pixel in run {
                        pixel[channel].write(value);
                    }
                } else {
                    let mut literal = run;
                    while !literal.is_empty() {
                        let bytes = input.fill_buf()?;
                        if bytes.is_empty() {
                            return Err(io::ErrorKind::UnexpectedEof.into());
                        }
                        let take = bytes.len().min(literal.len());
                        let (part, tail) = literal.split_at_mut(take);
                        for (pixel, &value) in part.iter_mut().zip(bytes) {
                            pixel[channel].write(value);
                        }
                        input.consume(take);
                        literal = tail;
                    }
                }
            }
        }
    } else {
        // Flat pixels and legacy RLE use the same four-byte packets.
        let (mut pos, mut shift) = (0usize, 0u32);
        loop {
            if packet[..3] == [1, 1, 1] {
                if pos == 0 || shift > 24 {
                    return Err(bad("Invalid Radiance repeat"));
                }
                let len = u64::from(packet[3]) << shift;
                if len > (row.len() - pos) as u64 {
                    return Err(bad("Radiance repeat exceeds scanline"));
                }
                let len = len as usize;
                let previous = row[pos - 1];
                row[pos..pos + len].fill(previous);
                pos += len;
                shift += 8;
            } else {
                row[pos] = packet.map(MaybeUninit::new);
                pos += 1;
                shift = 0;
            }
            if pos == row.len() {
                break;
            }
            // Process runs of flat RGBE values in the current buffer.
            // A legacy repeat or a split packet returns to the slow path.
            let bytes = input.fill_buf()?;
            let mut used = 0;
            for (&value, dst) in bytes.as_chunks::<4>().0.iter().zip(&mut row[pos..]) {
                if value[..3] == [1, 1, 1] {
                    break;
                }
                *dst = value.map(MaybeUninit::new);
                used += 1;
            }
            if used != 0 {
                input.consume(used * 4);
                pos += used;
                shift = 0;
                if pos == row.len() {
                    break;
                }
            }
            packet = read_packet(input)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exr::half_to_f32;

    fn decode(
        input: impl BufRead,
        max_side: Option<u32>,
        limit: Option<u64>,
    ) -> io::Result<Load<Image>> {
        super::decode(input, max_side, limit, &Scratch::default(), &|| false)
    }

    fn half_rgba(image: Image) -> Vec<[f32; 4]> {
        assert!(!image.has_alpha);
        let Pixels::Half(half, gamut) = image.pixels else {
            panic!("expected scene-linear Pixels::Half");
        };
        assert_eq!(gamut, 0.0);
        assert_eq!(half.len(), (image.width * image.height * 4) as usize);
        half.as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                assert_eq!(p[3], OPAQUE_ALPHA_HALF);
                p.map(half_to_f32)
            })
            .collect()
    }

    #[test]
    fn cancelled_after_64_scanlines_in_full_and_preview() {
        let mut data = b"#?RGBE\n\n-Y 65 +X 1\n".to_vec();
        let prefix = data.len();
        data.extend([128, 64, 32, 129].repeat(65));
        for side in [None, Some(1)] {
            let mut input = std::io::Cursor::new(&data);
            let polls = std::cell::Cell::new(0);
            let result = super::decode(&mut input, side, None, &Scratch::default(), &|| {
                polls.set(polls.get() + 1);
                polls.get() == 2
            });
            assert!(result.is_err());
            assert_eq!(input.position() as usize, prefix + 64 * 4);
        }
    }

    #[test]
    fn parallel_rows_flip_transpose_and_reuse_the_output_even_across_batches() {
        let scratch = Scratch::default();
        let (rows, cols) = (1031usize, 1024usize);
        let input = vec![0xbeef; rows * cols * 4];
        let ptr = input.as_ptr();
        scratch.recycle(input);
        for (axis, transpose) in [("+Y 1031 -X 1024", false), ("-X 1031 +Y 1024", true)] {
            let mut data = format!("#?RGBE\n\n{axis}\n").into_bytes();
            for r in 0..rows {
                for c in 0..cols {
                    data.extend([r as u8, c as u8, 0, 129]);
                }
            }
            let result = super::decode(
                std::io::BufReader::with_capacity(8191, data.as_slice()),
                None,
                None,
                &scratch,
                &|| false,
            )
            .unwrap()
            .ready()
            .unwrap();
            let Pixels::Half(words, _) = result.pixels else {
                panic!()
            };
            assert_eq!(ptr, words.as_ptr());
            let value = |x: usize| {
                if x as u8 == 0 {
                    0
                } else {
                    f32_to_half((x as u8 as f32 + 0.5) / 128.)
                }
            };
            for r in 0..rows {
                for c in 0..cols {
                    let i = if transpose {
                        c * rows + r
                    } else {
                        r * cols + c
                    };
                    assert_eq!(
                        words[i * 4..i * 4 + 4],
                        [
                            value(rows - 1 - r),
                            value(cols - 1 - c),
                            0,
                            OPAQUE_ALPHA_HALF
                        ]
                    );
                }
            }
            scratch.recycle(words);
        }
    }

    #[test]
    fn hdr_flat_and_legacy_repeat_respect_exposure_and_axis_order() {
        let data = b"#?RADIANCE\nEXPOSURE=2\n\n+X 1 +Y 3\n\x80\0\0\x83\x01\x01\x01\x01\0\0\0\0";
        let image = decode(&data[..], None, None).unwrap().ready().unwrap();
        assert_eq!((image.width, image.height), (1, 3));
        let rgb = half_rgba(image);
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
        let rgb = half_rgba(
            decode(data.as_slice(), None, None)
                .unwrap()
                .ready()
                .unwrap(),
        );
        assert!(rgb[7][0] > 3.0 && rgb[7][1] < 0.0);
        for end in 0..data.len() {
            assert!(decode(&data[..end], None, None).is_err());
        }
    }

    #[test]
    fn split_rle_and_flat_packets_match_contiguous_buffers() {
        let mut data = b"#?RGBE\n\n-Y 2 +X 8\n".to_vec();
        data.extend([
            2, 2, 0, 8, 8, 0, 1, 2, 3, 4, 5, 6, 7, 136, 70, 136, 90, 136, 129,
        ]);
        data.extend([3, 4, 5, 128, 6, 7, 8, 129, 9, 10, 11, 130, 1, 1, 1, 5]);
        let reference = half_rgba(
            decode(data.as_slice(), None, None)
                .unwrap()
                .ready()
                .unwrap(),
        );
        assert_eq!(reference.len(), 16);
        assert_eq!(reference[7][0], 7.5 / 128.);
        assert!(reference[10..].iter().all(|p| p == &reference[10]));
        for size in 1..=17 {
            let reader = std::io::BufReader::with_capacity(size, data.as_slice());
            let actual = decode(reader, None, None).unwrap().ready().unwrap();
            assert_eq!(half_rgba(actual), reference, "buffer size {size}");
        }
    }

    #[test]
    fn rejects_oversized_or_corrupt_images() {
        assert!(decode(&b"#?RGBE\n\n-Y 72000 +X 100000\n"[..], None, None).is_err());
        assert!(decode(&b"#?RGBE\n\n-Y 1 +X 1\n\x01\x01\x01\xff"[..], None, None).is_err());
        assert!(
            decode(
                &b"#?RGBE\n\n-Y 1 +X 8\n\x02\x02\0\x08\x89\0"[..],
                None,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn prefetch_limit_stops_at_resolution_line_before_reading_scanlines() {
        for (w, h) in [(200u32, 100u32), (20_000u32, 4u32)] {
            let header = format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {h} +X {w}\n");
            let required = plane_size(w, h, 8, false);
            let loaded = decode(header.as_bytes(), None, Some(required - 1)).unwrap();
            assert!(
                matches!(loaded, Load::OverBudget(bytes) if bytes == required),
                "{w}x{h}"
            );
            // Admitting the exact budget proceeds to scanlines and reports EOF on header-only data.
            assert!(decode(header.as_bytes(), None, Some(required)).is_err());
        }
    }

    #[test]
    fn max_side_streams_box_downscale_for_filmstrip() {
        // 4x2 image: left two columns red (~1.0039), right two columns green (~1.0039).
        let mut data = b"#?RADIANCE\n\n-Y 2 +X 4\n".to_vec();
        let red = [128u8, 0, 0, 129];
        let green = [0u8, 128, 0, 129];
        for _ in 0..2 {
            data.extend_from_slice(&red);
            data.extend_from_slice(&red);
            data.extend_from_slice(&green);
            data.extend_from_slice(&green);
        }
        let image = decode(data.as_slice(), Some(2), None)
            .unwrap()
            .ready()
            .unwrap();
        assert_eq!((image.width, image.height), (2, 1));
        let rgb = half_rgba(image);
        assert!((rgb[0][0] - 1.003_906_3).abs() < 0.002 && rgb[0][1] == 0.0);
        assert!(rgb[1][0] == 0.0 && (rgb[1][1] - 1.003_906_3).abs() < 0.002);

        // Downscaling to 1x1 averages red and green equally.
        let one = decode(data.as_slice(), Some(1), None)
            .unwrap()
            .ready()
            .unwrap();
        assert_eq!((one.width, one.height), (1, 1));
        let avg = half_rgba(one)[0];
        assert!((avg[0] - 0.501_953_1).abs() < 0.002);
        assert!((avg[1] - 0.501_953_1).abs() < 0.002);
        assert_eq!(avg[2], 0.0);

        // Transposed +X 4 -Y 2 (4x2) downscales identically to 2x1.
        let mut transposed = b"#?RADIANCE\n\n+X 4 -Y 2\n".to_vec();
        for _ in 0..2 {
            transposed.extend_from_slice(&red);
            transposed.extend_from_slice(&red);
        }
        for _ in 0..2 {
            transposed.extend_from_slice(&green);
            transposed.extend_from_slice(&green);
        }
        let t_img = decode(transposed.as_slice(), Some(2), None)
            .unwrap()
            .ready()
            .unwrap();
        assert_eq!((t_img.width, t_img.height), (2, 1));
        let t_rgb = half_rgba(t_img);
        assert!((t_rgb[0][0] - 1.003_906_3).abs() < 0.002 && t_rgb[0][1] == 0.0);
        assert!(t_rgb[1][0] == 0.0 && (t_rgb[1][1] - 1.003_906_3).abs() < 0.002);
    }

    #[test]
    fn adaptive_rle_guard_and_legacy_shift_24_handle_wide_scanlines() {
        // Width 32768 (0x7fff + 1) starting with [2, 2, 0, 128] must NOT trigger adaptive RLE.
        let mut w32768 = b"#?RADIANCE\n\n-Y 1 +X 32768\n".to_vec();
        w32768.extend_from_slice(&[2, 2, 0, 128]);
        w32768.extend_from_slice(&[1, 1, 1, 255, 1, 1, 1, 127]); // 1 + 255 + (127 << 8) = 32768
        let image = decode(w32768.as_slice(), None, None)
            .unwrap()
            .ready()
            .unwrap();
        assert_eq!((image.width, image.height), (32768, 1));
        let rgb = half_rgba(image);
        assert_eq!(rgb[0], rgb[32767]);
        assert!(rgb[0][0] > 0.0 && rgb[0][1] == rgb[0][0] && rgb[0][2] == 0.0);

        // Width 65537 uses legacy RLE shift == 16 (<= 24) and starts with [2, 2, 0, 128].
        let mut w65537 = b"#?RADIANCE\n\n-Y 1 +X 65537\n".to_vec();
        w65537.extend_from_slice(&[2, 2, 0, 128]);
        w65537.extend_from_slice(&[1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 1]); // 1 + (1 << 16) = 65537
        let wide = decode(w65537.as_slice(), None, None)
            .unwrap()
            .ready()
            .unwrap();
        assert_eq!((wide.width, wide.height), (65537, 1));
        let wide_rgb = half_rgba(wide);
        assert_eq!(wide_rgb[0], wide_rgb[65536]);

        // Five consecutive repeat packets exceed shift > 24 and must be rejected.
        let mut bad_shift = b"#?RADIANCE\n\n-Y 1 +X 2\n".to_vec();
        bad_shift.extend_from_slice(&[128, 0, 0, 128]);
        for _ in 0..5 {
            bad_shift.extend_from_slice(&[1, 1, 1, 0]);
        }
        assert!(decode(bad_shift.as_slice(), None, None).is_err());
    }

    #[test]
    fn header_tolerates_non_utf8_comments_whitespace_lines_bad_exposure_and_lowercase_axes() {
        let mut data = Vec::new();
        data.extend_from_slice(b"#?RADIANCE\r\n");
        data.extend_from_slice(b"# non-utf8 comment \xff\xfe\xa9\r\n");
        data.extend_from_slice(b"   \t  \r\n");
        data.extend_from_slice(b"SOFTWARE=Radiance\xa9\n");
        data.extend_from_slice(b"EXPOSURE=bogus\n");
        data.extend_from_slice(b"EXPOSURE=0\n");
        data.extend_from_slice(b"EXPOSURE=-2\n");
        data.extend_from_slice(b"EXPOSURE=NaN\n");
        data.extend_from_slice(b"EXPOSURE=2\n");
        data.extend_from_slice(b"FORMAT=32-bit_rle_rgbe\r\n");
        data.extend_from_slice(b"\r\n");
        data.extend_from_slice(b"-y 1 +x 2\r\n");
        data.extend_from_slice(&[128, 0, 0, 131, 0, 0, 0, 0]);
        let image = decode(data.as_slice(), None, None)
            .unwrap()
            .ready()
            .unwrap();
        assert_eq!((image.width, image.height), (2, 1));
        let rgb = half_rgba(image);
        assert_eq!(rgb[0], [2.0078125, 0.0, 0.0, 1.0]);
        assert_eq!(rgb[1], [0.0, 0.0, 0.0, 1.0]);
    }
}
