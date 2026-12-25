//! Drawing the canvas: workspace, drop shadow and outline, background, strokes.
//!
//! Strokes are drawn in groups: each run of Normal layers, and each layer
//! with another blend mode, is drawn into its own texture and composited
//! onto the canvas below it (`composite.wgsl`).

use crate::canvas_target::{
    CANVAS_DEPTH_FORMAT, CANVAS_RENDER_FORMAT, CANVAS_SAMPLE_COUNT, CanvasTarget,
};
use crate::draw_list::{Adjustment, DrawList, fill_color, fill_gradient, stroke_color};
use crate::effects::{Area, Effects};
use crate::mesh::MeshSource;
use crate::stroke_cache::{
    BrushTexture, DEFAULT_MAX_UNUSED_RENDERS, DecodedImage, ImageTexture, MeshId, StrokeCache,
    StrokeKey,
};
use crate::viewport::Viewport;
use animation_core::glam::{Affine2, Mat4, Quat, Vec2};
use animation_core::{AssetId, LayerId, Rgba, StrokeId};
use document::scene::{BlendMode, Transform2D};
use document::{MaskRole, RenderList};
use drawing::{Fill, Gradient, Image, PaintItem, Stroke};
use std::ops::Range;

const BACKGROUND_WGSL: &str = include_str!("../../../assets/shaders/background.wgsl");
const FRAME_WGSL: &str = include_str!("../../../assets/shaders/canvas_frame.wgsl");
const STROKE_WGSL: &str = include_str!("../../../assets/shaders/stroke.wgsl");
const COMPOSITE_WGSL: &str = include_str!("../../../assets/shaders/composite.wgsl");
const IMAGE_WGSL: &str = include_str!("../../../assets/shaders/image.wgsl");
const BRUSH_WGSL: &str = include_str!("../../../assets/shaders/brush.wgsl");

/// Byte size of `Background` in `background.wgsl`.
const BACKGROUND_UNIFORM_SIZE: u64 = 144;
/// Byte size of `Frame` in `canvas_frame.wgsl`.
const FRAME_UNIFORM_SIZE: u64 = 80;
/// Byte size of `Globals` in `stroke.wgsl`.
const STROKE_GLOBALS_SIZE: u64 = 64;
/// Byte size of `Draw` in `stroke.wgsl`.
const STROKE_DRAW_SIZE: u64 = 128;

/// Colours and sizes of the canvas chrome. Colours are linear RGBA; sizes are
/// logical points (scaled by the DPI factor when drawn).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasStyle {
    /// Workspace colour around the canvas.
    pub workspace: Rgba,
    /// Canvas outline colour.
    pub outline: Rgba,
    /// Canvas outline width.
    pub outline_width: f32,
    /// Drop shadow colour.
    pub shadow: Rgba,
    /// Drop shadow offset.
    pub shadow_offset: Vec2,
    /// Drop shadow blur radius.
    pub shadow_radius: f32,
    /// Checkerboard colours for transparent documents.
    pub checker: [Rgba; 2],
    /// Checkerboard cell size.
    pub checker_size: f32,
}

impl Default for CanvasStyle {
    fn default() -> Self {
        Self {
            workspace: Rgba::rgb(0.017, 0.017, 0.02),
            outline: Rgba::new(0.0, 0.0, 0.0, 0.85),
            outline_width: 1.0,
            shadow: Rgba::new(0.0, 0.0, 0.0, 0.5),
            shadow_offset: Vec2::new(0.0, 3.0),
            shadow_radius: 16.0,
            checker: [Rgba::rgb(0.8, 0.8, 0.8), Rgba::rgb(0.55, 0.55, 0.55)],
            checker_size: 8.0,
        }
    }
}

/// One stroke or fill to draw: which cached mesh, its colour and layer transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeDraw {
    /// The stroke or fill whose cached mesh is drawn. Entries with no cached
    /// mesh are skipped.
    pub id: MeshId,
    /// Straight-alpha linear colour (opacity already applied).
    pub color: Rgba,
    /// Blends `color` into a second colour (opacity already applied);
    /// `None` draws flat.
    pub gradient: Option<Gradient>,
    /// Layer-to-document transform.
    pub transform: Mat4,
    /// The layer drawn, if any; consecutive draws of one layer are
    /// composited together.
    pub layer: Option<LayerId>,
    /// How the draw's layer combines with what is below it.
    pub blend: BlendMode,
    /// The draw's part in a layer mask (ADR-027): `Mask` draws are not
    /// shown but hide the `Masked` draws right before them.
    pub mask: MaskRole,
    /// For a brushed stroke ([`MeshId::Brushed`]): its brush and grain
    /// settings. `None` for everything else.
    pub brush: Option<BrushDraw>,
}

/// The brush of a brushed stroke's draw (ADR-022).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushDraw {
    /// The library brush, whose tip and grain textures are cached.
    pub asset: AssetId,
    /// Layer units per grain pixel.
    pub grain_scale: f32,
    /// How strongly the grain thins the line, `0.0..=1.0` (0 when the brush
    /// has no grain).
    pub grain_strength: f32,
    /// Where this stroke's grain starts, as a fraction `0.0..1.0` of the
    /// grain picture (from [`grain_seed`]). Each stroke gets its own, so a
    /// stroke drawn over another fills the paper dips the first one left.
    pub grain_seed: f32,
}

/// A stroke's grain offset in `0.0..1.0`, from its stable ID, so the editor,
/// the preview and every export place its grain the same way.
pub(crate) fn grain_seed(stroke: StrokeId) -> f32 {
    let bits = stroke.as_uuid().as_u128();
    let mixed = (bits ^ (bits >> 64)) as u64;
    // The top 24 bits fit an f32 exactly.
    (mixed >> 40) as f32 / (1u64 << 24) as f32
}

