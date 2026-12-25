//! Scene composition: layers, their order, visibility and transforms.
//!
//! Layers are stored **bottom-to-top**: index 0 is drawn first (furthest back).

pub mod effects;
pub mod layer;

pub use effects::{
    Effect, EffectKind, LayerStyle, MAX_RADIUS, Param, StyleKind, Unit, valid_styles,
};
pub use layer::{
    Arrangement, AudioClip, BlendMode, GroupError, Layer, LayerGroup, LayerKind, LayerStack,
    MaskMode, MaskSide, Transform2D,
};
