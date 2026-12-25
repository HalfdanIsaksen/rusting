//! The tool settings panel on the right of the canvas: settings for the
//! active tool (size, opacity, colour, draw order, eraser mode, gap closing),
//! the settings and motion tween of the object under the playhead, the
//! "drawing is blocked" warning, or the clip of the active audio layer or
//! the effects of the active adjustment layer.

use super::toolbar::TOOLS;
use crate::paint_order::PaintOrder;
use crate::session::Session;
use crate::shapes::GradientDirection;
use crate::tools::{EraserMode, FillStyle};
use document::animation_core::{FrameIndex, Interpolation, LayerId, Rgba};
use document::drawing::GapClosing;
use document::scene::AudioClip;
use document::timeline::InstanceMode;
use editor::Tool;
use editor::commands::{InstanceProps, SetAudioClip};

/// Quick colour swatches (linear RGB).
const SWATCHES: [[f32; 3]; 8] = [
    [0.0, 0.0, 0.0],
    [1.0, 1.0, 1.0],
    [0.216, 0.216, 0.216],
    [0.8, 0.02, 0.02],
    [0.95, 0.4, 0.0],
    [0.9, 0.75, 0.0],
    [0.05, 0.45, 0.08],
    [0.02, 0.15, 0.75],
];

const GRADIENT_HINT: &str = "Click where the gradient starts (the brush colour), then where it \
                             ends (this colour). The area under the first click is filled. \
                             Esc cancels.";
const EYEDROPPER_HINT: &str = "Click the canvas to pick the colour of the topmost stroke or \
                               fill on the active layer (empty canvas picks the background). \
                               Sets the brush and paint bucket colour. Alt-click with the \
                               brush, paint bucket or a shape tool picks without switching.";
const PARTIAL_HINT: &str = "Cuts away the part of each stroke and fill it passes over on the \
                            active layer and frame.";
const STROKE_HINT: &str = "Removes every stroke and fill it touches on the active layer and frame.";
const TEXT_HINT: &str = "Click the canvas and type. Enter starts a new line; Cmd/Ctrl+Enter, a \
                         click elsewhere or another tool finishes the text, Esc cancels it. \
                         The text becomes vector shapes (one fill) in the brush colour: \
                         select, move, transform or erase it like any fill.";
const FILL_HINT: &str = "Fills the area enclosed by lines, with the brush colour and opacity. \
                         Click a fill to recolour it.";

/// Eraser mode choices as selectable labels, laid out in the current
/// direction. They ignore clicks while a gesture is in progress, without
/// greying out (that would flash on every stroke). Returns whether the user
/// picked one.
pub(crate) fn eraser_mode_choices(ui: &mut egui::Ui, session: &mut Session) -> bool {
    let busy = session.tools.is_active();
    let mut picked = false;
    for (mode, label, hint) in [
        (EraserMode::Partial, "Partial eraser", PARTIAL_HINT),
        (EraserMode::Stroke, "Stroke eraser", STROKE_HINT),
    ] {
        let clicked = ui
            .selectable_label(session.tools.eraser_mode == mode, label)
            .on_hover_text(hint)
            .clicked();
        if clicked && !busy {
            session.tools.eraser_mode = mode;
            picked = true;
        }
    }
    picked
}

/// Normal or gradient fill as selectable labels. Returns whether the user
/// picked one.
pub(crate) fn fill_style_choices(ui: &mut egui::Ui, session: &mut Session) -> bool {
    let style = &mut session.tools.fill_style;
    let normal = ui.selectable_value(style, FillStyle::Normal, "Normal fill");
    let gradient = ui.selectable_value(style, FillStyle::Gradient, "Gradient fill");
    normal.clicked() || gradient.clicked()
}

/// Gap closing choices as selectable labels. Returns whether the user picked
/// one.
pub(crate) fn gap_choices(ui: &mut egui::Ui, session: &mut Session) -> bool {
    let gap = &mut session.tools.fill_gap;
    let mut picked = false;
    for option in GapClosing::ALL {
        picked |= ui.selectable_value(gap, option, option.label()).clicked();
    }
    picked
}

/// The "Draw order" choice: Behind or Normal (ADR-010).
fn paint_order(ui: &mut egui::Ui, order: &mut PaintOrder) {
    ui.label("Draw order");
    ui.horizontal_wrapped(|ui| {
        for option in PaintOrder::ALL {
            ui.selectable_value(order, option, option.label())
                .on_hover_text(option.hint());
        }
    });
}

