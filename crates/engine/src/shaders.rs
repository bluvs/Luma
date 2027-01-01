//! Built-in D3D11 HLSL shaders compiled at startup with `D3DCompile`.
//!
//! Includes:
//! - Vertex-buffer-less fullscreen triangle (`SV_VertexID`)
//! - `FlutedLight` procedural shader (vertical fluted glass ribs refracting drifting ambient blobs)
//! - `FrostedGlass` procedural shader (heavily blurred drifting orbs with film grain dithering)
//! - `ImageCover` pixel shader (aspect-ratio-preserving static image blit)

use std::cell::Cell;
use std::ffi::c_void;
use std::path::Path;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use luma_shared::{ShaderConfig, ShaderKind};
use windows::core::{s, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RasterizerState,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC,
    D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_WRITE, D3D11_CULL_NONE, D3D11_FILL_SOLID,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD,
    D3D11_RASTERIZER_DESC, D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_USAGE_IMMUTABLE,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC,
};

const FULLSCREEN_VS_HLSL: &str = r#"
struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

VSOut main(uint vid : SV_VertexID) {
    VSOut o;
    float2 uv = float2((vid << 1) & 2, vid & 2);
    o.uv = float2(uv.x, 1.0 - uv.y);
    o.pos = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    return o;
}
"#;

const FLUTED_LIGHT_PS_HLSL: &str = r#"
cbuffer Params : register(b0) {
    float uTime;
    float uSpeed;
    float uDensity;
    float _pad0;
    float2 uResolution;
    float2 _pad1;
    float4 uColor1;
    float4 uColor2;
};

float diagonalField(float2 uv, float2 center, float angle, float sx, float sy) {
    float2 p = uv - center;
    float s = sin(angle);
    float c = cos(angle);
    float rx = p.x * c + p.y * s;
    float ry = -p.x * s + p.y * c;
    return exp(-(rx * rx * sx + ry * ry * sy));
}

float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float speed = clamp(uSpeed, 0.1, 3.0);
    float density = clamp(uDensity, 60.0, 200.0);
    float t = uTime * speed;

    // 1. Quantized rib sampling (zero horizontal blur across ribs)
    float ribIndex = floor(uv.x * density);
    float ribLocal = frac(uv.x * density);
    float qx = (ribIndex + 0.5) / density;
    float2 qUv = float2(qx, uv.y);

    // 2. Moving diagonal light field (top-left to bottom-right; pure black corners)
    float2 c1 = float2(
        0.38 + sin(t * 0.42) * 0.14,
        0.40 + cos(t * 0.34) * 0.12
    );
    float2 c2 = float2(
        0.62 + cos(t * 0.36 + 1.1) * 0.15,
        0.60 + sin(t * 0.30 + 0.8) * 0.12
    );
    float2 c3 = float2(
        0.50 + sin(t * 0.27 + 2.4) * 0.16,
        0.50 + cos(t * 0.29 + 1.7) * 0.10
    );

    float b1 = diagonalField(qUv, c1, 0.62 + sin(t * 0.22) * 0.06, 15.0, 4.0);
    float b2 = diagonalField(qUv, c2, 0.56 + cos(t * 0.19) * 0.06, 16.0, 4.4);
    float b3 = diagonalField(qUv, c3, 0.68 + sin(t * 0.17) * 0.05, 13.0, 5.2);

    // Keep bottom-left and top-right corners pure #000000
    float2 centered = (qUv - 0.5) * float2(1.08, 1.16);
    float cornerMask = saturate(1.0 - smoothstep(0.28, 0.70, length(centered)));

    float w1 = (b1 + b3 * 0.45) * cornerMask;
    float w2 = (b2 + b3 * 0.38) * cornerMask;
    float lightIntensity = saturate(w1 + w2);

    float mixFactor = saturate(w2 / max(w1 + w2, 1e-4));
    float3 lightColor = lerp(uColor1.rgb, uColor2.rgb, mixFactor);

    // 3. Sharp optical ridge + intensity-adaptive sharpening + core bloom
    float ridge = 1.0 - abs(ribLocal * 2.0 - 1.0);
    float ribMask = pow(max(ridge, 0.0), lerp(7.0, 1.3, saturate(lightIntensity)));
    float coreBloom = pow(saturate(lightIntensity), 2.8) * 0.55;

    float3 finalColor = lightColor * (lightIntensity * ribMask * 1.65 + coreBloom);
    return float4(saturate(finalColor), 1.0);
}
"#;

