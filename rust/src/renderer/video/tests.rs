use super::*;
use crate::{
    cache::Key, files::actions::Apartment, motion, renderer::tests::readback, settings::Mode,
};
use std::{path::Path, sync::mpsc, time::Duration};
use windows::{
    Foundation::TypedEventHandler, Media::Playback::MediaPlayerFailedEventArgs, core::IInspectable,
};

#[test]
fn rejected_fp16_reuses_fallback_until_requested_output_changes() {
    let _apt = Apartment::enter().unwrap();
    let mut r = Renderer::new(32, 16).unwrap();
    let mut attempts = 0;
    r.copy_video(32, 16, true, |_| {
        attempts += 1;
        if attempts == 1 {
            Err(E_INVALIDARG.into())
        } else {
            Ok(())
        }
    })
    .unwrap();
    assert_eq!(attempts, 2);
    let fallback = r.video.as_ref().unwrap().surface.clone();
    assert!(!r.video.as_ref().unwrap().texture.is_hdr());
    r.copy_video(32, 16, true, |surface| {
        assert_eq!(*surface, fallback);
        Ok(())
    })
    .unwrap();
    r.copy_video(32, 16, false, |_| Ok(())).unwrap();
    r.copy_video(32, 16, true, |_| Ok(())).unwrap();
    let first = r.video.as_ref().unwrap().surface.clone();
    assert!(r.video.as_ref().unwrap().texture.is_hdr());
    r.copy_video(32, 16, true, |surface| {
        assert_eq!(*surface, first);
        Ok(())
    })
    .unwrap();
    r.copy_video(32, 16, true, |surface| {
        if *surface == first {
            Err(E_INVALIDARG.into())
        } else {
            Ok(())
        }
    })
    .unwrap();
    assert!(!r.video.as_ref().unwrap().texture.is_hdr());
    assert!(
        r.copy_video(32, 16, true, |_| Err(E_INVALIDARG.into()))
            .is_err()
    );
    r.copy_video(16, 32, true, |_| Ok(())).unwrap();
    assert_eq!(r.video.as_ref().unwrap().texture.dimensions(), (16, 32));
    assert!(r.video.as_ref().unwrap().texture.is_hdr());
    assert!(r.stop_video());
    assert!(r.video_surface().is_none());
}

#[test]
fn video_shader_decodes_bgra_once_and_keeps_fp16_scene_light() {
    let _apt = Apartment::enter().unwrap();
    let mut r = Renderer::new(8, 4).unwrap();
    r.controls.display.white = 2.;
    r.controls.display.peak = 5.;
    r.controls.prefs.mode = Mode::Sdr;
    r.controls.white_nits = Some(400.);
    for float in [false, true] {
        r.copy_video(16, 8, float, |_| Ok(())).unwrap();
        let texture = &r.video.as_ref().unwrap().texture;
        assert_eq!(texture.is_hdr(), float);
        let (bytes, stride, expected) = if float {
            (
                [0u8, 0x44, 0, 0x44, 0, 0x44, 0, 0x3c].repeat(128),
                16 * 8,
                4.,
            )
        } else {
            (
                [128u8, 128, 128, 255].repeat(128),
                16 * 4,
                2. * samples::srgb(128. / 255.),
            )
        };
        // SAFETY: the buffer covers all 16 x 8 pixels in the requested surface format.
        unsafe {
            let image = texture.view.GetResource().unwrap();
            r.context
                .UpdateSubresource(&image, 0, None, bytes.as_ptr().cast(), stride, 0);
        }
        for pixel in readback(&r).unwrap() {
            let pixel = pixel.map(samples::half);
            assert!((pixel[1] - expected).abs() < 0.005, "{float} {pixel:?}");
        }
    }
}

// Test the actual Windows codec, player surface, shader, and FP16 back buffer.
// Explicit HDR output settings keep this independent of the monitor being used.
#[test]
#[ignore = "Run test-hdr-motion.ps1 with the Windows HEVC decoder installed"]
fn media_player_hdr_output() {
    check_player_output(&["color", "upright", "pq", "hlg", "embedded"]);
}

#[test]
#[ignore = "requires the H.264 sample from test-hdr-motion.ps1"]
fn media_player_sdr_output() {
    check_player_output(&["sdr709"]);
}

