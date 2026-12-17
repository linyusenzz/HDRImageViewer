//! MediaPlayer writes to a reusable texture on the viewer device. Retain
//! the static texture for export, analysis and immediate return on stop.
use super::*;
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
}

impl Frame {
    fn new(device: &ID3D11Device, width: u32, height: u32) -> WinResult<Self> {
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
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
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
                    view,
                    width: width as f32,
                    height: height as f32,
                    encoding: Encoding::Unorm {
                        bits: 8,
                        transfer: 0.,
                        gamut: 0.,
                    },
                    gain: None,
                    samples: None,
                    thumbnail: None,
                    bytes: u64::from(width) * u64::from(height) * 4,
                },
                surface,
            })
        }
    }
}

impl Renderer {
    pub fn update_video(&mut self, player: &MediaPlayer) -> WinResult<bool> {
        let session = player.PlaybackSession()?;
        let (w, h) = (session.NaturalVideoWidth()?, session.NaturalVideoHeight()?);
        if w == 0 || h == 0 {
            return Ok(false);
        }
        if self
            .video
            .as_ref()
            .is_none_or(|f| f.texture.dimensions() != (w, h))
        {
            self.video = Some(Frame::new(&self.device, w, h)?);
        }
        player.CopyFrameToVideoSurface(&self.video.as_ref().unwrap().surface)?;
        Ok(true)
    }

    pub fn stop_video(&mut self) -> bool {
        self.video.take().is_some()
    }
}
