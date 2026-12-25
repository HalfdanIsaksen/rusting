//! Building the list of meshes to draw for a frame.
//!
//! The editor canvas and export both use [`DrawListBuilder`], so a frame
//! exports exactly as it looks on screen: the same tessellation, the same
//! colour and opacity rules, the same bottom-to-top order.
//!
//! A brushed stroke (ADR-022) is drawn with its library brush when the
//! builder knows the document's library ([`DrawListBuilder::with_assets`]);
//! without it, or if the brush is missing, it is drawn solid.

use crate::canvas::{BrushDraw, StrokeDraw, affine_matrix};
use crate::stroke_cache::{StrokeCache, StrokeKey};
use animation_core::glam::Mat4;
use animation_core::{AssetId, LayerId, Rgba};
use document::scene::{BlendMode, Effect, LayerStyle};
use document::{Asset, MaskRole, RenderList, Styled};
use drawing::{BrushData, Fill, Gradient, Image, PaintItem, Stroke, tessellate, tessellate_fill};
use std::collections::BTreeMap;

/// Draw colour of a stroke on a layer: its colour with brush and layer
/// opacity applied.
pub fn stroke_color(stroke: &Stroke, layer_opacity: f32) -> Rgba {
    stroke
        .style
        .color
        .with_opacity(stroke.style.opacity * layer_opacity)
}

/// Draw colour of a fill on a layer: its colour with fill and layer opacity
/// applied.
pub fn fill_color(fill: &Fill, layer_opacity: f32) -> Rgba {
    fill.color.with_opacity(fill.opacity * layer_opacity)
}

/// Draw gradient of a fill on a layer: its gradient with fill and layer
/// opacity applied to the end colour.
pub fn fill_gradient(fill: &Fill, layer_opacity: f32) -> Option<Gradient> {
    fill.gradient.map(|g| Gradient {
        end_color: g.end_color.with_opacity(fill.opacity * layer_opacity),
        ..g
    })
}

/// Everything drawn for one frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrawList {
    /// The meshes, bottom to top.
    pub draws: Vec<StrokeDraw>,
    /// The adjustment layers, bottom to top (ADR-028).
    pub adjustments: Vec<Adjustment>,
    /// The layers with styles.
    pub looks: Vec<LayerLook>,
}

impl DrawList {
    /// The styles of `layer`, if it has any that show.
    pub fn look(&self, layer: Option<LayerId>) -> Option<&LayerLook> {
        let layer = layer?;
        self.looks.iter().find(|l| l.layer == layer)
    }
}

/// A layer's styles (ADR-028). Its draws leave out the layer opacity.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerLook {
    /// The layer.
    pub layer: LayerId,
    /// Layer opacity, for the layer and its styles together.
    pub opacity: f32,
    /// The styles, including switched-off ones.
    pub styles: Vec<LayerStyle>,
}

impl From<Vec<StrokeDraw>> for DrawList {
    fn from(draws: Vec<StrokeDraw>) -> Self {
        Self {
            draws,
            ..Self::default()
        }
    }
}

/// An adjustment layer's effects, changing everything drawn before it.
#[derive(Clone, Debug, PartialEq)]
pub struct Adjustment {
    /// How many of [`DrawList::draws`] are below it.
    pub at: usize,
    /// How much of the effects shows, `0.0..=1.0`.
    pub opacity: f32,
    /// The effects, first to last.
    pub effects: Vec<Effect>,
    /// `Masked` if the `Mask` draws right after `at` limit where the effects
    /// show (ADR-027).
    pub mask: MaskRole,
}

/// Collects [`StrokeDraw`]s bottom to top, tessellating and caching each
/// stroke's or fill's mesh the first time it (or a changed version) is added.
pub struct DrawListBuilder<'a> {
    device: &'a wgpu::Device,
    cache: &'a mut StrokeCache,
    list: DrawList,
    layer: Option<LayerId>,
    blend: BlendMode,
    mask: MaskRole,
    tint: Option<Rgba>,
    assets: Option<&'a BTreeMap<AssetId, Asset>>,
    /// Brushes not (yet) in the library, e.g. a built-in brush whose first
    /// stroke is being drawn.
    extra_brushes: Vec<(AssetId, &'a BrushData)>,
}

impl<'a> DrawListBuilder<'a> {
    /// A builder caching meshes in `cache`.
    pub fn new(device: &'a wgpu::Device, cache: &'a mut StrokeCache) -> Self {
        Self {
            device,
            cache,
            list: DrawList::default(),
            layer: None,
            blend: BlendMode::Normal,
            mask: MaskRole::None,
            tint: None,
            assets: None,
            extra_brushes: Vec::new(),
        }
    }

    /// Also knows brush `data` as `id`, for strokes whose brush is not in
    /// the library yet.
    pub fn with_brush(mut self, id: AssetId, data: &'a BrushData) -> Self {
        self.extra_brushes.push((id, data));
        self
    }

    /// Looks up the brushes of brushed strokes in `assets`, the document's
    /// library.
    pub fn with_assets(mut self, assets: &'a BTreeMap<AssetId, Asset>) -> Self {
        self.assets = Some(assets);
        self
    }

    /// Strokes and fills added from now on belong to `layer`, blend with
    /// `blend` and play `mask` in a layer mask (initially no layer, Normal,
    /// no mask).
    pub fn set_layer(&mut self, layer: Option<LayerId>, blend: BlendMode, mask: MaskRole) {
        self.layer = layer;
        self.blend = blend;
        self.mask = mask;
    }

    /// Gives every draw of `layer` its styles.
    pub fn set_styles(&mut self, layer: LayerId, styled: Option<Styled<'_>>) {
        if let Some(styled) = styled
            && self.list.look(Some(layer)).is_none()
        {
            self.list.looks.push(LayerLook {
                layer,
                opacity: styled.opacity,
                styles: styled.styles.to_vec(),
            });
        }
    }