/// Everything drawn on the canvas for one render.
#[derive(Clone, Copy, Debug)]
pub struct CanvasFrame<'a> {
    /// Canvas fill colour; `None` draws a transparency checkerboard.
    pub background: Option<Rgba>,
    /// Strokes and adjustments, bottom to top.
    pub strokes: &'a DrawList,
}

/// The layer-to-document transform as a matrix (scale, then rotate, then translate).
pub fn transform_matrix(transform: &Transform2D) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        transform.scale.extend(1.0),
        Quat::from_rotation_z(transform.rotation),
        transform.translation.extend(0.0),
    )
}

/// A 2D affine transform (e.g. [`document::RenderLayer::transform`]) as a
/// matrix.
pub fn affine_matrix(transform: &Affine2) -> Mat4 {
    let m = transform.matrix2;
    let t = transform.translation;
    Mat4::from_cols(
        m.x_axis.extend(0.0).extend(0.0),
        m.y_axis.extend(0.0).extend(0.0),
        animation_core::glam::Vec4::Z,
        t.extend(0.0).extend(1.0),
    )
}

/// What is drawn around the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chrome {
    /// Workspace, shadow, outline and checkerboard, as in the editor.
    Editor,
    /// Only the canvas content, on a transparent clear (export).
    Bare,
}

