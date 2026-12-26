//! Small SDR filmstrip previews. When a foreground or prefetched frame is
//! already decoded, sample it before the native buffers go away. No second
//! full-sized bitmap, GPU upload or swap-chain readback is needed.
use super::{Encoding, Image, Pixels, Uploader, samples};
use crate::decode;
use std::{
    path::Path,
    ptr,
    sync::{Arc, OnceLock},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG},
        Graphics::{Gdi::HPALETTE, Imaging::*},
        UI::Shell::*,
    },
    core::{HSTRING, Result as WinResult},
};

#[derive(Clone, Debug)]
pub struct Preview {
    pub bmp: Arc<[u8]>,
    pub aspect: f64,
}

pub(super) const HEADER: usize = 14 + 124;
const WIDTH: u32 = 224;
const HEIGHT: u32 = 100;

impl Preview {
    pub fn load(
        path: &Path,
        skip_cloud: bool,
        is_cloud: bool,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<Self> {
        if cancelled() {
            return None;
        }
        if skip_cloud && is_cloud {
            // Never open a cloud-only stream, even on a Shell cache miss.
            return cached(path).ok();
        }
        if skip_cloud && !crate::files::can_read_background(path) {
            return None;
        }
        let result = decode::preview_checked(path, cancelled);
        if cancelled() {
            return None;
        }
        result.and_then(|image| Self::from_image(&image)).ok()
    }

    fn size(w: u32, h: u32) -> (u32, u32) {
        let scale = (WIDTH as f64 / w as f64)
            .min(HEIGHT as f64 / h as f64)
            .min(1.);
        (
            ((w as f64 * scale).round() as u32).max(1),
            ((h as f64 * scale).round() as u32).max(1),
        )
    }

    pub(super) fn from_image(image: &Image) -> Result<Self, String> {
        if let Pixels::Heif(p) = &image.pixels
            && let Some(yuv) = p.yuv()
        {
            return Ok(Self::from_yuv(yuv, super::yuv::encoding(p)));
        }
        // Gain-map thumbnails show the SDR rendition. Use the same oriented
        // base as the viewer rather than rendering the auxiliary map.
        let (image, meta) = match &image.pixels {
            Pixels::Gain(pair) => (&pair.base, Some(pair.meta)),
            _ => (image, None),
        };
        let associated_alpha = matches!(image.pixels, Pixels::Exr(_));
        Ok(Self::render_with_alpha(
            Uploader::plane_data(image, false)?,
            meta,
            true,
            associated_alpha,
            Self::size(image.width, image.height),
        ))
    }

    pub(super) fn from_yuv(yuv: &crate::heif::Yuv, encoding: Encoding) -> Self {
        let p = &yuv.channels()[0];
        let lut = samples::CodeSampling::Filmstrip
            .codes(encoding)
            .expect("10-bit PQ or HLG");
        let Encoding::Unorm { transfer, .. } = encoding else {
            unreachable!()
        };
        Self::raster_hdr::<true>(
            (p.width, p.height),
            Self::size(p.width, p.height),
            |x, y| {
                let [r, g, b] = yuv.rgb(x, y).map(|v| lut[v as usize]);
                [r, g, b, 1.]
            },
            |rgb| hdr_scene_linear(rgb, transfer, 2., 1.),
            203. / 80.,
        )
    }

    pub(super) fn from_plane(
        plane: super::PixelPlane<'_>,
        meta: Option<crate::gain::Metadata>,
    ) -> Self {
        Self::render_with_alpha(
            plane,
            meta,
            true,
            plane.associated_alpha,
            Self::size(plane.width, plane.height),
        )
    }

    #[cfg(test)]
    fn render(
        plane: super::PixelPlane<'_>,
        meta: Option<crate::gain::Metadata>,
        use_codes: bool,
    ) -> Self {
        Self::render_with_alpha(
            plane,
            meta,
            use_codes,
            plane.associated_alpha,
            Self::size(plane.width, plane.height),
        )
    }

    fn render_with_alpha(
        plane: super::PixelPlane<'_>,
        meta: Option<crate::gain::Metadata>,
        use_codes: bool,
        associated_alpha: bool,
        target: (u32, u32),
    ) -> Self {
        let (encoding, data) = (plane.encoding, plane.data());
        let narrow = encoding.narrow_scale();
        let source = (plane.width, plane.height);
        let (transfer, gamut, white) = match encoding {
            Encoding::Half { gamut, white } => (5., gamut, white),
            Encoding::ScRgb => (4., 0., 1.),
            Encoding::Unorm {
                transfer, gamut, ..
            } => (transfer, gamut, 1.),
            _ => (0., 0., 1.),
        };
        let gamut = meta.map_or(gamut, |m| m.base_gamut);
        let transfer = meta.map_or(transfer, |m| {
            if transfer >= 2. {
                transfer
            } else {
                u8::from(m.rec709) as f32
            }
        });
        let hdr = transfer >= 2.;
        let white_scale = if matches!(transfer as u8, 2 | 3 | 5) {
            203.0 / 80.0
        } else {
            1.0
        };
        let to_byte = output_table();
        let color = |rgb| map_color(rgb, transfer, gamut, to_byte);
        if use_codes && encoding.bytes_per_pixel() == 4 && narrow == 0. && !hdr {
            // The SDR base of a gain map takes the same four-tap path as an
            // ordinary 8-bit still. Average encoded values before conversion.
            let read = |x, y| {
                // SAFETY: plane_data validated these RGBA8 rows, including
                // the final pixel. raster never requests row padding.
                unsafe {
                    data.pSysMem
                        .cast::<u8>()
                        .add(y * data.SysMemPitch as usize)
                        .cast::<[u8; 4]>()
                        .add(x)
                        .read_unaligned()
                        .map(|v| v as f32 / 255.)
                }
            };
            return match (transfer, gamut) {
                (0., 0.) => Self::raster::<true>(source, target, read, |rgb| rgb.map(byte)),
                (0., 1.) => {
                    let (w, h) = target;
                    // Avoid initializing a 4,084-value table for a tiny image.
                    if w * h * 3 < SrgbRow::COUNT * 4 {
                        return Self::raster::<true>(source, target, read, color);
                    }
                    let rows = SrgbRow::table();
                    Self::raster::<true>(source, target, read, |rgb| {
                        let linear = rgb.map(|v| SrgbRow::decode(rows, v));
                        output_rgb(linear, 1., to_byte)
                    })
                }
                (1., _) | (_, 3. | 4.) => {
                    let curve = SdrCurve::select(transfer, gamut);
                    let lut = curve.table();
                    Self::raster::<true>(source, target, read, |rgb| {
                        output_rgb(rgb.map(|v| curve.lookup(lut, v)), gamut, to_byte)
                    })
                }
                _ => Self::raster::<true>(source, target, read, color),
            };
        }
        if use_codes
            && meta.is_none()
            && let Some(lut) = samples::CodeSampling::Filmstrip.codes(encoding)
        {
            let max = lut.len() - 1;
            let scale = 1. / max as f32;
            let read = |x, y| {
                // Only full-range 10/12/16-bit RGBA planes reach this path.
                // plane_data validated the pitch and the last readable pixel.
                let [r, g, b, a] = unsafe {
                    data.pSysMem
                        .cast::<u8>()
                        .add(y * data.SysMemPitch as usize)
                        .cast::<[u16; 4]>()
                        .add(x)
                        .read_unaligned()
                };
                let get = |v: u16| lut[(v as usize).min(max)];
                [get(r), get(g), get(b), (a as f32 * scale).min(1.)]
            };
            // Select the two common BT.2020 transforms once per plane. Keep
            // the same matrix, HLG system gamma and 2-pass soft-knee curve.
            return match (transfer, gamut) {
                (2., 2.) => Self::raster_hdr::<true>(
                    source,
                    target,
                    read,
                    |rgb| hdr_scene_linear(rgb, 2., 2., 1.),
                    white_scale,
                ),
                (3., 2.) => Self::raster_hdr::<true>(
                    source,
                    target,
                    read,
                    |rgb| hdr_scene_linear(rgb, 3., 2., 1.),
                    white_scale,
                ),
                _ => Self::raster_hdr::<true>(
                    source,
                    target,
                    read,
                    |rgb| hdr_scene_linear(rgb, transfer, gamut, white),
                    white_scale,
                ),
            };
        }
        let input = match transfer as u8 {
            3 => Some(samples::pq_table()),
            2 => Some(samples::hlg_table()),
            _ => None,
        };
        // EXR and linear JXL use the same 16-bit representation. Images
        // tend to use a small subset of the possible exponents.
        let half = matches!(encoding, Encoding::Half { .. }).then(samples::half_table);
        let read = |x: usize, y: usize| {
            // plane_data checked pitch, bit depth, buffer length and both
            // dimensions. The coordinates are strictly within the source.
            unsafe {
                let row = data.pSysMem.cast::<u8>().add(y * data.SysMemPitch as usize);
                match encoding {
                    Encoding::ScRgb => row.cast::<[f32; 4]>().add(x).read_unaligned(),
                    Encoding::Half { .. } => row
                        .cast::<[u16; 4]>()
                        .add(x)
                        .read_unaligned()
                        .map(|v| half.unwrap()[v as usize]),
                    Encoding::Unorm { bits, .. } if bits > 8 => {
                        let scale = 1. / ((1u32 << bits) - 1) as f32;
                        row.cast::<[u16; 4]>()
                            .add(x)
                            .read_unaligned()
                            .map(|v| v as f32 * scale)
                    }
                    _ => row
                        .cast::<[u8; 4]>()
                        .add(x)
                        .read_unaligned()
                        .map(|v| v as f32 / 255.),
                }
            }
        };
        let decode_tap = |sx, sy| {
            let mut rgba = read(sx, sy);
            if narrow != 0. {
                for channel in &mut rgba[..3] {
                    *channel = (*channel * narrow - 16.) / 219.;
                }
            }
            // Sanitize non-finite channels (NaN RGB -> 0, NaN A -> 1) so
            // a single bad sample never poisons an entire 2x2 tap.
            let alpha = if rgba[3].is_finite() {
                rgba[3].clamp(0., 1.)
            } else {
                1.
            };
            rgba[3] = alpha;
            for channel in &mut rgba[..3] {
                let v = *channel;
                *channel = if v.is_finite() {
                    v
                } else if v.is_nan() {
                    0.
                } else {
                    65504.0f32.copysign(v)
                };
            }
            // OpenEXR stores alpha-associated RGB. Undo association so
            // raster()'s coverage-weighted filter does not double-multiply.
            if associated_alpha && alpha < 1. {
                for channel in &mut rgba[..3] {
                    *channel = if alpha > 0. {
                        (*channel / alpha).clamp(-65504., 65504.)
                    } else {
                        0.
                    };
                }
            }
            for value in &mut rgba[..3] {
                *value = input.map_or(*value, |lut| {
                    let v = *value;
                    // The LUT ends at reference white. Preserve excursions
                    // through the gamut matrix instead of changing their hue.
                    if narrow != 0. && !(0.0..=1.0).contains(&v) {
                        if transfer == 3. {
                            samples::pq(v.abs()).copysign(v)
                        } else {
                            samples::hlg(v.max(0.))
                        }
                    } else {
                        lut[(v.clamp(0., 1.) * 4096. + 0.5) as usize]
                    }
                });
            }
            rgba
        };
        if hdr
            && use_codes
            && matches!(
                encoding,
                Encoding::ScRgb
                    | Encoding::Half { .. }
                    | Encoding::Unorm {
                        bits: 16,
                        transfer: 2.,
                        ..
                    }
            )
        {
            Self::raster_hdr::<true>(
                source,
                target,
                decode_tap,
                |rgb| hdr_scene_linear(rgb, transfer, gamut, white),
                white_scale,
            )
        } else if hdr {
            Self::raster_hdr::<false>(
                source,
                target,
                decode_tap,
                |rgb| hdr_scene_linear(rgb, transfer, gamut, white),
                white_scale,
            )
        } else {
            Self::raster::<false>(source, target, decode_tap, color)
        }
    }

    fn raster_hdr<const CODE_TABLE: bool>(
        (width, height): (u32, u32),
        (w, h): (u32, u32),
        read: impl Fn(usize, usize) -> [f32; 4],
        to_scene_bt709: impl Fn([f32; 3]) -> [f32; 3],
        white_scale: f32,
    ) -> Self {
        let taps = if width > w * 2 || height > h * 2 {
            2
        } else {
            1
        };
        let coord = |v: u32, t: u32, n: u32, m: u32| {
            ((2 * (v * taps + t) + 1) * n / (m * 2 * taps)) as usize
        };
        let inv = 1. / (taps * taps) as f32;
        let coordinates: Vec<_> = (0..w)
            .map(|x| [coord(x, 0, width, w), coord(x, taps - 1, width, w)])
            .collect();
        // Two-pass soft-knee highlight compression matching C# ThumbnailPixelConverter
        // ConvertHdrPreviewToBgra8: preserve SDR midtones 1:1 up to knee = 0.92 and
        // smoothly compress highlights above 0.92 against the image's measured peak.
        let mut pixels = Vec::with_capacity((w * h) as usize);
        let mut peak = 1.0f32;
        for y in 0..h {
            let rows = [coord(y, 0, height, h), coord(y, taps - 1, height, h)];
            for columns in &coordinates {
                let mut sum = [0.; 4];
                let mut add = |rgba: [f32; 4]| {
                    let alpha = rgba[3];
                    for c in 0..3 {
                        sum[c] += rgba[c] * alpha;
                    }
                    sum[3] += alpha;
                };
                let finish =
                    |[r, g, b, a]: [f32; 4]| ([r, g, b].map(|v| v / a.max(0.00001)), a * inv);
                let (rgb, alpha) = if CODE_TABLE && taps == 2 {
                    let [x0, x1] = *columns;
                    let [y0, y1] = rows;
                    let taps4 = [read(x0, y0), read(x1, y0), read(x0, y1), read(x1, y1)];
                    if taps4.iter().fold(true, |opaque, s| opaque & (s[3] == 1.)) {
                        let rgb = std::array::from_fn(|c| {
                            (taps4[0][c] + taps4[1][c] + taps4[2][c] + taps4[3][c]) * 0.25
                        });
                        (rgb, 1.)
                    } else {
                        for sample in taps4 {
                            add(sample);
                        }
                        finish(sum)
                    }
                } else {
                    for &sy in &rows[..taps as usize] {
                        for &sx in &columns[..taps as usize] {
                            add(read(sx, sy));
                        }
                    }
                    finish(sum)
                };
                let sample = to_scene_bt709(rgb).map(|v| finite_positive(v / white_scale));
                if alpha > 0.0 {
                    peak = peak.max(sample[0].max(sample[1]).max(sample[2]));
                }
                pixels.push((sample, alpha));
            }
        }
        const KNEE: f32 = 0.92;
        const TARGET_RANGE: f32 = 1.0 - KNEE;
        let denominator = 1.0 - (-(peak - KNEE) / TARGET_RANGE).exp();
        let to_byte = output_table();
        let mut bmp = header(w, h);
        for (mut sample, alpha) in pixels {
            let sample_peak = sample[0].max(sample[1]).max(sample[2]);
            if sample_peak > KNEE && denominator > 0.0 {
                let mapped_peak = (KNEE
                    + (TARGET_RANGE * (1.0 - (-(sample_peak - KNEE) / TARGET_RANGE).exp())
                        / denominator))
                    .min(1.0);
                let scale = mapped_peak / sample_peak;
                sample = sample.map(|v| v * scale);
            }
            let [r, g, b] = sample.map(|v| to_byte[((v * 4096. + 0.5) as u16 as usize).min(4096)]);
            bmp.extend_from_slice(&[b, g, r, byte(alpha)]);
        }
        Self {
            bmp: bmp.into(),
            aspect: width as f64 / height as f64,
        }
    }

    fn raster<const CODE_TABLE: bool>(
        (width, height): (u32, u32),
        (w, h): (u32, u32),
        read: impl Fn(usize, usize) -> [f32; 4],
        color: impl Fn([f32; 3]) -> [u8; 3],
    ) -> Self {
        let mut bmp = header(w, h);
        // Integrate four sub-pixel locations for large frames. WIC's
        // independently loaded previews already pass through a box filter.
        let taps = if width > w * 2 || height > h * 2 {
            2
        } else {
            1
        };
        let coord = |v: u32, t: u32, n: u32, m: u32| {
            ((2 * (v * taps + t) + 1) * n / (m * 2 * taps)) as usize
        };
        let inv = 1. / (taps * taps) as f32;
        let coordinates: Vec<_> = (0..w)
            .map(|x| [coord(x, 0, width, w), coord(x, taps - 1, width, w)])
            .collect();
        for y in 0..h {
            let rows = [coord(y, 0, height, h), coord(y, taps - 1, height, h)];
            for columns in &coordinates {
                let mut sum = [0.; 4];
                let mut add = |rgba: [f32; 4]| {
                    let alpha = rgba[3];
                    for c in 0..3 {
                        sum[c] += rgba[c] * alpha;
                    }
                    sum[3] += alpha;
                };
                let finish =
                    |[r, g, b, a]: [f32; 4]| ([r, g, b].map(|v| v / a.max(0.00001)), a * inv);
                let (rgb, alpha) = if CODE_TABLE && taps == 2 {
                    // Group four cheap table reads before testing coverage.
                    // A fully opaque footprint needs no premultiplication.
                    // Keep the row-major addition order for identical rounding.
                    let [x0, x1] = *columns;
                    let [y0, y1] = rows;
                    let samples = [read(x0, y0), read(x1, y0), read(x0, y1), read(x1, y1)];
                    if samples.iter().fold(true, |opaque, s| opaque & (s[3] == 1.)) {
                        let rgb = std::array::from_fn(|c| {
                            (samples[0][c] + samples[1][c] + samples[2][c] + samples[3][c]) * 0.25
                        });
                        (rgb, 1.)
                    } else {
                        for sample in samples {
                            add(sample);
                        }
                        finish(sum)
                    }
                } else {
                    for &sy in &rows[..taps as usize] {
                        for &sx in &columns[..taps as usize] {
                            add(read(sx, sy));
                        }
                    }
                    finish(sum)
                };
                let [r, g, b] = color(rgb);
                bmp.extend_from_slice(&[b, g, r, byte(alpha)]);
            }
        }
        Self {
            bmp: bmp.into(),
            aspect: width as f64 / height as f64,
        }
    }
}

#[derive(Clone, Copy)]
enum SdrCurve {
    Rec709,
    Adobe,
    ProPhoto,
}

impl SdrCurve {
    fn select(transfer: f32, gamut: f32) -> Self {
        if transfer == 1. {
            Self::Rec709
        } else if gamut == 4. {
            Self::Adobe
        } else {
            Self::ProPhoto
        }
    }

