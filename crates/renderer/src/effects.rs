//! The full-screen passes of adjustment layer effects (ADR-028).

use crate::canvas_target::CANVAS_RENDER_FORMAT;
use animation_core::glam::Vec2;
use document::scene::{Effect, EffectKind};

const EFFECTS_WGSL: &str = include_str!("../../../assets/shaders/effects.wgsl");

/// Format of the textures effects work in: more precise than the canvas, so
/// several effects in a row show no banding.
const WORK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Number of floats in `Params` in `effects.wgsl`.
const PARAMS: usize = 12;

/// The part of the render target the canvas covers, for effects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area {
    /// Texture coordinates of the first and last whole pixel centres.
    rect: [f32; 4],
}

impl Area {
    /// The area of a canvas covering `min..max` pixels of a target.
    pub fn new(min: Vec2, max: Vec2, size: (u32, u32)) -> Self {
        let size = Vec2::new(size.0 as f32, size.1 as f32);
        // Pixels the canvas only partly covers would spread their
        // half-transparent edge, so only whole ones count.
        let lo = min.ceil().clamp(Vec2::ZERO, size - 1.0) + 0.5;
        let hi = (max.floor().clamp(Vec2::ONE, size) - 0.5).max(lo);
        let (lo, hi) = (lo / size, hi / size);
        Self {
            rect: [lo.x, lo.y, hi.x, hi.y],
        }
    }
}

/// Pipelines and textures for effects, made the first time one is drawn.
#[derive(Debug)]
pub(crate) struct Effects {
    size: (u32, u32),
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    color: wgpu::RenderPipeline,
    mix: wgpu::RenderPipeline,
    /// Effects read one and write the other in turn.
    work: [wgpu::TextureView; 2],
}

impl Effects {
    /// Creates the pipelines, and textures for a target of `size`.
    pub fn new(device: &wgpu::Device, size: (u32, u32)) -> Self {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("effects"),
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
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture(2),
                texture(3),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("effects"),
            source: wgpu::ShaderSource::Wgsl(EFFECTS_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("effects"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            size,
            color: pipeline("fs_color", WORK_FORMAT),
            mix: pipeline("fs_mix", CANVAS_RENDER_FORMAT),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("effects"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            layout,
            work: work_textures(device, size),
        }
    }

    /// Recreates the textures if the target's size changed.
    pub fn resize(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        if self.size != size {
            self.size = size;
            self.work = work_textures(device, size);
        }
    }

    /// Draws `source` with `effects` applied, mixed in by `opacity`, into
    /// `target`.
    #[allow(clippy::too_many_arguments)]
    pub fn adjust(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        area: Area,
        effects: &[Effect],
        opacity: f32,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        let mut current = source;
        let mut next = 0;
        for effect in effects.iter().filter(|e| e.enabled) {
            let into = &self.work[next];
            let color = |values: &[f32]| (&self.color, params(area, values));
            let (pipeline, params) = match effect.kind {
                EffectKind::BrightnessContrast {
                    brightness,
                    contrast,
                } => color(&[0.0, brightness, contrast]),
                EffectKind::HueSaturation {
                    hue,
                    saturation,
                    lightness,
                } => color(&[1.0, hue.to_radians(), saturation, lightness]),
                EffectKind::Tint { color: c, amount } => {
                    color(&[2.0, amount, 0.0, 0.0, c.r, c.g, c.b])
                }
                EffectKind::GaussianBlur { .. } | EffectKind::Bloom { .. } => continue,
            };
            self.pass(device, encoder, pipeline, params, [current, source], into);
            current = into;
            next = 1 - next;
        }
        let params = params(area, &[opacity]);
        self.pass(
            device,
            encoder,
            &self.mix,
            params,
            [current, source],
            target,
        );
    }

    /// Records one full-screen pass into `target`.
    fn pass(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        params: [f32; PARAMS],
        textures: [&wgpu::TextureView; 2],
        target: &wgpu::TextureView,
    ) {
        let bytes: Vec<u8> = params.iter().flat_map(|v| v.to_le_bytes()).collect();
        // Every pass of a frame needs its own values until the frame is
        // submitted, so each gets its own small buffer.
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("effects"),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        if let Ok(mut view) = buffer.slice(..).get_mapped_range_mut() {
            view.copy_from_slice(&bytes);
        }
        buffer.unmap();
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("effects"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                view(2, textures[0]),
                view(3, textures[1]),
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("effects"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// `Params` with `values` in `a` and `b`, the rest zero.
fn params(area: Area, values: &[f32]) -> [f32; PARAMS] {
    let mut all = [0.0; PARAMS];
    all[..4].copy_from_slice(&area.rect);
    all[4..4 + values.len()].copy_from_slice(values);
    all
}

fn work_textures(device: &wgpu::Device, (width, height): (u32, u32)) -> [wgpu::TextureView; 2] {
    [(); 2].map(|()| {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("effects-work"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: WORK_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default())
    })
}