/// A pipeline with one uniform buffer at group 0.
#[derive(Debug)]
struct UniformPass {
    pipeline: wgpu::RenderPipeline,
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// Renders the canvas into an offscreen 4x MSAA texture.
#[derive(Debug)]
pub struct CanvasRenderer {
    target: CanvasTarget,
    background: UniformPass,
    frame: UniformPass,
    stroke_globals: UniformPass,
    draw_layout: wgpu::BindGroupLayout,
    draw_buffer: wgpu::Buffer,
    draw_bind_group: wgpu::BindGroup,
    /// Distance between per-stroke uniforms in `draw_buffer`.
    draw_stride: u64,
    /// How many per-stroke uniforms fit in `draw_buffer`.
    draw_capacity: u64,
    composite_layout: wgpu::BindGroupLayout,
    /// One pipeline per mode, indexed like [`BlendMode::ALL`].
    composite: Vec<wgpu::RenderPipeline>,
    /// Draws image quads with their texture (group 2).
    image_pipeline: wgpu::RenderPipeline,
    image_layout: wgpu::BindGroupLayout,
    image_sampler: wgpu::Sampler,
    /// Draws brushed strokes' stamps with their tip and grain (group 2).
    brush_pipeline: wgpu::RenderPipeline,
    brush_layout: wgpu::BindGroupLayout,
    /// Repeats, for the grain.
    grain_sampler: wgpu::Sampler,
    strokes: StrokeCache,
    /// Made the first time a frame has an adjustment layer.
    effects: Option<Effects>,
    /// Whether renders leave unused meshes in the cache (see
    /// [`Self::keep_unused_meshes`]).
    keep_unused: bool,
    /// Colours and sizes of the workspace, outline, shadow and checkerboard.
    pub style: CanvasStyle,
}

impl CanvasRenderer {
    /// Creates the pipelines and a 1x1 target; call [`Self::resize`] before rendering.
    pub fn new(device: &wgpu::Device) -> Self {
        let uniform_layout = |label, size, dynamic| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: dynamic,
                        min_binding_size: wgpu::BufferSize::new(size),
                    },
                    count: None,
                }],
            })
        };

        let background_layout = uniform_layout("canvas-background", BACKGROUND_UNIFORM_SIZE, false);
        let frame_layout = uniform_layout("canvas-frame", FRAME_UNIFORM_SIZE, false);
        let globals_layout = uniform_layout("stroke-globals", STROKE_GLOBALS_SIZE, false);
        let draw_layout = uniform_layout("stroke-draw", STROKE_DRAW_SIZE, true);

        let quad = |label, source, layout: &wgpu::BindGroupLayout| {
            create_pipeline(
                device,
                label,
                source,
                &[layout],
                &[],
                wgpu::PrimitiveTopology::TriangleStrip,
                None,
            )
        };
        let background_pipeline = quad("canvas-background", BACKGROUND_WGSL, &background_layout);
        let frame_pipeline = quad("canvas-frame", FRAME_WGSL, &frame_layout);
        let stroke_pipeline = create_pipeline(
            device,
            "stroke",
            STROKE_WGSL,
            &[&globals_layout, &draw_layout],
            &[Some(wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2],
            })],
            wgpu::PrimitiveTopology::TriangleList,
            Some(wgpu::CompareFunction::Less),
        );

        let image_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("image"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let image_pipeline = create_pipeline(
            device,
            "image",
            IMAGE_WGSL,
            &[&globals_layout, &draw_layout, &image_layout],
            &[Some(wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2],
            })],
            wgpu::PrimitiveTopology::TriangleList,
            Some(wgpu::CompareFunction::Less),
        );
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let brush_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("brush"),
            entries: &[
                texture_entry(0),
                sampler_entry(1),
                texture_entry(2),
                sampler_entry(3),
            ],
        });
        // Stamps of one stroke share its depth: LessEqual lets them build up.
        let brush_pipeline = create_pipeline(
            device,
            "brush",
            BRUSH_WGSL,
            &[&globals_layout, &draw_layout, &brush_layout],
            &[Some(wgpu::VertexBufferLayout {
                array_stride: 20,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![
                    0 => Float32x2,
                    1 => Float32x2,
                    2 => Float32
                ],
            })],
            wgpu::PrimitiveTopology::TriangleList,
            Some(wgpu::CompareFunction::LessEqual),
        );
        let grain_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("grain"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let image_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("image"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let composite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composite"),
            entries: &[0, 1, 2].map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }),
        });
        // Indexed by mask (none, normal, inverted) times mode.
        let composite = (0..3)
            .flat_map(|mask| (0..BlendMode::ALL.len()).map(move |mode| (mask, mode)))
            .map(|(mask, mode)| create_composite_pipeline(device, &composite_layout, mode, mask))
            .collect();

        let alignment = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(1);
        let draw_stride = STROKE_DRAW_SIZE.div_ceil(alignment) * alignment;
        let draw_capacity = 64;
        let (draw_buffer, draw_bind_group) =
            create_draw_buffer(device, &draw_layout, draw_stride, draw_capacity);

        Self {
            target: CanvasTarget::new(device, 1, 1),
            background: uniform_pass(
                device,
                "canvas-background",
                background_pipeline,
                &background_layout,
                BACKGROUND_UNIFORM_SIZE,
            ),
            frame: uniform_pass(
                device,
                "canvas-frame",
                frame_pipeline,
                &frame_layout,
                FRAME_UNIFORM_SIZE,
            ),
            stroke_globals: uniform_pass(
                device,
                "stroke-globals",
                stroke_pipeline,
                &globals_layout,
                STROKE_GLOBALS_SIZE,
            ),
            draw_layout,
            draw_buffer,
            draw_bind_group,
            draw_stride,
            draw_capacity,
            composite_layout,
            composite,
            image_pipeline,
            image_layout,
            image_sampler,
            brush_pipeline,
            brush_layout,
            grain_sampler,
            strokes: StrokeCache::new(),
            effects: None,
            keep_unused: false,
            style: CanvasStyle::default(),
        }
    }

    /// Resizes the render target to `width` x `height` physical pixels.
    /// Returns true if the texture was recreated, so views registered
    /// elsewhere (for example with egui) must be updated.
    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) -> bool {
        self.target.resize(device, width, height)
    }

    /// The render target.
    pub fn target(&self) -> &CanvasTarget {
        &self.target
    }

    /// The finished canvas, for display (see [`CanvasTarget::display_view`]).
    pub fn display_view(&self) -> &wgpu::TextureView {
        self.target.display_view()
    }

    /// The stroke mesh cache.
    pub fn stroke_cache(&self) -> &StrokeCache {
        &self.strokes
    }

    /// The stroke mesh cache, for uploading meshes and invalidating strokes.
    pub fn stroke_cache_mut(&mut self) -> &mut StrokeCache {
        &mut self.strokes
    }

    /// While `keep` is true, renders do not evict meshes that went unused
    /// for [`DEFAULT_MAX_UNUSED_RENDERS`]. Playback sets it: a loop longer
    /// than that would otherwise drop and rebuild every drawing each time
    /// round.
    pub fn keep_unused_meshes(&mut self, keep: bool) {
        self.keep_unused = keep;
    }

    /// Makes sure every stroke and fill in `list` has a cached mesh (calling
    /// `tessellate` / `tessellate_fill` for new or changed ones) and returns
    /// the draw list, bottom to top: per layer, its items in paint order
    /// (ADR-010).
    /// Colours get the brush/fill and layer opacity applied. Brushed strokes
    /// are drawn solid here, since the list carries no library; use
    /// [`crate::DrawListBuilder`] to draw them with their brush.
    pub fn prepare_render_list<M: MeshSource, F: MeshSource>(
        &mut self,
        device: &wgpu::Device,
        list: &RenderList<'_>,
        mut tessellate: impl FnMut(&Stroke) -> Option<M>,
        mut tessellate_fill: impl FnMut(&Fill) -> Option<F>,
    ) -> Vec<StrokeDraw> {
        let mut draws = Vec::new();
        for layer in &list.layers {
            let transform = affine_matrix(&layer.transform);
            for item in layer.drawing.paint_order() {
                let draw = match item {
                    PaintItem::Image(image) => {
                        self.strokes.ensure_image(device, image);
                        image_draw(
                            image,
                            layer.opacity,
                            transform,
                            layer.layer_id,
                            layer.blend,
                            layer.mask,
                        )
                    }
                    PaintItem::Fill(fill) => {
                        self.strokes
                            .ensure(device, fill.id, StrokeKey::of_fill(fill), || {
                                tessellate_fill(fill)
                            });
                        StrokeDraw {
                            id: fill.id.into(),
                            color: fill_color(fill, layer.opacity),
                            gradient: fill_gradient(fill, layer.opacity),
                            transform,
                            layer: Some(layer.layer_id),
                            blend: layer.blend,
                            mask: layer.mask,
                            brush: None,
                        }
                    }
                    PaintItem::Stroke(stroke) => {
                        self.strokes
                            .ensure(device, stroke.id, StrokeKey::of(stroke), || {
                                tessellate(stroke)
                            });
                        StrokeDraw {
                            id: stroke.id.into(),
                            color: stroke_color(stroke, layer.opacity),
                            gradient: None,
                            transform,
                            layer: Some(layer.layer_id),
                            blend: layer.blend,
                            mask: layer.mask,
                            brush: None,
                        }
                    }
                };
                draws.push(draw);
            }
        }
        draws
    }

    /// Records the canvas render into `encoder`. The result lands in
    /// [`Self::display_view`] once the encoder is submitted.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        viewport: &Viewport,
        frame: &CanvasFrame<'_>,
    ) {
        self.encode(device, queue, encoder, viewport, frame, Chrome::Editor);
    }

    /// Records a render of the bare canvas, for export and the preview
    /// window: no workspace, shadow or outline, a transparent clear, and no
    /// checkerboard (a `None` background stays transparent). `viewport`
    /// should map the canvas onto the whole target
    /// (see [`Viewport::filling`]).
    pub fn render_bare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        viewport: &Viewport,
        frame: &CanvasFrame<'_>,
    ) {
        self.encode(device, queue, encoder, viewport, frame, Chrome::Bare);
    }

    fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        viewport: &Viewport,
        frame: &CanvasFrame<'_>,
        chrome: Chrome,
    ) {
        self.strokes.tick();
        let (width, height) = self.target.size();
        let target_size = Vec2::new(width as f32, height as f32);
        // Physical pixels per logical point, from the actual target size so a
        // stale target still lines up with the viewport.
        let px_per_point = target_size / viewport.screen_size.max(Vec2::ONE);
        let scale = viewport.scale_factor;
        let (min, max) = viewport.canvas_screen_rect();
        let (rect_min, rect_max) = (min * px_per_point, max * px_per_point);
        let view_proj = viewport.view_projection().to_cols_array();
        let style = self.style;

        // Background.
        let mut u = Std140::default();
        u.floats(&view_proj);
        u.vec2(viewport.canvas_size);
        u.float(style.checker_size * scale);
        u.uint(u32::from(frame.background.is_none()));
        u.vec2(rect_min);
        u.vec2(Vec2::ZERO);
        u.color(frame.background.unwrap_or(Rgba::TRANSPARENT));
        u.color(style.checker[0]);
        u.color(style.checker[1]);
        queue.write_buffer(
            &self.background.buffer,
            0,
            &u.finish(BACKGROUND_UNIFORM_SIZE),
        );

        // Bounds outline and shadow.
        let shadow_radius = style.shadow_radius * scale;
        let shadow_offset = style.shadow_offset * scale;
        let mut u = Std140::default();
        u.vec2(rect_min);
        u.vec2(rect_max);
        u.vec2(target_size);
        u.float(
            shadow_radius + shadow_offset.abs().max_element() + style.outline_width * scale + 2.0,
        );
        u.float(style.outline_width * scale);
        u.color(style.shadow);
        u.color(style.outline);
        u.vec2(shadow_offset);
        u.float(shadow_radius);
        u.float(0.0);
        queue.write_buffer(&self.frame.buffer, 0, &u.finish(FRAME_UNIFORM_SIZE));

        // Strokes.
        let mut u = Std140::default();
        u.floats(&view_proj);
        queue.write_buffer(
            &self.stroke_globals.buffer,
            0,
            &u.finish(STROKE_GLOBALS_SIZE),
        );
        let draws = &frame.strokes.draws;
        self.write_draws(device, queue, draws);
        self.upload_textures(device, queue);
        self.upload_brushes(device, queue);

        let clear = match chrome {
            Chrome::Editor => wgpu::Color {
                r: f64::from(style.workspace.r),
                g: f64::from(style.workspace.g),
                b: f64::from(style.workspace.b),
                a: 1.0,
            },
            Chrome::Bare => wgpu::Color::TRANSPARENT,
        };
        // Strokes are clipped to the canvas.
        let scissor = scissor(rect_min, rect_max, (width, height));
        let steps = match scissor {
            Some(_) => steps(frame.strokes),
            None => Vec::new(),
        };
        let adjusted = steps.iter().any(|s| matches!(s, Step::Adjust(..)));
        let size = (width, height);
        if adjusted || !frame.strokes.looks.is_empty() {
            self.effects
                .get_or_insert_with(|| Effects::new(device, size))
                .prepare(device, size, frame.strokes);
        }
        let area = scissor.map(|s| {
            let scale = (rect_max.x - rect_min.x) / viewport.canvas_size.x.max(1.0);
            Area::new((rect_min, rect_max), size, s, scale)
        });
        // Effects must not reach the workspace and checkerboard, which are
        // not part of the picture: the artwork is then composited on its
        // own and goes over them last.
        let apart = adjusted && chrome == Chrome::Editor;
        // Each step composites from one canvas texture into the other;
        // start where the last one lands in the resolved texture.
        let canvases = [
            self.target.resolve_view().clone(),
            self.target.scratch_view().clone(),
        ];
        let mut current = (steps.len() + usize::from(apart)) % 2;

        let has_background = frame.background.is_some();
        if apart {
            let into = &canvases[current];
            self.draw_base(
                encoder,
                into,
                wgpu::Color::TRANSPARENT,
                false,
                has_background,
            );
        } else {
            let editor = chrome == Chrome::Editor;
            let into = &canvases[current];
            self.draw_base(encoder, into, clear, editor, editor || has_background);
        }

        for step in steps {
            let (Step::Group(Group { mask, .. }) | Step::Adjust(_, mask)) = &step;
            if let Some((_, mask)) = mask {
                let mut pass = self.begin_msaa_pass(
                    encoder,
                    self.target.mask_view(),
                    wgpu::Color::TRANSPARENT,
                );
                if let Some((sx, sy, sw, sh)) = scissor {
                    pass.set_scissor_rect(sx, sy, sw, sh);
                }
                self.draw_range(&mut pass, draws, mask.clone());
            }
            let mut mask = match mask {
                None => 0,
                Some((false, _)) => 1,
                Some((true, _)) => 2,
            };
            let group = match step {
                Step::Group(group) => group,
                Step::Adjust(adjustment, _) => {
                    if let (Some(effects), Some(area)) = (&self.effects, area) {
                        effects.adjust(
                            device,
                            encoder,
                            area,
                            &adjustment.effects,
                            adjustment.opacity,
                            (mask, self.target.mask_view()),
                            &canvases[current],
                            &canvases[1 - current],
                        );
                    }
                    current = 1 - current;
                    continue;
                }
            };
            let mut pass =
                self.begin_msaa_pass(encoder, self.target.layer_view(), wgpu::Color::TRANSPARENT);
            if let Some((sx, sy, sw, sh)) = scissor {
                pass.set_scissor_rect(sx, sy, sw, sh);
            }
            self.draw_range(&mut pass, draws, group.range.clone());
            drop(pass);

            let mut layer = self.target.layer_view();
            if let (Some(look), Some(effects), Some(area)) = (
                frame.strokes.look(draws[group.range.start].layer),
                &self.effects,
                area,
            ) {
                // Styles follow the masked shape, so the mask goes first.
                let textures = [layer, self.target.mask_view()];
                layer = effects.styled(device, encoder, area, look, textures, mask);
                mask = 0;
            }
            self.draw_composite(
                device,
                encoder,
                &self.composite[mask * BlendMode::ALL.len() + blend_index(group.blend)],
                [&canvases[current], layer, self.target.mask_view()],
                &canvases[1 - current],
            );
            current = 1 - current;
        }
        if apart {
            // The mask texture is free again: use it for the workspace.
            let base = self.target.mask_view();
            self.draw_base(encoder, base, clear, true, !has_background);
            self.draw_composite(
                device,
                encoder,
                &self.composite[blend_index(BlendMode::Normal)],
                [base, &canvases[current], self.target.layer_view()],
                &canvases[1 - current],
            );
        }
        if !self.keep_unused {
            self.strokes.evict_unused(DEFAULT_MAX_UNUSED_RENDERS);
        }
    }

    /// Clears `into` to `clear` and draws the canvas's shadow and outline
    /// (`frame`) and its background colour or checkerboard (`background`).
    fn draw_base(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        into: &wgpu::TextureView,
        clear: wgpu::Color,
        frame: bool,
        background: bool,
    ) {
        let mut pass = self.begin_msaa_pass(encoder, into, clear);
        for (draw, quad) in [(frame, &self.frame), (background, &self.background)] {
            if draw {
                pass.set_pipeline(&quad.pipeline);
                pass.set_bind_group(0, &quad.bind_group, &[]);
                pass.draw(0..4, 0..1);
            }
        }
    }

    /// Composites a layer over a backdrop into `target`. `textures` are the
    /// backdrop, the layer and its mask.
    fn draw_composite(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        textures: [&wgpu::TextureView; 3],
        target: &wgpu::TextureView,
    ) {
        let mut binding = 0..;
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite"),
            layout: &self.composite_layout,
            entries: &textures.map(|view| wgpu::BindGroupEntry {
                binding: binding.next().unwrap_or_default(),
                resource: wgpu::BindingResource::TextureView(view),
            }),
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("composite"),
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

    /// Draws `strokes[range]` into `pass`.
    fn draw_range(
        &mut self,
        pass: &mut wgpu::RenderPass<'_>,
        strokes: &[StrokeDraw],
        range: Range<usize>,
    ) {
        pass.set_pipeline(&self.stroke_globals.pipeline);
        pass.set_bind_group(0, &self.stroke_globals.bind_group, &[]);
        let mut drawing = Kind::Mesh;
        for (slot, draw) in (range.start as u64..).zip(&strokes[range]) {
            let kind = match draw.id {
                MeshId::Image(_) => Kind::Image,
                MeshId::Brushed(_) => Kind::Brush,
                MeshId::Stroke(_) | MeshId::Fill(_) => Kind::Mesh,
            };
            let texture = match kind {
                Kind::Image => self.strokes.texture(draw.id),
                Kind::Brush => match draw.brush {
                    Some(brush) => self.strokes.brush_texture(brush.asset),
                    None => None,
                },
                Kind::Mesh => None,
            };
            if kind != Kind::Mesh {
                let Some(texture) = texture else {
                    continue;
                };
                pass.set_bind_group(2, texture, &[]);
            }
            if kind != drawing {
                drawing = kind;
                pass.set_pipeline(match kind {
                    Kind::Mesh => &self.stroke_globals.pipeline,
                    Kind::Image => &self.image_pipeline,
                    Kind::Brush => &self.brush_pipeline,
                });
                pass.set_bind_group(0, &self.stroke_globals.bind_group, &[]);
            }
            let Some(mesh) = self.strokes.get(draw.id) else {
                continue;
            };
            let Some((vertices, indices)) = &mesh.buffers else {
                continue;
            };
            let Ok(offset) = u32::try_from(slot * self.draw_stride) else {
                break;
            };
            pass.set_bind_group(1, &self.draw_bind_group, &[offset]);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.index_count, 0, 0..1);
        }
    }

    /// Starts a pass into the MSAA target (cleared to `clear`, depth cleared)
    /// that resolves into `resolve`.
    fn begin_msaa_pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        resolve: &wgpu::TextureView,
        clear: wgpu::Color,
    ) -> wgpu::RenderPass<'e> {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("canvas"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: self.target.msaa_view(),
                resolve_target: Some(resolve),
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: self.target.depth_view(),
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        })
    }

    /// Uploads the textures of images decoded since the last render.
    fn upload_textures(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let (layout, sampler) = (&self.image_layout, &self.image_sampler);
        for slot in self.strokes.pending_textures() {
            let ImageTexture::Pending(decoded) = std::mem::replace(slot, ImageTexture::Failed)
            else {
                continue;
            };
            let Some(view) =
                upload_texture(device, queue, &decoded, wgpu::TextureFormat::Rgba8UnormSrgb)
            else {
                continue;
            };
            *slot = ImageTexture::Ready(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("image"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            }));
        }
    }

    /// Uploads the tip and grain textures of brushes decoded since the last
    /// render. They hold coverage, not colour, so they are not sRGB.
    fn upload_brushes(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let (layout, tip_sampler, grain_sampler) =
            (&self.brush_layout, &self.image_sampler, &self.grain_sampler);
        for slot in self.strokes.pending_brushes() {
            let BrushTexture::Pending(decoded) = std::mem::replace(slot, BrushTexture::Failed)
            else {
                continue;
            };
            let format = wgpu::TextureFormat::Rgba8Unorm;
            let Some(tip) = upload_texture(device, queue, &decoded.tip, format) else {
                continue;
            };
            let grain = match &decoded.grain {
                Some(grain) => match upload_texture(device, queue, grain, format) {
                    Some(view) => view,
                    None => continue,
                },
                None => tip.clone(),
            };
            *slot = BrushTexture::Ready(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("brush"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&tip),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(tip_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&grain),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(grain_sampler),
                    },
                ],
            }));
        }
    }

    /// Uploads the per-stroke uniforms, growing the buffer if needed.
    fn write_draws(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, draws: &[StrokeDraw]) {
        if draws.is_empty() {
            return;
        }
        let count = draws.len() as u64;
        if count > self.draw_capacity {
            self.draw_capacity = count.next_power_of_two();
            let (buffer, bind_group) = create_draw_buffer(
                device,
                &self.draw_layout,
                self.draw_stride,
                self.draw_capacity,
            );
            self.draw_buffer = buffer;
            self.draw_bind_group = bind_group;
        }
        let stride = usize::try_from(self.draw_stride).unwrap_or(256);
        let mut bytes = vec![0u8; stride * draws.len()];
        let count = draws.len() as f32;
        for (i, (chunk, draw)) in bytes.chunks_exact_mut(stride).zip(draws).enumerate() {
            let mut u = Std140::default();
            u.floats(&draw.transform.to_cols_array());
            u.color(draw.color);
            match draw.gradient {
                Some(g) => {
                    u.color(g.end_color);
                    u.vec2(g.start);
                    u.vec2(g.end);
                }
                None => {
                    u.color(draw.color);
                    u.floats(&[0.0; 4]);
                }
            }
            // Later strokes are nearer, so they pass the depth test over
            // earlier ones; a stroke's own overlapping triangles don't.
            u.float(stroke_depth(i, count));
            match draw.brush {
                Some(b) => u.floats(&[b.grain_scale, b.grain_strength, b.grain_seed]),
                None => u.floats(&[1.0, 0.0, 0.0]),
            }
            let data = u.finish(STROKE_DRAW_SIZE);
            chunk[..data.len()].copy_from_slice(&data);
        }
        queue.write_buffer(&self.draw_buffer, 0, &bytes);
    }
}