const MERGE_HINT: &str = "A new stroke or fill that touches fills of the same colour and \
                          opacity becomes one fill with them, so they select, move and erase \
                          as one shape. Existing strokes are never merged, so line art keeps \
                          working with the paint bucket.";

/// The "Merge same colour" checkbox (ADR-012).
fn merge_same_colour(ui: &mut egui::Ui, session: &mut Session) {
    ui.checkbox(&mut session.tools.merge_same_colour, "Merge same colour")
        .on_hover_text(MERGE_HINT);
}

/// The active audio layer's clip (ADR-020): its sound, volume and start
/// frame. Each drag or typed edit is one undo step.
fn audio_clip(ui: &mut egui::Ui, session: &mut Session, layer: LayerId) {
    let doc = &session.document;
    let Some(clip) = doc
        .layers()
        .get(layer)
        .and_then(|l| l.audio_clip())
        .copied()
    else {
        return;
    };
    let editable = doc.layers().is_editable(layer);
    ui.strong("Audio clip");
    match doc.clip_sound(&clip) {
        Some(sound) => {
            let name = doc.asset(clip.asset).map_or("", |a| a.name.as_str());
            ui.label(format!(
                "{name} ({}, {})",
                sound.format.label(),
                super::library::format_duration(sound.duration)
            ));
        }
        None => {
            ui.colored_label(ui.visuals().warn_fg_color, "The sound is missing");
        }
    }
    let last = doc.frame_count.max(1);
    let mut volume = (clip.volume * 100.0).round();
    let mut start = clip.start.display_number();
    let (volume_changed, start_changed, active) = ui
        .add_enabled_ui(editable, |ui| {
            let v = ui
                .add(egui::Slider::new(&mut volume, 0.0..=100.0).suffix("%").text("Volume"))
                .on_hover_text("How loud the clip plays");
            let s = ui
                .add(egui::DragValue::new(&mut start).range(1..=last).prefix("Starts at frame "))
                .on_hover_text("The frame the sound starts on. You can also drag the clip in its timeline row.");
            let active = v.dragged() || v.has_focus() || s.dragged() || s.has_focus();
            (v.changed(), s.changed(), active)
        })
        .inner;
    let gesture_id = ui.scope_id().with(("audio_clip_gesture", layer));
    let mut gesture: Option<u64> = ui.data(|d| d.get_temp(gesture_id));
    if (volume_changed || start_changed) && gesture.is_none() {
        gesture = Some(ui.ctx().cumulative_pass_nr());
    }
    if active {
        if let Some(g) = gesture {
            ui.data_mut(|d| d.insert_temp(gesture_id, g));
        }
    } else {
        ui.data_mut(|d| d.remove::<u64>(gesture_id));
    }
    if (volume_changed || start_changed)
        && let Some(g) = gesture
    {
        let changed = AudioClip {
            volume: volume / 100.0,
            start: FrameIndex(start.saturating_sub(1)),
            ..clip
        };
        let _ = session.execute(Box::new(SetAudioClip::new(layer, changed).in_gesture(g)));
    }
    if !editable {
        ui.weak("Unlock the layer to change its clip.");
    }
    ui.weak("Hide the layer (eye icon) to mute it.");
}

