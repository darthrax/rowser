//! wgpu windowed-rendering backend (docs/decisions.md D4, D23, D26).
//!
//! The CPU rasterizer ([`crate::raster`]) stays the deterministic reference
//! used by the headless screenshot gate; this module presents its pixels in a
//! window. Design (D26):
//!
//! - **Presentation source:** a CPU [`Framebuffer`] is uploaded as an
//!   `Rgba8Unorm` texture and drawn with a fullscreen triangle. The shader
//!   maps each fragment to a texel with floor mapping (nearest-neighbor
//!   stretch, matching rowser-image's `Image::resize` semantics) and reads it
//!   with `textureLoad`, so no GPU-side blending can drift from the CPU pixel
//!   model (D23).
//! - **Two-phase init:** [`GpuBackend::probe`] finds a working adapter and
//!   device *without touching the window* — its failure means "no usable
//!   GPU" and the caller falls back to the empty window (D4). Only then does
//!   [`GpuBackend::attach`] consume the window to build the surface and
//!   pipeline; a failure there is fatal because the window is consumed.
//! - **Adapter policy:** the first candidate (in enumeration order) that
//!   offers a usable surface format wins. On real desktops that is the
//!   hardware GPU; under Xvfb (no DRI3) hardware Vulkan reports zero surface
//!   formats and software Vulkan/OpenGL take over.
//! - **Surface format policy:** prefer a non-sRGB format so the presented
//!   bytes match the CPU framebuffer byte-for-byte (D26).

use std::fmt;

use wgpu::TextureFormat;

use crate::raster::Framebuffer;

/// WGSL for the presentation pass: a fullscreen triangle whose fragment
/// shader maps the fragment position to a texture texel (floor mapping,
/// clamped) and loads it. The mapping mirrors [`texel_for_fragment`]:
/// `floor(frag * tex_size / surface_size)` per axis.
const PRESENT_SHADER: &str = r#"
struct Uniforms {
    surface_size: vec2<f32>,
    texture_size: vec2<f32>,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var content: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corners = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(corners[index], 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) frag_pos: vec4<f32>) -> @location(0) vec4<f32> {
    let texel_f = floor(frag_pos.xy * uniforms.texture_size / uniforms.surface_size);
    let upper = uniforms.texture_size - vec2<f32>(1.0);
    let texel = clamp(texel_f, vec2<f32>(0.0), upper);
    return textureLoad(content, vec2<i32>(texel), 0);
}
"#;

/// Why bringing up the wgpu backend failed.
///
/// The variants separate "no usable GPU at all" (the caller may fall back to
/// the empty window, D4) from failures that happen after the window has been
/// consumed by [`GpuBackend::attach`] (fatal; the window is gone).
#[derive(Debug)]
pub enum GpuError {
    /// The machine exposes no GPU adapter wgpu can use.
    NoAdapters,
    /// An adapter was found but no device could be created on it.
    DeviceCreate(String),
    /// The platform refused to create a presentation surface for the window.
    SurfaceCreate(String),
    /// No adapter offers a surface format for this display (e.g. X11 without
    /// DRI3 and no software Vulkan/GL fallback).
    NoSurfaceFormat,
    /// The swapchain failed at runtime (outdated configuration, device loss).
    Swapchain(String),
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAdapters => write!(f, "no GPU adapter available for windowed rendering"),
            Self::DeviceCreate(err) => write!(f, "failed to create a GPU device: {err}"),
            Self::SurfaceCreate(err) => {
                write!(f, "failed to create a presentation surface: {err}")
            }
            Self::NoSurfaceFormat => {
                write!(
                    f,
                    "no GPU adapter offers a usable surface format for the window"
                )
            }
            Self::Swapchain(err) => write!(f, "swapchain error: {err}"),
        }
    }
}

impl std::error::Error for GpuError {}

/// Texture upload geometry derived from a [`Framebuffer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureDims {
    /// Texture width in texels.
    pub width: u32,
    /// Texture height in texels.
    pub height: u32,
    /// Bytes per uploaded row: `width * 4` for RGBA8.
    pub bytes_per_row: u32,
}