/// The draw of an image on a layer: its quad, with image and layer opacity
/// in the colour's alpha.
pub(crate) fn image_draw(
    image: &Image,
    layer_opacity: f32,
    transform: Mat4,
    layer: LayerId,
    blend: BlendMode,
    mask: MaskRole,
) -> StrokeDraw {
    StrokeDraw {
        id: image.id.into(),
        color: Rgba::WHITE.with_opacity(image.opacity * layer_opacity),
        gradient: None,
        transform,
        layer: Some(layer),
        blend,
        mask,
        brush: None,
    }
}

/// Which pipeline a draw uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Stroke and fill meshes.
    Mesh,
    /// Imported pictures.
    Image,
    /// Brushed strokes' stamps.
    Brush,
}

/// Uploads decoded RGBA8 mip levels as a `format` texture and returns its
/// view, or `None` if there are no levels.
fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    decoded: &DecodedImage,
    format: wgpu::TextureFormat,
) -> Option<wgpu::TextureView> {
    let &(width, height, _) = decoded.levels.first()?;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("image"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: decoded.levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, (w, h, pixels)) in decoded.levels.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(*h),
            },
            wgpu::Extent3d {
                width: *w,
                height: *h,
                depth_or_array_layers: 1,
            },
        );
    }
    Some(texture.create_view(&wgpu::TextureViewDescriptor::default()))
}