/// Draws the tool settings panel.
pub fn panel(ui: &mut egui::Ui, session: &mut Session) {
    // Leave room for the value box beside each slider.
    ui.spacing_mut().slider_width = (ui.available_width() - 60.0).max(60.0);
    if let Some(layer) = session.state.active_layer.filter(|&l| {
        session
            .document
            .layers()
            .get(l)
            .is_some_and(|l| l.is_audio())
    }) {
        audio_clip(ui, session, layer);
        return;
    }
    if let Some(layer) = session.state.active_layer.filter(|&l| {
        let layer = session.document.layers().get(l);
        layer.is_some_and(|l| l.effects().is_some())
    }) {
        super::adjustment::panel(ui, session, layer);
        return;
    }
    ui.horizontal(|ui| active_tool_label(ui, session));
    // The eyedropper only reads the canvas, so a locked layer is no problem.
    if let Some(reason) = session
        .draw_block_reason()
        .filter(|_| session.state.tool != Tool::Eyedropper)
    {
        ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {reason}"));
    }
    ui.separator();
    match session.state.tool {
        Tool::Select => {
            ui.weak(
                "Click or drag a box to select (Shift adds). Drag a selected item to move, \
                 arrows nudge (Shift ×10), Delete removes, ⌘A selects all, Esc deselects.",
            );
        }
        Tool::Lasso => {
            ui.weak(
                "Draw a loop around strokes and fills to select them (Shift adds). Drag a \
                 selected item to move, Delete removes, Esc deselects.",
            );
        }
        Tool::Transform => {
            ui.weak(
                "Drag a corner or edge to scale (Shift keeps proportions, Alt scales from \
                 the centre). Drag the knob or just outside a corner to rotate (Shift snaps \
                 to 15°). Drag inside to move; click elsewhere to select.",
            );
        }
        Tool::Brush => {
            brush_picker(ui, session);
            brush_size(ui, session);
            brush_smoothing(ui, session);
            ui.checkbox(&mut session.tools.pen_pressure, "Pen pressure")
                .on_hover_text(PRESSURE_HINT);
            ui.separator();
            paint_order(ui, &mut session.tools.brush_order);
            if session.brush().is_some() {
                ui.add_enabled(
                    false,
                    egui::Checkbox::new(&mut session.tools.merge_same_colour, "Merge same colour"),
                )
                .on_disabled_hover_text(
                    "Textured brushes don't merge: a fill can't keep their texture.",
                );
            } else {
                merge_same_colour(ui, session);
            }
            ui.separator();
            paint_settings(ui, session);
            ui.separator();
            ui.weak("Hold Shift while dragging to draw a straight line.");
        }
        Tool::Fill => {
            ui.label("Fill type");
            ui.horizontal(|ui| fill_style_choices(ui, session));
            if session.tools.fill_style == FillStyle::Gradient {
                ui.horizontal(|ui| {
                    ui.label("Gradient to").on_hover_text(GRADIENT_HINT);
                    color_button(ui, &mut session.tools.gradient_color);
                });
                ui.weak(GRADIENT_HINT);
            }
            ui.separator();
            ui.label("Close gaps").on_hover_text(FILL_HINT);
            gap_choices(ui, session);
            ui.separator();
            paint_order(ui, &mut session.tools.fill_order);
            merge_same_colour(ui, session);
            ui.separator();
            paint_settings(ui, session);
        }
        Tool::Rectangle | Tool::Ellipse => shape_settings(ui, session),
        Tool::Eyedropper => {
            ui.weak(EYEDROPPER_HINT);
            ui.separator();
            paint_settings(ui, session);
        }
        Tool::Text => {
            ui.label("Font size");
            ui.add(
                egui::Slider::new(&mut session.tools.text_size, 4.0..=500.0)
                    .logarithmic(true)
                    .max_decimals(1),
            )
            .on_hover_text("Height of one em in document units.");
            ui.separator();
            paint_order(ui, &mut session.tools.text_order);
            ui.separator();
            paint_settings(ui, session);
            ui.separator();
            ui.weak(TEXT_HINT);
        }
        Tool::Eraser => {
            eraser_size(ui, session);
            ui.separator();
            eraser_mode_choices(ui, session);
        }
    }
    object_settings(ui, session);
}

/// Loop / Play once, first frame and opacity of the object the active layer
/// shows at the playhead (ADR-018). Hidden when it shows none.
fn object_settings(ui: &mut egui::Ui, session: &mut Session) {
    let Some(at) = session.instance_at_playhead() else {
        return;
    };
    let Some((name, length)) = session
        .document
        .symbol(at.key.symbol)
        .map(|s| (s.name.clone(), s.frame_count))
    else {
        return;
    };
    ui.separator();
    ui.strong(format!("Object: {name}"));
    ui.weak(format!(
        "{length} frame{} long, placed at frame {}",
        if length == 1 { "" } else { "s" },
        at.key_frame.display_number()
    ));
    let mut props = InstanceProps::of(&at.key);
    let before = props;
    ui.horizontal(|ui| {
        for mode in [InstanceMode::Loop, InstanceMode::Once] {
            ui.selectable_value(&mut props.mode, mode, mode.label());
        }
    });
    ui.horizontal(|ui| {
        ui.label("First frame")
            .on_hover_text("The object's own frame shown where it is placed");
        let mut first = props.first_frame.0 + 1;
        ui.add(egui::DragValue::new(&mut first).range(1..=length.max(1)));
        props.first_frame = FrameIndex(first.saturating_sub(1));
    });
    ui.label("Opacity");
    let mut percent = (props.opacity * 100.0).round();
    let slider = ui.add(egui::Slider::new(&mut percent, 0.0..=100.0).suffix("%"));
    props.opacity = percent / 100.0;
    // One slider drag is one undo step.
    let gesture_id = ui.scope_id().with("object_opacity_gesture");
    let mut gesture: Option<u64> = ui.data(|d| d.get_temp::<u64>(gesture_id));
    if slider.dragged() && gesture.is_none() {
        let pass = ui.ctx().cumulative_pass_nr();
        gesture = Some(pass);
        ui.data_mut(|d| d.insert_temp(gesture_id, pass));
    }
    if !slider.dragged() {
        ui.data_mut(|d| d.remove::<u64>(gesture_id));
    }
    if props != before {
        session.set_instance_props(props, gesture);
    }
    tween_settings(ui, session);
}

