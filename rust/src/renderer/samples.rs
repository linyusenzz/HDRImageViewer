//! A sparse copy of decoder output, sampled before releasing native planes.
//! Mirrors the C# tone-map sample grid without synchronizing the GPU.
use super::{D3D11_SUBRESOURCE_DATA, Encoding};
use crate::gain::Metadata;
use std::{cell::RefCell, sync::OnceLock};

type Rgb = [f32; 3];

enum GainSamples {
    Raw(Vec<Rgb>),
    Table {
        codes: Vec<[u16; 3]>,
        curves: Vec<Rgb>,
    },
}

impl Default for GainSamples {
    fn default() -> Self {
        Self::Raw(Vec::new())
    }
}

pub(super) struct Grid {
    size: (usize, usize),
    primary: Vec<Rgb>,
    map: GainSamples,
    measured: RefCell<[Option<Measurements>; 2]>,
    transparent: bool,
}

struct Measurements {
    parameter: f32,
    clip: bool,
    luma: Vec<f32>,
    stats: Stats,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Stats {
    pub peak: f32,
    pub percentile: f32,
    pub average: f32,
}

pub(super) fn half_table() -> &'static [f32] {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    TABLE.get_or_init(|| (0..=u16::MAX).map(half).collect())
}

// The meter interpolates PQ and evaluates HLG directly. The filmstrip
// rounds both to a 12-bit index after multiplying by the reciprocal range.
// Preserve those distinct operations, especially for the darkest HLG codes.
pub(super) enum CodeSampling {
    Meter,
    Filmstrip,
}

impl CodeSampling {
    pub(super) fn codes(self, encoding: Encoding) -> Option<&'static [f32]> {
        let Encoding::Unorm {
            bits,
            transfer,
            narrow: false,
            ..
        } = encoding
        else {
            return None;
        };
        // The two HLG tables per use case add 40 KiB total. Keep 16-bit HLG
        // on the float path to avoid a large, rarely used table.
        let slot = match (transfer, bits) {
            (3., 10) => 0,
            (3., 12) => 1,
            (3., 16) => 2,
            (2., 10) => 3,
            (2., 12) => 4,
            _ => return None,
        };
        static METER: [OnceLock<Vec<f32>>; 5] = [const { OnceLock::new() }; 5];
        static FILMSTRIP: [OnceLock<Vec<f32>>; 5] = [const { OnceLock::new() }; 5];
        let tables = match self {
            Self::Meter => &METER,
            Self::Filmstrip => &FILMSTRIP,
        };
        Some(tables[slot].get_or_init(|| {
            let max = (1u32 << bits) - 1;
            if transfer == 2. && matches!(self, Self::Meter) {
                return (0..=max)
                    .map(|code| hlg(code as f32 / max as f32))
                    .collect();
            }
            let lut = if transfer == 2. {
                hlg_table()
            } else {
                pq_table()
            };
            let scale = 1. / max as f32;
            (0..=max)
                .map(|code| match self {
                    Self::Meter => interpolate_pq(lut, code as f32 / max as f32),
                    Self::Filmstrip => lut[(code as f32 * scale * 4096. + 0.5) as usize],
                })
                .collect()
        }))
    }
}

fn interpolate_pq(lut: &[f32], v: f32) -> f32 {
    let x = v.clamp(0., 1.) * 4096.;
    let i = (x as usize).min(4095);
    lut[i] + (x - i as f32) * (lut[i + 1] - lut[i])
}

pub(super) fn half(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exponent = (bits >> 10) & 31;
    let mantissa = u32::from(bits & 1023);
    match exponent {
        0 => f32::from_bits(sign | (127 << 23)) * mantissa as f32 / 16777216.,
        31 if mantissa == 0 => {
            if sign != 0 {
                -65504.0
            } else {
                65504.0
            }
        }
        31 => f32::NAN,
        _ => f32::from_bits(sign | ((u32::from(exponent) + 112) << 23) | (mantissa << 13)),
    }
}

impl Grid {
    pub(super) fn transparent_marker() -> Self {
        Self {
            size: (0, 0),
            primary: Vec::new(),
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: true,
        }
    }

    pub(super) fn set_transparent(&mut self) {
        self.transparent = true;
    }

    pub(super) fn has_transparency(&self) -> bool {
        self.transparent
    }

    pub(super) fn is_empty(&self) -> bool {
        self.primary.is_empty()
    }

