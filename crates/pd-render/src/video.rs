//! NV12 -> RGB video pipeline: copies the decoder's NV12 texture into a
//! shader-readable NV12 texture, aliases luma (R8) + chroma (R8G8) SRVs, and
//! draws a full-screen triangle with a BT.709 YUV->RGB pixel shader.
//!
//! The intra-GPU CopySubresourceRegion is deliberate: DXVA decoder textures are
//! BIND_DECODER and generally cannot be SRV-aliased directly. The copy is a
//! sub-millisecond GPU->GPU move that also frees the decoder surface promptly.

use windows::core::{s, Result};

use crate::layout::Rect;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
    D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SAMPLER_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM,
    DXGI_SAMPLE_DESC,
};

const SHADER: &str = r#"
Texture2D<float>  LumaTex   : register(t0);
Texture2D<float2> ChromaTex : register(t1);
SamplerState      Samp      : register(s0);

cbuffer Color : register(b0) {
    float2 Range;   // luma offset, luma scale
    float2 Chroma;  // chroma scale, unused
    float4 Matrix;  // V->R, U->G, V->G, U->B
};

struct VSOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };

VSOut vs_main(uint id : SV_VertexID) {
    VSOut o;
    float2 uv = float2((id << 1) & 2, id & 2); // (0,0) (2,0) (0,2)
    o.uv  = uv;
    o.pos = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}

// Catmull-Rom bicubic on the luma plane via 9 bilinear-assisted taps
// (Sigdel form). Keeps small-text edges crisp when downscaling a supersampled
// source; far less ringing than Lanczos-3. ~0.1 ms on a GTX 1650 at 1080p.
float sampleLumaCatmullRom(float2 uv) {
    float2 texSize;
    LumaTex.GetDimensions(texSize.x, texSize.y);
    float2 samplePos = uv * texSize;
    float2 texPos1 = floor(samplePos - 0.5) + 0.5;
    float2 f = samplePos - texPos1;

    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    float2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    float2 w3 = f * f * (-0.5 + 0.5 * f);

    float2 w12 = w1 + w2;
    float2 offset12 = w2 / w12;

    float2 tc0 = (texPos1 - 1.0) / texSize;
    float2 tc3 = (texPos1 + 2.0) / texSize;
    float2 tc12 = (texPos1 + offset12) / texSize;

    float r = 0.0;
    r += LumaTex.Sample(Samp, float2(tc0.x,  tc0.y))  * w0.x  * w0.y;
    r += LumaTex.Sample(Samp, float2(tc12.x, tc0.y))  * w12.x * w0.y;
    r += LumaTex.Sample(Samp, float2(tc3.x,  tc0.y))  * w3.x  * w0.y;
    r += LumaTex.Sample(Samp, float2(tc0.x,  tc12.y)) * w0.x  * w12.y;
    r += LumaTex.Sample(Samp, float2(tc12.x, tc12.y)) * w12.x * w12.y;
    r += LumaTex.Sample(Samp, float2(tc3.x,  tc12.y)) * w3.x  * w12.y;
    r += LumaTex.Sample(Samp, float2(tc0.x,  tc3.y))  * w0.x  * w3.y;
    r += LumaTex.Sample(Samp, float2(tc12.x, tc3.y))  * w12.x * w3.y;
    r += LumaTex.Sample(Samp, float2(tc3.x,  tc3.y))  * w3.x  * w3.y;
    return r;
}

float4 ps_main(VSOut i) : SV_Target {
    float  y = sampleLumaCatmullRom(i.uv);
    float2 c = ChromaTex.Sample(Samp, i.uv) - 0.5; // chroma stays bilinear
    float  yy = (y - Range.x) * Range.y;
    float2 uv = c * Chroma.x;
    float3 rgb = float3(
        yy + Matrix.x * uv.y,
        yy - Matrix.y * uv.x - Matrix.z * uv.y,
        yy + Matrix.w * uv.x);
    return float4(saturate(rgb), 1.0);
}
"#;

/// A decoded NV12 picture to show: a texture slice, the visible rectangle
/// within it, and how its colors are encoded.
pub struct Picture<'a> {
    pub texture: &'a ID3D11Texture2D,
    pub slice: u32,
    /// x, y, width, height
    pub crop: (u32, u32, u32, u32),
    pub bt601: bool,
    pub full_range: bool,
}

