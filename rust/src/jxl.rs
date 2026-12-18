//! libjxl decodes into a single upload buffer. The decoder applies orientation
//! and returns straight alpha. Keep encoded PQ/HLG values until GPU sampling.
use crate::{
    color::{self, Color},
    decode::{Image, Pixels, Scratch, pixel_count},
    gain::Pair,
};
#[cfg(test)]
use std::path::Path;
use std::{
    ffi::c_void,
    fs::File,
    io::{BufReader, Read},
    ptr,
};

mod encode;
pub use encode::encode;

#[path = "jxl_gain.rs"]
mod gain;

type Handle = *mut c_void;
type Init = unsafe extern "C" fn(Handle, usize) -> i32;
type Run = unsafe extern "C" fn(Handle, u32, usize);
type Runner = unsafe extern "C" fn(Handle, Handle, Init, Run, u32, u32) -> i32;

// Prefix through uses_original_profile followed by the remaining fields and
// reserved bytes of JxlBasicInfo in jxl/codestream_header.h.
#[repr(C)]
#[derive(Default)]
struct Info {
    container: i32,
    width: u32,
    height: u32,
    bits: u32,
    exponent: u32,
    intensity: f32,
    min_nits: f32,
    relative: i32,
    linear_below: f32,
    original: i32,
    preview: i32,
    animation: i32,
    orientation: i32,
    channels: u32,
    extra: u32,
    alpha_bits: u32,
    alpha_exponent: u32,
    premul: i32,
    preview_size: [u32; 2],
    animation_info: [u32; 4],
    intrinsic: [u32; 2],
    padding: [u32; 25],
}

#[repr(C)]
#[derive(Default)]
struct Profile {
    space: i32,
    white: i32,
    xy: [f64; 2],
    primaries: i32,
    rgb: [f64; 6],
    transfer: i32,
    gamma: f64,
    intent: i32,
}

#[repr(C)]
struct Format {
    channels: u32,
    kind: i32,
    endianness: i32,
    align: usize,
}

const BASIC: i32 = 0x40;
const COLOR: i32 = 0x100;
const NEED_OUTPUT: i32 = 5;
const FULL: i32 = 0x1000;
const U8: i32 = 2;
const U16: i32 = 3;
const F16: i32 = 5; // JXL_TYPE_FLOAT16 in the pinned jxl/types.h

crate::native::native_api! {
    Api,"libjxl.dll";
    JxlDecoderCreate(Handle)->Handle;
    JxlDecoderDestroy(Handle);
    JxlDecoderSetUnpremultiplyAlpha(Handle,i32)->i32;
    JxlDecoderSetParallelRunner(Handle,Runner,Handle)->i32;
    JxlDecoderSubscribeEvents(Handle,i32)->i32;
    JxlDecoderSetInput(Handle,*const u8,usize)->i32;
    JxlDecoderReleaseInput(Handle)->usize;
    JxlDecoderCloseInput(Handle);
    JxlDecoderProcessInput(Handle)->i32;
    JxlDecoderGetBasicInfo(Handle,*mut Info)->i32;
    JxlDecoderGetColorAsEncodedProfile(Handle,i32,*mut Profile)->i32;
    JxlDecoderGetICCProfileSize(Handle,i32,*mut usize)->i32;
    JxlDecoderGetColorAsICCProfile(Handle,i32,*mut u8,usize)->i32;
    JxlDecoderSetPreferredColorProfile(Handle,*const Profile)->i32;
    JxlDecoderImageOutBufferSize(Handle,*const Format,*mut usize)->i32;
    JxlDecoderSetImageOutBuffer(Handle,*const Format,Handle,usize)->i32;
}

crate::native::native_api! {
    Threads,"libjxl_threads.dll";
    JxlThreadParallelRunnerCreate(Handle,usize)->Handle;
    JxlThreadParallelRunner(Handle,Handle,Init,Run,u32,u32)->i32;
    JxlThreadParallelRunnerDestroy(Handle);
}

struct Owned(Handle, unsafe extern "C" fn(Handle));
impl Drop for Owned {
    fn drop(&mut self) {
        // Each opaque object has exactly one matching destructor.
        unsafe { (self.1)(self.0) }
    }
}

fn check(status: i32) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("JPEG XL · {} ({status})", tr!(DecodeFailed)))
    }
}