    pub(super) fn capture_yuv(encoding: Encoding, yuv: &crate::heif::Yuv) -> Self {
        let plane = &yuv.channels()[0];
        let (w, h) = (plane.width, plane.height);
        let (sx, sy) = ((w / 128).max(1), (h / 128).max(1));
        let size = (w.div_ceil(sx) as usize, h.div_ceil(sy) as usize);
        let lut = CodeSampling::Meter
            .codes(encoding)
            .expect("10-bit PQ or HLG");
        let mut primary = Vec::with_capacity(size.0 * size.1);
        for y in (0..h).step_by(sy as usize) {
            for x in (0..w).step_by(sx as usize) {
                primary.push(yuv.rgb(x as usize, y as usize).map(|v| lut[v as usize]));
            }
        }
        Self {
            size,
            primary,
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        }
    }

    /// Safety: data describes the validated plane passed to CreateTexture2D.
    /// Read exactly three channels from each sampled pixel, respecting row padding.
    pub(super) unsafe fn capture(
        encoding: Encoding,
        data: &D3D11_SUBRESOURCE_DATA,
        (width, height): (u32, u32),
        gain_grid: Option<(u32, u32)>,
    ) -> Self {
        let (w, h) = gain_grid.unwrap_or((width, height));
        // Gain reconstruction needs the original codes from both planes.
        let hlg_codes = matches!(encoding, Encoding::Unorm { transfer: 2., .. });
        let codes = if gain_grid.is_none() {
            CodeSampling::Meter.codes(encoding)
        } else {
            None
        };
        let (sx, sy) = ((w / 128).max(1), (h / 128).max(1));
        let size = (w.div_ceil(sx) as usize, h.div_ceil(sy) as usize);
        let mut primary = Vec::with_capacity(size.0 * size.1);
        let halves = matches!(encoding, Encoding::Half { .. }).then(half_table);
        let coord = |x: u32, from: u32, to: u32| {
            // Only an auxiliary plane of a different size needs remapping.
            if from == to {
                x as usize
            } else {
                (u64::from(2 * x + 1) * u64::from(to) / u64::from(2 * from)) as usize
            }
        };
        for y in (0..h).step_by(sy as usize) {
            let row = unsafe {
                data.pSysMem
                    .cast::<u8>()
                    .add(coord(y, h, height) * data.SysMemPitch as usize)
            };
            if let Some(lut) = codes {
                for x in (0..w).step_by(sx as usize) {
                    let rgb = unsafe {
                        row.cast::<u16>()
                            .add(x as usize * 4)
                            .cast::<[u16; 3]>()
                            .read_unaligned()
                    };
                    // PQ saturates at the last entry. HLG metering keeps
                    // excursions above white, unlike the filmstrip.
                    let max = lut.len() - 1;
                    primary.push(rgb.map(|v| {
                        if hlg_codes && v as usize > max {
                            hlg(v as f32 / max as f32)
                        } else {
                            lut[(v as usize).min(max)]
                        }
                    }));
                }
                continue;
            }
            for x in (0..w).step_by(sx as usize) {
                let i = coord(x, w, width) * 4;
                let pixel = unsafe {
                    match encoding {
                        Encoding::ScRgb => row.cast::<f32>().add(i).cast::<Rgb>().read_unaligned(),
                        Encoding::Half { .. } => row
                            .cast::<u16>()
                            .add(i)
                            .cast::<[u16; 3]>()
                            .read_unaligned()
                            .map(|word| halves.unwrap()[word as usize]),
                        Encoding::Unorm { bits, .. } if bits > 8 => {
                            let max = ((1u32 << bits) - 1) as f32;
                            row.cast::<u16>()
                                .add(i)
                                .cast::<[u16; 3]>()
                                .read_unaligned()
                                .map(|v| v as f32 / max)
                        }
                        _ => row
                            .add(i)
                            .cast::<[u8; 3]>()
                            .read_unaligned()
                            .map(|v| v as f32 / 255.),
                    }
                };
                primary.push(pixel.map(|v| if v.is_finite() { v } else { 0. }));
            }
        }
        let mut grid = Self {
            size,
            primary,
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        };
        if gain_grid.is_none() && codes.is_none() {
            grid.decode(encoding, None);
        }
        grid
    }