    fn decode(self, v: f32) -> f32 {
        match self {
            Self::Rec709 => samples::rec709(v.abs()).copysign(v),
            Self::Adobe => v.max(0.).powf(563. / 256.),
            Self::ProPhoto => {
                let v = v.max(0.);
                if v < 0.03125 { v / 16. } else { v.powf(1.8) }
            }
        }
    }

    fn table(self) -> &'static [f32; 256] {
        static TABLES: [OnceLock<[f32; 256]>; 3] = [const { OnceLock::new() }; 3];
        TABLES[self as usize].get_or_init(|| std::array::from_fn(|i| self.decode(i as f32 / 255.)))
    }

    fn lookup(self, table: &[f32; 256], v: f32) -> f32 {
        let code = byte(v);
        // Four-tap means and alpha-weighted samples can be off-grid.
        // Never quantize these values merely to index the LUT.
        if v == code as f32 / 255. {
            table[code as usize]
        } else {
            self.decode(v)
        }
    }
}

fn byte(v: f32) -> u8 {
    (v.clamp(0., 1.) * 255. + 0.5) as u8
}

// Four opaque RGBA8 taps give a mean near sum / 1020, but the row-major
// f32 additions can land one float below or two above the nominal mean.
// Address each value by its exact bits to preserve P3 matrix rounding.
struct SrgbRow {
    first: u32,
    linear: [f32; 4],
}

