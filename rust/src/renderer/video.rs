//! MediaPlayer writes to a reusable texture on the viewer device. Retain
//! the static texture for export, analysis and immediate return on stop.
use super::*;
#[cfg(test)]
mod tests;
use windows::{
    Graphics::DirectX::Direct3D11::IDirect3DSurface,
    Media::Playback::MediaPlayer,
    Win32::{
        Foundation::E_INVALIDARG, System::WinRT::Direct3D11::CreateDirect3D11SurfaceFromDXGISurface,
    },
};

pub(super) struct Frame {
    pub(super) texture: Texture,
    surface: IDirect3DSurface,
    // Remember a rejected FP16 path until the output or dimensions change.
    requested_float: bool,
}

impl Frame {
    fn new(device: &ID3D11Device, width: u32, height: u32, float: bool) -> WinResult<Self> {
        if width > 16384
            || height > 16384
            || u64::from(width) * u64::from(height) > 64 * 1024 * 1024
        {
            return Err(E_INVALIDARG.into());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: if float {
                SURFACE
            } else {
                DXGI_FORMAT_B8G8R8A8_UNORM
            },
            SampleDesc: SAMPLE,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            ..Default::default()
        };
        // Both views hold references to this device-owned texture.
        unsafe {
            let image = created(|out| device.CreateTexture2D(&desc, None, Some(out)))?;
            let view = created(|out| device.CreateShaderResourceView(&image, None, Some(out)))?;
            let surface =
                CreateDirect3D11SurfaceFromDXGISurface(&image.cast::<IDXGISurface>()?)?.cast()?;
            Ok(Self {
                texture: Texture {
                    kind: Default::default(),
                    origin: Default::default(),
                    view,
                    chroma: None,
                    fit: fit::State::Source,
                    strips: None,
                    width: width as f32,
                    height: height as f32,
                    encoding: if float {
                        Encoding::ScRgb
                    } else {
                        Encoding::Unorm {
                            bits: 8,
                            transfer: 0.,
                            gamut: 0.,
                            narrow: false,
                        }
                    },
                    gain: None,
                    samples: None,
                    thumbnail: None,
                    bytes: u64::from(width) * u64::from(height) * if float { 8 } else { 4 },
                },
                surface,
                requested_float: float,
            })
        }
    }
}

impl Renderer {
    pub fn update_video(&mut self, player: &MediaPlayer, prefer_float: bool) -> WinResult<bool> {
        let session = player.PlaybackSession()?;
        let (w, h) = (session.NaturalVideoWidth()?, session.NaturalVideoHeight()?);
        if w == 0 || h == 0 {
            return Ok(false);
        }
        self.copy_video(w, h, prefer_float && self.controls.display.hdr, |surface| {
            player.CopyFrameToVideoSurface(surface)
        })?;
        Ok(true)
    }

    fn copy_video(
        &mut self,
        w: u32,
        h: u32,
        float: bool,
        mut copy: impl FnMut(&IDirect3DSurface) -> WinResult<()>,
    ) -> WinResult<()> {
        if let Some(frame) = &self.video
            && frame.texture.dimensions() == (w, h)
            && frame.requested_float == float
        {
            // Keep reusing the same texture. Fall back once if the driver
            // rejects an FP16 copy, propagating any BGRA error to playback.
            let result = copy(&frame.surface);
            if result.is_ok() || !frame.texture.is_hdr() {
                return result;
            }
        } else if float
            && let Ok(frame) = Frame::new(&self.device, w, h, true)
            && copy(&frame.surface).is_ok()
        {
            self.video = Some(frame);
            return Ok(());
        }
        let mut frame = Frame::new(&self.device, w, h, false)?;
        frame.requested_float = float;
        copy(&frame.surface)?;
        self.video = Some(frame);
        Ok(())
    }

    pub fn video_surface(&self) -> Option<&'static str> {
        self.video.as_ref().map(|frame| {
            if frame.texture.is_hdr() {
                "D3D11 · FP16 scRGB"
            } else {
                "D3D11 · BGRA8 SDR"
            }
        })
    }

    pub fn stop_video(&mut self) -> bool {
        self.video.take().is_some()
    }
}
