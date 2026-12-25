//! The full-screen passes of adjustment layer effects and layer styles
//! (ADR-028).

use crate::canvas_target::CANVAS_RENDER_FORMAT;
use crate::draw_list::{DrawList, LayerLook};
use animation_core::glam::Vec2;
use document::scene::{Effect, EffectKind, StyleKind};

const EFFECTS_WGSL: &str = include_str!("../../../assets/shaders/effects.wgsl");

/// Format of the textures effects work in: more precise than the canvas, so
/// several effects in a row show no banding.
const WORK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Number of floats in `Params` in `effects.wgsl`.
const PARAMS: usize = 16;
/// Blurs wider than this many pixels (standard deviation) run on a smaller
/// picture instead, so their cost doesn't grow with their size.
const MAX_SIGMA: f32 = 5.0;
/// Most times a picture is halved for a blur.
const MAX_LEVELS: u32 = 8;

/// The part of the render target the canvas covers, for effects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area {
    /// Texture coordinates of the first and last whole pixel centres.
    rect: [f32; 4],
    /// The canvas's pixels as a scissor rectangle.
    scissor: (u32, u32, u32, u32),
    /// Pixels per canvas unit.
    scale: f32,
}

impl Area {
    /// The area of a canvas `scale` pixels per unit large, covering
    /// `min..max` pixels of a target. `scissor` is every pixel it touches.
    pub fn new(
        (min, max): (Vec2, Vec2),
        size: (u32, u32),
        scissor: (u32, u32, u32, u32),
        scale: f32,
    ) -> Self {
        let size = Vec2::new(size.0 as f32, size.1 as f32);
        // Pixels the canvas only partly covers would spread their
        // half-transparent edge, so only whole ones count.
        let lo = min.ceil().clamp(Vec2::ZERO, size - 1.0) + 0.5;
        let hi = (max.floor().clamp(Vec2::ONE, size) - 0.5).max(lo);
        let (lo, hi) = (lo / size, hi / size);
        Self {
            rect: [lo.x, lo.y, hi.x, hi.y],
            scissor,
            scale,
        }
    }