    pub(super) fn decode(&mut self, encoding: Encoding, gain: Option<(Metadata, Encoding, Grid)>) {
        if let Some((meta, aux_encoding, aux)) = gain {
            debug_assert_eq!(self.size, aux.size);
            let narrow = encoding.narrow_scale();
            let pq_lut = matches!(encoding, Encoding::Unorm { transfer: 3., .. }).then(pq_table);
            let hlg_weights = match meta.base_gamut as u8 {
                0 => BT709,
                1 => [0.228975, 0.691739, 0.079287],
                _ => [0.2627, 0.678, 0.0593],
            };
            let decode_base_channel = |v: f32| match encoding {
                Encoding::Srgb => srgb(v),
                Encoding::Half { white, .. } => v * white * (80. / 203.),
                Encoding::ScRgb => v,
                Encoding::Unorm { transfer: 3., .. } => {
                    let code = if narrow != 0. {
                        (v * narrow - 16.) / 219.
                    } else {
                        v
                    };
                    let scrgb = if narrow != 0. {
                        pq(code.abs()).copysign(code)
                    } else {
                        interpolate_pq(pq_lut.unwrap(), code)
                    };
                    scrgb * (80. / 203.)
                }
                Encoding::Unorm { transfer, .. } if transfer >= 4. => {
                    if narrow != 0. {
                        (v * narrow - 16.) / 219.
                    } else {
                        v
                    }
                }
                Encoding::Unorm { .. } if meta.base_gamut > 3.5 => v.powf(563. / 256.),
                Encoding::Unorm { .. } if meta.base_gamut > 2.5 => {
                    if v < 0.03125 {
                        v / 16.
                    } else {
                        v.powf(1.8)
                    }
                }
                Encoding::Unorm { .. } if meta.rec709 => rec709(v),
                Encoding::Unorm { .. } => srgb(v),
                _ => v,
            };
            let [min, max, gamma, ..] = meta.params;
            let decode_gain = |v: f32, i: usize| {
                let v = v.clamp(0., 1.);
                if meta.apple {
                    rec709(v)
                } else {
                    min[i] + (max[i] - min[i]) * v.powf(1. / gamma[i].max(0.0001))
                }
            };
            // capture() stores byte codes divided by 255. For a large grid,
            // evaluate each curve once per distinct input instead of per sample.
            // The base and auxiliary can have different bit depths.
            let is_hlg_base = matches!(encoding, Encoding::Unorm { transfer: 2., .. });
            let use_table = |e: Encoding| e.bytes_per_pixel() == 4 && self.primary.len() >= 512;
            let primary: Option<[f32; 256]> = (!is_hlg_base && use_table(encoding))
                .then(|| std::array::from_fn(|v| decode_base_channel(v as f32 / 255.)));
            let index = |v: f32| (v * 255. + 0.5) as u8;
            // Preserve the original quantization so a change in weight
            // only evaluates exp2 once per channel and distinct code.
            let maximum = match aux_encoding {
                Encoding::Unorm { bits: 10, .. } if self.primary.len() >= 2048 => Some(1023),
                e if use_table(e) => Some(255),
                _ => None,
            };
            let mut map = aux.primary;
            self.map = if let Some(max) = maximum {
                let curves = (0..=max)
                    .map(|v| std::array::from_fn(|i| decode_gain(v as f32 / max as f32, i)))
                    .collect();
                let code = |v: f32| (v.clamp(0., 1.) * max as f32 + 0.5) as u16;
                GainSamples::Table {
                    codes: map.iter().map(|p| p.map(code)).collect(),
                    curves,
                }
            } else {
                for pixel in &mut map {
                    *pixel = std::array::from_fn(|i| decode_gain(pixel[i], i));
                }
                GainSamples::Raw(map)
            };
            for base in &mut self.primary {
                *base = if is_hlg_base {
                    let scene = base.map(|v| {
                        let code = if narrow != 0. {
                            (v * narrow - 16.) / 219.
                        } else {
                            v
                        };
                        hlg(code.max(0.))
                    });
                    let luma = dot(scene, hlg_weights).max(1e-6);
                    let factor = luma.powf(0.2) * (1000. / 203.);
                    scene.map(|v| v * factor)
                } else {
                    match &primary {
                        Some(table) => base.map(|v| table[index(v) as usize]),
                        None => base.map(decode_base_channel),
                    }
                };
                if !meta.use_base && !meta.apple {
                    *base = convert(
                        convert(*base, meta.base_gamut, false),
                        meta.alternate_gamut,
                        true,
                    );
                }
            }
        } else if let Encoding::Unorm { transfer, .. } = encoding {
            let scale = encoding.narrow_scale();
            if scale != 0. {
                // The tone mapper samples original codes, not the linear
                // preview. Match the shader, including excursions above white.
                for rgb in &mut self.primary {
                    *rgb = rgb.map(|v| {
                        let code = (v * scale - 16.) / 219.;
                        match transfer as u8 {
                            3 => pq(code.abs()).copysign(code),
                            2 => hlg(code.max(0.)),
                            _ => code,
                        }
                    });
                }
            } else if transfer == 3. {
                // 12-bit interpolation keeps the sparse PQ pass off the powf hot path.
                let lut = pq_table();
                for rgb in &mut self.primary {
                    *rgb = rgb.map(|v| interpolate_pq(lut, v));
                }
            } else if transfer == 2. {
                for rgb in &mut self.primary {
                    *rgb = rgb.map(hlg);
                }
            }
        }
    }

