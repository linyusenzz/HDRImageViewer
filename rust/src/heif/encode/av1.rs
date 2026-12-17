use super::*;

// Prefixes of avifImage and avifEncoder in the shipped libavif 1.4.2 x64.
// Both structures are allocated, initialized and destroyed by libavif.
#[repr(C)]
#[derive(Default)]
struct Data {
    data: *mut u8,
    size: usize,
}
#[repr(C)]
struct Input {
    width: u32,
    height: u32,
    depth: u32,
    format: i32,
    range: i32,
    chroma: i32,
    planes: [*mut u8; 3],
    strides: [u32; 3],
    owns: i32,
    alpha: *mut u8,
    alpha_stride: u32,
    owns_alpha: i32,
    premultiplied: i32,
    icc: Data,
    primaries: u16,
    transfer: u16,
    matrix: u16,
    clli: [u16; 2],
}
#[repr(C)]
struct Settings {
    codec: i32,
    threads: i32,
    speed: i32,
    keyframe: i32,
    timescale: u64,
    repetition: i32,
    layers: u32,
    quality: i32,
}
const _: () = {
    assert!(std::mem::offset_of!(Input, clli) == 110);
    assert!(std::mem::offset_of!(Settings, quality) == 32);
};

crate::native::native_api! {
    Avif,"libavif-16.dll";
    avifImageCreate(u32,u32,u32,i32)->Handle;
    avifImageAllocatePlanes(Handle,u32)->i32;
    avifImageDestroy(Handle);
    avifEncoderCreate()->Handle;
    avifEncoderWrite(Handle,Handle,*mut Data)->i32;
    avifEncoderDestroy(Handle);
    avifRWDataFree(*mut Data);
    avifResultToString(i32)->*const c_char;
}

pub fn avif(out: &mut impl Write, image: Bitmap, transfer: u8) -> Result<(), String> {
    let api = Avif::get()?;
    // SAFETY: full range 10-bit YUV444. All planes remain owned by the
    // image. avifEncoderWrite returns a separate, caller-owned avifRWData.
    unsafe {
        let check = |status| {
            if status == 0 {
                Ok(())
            } else {
                let msg = CStr::from_ptr((api.avifResultToString)(status)).to_string_lossy();
                Err(format!("AVIF · {} ({status}) {msg}", tr!(EncodeFailed)))
            }
        };
        let input = Owned::new(
            (api.avifImageCreate)(image.width, image.height, 10, 1),
            api.avifImageDestroy,
        )?;
        let encoder = Owned::new((api.avifEncoderCreate)(), api.avifEncoderDestroy)?;
        check((api.avifImageAllocatePlanes)(input.0, 1))?;
        let img = &mut *input.0.cast::<Input>();
        img.primaries = 9;
        img.transfer = transfer.into();
        img.matrix = 9;
        img.range = 1;
        img.clli = unpack(
            image,
            std::array::from_fn(|i| PlaneMut {
                data: img.planes[i],
                pitch: img.strides[i] as usize,
            }),
        )?;
        let settings = &mut *encoder.0.cast::<Settings>();
        settings.threads = std::thread::available_parallelism()
            .map_or(2, usize::from)
            .min(12) as i32;
        settings.speed = 6;
        settings.quality = 90;
        let mut data = Data::default();
        let status = (api.avifEncoderWrite)(encoder.0, input.0, &mut data);
        let result = check(status).and_then(|()| {
            if data.data.is_null() || data.size == 0 {
                return Err(tr!(AvifEmpty).into());
            }
            out.write_all(std::slice::from_raw_parts(data.data, data.size))
                .map_err(|e| e.to_string())
        });
        (api.avifRWDataFree)(&mut data);
        result
    }
}