/// Whether a mask is inverted, and its draws (possibly none: an empty mask).
type Mask = (bool, Range<usize>);

/// Draws composited onto the canvas in one go.
#[derive(Clone, Debug, PartialEq)]
struct Group {
    /// The draws shown.
    range: Range<usize>,
    blend: BlendMode,
    /// The mask of masked draws.
    mask: Option<Mask>,
}

/// One change to the canvas below it.
#[derive(Clone, Debug, PartialEq)]
enum Step<'a> {
    Group(Group),
    /// An adjustment and its mask.
    Adjust(&'a Adjustment, Option<Mask>),
}

/// The groups of `list`'s draws with its adjustments between them.
fn steps(list: &DrawList) -> Vec<Step<'_>> {
    let mut steps = Vec::new();
    let mut start = 0;
    let mut add_groups = |steps: &mut Vec<Step<'_>>, end: usize| {
        let shift = |r: Range<usize>| r.start + start..r.end + start;
        steps.extend(
            blend_groups(&list.draws[start..end], |l| list.look(l).is_some())
                .into_iter()
                .map(|g| {
                    Step::Group(Group {
                        range: shift(g.range),
                        blend: g.blend,
                        mask: g.mask.map(|(inverted, m)| (inverted, shift(m))),
                    })
                }),
        );
        start = end;
    };
    for (i, adjustment) in list.adjustments.iter().enumerate() {
        let at = adjustment.at;
        add_groups(&mut steps, at);
        let mask = if let MaskRole::Masked { inverted } = adjustment.mask {
            // The draws up to the next adjustment; `add_groups` drops them.
            let next = list
                .adjustments
                .get(i + 1)
                .map_or(list.draws.len(), |a| a.at);
            let above = list.draws[at..next].iter();
            let count = above.take_while(|d| d.mask == MaskRole::Mask).count();
            Some((inverted, at..at + count))
        } else {
            None
        };
        steps.push(Step::Adjust(adjustment, mask));
    }
    add_groups(&mut steps, list.draws.len());
    steps
}