fn check_player_output(tags: &[&'static str]) {
    let _apt = Apartment::enter().unwrap();
    let dir =
        std::env::var_os("HDR_VIEWER_VIDEO").expect("test-hdr-motion.ps1 sets HDR_VIEWER_VIDEO");
    let mut r = Renderer::new(384, 192).unwrap();
    r.controls.display.hdr = true;
    r.controls.display.white = 2.;
    r.controls.display.peak = 5.;
    r.controls.white_nits = Some(400.);
    r.controls.prefs.mode = Mode::Sdr;
    for &tag in tags {
        let key = Key::read(Path::new(&dir).join(format!("{tag}.jpg"))).unwrap();
        let clip = motion::find(
            &key,
            crate::decode::Container::from_extension(&key.path),
            || false,
        )
        .unwrap();
        assert_eq!(clip.embedded.is_some(), tag == "embedded");
        let floating = clip.video.as_ref().unwrap().prefer_float();
        assert_eq!(floating, tag != "sdr709");
        let (_, source) = clip.open().unwrap();
        let player = MediaPlayer::new().unwrap();
        player.SetIsVideoFrameServerEnabled(true).unwrap();
        player.SetIsMuted(true).unwrap();
        let (send, frames) = mpsc::channel();
        let fail = send.clone();
        let frame = player
            .VideoFrameAvailable(&TypedEventHandler::<MediaPlayer, IInspectable>::new(
                move |_, _| {
                    let _ = send.send(Ok(()));
                    Ok(())
                },
            ))
            .unwrap();
        let failed = player
            .MediaFailed(
                &TypedEventHandler::<MediaPlayer, MediaPlayerFailedEventArgs>::new(
                    move |_, args| {
                        let _ = fail.send(Err(args
                            .ok()
                            .map(|a| {
                                format!(
                                    "{tag}: {:?} {:?} {:?}",
                                    a.Error(),
                                    a.ExtendedErrorCode(),
                                    a.ErrorMessage()
                                )
                            })
                            .unwrap_or_else(|_| tag.to_owned())));
                        Ok(())
                    },
                ),
            )
            .unwrap();
        player.SetSource(&source).unwrap();
        player.Play().unwrap();
        let mut levels = [0.; 4];
        for pass in 0..3 {
            frames
                .recv_timeout(Duration::from_secs(8))
                .expect("No frame from MediaPlayer")
                .unwrap();
            r.controls.display.hdr = pass < 2;
            assert!(r.update_video(&player, floating).unwrap());
            assert_eq!(
                r.video.as_ref().unwrap().texture.is_hdr(),
                floating && pass < 2
            );
            let image = readback(&r).unwrap();
            let mut patch = [48, 144, 240, 336].map(|x| image[96 * 384 + x].map(samples::half));
            if tag == "upright" {
                // MediaPlayer applies the MOV rotation before giving us its
                // natural dimensions. Check the new axis and letterbox.
                assert_eq!(r.video.as_ref().unwrap().texture.dimensions(), (192, 384));
                assert_eq!(patch[0][3], 0.);
                patch = [168, 120, 72, 24].map(|y| image[y * 384 + 192].map(samples::half));
            }
            if tag == "color" {
                if pass < 2 {
                    for (i, actual) in patch.iter().enumerate() {
                        let primary =
                            std::array::from_fn(
                                |channel| if i == 3 || i == channel { 1.25 } else { 0. },
                            );
                        let expected = samples::convert(primary, 2., false);
                        for (c, value) in expected.into_iter().enumerate() {
                            assert!(
                                (actual[c] - value).abs() < 0.045,
                                "BT.2020 {actual:?} vs {expected:?}"
                            );
                        }
                    }
                }
                continue;
            }
            for [red, green, blue, alpha] in patch {
                assert!(
                    (red - green).abs() < 0.01 + red * 0.02
                        && (blue - green).abs() < 0.01 + green * 0.02,
                    "{tag} {patch:?}"
                );
                assert_eq!(alpha, 1.);
            }
            let luma = patch.map(|p| p[1]);
            println!(
                "{tag} pass {pass}, back buffer in nits {:?}",
                luma.map(|v| v * 80.)
            );
            if pass < 2 {
                assert!(luma.windows(2).all(|w| w[0] < w[1]));
                levels = luma;
            } else {
                assert!((0.1..=2.02).contains(&luma[3]));
            }
        }
        assert_eq!(r.controls.prefs.mode, Mode::Sdr);
        assert_eq!(r.controls.white_nits, Some(400.));
        r.controls.display.hdr = true;
        assert!(r.stop_video());
        player.RemoveVideoFrameAvailable(frame).unwrap();
        player.RemoveMediaFailed(failed).unwrap();
        player.Close().unwrap();
        source.Close().unwrap();
        assert!(levels[0].abs() < 0.005);
        match tag {
            "color" => continue,
            "pq" | "upright" => {
                for (v, code) in levels.into_iter().zip([64., 509., 723., 940.]) {
                    let expected =
                        samples::pq_table()[((code - 64.) * 4096.0f32 / 876.).round() as usize];
                    assert!(
                        (v - expected).abs() < 0.01 + expected * 0.03,
                        "{v} vs {expected}"
                    );
                }
            }
            "hlg" | "embedded" => {
                // HLG is relative. Windows chooses the reference display peak.
                assert!(levels[3] > 5.);
                assert!((0.025..0.11).contains(&(levels[1] / levels[3])));
                assert!((0.12..0.32).contains(&(levels[2] / levels[3])));
            }
            _ => assert!((levels[3] - 2.).abs() < 0.02),
        }
    }
}