    /// Draws added from now on take `tint`'s colour, their alpha times its
    /// alpha, and no gradient; `None` (the initial state) keeps their own
    /// colours. The editor's Show Mask overlay uses it.
    pub fn set_tint(&mut self, tint: Option<Rgba>) {
        self.tint = tint;
    }

    fn tinted(&self, color: Rgba) -> Rgba {
        self.tint.map_or(color, |t| t.with_opacity(color.a))
    }

    /// Adds a stroke drawn in `color` through `transform`: stamped with its
    /// brush if it has one in the library, otherwise as a solid mesh.
    pub fn stroke(&mut self, stroke: &Stroke, color: Rgba, transform: Mat4) {
        let color = self.tinted(color);
        let brush = stroke.style.brush.and_then(|id| {
            let data = self
                .assets
                .and_then(|assets| assets.get(&id)?.brush())
                .or_else(|| {
                    self.extra_brushes
                        .iter()
                        .find(|(extra, _)| *extra == id)
                        .map(|(_, data)| *data)
                })?;
            Some((id, data))
        });
        if let Some((asset, data)) = brush {
            self.cache.ensure_brushed(self.device, stroke, asset, data);
            let grain_strength = if data.grain.is_some() {
                data.settings.grain_strength
            } else {
                0.0
            };
            self.list.draws.push(StrokeDraw {
                id: crate::MeshId::Brushed(stroke.id),
                color,
                gradient: None,
                transform,
                layer: self.layer,
                blend: self.blend,
                mask: self.mask,
                brush: Some(BrushDraw {
                    asset,
                    grain_scale: data.settings.grain_scale,
                    grain_strength,
                    grain_seed: crate::canvas::grain_seed(stroke.id),
                }),
            });
            return;
        }
        self.cache
            .ensure(self.device, stroke.id, StrokeKey::of(stroke), || {
                Some(tessellate(stroke))
            });
        self.list.draws.push(StrokeDraw {
            id: stroke.id.into(),
            color,
            gradient: None,
            transform,
            layer: self.layer,
            blend: self.blend,
            mask: self.mask,
            brush: None,
        });
    }

    /// Adds a fill drawn in `color` (blending into `gradient`, if any)
    /// through `transform`.
    pub fn fill(&mut self, fill: &Fill, color: Rgba, gradient: Option<Gradient>, transform: Mat4) {
        let color = self.tinted(color);
        let gradient = gradient.filter(|_| self.tint.is_none());
        self.cache
            .ensure(self.device, fill.id, StrokeKey::of_fill(fill), || {
                Some(tessellate_fill(fill))
            });
        self.list.draws.push(StrokeDraw {
            id: fill.id.into(),
            color,
            gradient,
            transform,
            layer: self.layer,
            blend: self.blend,
            mask: self.mask,
            brush: None,
        });
    }

    /// Adds an imported picture drawn with `opacity` (image and layer
    /// opacity together) through `transform`. Its texture is decoded now and
    /// uploaded by the next render.
    pub fn image(&mut self, image: &Image, opacity: f32, transform: Mat4) {
        self.cache.ensure_image(self.device, image);
        self.list.draws.push(StrokeDraw {
            id: image.id.into(),
            color: self.tinted(Rgba::WHITE.with_opacity(image.opacity * opacity)),
            gradient: None,
            transform,
            layer: self.layer,
            blend: self.blend,
            mask: self.mask,
            brush: None,
        });
    }

    /// Adds a draw whose mesh the caller caches itself (see [`Self::cache`]).
    pub fn push(&mut self, draw: StrokeDraw) {
        self.list.draws.push(draw);
    }

    /// The mesh cache, for meshes that aren't strokes or fills.
    pub fn cache(&mut self) -> &mut StrokeCache {
        self.cache
    }

    /// The device meshes are uploaded to.
    pub fn device(&self) -> &'a wgpu::Device {
        self.device
    }

    /// Adds a document frame as the canvas shows it: per layer (bottom to
    /// top), its items in paint order (ADR-010), with layer opacity and
    /// transform.
    /// Hidden layers are already left out of `list`.
    pub fn render_list(&mut self, list: &RenderList<'_>) {
        for (i, layer) in list.layers.iter().enumerate() {
            self.adjustments(list, i);
            self.set_layer(Some(layer.layer_id), layer.blend, layer.mask);
            self.set_styles(layer.layer_id, layer.styled);
            let transform = affine_matrix(&layer.transform);
            for item in layer.drawing.paint_order() {
                match item {
                    PaintItem::Image(image) => self.image(image, layer.opacity, transform),
                    PaintItem::Fill(fill) => self.fill(
                        fill,
                        fill_color(fill, layer.opacity),
                        fill_gradient(fill, layer.opacity),
                        transform,
                    ),
                    PaintItem::Stroke(stroke) => {
                        self.stroke(stroke, stroke_color(stroke, layer.opacity), transform);
                    }
                }
            }
        }
        self.adjustments(list, list.layers.len());
    }

    /// Adds the adjustments of `list` that go right below its layer `at`
    /// (or on top of all, for the number of layers).
    pub fn adjustments(&mut self, list: &RenderList<'_>, at: usize) {
        for a in list.adjustments.iter().filter(|a| a.at == at) {
            self.list.adjustments.push(Adjustment {
                at: self.list.draws.len(),
                opacity: a.opacity,
                effects: a.effects.to_vec(),
                mask: a.mask,
            });
        }
    }

    /// What was collected.
    pub fn finish(self) -> DrawList {
        self.list
    }
}