/// Shader constants for a YUV encoding; mirrors `cbuffer Color`.
fn color_constants(bt601: bool, full_range: bool) -> [f32; 8] {
    let (offset, y, c) =
        if full_range { (0.0, 1.0, 1.0) } else { (16.0 / 255.0, 255.0 / 219.0, 255.0 / 224.0) };
    let m = if bt601 { [1.402, 0.344_136, 0.714_136, 1.772] } else { [1.5748, 0.187_324, 0.468_124, 1.8556] };
    [offset, y, c, 0.0, m[0], m[1], m[2], m[3]]
}

pub struct Video {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    nv12: Option<ID3D11Texture2D>,
    luma: Option<ID3D11ShaderResourceView>,
    chroma: Option<ID3D11ShaderResourceView>,
    size: (u32, u32),
    constants: ID3D11Buffer,
    color: Option<(bool, bool)>,
}

impl Video {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        unsafe {
            let vs_blob = compile(SHADER, s!("vs_main"), s!("vs_5_0"))?;
            let ps_blob = compile(SHADER, s!("ps_main"), s!("ps_5_0"))?;

            let mut vs: Option<ID3D11VertexShader> = None;
            device.CreateVertexShader(blob_bytes(&vs_blob), None, Some(&mut vs))?;
            let mut ps: Option<ID3D11PixelShader> = None;
            device.CreatePixelShader(blob_bytes(&ps_blob), None, Some(&mut ps))?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler: Option<ID3D11SamplerState> = None;
            device.CreateSamplerState(&samp_desc, Some(&mut sampler))?;

            let desc = D3D11_BUFFER_DESC {
                ByteWidth: 32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut constants: Option<ID3D11Buffer> = None;
            device.CreateBuffer(&desc, None, Some(&mut constants))?;

            Ok(Self {
                vs: vs.unwrap(),
                ps: ps.unwrap(),
                sampler: sampler.unwrap(),
                nv12: None,
                luma: None,
                chroma: None,
                size: (0, 0),
                constants: constants.unwrap(),
                color: None,
            })
        }
    }

    /// (Re)create the shader-readable NV12 texture + SRVs when the video size changes.
    unsafe fn ensure(&mut self, device: &ID3D11Device, vw: u32, vh: u32) -> Result<()> {
        if self.nv12.is_some() && self.size == (vw, vh) {
            return Ok(());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: vw,
            Height: vh,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let mut nv12: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&desc, None, Some(&mut nv12))?;
        let nv12 = nv12.unwrap();

        let luma = make_srv(device, &nv12, DXGI_FORMAT_R8_UNORM)?;
        let chroma = make_srv(device, &nv12, DXGI_FORMAT_R8G8_UNORM)?;

        self.nv12 = Some(nv12);
        self.luma = Some(luma);
        self.chroma = Some(chroma);
        self.size = (vw, vh);
        Ok(())
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Copy the visible part of a decoded picture into our own texture. Decoder
    /// surfaces can't be sampled directly, and this frees them immediately.
    pub unsafe fn upload(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        p: &Picture,
    ) -> Result<()> {
        // 4:2:0 chroma is shared by 2x2 pixels, so NV12 boxes must be even.
        let (x, y, w, h) = (p.crop.0 & !1, p.crop.1 & !1, p.crop.2 & !1, p.crop.3 & !1);
        self.ensure(device, w, h)?;
        let source = D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
        ctx.CopySubresourceRegion(self.nv12.as_ref().unwrap(), 0, 0, 0, 0, p.texture, p.slice, Some(&source));
        if self.color != Some((p.bt601, p.full_range)) {
            self.color = Some((p.bt601, p.full_range));
            let data = color_constants(p.bt601, p.full_range);
            ctx.UpdateSubresource(&self.constants, 0, None, data.as_ptr().cast(), 0, 0);
        }
        Ok(())
    }

    /// Draw the current picture into `rect` of `rtv`. No-op before the first.
    pub unsafe fn draw(&self, ctx: &ID3D11DeviceContext, rtv: &ID3D11RenderTargetView, rect: Rect) {
        if self.nv12.is_none() {
            return;
        }
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
            TopLeftX: rect.x,
            TopLeftY: rect.y,
            Width: rect.w,
            Height: rect.h,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]));
        ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.VSSetShader(&self.vs, None);
        ctx.PSSetShader(&self.ps, None);
        ctx.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
        ctx.PSSetShaderResources(0, Some(&[self.luma.clone(), self.chroma.clone()]));
        ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        ctx.Draw(3, 0);
        // Unbind so the texture can be a copy target again, and so Direct2D can
        // take over the back buffer.
        ctx.PSSetShaderResources(0, Some(&[None, None]));
        ctx.OMSetRenderTargets(None, None);
    }

    /// Render the current picture at its own resolution and read it back as
    /// RGBA. None before the first picture.
    pub unsafe fn read_back(
        &self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
    ) -> Result<Option<(u32, u32, Vec<u8>)>> {
        let (w, h) = self.size;
        if self.nv12.is_none() || w == 0 || h == 0 {
            return Ok(None);
        }

        let rt_desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let mut rt: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&rt_desc, None, Some(&mut rt))?;
        let rt = rt.unwrap();
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        device.CreateRenderTargetView(&rt, None, Some(&mut rtv))?;
        let rtv = rtv.unwrap();

        self.draw(ctx, &rtv, Rect { x: 0.0, y: 0.0, w: w as f32, h: h as f32 });

        let st_desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut stage: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&st_desc, None, Some(&mut stage))?;
        let stage = stage.unwrap();
        ctx.CopyResource(&stage, &rt);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let row = (w as usize) * 4;
        let mut out = vec![0u8; row * h as usize];
        let src = mapped.pData as *const u8;
        let pitch = mapped.RowPitch as usize;
        for y in 0..h as usize {
            std::ptr::copy_nonoverlapping(src.add(y * pitch), out.as_mut_ptr().add(y * row), row);
        }
        ctx.Unmap(&stage, 0);
        for px in out.as_chunks_mut::<4>().0 {
            px.swap(0, 2); // BGRA -> RGBA
            px[3] = 255;
        }
        Ok(Some((w, h, out)))
    }
}