/// Splits draws into groups composited one at a time: a run of Normal draws
/// is one group (source-over is associative, so they can share a texture);
/// a layer with another mode, a mask or styles is its own group. `Mask`
/// draws join the masked group right before them; any other is dropped.
fn blend_groups(draws: &[StrokeDraw], styled: impl Fn(Option<LayerId>) -> bool) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for (i, draw) in draws.iter().enumerate() {
        let last = groups.last_mut();
        match (draw.mask, last) {
            (
                MaskRole::Mask,
                Some(Group {
                    mask: Some((_, mask)),
                    ..
                }),
            ) => {
                if mask.start == mask.end {
                    *mask = i..i;
                }
                mask.end = i + 1;
            }
            (MaskRole::Mask, _) => {}
            (MaskRole::Masked { inverted }, Some(g))
                if g.mask
                    .as_ref()
                    .is_some_and(|(inv, m)| *inv == inverted && m.is_empty())
                    && g.blend == draw.blend
                    && draws[i - 1].layer == draw.layer =>
            {
                g.range.end = i + 1;
            }
            (MaskRole::None, Some(g))
                if g.mask.is_none()
                    && g.blend == draw.blend
                    && (draws[i - 1].layer == draw.layer
                        || draw.blend == BlendMode::Normal
                            && !styled(draw.layer)
                            && !styled(draws[i - 1].layer)) =>
            {
                g.range.end = i + 1;
            }
            (role, _) => groups.push(Group {
                range: i..i + 1,
                blend: draw.blend,
                mask: match role {
                    MaskRole::Masked { inverted } => Some((inverted, i..i)),
                    _ => None,
                },
            }),
        }
    }
    groups
}

