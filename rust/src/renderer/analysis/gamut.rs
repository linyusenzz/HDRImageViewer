//! CIE 1931 xy, matching Rendering/ChromaticityDiagram.cs. The observer
//! data and derived diagram are CC BY-SA 4.0. See Rendering/Data/NOTICE.md.
use super::plot;
use std::sync::{Arc, OnceLock};

const W: usize = 320;
const H: usize = 360;
const MAX: [f32; 2] = [0.8, 0.9];
const STEP: f32 = MAX[0] / W as f32;
const TOLERANCE: f32 = STEP / 2.;
pub const THRESHOLDS: [f32; 4] = [0., 0.01, 0.1, 1.];
pub const PRIMARIES: [[Point; 3]; 3] = [
    [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]],
    [[0.68, 0.32], [0.265, 0.69], [0.15, 0.06]],
    [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]],
];
type Point = [f32; 2];
type Edge = [Point; 2];

pub fn chromaticity(rgb: [f32; 3]) -> Option<Point> {
    let [r, g, b] = rgb.map(f64::from);
    // Retain extended scRGB values, including negative channels.
    let x = 0.4123907992659595 * r + 0.357584339383878 * g + 0.1804807884018343 * b;
    let y = 0.2126390058715104 * r + 0.7151686787677559 * g + 0.0721923153607337 * b;
    let z = 0.0193308187155919 * r + 0.1191947797946259 * g + 0.9505321522496606 * b;
    let sum = x + y + z;
    (sum > 1e-10 && sum.is_finite() && y > 1e-10).then(|| [(x / sum) as f32, (y / sum) as f32])
}

fn bin([x, y]: Point) -> Option<usize> {
    if !(0.0..=MAX[0]).contains(&x) || !(0.0..=MAX[1]).contains(&y) {
        return None;
    }
    let bx = ((x / MAX[0] * W as f32) as usize).min(W - 1);
    let by = ((y / MAX[1] * H as f32) as usize).min(H - 1);
    Some(by * W + bx)
}

fn edges(points: &[Point]) -> impl Iterator<Item = Edge> + '_ {
    points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(&a, &b)| [a, b])
}

// A horizontal ray tests only segments crossing this scanline. The row
// index also includes segments within a half-bin of either row boundary.
fn locate([x, y]: Point, candidates: &[Edge]) -> (bool, f32) {
    let mut inside = false;
    let mut distance = f32::INFINITY;
    for &[[ax, ay], [bx, by]] in candidates {
        if (ay > y) != (by > y) && x < (ax - bx) * (y - by) / (ay - by) + bx {
            inside = !inside;
        }
        let dx = bx - ax;
        let dy = by - ay;
        let length = dx * dx + dy * dy;
        let t = if length > 0. {
            (((x - ax) * dx + (y - ay) * dy) / length).clamp(0., 1.)
        } else {
            0.
        };
        let ex = x - (ax + t * dx);
        let ey = y - (ay + t * dy);
        distance = distance.min(ex * ex + ey * ey);
    }
    (inside, distance)
}

