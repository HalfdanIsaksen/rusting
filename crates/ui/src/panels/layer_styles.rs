//! The Layer Styles window: shadows, glows and other looks of one drawing
//! layer (ADR-028). Changes show on the canvas at once.

use super::adjustment::{gesture, param_sliders};
use super::tool_options::color_button;
use crate::session::Session;
use document::scene::{LayerStyle, StyleKind};
use editor::commands::SetLayerStyles;

const WINDOW: &str = "layer_styles_window";

/// Shows the window while it is open.
pub fn show(ctx: &egui::Context, session: &mut Session) {
    let Some(id) = session.layer_styles else {
        return;
    };
    let layers = session.document.layers();
    let Some(layer) = layers.get(id).filter(|l| l.kind.is_drawing()) else {
        session.layer_styles = None;
        return;
    };
    let editable = layers.is_editable(id);
    let is_mask = layer.mask.is_some();
    let name = layer.name.clone();
    let mut styles = layer.styles.clone();
    let mut open = true;
    let mut step = 0;
    egui::Window::new("Layer Styles")
        .id(egui::Id::unique(WINDOW))
        .open(&mut open)
        .resizable(false)
        .collapsible(false)
        .default_width(300.0)
        .vscroll(true)
        .show(ctx, |ui| {
            step = gesture(ui, id);
            ui.strong(name);
            if is_mask {
                ui.weak("A mask layer's artwork is hidden, so its styles don't show.");
            }
            if !editable {
                ui.weak("Unlock the layer to change its styles.");
            }
            ui.add_enabled_ui(editable, |ui| {
                for kind in StyleKind::ALL {
                    ui.separator();
                    ui.push_id(kind.label(), |ui| style(ui, &mut styles, kind));
                }
            });
        });
    if !open {
        session.layer_styles = None;
    }
    let changed = session
        .document
        .layers()
        .get(id)
        .is_some_and(|l| l.styles != styles);
    if changed {
        let command = SetLayerStyles::new(id, styles).in_gesture(step);
        let _ = session.execute(Box::new(command));
    }
}

/// One style: its checkbox, and its settings while it is on. A style that
/// is switched off keeps its settings.
fn style(ui: &mut egui::Ui, styles: &mut Vec<LayerStyle>, kind: StyleKind) {
    let at = styles.iter().position(|s| s.kind.is_same_style(&kind));
    let mut enabled = at.is_some_and(|i| styles[i].enabled);
    if ui.checkbox(&mut enabled, kind.label()).changed() {
        match at {
            Some(i) => styles[i].enabled = enabled,
            None => styles.push(LayerStyle::new(kind)),
        }
    }
    let shown = styles
        .iter_mut()
        .find(|s| s.enabled && s.kind.is_same_style(&kind));
    if let Some(style) = shown {
        ui.horizontal(|ui| {
            ui.label("Colour");
            color_button(ui, style.kind.color_mut());
        });
        param_sliders(ui, style.kind.params());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Pos2, Rect, vec2};

    #[test]
    fn ticking_a_style_adds_it_in_one_step_and_locked_layers_refuse() {
        let mut s = Session::new();
        let id = s.document.layers().iter().next().unwrap().id;
        s.layer_styles = Some(id);
        let ctx = egui::Context::default();
        let pass = |s: &mut Session, events: Vec<Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 700.0))),
                events,
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| show(ui.ctx(), s));
            output.drop_without_applying_deltas();
            ctx.memory(|m| m.area_rect(egui::Id::unique(WINDOW)))
        };
        // Clicks down the window's left edge until a checkbox is hit.
        let click_down = |s: &mut Session| {
            pass(s, Vec::new());
            let window = pass(s, Vec::new()).expect("the window is open");
            let mut y = window.top() + 30.0;
            while s.document.layers().get(id).unwrap().styles.is_empty() && y < window.bottom() {
                let pos = Pos2::new(window.left() + 16.0, y);
                let button = |pressed| Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                pass(s, vec![Event::PointerMoved(pos)]);
                pass(s, vec![button(true)]);
                pass(s, vec![button(false)]);
                y += 4.0;
            }
        };

        s.document.layer_mut(id).unwrap().locked = true;
        click_down(&mut s);
        assert!(s.document.layers().get(id).unwrap().styles.is_empty());

        s.document.layer_mut(id).unwrap().locked = false;
        let steps = s.history.undo_len();
        click_down(&mut s);
        let styles = &s.document.layers().get(id).unwrap().styles;
        assert_eq!(styles[..], [LayerStyle::new(StyleKind::ALL[0])]);
        assert_eq!(s.history.undo_len(), steps + 1);
        s.undo();
        assert!(s.document.layers().get(id).unwrap().styles.is_empty());
    }
}