    pub(super) fn stats(
        &self,
        meta: Option<Metadata>,
        gamut: f32,
        parameter: f32,
        clip: bool,
        viewport: Option<[f32; 4]>,
    ) -> Stats {
        if self.primary.is_empty() {
            return Stats {
                peak: 0.,
                percentile: 0.,
                average: 0.,
            };
        }
        // parameter is either gain weight, HLG target peak, or zero for
        // display-independent linear/PQ. Reference white is applied afterwards.
        let mut cached = self.measured.borrow_mut();
        let matches = |entry: &Option<Measurements>| {
            entry.as_ref().is_some_and(|m| {
                m.parameter == parameter
                    && m.clip == clip
                    && (viewport.is_none() || !m.luma.is_empty())
            })
        };
        if !matches(&cached[0]) {
            cached.swap(0, 1);
        }
        if !matches(&cached[0]) {
            let mut peaks = Vec::with_capacity(self.primary.len());
            let mut luma = viewport.map(|_| Vec::with_capacity(self.primary.len()));
            let mut peak = 0f32;
            let mut sum = 0f64;
            let weights = match gamut as u8 {
                0 => BT709,
                1 => [0.228975, 0.691739, 0.079287],
                _ => [0.2627, 0.678, 0.0593],
            };
            let gamma = hlg_gamma(parameter);
            let weight = match meta {
                Some(m) if m.apple => m.params[1][0].max(1.).powf(parameter) - 1.,
                _ => parameter,
            };
            let factors = |boost: Rgb, m: Metadata| {
                if m.apple {
                    boost.map(|v| 1. + weight * v)
                } else {
                    boost.map(|v| (v * weight).exp2())
                }
            };
            let lookup = match (&self.map, meta) {
                (GainSamples::Table { codes, curves }, Some(m)) => Some((
                    codes,
                    curves.iter().map(|&v| factors(v, m)).collect::<Vec<_>>(),
                )),
                _ => None,
            };
            for (i, &base) in self.primary.iter().enumerate() {
                let mut rgb = if let Some(m) = meta {
                    let scale = if let Some((codes, table)) = &lookup {
                        let [r, g, b] = codes[i];
                        [
                            table[r as usize][0],
                            table[g as usize][1],
                            table[b as usize][2],
                        ]
                    } else {
                        let GainSamples::Raw(values) = &self.map else {
                            unreachable!()
                        };
                        factors(values[i], m)
                    };
                    reconstruct(base, scale, m)
                } else {
                    let value = if parameter > 0. {
                        let scale = dot(base, weights).max(1e-6).powf(gamma - 1.) * parameter;
                        base.map(|v| v * scale)
                    } else {
                        base
                    };
                    convert(value, gamut, false)
                };
                if clip {
                    rgb = rgb.map(|v| v.max(0.));
                }
                let [r, g, b] = rgb;
                let high = r.max(g).max(b).max(0.);
                let y = dot(rgb, BT709).max(0.);
                let valid = high.is_finite() && y.is_finite();
                if valid {
                    peak = peak.max(high);
                    sum += f64::from(y);
                    peaks.push(high);
                }
                if let Some(luma) = &mut luma {
                    luma.push(if valid { y } else { 0. });
                }
            }
            let average = (sum / peaks.len().max(1) as f64) as f32;
            let percentile = if peaks.is_empty() {
                0.
            } else {
                let index = ((peaks.len() - 1) as f32 * 0.995).round_ties_even() as usize;
                *peaks.select_nth_unstable_by(index, f32::total_cmp).1
            };
            cached[0] = Some(Measurements {
                parameter,
                clip,
                luma: luma.unwrap_or_default(),
                stats: Stats {
                    peak,
                    percentile,
                    average,
                },
            });
        }
        let measured = cached[0].as_ref().unwrap();
        let mut stats = measured.stats;
        if let Some([w, h, x, y]) = viewport
            && (w > 1. || h > 1.)
        {
            let (cols, rows) = self.size;
            let range = |n: usize, extent: f32, origin: f32| {
                let start = ((-origin / extent) * n as f32).floor() as usize;
                let end = (((1. - origin) / extent) * n as f32).ceil() as usize;
                start.min(n)..end.min(n)
            };
            let xs = range(cols, w, x);
            let ys = range(rows, h, y);
            let count = xs.len() * ys.len();
            if count > 0 {
                let sum: f64 = ys
                    .map(|row| {
                        measured.luma[row * cols + xs.start..row * cols + xs.end]
                            .iter()
                            .map(|&v| v as f64)
                            .sum::<f64>()
                    })
                    .sum();
                stats.average = (sum / count as f64) as f32;
            }
        }
        stats
    }
}

