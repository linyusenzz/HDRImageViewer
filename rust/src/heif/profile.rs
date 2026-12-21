//! Retain the original nclx values for diagnostics. A decoder may supply
//! defaults on the decoded image even for files whose only colr is an ICC.
use super::{Api, Owned};
use crate::color;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Resolved {
    pub icc: bool,
    pub gamut: Option<f32>,
    pub transfer: i32,
}

fn valid_icc_size(size: usize) -> bool {
    (132..=4 * 1024 * 1024).contains(&size)
}

fn nclx_gamut(primaries: i32) -> Option<f32> {
    match primaries {
        1 => Some(0.0),
        11 | 12 => Some(1.0),
        9 => Some(2.0),
        _ => None,
    }
}

pub(super) fn resolve(
    api: &Api,
    handle: &Owned,
    nclx: Option<[i32; 4]>,
    from_handle: bool,
) -> Resolved {
    // SAFETY: the image handle stays alive and immutable between the size
    // query and the copy. libheif writes exactly the advertised byte count.
    let size = unsafe { (api.heif_image_handle_get_raw_color_profile_size)(handle.0) };
    let [p, t, ..] = nclx.unwrap_or([2, 2, 2, 0]);
    let mut has_icc = valid_icc_size(size);
    let (gamut, transfer) = select([p, t], from_handle, || {
        // Match the WIC profile bound and ignore malformed ancillary data.
        if !has_icc {
            return None;
        }
        let mut bytes = Vec::<u8>::with_capacity(size);
        let status = unsafe {
            (api.heif_image_handle_get_raw_color_profile)(handle.0, bytes.as_mut_ptr().cast())
        };
        if status.code != 0 {
            has_icc = false;
            return None;
        }
        // SAFETY: the same immutable handle reported the size above. A
        // successful profile copy initialized exactly this many bytes.
        unsafe { bytes.set_len(size) };
        Some(color::icc_parts(&bytes))
    });
    Resolved {
        icc: has_icc,
        gamut,
        transfer,
    }
}

