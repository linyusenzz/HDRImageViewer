//! Luminance distribution and horizontal waveform shared with Histogram.hlsl.
//! These are linear scRGB luminance values in nits, not the three RGB bins.
use super::{Region, plot};
use std::sync::Arc;

const BINS: usize = 8192;
const START: u32 = 0x2c00;
const WIDTH: usize = 256;
const HEIGHT: usize = 112;
pub(super) const CELLS: usize = BINS + WIDTH * HEIGHT;

pub(super) struct Levels(pub(super) Vec<u32>);

impl Levels {
    pub(super) fn new() -> Self {
        Self(vec![0; CELLS])
    }

    // The exponent and first seven mantissa bits provide 128 bins per
    // stop. The half-bin error is <= 1/256 of the lower endpoint.
    fn index(nits: f32) -> usize {
        if nits == 0. {
            return 0;
        }
        ((nits.to_bits() >> 16).saturating_sub(START) as usize + 1).min(BINS - 1)
    }

    pub(super) fn add(&mut self, nits: f32, x: u32, width: u32) {
        self.0[Self::index(nits)] += 1;
        let column = x as usize * WIDTH / width as usize;
        let row = (((1. + nits).to_bits() >> 20) as usize - 127 * 8).min(HEIGHT - 1);
        self.0[BINS + row * WIDTH + column] += 1;
    }

    pub(super) fn merge(&mut self, other: &Self) {
        for (dst, src) in self.0.iter_mut().zip(&other.0) {
            *dst += src;
        }
    }

    pub(super) fn percentiles(&self, count: u32, peak: f32) -> [f32; 4] {
        let mut result = [0.; 4];
        if count == 0 {
            return result;
        }
        let ranks = [900, 950, 990, 999].map(|q| (u64::from(count) * q).div_ceil(1000));
        let mut next = 0;
        let mut seen = 0u64;
        for (index, &frequency) in self.0[..BINS].iter().enumerate() {
            seen += u64::from(frequency);
            while seen >= ranks[next] {
                if index != 0 {
                    let bits = ((index as u32 - 1 + START) << 16) | 0x8000;
                    result[next] = f32::from_bits(bits).min(peak);
                }
                next += 1;
                if next == ranks.len() {
                    return result;
                }
            }
        }
        result
    }

    pub(super) fn waveform(&self, light: bool) -> Arc<[u8]> {
        let bg = if light {
            [247., 250., 250.]
        } else {
            [23., 29., 34.]
        };
        let fg = if light {
            [0., 90., 102.]
        } else {
            [90., 245., 225.]
        };
        let wave = &self.0[BINS..];
        let maximum = (*wave.iter().max().unwrap()).max(1) as f32;
        let scale = 0.6 / maximum.ln_1p();
        plot(
            WIDTH,
            HEIGHT,
            (0..HEIGHT).rev().flat_map(|row| {
                let start = row * WIDTH;
                wave[start..start + WIDTH].iter().map(move |&n| {
                    let alpha = if n != 0 {
                        0.4 + (n as f32).ln_1p() * scale
                    } else if row % 16 == 0 {
                        0.16
                    } else {
                        0.
                    };
                    std::array::from_fn(|i| (bg[i] + (fg[i] - bg[i]) * alpha) as u8)
                })
            }),
        )
    }
}

impl Region {
    pub(super) fn horizontal_range(self) -> (u32, u32) {
        let whole = self.whole();
        (self.origin.0 - whole.origin.0, whole.size.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extreme_finite_values_and_last_column_stay_in_range() {
        let mut bins = Levels::new();
        for value in [0., f32::from_bits(1), 0.00001, 65504. * 80., f32::MAX] {
            bins.add(value, 19999, 20000);
        }
        assert_eq!(bins.0[..BINS].iter().sum::<u32>(), 5);
        assert_eq!(bins.0[BINS..].iter().sum::<u32>(), 5);
        assert_eq!(bins.0.last(), Some(&2));
    }

    #[test]
    fn quantiles_use_nearest_rank_and_keep_zero_separate() {
        let mut values = Levels::new();
        assert_eq!(values.percentiles(0, 0.), [0.; 4]);
        for i in 1..=1000 {
            values.add(if i <= 900 { 0. } else { i as f32 }, i - 1, 1000);
        }
        let actual = values.percentiles(1000, 1000.);
        assert_eq!(actual[0], 0.);
        for (measured, exact) in actual.into_iter().zip([0., 950., 990., 999.]) {
            assert!((measured - exact).abs() <= exact / 256.);
        }
        assert_eq!(values.0[BINS..].iter().sum::<u32>(), 1000);
        assert_eq!(values.0[BINS], 4);
    }
}