/// Computes the upload geometry for `fb` (width, height, `width * 4` bytes
/// per row).
///
/// # Panics
/// Panics if `width * 4` does not fit a `u32`, which cannot happen for any
/// framebuffer that could be allocated.
#[must_use]
pub fn texture_dims(fb: &Framebuffer) -> TextureDims {
    let bytes_per_row = fb
        .width()
        .checked_mul(4)
        .expect("framebuffer row exceeds the u32 byte count");
    TextureDims {
        width: fb.width(),
        height: fb.height(),
        bytes_per_row,
    }
}

/// Maps a fragment position to a texture texel index (nearest-neighbor /
/// floor mapping, clamped to the texture bounds).
///
/// `frag` is the fragment's pixel position in surface coordinates (pixel
/// centers at `+0.5`), `surface` the configured surface size, and `tex` the
/// texture size. The mapping is `floor(frag * tex / surface)` per axis,
/// clamped to `[0, tex - 1]`; at 1:1 (tex == surface) fragment `i` maps to
/// texel `i`. Both sizes must be at least 1 pixel.
#[must_use]
pub fn texel_for_fragment(frag: (f32, f32), surface: (u32, u32), tex: (u32, u32)) -> (i32, i32) {
    let map = |frag: f32, surf: u32, tex_axis: u32| -> i32 {
        let scaled = frag * (tex_axis as f32) / (surf as f32);
        scaled.floor().clamp(0.0, (tex_axis - 1) as f32) as i32
    };
    (map(frag.0, surface.0, tex.0), map(frag.1, surface.1, tex.1))
}

/// Picks the surface format to configure: the first non-sRGB format in
/// `formats` (presented bytes then match the CPU framebuffer byte-for-byte,
/// D26), or the first sRGB format when no non-sRGB one is offered.
///
/// Returns `None` for an empty list — the caller maps that to
/// [`GpuError::NoSurfaceFormat`].
#[must_use]
pub fn choose_surface_format(formats: &[TextureFormat]) -> Option<TextureFormat> {
    formats
        .iter()
        .copied()
        .find(|format| !format.is_srgb())
        .or_else(|| formats.first().copied())
}

/// Vertex indices of the fullscreen triangle drawn in clip space by the
/// vertex shader (three vertices covering the whole surface).
pub const FULLSCREEN_TRIANGLE_INDICES: [u32; 3] = [0, 1, 2];

/// An adapter plus the device and queue created on it, kept for [`GpuBackend::attach`].
struct GpuCandidate {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    name: String,
}

/// Probed-but-not-yet-attached GPU backend: instance plus every adapter that
/// yielded a device, with no window involved yet.
///
/// Created by [`GpuBackend::probe`]; consumed by [`GpuBackend::attach`].
pub struct GpuBackend {
    instance: wgpu::Instance,
    candidates: Vec<GpuCandidate>,
}