struct Diagram {
    rows: Vec<Vec<Edge>>,
    cells: Vec<i8>,
    background: Vec<[u8; 3]>,
    locus: Vec<Point>,
}
fn diagram() -> &'static Diagram {
    static DIAGRAM: OnceLock<Diagram> = OnceLock::new();
    DIAGRAM.get_or_init(Diagram::new)
}
impl Diagram {
    fn new() -> Self {
        let locus: Vec<_> = include_str!("../../../../Rendering/Data/CIE_xyz_1931_2deg.csv")
            .lines()
            .filter_map(|line| {
                let mut values = line.split(',');
                let nm = values.next()?.parse::<usize>().unwrap();
                if !(380..=700).contains(&nm) {
                    return None;
                }
                let [x, y, z] =
                    std::array::from_fn(|_| values.next().unwrap().parse::<f64>().unwrap());
                let sum = x + y + z;
                Some([(x / sum) as f32, (y / sum) as f32])
            })
            .collect();
        let mut rows = Vec::with_capacity(H);
        let mut cells = Vec::with_capacity(W * H);
        let mut background = Vec::with_capacity(W * H);
        let margin = TOLERANCE + STEP * std::f32::consts::FRAC_1_SQRT_2 + 1e-6;
        for j in 0..H {
            let y = (j as f32 + 0.5) * STEP;
            let candidates: Vec<_> = edges(&locus)
                .filter(|&[[_, ay], [_, by]]| ay.min(by) <= y + margin && ay.max(by) >= y - margin)
                .collect();
            for i in 0..W {
                let x = (i as f32 + 0.5) * STEP;
                let (inside, distance) = locate([x, y], &candidates);
                cells.push(if distance <= margin * margin {
                    0
                } else if inside {
                    1
                } else {
                    -1
                });
                // At least one channel is at maximum inside the locus.
                // Zero is a sentinel for uncoloured cells outside it.
                background.push(if inside { illustration(x, y) } else { [0; 3] });
            }
            rows.push(candidates);
        }
        Self {
            rows,
            cells,
            background,
            locus,
        }
    }
    fn physical(&self, p: Point, index: usize) -> bool {
        match self.cells[index] {
            0 => {
                let (inside, distance) = locate(p, &self.rows[index / W]);
                inside || distance <= TOLERANCE * TOLERANCE
            }
            class => class > 0,
        }
    }
}

// Cache the ink coverage of the static 1 DIP strokes. The bitmap is
// 320 samples across and the visible plot is 230–238 DIPs wide. Blend
// only the covered pixels when the density, theme or visibility changes.
struct Stroke(Vec<(u32, f32)>);

impl Stroke {
    fn new(points: &[Point], dash: Option<(f32, f32)>) -> Self {
        const DIP: f32 = W as f32 / 234.;
        let mut coverage = vec![0f32; W * H];
        let mut distance = 0.;
        for [[x, y], [u, v]] in edges(points) {
            let dx = (u - x) / STEP;
            let dy = (v - y) / STEP;
            let length = dx.hypot(dy);
            let steps = (length * 4.).ceil().max(1.) as usize;
            for k in 0..=steps {
                let t = k as f32 / steps as f32;
                if dash.is_some_and(|(on, period)| (distance + t * length) / DIP % period >= on) {
                    continue;
                }
                let cx = x / STEP + dx * t - 0.5;
                let cy = y / STEP + dy * t - 0.5;
                let ix = cx.round() as usize;
                let iy = cy.round() as usize;
                for j in iy.saturating_sub(1)..=(iy + 1).min(H - 1) {
                    for i in ix.saturating_sub(1)..=(ix + 1).min(W - 1) {
                        let x = i as f32 - cx;
                        let y = j as f32 - cy;
                        let alpha = (DIP + 1.) * 0.5 - (x * x + y * y).sqrt();
                        let value = &mut coverage[j * W + i];
                        *value = value.max(alpha.min(1.));
                    }
                }
            }
            distance += length;
        }
        Self(
            coverage
                .into_iter()
                .enumerate()
                .filter_map(|(i, a)| (a > 0.).then_some((i as u32, a)))
                .collect(),
        )
    }
}

fn strokes() -> &'static [Stroke; 4] {
    static STROKES: OnceLock<[Stroke; 4]> = OnceLock::new();
    STROKES.get_or_init(|| {
        [
            Stroke::new(&diagram().locus, None),
            Stroke::new(&PRIMARIES[0], None),
            Stroke::new(&PRIMARIES[1], Some((4., 7.))),
            Stroke::new(&PRIMARIES[2], Some((1., 4.))),
        ]
    })
}