fn gamut(id: i32, xy: [f64; 6]) -> Option<f32> {
    match id {
        1 => Some(0.0),
        9 => Some(2.0),
        11 => Some(1.0),
        2 => [
            [0.640, 0.330, 0.300, 0.600, 0.150, 0.060],
            [0.680, 0.320, 0.265, 0.690, 0.150, 0.060],
            [0.708, 0.292, 0.170, 0.797, 0.131, 0.046],
            [0.7347, 0.2653, 0.1596, 0.8404, 0.0366, 0.0001],
            [0.64, 0.33, 0.21, 0.71, 0.15, 0.06],
        ]
        .iter()
        .position(|p| p.iter().zip(xy).all(|(a, b)| (a - b).abs() <= 0.006))
        .map(|i| i as f32),
        _ => None,
    }
}

const ICC_LIMIT: usize = 4 << 20;

fn icc_color(api: &Api, dec: &Owned, target: i32) -> Option<Color> {
    let mut size = 0;
    // SAFETY: the decoder is live and both calls use the same profile target.
    unsafe {
        if (api.JxlDecoderGetICCProfileSize)(dec.0, target, &mut size) != 0
            || !(132..=ICC_LIMIT).contains(&size)
        {
            return None;
        }
        let mut icc = vec![0; size];
        if (api.JxlDecoderGetColorAsICCProfile)(dec.0, target, icc.as_mut_ptr(), size) != 0 {
            return None;
        }
        color::icc(&icc)
    }
}

fn compressed_icc(profile: &[u8]) -> Option<Color> {
    if profile.is_empty() || profile.len() > ICC_LIMIT {
        return None;
    }
    // The shipped libjxl exports the image decoder but not JxlICCProfileDecode.
    // jhgm uses the same ICC bitstream as an image. The first 48 bits from
    // cjxl -d 0 -e 3 --container=0 on a 1x1 RGBA8 PNG with an embedded ICC
    // place that stream on a byte boundary. Stop at COLOR, before any frame.
    const HEADER: &[u8] = b"\xff\x0a\x00\x10\xb0\x84";
    let api = Api::get().ok()?;
    let input = [HEADER, profile].concat();
    // SAFETY: the input outlives the decoder on every path. No frame buffer
    // or parallel runner is installed for this metadata-only decode.
    unsafe {
        let raw = (api.JxlDecoderCreate)(ptr::null_mut());
        if raw.is_null() {
            return None;
        }
        let dec = Owned(raw, api.JxlDecoderDestroy);
        if (api.JxlDecoderSubscribeEvents)(raw, COLOR) != 0
            || (api.JxlDecoderSetInput)(raw, input.as_ptr(), input.len()) != 0
        {
            return None;
        }
        (api.JxlDecoderCloseInput)(raw);
        if (api.JxlDecoderProcessInput)(raw) != COLOR || (api.JxlDecoderReleaseInput)(raw) != 0 {
            return None;
        }
        icc_color(api, &dec, 0) // ORIGINAL, before output colour conversion
    }
}

fn output_color(api: &Api, dec: &Owned, info: &Info) -> Color {
    let mut p = Profile::default();
    // A profile on the DATA target describes the actual output. For XYB
    // request the original space first, to preserve PQ/HLG and wide gamut.
    unsafe {
        if info.original == 0
            && (api.JxlDecoderGetColorAsEncodedProfile)(dec.0, 0, &mut p) == 0
            && matches!(p.space, 0 | 1)
        {
            (api.JxlDecoderSetPreferredColorProfile)(dec.0, &p);
        }
        if (api.JxlDecoderGetColorAsEncodedProfile)(dec.0, 1, &mut p) == 0 {
            let mut tags = Color::cicp(1, p.transfer as u8);
            tags.gamut = gamut(p.primaries, p.rgb).unwrap_or_default();
            return tags;
        }
    }
    if let Some(tags) = icc_color(api, dec, 1) {
        return tags;
    }
    if info.exponent > 0 {
        Color {
            transfer: 4.0,
            gamut: 0.0,
            narrow: false,
        }
    } else {
        Color::default()
    }
}