impl GpuBackend {
    /// Finds every adapter that can create a device, without touching any
    /// window.
    ///
    /// # Errors
    /// Returns [`GpuError::NoAdapters`] when no adapter is enumerable and
    /// [`GpuError::DeviceCreate`] when no device can be created. Callers
    /// treat these as "no usable GPU" and fall back to the empty window
    /// (D4).
    pub fn probe() -> Result<Self, GpuError> {
        let instance = wgpu::Instance::default();
        let adapters: Vec<wgpu::Adapter> = instance.enumerate_adapters(wgpu::Backends::all());
        if adapters.is_empty() {
            return Err(GpuError::NoAdapters);
        }
        let mut candidates = Vec::new();
        let mut last_error = String::new();
        for adapter in &adapters {
            match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())) {
                Ok((device, queue)) => candidates.push(GpuCandidate {
                    name: adapter.get_info().name.to_string(),
                    adapter: adapter.clone(),
                    device,
                    queue,
                }),
                Err(err) => last_error = err.to_string(),
            }
        }
        if candidates.is_empty() {
            return Err(GpuError::DeviceCreate(last_error));
        }
        Ok(Self {
            instance,
            candidates,
        })
    }

    /// Consumes the probed backend and the window to build a working
    /// renderer: presentation surface, render pipeline, and texture storage.
    ///
    /// The window handle is moved into the surface (winit keeps the platform
    /// window alive while the surface lives), so the caller must keep the
    /// returned [`GpuRenderer`] alive for the whole windowed run. The
    /// renderer starts unconfigured: call [`GpuRenderer::resize_surface`]
    /// with the window's initial size before the first
    /// [`GpuRenderer::render`].
    ///
    /// # Errors
    /// Returns [`GpuError::SurfaceCreate`] when the platform refuses the
    /// surface and [`GpuError::NoSurfaceFormat`] when no candidate adapter
    /// offers a usable surface format. In every case the window has already
    /// been consumed — callers treat these errors as fatal.
    pub fn attach<H>(self, window: H) -> Result<GpuRenderer, GpuError>
    where
        H: wgpu::WindowHandle + 'static,
    {
        let surface = self
            .instance
            .create_surface(window)
            .map_err(|err| GpuError::SurfaceCreate(err.to_string()))?;
        for candidate in &self.candidates {
            let caps = surface.get_capabilities(&candidate.adapter);
            let Some(surface_format) = choose_surface_format(&caps.formats) else {
                continue;
            };
            let Some(alpha_mode) = caps.alpha_modes.first().copied() else {
                continue;
            };
            return self.build_renderer(candidate, surface, surface_format, alpha_mode);
        }
        Err(GpuError::NoSurfaceFormat)
    }

    /// Builds the pipeline, placeholder texture, bind group, and uniform
    /// buffer for one chosen candidate.
    fn build_renderer(
        &self,
        candidate: &GpuCandidate,
        surface: wgpu::Surface<'static>,
        surface_format: TextureFormat,
        alpha_mode: wgpu::CompositeAlphaMode,
    ) -> Result<GpuRenderer, GpuError> {
        let shader = candidate
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("present-shader"),
                source: wgpu::ShaderSource::Wgsl(PRESENT_SHADER.into()),
            });
        let bind_group_layout =
            candidate
                .device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("present-layout"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                    ],
                });
        let pipeline_layout =
            candidate
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("present-pipeline-layout"),
                    bind_group_layouts: &[&bind_group_layout],
                    push_constant_ranges: &[],
                });
        let pipeline = candidate
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("present-pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: surface_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            });
        let uniform_buffer = candidate.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("present-uniforms"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Placeholder 1x1 transparent texture so the bind group is always
        // valid; `upload` replaces it with the real framebuffer content.
        let texture = candidate.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("framebuffer-content"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let texture_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        candidate.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[0, 0, 0, 0],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let bind_group = candidate
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("present-bind-group"),
                layout: &bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &uniform_buffer,
                            offset: 0,
                            size: None,
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&texture_view),
                    },
                ],
            });
        Ok(GpuRenderer {
            device: candidate.device.clone(),
            queue: candidate.queue.clone(),
            surface,
            surface_format,
            alpha_mode,
            pipeline,
            bind_group_layout,
            texture,
            texture_view,
            bind_group,
            uniform_buffer,
            adapter_name: candidate.name.clone(),
            surface_size: (0, 0),
            texture_dims: TextureDims {
                width: 1,
                height: 1,
                bytes_per_row: 4,
            },
        })
    }
}

/// A configured windowed renderer presenting CPU-framebuffer pixels.
///
/// Owns the window (via the surface's handle target), the device, the render
/// pipeline, and the uploaded framebuffer texture.
pub struct GpuRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    surface_format: TextureFormat,
    alpha_mode: wgpu::CompositeAlphaMode,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    texture: wgpu::Texture,
    texture_view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    uniform_buffer: wgpu::Buffer,
    adapter_name: String,
    /// Currently configured surface size; `(0, 0)` means "not configured"
    /// (zero-sized/minimized window), where rendering is skipped.
    surface_size: (u32, u32),
    /// Upload geometry of the currently uploaded framebuffer.
    texture_dims: TextureDims,
}

