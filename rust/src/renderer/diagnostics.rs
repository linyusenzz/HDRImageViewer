//! The inspector reports the selected texture, including cache hits. No file
//! access, GPU readback or pixel buffers are needed to expand diagnostics.
use super::{Encoding, Renderer, Texture};
use crate::decode::Origin;
use std::fmt::Write;

fn trim(n: f32, digits: usize) -> String {
    let s = format!("{n:.digits$}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn components(v: [f32; 4]) -> String {
    if v[0] == v[1] && v[1] == v[2] {
        trim(v[0], 6)
    } else {
        v[..3]
            .iter()
            .copied()
            .map(|n| trim(n, 6))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn gain_details((w, h): (u32, u32), meta: crate::gain::Metadata) -> String {
    let [a, b] = meta.headroom;
    if meta.apple {
        // Apple's maximum is a linear multiplier, not an ISO log2 gain.
        let ratio = components(meta.params[1]);
        return format!("{w} × {h}\nApple HDRGainMap 1× → {ratio}×\nHeadroom {a} → {b:.4} EV");
    }
    let [min, max, gamma, base, alt] = meta.params.map(components);
    let (lo, hi) = (trim(a, 4), trim(b, 4));
    format!(
        "{w} × {h}\nlog₂ min {min}\nlog₂ max {max}\nγ {gamma}\nOffset {base} → {alt}\nHeadroom {lo} → {hi} EV"
    )
}

impl Texture {
    pub fn curve(&self) -> String {
        let curve = self.signal().1;
        match self.origin {
            Origin::Wic { cicp: Some(_), .. } => format!("{curve} (PNG cICP)"),
            Origin::Wic { icc: true, .. } if !self.has_gain() => format!("{curve} (ICC)"),
            Origin::Heif {
                icc: true, nclx, ..
            } if !self.has_gain() => {
                let tags = if nclx.is_some() { "ICC + nclx" } else { "ICC" };
                format!("{curve} ({tags})")
            }
            Origin::Heif { nclx: Some(_), .. } if !self.has_gain() => format!("{curve} (nclx)"),
            _ => curve.to_owned(),
        }
    }

    pub fn color_description(&self) -> String {
        let mut color = format!("{} · {}", self.info(), self.signal().0);
        if let Some(chroma) = &self.chroma {
            write!(color, " · YUV {} → GPU", chroma.sampling.label()).unwrap();
        }
        if let Origin::Jxl { bits, .. } = self.origin {
            // libjxl may expand a 10/12-bit stream into a 16-bit upload plane.
            color = format!(
                "{} × {}   ·   {bits} bit · {} · {}",
                self.width,
                self.height,
                self.signal().1,
                self.signal().0
            );
        }
        color
    }

    pub fn location(&self) -> String {
        match self.origin {
            Origin::Wic {
                jpeg:
                    Some(crate::gain::Jpeg {
                        span: Some((offset, len)),
                        ..
                    }),
                ..
            } if self.has_gain() => format!("JPEG @ {offset} · {len} B"),
            Origin::Heif {
                primary, map, tmap, ..
            } => {
                let mut result = format!("pitm {primary}");
                if let Some(id) = tmap {
                    write!(result, " · tmap {id}").unwrap();
                }
                if let Some(id) = map {
                    write!(result, " · {} {id}", tr!(GainMapName)).unwrap();
                }
                result
            }
            Origin::Jxl { .. } if self.has_gain() => "jhgm".into(),
            _ => tr!(WorkspaceNone).into(),
        }
    }

    pub fn gain_parameters(&self) -> String {
        let Some(gain) = &self.gain else {
            return tr!(WorkspaceNone).into();
        };
        gain_details(gain.size, gain.meta)
    }

    pub fn container(&self) -> String {
        let mut result = self.color_description();
        match self.origin {
            Origin::Wic {
                orientation,
                icc,
                cicp,
                jpeg,
            } => {
                if let Some(o) = orientation {
                    write!(result, "\nEXIF orientation {o}").unwrap();
                }
                if icc {
                    result.push_str("\nICC");
                }
                if let Some([p, t, m, r]) = cicp {
                    write!(result, "\nPNG cICP {p}/{t}/{m}/{r}").unwrap();
                }
                if let Some(j) = jpeg {
                    if j.iso {
                        result.push_str("\nISO 21496-1");
                    }
                    if j.adobe {
                        result.push_str("\nAdobe XMP HDR");
                    }
                    if j.apple {
                        result.push_str("\nApple HDRGainMap");
                    }
                }
            }
            Origin::Heif {
                nclx, icc, tmap, ..
            } => {
                if icc {
                    result.push_str("\nICC");
                }
                if let Some([p, t, m, r]) = nclx {
                    write!(result, "\nnclx {p}/{t}/{m}/{r}").unwrap();
                }
                if tmap.is_some() {
                    result.push_str("\nISO 21496-1");
                }
                if self.apple() {
                    result.push_str("\nApple HDRGainMap");
                }
            }
            Origin::Jxl {
                alpha,
                intensity,
                container,
                ..
            } => {
                if container {
                    result.push_str("\nJXL container");
                }
                if self.has_gain() {
                    result.push_str("\njhgm · ISO 21496-1");
                }
                if alpha > 0 {
                    write!(result, "\nα {alpha} bit").unwrap();
                }
                if intensity.is_finite()
                    && intensity > 0.
                    && (self.is_hdr() || (intensity - 255.).abs() > 0.01)
                {
                    write!(result, "\nIntensityTarget {intensity} nits").unwrap();
                }
            }
            Origin::Native => {
                if let Encoding::Half { white, .. } = self.encoding {
                    write!(result, "\n{} {} nits", tr!(White), white * 80.).unwrap();
                }
            }
        }
        result
    }
}

#[derive(PartialEq)]
pub(crate) struct StatusKey {
    controls: super::Controls,
    size: (u32, u32),
    layout: Option<[f32; 4]>,
    video: Option<&'static str>,
    scrgb: bool,
    hdr_available: bool,
    cached: bool,
    heat: Option<bool>,
    split: bool,
}

impl Renderer {
    pub(crate) fn status_key(&self, zoom: f32) -> StatusKey {
        let mut layout = self.image_layout(zoom);
        if self.controls.headroom != crate::settings::Headroom::Abl
            && let Some(rect) = &mut layout
        {
            // Pan only affects metering when ABL uses the visible luma.
            rect[2..].fill(0.);
        }
        StatusKey {
            controls: self.controls,
            size: self.view_size(),
            layout,
            video: self.video_surface(),
            scrgb: self.scrgb_supported,
            hdr_available: self.hdr_available,
            cached: self.has_fit_frame(),
            heat: self.heatmap.then(|| self.heatmap_unavailable()),
            split: self.split.is_some(),
        }
    }

    pub fn still(&self) -> Option<&Texture> {
        self.texture.as_ref()
    }

    pub fn render_status(&self, zoom: f32) -> String {
        let Some(t) = self.still() else {
            return tr!(WorkspaceWaiting).into();
        };
        let (w, h) = self.view_size();
        let layout = self.image_layout(zoom).unwrap();
        let [x, y, ..] = layout;
        let scrgb = if self.scrgb_supported {
            "scRGB"
        } else {
            "scRGB unavailable"
        };
        let mut text = format!(
            "D3D11 · FP16 {scrgb}\n{w} × {h} px\n{} × {} → {:.0} × {:.0} px",
            t.width,
            t.height,
            x * w as f32,
            y * h as f32
        );
        let display = self.controls.display;
        let hdr_available = self.hdr_available || crate::display::hdr_available().unwrap_or(false);
        if display.hdr {
            let stops = display.stops();
            let ratio = stops.exp2();
            write!(
                text,
                "\nDisplay HDR · white {:.0} nits · peak {:.0} nits · capacity {} stops ({}×)",
                display.white * 80.,
                display.peak * 80.,
                trim(stops, 3),
                trim(ratio, 2)
            )
            .unwrap();
        } else if hdr_available {
            text.push_str("\nDisplay SDR · HDR available but not active");
        } else {
            text.push_str("\nDisplay SDR · HDR not active");
        }
        if let Some(path) = self.video_surface() {
            write!(text, "\n{} · {path}", tr!(InspectorLabelVideo_Text)).unwrap();
        } else {
            if t.cached_frame() {
                text.push_str("\nFP16 cache");
            }
            if t.strips.is_some() {
                text.push_str("\nD3D11 tiles");
            }
            if self.heatmap {
                if self.heatmap_unavailable() {
                    write!(text, "\n{} (unavailable)", tr!(AnalysisLuminanceHeatmap)).unwrap();
                } else {
                    write!(text, "\n{}", tr!(AnalysisLuminanceHeatmap)).unwrap();
                }
            }
            if self.split.is_some() {
                text.push_str("\nSDR / HDR");
            }
            // Zero-GPU-readback telemetry derived directly from active Constants.
            let c = t.constants(self.controls, layout);
            let mode = match c.view_mode[0] as u8 {
                0 => "SDR",
                1 => "Adaptive",
                2 => "Full HDR",
                3 => "Gain Map",
                _ => "Adaptive",
            };
            let gamut = if self.controls.prefs.clip {
                "clip"
            } else {
                "managed"
            };
            let mut line = format!("\n{mode} · gamut {gamut}");
            if t.has_gain() {
                let [lo, hi, ..] = c.hdr_capacity;
                let weight = if (hi - lo).abs() <= 0.0001 {
                    1.0
                } else {
                    ((c.display_mapping[2] - lo) / (hi - lo)).clamp(0.0, 1.0)
                };
                write!(line, " · weight {}", trim(weight, 3)).unwrap();
            }
            let exposure = c.view_mode[2];
            if (exposure - 1.0).abs() > 0.001 {
                write!(line, " · exposure {}×", trim(exposure, 3)).unwrap();
            }
            text.push_str(&line);
            if c.tone_map[0][0] > 0.5 && c.tone_map[0][1] > 0.0 {
                let [_, target, peak, avg] = c.tone_map[0];
                let [physical, curve, adapted, scale] = c.tone_map[1];
                let kind = if curve > 1.5 {
                    "display-fit"
                } else if curve > 0.5 {
                    "single-layer"
                } else {
                    "gain-map"
                };
                let scale_label = if curve > 1.5 { "midtone" } else { "global" };
                write!(
                    text,
                    "\nTone {kind} · {scale_label} {}× · target {}/{} (virtual {}) · content tone/avg {}/{}",
                    trim(scale, 3),
                    trim(adapted, 3),
                    trim(physical, 3),
                    trim(target, 3),
                    trim(peak, 3),
                    trim(avg, 3)
                )
                .unwrap();
                if c.view_mode[1] > 1.5 {
                    write!(text, " · ABL sustained {}", trim(display.sustained, 3)).unwrap();
                }
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        color::Color,
        decode::{Image, Origin, Pixels},
        gain::{Metadata, Pair},
        settings::{Headroom, Mode},
    };

    #[test]
    fn gains_show_independent_rgb_and_both_log_signs() {
        assert_eq!(components([0.0; 4]), "0");
        assert_eq!(components([-1.125, 0.03125, 4.0, 0.]), "-1.125, 0.03125, 4");
        assert_eq!(components([1.0, 1.0, 1.0, 0.0]), "1");
    }

    #[test]
    fn apple_multiplier_is_not_labelled_as_log_gain() {
        let details = gain_details((756, 425), crate::apple::metadata(8.));
        assert!(details.contains("Apple HDRGainMap 1× → 8×"));
        assert!(details.contains("Headroom 0 → 3.0000 EV"));
        assert!(!details.contains("log₂"));
    }

    #[test]
    fn non_apple_headroom_formats_cleanly_without_float_noise() {
        let meta = Metadata {
            params: [[0.; 4], [2.5; 4], [1.; 4], [0.015625; 4], [0.015625; 4]],
            headroom: [0.0, 5.0_f32.log2()],
            apple: false,
            use_base: true,
            base_gamut: 1.,
            alternate_gamut: 1.,
            rec709: false,
            base_managed: false,
        };
        let details = gain_details((100, 100), meta);
        assert!(details.contains("Headroom 0 → 2.3219 EV"), "{details}");
    }

    #[test]
    fn sdr_jxl_hides_default_255_intensity_target_but_hdr_jxl_keeps_it() {
        let mut r = Renderer::new(8, 8).unwrap();
        let mut prep = r
            .uploader()
            .prepare(&Image {
                width: 2,
                height: 2,
                has_alpha: true,
                pixels: Pixels::Rgba8(vec![128; 16]),
            })
            .unwrap();
        prep.set_origin(
            Origin::Jxl {
                bits: 8,
                alpha: 0,
                intensity: 255.,
                container: false,
            },
            crate::decode::Container::Jxl,
        );
        r.select(r.finish(prep));
        assert!(
            !r.still().unwrap().container().contains("IntensityTarget"),
            "{}",
            r.still().unwrap().container()
        );

        let mut hdr_prep = r
            .uploader()
            .prepare(&Image {
                width: 2,
                height: 2,
                has_alpha: true,
                pixels: Pixels::Encoded16(vec![32768; 16], Color::cicp(9, 16)),
            })
            .unwrap();
        hdr_prep.set_origin(
            Origin::Jxl {
                bits: 10,
                alpha: 0,
                intensity: 10000.,
                container: true,
            },
            crate::decode::Container::Jxl,
        );
        r.select(r.finish(hdr_prep));
        assert!(
            r.still()
                .unwrap()
                .container()
                .contains("IntensityTarget 10000 nits")
        );
    }

    #[test]
    fn render_status_includes_scrgb_display_capacity_hdr_availability_and_tone_telemetry() {
        let mut r = Renderer::new(16, 16).unwrap();
        let pixel = Image {
            width: 2,
            height: 2,
            has_alpha: true,
            pixels: Pixels::Rgba8(vec![200; 16]),
        };
        let meta = Metadata {
            params: [[0.; 4], [3.; 4], [1.; 4], [0.; 4], [0.; 4]],
            headroom: [0., 3.],
            apple: false,
            use_base: true,
            base_gamut: 1.,
            alternate_gamut: 1.,
            rec709: false,
            base_managed: false,
        };
        r.load(&Pair::combine(
            pixel,
            Image {
                width: 2,
                height: 2,
                has_alpha: true,
                pixels: Pixels::Rgba8(vec![255; 16]),
            },
            meta,
        ))
        .unwrap();
        r.controls.display = crate::display::Display {
            hdr: true,
            edid_peak: false,
            white: 2.,
            peak: 8.,
            sustained: 3.,
        };
        r.controls.prefs.mode = Mode::Adaptive;
        r.controls.headroom = Headroom::Abl;
        let hdr_status = r.render_status(1.);
        assert!(hdr_status.contains("D3D11 · FP16 scRGB"), "{hdr_status}");
        assert!(hdr_status.contains("capacity 2 stops (4×)"), "{hdr_status}");
        assert!(hdr_status.contains("weight 0.667"), "{hdr_status}");
        assert!(hdr_status.contains("Tone gain-map"), "{hdr_status}");
        assert!(hdr_status.contains("ABL sustained 3"), "{hdr_status}");

        r.controls.display = crate::display::Display::default();
        r.hdr_available = true;
        r.scrgb_supported = false;
        let sdr_status = r.render_status(1.);
        assert!(sdr_status.contains("scRGB unavailable"), "{sdr_status}");
        assert!(
            sdr_status.contains("HDR available but not active"),
            "{sdr_status}"
        );
    }
}
