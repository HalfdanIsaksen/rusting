//! Editor UI: the editing session and its egui panels.
//!
//! [`Session`] holds the document, undo history and editor state, and
//! implements the editor actions (tools, playback, files). The panels in
//! [`panels`] only read session state and call those actions; every document
//! change is an [`editor::Command`] run through [`editor::History`].
//!
//! The canvas itself is not drawn here (ADR-002): the host converts pointer
//! input to document coordinates and calls the tool methods on [`Session`],
//! and renders the canvas with [`OnionSkin::collect`] and
//! [`ToolController::preview`].

pub mod brush_editor;
pub mod brushes;
pub mod clipboard;
pub mod eyedropper;
pub mod icons;
pub mod import;
pub mod logo;
pub mod objects;
pub mod onion;
pub mod paint_order;
pub mod panels;
pub mod playback;
pub mod preview;
pub mod session;
pub mod shapes;
pub mod theme;
pub mod tools;

pub use brush_editor::{
    BrushCapture, BrushEditor, BrushEditorTextures, BrushPictureSource, BrushPictureTarget,
};
pub use brushes::{BrushOption, BrushPreset, SOLID_BRUSH_NAME};
pub use eyedropper::{PickSource, PickedColor};
pub use objects::{InstanceAt, TweenAt, TweenTargets};
pub use onion::{OnionDrawing, OnionSkin};
pub use paint_order::PaintOrder;
pub use panels::library::{AssetDrag, ObjectDrag};
pub use panels::{
    BREW_UPGRADE, UpdateChoice, UpdateNotice, canvas_menu, preview_window, show, update_dialog,
};
pub use playback::{Playback, PlaybackEvent};
pub use preview::Preview;
pub use session::{
    DiscardAction, ExportKind, RECENT_FILES_LIMIT, Request, Session, StartMenu, ViewSettings,
};
pub use tools::{EraserMode, FillStyle, ToolController};