impl SrgbRow {
    const COUNT: u32 = 4 * 255 + 1;

    fn table() -> &'static [Self] {
        static ROWS: OnceLock<Vec<SrgbRow>> = OnceLock::new();
        ROWS.get_or_init(|| {
            (0..Self::COUNT)
                .map(|sum| {
                    let first = (sum as f32 / 1020.).to_bits().saturating_sub(1);
                    let linear =
                        std::array::from_fn(|i| samples::srgb(f32::from_bits(first + i as u32)));
                    Self { first, linear }
                })
                .collect()
        })
    }

    #[inline]
    fn lookup(rows: &[Self], v: f32) -> Option<f32> {
        let row = rows.get((v * 1020. + 0.5) as u16 as usize)?;
        row.linear
            .get(v.to_bits().wrapping_sub(row.first) as usize)
            .copied()
    }

    #[inline]
    fn decode(rows: &[Self], v: f32) -> f32 {
        // Fractional alpha generally puts the weighted mean off the lattice.
        Self::lookup(rows, v).unwrap_or_else(|| samples::srgb(v.abs()).copysign(v))
    }
}

#[inline(always)]
fn finite_positive(v: f32) -> f32 {
    if v.is_finite() { v.max(0.) } else { 0. }
}

// Linear [0, 1] -> sRGB byte LUT shared by SDR conversions and the
// soft-knee HDR second pass.
fn output_table() -> &'static [u8] {
    static SDR: OnceLock<Vec<u8>> = OnceLock::new();
    SDR.get_or_init(|| {
        (0..=4096)
            .map(|i| {
                let v = i as f32 / 4096.;
                byte(if v <= 0.0031308 {
                    v * 12.92
                } else {
                    1.055 * v.powf(1. / 2.4) - 0.055
                })
            })
            .collect()
    })
}

