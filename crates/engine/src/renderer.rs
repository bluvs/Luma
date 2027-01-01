//! Direct3D 11 renderer backed by a flip-model DXGI swap chain.
//!
//! Supports zero-copy Media Foundation video transfer, single-pass static image rendering
//! (0% CPU/GPU while idle), and built-in real-time HLSL procedural shaders (`FlutedLight`
//! and `FrostedGlass`).

use std::time::Instant;

use anyhow::{Context, Result};
use luma_shared::ShaderConfig;
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11RenderTargetView, ID3D11Texture2D, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIDevice1, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use crate::shaders::ShaderPipeline;
use crate::video::VideoPlayer;

/// Owns all D3D11, DXGI, and shader COM interfaces for a single wallpaper surface.
///
/// Dropping this struct releases all COM references cleanly in reverse declaration order.
pub struct Renderer {
    // Declare dependent views/pipelines before swap chain, context, and device.
    shader_pipeline: ShaderPipeline,
    render_target_view: ID3D11RenderTargetView,
    _back_buffer: ID3D11Texture2D,
    swap_chain: IDXGISwapChain1,
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    width: u32,
    height: u32,
    start_time: Instant,
}

impl Renderer {
    /// Creates a video-capable, multithread-protected D3D11 device, immediate context,
    /// double-buffered `FLIP_DISCARD` swap chain, and compiled HLSL shader pipeline.
    pub fn new(hwnd: HWND, width: u32, height: u32) -> Result<Self> {
        let (device, context) = create_d3d11_device()?;

        // Required for sharing the D3D11 device with Media Foundation's IMFDXGIDeviceManager.
        let multithread: ID3D11Multithread = device
            .cast()
            .context("Failed to query ID3D11Multithread from ID3D11Device")?;
        unsafe {
            let _ = multithread.SetMultithreadProtected(true);
        }

        let dxgi_device: IDXGIDevice = device
            .cast()
            .context("Failed to query IDXGIDevice from ID3D11Device")?;
        // Cap queued frames at 1 so DXGI never builds up deep swapchain/driver command queues.
        if let Ok(dxgi_device1) = dxgi_device.cast::<IDXGIDevice1>() {
            unsafe {
                let _ = dxgi_device1.SetMaximumFrameLatency(1);
            }
        }
        let adapter = unsafe { dxgi_device.GetAdapter() }
            .context("Failed to retrieve DXGI adapter from device")?;
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent() }
            .context("Failed to retrieve IDXGIFactory2 from DXGI adapter")?;

        let width = width.max(1);
        let height = height.max(1);