const BT709: Rgb = [0.2126, 0.7152, 0.0722];
fn dot([r, g, b]: Rgb, w: Rgb) -> f32 {
    r * w[0] + g * w[1] + b * w[2]
}

fn reconstruct(base: Rgb, scale: Rgb, m: Metadata) -> Rgb {
    if m.apple {
        return convert(
            std::array::from_fn(|i| base[i] * scale[i]),
            m.base_gamut,
            false,
        );
    }
    let hdr = std::array::from_fn(|i| {
        let value = (base[i] + m.params[3][i]) * scale[i] - m.params[4][i];
        if m.use_base { value.max(0.) } else { value }
    });
    convert(
        hdr,
        if m.use_base {
            m.base_gamut
        } else {
            m.alternate_gamut
        },
        false,
    )
}

pub(super) fn srgb(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}
pub(super) fn rec709(v: f32) -> f32 {
    if v < 0.081 {
        v / 4.5
    } else {
        ((v + 0.099) / 1.099).powf(1. / 0.45)
    }
}
pub(super) fn pq_table() -> &'static [f32] {
    static PQ: OnceLock<Vec<f32>> = OnceLock::new();
    PQ.get_or_init(|| (0..=4096).map(|i| pq(i as f32 / 4096.)).collect())
}
pub(super) fn pq(v: f32) -> f32 {
    let y = v.powf(32. / 2523.);
    125. * ((y - 3424. / 4096.).max(0.) / (2413. / 128. - 2392. / 128. * y).max(1e-6))
        .powf(16384. / 2610.)
}
pub(super) fn hlg_table() -> &'static [f32] {
    static HLG: OnceLock<Vec<f32>> = OnceLock::new();
    HLG.get_or_init(|| (0..=4096).map(|i| hlg(i as f32 / 4096.)).collect())
}
pub(super) fn hlg(v: f32) -> f32 {
    if v <= 0.5 {
        v * v / 3.
    } else {
        (((v - 0.5599107) / 0.17883277).exp() + 0.28466892) / 12.
    }
}
pub(super) fn hlg_gamma(target: f32) -> f32 {
    (1.2 + 0.42 * ((target * 80.).max(100.) / 1000.).log10()).clamp(1., 1.35)
}