/// Position of `blend` in [`BlendMode::ALL`].
fn blend_index(blend: BlendMode) -> usize {
    BlendMode::ALL
        .iter()
        .position(|&b| b == blend)
        .unwrap_or_default()
}

/// Depth of the `index`-th of `count` strokes: from just under 1 (first,
/// furthest) down towards 0 (last, nearest).
fn stroke_depth(index: usize, count: f32) -> f32 {
    1.0 - (index as f32 + 1.0) / (count + 1.0)
}

/// Integer scissor rectangle covering `min..max`, clipped to the target.
fn scissor(min: Vec2, max: Vec2, (width, height): (u32, u32)) -> Option<(u32, u32, u32, u32)> {
    let limit = Vec2::new(width as f32, height as f32);
    let lo = min.floor().clamp(Vec2::ZERO, limit);
    let hi = max.ceil().clamp(Vec2::ZERO, limit);
    if !(lo.is_finite() && hi.is_finite()) || hi.x <= lo.x || hi.y <= lo.y {
        return None;
    }
    // Values are clamped to the target size, so the casts are exact.
    Some((
        lo.x as u32,
        lo.y as u32,
        (hi.x - lo.x) as u32,
        (hi.y - lo.y) as u32,
    ))
}

fn create_pipeline(
    device: &wgpu::Device,
    label: &str,
    source: &str,
    layouts: &[&wgpu::BindGroupLayout],
    buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
    topology: wgpu::PrimitiveTopology,
    depth_test: Option<wgpu::CompareFunction>,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layouts: Vec<Option<&wgpu::BindGroupLayout>> = layouts.iter().copied().map(Some).collect();
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &layouts,
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers,
        },
        primitive: wgpu::PrimitiveState {
            topology,
            ..Default::default()
        },
        // Strokes test and write depth; the quads ignore it.
        depth_stencil: Some(wgpu::DepthStencilState {
            format: CANVAS_DEPTH_FORMAT,
            depth_write_enabled: Some(depth_test.is_some()),
            depth_compare: Some(depth_test.unwrap_or(wgpu::CompareFunction::Always)),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: CANVAS_SAMPLE_COUNT,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: CANVAS_RENDER_FORMAT,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_composite_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    mode: usize,
    mask: usize,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("composite"),
        source: wgpu::ShaderSource::Wgsl(COMPOSITE_WGSL.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("composite"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    let constants = [("MODE", mode as f64), ("MASK", mask as f64)];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("composite"),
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
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            },
            targets: &[Some(wgpu::ColorTargetState {
                format: CANVAS_RENDER_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn uniform_pass(
    device: &wgpu::Device,
    label: &str,
    pipeline: wgpu::RenderPipeline,
    layout: &wgpu::BindGroupLayout,
    size: u64,
) -> UniformPass {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    });
    UniformPass {
        pipeline,
        buffer,
        bind_group,
    }
}

fn create_draw_buffer(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    stride: u64,
    capacity: u64,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("stroke-draws"),
        size: stride * capacity,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("stroke-draws"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: wgpu::BufferSize::new(STROKE_DRAW_SIZE),
            }),
        }],
    });
    (buffer, bind_group)
}

