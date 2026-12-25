//! Evaluating a document at a frame.
//!
//! Instance keys (ADR-018) are expanded recursively: the symbol's own
//! layers are evaluated at the instance's inner frame and come out as more
//! [`RenderLayer`]s of the layer that holds the instance, with the
//! transforms combined and the opacities multiplied. Inside a motion tween
//! (ADR-019) the placement and opacity are blended toward the next key,
//! while the inner frame keeps counting from the first key.

use crate::Document;
use animation_core::glam::Affine2;
use animation_core::{FrameIndex, LayerId, SymbolId, Vec2};
use drawing::VectorDrawing;
use drawing::select::rect_union;
use scene::{BlendMode, Effect, Layer, LayerKind, LayerStyle, MaskMode};
use timeline::{InstanceKey, Keyframe, Track};

/// How deep symbols may nest inside each other. Deeper instances (only
/// possible in a damaged file with a cycle) draw nothing.
pub const MAX_SYMBOL_DEPTH: usize = 16;

/// One layer's visible content at a frame.
///
/// An instance key yields one `RenderLayer` per visible symbol layer, all
/// with the `layer_id` and `blend` of the document layer that holds the
/// instance, so blend modes composite the object as a part of that layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderLayer<'a> {
    /// The document layer being drawn.
    pub layer_id: LayerId,
    /// Layer opacity, times its group's (and, inside an object, the
    /// instance's and the symbol layer's).
    pub opacity: f32,
    /// How the layer combines with the layers below it.
    pub blend: BlendMode,
    /// Drawing-to-document transform.
    pub transform: Affine2,
    /// The drawing exposed at this frame.
    pub drawing: &'a VectorDrawing,
    /// Whether the drawing comes from inside an object (an instance key)
    /// rather than from the layer's own drawing key. Editing tools leave
    /// such drawings alone.
    pub in_object: bool,
    /// The layer's part in a layer mask (ADR-027).
    pub mask: MaskRole,
    /// The layer's styles, if it has any that show.
    pub styled: Option<Styled<'a>>,
}

/// A layer's styles (ADR-028). They follow its shape, so the layer is drawn
/// opaque ([`RenderLayer::opacity`] leaves out the layer's and its group's
/// opacity) and faded with its styles afterwards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Styled<'a> {
    /// The styles, including switched-off ones.
    pub styles: &'a [LayerStyle],
    /// Layer opacity, times its group's.
    pub opacity: f32,
}

/// A render layer's part in a layer mask (ADR-027). In a [`RenderList`]
/// the `Mask` layers come right after the `Masked` layers they hide, or
/// right above the `Masked` adjustment. A mask hiding two layers comes twice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MaskRole {
    /// Drawn as usual.
    #[default]
    None,
    /// Not drawn: its alpha decides how much of the `Masked` layers before
    /// it shows.
    Mask,
    /// Shown only where the following `Mask` layers have paint, or only
    /// where they have none when `inverted`.
    Masked {
        /// Whether the mask is inverted.
        inverted: bool,
    },
}

/// A visible adjustment layer (ADR-028): its effects change everything
/// below it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderAdjustment<'a> {
    /// How many of [`RenderList::layers`] are below it.
    pub at: usize,
    /// Layer opacity times its group's: how much of the effects shows.
    pub opacity: f32,
    /// The effects, first to last. At least one is switched on.
    pub effects: &'a [Effect],
    /// Whether a mask limits where the effects show: `Masked` or `None`.
    pub mask: MaskRole,
}

/// What to draw for one frame, bottom-to-top. Hidden layers (or layers in a
/// hidden group), audio layers and layers with no exposed drawing are left
/// out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RenderList<'a> {
    /// Layers in back-to-front order.
    pub layers: Vec<RenderLayer<'a>>,
    /// Adjustment layers in back-to-front order.
    pub adjustments: Vec<RenderAdjustment<'a>>,
}