    /// The same target, sampled everywhere.
    fn whole(self) -> Self {
        Self {
            rect: [0.0, 0.0, 1.0, 1.0],
            ..self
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
    /// Effects read one of the first two and write the other in turn; the
    /// third holds the shape of a layer with styles.
    work: [wgpu::TextureView; 3],
    copy: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    bright: wgpu::RenderPipeline,
    bloom: wgpu::RenderPipeline,
    shape: wgpu::RenderPipeline,
    style: wgpu::RenderPipeline,
    fade: wgpu::RenderPipeline,
    seed: wgpu::RenderPipeline,
    flood: wgpu::RenderPipeline,
    /// Two textures to blur in, made the first time something blurs. Each
    /// has a view per level, every level half the size of the one before.
    levels: Option<[Vec<wgpu::TextureView>; 2]>,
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
                texture(4),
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
            copy: pipeline("fs_copy", WORK_FORMAT),
            blur: pipeline("fs_blur", WORK_FORMAT),
            bright: pipeline("fs_bright", WORK_FORMAT),
            bloom: pipeline("fs_bloom", WORK_FORMAT),
            shape: pipeline("fs_shape", WORK_FORMAT),
            style: pipeline("fs_style", WORK_FORMAT),
            fade: pipeline("fs_fade", WORK_FORMAT),
            seed: pipeline("fs_seed", WORK_FORMAT),
            flood: pipeline("fs_flood", WORK_FORMAT),
            levels: None,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("effects"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            layout,
            work: [(); 3].map(|()| texture_levels(device, size, 1).remove(0)),
        }
    }

    /// Gets the textures ready to draw `list` on a target of `size`.
    pub fn prepare(&mut self, device: &wgpu::Device, size: (u32, u32), list: &DrawList) {
        if self.size != size {
            self.size = size;
            self.work = [(); 3].map(|()| texture_levels(device, size, 1).remove(0));
            self.levels = None;
        }
        let mut effects = list.adjustments.iter().flat_map(|a| &a.effects);
        if !list.looks.is_empty() || effects.any(|e| e.enabled && blurs(&e.kind)) {
            self.levels.get_or_insert_with(|| {
                let count = (size.0.min(size.1).ilog2() + 1).min(MAX_LEVELS);
                [(); 2].map(|()| texture_levels(device, size, count))
            });
        }
    }

    /// Draws `source` with `effects` applied, mixed in by `opacity` where the
    /// mask lets it, into `target`. The mask's kind is as in
    /// `composite.wgsl`.
    #[allow(clippy::too_many_arguments)]
    pub fn adjust(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        area: Area,
        effects: &[Effect],
        opacity: f32,
        (mask, mask_view): (usize, &wgpu::TextureView),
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
                EffectKind::GaussianBlur { radius } => {
                    let blurred = self.blurred(device, encoder, area, radius, current);
                    let params = params(area.whole(), &[]);
                    self.pass(device, encoder, &self.copy, params, [blurred, source], into);
                    current = into;
                    next = 1 - next;
                    continue;
                }
                EffectKind::Bloom {
                    threshold,
                    radius,
                    intensity,
                } => {
                    let values = params(area, &[threshold]);
                    self.pass(
                        device,
                        encoder,
                        &self.bright,
                        values,
                        [current, source],
                        into,
                    );
                    let glow = self.blurred(device, encoder, area, radius, into);
                    let values = params(area, &[intensity]);
                    self.pass(device, encoder, &self.bloom, values, [glow, current], into);
                    current = into;
                    next = 1 - next;
                    continue;
                }
            };
            self.pass(device, encoder, pipeline, params, [current, source], into);
            current = into;
            next = 1 - next;
        }
        let params = params(area, &[opacity, mask as f32]);
        // Outside the canvas the picture stays empty.
        let within = Some(area.scissor);
        let textures = [current, source, mask_view];
        self.pass_within(device, encoder, &self.mix, params, textures, target, within);
    }

    /// The layer in `textures[0]` with its styles and opacity applied, shown
    /// where its mask in `textures[1]` lets it (`mask` as in
    /// `composite.wgsl`).
    pub fn styled(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        area: Area,
        look: &LayerLook,
        textures: [&wgpu::TextureView; 2],
        mask: usize,
    ) -> &wgpu::TextureView {
        let shape = &self.work[2];
        let values = params(area, &[mask as f32]);
        self.pass(device, encoder, &self.shape, values, textures, shape);
        let (mut current, mut next) = (shape, 0);
        // From the layer itself outward: what goes over it, topmost last,
        // then what goes behind it.
        for order in 0..StyleKind::ALL.len() {
            let shown = look.styles.iter().filter(|s| s.enabled).map(|s| s.kind);
            let Some(kind) = shown.into_iter().find(|k| style_order(k) == order) else {
                continue;
            };
            let (values, size) = style_params(area, self.size, kind);
            let around = if let StyleKind::Stroke { size, .. } = kind {
                self.distances(device, encoder, area, size, shape)
            } else {
                self.blurred(device, encoder, area, size, shape)
            };
            let textures = [around, current];
            let into = &self.work[next];
            self.pass(device, encoder, &self.style, values, textures, into);
            (current, next) = (into, 1 - next);
        }
        // The edges the blur continued past the canvas are cut off again.
        let (values, within) = (params(area, &[look.opacity]), Some(area.scissor));
        let textures = [current, shape, shape];
        let into = &self.work[next];
        self.pass_within(device, encoder, &self.fade, values, textures, into, within);
        into
    }

    /// `source` blurred by `radius` canvas units, as a texture that may be
    /// smaller than the target. It is valid until the next blur.
    fn blurred<'a>(
        &'a self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        area: Area,
        radius: f32,
        source: &'a wgpu::TextureView,
    ) -> &'a wgpu::TextureView {
        let Some([a, b]) = &self.levels else {
            return source;
        };
        let (level, sigma) = blur_level(radius * area.scale * 0.5, a.len());
        // The first pass reads past the canvas as its edge pixels, which
        // fills the rest of the textures with them.
        let (mut from, mut read) = (source, area);
        for half in &a[1..=level] {
            let params = params(read, &[]);
            self.pass(device, encoder, &self.copy, params, [from, source], half);
            (from, read) = (half, area.whole());
        }
        let size = |n: u32| (n >> level).max(1) as f32;
        for (into, step) in [
            (&b[level], [1.0 / size(self.size.0), 0.0]),
            (&a[level], [0.0, 1.0 / size(self.size.1)]),
        ] {
            let params = params(read, &[step[0], step[1], sigma]);
            self.pass(device, encoder, &self.blur, params, [from, source], into);
            (from, read) = (into, area.whole());
        }
        from
    }

    /// For every pixel up to `reach` canvas units from `shape`, the way to
    /// the nearest pixel of it (a jump flood; see `fs_flood`). It is valid
    /// until the next blur.
    fn distances<'a>(
        &'a self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        area: Area,
        reach: f32,
        shape: &'a wgpu::TextureView,
    ) -> &'a wgpu::TextureView {
        let Some([a, b]) = &self.levels else {
            return shape;
        };
        let (mut from, mut into) = (&a[0], &b[0]);
        let values = params(area, &[]);
        self.pass(device, encoder, &self.seed, values, [shape, shape], from);
        // Halving steps reach every distance; one more step of a pixel
        // corrects most of the few pixels a jump flood gets wrong.
        let first = ((reach * area.scale).ceil().max(1.0) as u32).next_power_of_two();
        let steps = std::iter::successors(Some(first), |s| (*s > 1).then_some(s / 2));
        for step in steps.chain([1]) {
            let values = params(area, &[step as f32]);
            self.pass(device, encoder, &self.flood, values, [from, shape], into);
            (from, into) = (into, from);
        }
        from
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
        let [a, b] = textures;
        self.pass_within(device, encoder, pipeline, params, [a, b, b], target, None);
    }

    /// [`Self::pass`] drawing only inside `scissor`; the rest of `target`
    /// is cleared.
    #[allow(clippy::too_many_arguments)]
    fn pass_within(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        params: [f32; PARAMS],
        textures: [&wgpu::TextureView; 3],
        target: &wgpu::TextureView,
        scissor: Option<(u32, u32, u32, u32)>,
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
                view(4, textures[2]),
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
        if let Some((x, y, width, height)) = scissor {
            pass.set_scissor_rect(x, y, width, height);
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn blurs(kind: &EffectKind) -> bool {
    matches!(
        kind,
        EffectKind::GaussianBlur { .. } | EffectKind::Bloom { .. }
    )
}

/// When a style is added: over the layer first, then behind it.
fn style_order(kind: &StyleKind) -> usize {
    match kind {
        StyleKind::ColorOverlay { .. } => 0,
        StyleKind::InnerGlow { .. } => 1,
        StyleKind::InnerShadow { .. } => 2,
        StyleKind::Stroke { .. } => 3,
        StyleKind::OuterGlow { .. } => 4,
        StyleKind::DropShadow { .. } => 5,
    }
}

/// The `Params` of a style, and how much to blur the layer's shape for it.
fn style_params(area: Area, size: (u32, u32), style: StyleKind) -> ([f32; PARAMS], f32) {
    const BEHIND: f32 = 0.0;
    const INSIDE: f32 = 1.0;
    const OVER: f32 = 2.0;
    const OUTLINE: f32 = 3.0;
    let (kind, color, opacity, blur, spread, (angle, distance)) = match style {
        StyleKind::DropShadow {
            color,
            opacity,
            angle,
            distance,
            size,
            spread,
        } => (BEHIND, color, opacity, size, spread, (angle, distance)),
        StyleKind::InnerShadow {
            color,
            opacity,
            angle,
            distance,
            size,
            spread,
        } => (INSIDE, color, opacity, size, spread, (angle, distance)),
        StyleKind::OuterGlow {
            color,
            opacity,
            size,
            spread,
        } => (BEHIND, color, opacity, size, spread, (0.0, 0.0)),
        StyleKind::InnerGlow {
            color,
            opacity,
            size,
            spread,
        } => (INSIDE, color, opacity, size, spread, (0.0, 0.0)),
        StyleKind::ColorOverlay { color, opacity } => (OVER, color, opacity, 0.0, 0.0, (0.0, 0.0)),
        // Its width takes the place of the spread, in pixels.
        StyleKind::Stroke {
            color,
            opacity,
            size,
        } => (OUTLINE, color, opacity, 0.0, size * area.scale, (0.0, 0.0)),
    };
    // Away from the light; y points down.
    let (sin, cos) = angle.to_radians().sin_cos();
    let pixels = Vec2::new(-cos, sin) * distance * area.scale;
    let offset = pixels / Vec2::new(size.0 as f32, size.1 as f32);
    let values = [
        kind, opacity, spread, 0.0, color.r, color.g, color.b, 0.0, offset.x, offset.y,
    ];
    (params(area, &values), blur)
}

/// `Params` with `values` from `a` on, the rest zero.
fn params(area: Area, values: &[f32]) -> [f32; PARAMS] {
    let mut all = [0.0; PARAMS];
    all[..4].copy_from_slice(&area.rect);
    all[4..4 + values.len()].copy_from_slice(values);
    all
}

/// How many times to halve a picture before blurring it by `sigma` pixels,
/// with at most `levels` sizes to use, and the standard deviation left.
fn blur_level(sigma: f32, levels: usize) -> (usize, f32) {
    let left = |level: usize| {
        if level == 0 {
            return sigma;
        }
        // Halving and enlarging again blur a little themselves: together by
        // a variance of about a quarter pixel of the smallest picture.
        let smaller = sigma / (1u32 << level) as f32;
        (smaller * smaller - 0.25).max(0.0).sqrt()
    };
    let level = (0..levels)
        .find(|&l| left(l) <= MAX_SIGMA)
        .unwrap_or(levels - 1);
    (level, left(level))
}

/// A view of each of a new texture's `levels` sizes.
fn texture_levels(
    device: &wgpu::Device,
    (width, height): (u32, u32),
    levels: u32,
) -> Vec<wgpu::TextureView> {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("effects-work"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: WORK_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    (0..levels)
        .map(|level| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_blurs_run_on_smaller_pictures() {
        assert_eq!(blur_level(3.0, 8), (0, 3.0));
        let (level, sigma) = blur_level(40.0, 8);
        assert_eq!(level, 3);
        assert!(sigma > 4.9 && sigma <= MAX_SIGMA);
        // A tiny target has few sizes to use.
        assert_eq!(blur_level(40.0, 1), (0, 40.0));
    }
}