impl GpuRenderer {
    /// Name of the adapter backing this renderer (for log output).
    #[must_use]
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// Reconfigures the surface for a new window size (physical pixels).
    ///
    /// A zero-sized window (minimized) leaves the renderer unconfigured;
    /// [`GpuRenderer::render`] then skips the frame instead of failing.
    pub fn resize_surface(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            self.surface_size = (0, 0);
            return;
        }
        self.surface.configure(
            &self.device,
            &wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: self.surface_format,
                width,
                height,
                // Vsync where available; the platform degrades gracefully.
                present_mode: wgpu::PresentMode::Fifo,
                alpha_mode: self.alpha_mode,
                view_formats: Vec::new(),
                desired_maximum_frame_latency: 2,
            },
        );
        self.surface_size = (width, height);
        self.update_uniforms();
    }

    /// Uploads `fb` as the texture to present. Call once per framebuffer
    /// change (the v0 windowed page is static: once after
    /// [`GpuBackend::attach`]).
    ///
    /// # Panics
    /// Panics if `fb`'s row width does not fit a `u32` (impossible for any
    /// allocatable framebuffer).
    pub fn upload(&mut self, fb: &Framebuffer) {
        let dims = texture_dims(fb);
        self.texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("framebuffer-content"),
            size: wgpu::Extent3d {
                width: dims.width,
                height: dims.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.texture_view = self
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            fb.as_raw(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(dims.bytes_per_row),
                rows_per_image: Some(dims.height),
            },
            wgpu::Extent3d {
                width: dims.width,
                height: dims.height,
                depth_or_array_layers: 1,
            },
        );
        self.texture_dims = dims;
        self.bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("present-bind-group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.uniform_buffer,
                        offset: 0,
                        size: None,
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.texture_view),
                },
            ],
        });
        self.update_uniforms();
    }

    /// Draws the uploaded texture to the current swapchain image and
    /// presents it. Skips the frame silently while the surface is
    /// unconfigured (zero-sized window).
    ///
    /// # Errors
    /// Returns [`GpuError::Swapchain`] when the surface is outdated or the
    /// device is lost; the caller degrades (stops rendering, keeps the
    /// window) instead of tearing down the run.
    pub fn render(&mut self) -> Result<(), GpuError> {
        if self.surface_size == (0, 0) {
            return Ok(());
        }
        let frame = self
            .surface
            .get_current_texture()
            .map_err(|err| GpuError::Swapchain(err.to_string()))?;
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("present-encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("present-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // The fullscreen triangle covers every pixel; the
                        // clear only matters for partially covered surfaces.
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..FULLSCREEN_TRIANGLE_INDICES.len() as u32, 0..1);
        }
        self.queue.submit(std::iter::once(encoder.finish()));
        frame.present();
        Ok(())
    }

    /// Writes the current surface/texture sizes into the uniform buffer.
    fn update_uniforms(&self) {
        let mut bytes = [0u8; 16];
        bytes[0..4].copy_from_slice(&(self.surface_size.0 as f32).to_le_bytes());
        bytes[4..8].copy_from_slice(&(self.surface_size.1 as f32).to_le_bytes());
        bytes[8..12].copy_from_slice(&(self.texture_dims.width as f32).to_le_bytes());
        bytes[12..16].copy_from_slice(&(self.texture_dims.height as f32).to_le_bytes());
        self.queue.write_buffer(&self.uniform_buffer, 0, &bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a framebuffer of the given size (contents are irrelevant to
    /// the geometry under test).
    fn fb(width: u32, height: u32) -> Framebuffer {
        Framebuffer::new(width, height)
    }

    #[test]
    fn should_report_texture_dims_from_framebuffer() {
        assert_eq!(
            texture_dims(&fb(640, 360)),
            TextureDims {
                width: 640,
                height: 360,
                bytes_per_row: 2560
            }
        );
        assert_eq!(
            texture_dims(&fb(1, 1)),
            TextureDims {
                width: 1,
                height: 1,
                bytes_per_row: 4
            }
        );
        assert_eq!(texture_dims(&fb(4096, 4096)).bytes_per_row, 4096 * 4);
    }

    #[test]
    fn should_map_fragment_to_texel_one_to_one() {
        let surface = (640, 360);
        let tex = (640, 360);
        // Pixel centers: fragment i maps to texel i.
        assert_eq!(texel_for_fragment((0.0, 0.0), surface, tex), (0, 0));
        assert_eq!(texel_for_fragment((639.5, 359.5), surface, tex), (639, 359));
        // The exact outer edge clamps into bounds instead of overflowing.
        assert_eq!(texel_for_fragment((640.0, 360.0), surface, tex), (639, 359));
    }

    #[test]
    fn should_stretch_texel_mapping_when_surface_is_larger() {
        // 2x stretch: each texel covers 2x2 fragments.
        let surface = (1280, 720);
        let tex = (640, 360);
        assert_eq!(texel_for_fragment((1.0, 1.0), surface, tex), (0, 0));
        assert_eq!(texel_for_fragment((2.0, 2.0), surface, tex), (1, 1));
        assert_eq!(
            texel_for_fragment((1279.5, 719.5), surface, tex),
            (639, 359)
        );
        assert_eq!(
            texel_for_fragment((1280.0, 720.0), surface, tex),
            (639, 359)
        );
    }

    #[test]
    fn should_shrink_texel_mapping_when_surface_is_smaller() {
        // 0.5x: every second texel is skipped (nearest-neighbor downscale).
        let surface = (320, 180);
        let tex = (640, 360);
        assert_eq!(texel_for_fragment((0.0, 0.0), surface, tex), (0, 0));
        assert_eq!(texel_for_fragment((160.0, 90.0), surface, tex), (320, 180));
        assert_eq!(texel_for_fragment((319.5, 179.5), surface, tex), (639, 359));
    }

    #[test]
    fn should_prefer_non_srgb_surface_format() {
        // Non-sRGB first in list order: presented bytes stay byte-exact (D26).
        assert_eq!(
            choose_surface_format(&[TextureFormat::Bgra8UnormSrgb, TextureFormat::Bgra8Unorm]),
            Some(TextureFormat::Bgra8Unorm)
        );
        assert_eq!(
            choose_surface_format(&[TextureFormat::Bgra8UnormSrgb, TextureFormat::Rgba8Unorm]),
            Some(TextureFormat::Rgba8Unorm)
        );
        // Only sRGB offered: use it rather than fail.
        assert_eq!(
            choose_surface_format(&[TextureFormat::Bgra8UnormSrgb]),
            Some(TextureFormat::Bgra8UnormSrgb)
        );
        // Nothing offered: the caller maps this to GpuError::NoSurfaceFormat.
        assert_eq!(choose_surface_format(&[]), None);
    }

    #[test]
    fn should_use_fullscreen_triangle_indices() {
        assert_eq!(FULLSCREEN_TRIANGLE_INDICES, [0, 1, 2]);
    }

    #[test]
    fn should_describe_each_gpu_error_meaningfully() {
        let cases: [(GpuError, &str); 5] = [
            (GpuError::NoAdapters, "adapter"),
            (GpuError::DeviceCreate("boom".into()), "device"),
            (GpuError::SurfaceCreate("boom".into()), "surface"),
            (GpuError::NoSurfaceFormat, "format"),
            (GpuError::Swapchain("boom".into()), "swapchain"),
        ];
        for (err, keyword) in cases {
            let text = err.to_string();
            assert!(!text.is_empty());
            assert!(
                text.to_lowercase().contains(keyword),
                "{err} should mention {keyword:?}, got {text:?}"
            );
        }
        // The dynamic Error trait must work for every variant.
        let err: &dyn std::error::Error = &GpuError::NoAdapters;
        assert!(!err.to_string().is_empty());
    }
}