#[inline(always)]
fn hdr_scene_linear(rgb: [f32; 3], transfer: f32, gamut: f32, white: f32) -> [f32; 3] {
    let linear = match transfer as u8 {
        3 => rgb,
        2 => {
            let [r, g, b] = rgb;
            let weights = match gamut as u8 {
                0 => [0.2126, 0.7152, 0.0722],
                1 => [0.228975, 0.691739, 0.079287],
                _ => [0.2627, 0.678, 0.0593],
            };
            let luma = weights[0] * r + weights[1] * g + weights[2] * b;
            let scale = 12.5 * luma.max(1e-6).powf(0.2);
            [r, g, b].map(|v| v * scale)
        }
        _ => rgb.map(|v| v * white),
    };
    samples::convert(linear, gamut, false)
}

#[inline(always)]
fn map_color(rgb: [f32; 3], transfer: f32, gamut: f32, table: &[u8]) -> [u8; 3] {
    if transfer == 0. && gamut == 0. {
        return rgb.map(byte);
    }
    let linear = if transfer == 1. || matches!(gamut, 3. | 4.) {
        let curve = SdrCurve::select(transfer, gamut);
        rgb.map(|v| curve.decode(v))
    } else {
        rgb.map(|v| samples::srgb(v.abs()).copysign(v))
    };
    output_rgb(linear, gamut, table)
}

