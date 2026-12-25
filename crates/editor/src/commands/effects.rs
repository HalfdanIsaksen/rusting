//! Changing an adjustment layer's effects and a drawing layer's styles
//! (ADR-028). Adding one uses
//! [`super::AddLayer::adjustment`]; everything else uses the ordinary layer
//! commands.

use crate::{Command, CommandError};
use animation_core::LayerId;
use document::Document;
use document::scene::{Effect, LayerStyle, valid_styles};

/// Replaces an adjustment layer's effect list. Refused on locked layers.
///
/// Commands made with [`SetAdjustment::in_gesture`] for the same layer and
/// gesture merge in the history, so one slider drag undoes as one step.
#[derive(Debug)]
pub struct SetAdjustment {
    layer: LayerId,
    /// The new effects; after `apply`, the old ones.
    effects: Vec<Effect>,
    gesture: Option<u64>,
}

impl SetAdjustment {
    /// Creates the command.
    pub fn new(layer: LayerId, effects: Vec<Effect>) -> Self {
        Self {
            layer,
            effects,
            gesture: None,
        }
    }

    /// Marks the command as one value of the drag or edit `gesture`.
    pub fn in_gesture(mut self, gesture: u64) -> Self {
        self.gesture = Some(gesture);
        self
    }

    fn swap(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        let effects = doc
            .layer_mut(self.layer)
            .ok_or(CommandError::LayerNotFound)?
            .effects_mut()
            .ok_or(CommandError::NotAnAdjustmentLayer)?;
        std::mem::swap(effects, &mut self.effects);
        Ok(())
    }
}

impl Command for SetAdjustment {
    fn label(&self) -> &str {
        "Change Effects"
    }

    fn apply(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        if doc.layers().get(self.layer).is_some() && !doc.layers().is_editable(self.layer) {
            return Err(CommandError::LayerLocked);
        }
        if !self.effects.iter().all(|e| e.kind.is_valid()) {
            return Err(CommandError::InvalidValue(
                "an effect setting is out of range",
            ));
        }
        self.swap(doc)
    }

    fn undo(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        self.swap(doc)
    }

    fn merge(&mut self, next: &dyn Command) -> bool {
        // Both hold the values from before they ran; ours are the older ones.
        (next as &dyn std::any::Any)
            .downcast_ref::<Self>()
            .is_some_and(|next| {
                self.gesture.is_some() && next.gesture == self.gesture && next.layer == self.layer
            })
    }
}

/// Replaces a drawing layer's styles. Refused on locked layers.
///
/// Commands made with [`SetLayerStyles::in_gesture`] for the same layer and
/// gesture merge in the history, so one slider drag undoes as one step.
#[derive(Debug)]
pub struct SetLayerStyles {
    layer: LayerId,
    /// The new styles; after `apply`, the old ones.
    styles: Vec<LayerStyle>,
    gesture: Option<u64>,
}

impl SetLayerStyles {
    /// Creates the command.
    pub fn new(layer: LayerId, styles: Vec<LayerStyle>) -> Self {
        Self {
            layer,
            styles,
            gesture: None,
        }
    }

    /// Marks the command as one value of the drag or edit `gesture`.
    pub fn in_gesture(mut self, gesture: u64) -> Self {
        self.gesture = Some(gesture);
        self
    }

    fn swap(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        let layer = doc
            .layer_mut(self.layer)
            .ok_or(CommandError::LayerNotFound)?;
        std::mem::swap(&mut layer.styles, &mut self.styles);
        Ok(())
    }
}

impl Command for SetLayerStyles {
    fn label(&self) -> &str {
        "Change Layer Styles"
    }

    fn apply(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        super::editable_layer(doc, self.layer)?;
        if !valid_styles(&self.styles) {
            return Err(CommandError::InvalidValue(
                "a layer style setting is out of range",
            ));
        }
        self.swap(doc)
    }

    fn undo(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        self.swap(doc)
    }

