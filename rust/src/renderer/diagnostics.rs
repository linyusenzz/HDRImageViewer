//! The inspector reports the selected texture, including cache hits. No file
//! access, GPU readback or pixel buffers are needed to expand diagnostics.
use super::{Encoding, Renderer, Texture};
use crate::decode::Origin;
use std::fmt::Write;

fn components(v: [f32; 4]) -> String {
    let number = |n: f32| {
        let s = format!("{n:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    if v[0] == v[1] && v[1] == v[2] {
        number(v[0])
    } else {
        v[..3]
            .iter()
            .copied()
            .map(number)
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
    format!(
        "{w} × {h}\nlog₂ min {min}\nlog₂ max {max}\nγ {gamma}\nOffset {base} → {alt}\nHeadroom {a} → {b} EV"
    )
}

impl Texture {
    pub fn curve(&self) -> String {
        let curve = self.signal().1;
        match self.origin {
            Origin::Wic { cicp: Some(_), .. } => format!("{curve} (PNG cICP)"),
            Origin::Wic { icc: true, .. } if !self.has_gain() => format!("{curve} (ICC)"),
            Origin::Heif { nclx: Some(_), .. } if !self.has_gain() => format!("{curve} (nclx)"),
            _ => curve.to_owned(),
        }
    }

    pub fn color_description(&self) -> String {
        let mut color = format!("{} · {}", self.info(), self.signal().0);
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
                    write!(result, " · {} {id}", tr!(HdrPreviewModeGainMap)).unwrap();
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
            Origin::Heif { nclx, tmap, .. } => {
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
                if intensity.is_finite() && intensity > 0. {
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

impl Renderer {
    pub fn still(&self) -> Option<&Texture> {
        self.texture.as_ref()
    }

    pub fn render_status(&self, zoom: f32) -> String {
        let Some(t) = self.still() else {
            return tr!(WorkspaceWaiting).into();
        };
        let (w, h) = self.size;
        let [x, y, ..] = self.layout(t, zoom);
        let mut text = format!(
            "D3D11 · FP16 scRGB\n{w} × {h} px\n{} × {} → {:.0} × {:.0} px",
            t.width,
            t.height,
            x * w as f32,
            y * h as f32
        );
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
                write!(text, "\n{}", tr!(AnalysisLuminanceHeatmap)).unwrap();
            }
            if self.split.is_some() {
                text.push_str("\nSDR / HDR");
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