fn decode_stream(
    bytes: &[u8],
    map: bool,
    scratch: &Scratch,
) -> Result<(Image, Color, crate::decode::Origin), String> {
    let api = Api::get()?;
    let mut info = Info::default();
    let mut color = Color::default();
    let mut format = Format {
        channels: 4,
        kind: U16,
        endianness: 1,
        align: 0,
    };
    let mut pixels = None;
    // Output allocations and input outlive the decoder, including error exits.
    // The runner must be dropped after the decoder.
    unsafe {
        let threads = Threads::get().ok();
        let runner = threads.and_then(|t| {
            let count = std::thread::available_parallelism()
                .map_or(2, usize::from)
                .min(12);
            let worker = (t.JxlThreadParallelRunnerCreate)(ptr::null_mut(), count);
            (!worker.is_null()).then(|| Owned(worker, t.JxlThreadParallelRunnerDestroy))
        });
        let raw = (api.JxlDecoderCreate)(ptr::null_mut());
        if raw.is_null() {
            return Err(tr!(JxlDecoder).into());
        }
        let decoder = Owned(raw, api.JxlDecoderDestroy);
        if let (Some(t), Some(pool)) = (threads, &runner) {
            check((api.JxlDecoderSetParallelRunner)(
                raw,
                t.JxlThreadParallelRunner,
                pool.0,
            ))?;
        }
        check((api.JxlDecoderSetUnpremultiplyAlpha)(raw, 1))?;
        check((api.JxlDecoderSubscribeEvents)(raw, BASIC | COLOR | FULL))?;
        check((api.JxlDecoderSetInput)(raw, bytes.as_ptr(), bytes.len()))?;
        (api.JxlDecoderCloseInput)(raw);
        loop {
            match (api.JxlDecoderProcessInput)(raw) {
                BASIC => {
                    check((api.JxlDecoderGetBasicInfo)(raw, &mut info))?;
                    pixel_count(info.width, info.height, 4)?;
                }
                COLOR => {
                    if !map {
                        color = output_color(api, &decoder, &info);
                    }
                    format.kind = if color.transfer == 4.0 {
                        F16
                    } else if info.bits <= 8 {
                        U8
                    } else {
                        U16
                    };
                }
                NEED_OUTPUT if pixels.is_none() => {
                    let bpp = if format.kind == U8 { 4 } else { 8 };
                    let count = pixel_count(info.width, info.height, bpp)?;
                    let mut size = 0;
                    check((api.JxlDecoderImageOutBufferSize)(raw, &format, &mut size))?;
                    if size != count * bpp {
                        return Err(tr!(JxlLength).into());
                    }
                    let data = if format.kind == U8 {
                        let mut out = vec![0u8; size];
                        let data = out.as_mut_ptr().cast();
                        pixels = Some(if !map && color == Color::default() {
                            Pixels::Rgba8(out)
                        } else {
                            Pixels::Encoded8(out, color)
                        });
                        data
                    } else {
                        let mut out = scratch.words(count * 4);
                        let data = out.as_mut_ptr().cast();
                        pixels = Some(if format.kind == F16 {
                            Pixels::Half(out, color.gamut)
                        } else {
                            Pixels::Encoded16(out, color)
                        });
                        data
                    };
                    check((api.JxlDecoderSetImageOutBuffer)(raw, &format, data, size))?;
                }
                FULL => break,
                status => {
                    return Err(format!(
                        "JPEG XL · {} · JXL_DEC_FULL_IMAGE ({status})",
                        tr!(MissingData)
                    ));
                }
            }
        }
    }
    Ok((
        Image {
            width: info.width,
            height: info.height,
            pixels: pixels.ok_or(tr!(JxlPixels))?,
        },
        color,
        crate::decode::Origin::Jxl {
            bits: info.bits,
            alpha: info.alpha_bits,
            intensity: info.intensity,
            container: info.container != 0,
        },
    ))
}

#[cfg(test)]
pub fn decode(path: &Path, scratch: &Scratch) -> Result<Image, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    decode_for_view(
        BufReader::new(file),
        scratch,
        &mut crate::decode::Origin::default(),
    )
}