const FROSTED_GLASS_PS_HLSL: &str = r#"
cbuffer Params : register(b0) {
    float uTime;
    float uSpeed;
    float uDensity;
    float _pad0;
    float2 uResolution;
    float2 _pad1;
    float4 uColor1;
    float4 uColor2;
};

float hash21(float2 p) {
    p = frac(p * float2(234.34, 435.345));
    p += dot(p, p + 34.23);
    return frac(p.x * p.y);
}

float softOrb(float2 uv, float2 center, float spread) {
    float d = length(uv - center) / max(spread, 0.12);
    return exp(-d * d * 1.25);
}

float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float speed = clamp(uSpeed, 0.1, 3.0);
    float t = uTime * speed;
    float aspect = max(uResolution.x / max(uResolution.y, 1.0), 0.1);

    float spreadNorm = clamp(uDensity / 100.0, 0.35, 1.6);
    float2 p = float2((uv.x - 0.5) * aspect, uv.y - 0.5);

    float2 o1 = float2(sin(t * 0.12) * 0.42 * aspect, cos(t * 0.09) * 0.28);
    float2 o2 = float2(cos(t * 0.10 + 2.0) * 0.40 * aspect, sin(t * 0.14 + 1.1) * 0.32);
    float2 o3 = float2(sin(t * 0.07 + 4.3) * 0.28 * aspect, cos(t * 0.08 + 3.4) * 0.24);

    float g1 = softOrb(p, o1, 0.85 * spreadNorm);
    float g2 = softOrb(p, o2, 0.78 * spreadNorm);
    float g3 = softOrb(p, o3, 0.92 * spreadNorm);

    // Deep dark base (#050507)
    float3 base = float3(0.0196, 0.0196, 0.0275);
    float3 col = base
        + uColor1.rgb * (g1 * 0.55 + g3 * 0.22)
        + uColor2.rgb * (g2 * 0.52 + g3 * 0.20);

    // Soft vignette
    float2 vigUv = (uv - 0.5) * 1.4;
    float vignette = saturate(1.0 - dot(vigUv, vigUv) * 0.42);
    col *= vignette;

    // Subtle high-frequency film grain dithering to eliminate color banding
    float grain = (hash21(pos.xy + frac(t * 1.37) * 517.0) - 0.5) * 0.024;
    return float4(saturate(col + grain), 1.0);
}
"#;

const IMAGE_COVER_PS_HLSL: &str = r#"
cbuffer ImageParams : register(b0) {
    float4 uSrcRect; // left, top, right, bottom in normalized UV [0..1]
};

Texture2D<float4> uTex : register(t0);
SamplerState uSampler : register(s0);

float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float2 mapped = lerp(uSrcRect.xy, uSrcRect.zw, uv);
    return uTex.Sample(uSampler, mapped);
}
"#;

const NV12_COVER_PS_HLSL: &str = r#"
cbuffer ImageParams : register(b0) {
    float4 uSrcRect; // left, top, right, bottom in normalized UV [0..1]
};

Texture2D<float>  uTexY  : register(t0);
Texture2D<float2> uTexUV : register(t1);
SamplerState      uSampler : register(s0);