fn select(
    [p, mut t]: [i32; 2],
    from_handle: bool,
    icc: impl FnOnce() -> Option<(Option<f32>, Option<f32>)>,
) -> (Option<f32>, i32) {
    let mut gamut = if from_handle {
        nclx_gamut(p)
    } else {
        // libheif synthesizes BT.709 (1) on decoded images when no container
        // colr(nclx) exists. Keep synthesized BT.709 non-authoritative so
        // untagged Apple gain maps still fall back to Display P3.
        match p {
            11 | 12 => Some(1.0),
            9 => Some(2.0),
            _ => None,
        }
    };
    // Respect usable, explicit container nclx fields independently. Do not
    // read the profile at all when the container already specifies both.
    let need_primaries = !from_handle || nclx_gamut(p).is_none();
    let need_transfer = !from_handle || matches!(t, 0 | 2);
    if (need_primaries || need_transfer)
        && let Some((icc_gamut, icc_transfer)) = icc()
    {
        if need_primaries && let Some(g) = icc_gamut {
            gamut = Some(g);
        }
        if need_transfer {
            t = match icc_transfer {
                Some(1.0) => 1,
                Some(2.0) => 18,
                Some(3.0) => 16,
                Some(4.0) => 8,
                // Matrix-only or sRGB profiles describe gamut. Keep a known
                // HDR or linear transfer from the elementary stream.
                Some(0.0) if !matches!(t, 8 | 16 | 18) => 13,
                None if icc_gamut.is_some() && !matches!(t, 8 | 16 | 18) => 13,
                _ => t,
            };
        }
    }
    (gamut, t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{Origin, Pixels};
    use crate::heif::Request;
    use std::{fs, path::Path, process::Command};

    #[test]
    fn explicit_nclx_and_profile_fields_have_independent_fallbacks() {
        let pq = || Some((Some(2.0), Some(3.0)));
        assert_eq!(
            select([12, 13], true, || panic!("redundant ICC read")),
            (Some(1.0), 13)
        );
        assert_eq!(
            select([11, 14], true, || panic!("redundant ICC read")),
            (Some(1.0), 14)
        );
        assert_eq!(
            select([9, 15], true, || panic!("redundant ICC read")),
            (Some(2.0), 15)
        );
        assert_eq!(
            select([1, 8], true, || panic!("redundant ICC read")),
            (Some(0.0), 8)
        );
        assert_eq!(select([12, 2], true, pq), (Some(1.0), 16));
        assert_eq!(select([2, 18], true, pq), (Some(2.0), 18));
        assert_eq!(select([1, 13], false, pq), (Some(2.0), 16));
        // Synthesized !from_handle BT.709 nclx is non-authoritative for Apple P3 fallback.
        assert_eq!(select([1, 13], false, || None), (None, 13));
        assert_eq!(select([9, 16], false, || None), (Some(2.0), 16));
        let p3 = || Some((Some(1.0), Some(0.0)));
        assert_eq!(select([1, 18], false, p3), (Some(1.0), 18));
        assert_eq!(select([1, 8], false, p3), (Some(1.0), 8));
        assert_eq!(select([2, 2], true, p3), (Some(1.0), 13));
        // Preserve ProPhoto (3.0), Adobe RGB (4.0), and linear transfer (8) from ICC.
        assert_eq!(
            select([2, 2], true, || Some((Some(3.0), None))),
            (Some(3.0), 13)
        );
        assert_eq!(
            select([1, 13], false, || Some((Some(4.0), None))),
            (Some(4.0), 13)
        );
        assert_eq!(
            select([2, 2], true, || Some((Some(1.0), Some(4.0)))),
            (Some(1.0), 8)
        );
        assert_eq!(select([2, 2], true, || Some((None, Some(3.0)))), (None, 16));
        assert!(!valid_icc_size(0));
        assert!(!valid_icc_size(131));
        assert!(valid_icc_size(132));
        assert!(valid_icc_size(4 * 1024 * 1024));
        assert!(!valid_icc_size(4 * 1024 * 1024 + 1));
    }

    #[test]
    #[ignore = "requires the pinned avifenc encoder and libheif"]
    fn primary_icc_controls_the_still_and_gain_base_without_rewriting_nclx() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let dir = std::env::temp_dir().join(format!("hdr-primary-icc-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let icc = dir.join("primary.icc");
        let avif = dir.join("primary.avif");
        // A single Display P3 cicp tag. Keep the AV1 stream and nclx
        // primaries unspecified so the ICC is the only gamut signal.
        let mut profile = vec![0u8; 128];
        profile[..4].copy_from_slice(&156u32.to_be_bytes());
        profile[12..24].copy_from_slice(b"mntrRGB XYZ ");
        profile[36..40].copy_from_slice(b"acsp");
        profile.extend(b"\0\0\0\x01cicp\0\0\0\x90\0\0\0\x0ccicp\0\0\0\0\x0c\x0d\0\x01");
        fs::write(&icc, &profile).unwrap();
        let result = Command::new(repo.join("external/encoders/x64/avifenc.exe"))
            .args(["--speed", "10", "--cicp", "2/2/6", "--icc"])
            .arg(&icc)
            .arg(repo.join("Assets/TitleBarIcon.png"))
            .arg(&avif)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let mut data = fs::read(&avif).unwrap();
        let load = |input, request| {
            let mut origin = Origin::default();
            let image = super::super::read(&avif, input, &mut origin, request)
                .unwrap()
                .ready()
                .unwrap();
            assert!(matches!(origin, Origin::Heif { icc: true, .. }));
            image.pixels
        };
        let Pixels::Heif(still) = load(None, Request::Full(None)) else {
            panic!("not a still")
        };
        assert!(still.p3 && !still.bt709 && !still.bt2020);
        assert!(matches!(still.nclx, Some([2, 2, ..])));
        drop(still);
        fs::remove_file(avif.as_path()).unwrap();
        fs::remove_file(icc).unwrap();
        fs::remove_dir(dir).unwrap();

        let at = |data: &[u8], pattern: &[u8]| {
            data.windows(pattern.len())
                .position(|w| w == pattern)
                .unwrap()
        };
        // Replace the nclx property with an unknown, nonessential property
        // of the same size. No change to media offsets or ICC associations.
        let colr = at(&data, b"colrnclx");
        data[colr..colr + 4].copy_from_slice(b"free");
        let Pixels::Heif(still) = load(Some(data.clone()), Request::Full(None)) else {
            panic!("not a still")
        };
        assert!(still.p3);
        // The same ICC association can override Apple's fallback to P3.
        // Reuse the alpha plane as an auxiliary image with the Apple URN.
        let p = at(&data, &profile) + 152;
        data[p] = 1;
        let alpha = b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha";
        let offset = at(&data, alpha);
        data[offset..offset + alpha.len()].fill(0);
        data[offset..offset + crate::apple::AUX.len()].copy_from_slice(crate::apple::AUX);
        let Pixels::Gain(pair) = load(Some(data.clone()), Request::Full(None)) else {
            panic!("missing Apple pair")
        };
        assert!(pair.meta.apple);
        assert_eq!(pair.meta.base_gamut, 0.);
        assert!(matches!(load(Some(data.clone()), Request::Filmstrip), Pixels::Heif(p) if p.bt709));
        // No usable primary color signal. The Apple auxiliary is required
        // to distinguish this from an untagged sRGB still.
        data[p] = 2;
        data[colr..colr + 4].copy_from_slice(b"colr");
        let Pixels::Gain(pair) = load(Some(data.clone()), Request::Full(None)) else {
            panic!("unknown gamut skipped Apple detection")
        };
        assert!(pair.meta.apple);
        assert_eq!(pair.meta.base_gamut, 1.);
        // Filmstrip needs the inferred gamut, never the auxiliary pixels.
        assert!(
            matches!(load(Some(data), Request::Filmstrip), Pixels::Heif(p)
            if p.p3 && p.profile_gamut() == Some(pair.meta.base_gamut))
        );
    }
}