pub fn decode_for_view(
    file: BufReader<File>,
    scratch: &Scratch,
    origin: &mut crate::decode::Origin,
) -> Result<Image, String> {
    const LIMIT: u64 = 512 << 20;
    let len = file.get_ref().metadata().map_err(|e| e.to_string())?.len();
    if len > LIMIT {
        return Err(tr!(JxlLimit).into());
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(LIMIT)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let (base, color, source) = decode_stream(&bytes, false, scratch)?;
    *origin = source;
    if color.transfer <= 1.0
        && let Some(payload) = gain::payload(&bytes)
        && let Some((mut meta, codes)) = gain::parse(&payload)
        && let Ok((map, _, _)) = decode_stream(codes, true, scratch)
    {
        meta.base_gamut = color.gamut;
        meta.rec709 = color.transfer == 1.0;
        return Ok(Pair::combine(base, map, meta));
    }
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    // Little CMS RGB profiles (D65, gamma 2.2) round-tripped through
    // JxlICCProfileEncode/Decode 0.12.0, without a surrounding codestream.
    const PROFILES: [(&[u8], f32); 3] = [
        (include_bytes!("jxl/fixtures/bt2020.jcc"), 2.0),
        (include_bytes!("jxl/fixtures/display-p3.jcc"), 1.0),
        (include_bytes!("jxl/fixtures/srgb.jcc"), 0.0),
    ];

    #[test]
    fn custom_primaries_follow_the_release_tolerance() {
        let mut rgb = [0.7135, 0.292, 0.170, 0.797, 0.131, 0.046];
        assert_eq!(gamut(2, rgb), Some(2.0));
        rgb[0] = 0.7145;
        assert_eq!(gamut(2, rgb), None);
    }

    #[test]
    #[ignore = "requires the pinned libjxl decoder"]
    fn standalone_icc_requires_a_complete_stream() {
        for (profile, gamut) in PROFILES {
            assert_eq!(compressed_icc(profile).unwrap().gamut, gamut);
            for n in 0..profile.len() {
                assert!(
                    compressed_icc(&profile[..n]).is_none(),
                    "accepted {n} bytes"
                );
            }
            assert!(compressed_icc(&[profile, &[0]].concat()).is_none());
        }
        assert!(compressed_icc(&vec![0; ICC_LIMIT + 1]).is_none());
    }

    crate::native::native_api! {
        BrotliEncoder,"libbrotlienc.dll";
        BrotliEncoderMaxCompressedSize(usize)->usize;
        BrotliEncoderCompress(i32,i32,i32,usize,*const u8,*mut usize,*mut u8)->i32;
    }

    fn brob(bundle: &[u8]) -> Vec<u8> {
        let api = BrotliEncoder::get().unwrap();
        // SAFETY: both slices live through the synchronous encoder call.
        // The four-byte inner box type is outside the compressed stream.
        unsafe {
            let mut len = (api.BrotliEncoderMaxCompressedSize)(bundle.len());
            assert_ne!(len, 0);
            let mut payload = vec![0; 4 + len];
            payload[..4].copy_from_slice(b"jhgm");
            let ok = (api.BrotliEncoderCompress)(
                4,
                22,
                0,
                bundle.len(),
                bundle.as_ptr(),
                &mut len,
                payload[4..].as_mut_ptr(),
            );
            assert_eq!(ok, 1);
            payload.truncate(4 + len);
            payload
        }
    }

    #[test]
    #[ignore = "requires the release integration samples and the pinned cjxl encoder"]
    fn lossless_alpha_linear_and_gain_maps() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let source = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
        let temp = std::env::temp_dir().join(format!("hdr-jxl-{}", std::process::id()));
        fs::create_dir(&temp).unwrap();
        let encode = |path: &Path, name: &str| {
            let result = temp.join(name);
            let status = Command::new(repo.join("external/encoders/x64/cjxl.exe"))
                .arg(path)
                .arg(&result)
                .args(["-d", "0", "-e", "3"])
                .output()
                .unwrap();
            assert!(
                status.status.success(),
                "{}",
                String::from_utf8_lossy(&status.stderr)
            );
            result
        };
        let icon = repo.join("Assets/TitleBarIcon.png");
        let alpha = encode(&icon, "alpha.jxl");
        let Pixels::Rgba8(png) = crate::decode::load(&icon).unwrap().pixels else {
            panic!()
        };
        let Pixels::Rgba8(jxl) = decode(&alpha, &Scratch::default()).unwrap().pixels else {
            panic!()
        };
        assert_eq!(png.len(), jxl.len());
        for (a, b) in png.as_chunks::<4>().0.iter().zip(jxl.as_chunks::<4>().0) {
            assert_eq!(a[3], b[3]);
            if a[3] > 0 {
                assert_eq!(a, b);
            }
        }
        let exr = source.join("synthetic-seed.exr");
        let linear = encode(&exr, "linear.jxl");
        let Pixels::Half(data, gamut) = decode(&linear, &Scratch::default()).unwrap().pixels else {
            panic!()
        };
        assert_eq!(gamut, 0.0);
        let Pixels::Exr(original) = crate::decode::load(&exr).unwrap().pixels else {
            panic!()
        };
        assert_eq!(
            data.len(),
            (original.size().0 * original.size().1 * 4) as usize
        );
        // Both pixel allocations are live and have the same verified size.
        let pixels =
            unsafe { std::slice::from_raw_parts(original.data().cast::<u16>(), data.len()) };
        assert!(pixels.iter().eq(&data));
        let stream = fs::read(&alpha).unwrap();
        let mut bundle = vec![0, 0, 61, 0, 0, 0, 0, 0x40];
        for v in [0u32, 2, 0, 2, 1, 0, 0] {
            bundle.extend(v.to_be_bytes());
            bundle.extend(1u32.to_be_bytes());
        }
        bundle.push(0); // No compact colour encoding.
        let icc_offset = bundle.len();
        bundle.extend(0u32.to_be_bytes());
        bundle.extend(&stream);
        let combined = temp.join("combined.jxl");
        let check_pair = |kind: &[u8; 4], data: &[u8], alternate: Option<f32>| {
            let mut container = b"\0\0\0\x0cJXL \r\n\x87\n\0\0\0\x14ftypjxl \0\0\0\0jxl ".to_vec();
            for (key, payload) in [(kind, data), (b"jxlc", stream.as_slice())] {
                container.extend(((payload.len() + 8) as u32).to_be_bytes());
                container.extend(key);
                container.extend(payload);
            }
            fs::write(&combined, container).unwrap();
            let Pixels::Gain(pair) = decode(&combined, &Scratch::default()).unwrap().pixels else {
                panic!("missing gain map for {kind:?}, alternate={alternate:?}")
            };
            assert_eq!(pair.meta.headroom, [0.0, 2.0]);
            assert_eq!(pair.meta.use_base, alternate.is_none());
            if let Some(gamut) = alternate {
                assert_eq!(pair.meta.alternate_gamut, gamut);
            }
            let Pixels::Encoded8(map, _) = pair.map.pixels else {
                panic!()
            };
            assert_eq!(map, jxl);
        };
        check_pair(b"jhgm", &bundle, None);
        // Alternate space requested, but both optional colour fields omitted.
        bundle[7] = 0;
        check_pair(b"jhgm", &bundle, Some(1.0));
        check_pair(b"brob", &brob(&bundle), Some(1.0));
        for (icc, gamut) in PROFILES {
            let mut with_icc = bundle[..icc_offset].to_vec();
            with_icc.extend((icc.len() as u32).to_be_bytes());
            with_icc.extend(icc);
            with_icc.extend(&stream);
            check_pair(b"jhgm", &with_icc, Some(gamut));
            check_pair(b"brob", &brob(&with_icc), Some(gamut));
        }

        // The release parser fixtures use random codestream bytes and zero
        // gamma, so only verify their brob envelope and compact primaries.
        for (name, expected) in [("Bt709", 0.0), ("Bt2100", 2.0), ("DisplayP3", 1.0)] {
            let file = fs::read(source.join(format!("bundle-{name}.jxl"))).unwrap();
            let mut payload = gain::payload(&file).unwrap().into_owned();
            assert!(gain::parse(&payload).is_none());
            // Give the in-memory copy a unit gamma so the metadata validator
            // can proceed to the original compact color and codestream fields.
            let gamma = 3 + 5 + 4 * 8;
            payload[gamma..gamma + 4].copy_from_slice(&1u32.to_be_bytes());
            let (meta, map) = gain::parse(&payload).unwrap();
            assert_eq!(meta.alternate_gamut, expected);
            assert_eq!(map.len(), 65536);
            assert!(map.starts_with(b"\xff\x0a"));
        }
        for path in [alpha, linear, combined] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(temp).unwrap();
    }
}