    fn merge(&mut self, next: &dyn Command) -> bool {
        // Both hold the values from before they ran; ours are the older ones.
        (next as &dyn std::any::Any)
            .downcast_ref::<Self>()
            .is_some_and(|next| {
                self.gesture.is_some() && next.gesture == self.gesture && next.layer == self.layer
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::History;
    use crate::commands::{AddKeyframe, AddLayer, ConvertToSymbol, KeyframeKind, SetLayerLocked};
    use animation_core::{FrameIndex, FrameRange};
    use document::CanvasSize;
    use document::scene::EffectKind;

    fn sample() -> (Document, History, LayerId, LayerId) {
        let mut d = Document::new(
            "T",
            CanvasSize {
                width: 10,
                height: 10,
            },
        );
        let art = d.add_layer("Art");
        let mut h = History::new();
        let add = AddLayer::adjustment("Adjustment");
        let id = add.layer_id();
        h.execute(&mut d, Box::new(add)).unwrap();
        (d, h, art, id)
    }

    fn blur(radius: f32) -> Vec<Effect> {
        vec![Effect::new(EffectKind::GaussianBlur { radius })]
    }

    #[test]
    fn a_drag_is_one_step_and_redo_brings_it_back() {
        let (mut d, mut h, _, id) = sample();
        let before = d.clone();
        let steps = h.undo_len();
        for radius in [1.0, 2.0, 3.0] {
            let set = SetAdjustment::new(id, blur(radius)).in_gesture(7);
            h.execute(&mut d, Box::new(set)).unwrap();
        }
        assert_eq!(h.undo_len(), steps + 1);
        let after = d.clone();
        assert_eq!(d.layers().get(id).unwrap().effects(), Some(&blur(3.0)[..]));
        h.undo(&mut d).unwrap();
        assert_eq!(d, before);
        h.redo(&mut d).unwrap();
        assert_eq!(d, after);
    }

    #[test]
    fn refuses_bad_values_locked_and_other_layers() {
        let (mut d, _, art, id) = sample();
        let run =
            |d: &mut Document, layer, radius| SetAdjustment::new(layer, blur(radius)).apply(d);
        assert!(matches!(
            run(&mut d, id, f32::NAN),
            Err(CommandError::InvalidValue(_))
        ));
        assert_eq!(
            run(&mut d, art, 1.0),
            Err(CommandError::NotAnAdjustmentLayer)
        );
        SetLayerLocked::new(id, true).apply(&mut d).unwrap();
        assert_eq!(run(&mut d, id, 1.0), Err(CommandError::LayerLocked));
    }

    #[test]
    fn styles_undo_in_one_step_and_only_go_on_drawing_layers() {
        use document::scene::StyleKind;
        let (mut d, mut h, art, id) = sample();
        let before = d.clone();
        let steps = h.undo_len();
        for kind in [StyleKind::ALL[0], StyleKind::ALL[1]] {
            let set = SetLayerStyles::new(art, vec![LayerStyle::new(kind)]).in_gesture(3);
            h.execute(&mut d, Box::new(set)).unwrap();
        }
        assert_eq!(h.undo_len(), steps + 1);
        let after = d.clone();
        h.undo(&mut d).unwrap();
        assert_eq!(d, before);
        h.redo(&mut d).unwrap();
        assert_eq!(d, after);

        let shadow = LayerStyle::new(StyleKind::ALL[0]);
        let run = |d: &mut Document, layer, styles| SetLayerStyles::new(layer, styles).apply(d);
        assert!(matches!(
            run(&mut d, art, vec![shadow, shadow]),
            Err(CommandError::InvalidValue(_))
        ));
        assert_eq!(
            run(&mut d, id, vec![shadow]),
            Err(CommandError::AdjustmentLayer)
        );
        SetLayerLocked::new(art, true).apply(&mut d).unwrap();
        assert_eq!(
            run(&mut d, art, vec![shadow]),
            Err(CommandError::LayerLocked)
        );
    }

    #[test]
    fn holds_no_keys_and_stays_out_of_objects() {
        let (mut d, mut h, art, id) = sample();
        let mut key = AddKeyframe::new(id, FrameIndex(0), KeyframeKind::Drawing);
        assert_eq!(key.apply(&mut d), Err(CommandError::AdjustmentLayer));
        let range = FrameRange::new(FrameIndex(0), FrameIndex(1));
        assert_eq!(
            ConvertToSymbol::new(vec![id], range).apply(&mut d),
            Err(CommandError::AdjustmentLayer)
        );
        let mut key = AddKeyframe::new(art, FrameIndex(0), KeyframeKind::Drawing);
        key.apply(&mut d).unwrap();
        let convert = ConvertToSymbol::new(vec![art, id], range);
        let symbol = convert.symbol_id();
        h.execute(&mut d, Box::new(convert)).unwrap();
        assert_eq!(d.symbol(symbol).unwrap().layers.len(), 1);
        assert!(d.layers().get(id).is_some());
    }
}