impl RenderList<'_> {
    /// Document-space bounds of everything in the list (transformed item
    /// bounds), or `None` if it is empty.
    pub fn bounds(&self) -> Option<(Vec2, Vec2)> {
        self.layers
            .iter()
            .filter_map(|layer| {
                let items = layer.drawing.all_items();
                let (min, max) = layer.drawing.items_bounds(&items)?;
                Some(transform_rect(&layer.transform, (min, max)))
            })
            .reduce(rect_union)
    }
}

/// The axis-aligned bounds of rectangle `rect` mapped through `transform`.
pub fn transform_rect(transform: &Affine2, (min, max): (Vec2, Vec2)) -> (Vec2, Vec2) {
    let corners = [min, Vec2::new(max.x, min.y), max, Vec2::new(min.x, max.y)]
        .map(|p| transform.transform_point2(p));
    corners
        .iter()
        .fold((corners[0], corners[0]), |(lo, hi), &p| {
            (lo.min(p), hi.max(p))
        })
}

/// Where the drawings of one track land: the document layer they count as,
/// and the accumulated transform and opacity.
#[derive(Clone, Copy)]
struct Context<'a> {
    layer_id: LayerId,
    blend: BlendMode,
    opacity: f32,
    transform: Affine2,
    depth: usize,
    mask: MaskRole,
    styled: Option<Styled<'a>>,
}

