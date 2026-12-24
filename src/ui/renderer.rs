//! Project-owned `wgpu` + `glyphon` renderer for sharp/rounded UI primitives and bundled fonts.

use std::sync::Arc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use glyphon::{
    Attrs, Buffer, Cache, Family, FontSystem, Metrics, Resolution, Shaping, SwashCache, TextArea,
    TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
};
use thiserror::Error;
use wgpu::util::DeviceExt;
use winit::dpi::PhysicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

use super::widget::{DrawRect, DrawText, FontFamily, FontWeight, SceneFrame, TextAlign};

const FONT_PRESS_START_2P: &[u8] = include_bytes!("../../assets/fonts/PressStart2P-Regular.ttf");
const FONT_INTER: &[u8] = include_bytes!("../../assets/fonts/Inter.ttf");
const FONT_JETBRAINS_MONO: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono.ttf");

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    viewport_size: [f32; 2],
    _pad: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RectInstance {
    rect: [f32; 4],
    clip: [f32; 4],
    fill_color: [f32; 4],
    border_color: [f32; 4],
    params: [f32; 4],
}

impl RectInstance {
    const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![
            0 => Float32x4,
            1 => Float32x4,
            2 => Float32x4,
            3 => Float32x4,
            4 => Float32x4,
        ],
    };

    fn from_draw_rect(item: &DrawRect, scale: f32) -> Self {
        Self {
            rect: [
                item.rect.x * scale,
                item.rect.y * scale,
                item.rect.width * scale,
                item.rect.height * scale,
            ],
            clip: [
                item.clip.x * scale,
                item.clip.y * scale,
                item.clip.right() * scale,
                item.clip.bottom() * scale,
            ],
            fill_color: item.fill.to_linear_f32(),
            border_color: item.border_color.to_linear_f32(),
            params: [
                item.corner_radius * scale,
                item.border_width * scale,
                0.0,
                0.0,
            ],
        }
    }
}