float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float2 mapped = lerp(uSrcRect.xy, uSrcRect.zw, uv);
    float y  = uTexY.Sample(uSampler, mapped);
    float2 uvSample = uTexUV.Sample(uSampler, mapped);

    // BT.709 limited-range YUV (NV12) -> RGB
    float yn = max(0.0, y - 0.0627451) * 1.16438356;
    float cb = uvSample.x - 0.50196078;
    float cr = uvSample.y - 0.50196078;

    float r = yn + 1.79274107 * cr;
    float g = yn - 0.21324861 * cb - 0.53290933 * cr;
    float b = yn + 2.11240179 * cb;
    return float4(saturate(float3(r, g, b)), 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct ShaderConstants {
    time: f32,
    speed: f32,
    density: f32,
    _pad0: f32,
    resolution: [f32; 2],
    _pad1: [f32; 2],
    color1: [f32; 4],
    color2: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct ImageConstants {
    src_rect: [f32; 4],
}

/// Owns compiled D3D11 shaders, constant buffers, rasterizer state, and optional static image texture.
pub struct ShaderPipeline {
    fullscreen_vs: ID3D11VertexShader,
    fluted_light_ps: ID3D11PixelShader,
    frosted_glass_ps: ID3D11PixelShader,
    image_cover_ps: ID3D11PixelShader,
    nv12_cover_ps: ID3D11PixelShader,
    rasterizer_state: ID3D11RasterizerState,
    shader_cb: ID3D11Buffer,
    image_cb: ID3D11Buffer,
    linear_sampler: ID3D11SamplerState,
    active_image_srv: Option<ID3D11ShaderResourceView>,
    active_image_dims: (u32, u32),
    active_config: ShaderConfig,
    start_time: Instant,
    logged_first_draw: Cell<bool>,
}

impl ShaderPipeline {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let fullscreen_vs = {
            let blob = compile_hlsl(FULLSCREEN_VS_HLSL, "fullscreen_vs", "vs_5_0")?;
            let mut vs = None;
            unsafe {
                device
                    .CreateVertexShader(blob_bytes(&blob), None, Some(&mut vs))
                    .context("CreateVertexShader failed")?;
            }
            drop(blob);
            vs.context("Null fullscreen vertex shader")?
        };

        let fluted_light_ps = create_ps_from_hlsl(device, FLUTED_LIGHT_PS_HLSL, "fluted_light_ps")?;
        let frosted_glass_ps =
            create_ps_from_hlsl(device, FROSTED_GLASS_PS_HLSL, "frosted_glass_ps")?;
        let image_cover_ps = create_ps_from_hlsl(device, IMAGE_COVER_PS_HLSL, "image_cover_ps")?;
        let nv12_cover_ps = create_ps_from_hlsl(device, NV12_COVER_PS_HLSL, "nv12_cover_ps")?;

        let rast_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        };

        let mut rasterizer_state = None;
        unsafe {
            device
                .CreateRasterizerState(&rast_desc, Some(&mut rasterizer_state))
                .context("CreateRasterizerState (CULL_NONE) failed")?;
        }

        let shader_cb = create_dynamic_cb(device, std::mem::size_of::<ShaderConstants>() as u32)?;
        let image_cb = create_dynamic_cb(device, std::mem::size_of::<ImageConstants>() as u32)?;

        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: f32::MAX,
            ..Default::default()
        };

        let mut linear_sampler = None;
        unsafe {
            device
                .CreateSamplerState(&sampler_desc, Some(&mut linear_sampler))
                .context("CreateSamplerState failed")?;
        }

        Ok(Self {
            fullscreen_vs,
            fluted_light_ps,
            frosted_glass_ps,
            image_cover_ps,
            nv12_cover_ps,
            rasterizer_state: rasterizer_state.context("Null rasterizer state")?,
            shader_cb,
            image_cb,
            linear_sampler: linear_sampler.context("Null linear sampler state")?,
            active_image_srv: None,
            active_image_dims: (0, 0),
            active_config: ShaderConfig::default(),
            start_time: Instant::now(),
            logged_first_draw: Cell::new(false),
        })
    }

    /// Updates the active shader parameters in-place without recreating any D3D11 resources.
    pub fn set_shader_config(&mut self, config: ShaderConfig) {
        self.active_config = config;
    }

    /// Releases the currently uploaded static image texture from GPU memory.
    pub fn clear_image(&mut self) {
        self.active_image_srv = None;
        self.active_image_dims = (0, 0);
    }

    /// Decodes a static image (`.png`, `.jpg`, `.jpeg`, `.webp`) once, uploads it to an
    /// immutable D3D11 `ID3D11Texture2D`, and drops the CPU pixel buffer immediately.
    pub fn load_image(&mut self, device: &ID3D11Device, path: &str) -> Result<()> {
        let img = image::open(Path::new(path))
            .with_context(|| format!("Failed to decode image '{path}'"))?
            .to_rgba8();

        let (width, height) = img.dimensions();
        if width == 0 || height == 0 {
            bail!("Image '{path}' has zero dimensions");
        }
        let rgba_bytes = img.into_raw();

        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };

        let init_data = D3D11_SUBRESOURCE_DATA {
            pSysMem: rgba_bytes.as_ptr() as *const c_void,
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };

        let mut texture: Option<ID3D11Texture2D> = None;
        unsafe {
            device
                .CreateTexture2D(&tex_desc, Some(&init_data), Some(&mut texture))
                .context("CreateTexture2D failed for static image")?;
        }
        let texture = texture.context("CreateTexture2D returned null texture")?;

        let mut srv: Option<ID3D11ShaderResourceView> = None;
        unsafe {
            device
                .CreateShaderResourceView(&texture, None, Some(&mut srv))
                .context("CreateShaderResourceView failed for static image")?;
        }

        // `rgba_bytes` and `texture` local handle drop cleanly here (SRV keeps GPU resource alive).
        self.active_image_srv = Some(srv.context("Null image ShaderResourceView")?);
        self.active_image_dims = (width, height);

        #[cfg(debug_assertions)]
        println!("[IMAGE] Loaded '{path}' ({width}x{height})");

        Ok(())
    }

    /// Renders one frame of the active procedural HLSL shader using the live constant buffer.
    pub fn render_shader(
        &self,
        context: &ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let density = match self.active_config.kind {
            ShaderKind::FlutedLight => self.active_config.density.clamp(60.0, 200.0),
            ShaderKind::FrostedGlass => self.active_config.density.clamp(20.0, 160.0),
        };

        let constants = ShaderConstants {
            time: self.start_time.elapsed().as_secs_f32(),
            speed: self.active_config.speed.clamp(0.1, 3.0),
            density,
            _pad0: 0.0,
            resolution: [width as f32, height as f32],
            _pad1: [0.0, 0.0],
            color1: [
                self.active_config.color1[0],
                self.active_config.color1[1],
                self.active_config.color1[2],
                1.0,
            ],
            color2: [
                self.active_config.color2[0],
                self.active_config.color2[1],
                self.active_config.color2[2],
                1.0,
            ],
        };

        write_dynamic_cb(context, &self.shader_cb, &constants)?;

        let ps = match self.active_config.kind {
            ShaderKind::FlutedLight => &self.fluted_light_ps,
            ShaderKind::FrostedGlass => &self.frosted_glass_ps,
        };

        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };

        if !self.logged_first_draw.replace(true) {
            println!(
                "[SHADER] Drawing frame ({width}x{height}, kind={:?}, density={density})",
                self.active_config.kind
            );
        }

        unsafe {
            // Reset pipeline state cleanly and bind CULL_NONE so the SV_VertexID triangle is never culled.
            context.OMSetBlendState(None, None, 0xFFFF_FFFF);
            context.OMSetDepthStencilState(None, 0);
            context.RSSetState(&self.rasterizer_state);
            context.RSSetViewports(Some(&[viewport]));
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.IASetInputLayout(None);
            context.VSSetShader(&self.fullscreen_vs, None);
            context.PSSetShader(ps, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.shader_cb.clone())]));
            context.PSSetShaderResources(0, Some(&[None]));
            context.Draw(3, 0);
        }

        Ok(())
    }

    /// Renders the uploaded static image once with aspect-ratio-preserving cover fit.
    pub fn render_image(
        &self,
        context: &ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let Some(srv) = &self.active_image_srv else {
            return Ok(());
        };

        let (img_w, img_h) = self.active_image_dims;
        let src_rect = compute_cover_rect(img_w, img_h, width, height);
        write_dynamic_cb(context, &self.image_cb, &ImageConstants { src_rect })?;

        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };

        unsafe {
            context.OMSetBlendState(None, None, 0xFFFF_FFFF);
            context.OMSetDepthStencilState(None, 0);
            context.RSSetState(&self.rasterizer_state);
            context.RSSetViewports(Some(&[viewport]));
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.IASetInputLayout(None);
            context.VSSetShader(&self.fullscreen_vs, None);
            context.PSSetShader(&self.image_cover_ps, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.image_cb.clone())]));
            context.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            context.PSSetSamplers(0, Some(&[Some(self.linear_sampler.clone())]));
            context.Draw(3, 0);
            // Unbind SRV cleanly after drawing.
            context.PSSetShaderResources(0, Some(&[None]));
        }

        Ok(())
    }

    /// Renders a GPU NV12 texture (`y_srv` = `R8_UNORM`, `uv_srv` = `R8G8_UNORM`) with
    /// aspect-ratio-preserving cover fit using the lightweight BT.709 YUV-to-RGB pixel shader.
    pub fn render_nv12(
        &self,
        context: &ID3D11DeviceContext,
        y_srv: &ID3D11ShaderResourceView,
        uv_srv: &ID3D11ShaderResourceView,
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> Result<()> {
        let src_rect = compute_cover_rect(src_w, src_h, dst_w, dst_h);
        write_dynamic_cb(context, &self.image_cb, &ImageConstants { src_rect })?;

        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: dst_w as f32,
            Height: dst_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };

        unsafe {
            context.OMSetBlendState(None, None, 0xFFFF_FFFF);
            context.OMSetDepthStencilState(None, 0);
            context.RSSetState(&self.rasterizer_state);
            context.RSSetViewports(Some(&[viewport]));
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.IASetInputLayout(None);
            context.VSSetShader(&self.fullscreen_vs, None);
            context.PSSetShader(&self.nv12_cover_ps, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.image_cb.clone())]));
            context.PSSetShaderResources(0, Some(&[Some(y_srv.clone()), Some(uv_srv.clone())]));
            context.PSSetSamplers(0, Some(&[Some(self.linear_sampler.clone())]));
            context.Draw(3, 0);
            context.PSSetShaderResources(0, Some(&[None, None]));
        }

        // Keep imported format constants referenced cleanly.
        let _ = (DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM);
        Ok(())
    }
}