#[inline(always)]
fn output_rgb(linear: [f32; 3], gamut: f32, table: &[u8]) -> [u8; 3] {
    samples::convert(linear, gamut, false)
        .map(|v| table[((v * 4096. + 0.5) as u16 as usize).min(table.len() - 1)])
}

// A top-down sRGB BITMAPV5HEADER lets WinUI consume the BGRA pixels
// losslessly with transparency and no extra JPEG/PNG encoding pass.
pub(super) fn header(w: u32, h: u32) -> Vec<u8> {
    let size = w * h * 4;
    let mut bmp = Vec::with_capacity(HEADER + size as usize);
    bmp.resize(HEADER, 0);
    bmp[..2].copy_from_slice(b"BM");
    for (offset, value) in [
        (2, size + HEADER as u32),
        (10, HEADER as u32),
        (14, 124),
        (18, w),
        (22, h.wrapping_neg()),
        (26, (32 << 16) | 1),
        (30, 3),
        (34, size),
        (54, 0xff0000),
        (58, 0xff00),
        (62, 0xff),
        (66, 0xff000000),
        (70, 0x73524742),
        (122, 4),
    ] {
        bmp[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    bmp
}

pub(crate) fn cached(path: &Path) -> WinResult<Preview> {
    shell_bitmap(path, WIDTH)
}

pub(crate) fn opening(path: &Path, cancelled: &dyn Fn() -> bool) -> Option<Preview> {
    if cancelled() {
        return None;
    }
    if let Ok(preview) = shell_bitmap(path, 1024) {
        return Some(preview);
    }
    if cancelled() || !crate::files::can_read_background(path) {
        return None;
    }
    let image = match decode::Container::from_extension(path) {
        decode::Container::Jpeg => decode::opening_jpeg(path, cancelled).ok()??,
        decode::Container::Heif | decode::Container::Avif => {
            crate::heif::opening_thumbnail(path, cancelled)?
        }
        decode::Container::Jxl => crate::jxl::opening_thumbnail(path, cancelled)?,
        _ => return None,
    };
    if cancelled() {
        return None;
    }
    let Pixels::Rgba8(mut rgba) = image.pixels else {
        // Embedded previews are already small. Preserve their detail and
        // use exactly the same colour handling as the filmstrip.
        if image.width.max(image.height) > 1024 {
            return None;
        }
        let plane = Uploader::plane_data(&image, false).ok()?;
        return Some(Preview::render_with_alpha(
            plane,
            None,
            true,
            plane.associated_alpha,
            (image.width, image.height),
        ));
    };
    let mut bmp = header(image.width, image.height);
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    bmp.extend_from_slice(&rgba);
    Some(Preview {
        bmp: bmp.into(),
        aspect: image.width as f64 / image.height as f64,
    })
}

fn shell_bitmap(path: &Path, side: u32) -> WinResult<Preview> {
    // Only consult the Windows thumbnail cache. Keep ISharedBitmap alive
    // until WIC finishes copying its borrowed HBITMAP.
    let worker = decode::imaging()?;
    let cache = worker.thumbnails()?;
    let factory = &worker.factory;
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let mut shared = None;
        cache.GetThumbnail(
            &item,
            side,
            WTS_INCACHEONLY | WTS_SCALETOREQUESTEDSIZE,
            Some(&mut shared),
            None,
            None,
        )?;
        let shared = shared.ok_or(E_FAIL)?;
        let alpha = if shared.GetFormat()? == WTSAT_ARGB {
            WICBitmapUsePremultipliedAlpha
        } else {
            WICBitmapIgnoreAlpha
        };
        let bitmap = factory.CreateBitmapFromHBITMAP(
            shared.GetSharedBitmap()?,
            HPALETTE::default(),
            alpha,
        )?;
        let (mut w, mut h) = (0, 0);
        bitmap.GetSize(&mut w, &mut h)?;
        if w == 0 || h == 0 || w.max(h) > 1024 {
            return Err(E_INVALIDARG.into());
        }
        let (sw, sh) = if side > WIDTH {
            (w, h)
        } else {
            Preview::size(w, h)
        };
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&bitmap, sw, sh, WICBitmapInterpolationModeFant)?;
        let converted = WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &scaler)?;
        let mut bmp = header(sw, sh);
        bmp.resize(HEADER + (sw * sh * 4) as usize, 0);
        converted.CopyPixels(ptr::null(), sw * 4, &mut bmp[HEADER..])?;
        Ok(Preview {
            bmp: bmp.into(),
            aspect: w as f64 / h as f64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION release sample files"]
    fn native_hdr_thumbnails_match_float_reference() {
        let root = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
        for path in [
            "codecs/codec-Pq.avif",
            "codecs/codec-Pq.heic",
            "codecs/codec-Pq.jxl",
            "codecs/codec-Hlg.avif",
            "codecs/codec-Hlg.heic",
            "codecs/codec-Pq.exr",
            "codecs/gainmap-Rgb.avif",
            "thumbnails/transparent-bt709.png",
        ] {
            let image = decode::load(&root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
            let actual = Preview::from_image(&image).unwrap();
            // The float reference must read the independently converted
            // interleaved plane even when the viewer chose native YUV.
            let reference;
            let (base, meta) = match &image.pixels {
                Pixels::Gain(pair) => (&pair.base, Some(pair.meta)),
                Pixels::Heif(p) if p.yuv().is_some() => {
                    reference = crate::heif::decode(&root.join(path)).unwrap();
                    (&reference, None)
                }
                _ => (&image, None),
            };
            let plane = Uploader::plane_data(base, false).unwrap();
            let expected = Preview::render(plane, meta, false);
            assert!(actual.bmp == expected.bmp, "{path}");
        }
    }

    #[test]
    fn p3_table_covers_every_opaque_four_tap_mean_without_rounding_it() {
        // Positive f32 addition is monotone. Carry the smallest and largest
        // reachable float for every integer sum, extending one tap at a time.
        let mut ranges = vec![(0.0f32, 0.0f32)];
        for _ in 0..4 {
            let mut next = vec![(f32::INFINITY, 0.0f32); ranges.len() + 255];
            for (sum, &(low, high)) in ranges.iter().enumerate() {
                for code in 0..=255 {
                    let v = code as f32 / 255.;
                    let (min, max) = &mut next[sum + code];
                    *min = min.min(low + v);
                    *max = max.max(high + v);
                }
            }
            ranges = next;
        }
        let rows = SrgbRow::table();
        assert_eq!(ranges.len(), rows.len());
        for (low, high) in ranges {
            for bits in (low * 0.25).to_bits()..=(high * 0.25).to_bits() {
                let v = f32::from_bits(bits);
                assert_eq!(
                    SrgbRow::lookup(rows, v).map(f32::to_bits),
                    Some(samples::srgb(v).to_bits())
                );
            }
        }
    }

    #[test]
    fn p3_table_preserves_off_grid_alpha_and_excursions() {
        let rows = SrgbRow::table();
        let alpha = 127. / 255.;
        let mixed = ((42. / 255.) * alpha + 1.) / (alpha + 1.);
        for v in [mixed, 0.04045, -0.0, -0.01, 1.001, 1234.] {
            assert!(SrgbRow::lookup(rows, v).is_none());
            assert_eq!(
                SrgbRow::decode(rows, v).to_bits(),
                samples::srgb(v.abs()).copysign(v).to_bits()
            );
        }
    }

    #[test]
    fn byte_previews_keep_fractional_alpha_padded_rows_and_gain_base_colors() {
        for (width, height) in [(101, 59), (643, 323)] {
            let pitch = width * 4 + 3;
            let mut bytes = Vec::new();
            for y in 0..height {
                bytes.resize((pitch * y) as usize, std::mem::MaybeUninit::uninit());
                for x in 0..width {
                    let i = x + y * width;
                    let alpha = if x < width / 2 { 255 } else { i as u8 };
                    let pixel = [i as u8, (i * 17) as u8, (i * 79) as u8, alpha];
                    bytes.extend(pixel.map(std::mem::MaybeUninit::new));
                }
            }
            let plane = super::super::PixelPlane {
                width,
                height,
                pitch,
                bytes: &bytes,
                encoding: Encoding::Srgb,
                associated_alpha: false,
            };
            let mut p3 = crate::apple::metadata(4.);
            p3.base_gamut = 1.;
            let bt709 = crate::gain::Metadata { rec709: true, ..p3 };
            for meta in [
                None,
                Some(p3),
                Some(bt709),
                Some(crate::gain::Metadata {
                    base_gamut: 3.,
                    ..p3
                }),
                Some(crate::gain::Metadata {
                    base_gamut: 4.,
                    ..p3
                }),
            ] {
                let preview = Preview::from_plane(plane, meta);
                let reference = Preview::render(plane, meta, false);
                assert!(preview.bmp == reference.bmp, "{width}x{height} {meta:?}");
            }
        }
    }

    #[test]
    fn hdr_preview_matches_float_path_with_padding_alpha_and_four_taps() {
        for (bits, transfer) in [(10, 3.), (12, 3.), (16, 3.), (10, 2.), (12, 2.), (16, 2.)] {
            let max = ((1u32 << bits) - 1) as u16;
            for (width, height) in [(93u32, 37u32), (641, 321)] {
                // An odd pitch also exercises unaligned rows. Leave the last
                // row without any trailing bytes, as native decoders can do.
                let pitch = width * 8 + 3;
                let mut bytes = Vec::new();
                for y in 0..height {
                    bytes.resize((pitch * y) as usize, std::mem::MaybeUninit::uninit());
                    for x in 0..width {
                        let i = x + y * width;
                        let r = i.wrapping_mul(27077) as u16 & max;
                        let g = [0, max / 2, 65415, u16::MAX][i as usize % 4];
                        // Exercise opaque and mixed four-sample footprints
                        // in the same row, including a single code below full.
                        let a = if x < width / 3 {
                            max
                        } else {
                            [0, max / 2, max, u16::MAX, max - 1][(i / 7) as usize % 5]
                        };
                        for v in [r, g, max - r, a] {
                            bytes.extend(v.to_ne_bytes().map(std::mem::MaybeUninit::new));
                        }
                    }
                }
                for gamut in [0., 1., 2.] {
                    let plane = super::super::PixelPlane {
                        width,
                        height,
                        pitch,
                        bytes: &bytes,
                        encoding: Encoding::Unorm {
                            bits,
                            transfer,
                            gamut,
                            narrow: false,
                        },
                        associated_alpha: false,
                    };
                    let fast = Preview::from_plane(plane, None);
                    let reference = Preview::render(plane, None, false);
                    assert!(
                        fast.bmp == reference.bmp,
                        "transfer {transfer}, gamut {gamut}, {bits} bits, {width}x{height}"
                    );
                }
            }
        }
    }
    #[test]
    fn half_and_scrgb_four_taps_match_reference_at_opaque_and_transparent_edges() {
        for half in [false, true] {
            let (width, height) = (509, 217);
            let mut bytes = Vec::new();
            for i in 0..width * height {
                let a = if i % width < 300 {
                    1.
                } else {
                    (i % 4) as f32 / 3.
                };
                let pixel = [
                    if i % 29 == 0 { f32::NAN } else { 0.05 },
                    i as f32 / 60000.,
                    -0.1,
                    a,
                ];
                for v in pixel {
                    if half {
                        bytes.extend(
                            crate::exr::f32_to_half(v)
                                .to_ne_bytes()
                                .map(std::mem::MaybeUninit::new),
                        );
                    } else {
                        bytes.extend(v.to_ne_bytes().map(std::mem::MaybeUninit::new));
                    }
                }
            }
            let plane = super::super::PixelPlane {
                width,
                height,
                pitch: width * if half { 8 } else { 16 },
                bytes: &bytes,
                encoding: if half {
                    Encoding::Half {
                        gamut: 1.,
                        white: 1.,
                    }
                } else {
                    Encoding::ScRgb
                },
                associated_alpha: half,
            };
            assert!(
                Preview::render(plane, None, true).bmp == Preview::render(plane, None, false).bmp
            );
        }
    }

    #[test]
    fn preview_keeps_aspect_alpha_and_channel_order() {
        let image = Image {
            width: 2,
            height: 1,
            has_alpha: true,
            pixels: Pixels::Rgba8(vec![64, 32, 128, 128, 255, 0, 0, 255]),
        };
        let preview = Preview::from_image(&image).unwrap();
        assert_eq!(preview.aspect, 2.);
        assert_eq!(&preview.bmp[HEADER..], &[128, 32, 64, 128, 0, 0, 255, 255]);
        assert_eq!(Preview::size(2400, 1200), (200, 100));
        assert_eq!(Preview::size(1, 16384), (1, 100));
        assert_eq!(Preview::size(16384, 1), (224, 1));
    }

    #[test]
    fn thumbnail_sanitizes_nan_unpremultiplies_exr_and_uses_gamut_hlg_luma() {
        // NaN RGB -> 0, NaN alpha -> 1 (opaque black, not transparent).
        let nan_px = [0x7e00u16, 0x3c00, 0x7c00, 0x7e00];
        let mut bytes = Vec::new();
        for v in nan_px {
            bytes.extend(v.to_ne_bytes().map(std::mem::MaybeUninit::new));
        }
        let plane = super::super::PixelPlane {
            width: 1,
            height: 1,
            pitch: 8,
            bytes: &bytes,
            encoding: Encoding::Half {
                gamut: 0.,
                white: 1.,
            },
            associated_alpha: false,
        };
        let preview = Preview::from_plane(plane, None);
        let px = &preview.bmp[HEADER..HEADER + 4];
        assert_eq!(px[3], 255, "NaN alpha must sanitize to 1.0: {px:?}");
        assert_eq!(px[2], 0, "NaN red must sanitize to 0.0: {px:?}");
        assert!(px[0] > 240, "+Inf blue must saturate bright: {px:?}");

        // Associated EXR pixel (0.5 premultiplied RGB at alpha 0.5 -> straight 1.0).
        let exr_px = [0x3800u16, 0x3800, 0x3800, 0x3800];
        let mut exr_bytes = Vec::new();
        for v in exr_px {
            exr_bytes.extend(v.to_ne_bytes().map(std::mem::MaybeUninit::new));
        }
        let exr_plane = super::super::PixelPlane {
            width: 1,
            height: 1,
            pitch: 8,
            bytes: &exr_bytes,
            encoding: Encoding::Half {
                gamut: 0.,
                white: 1.,
            },
            associated_alpha: true,
        };
        let exr_thumb = Preview::from_plane(exr_plane, None);
        let straight_opaque = Preview::from_image(&Image {
            width: 1,
            height: 1,
            has_alpha: true,
            pixels: Pixels::Half(vec![0x3c00, 0x3c00, 0x3c00, 0x3c00], 0.),
        })
        .unwrap();
        assert_eq!(
            exr_thumb.bmp[HEADER..HEADER + 3],
            straight_opaque.bmp[HEADER..HEADER + 3]
        );
        assert_eq!(exr_thumb.bmp[HEADER + 3], 128);

        // Gamut-specific HLG luma: compare pure blue against the exact expected
        // OOTF + matrix formula for each gamut (P3 uses 0.079287, BT.709 uses 0.0722,
        // BT.2020 uses 0.0593; BT.2020's blue weight would differ from P3/BT.709).
        for (gamut, blue_weight) in [(0., 0.0722f32), (1., 0.079287), (2., 0.0593)] {
            let actual = hdr_scene_linear([0., 0., 0.2], 2., gamut, 1.);
            let scale = 12.5 * (blue_weight * 0.2).powf(0.2);
            let expected = samples::convert([0., 0., 0.2 * scale], gamut, false);
            assert_eq!(actual, expected, "HLG gamut {gamut}");
        }
        // Confirm P3 HLG differs from using hardcoded BT.2020 luma weights.
        let p3_actual = hdr_scene_linear([0., 0., 0.2], 2., 1., 1.);
        let p3_wrong_luma = samples::convert(
            [0., 0., 0.2 * 12.5 * (0.0593f32 * 0.2).powf(0.2)],
            1.,
            false,
        );
        assert!(
            p3_actual[2] > p3_wrong_luma[2],
            "P3 HLG must use P3 luma weights: {p3_actual:?} vs {p3_wrong_luma:?}"
        );

        // Negative values in Adobe RGB (4.0) and ProPhoto RGB (3.0) must not produce NaN.
        let sdr = output_table();
        assert_eq!(map_color([-0.25, 0.5, -0.1], 0., 4., sdr)[0], 0);
        assert_eq!(map_color([-0.25, 0.5, -0.1], 0., 3., sdr)[0], 0);
    }

    #[test]
    fn hdr_thumbnail_soft_knee_preserves_midtones_1_to_1_and_compresses_highlights() {
        // 3 pixels in LinearScRgb (white_scale = 1.0):
        //   px0: 0.50 (<= 0.92 knee -> preserved 1:1 -> sRGB ~188, never ACES ~141)
        //   px1: 2.00 (> 0.92 knee -> compressed between knee and 1.0)
        //   px2: 4.00 (image peak -> compressed to 1.0 -> sRGB 255)
        //   px3: 100.0 with alpha 0.0 (fully transparent -> must not inflate peak!)
        let image = Image {
            width: 4,
            height: 1,
            has_alpha: true,
            pixels: Pixels::ScRgb(vec![
                [0.5, 0.5, 0.5, 1.0],
                [2.0, 2.0, 2.0, 1.0],
                [4.0, 4.0, 4.0, 1.0],
                [100.0, 100.0, 100.0, 0.0],
            ]),
        };
        let preview = Preview::from_image(&image).unwrap();
        let px = |i: usize| preview.bmp[HEADER + i * 4 + 2]; // R channel in BGRA

        // Midtone 0.5 linear -> sRGB(0.5) = 0.735357 -> byte 188.
        let expected_mid = byte(1.055 * 0.5f32.powf(1. / 2.4) - 0.055);
        assert_eq!(px(0), expected_mid, "midtone <= 0.92 must be 1:1");

        // Highlight 2.0 against peak 4.0 with knee = 0.92, target_range = 0.08.
        let knee = 0.92f32;
        let range = 0.08f32;
        let denom = 1.0 - (-(4.0 - knee) / range).exp();
        let mapped_hl = (knee + range * (1.0 - (-(2.0 - knee) / range).exp()) / denom).min(1.0);
        let expected_hl = byte(1.055 * mapped_hl.powf(1. / 2.4) - 0.055);
        assert!(
            px(1).abs_diff(expected_hl) <= 1,
            "highlight got {} expected {expected_hl}",
            px(1)
        );
        assert_eq!(px(2), 255, "peak pixel must map to 255");
        assert_eq!(
            preview.bmp[HEADER + 3 * 4 + 3],
            0,
            "transparent alpha preserved"
        );

        // LinearSceneScRgb (Half, white_scale = 203/80): 101.5 nits (= 0.5 * 203/80 scRGB)
        // divides by 203/80 -> 0.5 -> sRGB 188 (1:1 midtone!).
        // 101.5 / 80 = 1.26875 -> FP16 0x3d13 (~1.26855)
        let half_mid = Image {
            width: 1,
            height: 1,
            has_alpha: true,
            pixels: Pixels::Half(vec![0x3d13, 0x3d13, 0x3d13, 0x3c00], 0.),
        };
        let half_preview = Preview::from_image(&half_mid).unwrap();
        assert!(
            half_preview.bmp[HEADER + 2].abs_diff(expected_mid) <= 1,
            "Half 101.5 nit midtone got {} expected {expected_mid}",
            half_preview.bmp[HEADER + 2]
        );
    }
    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION release sample files"]
    fn cold_previews_cover_oriented_hdr_formats() {
        let root = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
        for path in [
            "synthetic-hdr-pq-640x320.png",
            "codecs/ultrahdr-Monochrome.jpg",
            "codecs/linear-direct.tif",
            "codecs/codec-Hlg.jxl",
            "synthetic-seed.exr",
            "codecs/gainmap-Rgb.avif",
        ] {
            let image = decode::preview(&root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
            let preview = Preview::from_image(&image).unwrap();
            assert!((preview.aspect - 2.).abs() < 0.01, "{path}");
            assert_eq!(preview.bmp.len(), HEADER + 200 * 100 * 4, "{path}");
            let center = HEADER + (200 * 50 + 100) * 4;
            eprintln!(
                "{path}: {} × {}, BGRA {:?}",
                image.width,
                image.height,
                &preview.bmp[center..center + 4]
            );
            assert!(
                preview.bmp[center..center + 3].iter().all(|c| *c > 0),
                "{path}"
            );
        }
    }
}