/// The motion tween (ADR-019) from the object key under the playhead to
/// the next key: pick None or an ease. Hidden when the next key is not the
/// same object and there is no tween to remove.
fn tween_settings(ui: &mut egui::Ui, session: &mut Session) {
    let Some(at) = session.tween_at_playhead() else {
        return;
    };
    match at.end {
        Some(end) => {
            ui.label("Motion tween").on_hover_text(
                "Move, scale, rotate and fade the object smoothly from this key to the next",
            );
            let mut tween = at.tween;
            let label = |t: Option<Interpolation>| t.map_or("None", Interpolation::label);
            egui::ComboBox::from_id_salt("object_tween")
                .selected_text(label(tween))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut tween, None, label(None));
                    for ease in Interpolation::TWEENS {
                        ui.selectable_value(&mut tween, Some(ease), ease.label());
                    }
                });
            ui.weak(format!(
                "Frames {}–{}",
                at.key_frame.display_number(),
                end.display_number()
            ));
            if tween != at.tween {
                session.set_tween_at_playhead(tween);
            }
        }
        None if at.tween.is_some() => {
            ui.weak("Motion tween off: the next key is not this object");
            if ui.button("Remove Tween").clicked() {
                session.set_tween_at_playhead(None);
            }
        }
        None => {}
    }
}

/// The active tool's icon and name, so the bar reads as belonging to it.
fn active_tool_label(ui: &mut egui::Ui, session: &Session) {
    let Some(entry) = TOOLS.iter().find(|e| e.tool == session.state.tool) else {
        return;
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
    (entry.icon)(ui.painter(), rect, ui.visuals().strong_text_color());
    ui.strong(entry.name);
}

const BRUSH_HINT: &str = "Vector (solid) draws an even line. The other brushes stamp a \
                          textured tip along the line, on a paper grain (pencil, charcoal, \
                          chalk...). File → Import… adds .rustbrush brushes.";

/// The brush the Brush tool draws with (ADR-022): the solid vector brush,
/// the built-in brushes and the project's library brushes.
fn brush_picker(ui: &mut egui::Ui, session: &mut Session) {
    let options = session.brush_options();
    let current = session.brush();
    let selected = options
        .iter()
        .find(|o| o.id == current)
        .map_or(crate::SOLID_BRUSH_NAME, |o| o.name.as_str())
        .to_owned();
    ui.label("Brush").on_hover_text(BRUSH_HINT);
    let mut picked = None;
    egui::ComboBox::from_id_salt("brush_picker")
        .selected_text(selected)
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            for option in &options {
                if ui
                    .selectable_label(option.id == current, &option.name)
                    .clicked()
                {
                    picked = Some(option.id);
                }
            }
        })
        .response
        .on_hover_text(BRUSH_HINT);
    if let Some(id) = picked {
        session.set_brush(id);
    }
    ui.horizontal(|ui| {
        if ui
            .add_enabled(current.is_some(), egui::Button::new("✏ Edit…"))
            .on_hover_text(
                "Open this brush in the Brush Editor: tip, paper grain and stamp settings",
            )
            .clicked()
            && let Some(id) = current
        {
            session.open_brush_editor(id);
        }
        if ui
            .add_enabled(
                session.can_create_brush(),
                egui::Button::new("New from Selection"),
            )
            .on_hover_text(
                "Make the strokes, fills and pictures selected on the canvas the tip of a new \
                 brush (dark marks paint)",
            )
            .clicked()
        {
            session.create_brush_from_selection();
        }
    });
}

fn brush_size(ui: &mut egui::Ui, session: &mut Session) {
    ui.label("Size");
    ui.add(
        egui::Slider::new(&mut session.state.brush.width, 0.5..=200.0)
            .logarithmic(true)
            .max_decimals(1),
    );
}

const SMOOTHING_HINT: &str = "Irons out wobble from your hand or tablet. 0 keeps the line \
                              exactly as drawn; higher values give smoother, rounder curves.";