// Match the matrices in Rendering/Shaders/GainMap.hlsl.
#[allow(clippy::excessive_precision)]
pub(super) fn convert([r, g, b]: Rgb, gamut: f32, from_709: bool) -> Rgb {
    match (gamut as u8, from_709) {
        (2, false) => [
            1.660491 * r - 0.587641 * g - 0.072850 * b,
            -0.124550 * r + 1.132900 * g - 0.008349 * b,
            -0.018151 * r - 0.100579 * g + 1.118730 * b,
        ],
        (1, false) => [
            1.224940 * r - 0.224940 * g,
            -0.042057 * r + 1.042057 * g,
            -0.019638 * r - 0.078636 * g + 1.098274 * b,
        ],
        (3, false) => [
            2.034368 * r - 0.727634 * g - 0.306733 * b,
            -0.228827 * r + 1.231753 * g - 0.002927 * b,
            -0.008558 * r - 0.153268 * g + 1.161827 * b,
        ],
        (4, false) => [1.398356 * r - 0.398356 * g, g, -0.042929 * g + 1.042929 * b],
        (2, true) => [
            0.6274040 * r + 0.3292820 * g + 0.0433136 * b,
            0.0690970 * r + 0.9195400 * g + 0.0113612 * b,
            0.0163916 * r + 0.0880132 * g + 0.8955951 * b,
        ],
        (1, true) => [
            0.822462 * r + 0.177538 * g,
            0.033194 * r + 0.966806 * g,
            0.017083 * r + 0.072398 * g + 0.910519 * b,
        ],
        (3, true) => [
            0.529280 * r + 0.330153 * g + 0.140567 * b,
            0.098366 * r + 0.873464 * g + 0.028170 * b,
            0.016875 * r + 0.117659 * g + 0.865466 * b,
        ],
        (4, true) => [0.715126 * r + 0.284874 * g, g, 0.041162 * g + 0.958838 * b],
        _ => [r, g, b],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_meter_tables_match_scalar_curves_at_every_byte_and_preserve_wider_planes() {
        let apple = crate::apple::metadata(7.37);
        let mut rgb = apple;
        rgb.apple = false;
        rgb.params[0] = [-0.4, 0., -1., 0.];
        rgb.params[1] = [1., 1.5, 2.25, 0.];
        rgb.params[2] = [0.5, 1., 1.8, 0.];
        let grid = |bits: u32, count: usize| Grid {
            size: (count, 1),
            primary: (0..count)
                .map(|i| {
                    [i, i + 77, 255 - i % 256].map(|code| {
                        let v = (code % 256) as f32;
                        if bits == 8 {
                            v / 255.
                        } else {
                            (v * 4. + 1.) / 1023.
                        }
                    })
                })
                .collect(),
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        };
        let encoding = |bits| Encoding::Unorm {
            bits,
            transfer: 0.,
            gamut: 1.,
            narrow: false,
        };
        for mut meta in [apple, rgb] {
            for (bits, aux) in [(8, 8), (10, 8), (8, 10)] {
                for (gamut, rec709) in [(1., false), (2., true), (3., false), (4., false)] {
                    meta.base_gamut = gamut;
                    meta.rec709 = rec709;
                    let decode = |count| {
                        let mut primary = grid(bits, count);
                        primary.decode(
                            encoding(bits),
                            Some((meta, encoding(aux), grid(aux, count))),
                        );
                        primary
                    };
                    let scalar = decode(256);
                    let fast = decode(if aux == 10 { 2048 } else { 512 });
                    assert_eq!(&fast.primary[..256], scalar.primary);
                    for weight in [0., 0.125, 0.45, 1.] {
                        for clip in [false, true] {
                            let stats = |g: &Grid| {
                                g.stats(Some(meta), gamut, weight, clip, Some([1., 1., 0., 0.]))
                            };
                            let a = stats(&scalar);
                            let b = stats(&fast);
                            assert_eq!(a.peak, b.peak);
                            assert_eq!(a.average, b.average);
                            let samples = scalar.measured.borrow();
                            let expected = &samples[0].as_ref().unwrap().luma;
                            let expanded = fast.measured.borrow();
                            assert_eq!(&expanded[0].as_ref().unwrap().luma[..256], expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn word_tables_match_every_code_and_ignore_other_encodings() {
        let lut = pq_table();
        for bits in [10, 12, 16] {
            let encoding = Encoding::Unorm {
                bits,
                transfer: 3.,
                gamut: 2.,
                narrow: false,
            };
            let meter = CodeSampling::Meter.codes(encoding).unwrap();
            let strip = CodeSampling::Filmstrip.codes(encoding).unwrap();
            let max = (1u32 << bits) - 1;
            let scale = 1. / max as f32;
            for code in 0..=max {
                let x = code as f32 / max as f32 * 4096.;
                let i = (x as usize).min(4095);
                let expected = lut[i] + (x - i as f32) * (lut[i + 1] - lut[i]);
                assert_eq!(meter[code as usize].to_bits(), expected.to_bits());
                let nearest = (code as f32 * scale * 4096. + 0.5) as usize;
                assert_eq!(strip[code as usize].to_bits(), lut[nearest].to_bits());
            }
        }
        for bits in [10, 12] {
            let encoding = Encoding::Unorm {
                bits,
                transfer: 2.,
                gamut: 2.,
                narrow: false,
            };
            let meter = CodeSampling::Meter.codes(encoding).unwrap();
            let strip = CodeSampling::Filmstrip.codes(encoding).unwrap();
            let max = (1u32 << bits) - 1;
            let scale = 1. / max as f32;
            for code in 0..=max {
                let expected = hlg(code as f32 / max as f32);
                assert_eq!(meter[code as usize].to_bits(), expected.to_bits());
                let i = (code as f32 * scale * 4096. + 0.5) as usize;
                assert_eq!(
                    strip[code as usize].to_bits(),
                    hlg(i as f32 / 4096.).to_bits()
                );
            }
        }
        for (bits, transfer, narrow) in [
            (8, 3., false),
            (10, 1., false),
            (16, 3., true),
            (8, 2., false),
            (16, 2., false),
            (10, 2., true),
            (12, 2., true),
        ] {
            let encoding = Encoding::Unorm {
                bits,
                transfer,
                gamut: 2.,
                narrow,
            };
            assert!(CodeSampling::Meter.codes(encoding).is_none());
            assert!(CodeSampling::Filmstrip.codes(encoding).is_none());
        }
    }

    #[test]
    fn hdr_sampling_respects_padded_rows_and_leaves_gain_codes_untouched() {
        for (bits, transfer) in [(10, 3.), (10, 2.), (12, 2.)] {
            let max = (1u16 << bits) - 1;
            let rows = [max / 2 + 1, max, 0, max, 42, u16::MAX, 17, max + 1, 511];
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: rows.as_ptr().cast(),
                SysMemPitch: 10,
                ..Default::default()
            };
            let encoding = Encoding::Unorm {
                bits,
                transfer,
                gamut: 2.,
                narrow: false,
            };
            // SAFETY: one full pixel on each row, no trailing padding on row two.
            let single = unsafe { Grid::capture(encoding, &data, (1, 2), None) };
            let mut raw = unsafe { Grid::capture(encoding, &data, (1, 2), Some((1, 2))) };
            assert_eq!(raw.primary[0], [rows[0] as f32 / max as f32, 1., 0.]);
            assert!(raw.primary[1][0] > 1.);
            raw.decode(encoding, None);
            assert_eq!(single.primary, raw.primary);
        }
    }

    #[test]
    fn native_sampling_obeys_padding_and_matches_gain_pixel_centres() {
        let rows = [1023u16, 0, 0, 1023, 42, 42, 0, 1023, 0, 1023, 42, 42];
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: rows.as_ptr().cast(),
            SysMemPitch: 12,
            ..Default::default()
        };
        let encoding = Encoding::Unorm {
            bits: 10,
            transfer: 0.,
            gamut: 0.,
            narrow: false,
        };
        // The source is one pixel wide with two trailing padding words per row.
        let grid = unsafe { Grid::capture(encoding, &data, (1, 2), Some((2, 3))) };
        assert_eq!(
            grid.primary,
            [
                [1., 0., 0.],
                [1., 0., 0.],
                [0., 1., 0.],
                [0., 1., 0.],
                [0., 1., 0.],
                [0., 1., 0.]
            ]
        );
    }

    #[test]
    fn split_hlg_keeps_both_peaks_and_only_abl_builds_luma() {
        let grid = Grid {
            size: (2, 1),
            primary: vec![[1.; 3], [0.1; 3]],
            ..Grid::transparent_marker()
        };
        for target in [1000., 400., 1000.] {
            grid.stats(None, 2., target, false, None);
        }
        {
            let cached = grid.measured.borrow();
            for (entry, target) in cached.iter().zip([1000., 400.]) {
                let m = entry.as_ref().unwrap();
                assert_eq!(m.parameter, target);
                assert!(m.luma.is_empty());
            }
        }
        grid.stats(None, 2., 1000., false, Some([1., 1., 0., 0.]));
        assert_eq!(grid.measured.borrow()[0].as_ref().unwrap().luma.len(), 2);
    }

    #[test]
    fn pq_curve_and_hlg_peak_follow_shader() {
        let mut grid = Grid {
            size: (3, 1),
            primary: vec![[0.; 3], [0.5080784; 3], [0.7518271; 3]],
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        };
        grid.decode(
            Encoding::Unorm {
                bits: 16,
                transfer: 3.,
                gamut: 2.,
                narrow: false,
            },
            None,
        );
        let stats = grid.stats(None, 2., 0., false, None);
        assert!((stats.peak - 12.5).abs() < 0.002);
        assert!((stats.average - 13.75 / 3.).abs() < 0.001);
        assert_eq!(stats.peak, stats.percentile);
        let mut grid = Grid {
            size: (1, 1),
            primary: vec![[0.75; 3]],
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        };
        grid.decode(
            Encoding::Unorm {
                bits: 10,
                transfer: 2.,
                gamut: 2.,
                narrow: false,
            },
            None,
        );
        assert!((grid.stats(None, 2., 12.5, false, None).peak - 203. / 80.).abs() < 0.01);
        assert!(grid.stats(None, 2., 5., false, None).peak < 2.);
    }

    #[test]
    fn half_decodes_infinities_distinct_from_nan_and_inverse_map_uses_weight() {
        assert_eq!(half(0x7c00), 65504.0);
        assert_eq!(half(0xfc00), -65504.0);
        assert!(half(0x7e00).is_nan());
        assert!(half(0xfe01).is_nan());

        let meta = Metadata {
            params: [[-1.0; 4], [0.0; 4], [1.0; 4], [0.0; 4], [0.0; 4]],
            headroom: [1.0, 0.0],
            apple: false,
            use_base: true,
            base_gamut: 0.0,
            alternate_gamut: 0.0,
            rec709: false,
            base_managed: false,
        };
        let mut grid = Grid {
            size: (1, 1),
            primary: vec![[1.0; 3]],
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        };
        let aux = Grid {
            size: (1, 1),
            primary: vec![[0.0; 3]],
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        };
        let enc = Encoding::Unorm {
            bits: 10,
            transfer: 0.,
            gamut: 0.,
            narrow: false,
        };
        grid.decode(enc, Some((meta, enc, aux)));
        // weight 0.0 -> HDR base (1.0), weight 0.5 -> exp2(-0.5), weight 1.0 -> 0.5
        let full = grid.stats(Some(meta), 0., 0.0, false, None).peak;
        let mid = grid.stats(Some(meta), 0., 0.5, false, None).peak;
        let sdr = grid.stats(Some(meta), 0., 1.0, false, None).peak;
        assert!((full - 1.0).abs() < 1e-5, "{full}");
        assert!((mid - 2f32.powf(-0.5)).abs() < 1e-5, "{mid}");
        assert!((sdr - 0.5).abs() < 1e-5, "{sdr}");
    }

    #[test]
    fn pq_and_hlg_base_inverse_gain_maps_meter_in_iso_reference_units() {
        let stops = (1000.0f32 / 203.0).log2();
        let meta = Metadata {
            params: [[-stops; 4], [0.0; 4], [1.0; 4], [0.0; 4], [0.0; 4]],
            headroom: [stops, 0.0],
            apple: false,
            use_base: true,
            base_gamut: 2.0,
            alternate_gamut: 2.0,
            rec709: false,
            base_managed: false,
        };
        let aux_enc = Encoding::Unorm {
            bits: 10,
            transfer: 0.,
            gamut: 0.,
            narrow: false,
        };
        // 10-bit PQ code 769 / 1023 ~= 1000 nits -> 1000/203 ISO units at weight 0, 1.0 at weight 1.
        let mut pq_grid = Grid {
            size: (1, 1),
            primary: vec![[769. / 1023.; 3]],
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        };
        let pq_aux = Grid {
            size: (1, 1),
            primary: vec![[0.0; 3]],
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        };
        pq_grid.decode(
            Encoding::Unorm {
                bits: 10,
                transfer: 3.,
                gamut: 2.,
                narrow: false,
            },
            Some((meta, aux_enc, pq_aux)),
        );
        let pq_full = pq_grid.stats(Some(meta), 2., 0.0, false, None).peak;
        let pq_mid = pq_grid.stats(Some(meta), 2., 0.5, false, None).peak;
        let pq_sdr = pq_grid.stats(Some(meta), 2., 1.0, false, None).peak;
        assert!((pq_full - 1000. / 203.).abs() < 0.05, "pq_full={pq_full}");
        assert!(
            (pq_mid - (1000. / 203.0f32).sqrt()).abs() < 0.05,
            "pq_mid={pq_mid}"
        );
        assert!((pq_sdr - 1.0).abs() < 0.02, "pq_sdr={pq_sdr}");

        // 10-bit HLG peak 1.0 -> 1000/203 ISO units at weight 0, 1.0 at weight 1.
        let mut hlg_grid = Grid {
            size: (1, 1),
            primary: vec![[1.0; 3]],
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        };
        let hlg_aux = Grid {
            size: (1, 1),
            primary: vec![[0.0; 3]],
            map: GainSamples::default(),
            measured: RefCell::default(),
            transparent: false,
        };
        hlg_grid.decode(
            Encoding::Unorm {
                bits: 10,
                transfer: 2.,
                gamut: 2.,
                narrow: false,
            },
            Some((meta, aux_enc, hlg_aux)),
        );
        let hlg_full = hlg_grid.stats(Some(meta), 2., 0.0, false, None).peak;
        let hlg_sdr = hlg_grid.stats(Some(meta), 2., 1.0, false, None).peak;
        assert!(
            (hlg_full - 1000. / 203.).abs() < 0.05,
            "hlg_full={hlg_full}"
        );
        assert!((hlg_sdr - 1.0).abs() < 0.02, "hlg_sdr={hlg_sdr}");
    }
}