        let swap_chain_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            ..Default::default()
        };

        let swap_chain = unsafe {
            factory.CreateSwapChainForHwnd(&device, hwnd, &swap_chain_desc, None, None)
        }
        .context("Failed to create DXGI flip-discard swap chain")?;

        let back_buffer: ID3D11Texture2D = unsafe { swap_chain.GetBuffer(0) }
            .context("Failed to acquire swap chain back buffer")?;

        let mut render_target_view: Option<ID3D11RenderTargetView> = None;
        unsafe {
            device.CreateRenderTargetView(&back_buffer, None, Some(&mut render_target_view))
        }
        .context("Failed to create render target view for back buffer")?;

        let render_target_view = render_target_view
            .context("CreateRenderTargetView succeeded but returned a null view")?;

        let shader_pipeline = ShaderPipeline::new(&device)?;

        Ok(Self {
            shader_pipeline,
            render_target_view,
            _back_buffer: back_buffer,
            swap_chain,
            context,
            device,
            width,
            height,
            start_time: Instant::now(),
        })
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    /// Returns the raw swap chain resize path: unbinds RTV, drops old back buffer/RTV,
    /// resizes swap chain buffers cleanly, and recreates the RTV.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        let width = width.max(1);
        let height = height.max(1);
        if self.width == width && self.height == height {
            return Ok(());
        }

        unsafe {
            self.context.OMSetRenderTargets(None, None);
            self.context.Flush();
        }

        // Release old RTV & back buffer before ResizeBuffers.
        let dummy_rtv = {
            let new_desc = windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC {
                Width: 2,
                Height: 2,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE_DEFAULT,
                BindFlags: windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let mut tmp = None;
            unsafe {
                let _ = self.device.CreateTexture2D(&new_desc, None, Some(&mut tmp));
            }
            let tmp = tmp.context("Failed to create temp texture during swapchain resize")?;
            let mut rtv = None;
            unsafe {
                self.device
                    .CreateRenderTargetView(&tmp, None, Some(&mut rtv))
                    .context("Failed to create temp RTV during resize")?;
            }
            rtv.context("Null temp RTV")?
        };

        self.render_target_view = dummy_rtv;
        // Replace _back_buffer by creating a 2x2 dummy so old swapchain buffer refcount hits 0.
        let tmp_bb_desc = windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC {
            Width: 2,
            Height: 2,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE_DEFAULT,
            BindFlags: windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let mut tmp_bb = None;
        unsafe {
            self.device
                .CreateTexture2D(&tmp_bb_desc, None, Some(&mut tmp_bb))
                .context("Failed to create temp backbuffer during resize")?;
        }
        self._back_buffer = tmp_bb.context("Null temp backbuffer")?;

        unsafe {
            self.swap_chain
                .ResizeBuffers(2, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0))
                .context("IDXGISwapChain1::ResizeBuffers failed")?;
        }

        let back_buffer: ID3D11Texture2D = unsafe { self.swap_chain.GetBuffer(0) }
            .context("Failed to re-acquire back buffer after resize")?;
        let mut new_rtv = None;
        unsafe {
            self.device
                .CreateRenderTargetView(&back_buffer, None, Some(&mut new_rtv))
                .context("Failed to recreate RTV after resize")?;
        }

        self._back_buffer = back_buffer;
        self.render_target_view = new_rtv.context("Null RTV after resize")?;
        self.width = width;
        self.height = height;

        Ok(())
    }

    pub fn set_shader_config(&mut self, config: ShaderConfig) {
        self.shader_pipeline.clear_image();
        self.shader_pipeline.set_shader_config(config);
    }

    pub fn load_static_image(&mut self, path: &str) -> Result<()> {
        self.shader_pipeline.load_image(&self.device, path)
    }

    pub fn clear_static_image(&mut self) {
        self.shader_pipeline.clear_image();
        self.flush_pipeline_state();
    }

    /// Forces the D3D11 driver to unbind and release old GPU/staging textures immediately.
    pub fn flush_pipeline_state(&self) {
        unsafe {
            self.context.ClearState();
            self.context.Flush();
        }
    }

    /// Renders a single frame of the active procedural HLSL shader and presents with VSync.
    pub fn render_shader_frame(&self) -> Result<()> {
        let clear = [0.0, 0.0, 0.0, 1.0];
        unsafe {
            self.context
                .OMSetRenderTargets(Some(&[Some(self.render_target_view.clone())]), None);
            self.context
                .ClearRenderTargetView(&self.render_target_view, &clear);
        }
        self.shader_pipeline
            .render_shader(&self.context, self.width, self.height)?;
        self.present()
    }

    /// Renders the uploaded static image once onto the back buffer and presents it.
    pub fn render_static_image_once(&self) -> Result<()> {
        let clear = [0.02, 0.02, 0.027, 1.0];
        unsafe {
            self.context
                .OMSetRenderTargets(Some(&[Some(self.render_target_view.clone())]), None);
            self.context
                .ClearRenderTargetView(&self.render_target_view, &clear);
        }
        self.shader_pipeline
            .render_image(&self.context, self.width, self.height)?;
        self.present()
    }

    /// Renders a single frame of the monochrome pulse fallback and presents with VSync.
    #[allow(dead_code)]
    pub fn render_pulse_frame(&self) -> Result<()> {
        let elapsed = self.start_time.elapsed().as_secs_f32();
        let phase = (elapsed * 0.785_398_2).sin() * 0.5 + 0.5;
        let luma = 0.03 + phase * 0.11;
        let color = [luma, luma, luma, 1.0];

        unsafe {
            self.context
                .OMSetRenderTargets(Some(&[Some(self.render_target_view.clone())]), None);
            self.context
                .ClearRenderTargetView(&self.render_target_view, &color);
        }

        self.present()
    }

    /// Renders a GPU-decoded NV12 video frame directly via the HLSL YUV-to-RGB shader
    /// and presents synchronized to VSync.
    pub fn render_video_frame(&self, video: &VideoPlayer) -> Result<()> {
        if let Some((y_srv, uv_srv, src_w, src_h)) = video.nv12_srvs() {
            unsafe {
                self.context
                    .OMSetRenderTargets(Some(&[Some(self.render_target_view.clone())]), None);
            }
            self.shader_pipeline.render_nv12(
                &self.context,
                y_srv,
                uv_srv,
                src_w,
                src_h,
                self.width,
                self.height,
            )?;
            self.present()?;
            unsafe {
                self.context.OMSetRenderTargets(None, None);
                self.context.Flush();
            }
        }
        Ok(())
    }

    fn present(&self) -> Result<()> {
        unsafe {
            self.swap_chain
                .Present(1, DXGI_PRESENT(0))
                .ok()
                .context("DXGI swap chain Present(1, 0) failed")?;
        }
        Ok(())
    }
}

/// Attempts hardware D3D11 device creation with video + BGRA support, falling back to WARP.
fn create_d3d11_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let mut selected_level = D3D_FEATURE_LEVEL::default();

    let attempts = [
        (
            D3D_DRIVER_TYPE_HARDWARE,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        ),
        (D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
        (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
    ];

    for (driver_type, flags) in attempts {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;

        let hr = unsafe {
            D3D11CreateDevice(
                None,
                driver_type,
                HMODULE::default(),
                flags,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut selected_level),
                Some(&mut context),
            )
        };

        if hr.is_ok() {
            if let (Some(device), Some(context)) = (device, context) {
                return Ok((device, context));
            }
        }
    }

    anyhow::bail!("Failed to create a Direct3D 11 device (hardware and WARP failed)")
}