/// Initialization and rendering errors from the `wgpu`/`glyphon` backend.
#[derive(Debug, Error)]
pub enum RenderError {
    #[error("Failed to create GPU surface: {0}")]
    CreateSurface(#[from] wgpu::CreateSurfaceError),
    #[error("No compatible GPU adapter found for rendering.")]
    NoAdapter,
    #[error("Failed to initialize GPU device: {0}")]
    RequestDevice(#[from] wgpu::RequestDeviceError),
    #[error("Failed to prepare text buffers: {0}")]
    PrepareText(#[from] glyphon::PrepareError),
    #[error("Failed to render text: {0}")]
    RenderText(#[from] glyphon::RenderError),
}

/// Encapsulates all `wgpu` and `glyphon` GPU resources for a window.
pub struct GpuRenderer {
    instance: wgpu::Instance,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,

    rect_pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,

    font_system: FontSystem,
    swash_cache: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    text_renderer: TextRenderer,
    overlay_text_renderer: TextRenderer,
    text_buffers: Vec<Buffer>,
    overlay_text_buffers: Vec<Buffer>,

    // Keep `window` last so `surface` drops before the native window handle.
    window: Arc<Window>,
}

fn create_bundled_font_system() -> FontSystem {
    let mut font_system = FontSystem::new();
    let db = font_system.db_mut();
    db.load_font_data(FONT_PRESS_START_2P.to_vec());
    db.load_font_data(FONT_INTER.to_vec());
    db.load_font_data(FONT_JETBRAINS_MONO.to_vec());
    font_system
}

fn text_attrs(font: FontFamily, weight: FontWeight) -> Attrs<'static> {
    let family = match font {
        FontFamily::Pixel => Family::Name("Press Start 2P"),
        FontFamily::Sans => Family::Name("Inter"),
        FontFamily::Mono => Family::Name("JetBrains Mono"),
    };
    let w = match weight {
        FontWeight::Regular => Weight::NORMAL,
        FontWeight::SemiBold => Weight::SEMIBOLD,
        FontWeight::Bold => Weight::BOLD,
    };
    Attrs::new().family(family).weight(w)
}

fn shape_text_run(
    font_system: &mut FontSystem,
    item: &DrawText,
    scale: f32,
) -> (Buffer, f32, f32, TextBounds, glyphon::Color) {
    let metrics = Metrics::new(item.font_size * scale, item.line_height * scale);
    let mut buffer = Buffer::new(font_system, metrics);
    let phys_w = (item.rect.width * scale).max(1.0);
    let phys_h = (item.rect.height * scale).max(1.0);
    let attrs = text_attrs(item.font, item.weight);

    if item.wrap {
        buffer.set_wrap(Wrap::WordOrGlyph);
        buffer.set_size(Some(phys_w), Some(phys_h));
        buffer.set_text(&item.text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(font_system, false);
    } else {
        buffer.set_wrap(Wrap::None);
        buffer.set_size(None, Some(phys_h));
        buffer.set_text(&item.text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(font_system, false);

        let full_w = buffer
            .layout_runs()
            .map(|r| r.line_w)
            .fold(0.0_f32, f32::max);
        if full_w > phys_w && !item.text.is_empty() {
            let boundaries: Vec<usize> = item.text.char_indices().map(|(i, _)| i).collect();
            let mut lo = 0_usize;
            let mut hi = boundaries.len();
            let mut best = String::from("...");

            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                let end = boundaries.get(mid).copied().unwrap_or(item.text.len());
                let candidate = format!("{}...", &item.text[..end]);
                buffer.set_text(&candidate, &attrs, Shaping::Advanced, None);
                buffer.shape_until_scroll(font_system, false);
                let w = buffer
                    .layout_runs()
                    .map(|r| r.line_w)
                    .fold(0.0_f32, f32::max);
                if w <= phys_w {
                    best = candidate;
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }

            buffer.set_text(&best, &attrs, Shaping::Advanced, None);
            buffer.shape_until_scroll(font_system, false);
        }
        buffer.set_size(Some(phys_w), Some(phys_h));
    }

    let mut max_line_w = 0.0_f32;
    let mut run_count = 0_usize;
    for run in buffer.layout_runs() {
        max_line_w = max_line_w.max(run.line_w);
        run_count += 1;
    }
    let total_h = (run_count.max(1) as f32) * item.line_height * scale;

    let offset_x = match item.align {
        TextAlign::Left => 0.0,
        TextAlign::Center => ((phys_w - max_line_w) * 0.5).max(0.0),
    };
    let offset_y = if item.align == TextAlign::Center || item.vertical_center {
        ((phys_h - total_h) * 0.5).max(0.0)
    } else {
        0.0
    };

    let bounds = TextBounds {
        left: (item.clip.x * scale).floor() as i32,
        top: (item.clip.y * scale).floor() as i32,
        right: (item.clip.right() * scale).ceil() as i32,
        bottom: (item.clip.bottom() * scale).ceil() as i32,
    };

    (
        buffer,
        item.rect.x * scale + offset_x,
        item.rect.y * scale + offset_y,
        bounds,
        item.color.to_glyphon(),
    )
}

impl GpuRenderer {
    /// Initializes `wgpu`, the custom rect pipeline, and `glyphon` with bundled fonts.
    pub async fn new(
        window: Arc<Window>,
        event_loop: &ActiveEventLoop,
    ) -> Result<Self, RenderError> {
        let physical_size = window.inner_size();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(event_loop.owned_display_handle()),
        ));

        let surface = instance.create_surface(window.clone())?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await
            .map_err(|_| RenderError::NoAdapter)?;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("hearth_launcher_device"),
                ..Default::default()
            })
            .await?;

        let caps = surface.get_capabilities(&adapter);
        let swapchain_format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .unwrap_or(wgpu::TextureFormat::Bgra8UnormSrgb);

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: swapchain_format,
            width: physical_size.width.max(1),
            height: physical_size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Opaque),
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &surface_config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui_rect_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("rect.wgsl").into()),
        });

        let uniforms = Uniforms {
            viewport_size: [surface_config.width as f32, surface_config.height as f32],
            _pad: [0.0, 0.0],
        };
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ui_rect_uniforms"),
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let uniform_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("ui_rect_bind_group_layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });

        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui_rect_bind_group"),
            layout: &uniform_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ui_rect_pipeline_layout"),
            bind_group_layouts: &[Some(&uniform_bind_group_layout)],
            immediate_size: 0,
        });

        let rect_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_rect_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(RectInstance::LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: swapchain_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let instance_capacity = 128;
        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui_rect_instances"),
            size: (instance_capacity * std::mem::size_of::<RectInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let font_system = create_bundled_font_system();
        let swash_cache = SwashCache::new();
        let cache = Cache::new(&device);
        let viewport = Viewport::new(&device, &cache);
        let mut atlas = TextAtlas::new(&device, &queue, &cache, swapchain_format);
        let text_renderer =
            TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);
        let overlay_text_renderer =
            TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);

        Ok(Self {
            instance,
            device,
            queue,
            surface,
            surface_config,
            rect_pipeline,
            uniform_buffer,
            uniform_bind_group,
            instance_buffer,
            instance_capacity,
            font_system,
            swash_cache,
            viewport,
            atlas,
            text_renderer,
            overlay_text_renderer,
            text_buffers: Vec::new(),
            overlay_text_buffers: Vec::new(),
            window,
        })
    }

    pub fn resize(&mut self, new_size: PhysicalSize<u32>) {
        if new_size.width == 0 || new_size.height == 0 {
            return;
        }
        self.surface_config.width = new_size.width;
        self.surface_config.height = new_size.height;
        self.surface.configure(&self.device, &self.surface_config);
    }

    /// Renders a `SceneFrame` and returns the CPU encode/submit duration in milliseconds.
    pub fn render(&mut self, scene: &SceneFrame) -> Result<f64, RenderError> {
        let start = Instant::now();
        let scale = self.window.scale_factor() as f32;

        if self.surface_config.width == 0 || self.surface_config.height == 0 {
            return Ok(0.0);
        }

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                self.window.request_redraw();
                return Ok(0.0);
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Suboptimal(_) => {
                self.surface.configure(&self.device, &self.surface_config);
                self.window.request_redraw();
                return Ok(0.0);
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                self.surface = self.instance.create_surface(self.window.clone())?;
                self.surface.configure(&self.device, &self.surface_config);
                self.window.request_redraw();
                return Ok(0.0);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                tracing::error!("wgpu surface validation error");
                return Ok(0.0);
            }
        };

        // Update viewport and uniforms
        self.viewport.update(
            &self.queue,
            Resolution {
                width: self.surface_config.width,
                height: self.surface_config.height,
            },
        );
        let uniforms = Uniforms {
            viewport_size: [
                self.surface_config.width as f32,
                self.surface_config.height as f32,
            ],
            _pad: [0.0, 0.0],
        };
        self.queue
            .write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        // Upload base + overlay rectangle instances into one buffer
        let base_rect_count = scene.rects.len();
        let overlay_rect_count = scene.overlay_rects.len();
        let total_rects = base_rect_count + overlay_rect_count;

        let mut instances: Vec<RectInstance> = Vec::with_capacity(total_rects);
        for item in &scene.rects {
            instances.push(RectInstance::from_draw_rect(item, scale));
        }
        for item in &scene.overlay_rects {
            instances.push(RectInstance::from_draw_rect(item, scale));
        }

        if instances.len() > self.instance_capacity {
            self.instance_capacity = instances.len().next_power_of_two();
            self.instance_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui_rect_instances"),
                size: (self.instance_capacity * std::mem::size_of::<RectInstance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if !instances.is_empty() {
            self.queue
                .write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(&instances));
        }

        // Shape and measure base text runs
        self.text_buffers.clear();
        let mut placements: Vec<(f32, f32, TextBounds, glyphon::Color)> =
            Vec::with_capacity(scene.texts.len());
        for item in &scene.texts {
            let (buf, left, top, bounds, color) =
                shape_text_run(&mut self.font_system, item, scale);
            placements.push((left, top, bounds, color));
            self.text_buffers.push(buf);
        }

        let text_areas: Vec<TextArea<'_>> = self
            .text_buffers
            .iter()
            .zip(placements.iter())
            .map(|(buffer, &(left, top, bounds, default_color))| TextArea {
                buffer,
                left,
                top,
                scale: 1.0,
                bounds,
                default_color,
                custom_glyphs: &[],
            })
            .collect();

        self.text_renderer.prepare(
            &self.device,
            &self.queue,
            &mut self.font_system,
            &mut self.atlas,
            &self.viewport,
            text_areas,
            &mut self.swash_cache,
        )?;

        // Shape and measure overlay text runs (tooltips / modal)
        self.overlay_text_buffers.clear();
        let mut overlay_placements: Vec<(f32, f32, TextBounds, glyphon::Color)> =
            Vec::with_capacity(scene.overlay_texts.len());
        if !scene.overlay_texts.is_empty() {
            for item in &scene.overlay_texts {
                let (buf, left, top, bounds, color) =
                    shape_text_run(&mut self.font_system, item, scale);
                overlay_placements.push((left, top, bounds, color));
                self.overlay_text_buffers.push(buf);
            }
            let overlay_areas: Vec<TextArea<'_>> = self
                .overlay_text_buffers
                .iter()
                .zip(overlay_placements.iter())
                .map(|(buffer, &(left, top, bounds, default_color))| TextArea {
                    buffer,
                    left,
                    top,
                    scale: 1.0,
                    bounds,
                    default_color,
                    custom_glyphs: &[],
                })
                .collect();

            self.overlay_text_renderer.prepare(
                &self.device,
                &self.queue,
                &mut self.font_system,
                &mut self.atlas,
                &self.viewport,
                overlay_areas,
                &mut self.swash_cache,
            )?;
        }

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ui_frame_encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui_main_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            if base_rect_count > 0 {
                pass.set_pipeline(&self.rect_pipeline);
                pass.set_bind_group(0, &self.uniform_bind_group, &[]);
                pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
                pass.draw(0..6, 0..(base_rect_count as u32));
            }

            if !scene.texts.is_empty() {
                self.text_renderer
                    .render(&self.atlas, &self.viewport, &mut pass)?;
            }

            if overlay_rect_count > 0 {
                pass.set_pipeline(&self.rect_pipeline);
                pass.set_bind_group(0, &self.uniform_bind_group, &[]);
                pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
                pass.draw(0..6, (base_rect_count as u32)..(total_rects as u32));
            }

            if !scene.overlay_texts.is_empty() {
                self.overlay_text_renderer
                    .render(&self.atlas, &self.viewport, &mut pass)?;
            }
        }

        self.queue.submit(Some(encoder.finish()));
        self.queue.present(frame);
        self.atlas.trim();

        Ok(start.elapsed().as_secs_f64() * 1000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::geometry::{Color, Rect};

    #[test]
    fn bundled_fonts_register_expected_families() {
        let fs = create_bundled_font_system();
        let families: Vec<String> = fs
            .db()
            .faces()
            .flat_map(|f| f.families.iter().map(|(name, _)| name.clone()))
            .collect();

        assert!(families.iter().any(|n| n == "Press Start 2P"));
        assert!(families.iter().any(|n| n == "Inter"));
        assert!(families.iter().any(|n| n == "JetBrains Mono"));
    }

    #[test]
    fn nowrap_text_truncates_with_ellipsis_without_wrapping() {
        let mut fs = create_bundled_font_system();
        let item = DrawText {
            rect: Rect::new(0.0, 0.0, 120.0, 24.0),
            clip: Rect::new(0.0, 0.0, 120.0, 24.0),
            text: String::from(
                "Very long diagnostic log line that must truncate cleanly with an ellipsis",
            ),
            font_size: 12.0,
            line_height: 16.0,
            color: Color::rgb(237, 237, 237),
            font: FontFamily::Mono,
            weight: FontWeight::Regular,
            align: TextAlign::Left,
            wrap: false,
            vertical_center: true,
        };

        let (buf, _, _, _, _) = shape_text_run(&mut fs, &item, 1.0);
        let runs: Vec<_> = buf.layout_runs().collect();
        assert_eq!(runs.len(), 1);
        assert!(runs[0].line_w <= 120.0 + 0.5);
        assert!(runs[0].text.ends_with("..."));
    }
}