unsafe fn make_srv(
    device: &ID3D11Device,
    tex: &ID3D11Texture2D,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) -> Result<ID3D11ShaderResourceView> {
    let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 },
        },
    };
    let mut srv: Option<ID3D11ShaderResourceView> = None;
    device.CreateShaderResourceView(tex, Some(&desc), Some(&mut srv))?;
    Ok(srv.unwrap())
}

unsafe fn compile(src: &str, entry: windows::core::PCSTR, target: windows::core::PCSTR) -> Result<ID3DBlob> {
    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let hr = D3DCompile(
        src.as_ptr() as *const _,
        src.len(),
        s!("prismdesk.hlsl"),
        None,
        None,
        entry,
        target,
        0,
        0,
        &mut blob,
        Some(&mut errors),
    );
    if hr.is_err() {
        if let Some(e) = errors {
            let msg = std::slice::from_raw_parts(e.GetBufferPointer() as *const u8, e.GetBufferSize());
            eprintln!("[shader] {}", String::from_utf8_lossy(msg));
        }
        hr?;
    }
    Ok(blob.unwrap())
}

unsafe fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shader's math, for checking the constants.
    fn rgb(k: [f32; 8], y: f32, u: f32, v: f32) -> [f32; 3] {
        let yy = (y / 255.0 - k[0]) * k[1];
        let (u, v) = ((u / 255.0 - 0.5) * k[2], (v / 255.0 - 0.5) * k[2]);
        [yy + k[4] * v, yy - k[5] * u - k[6] * v, yy + k[7] * u]
    }

    #[test]
    fn black_and_white_are_exact_in_every_encoding() {
        for bt601 in [false, true] {
            for (full, lo, hi) in [(false, 16.0, 235.0), (true, 0.0, 255.0)] {
                let k = color_constants(bt601, full);
                assert!(rgb(k, lo, 127.5, 127.5).iter().all(|c| c.abs() < 1e-4));
                assert!(rgb(k, hi, 127.5, 127.5).iter().all(|c| (c - 1.0).abs() < 1e-4));
            }
        }
    }

    #[test]
    fn pure_red_decodes_with_the_matching_matrix() {
        // Reference YUV for (255, 0, 0), video range.
        for (bt601, yuv) in [(false, [63.0, 102.0, 240.0]), (true, [81.0, 90.0, 240.0])] {
            let [r, g, b] = rgb(color_constants(bt601, false), yuv[0], yuv[1], yuv[2]);
            assert!((r - 1.0).abs() < 0.02 && g.abs() < 0.02 && b.abs() < 0.02, "{r} {g} {b}");
        }
    }
}