fn illustration(x: f32, y: f32) -> [u8; 3] {
    let z = 1. - x - y;
    let rgb = [
        3.24097 * x - 1.5373832 * y - 0.49861076 * z,
        -0.96924365 * x + 1.8759675 * y + 0.04155506 * z,
        0.05563008 * x - 0.20397696 * y + 1.0569715 * z,
    ];
    let scale = rgb.into_iter().fold(0.00001, f32::max);
    rgb.map(|v| {
        let c = v.max(0.) / scale;
        let encoded = if c <= 0.0031308 {
            12.92 * c
        } else {
            1.055 * c.powf(1. / 2.4) - 0.055
        };
        (encoded * 255.).round() as u8
    })
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Counts {
    pub physical: u32,
    pub non_physical: u32,
    pub outside: u32,
    pub invalid: u32,
    pub dark: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layers {
    pub light: bool,
    pub filter: usize,
    pub non_physical: bool,
    pub outlines: [bool; 3],
    pub sources: [bool; 2],
}
impl Layers {
    // Keep the legend and density bitmap on the same palette.
    pub fn colors(self) -> [[u8; 3]; 3] {
        if self.light {
            [[0, 105, 135], [175, 80, 0], [75, 85, 95]]
        } else {
            [[80, 210, 235], [255, 165, 75], [190, 198, 205]]
        }
    }

    pub fn surface(self) -> [u8; 3] {
        if self.light {
            [244, 246, 248]
        } else {
            [33, 35, 38]
        }
    }
}

impl Default for Layers {
    fn default() -> Self {
        Self {
            light: false,
            filter: 0,
            non_physical: true,
            outlines: [true; 3],
            sources: [true; 2],
        }
    }
}

pub struct Distribution {
    bins: Vec<[u32; 4]>,
    crosses: Vec<u8>,
    counts: [Counts; 4],
    non_finite: u32,
    diagram: &'static Diagram,
}

impl Distribution {
    pub(super) fn new() -> Self {
        Self {
            bins: vec![[0; 4]; W * H],
            crosses: vec![0; W * H],
            counts: Default::default(),
            non_finite: 0,
            diagram: diagram(),
        }
    }
    // Store disjoint luminance bands. Filtering only needs a new plot,
    // never another GPU readback, frame scan, or histogram calculation.
    pub(super) fn add(&mut self, rgb: [f32; 3], nits: f32) {
        if !rgb.iter().all(|v| v.is_finite()) {
            self.non_finite += 1;
            return;
        }
        let band = usize::from(nits >= THRESHOLDS[1])
            + usize::from(nits >= THRESHOLDS[2])
            + usize::from(nits >= THRESHOLDS[3]);
        let counts = &mut self.counts[band];
        let Some(p) = chromaticity(rgb) else {
            counts.invalid += 1;
            return;
        };
        if let Some(i) = bin(p) {
            if self.diagram.physical(p, i) {
                self.bins[i][band] += 1;
                counts.physical += 1;
                return;
            }
            self.crosses[i] |= 1 << band;
        } else {
            counts.outside += 1;
        }
        counts.non_physical += 1;
    }
    pub fn counts(&self, filter: usize) -> Counts {
        let mut c = Counts {
            invalid: self.non_finite,
            ..Default::default()
        };
        for (i, b) in self.counts.iter().enumerate() {
            if i < filter {
                c.dark += b.invalid + b.non_physical + b.physical;
                continue;
            }
            c.invalid += b.invalid;
            c.physical += b.physical;
            c.non_physical += b.non_physical;
            c.outside += b.outside;
        }
        c
    }
    pub fn draw(&self, layers: Layers) -> Arc<[u8]> {
        self.plot(layers, None)
    }

    pub fn plot(&self, layers: Layers, alternate: Option<&Self>) -> Arc<[u8]> {
        layers.render(Some(self), alternate)
    }
}

impl Layers {
    pub fn empty_plot(self) -> Arc<[u8]> {
        self.render(None, None)
    }

    // An empty diagram has the same axes and boundaries without allocating
    // a histogram or treating a missing preview as a frame of black pixels.
    fn render(self, data: Option<&Distribution>, alternate: Option<&Distribution>) -> Arc<[u8]> {
        let layers = self;
        let bins = data.map_or(&[][..], |d| d.bins.as_slice());
        let [sdr, hdr, overlap] = layers.colors();
        let bg = layers.surface();
        let ink = if layers.light { [0; 3] } else { [255; 3] };
        let mix = |a: [u8; 3], b: [u8; 3], opacity: f32| {
            std::array::from_fn(|i| {
                (a[i] as f32 * (1. - opacity) + b[i] as f32 * opacity).round() as u8
            })
        };
        let wash = 48. / 255. * if alternate.is_some() { 0.18 } else { 0.40 };
        let mut pixels = diagram().background.clone();
        let density = |b: &[u32; 4]| b[layers.filter..].iter().sum::<u32>();
        let peak = (1.0
            + bins
                .iter()
                .chain(alternate.into_iter().flat_map(|d| &d.bins))
                .map(density)
                .max()
                .unwrap_or_default() as f32)
            .ln()
            .max(f32::EPSILON);
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let hue = *pixel;
            *pixel = if hue == [0; 3] {
                bg
            } else {
                mix(bg, hue, wash)
            };
            let (x, y) = (i % W, i / W);
            if x.is_multiple_of(80) || x == W - 1 || y.is_multiple_of(80) {
                *pixel = mix(*pixel, ink, 0.045);
            }
            let Some(b) = bins.get(i) else { continue };
            let n = density(b);
            if let Some(other) = alternate {
                let a = if layers.sources[0] { n } else { 0 };
                let b = if layers.sources[1] {
                    density(&other.bins[i])
                } else {
                    0
                };
                let color = match (a, b) {
                    (0, 0) => continue,
                    (_, 0) => sdr,
                    (0, _) => hdr,
                    _ => overlap,
                };
                let alpha = (48. + 192. * ((1. + a.max(b) as f32).ln() / peak).powf(0.65)) / 255.;
                *pixel = mix(*pixel, color, alpha);
            } else if n > 0 {
                let t = (1. + n as f32).ln() / peak;
                let alpha = (48. + 192. * t.powf(0.65)) / 255.;
                let chroma = if hue == [0; 3] {
                    illustration((x as f32 + 0.5) * STEP, (y as f32 + 0.5) * STEP)
                } else {
                    hue
                };
                *pixel = mix(*pixel, mix(chroma, [255; 3], 0.35), alpha);
            }
        }
        if layers.non_physical
            && let Some(data) = data
        {
            for (i, &bits) in data.crosses.iter().enumerate() {
                let mut bits = if alternate.is_none() || layers.sources[0] {
                    bits
                } else {
                    0
                };
                if let Some(other) = alternate
                    && layers.sources[1]
                {
                    bits |= other.crosses[i];
                }
                if bits >> layers.filter == 0 {
                    continue;
                }
                for offset in -1isize..=1 {
                    for dx in [offset, -offset] {
                        if let (Some(x), Some(y)) = (
                            (i % W).checked_add_signed(dx),
                            (i / W).checked_add_signed(offset),
                        ) && x < W
                            && y < H
                        {
                            pixels[y * W + x] = if layers.light {
                                [196, 43, 28]
                            } else {
                                [255, 125, 133]
                            };
                        }
                    }
                }
            }
        }
        for (index, stroke) in strokes().iter().enumerate() {
            if index != 0 && !layers.outlines[index - 1] {
                continue;
            }
            let opacity = if index == 0 { 0.8 } else { 0.55 };
            for &(pos, coverage) in &stroke.0 {
                let pixel = &mut pixels[pos as usize];
                *pixel = mix(*pixel, ink, coverage * opacity);
            }
        }
        plot(
            W,
            H,
            pixels.as_chunks::<W>().0.iter().rev().flatten().copied(),
        )
    }
}

pub fn in_plot(point: Point) -> bool {
    bin(point).is_some()
}
pub fn physical(point: Point) -> bool {
    bin(point).is_some_and(|i| diagram().physical(point, i))
}
pub fn contains([x, y]: Point, triangle: &[Point; 3]) -> bool {
    let cross = |[[ax, ay], [bx, by]]: Edge| (bx - ax) * (y - ay) - (by - ay) * (x - ax);
    edges(triangle).all(|e| cross(e) >= -0.00001) || edges(triangle).all(|e| cross(e) <= 0.00001)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antialiased_boundaries_are_sparse_and_dashed() {
        let [locus, solid, dashed, dotted] = strokes();
        for Stroke(mask) in [locus, solid, dashed, dotted] {
            assert!(!mask.is_empty() && mask.len() < W * H / 20);
            assert!(mask.windows(2).all(|pair| pair[0].0 < pair[1].0));
            assert!(
                mask.iter()
                    .all(|&(i, a)| (i as usize) < W * H && a > 0. && a <= 1.)
            );
            assert!(mask.iter().any(|&(_, a)| a > 0.2 && a < 0.8));
        }
        for (i, stroke) in [(1, dashed), (2, dotted)] {
            assert!(stroke.0.len() < Stroke::new(&PRIMARIES[i], None).0.len());
        }
    }

    #[test]
    fn empty_axes_match_the_zero_density_diagram() {
        let empty = Distribution::new();
        for light in [true, false] {
            let layers = Layers {
                light,
                ..Default::default()
            };
            let axes = layers.empty_plot();
            assert!(axes == empty.draw(layers));
            assert!(
                axes != Layers {
                    outlines: [false; 3],
                    ..layers
                }
                .empty_plot()
            );
        }
    }

    #[test]
    fn locus_matches_exact_polygon_with_half_bin_tolerance() {
        let d = diagram();
        assert_eq!(d.locus.len(), 321);
        let all: Vec<_> = edges(&d.locus).collect();
        for &p in d.locus.iter().chain(PRIMARIES.iter().flatten()) {
            assert!(physical(p), "{p:?}");
        }
        for i in 0..10000u32 {
            let p = [
                (i * 1777 % 10001) as f32 / 12500.,
                (i * 757 % 10001) as f32 / 11112.,
            ];
            let (inside, d2) = locate(p, &all);
            assert_eq!(physical(p), inside || d2 <= TOLERANCE * TOLERANCE, "{p:?}");
        }
        assert!(!physical([0.75, 0.7]));
        assert!(!physical([0.92, 0.1]));
        assert!(contains([0.3127, 0.329], &PRIMARIES[0]));
        assert!(!contains(PRIMARIES[2][1], &PRIMARIES[0]));
    }

    #[test]
    fn theme_changes_reuse_the_same_distribution() {
        let mut d = Distribution::new();
        d.add([0.2, 0.6, 0.1], 120.);
        let old = d.counts(0);
        let dark = Layers::default();
        let light = Layers {
            light: true,
            ..dark
        };
        for comparison in [None, Some(&d)] {
            let a = d.plot(dark, comparison);
            let b = d.plot(light, comparison);
            assert_ne!(a, b);
            assert_eq!(a, d.plot(dark, comparison));
            assert_eq!(d.counts(0), old);
        }
        assert_ne!(dark.colors(), light.colors());
    }

    #[test]
    fn filtering_keeps_off_plot_and_invalid_counts_separate() {
        let mut d = Distribution::new();
        for value in THRESHOLDS {
            d.add([value / 80.; 3], value);
        }
        d.add([f32::NAN, 0., 1.], 0.);
        d.add([1., 0., -0.08], 16.);
        d.add([-1., 1., 0.], 40.);
        assert_eq!(
            d.counts(0),
            Counts {
                physical: 3,
                non_physical: 2,
                outside: 1,
                dark: 0,
                invalid: 2
            }
        );
        for level in 1..4 {
            let c = d.counts(level);
            assert_eq!(c.physical, 4 - level as u32);
            assert_eq!(c.dark, level as u32);
            assert_eq!(c.invalid, 1);
            assert_eq!(c.non_physical, 2);
            assert_eq!(c.outside, 1);
        }
        let layers = Layers::default();
        assert_ne!(
            d.draw(layers),
            d.draw(Layers {
                non_physical: false,
                ..layers
            })
        );
        assert_ne!(
            d.draw(layers),
            d.draw(Layers {
                outlines: [false; 3],
                ..layers
            })
        );
    }

    #[test]
    fn tolerance_band_renders_spectral_hue_right_grid_and_3x3_crosses() {
        let diag = diagram();
        // Locate a tolerance-band physical bin whose bin center falls outside the locus.
        let (tolerance_idx, tolerance_rgb) = (0..W * H)
            .find_map(|i| {
                if diag.background[i] != [0; 3] {
                    return None;
                }
                let x = (i % W) as f32 * STEP + 0.0005;
                let y = (i / W) as f32 * STEP + 0.0005;
                if !diag.physical([x, y], i) {
                    return None;
                }
                // Convert xyY (Y = 1) back to linear sRGB so chromaticity() recovers [x, y].
                let z = 1. - x - y;
                let rgb = [
                    3.24097 * x / y - 1.5373832 - 0.49861076 * z / y,
                    -0.96924365 * x / y + 1.8759675 + 0.04155506 * z / y,
                    0.05563008 * x / y - 0.20397696 + 1.0569715 * z / y,
                ];
                let recovered = chromaticity(rgb)?;
                (bin(recovered) == Some(i) && diag.physical(recovered, i)).then_some((i, rgb))
            })
            .expect("expected a physical bin in the locus tolerance band");
        let p3_red = chromaticity(tolerance_rgb).unwrap();
        assert!(physical(p3_red));
        let mut d = Distribution::new();
        d.add(tolerance_rgb, 100.);
        assert_eq!(d.counts(0).physical, 1);
        let layers = Layers {
            outlines: [false; 3],
            ..Default::default()
        };
        let bmp = d.draw(layers);
        let px = |x: usize, y: usize| {
            let row = H - 1 - y;
            let off = super::super::thumbnail::HEADER + (row * W + x) * 4;
            [bmp[off + 2], bmp[off + 1], bmp[off]]
        };
        let dot = px(tolerance_idx % W, tolerance_idx / W);
        // Must render a vivid spectral hue, not flat gray (R == G == B).
        assert!(
            dot[0] != dot[1] || dot[1] != dot[2],
            "tolerance-band dot rendered gray: {dot:?}"
        );
        // Right-edge x = 0.8 (x = W - 1) grid line is distinct from x = W - 2.
        let empty = Layers {
            outlines: [false; 3],
            ..Default::default()
        }
        .empty_plot();
        let at = |x: usize, y: usize| {
            let off = super::super::thumbnail::HEADER + ((H - 1 - y) * W + x) * 4;
            [empty[off + 2], empty[off + 1], empty[off]]
        };
        assert_ne!(at(W - 1, 10), at(W - 2, 10));

        // Non-physical cross is 3x3 (distance 1 lit, distance 2 not lit).
        let mut np = Distribution::new();
        let bad = [1.0, 0.0, -0.08];
        np.add(bad, 50.);
        let bad_bin = bin(chromaticity(bad).unwrap()).unwrap();
        let (bx, by) = (bad_bin % W, bad_bin / W);
        let np_bmp = np.draw(layers);
        let np_px = |x: usize, y: usize| {
            let off = super::super::thumbnail::HEADER + ((H - 1 - y) * W + x) * 4;
            [np_bmp[off + 2], np_bmp[off + 1], np_bmp[off]]
        };
        assert_eq!(np_px(bx + 1, by + 1), [255, 125, 133]);
        assert_ne!(np_px(bx + 2, by + 2), [255, 125, 133]);
    }
}