const PRESSURE_HINT: &str = "With a drawing tablet, pressing lighter draws a thinner line \
                             (and a lighter one, with a textured brush's Pressure → opacity). \
                             Off: the pen draws at full size like a mouse.";

fn brush_smoothing(ui: &mut egui::Ui, session: &mut Session) {
    ui.label("Smoothing").on_hover_text(SMOOTHING_HINT);
    ui.add(
        egui::Slider::new(&mut session.tools.brush_smoothing, 0.0..=100.0)
            .max_decimals(0)
            .suffix("%"),
    )
    .on_hover_text(SMOOTHING_HINT);
}

const SHAPE_HINT: &str = "Drag to draw. Shift makes a square or circle, Alt draws from the \
                          centre.";

/// Stroke width and colour, and fill colour, of the rectangle and ellipse
/// tools.
fn shape_settings(ui: &mut egui::Ui, session: &mut Session) {
    let style = &mut session.tools.shape_style;
    ui.checkbox(&mut style.stroke, "Stroke");
    ui.add_enabled_ui(style.stroke, |ui| {
        ui.label("Stroke width");
        ui.add(
            egui::Slider::new(&mut style.stroke_width, 0.5..=200.0)
                .logarithmic(true)
                .max_decimals(1),
        );
        ui.horizontal(|ui| {
            ui.label("Stroke colour");
            color_button(ui, &mut style.stroke_color);
        });
        swatches(ui, &mut style.stroke_color);
    });
    ui.separator();
    ui.checkbox(&mut style.fill, "Fill");
    ui.add_enabled_ui(style.fill, |ui| {
        ui.horizontal(|ui| {
            ui.label("Fill colour");
            color_button(ui, &mut style.fill_color);
        });
        swatches(ui, &mut style.fill_color);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut style.gradient, false, "Solid");
            ui.selectable_value(&mut style.gradient, true, "Gradient");
        });
        if style.gradient {
            ui.horizontal(|ui| {
                ui.label("Gradient to")
                    .on_hover_text("The fill blends from the fill colour into this one.");
                color_button(ui, &mut style.gradient_color);
            });
            swatches(ui, &mut style.gradient_color);
            ui.label("Direction");
            ui.horizontal_wrapped(|ui| {
                for direction in GradientDirection::ALL {
                    ui.selectable_value(
                        &mut style.gradient_direction,
                        direction,
                        direction.label(),
                    );
                }
            });
        }
    });
    ui.separator();
    paint_order(ui, &mut style.order);
    merge_same_colour(ui, session);
    ui.separator();
    ui.weak(SHAPE_HINT);
}

fn eraser_size(ui: &mut egui::Ui, session: &mut Session) {
    ui.label("Size");
    let mut diameter = session.tools.eraser_radius * 2.0;
    if ui
        .add(
            egui::Slider::new(&mut diameter, 1.0..=400.0)
                .logarithmic(true)
                .max_decimals(1),
        )
        .changed()
    {
        session.tools.eraser_radius = diameter * 0.5;
    }
}

/// Opacity, colour and swatches, shared by the brush and the paint bucket.
fn paint_settings(ui: &mut egui::Ui, session: &mut Session) {
    ui.label("Opacity");
    ui.add(egui::Slider::new(
        &mut session.state.brush.opacity,
        0.05..=1.0,
    ));
    ui.horizontal(|ui| {
        ui.label("Colour");
        color_button(ui, &mut session.state.brush.color);
    });
    swatches(ui, &mut session.state.brush.color);
}

/// The quick colour swatches; clicking one sets `color`.
fn swatches(ui: &mut egui::Ui, color: &mut Rgba) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(3.0, 3.0);
        for [r, g, b] in SWATCHES {
            let swatch = egui::Rgba::from_rgb(r, g, b);
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::click());
            ui.painter().rect_filled(rect, 3.0, swatch);
            ui.painter().rect_stroke(
                rect,
                3.0,
                ui.visuals().widgets.noninteractive.bg_stroke,
                egui::StrokeKind::Inside,
            );
            if response.clicked() {
                *color = Rgba::rgb(r, g, b);
            }
        }
    });
}

/// A colour picker button for an RGB colour, keeping its alpha.
pub(super) fn color_button(ui: &mut egui::Ui, color: &mut Rgba) {
    let Rgba { r, g, b, a } = *color;
    let mut rgb = [r, g, b];
    if ui.color_edit_button_rgb(&mut rgb).changed() {
        *color = Rgba::new(rgb[0], rgb[1], rgb[2], a);
    }
}