fn compute_cover_rect(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> [f32; 4] {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return [0.0, 0.0, 1.0, 1.0];
    }

    let src_aspect = src_w as f32 / src_h as f32;
    let dst_aspect = dst_w as f32 / dst_h as f32;

    if src_aspect > dst_aspect {
        let visible = dst_aspect / src_aspect;
        let margin = (1.0 - visible) * 0.5;
        [margin, 0.0, 1.0 - margin, 1.0]
    } else {
        let visible = src_aspect / dst_aspect;
        let margin = (1.0 - visible) * 0.5;
        [0.0, margin, 1.0, 1.0 - margin]
    }
}

fn create_ps_from_hlsl(
    device: &ID3D11Device,
    source: &str,
    name: &str,
) -> Result<ID3D11PixelShader> {
    let blob = compile_hlsl(source, name, "ps_5_0")?;
    let mut ps = None;
    unsafe {
        device
            .CreatePixelShader(blob_bytes(&blob), None, Some(&mut ps))
            .with_context(|| format!("CreatePixelShader ({name}) failed"))?;
    }
    drop(blob);
    ps.with_context(|| format!("Null pixel shader ({name})"))
}

fn compile_hlsl(source: &str, name: &str, target: &str) -> Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;

    let name_c = std::ffi::CString::new(name)?;
    let target_c = std::ffi::CString::new(target)?;

    let res = unsafe {
        D3DCompile(
            source.as_ptr() as *const c_void,
            source.len(),
            PCSTR(name_c.as_ptr() as *const u8),
            None,
            None,
            s!("main"),
            PCSTR(target_c.as_ptr() as *const u8),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };

    if let Err(err) = res {
        let msg = errors
            .as_ref()
            .map(|b| String::from_utf8_lossy(blob_bytes(b)).to_string())
            .unwrap_or_default();
        eprintln!("[SHADER] HLSL compile failed for '{name}' ({target}): {err}\n{msg}");
        bail!("HLSL compile failed for '{name}' ({target}): {err}\n{msg}");
    }

    code.with_context(|| format!("D3DCompile succeeded for '{name}' but returned null blob"))
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) }
}

fn create_dynamic_cb(device: &ID3D11Device, byte_width: u32) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: byte_width,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        ..Default::default()
    };

    let mut buffer: Option<ID3D11Buffer> = None;
    unsafe {
        device
            .CreateBuffer(&desc, None, Some(&mut buffer))
            .context("CreateBuffer (constant buffer) failed")?;
    }

    // Keep unused import warning silent if D3D11_USAGE_DEFAULT is used later.
    let _ = D3D11_USAGE_DEFAULT;
    buffer.context("CreateBuffer returned null constant buffer")
}

fn write_dynamic_cb<T: Copy>(
    context: &ID3D11DeviceContext,
    buffer: &ID3D11Buffer,
    value: &T,
) -> Result<()> {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        context
            .Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
            .context("Map(WRITE_DISCARD) failed on constant buffer")?;
        std::ptr::copy_nonoverlapping(value as *const T, mapped.pData as *mut T, 1);
        context.Unmap(buffer, 0);
    }
    Ok(())
}
