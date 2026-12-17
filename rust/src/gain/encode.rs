//! Ultra HDR encoding using the pinned libultrahdr build including the
//! project's HEIF/AVIF backend. Same quality settings as GainMapHdrExportService.
use crate::renderer::output::{Bitmap, GainCodec};
use std::{ffi::c_void, io::Write, ptr};
type Handle = *mut c_void;
#[repr(C)]
struct Raw {
    format: i32,
    gamut: i32,
    transfer: i32,
    range: i32,
    width: u32,
    height: u32,
    planes: [*mut u8; 3],
    stride: [u32; 3],
}
#[repr(C)]
struct Compressed {
    data: *const u8,
    size: usize,
    capacity: usize,
    gamut: i32,
    transfer: i32,
    range: i32,
}
#[repr(C)]
struct Status {
    code: i32,
    has_detail: i32,
    detail: [u8; 256],
}
impl Status {
    fn check(self) -> Result<(), String> {
        if self.code == 0 {
            return Ok(());
        }
        let end = if self.has_detail != 0 {
            self.detail
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(self.detail.len())
        } else {
            0
        };
        Err(format!(
            "增益图编码失败 ({}) {}",
            self.code,
            String::from_utf8_lossy(&self.detail[..end])
        ))
    }
}
crate::native::native_api! {
    Api,"libuhdr.dll";
    uhdr_create_encoder()->Handle;
    uhdr_release_encoder(Handle);
    uhdr_enc_set_raw_image(Handle,*mut Raw,i32)->Status;
    uhdr_enc_set_output_format(Handle,i32)->Status;
    uhdr_enc_set_quality(Handle,i32,i32)->Status;
    uhdr_enc_set_using_multi_channel_gainmap(Handle,i32)->Status;
    uhdr_enc_set_gainmap_scale_factor(Handle,i32)->Status;
    uhdr_enc_set_gainmap_gamma(Handle,f32)->Status;
    uhdr_enc_set_preset(Handle,i32)->Status;
    uhdr_enc_set_target_display_peak_brightness(Handle,f32)->Status;
    uhdr_encode(Handle)->Status;
    uhdr_get_encoded_stream(Handle)->*const Compressed;
}
struct Encoder(Handle, &'static Api);
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { (self.1.uhdr_release_encoder)(self.0) }
    }
}

pub fn encode(
    out: &mut impl Write,
    mut image: Bitmap,
    codec: GainCodec,
    rgb: bool,
) -> Result<(), String> {
    let (w, h) = (image.width, image.height);
    if !(1..=16384).contains(&w)
        || !(1..=16384).contains(&h)
        || image.pixels.len() != w as usize * h as usize * 8
    {
        return Err("无效的增益图尺寸".into());
    }
    let api = Api::get()?;
    let mut raw = Raw {
        format: 4,
        gamut: 2,
        transfer: 0,
        range: 1, // linear BT.2100 RGBAHalf, full range
        width: w,
        height: h,
        planes: [image.pixels.as_mut_ptr(), ptr::null_mut(), ptr::null_mut()],
        stride: [w, 0, 0],
    };
    // SAFETY: the packed input remains alive until set_raw_image copies it.
    // The output is owned by the encoder and borrowed only for write_all.
    unsafe {
        let enc = (api.uhdr_create_encoder)();
        if enc.is_null() {
            return Err("无法创建增益图编码器".into());
        }
        let _owner = Encoder(enc, api);
        (api.uhdr_enc_set_raw_image)(enc, &mut raw, 0).check()?;
        drop(image);
        let output = match codec {
            GainCodec::Jpeg => 0,
            GainCodec::Heic => 1,
            GainCodec::Avif => 2,
        };
        (api.uhdr_enc_set_output_format)(enc, output).check()?;
        (api.uhdr_enc_set_quality)(enc, 95, 2).check()?; // UHDR_BASE_IMG
        (api.uhdr_enc_set_quality)(enc, 95, 3).check()?; // UHDR_GAIN_MAP_IMG
        (api.uhdr_enc_set_using_multi_channel_gainmap)(enc, rgb.into()).check()?;
        (api.uhdr_enc_set_gainmap_scale_factor)(enc, 1).check()?;
        (api.uhdr_enc_set_gainmap_gamma)(enc, 1.).check()?;
        (api.uhdr_enc_set_preset)(enc, 1).check()?;
        (api.uhdr_enc_set_target_display_peak_brightness)(enc, 1000.).check()?;
        (api.uhdr_encode)(enc).check()?;
        let result = (api.uhdr_get_encoded_stream)(enc)
            .as_ref()
            .ok_or("增益图编码器没有返回文件")?;
        if result.data.is_null()
            || result.size == 0
            || result.size > result.capacity
            || result.size > isize::MAX as usize
        {
            return Err("无效的增益图编码数据".into());
        }
        out.write_all(std::slice::from_raw_parts(result.data, result.size))
            .map_err(|e| e.to_string())
    }
}