/// Packs uniform data. Callers lay fields out in WGSL order with explicit
/// padding; `finish` checks the total against the shader struct size.
#[derive(Default)]
struct Std140(Vec<u8>);

impl Std140 {
    fn float(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn uint(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn floats(&mut self, values: &[f32]) {
        values.iter().for_each(|&v| self.float(v));
    }

    fn vec2(&mut self, v: Vec2) {
        self.floats(&[v.x, v.y]);
    }

    fn color(&mut self, c: Rgba) {
        self.floats(&c.to_array());
    }

    fn finish(self, expected: u64) -> Vec<u8> {
        debug_assert_eq!(self.0.len() as u64, expected, "uniform layout mismatch");
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grain_seed_is_stable_and_differs_between_strokes() {
        let ids: Vec<StrokeId> = (0..32).map(|_| StrokeId::new()).collect();
        let seeds: Vec<f32> = ids.iter().map(|&id| grain_seed(id)).collect();
        for (&id, &seed) in ids.iter().zip(&seeds) {
            assert!((0.0..1.0).contains(&seed));
            assert_eq!(grain_seed(id), seed);
        }
        let mut distinct = seeds.clone();
        distinct.sort_by(f32::total_cmp);
        distinct.dedup();
        assert!(distinct.len() > 28, "seeds should spread out: {seeds:?}");
    }

    #[test]
    fn normal_runs_merge_and_other_modes_split_by_layer() {
        let (a, b) = (LayerId::new(), LayerId::new());
        let masked = |layer, blend, mask| StrokeDraw {
            id: crate::MeshId::from(document::animation_core::StrokeId::new()),
            color: Rgba::WHITE,
            gradient: None,
            transform: Mat4::IDENTITY,
            layer: Some(layer),
            blend,
            mask,
            brush: None,
        };
        let draw = |layer, blend| masked(layer, blend, MaskRole::None);
        let group = |range, blend| Group {
            range,
            blend,
            mask: None,
        };
        let n = BlendMode::Normal;
        let draws = [draw(a, n), draw(b, n), draw(b, n)];
        assert_eq!(blend_groups(&draws, |_| false), [group(0..3, n)]);
        // A layer with styles is on its own.
        assert_eq!(
            blend_groups(&draws, |l| l == Some(b)),
            [group(0..1, n), group(1..3, n)]
        );
        let m = BlendMode::Multiply;
        let draws = [draw(a, m), draw(a, m), draw(b, m), draw(b, n), draw(a, n)];
        assert_eq!(
            blend_groups(&draws, |_| false),
            [group(0..2, m), group(2..3, m), group(3..5, n)]
        );
        assert_eq!(blend_groups(&[], |_| false), []);

        // A masked layer is its own group and takes the mask draws after it.
        let (c, k) = (LayerId::new(), LayerId::new());
        let hidden = MaskRole::Masked { inverted: true };
        let draws = [
            draw(a, n),
            masked(b, n, hidden),
            masked(b, n, hidden),
            masked(k, n, MaskRole::Mask),
            masked(k, n, MaskRole::Mask),
            masked(c, n, MaskRole::Masked { inverted: false }),
            draw(a, n),
            // A mask with nothing to hide is dropped.
            masked(k, n, MaskRole::Mask),
        ];
        assert_eq!(
            blend_groups(&draws, |_| false),
            [
                group(0..1, n),
                Group {
                    range: 1..3,
                    blend: n,
                    mask: Some((true, 3..5)),
                },
                Group {
                    range: 5..6,
                    blend: n,
                    mask: Some((false, 5..5)),
                },
                group(6..7, n),
            ]
        );
    }

    #[test]
    fn scissor_clips_to_target() {
        assert_eq!(
            scissor(Vec2::new(-5.0, 10.2), Vec2::new(50.5, 300.0), (100, 200)),
            Some((0, 10, 51, 190))
        );
        assert_eq!(
            scissor(Vec2::new(150.0, 0.0), Vec2::new(160.0, 10.0), (100, 200)),
            None
        );
    }

    #[test]
    fn affine_matrix_matches_affine2() {
        let a =
            Affine2::from_scale_angle_translation(Vec2::new(2.0, 0.5), 0.7, Vec2::new(3.0, 1.0));
        let p = Vec2::new(3.0, 8.0);
        let m = affine_matrix(&a).transform_point3(p.extend(0.0));
        assert!((Vec2::new(m.x, m.y) - a.transform_point2(p)).length() < 1e-4);
        let t = Transform2D {
            translation: Vec2::new(10.0, -4.0),
            rotation: 0.7,
            scale: Vec2::new(2.0, 0.5),
        };
        let both = affine_matrix(&t.to_affine()) - transform_matrix(&t);
        assert!(both.abs_diff_eq(Mat4::ZERO, 1e-5));
    }

    #[test]
    fn transform_matrix_matches_transform2d() {
        let t = Transform2D {
            translation: Vec2::new(10.0, -4.0),
            rotation: 0.7,
            scale: Vec2::new(2.0, 0.5),
        };
        let p = Vec2::new(3.0, 8.0);
        let m = transform_matrix(&t).transform_point3(p.extend(0.0));
        let expected = t.apply(p);
        assert!((Vec2::new(m.x, m.y) - expected).length() < 1e-4);
    }
}
