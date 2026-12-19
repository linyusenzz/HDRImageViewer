//! Display and tone-map constants shared by the native HDR and gain shaders.
//! Equations follow D3D11HdrRenderPipeline.ToneMapping.cs, in scRGB units.
use super::{Constants, Texture, samples::hlg_gamma};
use crate::settings::{Controls, Headroom, Mode};

pub(super) fn configure(c: &mut Constants, texture: &Texture, controls: Controls) {
    let display = controls.display;
    let white = display.white;
    let gain = texture.gain.as_ref().map(|g| g.meta);
    let mode = controls
        .prefs
        .mode
        .effective(texture.is_hdr(), gain.is_some());
    let [lo, hi, ..] = c.hdr_capacity;
    let headroom = if mode == Mode::Adaptive {
        controls.headroom
    } else {
        Headroom::System
    };
    let manual = headroom == Headroom::Manual;
    let abl = headroom == Headroom::Abl;
    let boost = match mode {
        Mode::Sdr | Mode::Alternate if lo > hi => hi,
        Mode::Sdr => 0.,
        Mode::Alternate => hi.max(display.stops()),
        _ if manual => controls.manual_stops(),
        _ => display.stops(),
    };
    let [transfer, gamut, ..] = c.source_encoding;
    let wide = gain.map_or(gamut, |g| g.base_gamut) > 0.5;
    let ceiling = match mode {
        Mode::Sdr if transfer < 1.5 && wide => white.max(display.peak),
        Mode::Sdr => white,
        Mode::Alternate => 0.,
        _ if manual => 0.,
        _ => display.peak,
    };
    // CalculateGainMapSceneScale in the shared shader multiplies Apple maps
    // by desktop white. Compensate in exposure so auto and manual 203 match
    // without changing the monitor white used for SDR and display headroom.
    let shader_white_nits = if texture.apple() {
        white.max(1.) * 80.
    } else {
        Controls::DEFAULT_REFERENCE_NITS
    };
    let exposure = if mode.uses_white() {
        controls.reference_nits() / shader_white_nits
    } else {
        1.
    };
    c.display_mapping = [white, ceiling, boost, display.sustained];
    c.view_mode = [
        mode as u8 as f32,
        headroom as u8 as f32,
        c.view_mode[2] * exposure,
        u8::from(controls.prefs.clip) as f32,
    ];

    let Some(grid) = &texture.samples else { return };
    if mode == Mode::Alternate || (gain.is_some() && mode != Mode::Adaptive) {
        return;
    }
    let hlg = transfer == 2.;
    let sdr = mode == Mode::Sdr;
    let hlg_peak = if sdr {
        12.5
    } else if ceiling > 0. {
        ceiling.max(white)
    } else if boost > 0. {
        white * boost.exp2()
    } else {
        12.5f32.max(white)
    };
    let weight = if (hi - lo).abs() < 0.0001 {
        1.
    } else {
        ((boost - lo) / (hi - lo)).clamp(0., 1.)
    };
    let parameter = if gain.is_some() {
        weight
    } else if hlg {
        hlg_peak
    } else {
        0.
    };
    let stats = grid.stats(
        gain,
        gamut,
        parameter,
        controls.prefs.clip,
        abl.then_some(c.image_layout),
    );

    let exposure = c.view_mode[2];
    let diffuse = if hlg && !sdr {
        0.264977f32.powf(hlg_gamma(hlg_peak)) * hlg_peak
    } else if transfer == 4. {
        if gamut < 0.5 { white } else { 1. }
    } else {
        203. / 80.
    };
    let base_white = if gain.is_some() || sdr {
        white
    } else {
        (diffuse * exposure).max(1.)
    };
    let scale = if gain.is_some() {
        shader_white_nits / 80. * exposure
    } else if sdr {
        white / diffuse
    } else {
        exposure
    };
    let avg = stats.average * scale;

    let target = if sdr {
        white
    } else if manual {
        (controls.target() / 80.).max(white).max(base_white)
    } else if ceiling > 0. {
        ceiling.max(base_white)
    } else if hlg {
        12.5f32.max(base_white)
    } else {
        base_white * boost.exp2()
    };
    let physical = if ceiling > 0. {
        target.min(ceiling)
    } else {
        target
    };
    let full = if abl && !(display.sustained > 0. && display.sustained < target * 0.92) {
        (base_white * 1.35)
            .max(target * 0.32)
            .clamp(base_white, target.max(base_white))
    } else {
        display.sustained
    };
    let fit = gain.is_none() && (manual || abl);
    let measured = stats.percentile.max(stats.peak * 0.55) * scale;
    let peak = if fit {
        measured.clamp(base_white.max(physical), target.max(base_white))
    } else {
        measured
    };
    let adapted = if fit || abl {
        adaptive_target(base_white, physical, target, avg, full)
    } else {
        physical
    };
    let limit = if full > 0. && avg > full {
        full / avg
    } else {
        1.
    };
    let global = if fit {
        limit
            .min(1. / (1. + 0.70 * (avg / base_white - 0.45).max(0.)))
            .clamp(0.25, 1.)
    } else if abl {
        limit.min(adapted / peak.max(0.0001)).clamp(0.02, 1.)
    } else {
        1.
    };
    let curve = if gain.is_some() {
        0.
    } else if fit {
        2.
    } else {
        1.
    };
    c.tone_map = [[1., target, peak, avg], [physical, curve, adapted, global]];
}

fn adaptive_target(white: f32, physical: f32, target: f32, avg: f32, full: f32) -> f32 {
    let output = physical.clamp(white, target.max(white));
    let headroom = output - white;
    if headroom <= 0. {
        return output;
    }
    let pressure = 1. / (1. + 1.6 * (avg / white - 0.18).max(0.));
    let floor = if full > 0. && full < white {
        0.42
    } else {
        0.28
    };
    let minimum = white + headroom * floor;
    let mut result = white + headroom * pressure.max(floor);
    if full > 0. {
        let sustained = if full < white {
            minimum
        } else {
            (full * 1.45).clamp(minimum, output)
        };
        let start = (white * 0.55).min((full * 0.85).max(white * 0.25));
        let mix = ((avg - start) / (full - start).max(0.0001)).clamp(0., 1.);
        result = result.min(output + (sustained - output) * mix);
    }
    result.clamp(minimum, output)
}