impl Document {
    /// Resolves which drawings each visible layer shows at `frame`,
    /// expanding objects (instance keys) into their own layers.
    pub fn evaluate(&self, frame: FrameIndex) -> RenderList<'_> {
        let stack = self.layers();
        let mut layers = Vec::new();
        let mut adjustments = Vec::new();
        for layer in stack.iter().filter(|layer| stack.is_visible(layer.id)) {
            // Masks go right after what they hide.
            if layer.mask.is_some() {
                continue;
            }
            let over = stack.mask_of(layer.id);
            let mask = over.map_or(MaskRole::None, |m| MaskRole::Masked {
                inverted: m.mask == Some(MaskMode::Inverted),
            });
            let shown = match &layer.kind {
                LayerKind::Drawing => {
                    let below = layers.len();
                    self.push_layer(layer, frame, mask, &mut layers);
                    layers.len() > below
                }
                // Audio layers make no picture (ADR-020).
                LayerKind::Audio(_) => continue,
                LayerKind::Adjustment(effects) => {
                    let opacity = stack.effective_opacity(layer.id);
                    let shown = opacity > 0.0 && effects.iter().any(|e| e.enabled);
                    if shown {
                        adjustments.push(RenderAdjustment {
                            at: layers.len(),
                            opacity,
                            effects,
                            mask,
                        });
                    }
                    shown
                }
            };
            if let Some(over) = over.filter(|_| shown) {
                self.push_layer(over, frame, MaskRole::Mask, &mut layers);
            }
        }
        RenderList {
            layers,
            adjustments,
        }
    }

    /// Pushes what document layer `layer` shows at `frame`.
    fn push_layer<'a>(
        &'a self,
        layer: &'a Layer,
        frame: FrameIndex,
        mask: MaskRole,
        out: &mut Vec<RenderLayer<'a>>,
    ) {
        let Some(track) = self.track(layer.id) else {
            return;
        };
        let opacity = self.layers().effective_opacity(layer.id);
        let styled = layer
            .shown_styles()
            .map(|styles| Styled { styles, opacity });
        let context = Context {
            layer_id: layer.id,
            blend: layer.blend,
            opacity: if styled.is_some() { 1.0 } else { opacity },
            transform: layer.transform.to_affine(),
            depth: 0,
            mask,
            styled,
        };
        self.push_exposed(track, frame, context, out);
    }

    /// What one object shows at its own `frame`, at the identity placement
    /// (symbol coordinates), as layers of `layer_id`. Empty if the symbol
    /// is missing or the frame is past its end.
    pub fn evaluate_symbol(
        &self,
        symbol: SymbolId,
        frame: FrameIndex,
        layer_id: LayerId,
    ) -> RenderList<'_> {
        let mut layers = Vec::new();
        if let Some(s) = self.symbol(symbol)
            && frame.0 < s.frame_count
        {
            let key = InstanceKey {
                first_frame: frame,
                ..InstanceKey::new(symbol)
            };
            let context = Context {
                layer_id,
                blend: BlendMode::Normal,
                opacity: 1.0,
                transform: Affine2::IDENTITY,
                depth: 0,
                mask: MaskRole::None,
                styled: None,
            };
            self.push_instance(&key, 0, context, &mut layers);
        }
        RenderList {
            layers,
            adjustments: Vec::new(),
        }
    }

    /// Document-space bounds of the object shown on `layer` at `frame`
    /// (the instance key exposed there, blended when a motion tween runs
    /// there), including the layer transform.
    /// `None` if no instance is exposed or it shows nothing.
    pub fn instance_bounds(&self, layer: LayerId, frame: FrameIndex) -> Option<(Vec2, Vec2)> {
        let l = self.layers().get(layer)?;
        let (at, key) = self.track(layer)?.displayed_instance(frame)?;
        let mut layers = Vec::new();
        let context = Context {
            layer_id: layer,
            blend: l.blend,
            opacity: 1.0,
            transform: l.transform.to_affine(),
            depth: 0,
            mask: MaskRole::None,
            styled: None,
        };
        self.push_instance(&key, frame.0 - at.0, context, &mut layers);
        RenderList {
            layers,
            adjustments: Vec::new(),
        }
        .bounds()
    }

    /// Pushes what `track` shows at `frame`.
    fn push_exposed<'a>(
        &'a self,
        track: &'a Track,
        frame: FrameIndex,
        context: Context<'a>,
        out: &mut Vec<RenderLayer<'a>>,
    ) {
        match track.exposed_key(frame) {
            Some((_, Keyframe::Drawing(id))) => {
                if let Some(drawing) = self.drawing(*id).and_then(|d| d.as_vector()) {
                    out.push(RenderLayer {
                        layer_id: context.layer_id,
                        opacity: context.opacity,
                        blend: context.blend,
                        transform: context.transform,
                        drawing,
                        in_object: context.depth > 0,
                        mask: context.mask,
                        styled: context.styled,
                    });
                }
            }
            Some((at, Keyframe::Instance(_))) => {
                // Blended toward the next key inside a motion tween
                // (ADR-019); the inner frame still counts from `at`.
                if let Some((_, key)) = track.displayed_instance(frame) {
                    self.push_instance(&key, frame.0 - at.0, context, out);
                }
            }
            Some((_, Keyframe::Empty)) | None => {}
        }
    }

    /// Pushes what instance `key` shows `elapsed` frames after its key.
    fn push_instance<'a>(
        &'a self,
        key: &InstanceKey,
        elapsed: u32,
        context: Context<'a>,
        out: &mut Vec<RenderLayer<'a>>,
    ) {
        if context.depth >= MAX_SYMBOL_DEPTH {
            return;
        }
        let Some(symbol) = self.symbol(key.symbol) else {
            return;
        };
        let Some(inner) = key.inner_frame(elapsed, symbol.frame_count) else {
            return;
        };
        let placed = context.transform * key.transform.to_affine();
        let opacity = context.opacity * key.opacity;
        let stack = &symbol.layers;
        // Objects never hold audio layers; skip one a damaged file might.
        for layer in stack
            .iter()
            .filter(|l| l.kind.is_drawing() && stack.is_visible(l.id))
        {
            let Some(track) = symbol.tracks.get(&layer.id) else {
                continue;
            };
            let inner_context = Context {
                layer_id: context.layer_id,
                blend: context.blend,
                opacity: opacity * stack.effective_opacity(layer.id),
                transform: placed * layer.transform.to_affine(),
                depth: context.depth + 1,
                // shortcut: mask flags inside objects are ignored, nest masks there if users ask.
                mask: context.mask,
                // Styles inside objects are ignored, like masks.
                styled: context.styled,
            };
            self.push_exposed(track, inner, inner_context, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CanvasSize, Symbol};
    use animation_core::DrawingId;
    use animation_core::Interpolation;
    use drawing::{BrushStyle, DrawingContent, Stroke, StrokePoint};
    use scene::{LayerGroup, MaskSide};
    use timeline::{InstanceMode, InstanceTransform};

    #[test]
    fn evaluate_respects_order_visibility_and_exposure() {
        let mut d = Document::new(
            "T",
            CanvasSize {
                width: 100,
                height: 100,
            },
        );
        let bottom = d.add_layer("bottom");
        let top = d.add_layer("top");
        let hidden = d.add_layer("hidden");
        for layer in [bottom, top, hidden] {
            let drawing = d.add_drawing(DrawingContent::default());
            d.track_mut(layer)
                .unwrap()
                .set_key(FrameIndex(0), Keyframe::Drawing(drawing));
        }
        d.track_mut(top)
            .unwrap()
            .set_key(FrameIndex(5), Keyframe::Empty);
        d.layer_mut(hidden).unwrap().visible = false;

        let ids = |d: &Document, f| {
            d.evaluate(FrameIndex(f))
                .layers
                .iter()
                .map(|l| l.layer_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&d, 0), [bottom, top]);
        assert_eq!(ids(&d, 5), [bottom]);

        d.move_layer(top, 0);
        assert_eq!(ids(&d, 0), [top, bottom]);
    }

    #[test]
    fn adjustments_know_the_layers_below_them() {
        use scene::EffectKind;
        let mut d = Document::new(
            "T",
            CanvasSize {
                width: 10,
                height: 10,
            },
        );
        for name in ["bottom", "top"] {
            let layer = d.add_layer(name);
            let drawing = d.add_drawing(DrawingContent::default());
            d.track_mut(layer)
                .unwrap()
                .set_key(FrameIndex(0), Keyframe::Drawing(drawing));
        }
        let mut layer = Layer::adjustment("look");
        layer.opacity = 0.5;
        let id = layer.id;
        d.insert_layer(1, layer);
        assert!(
            d.evaluate(FrameIndex(0)).adjustments.is_empty(),
            "no effects"
        );
        let effect = Effect::new(EffectKind::GaussianBlur { radius: 3.0 });
        *d.layer_mut(id).unwrap().effects_mut().unwrap() = vec![effect];
        let list = d.evaluate(FrameIndex(0));
        assert_eq!(list.layers.len(), 2);
        let found: Vec<_> = list.adjustments.iter().map(|a| (a.at, a.opacity)).collect();
        assert_eq!(found, [(1, 0.5)]);
        // The layer above it as a mask comes right after it.
        let top = d.layers().iter().last().unwrap().id;
        d.layer_mut(top).unwrap().mask = Some(MaskMode::Inverted);
        let list = d.evaluate(FrameIndex(0));
        let masked = MaskRole::Masked { inverted: true };
        assert_eq!(
            (list.adjustments[0].at, list.adjustments[0].mask),
            (1, masked)
        );
        let roles: Vec<_> = list.layers.iter().map(|l| l.mask).collect();
        assert_eq!(roles, [MaskRole::None, MaskRole::Mask]);
        d.layer_mut(id).unwrap().effects_mut().unwrap()[0].enabled = false;
        assert_eq!(d.evaluate(FrameIndex(0)).layers.len(), 1, "nothing to mask");
        assert!(
            d.evaluate(FrameIndex(0)).adjustments.is_empty(),
            "switched off"
        );
        d.layer_mut(id).unwrap().effects_mut().unwrap()[0].enabled = true;
        d.layer_mut(id).unwrap().visible = false;
        assert!(d.evaluate(FrameIndex(0)).adjustments.is_empty(), "hidden");
    }

    #[test]
    fn a_styled_layer_keeps_its_opacity_apart() {
        use scene::StyleKind;
        let mut d = Document::new(
            "T",
            CanvasSize {
                width: 10,
                height: 10,
            },
        );
        let layer = d.add_layer("L");
        let drawing = d.add_drawing(DrawingContent::default());
        d.track_mut(layer)
            .unwrap()
            .set_key(FrameIndex(0), Keyframe::Drawing(drawing));
        let l = d.layer_mut(layer).unwrap();
        l.opacity = 0.5;
        l.styles = vec![LayerStyle::new(StyleKind::ALL[0])];
        let shown = |d: &Document| {
            let l = d.evaluate(FrameIndex(0)).layers[0];
            (l.opacity, l.styled.map(|s| s.opacity))
        };
        assert_eq!(shown(&d), (1.0, Some(0.5)));
        d.layer_mut(layer).unwrap().styles[0].enabled = false;
        assert_eq!(shown(&d), (0.5, None));
    }

    #[test]
    fn a_mask_layer_follows_the_layer_it_hides() {
        let mut d = Document::new(
            "T",
            CanvasSize {
                width: 100,
                height: 100,
            },
        );
        let art = d.add_layer("art");
        let mask = d.add_layer("mask");
        for layer in [art, mask] {
            let drawing = d.add_drawing(DrawingContent::default());
            d.track_mut(layer)
                .unwrap()
                .set_key(FrameIndex(0), Keyframe::Drawing(drawing));
        }
        let roles = |d: &Document, f| {
            d.evaluate(FrameIndex(f))
                .layers
                .iter()
                .map(|l| (l.layer_id, l.mask))
                .collect::<Vec<_>>()
        };
        let plain = [(art, MaskRole::None), (mask, MaskRole::None)];
        assert_eq!(roles(&d, 0), plain);

        d.layer_mut(mask).unwrap().mask = Some(MaskMode::Normal);
        let masked = |inverted| [(art, MaskRole::Masked { inverted }), (mask, MaskRole::Mask)];
        assert_eq!(roles(&d, 0), masked(false));
        d.layer_mut(mask).unwrap().mask = Some(MaskMode::Inverted);
        assert_eq!(roles(&d, 0), masked(true));

        // A hidden mask hides nothing.
        d.layer_mut(mask).unwrap().visible = false;
        assert_eq!(roles(&d, 0), [(art, MaskRole::None)]);
        d.layer_mut(mask).unwrap().visible = true;

        // Nothing to hide: the mask is not drawn.
        d.track_mut(art)
            .unwrap()
            .set_key(FrameIndex(3), Keyframe::Empty);
        assert_eq!(roles(&d, 3), []);
        d.layer_mut(art).unwrap().visible = false;
        assert_eq!(roles(&d, 0), []);
        d.layer_mut(art).unwrap().visible = true;

        // A mask at the bottom, or over another mask, has no target.
        d.move_layer(mask, 0);
        assert_eq!(roles(&d, 0), [(art, MaskRole::None)]);
        d.layer_mut(art).unwrap().mask = Some(MaskMode::Normal);
        assert_eq!(roles(&d, 0), []);
        d.layer_mut(mask).unwrap().mask = None;
        d.move_layer(mask, 1);
        d.layer_mut(art).unwrap().mask = None;
        assert_eq!(roles(&d, 0), plain);
    }

    #[test]
    fn a_mask_for_both_sides_follows_each_layer_it_hides() {
        let mut d = Document::new(
            "T",
            CanvasSize {
                width: 100,
                height: 100,
            },
        );
        let [below, mask, above] = ["below", "mask", "above"].map(|name| {
            let layer = d.add_layer(name);
            let drawing = d.add_drawing(DrawingContent::default());
            d.track_mut(layer)
                .unwrap()
                .set_key(FrameIndex(0), Keyframe::Drawing(drawing));
            layer
        });
        let masked = MaskRole::Masked { inverted: false };
        let (b, m) = ((below, masked), (mask, MaskRole::Mask));
        d.layer_mut(mask).unwrap().mask = Some(MaskMode::Normal);
        for (side, expected) in [
            (
                MaskSide::Above,
                vec![(below, MaskRole::None), (above, masked), m],
            ),
            (MaskSide::Both, vec![b, m, (above, masked), m]),
        ] {
            d.layer_mut(mask).unwrap().mask_side = side;
            let list = d.evaluate(FrameIndex(0));
            let roles: Vec<_> = list.layers.iter().map(|l| (l.layer_id, l.mask)).collect();
            assert_eq!(roles, expected, "{side:?}");
        }
    }

    #[test]
    fn group_visibility_and_opacity_apply_to_members() {
        let mut d = Document::new(
            "T",
            CanvasSize {
                width: 10,
                height: 10,
            },
        );
        let a = d.add_layer("a");
        let b = d.add_layer("b");
        for layer in [a, b] {
            let drawing = d.add_drawing(DrawingContent::default());
            d.track_mut(layer)
                .unwrap()
                .set_key(FrameIndex(0), Keyframe::Drawing(drawing));
        }
        let group = LayerGroup::new("G");
        let g = group.id;
        d.add_group(group);
        d.move_layer_to_group(b, 1, Some(g));
        d.layer_mut(b).unwrap().opacity = 0.5;
        d.group_mut(g).unwrap().opacity = 0.5;
        let list = d.evaluate(FrameIndex(0));
        assert_eq!(list.layers[0].opacity, 1.0);
        assert_eq!(list.layers[1].opacity, 0.25);
        d.group_mut(g).unwrap().visible = false;
        let list = d.evaluate(FrameIndex(0));
        assert_eq!(list.layers.len(), 1);
        assert_eq!(list.layers[0].layer_id, a);
    }

    /// A 12-frame symbol whose single layer shows a distinct drawing on
    /// each frame, and a document with one layer placing it at frame 2.
    fn twelve_frame_object() -> (Document, LayerId, SymbolId, Vec<DrawingId>) {
        let mut d = Document::new(
            "T",
            CanvasSize {
                width: 100,
                height: 100,
            },
        );
        d.frame_count = 20;
        let mut symbol = Symbol::new("Ball", 12);
        let mut track = Track::new();
        let mut drawings = Vec::new();
        for f in 0..12 {
            let mut v = VectorDrawing::new();
            v.push_stroke(Stroke::new(
                vec![
                    StrokePoint::new(Vec2::new(0.0, 0.0)),
                    StrokePoint::new(Vec2::new(10.0, 10.0)),
                ],
                BrushStyle::default(),
            ));
            let id = d.add_drawing(DrawingContent::Vector(v));
            drawings.push(id);
            track.set_key(FrameIndex(f), Keyframe::Drawing(id));
        }
        symbol.push_layer(Layer::new("inner"), track);
        let sid = symbol.id;
        d.insert_symbol(symbol);
        let layer = d.add_layer("obj");
        d.track_mut(layer)
            .unwrap()
            .set_key(FrameIndex(2), Keyframe::Instance(InstanceKey::new(sid)));
        (d, layer, sid, drawings)
    }

    fn shown(d: &Document, drawings: &[DrawingId], frame: u32) -> Option<usize> {
        let list = d.evaluate(FrameIndex(frame));
        let layer = list.layers.first()?;
        drawings.iter().position(|id| {
            std::ptr::eq(d.drawing(*id).unwrap().as_vector().unwrap(), layer.drawing)
        })
    }

    #[test]
    fn instance_loops_or_plays_once_over_its_exposure() {
        let (mut d, layer, _, drawings) = twelve_frame_object();
        assert_eq!(shown(&d, &drawings, 1), None);
        // Exposed for 18 frames (2..20): 0..11 then 0..5.
        let looped: Vec<_> = (2..20).map(|f| shown(&d, &drawings, f).unwrap()).collect();
        let expected: Vec<usize> = (0..12).chain(0..6).collect();
        assert_eq!(looped, expected);
        assert!(d.evaluate(FrameIndex(5)).layers[0].in_object);

        let track = d.track_mut(layer).unwrap();
        let Some(Keyframe::Instance(key)) = track.key_at(FrameIndex(2)).copied() else {
            panic!("instance key expected");
        };
        track.set_key(
            FrameIndex(2),
            Keyframe::Instance(InstanceKey {
                mode: InstanceMode::Once,
                ..key
            }),
        );
        let once: Vec<_> = (2..20).map(|f| shown(&d, &drawings, f).unwrap()).collect();
        let expected: Vec<usize> = (0..12).chain([11; 6]).collect();
        assert_eq!(once, expected);
    }

    #[test]
    fn instance_combines_transforms_and_opacities() {
        let (mut d, layer, sid, _) = twelve_frame_object();
        d.layer_mut(layer).unwrap().opacity = 0.5;
        d.layer_mut(layer).unwrap().blend = BlendMode::Multiply;
        let key = InstanceKey {
            opacity: 0.5,
            ..InstanceKey::new(sid).with_transform(InstanceTransform {
                translation: Vec2::new(30.0, 40.0),
                scale: Vec2::splat(2.0),
                rotation: 0.0,
            })
        };
        d.track_mut(layer)
            .unwrap()
            .set_key(FrameIndex(2), Keyframe::Instance(key));
        let inner = d.symbol_mut(sid).unwrap();
        let inner_layer = inner.layers.iter().next().unwrap().id;
        inner.layers.get_mut(inner_layer).unwrap().opacity = 0.5;

        let list = d.evaluate(FrameIndex(2));
        let l = &list.layers[0];
        assert_eq!(l.layer_id, layer);
        assert_eq!(l.blend, BlendMode::Multiply);
        assert_eq!(l.opacity, 0.125);
        let p = l.transform.transform_point2(Vec2::new(10.0, 10.0));
        assert_eq!(p, Vec2::new(50.0, 60.0));
        let (min, max) = d.instance_bounds(layer, FrameIndex(4)).unwrap();
        assert!(min.x <= 30.0 && min.x > 10.0 && max.x >= 50.0 && max.x < 70.0);
        assert!(d.instance_bounds(layer, FrameIndex(1)).is_none());

        let alone = d.evaluate_symbol(sid, FrameIndex(3), layer);
        assert_eq!(alone.layers.len(), 1);
        assert_eq!(alone.layers[0].transform, Affine2::IDENTITY);
        assert!(
            d.evaluate_symbol(sid, FrameIndex(12), layer)
                .layers
                .is_empty()
        );
    }

    #[test]
    fn nested_symbols_and_cycles_are_bounded() {
        let (mut d, layer, sid, _) = twelve_frame_object();
        // An outer symbol placing the 12-frame one, translated.
        let mut outer = Symbol::new("Outer", 3);
        let mut track = Track::new();
        track.set_key(
            FrameIndex(0),
            Keyframe::Instance(
                InstanceKey::new(sid)
                    .with_transform(InstanceTransform::from_translation(Vec2::new(5.0, 0.0))),
            ),
        );
        outer.push_layer(Layer::new("o"), track);
        let oid = outer.id;
        d.insert_symbol(outer);
        d.track_mut(layer)
            .unwrap()
            .set_key(FrameIndex(0), Keyframe::Instance(InstanceKey::new(oid)));
        let list = d.evaluate(FrameIndex(0));
        assert_eq!(list.layers.len(), 1);
        assert_eq!(
            list.layers[0].transform.transform_point2(Vec2::ZERO),
            Vec2::new(5.0, 0.0)
        );

        // A symbol placing itself (a damaged file) stops at the depth limit.
        let mut cycle = Symbol::new("Cycle", 1);
        let cid = cycle.id;
        let mut track = Track::new();
        track.set_key(FrameIndex(0), Keyframe::Instance(InstanceKey::new(cid)));
        cycle.push_layer(Layer::new("c"), track);
        d.insert_symbol(cycle);
        d.track_mut(layer)
            .unwrap()
            .set_key(FrameIndex(0), Keyframe::Instance(InstanceKey::new(cid)));
        assert!(d.evaluate(FrameIndex(0)).layers.is_empty());
    }

    /// The 12-frame object tweened with `ease` from frame 2 (x = 0,
    /// opacity 1) to frame 12 (x = 100, opacity 0.5, continuing playback).
    fn tweened_object(ease: Interpolation) -> (Document, LayerId, Vec<DrawingId>) {
        let (mut d, layer, sid, drawings) = twelve_frame_object();
        let track = d.track_mut(layer).unwrap();
        let start = InstanceKey {
            tween: Some(ease),
            ..InstanceKey::new(sid)
        };
        let end = InstanceKey {
            opacity: 0.5,
            ..start
                .advanced(10, 12)
                .with_transform(InstanceTransform::from_translation(Vec2::new(100.0, 0.0)))
        };
        track.set_key(FrameIndex(2), Keyframe::Instance(start));
        track.set_key(
            FrameIndex(12),
            Keyframe::Instance(InstanceKey { tween: None, ..end }),
        );
        (d, layer, drawings)
    }

    fn placed_x(d: &Document, frame: u32) -> f32 {
        d.evaluate(FrameIndex(frame)).layers[0]
            .transform
            .transform_point2(Vec2::ZERO)
            .x
    }

    #[test]
    fn tween_blends_placement_and_opacity_for_each_ease() {
        let cases = [
            (Interpolation::Linear, 50.0),
            (Interpolation::EaseIn, 12.5),
            (Interpolation::EaseOut, 87.5),
            (Interpolation::EaseInOut, 50.0),
        ];
        for (ease, middle) in cases {
            let (d, layer, _) = tweened_object(ease);
            assert_eq!(placed_x(&d, 2), 0.0, "{ease:?} start");
            assert!((placed_x(&d, 7) - middle).abs() < 1e-3, "{ease:?} middle");
            assert_eq!(placed_x(&d, 12), 100.0, "{ease:?} end");
            assert_eq!(placed_x(&d, 19), 100.0, "{ease:?} after the end");
            let opacity = |f| d.evaluate(FrameIndex(f)).layers[0].opacity;
            assert_eq!(opacity(2), 1.0);
            assert!((opacity(7) - (1.0 - 0.5 * ease.factor(0.5))).abs() < 1e-5);
            assert_eq!(opacity(12), 0.5);
            // Hit testing follows the blended placement.
            let (start_min, _) = d.instance_bounds(layer, FrameIndex(2)).unwrap();
            let (min, _) = d.instance_bounds(layer, FrameIndex(7)).unwrap();
            assert!(
                (min.x - start_min.x - middle).abs() < 1e-3,
                "{ease:?} bounds"
            );
        }
    }

    #[test]
    fn inner_frame_continues_through_the_tween() {
        let (d, _, drawings) = tweened_object(Interpolation::EaseInOut);
        // Frames 2..20: the object plays 0..11 then loops 0..5 without a
        // jump at the second key (frame 12 shows inner frame 10).
        let played: Vec<_> = (2..20).map(|f| shown(&d, &drawings, f).unwrap()).collect();
        let expected: Vec<usize> = (0..12).chain(0..6).collect();
        assert_eq!(played, expected);
    }

    #[test]
    fn a_broken_pair_holds_the_first_key() {
        let (mut d, layer, _) = tweened_object(Interpolation::Linear);
        d.track_mut(layer)
            .unwrap()
            .set_key(FrameIndex(12), Keyframe::Empty);
        assert_eq!(placed_x(&d, 7), 0.0);
        assert!(d.evaluate(FrameIndex(12)).layers.is_empty());
    }
}
