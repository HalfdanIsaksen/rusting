//! The settings of the active adjustment layer in Tool Settings: its list
//! of effects (ADR-028).

use super::tool_options::color_button;
use crate::session::Session;
use document::animation_core::LayerId;
use document::scene::{Effect, EffectKind, Param, Unit};
use editor::commands::SetAdjustment;

/// One slider per setting.
pub(super) fn param_sliders(ui: &mut egui::Ui, params: Vec<Param<'_>>) {
    for p in params {
        let (scale, suffix) = match p.unit {
            Unit::Percent => (100.0, "%"),
            Unit::Pixels => (1.0, " px"),
            Unit::Degrees => (1.0, "°"),
        };
        let mut shown = *p.value * scale;
        ui.label(p.label);
        let slider = egui::Slider::new(&mut shown, p.min * scale..=p.max * scale)
            .suffix(suffix)
            .max_decimals(if p.unit == Unit::Pixels { 1 } else { 0 })
            // Small sizes need finer steps than large ones.
            .logarithmic(p.unit == Unit::Pixels);
        if ui.add(slider).changed() {
            *p.value = (shown / scale).clamp(p.min, p.max);
        }
    }
}

/// The gesture changes made now belong to: everything between two presses
/// of the pointer is one undo step. Call it every pass.
pub(super) fn gesture(ui: &egui::Ui, id: impl std::hash::Hash + std::fmt::Debug) -> u64 {
    let id = ui.scope_id().with(("effect_gesture", id));
    let pass = ui.ctx().cumulative_pass_nr();
    let pressed = ui.input(|i| i.pointer.any_pressed());
    ui.data_mut(|d| {
        if pressed {
            d.insert_temp(id, pass);
        }
        *d.get_temp_mut_or(id, pass)
    })
}

/// Draws the effect list of adjustment layer `layer`.
pub(super) fn panel(ui: &mut egui::Ui, session: &mut Session, layer: LayerId) {
    let layers = session.document.layers();
    let Some(before) = layers.get(layer).and_then(|l| l.effects()) else {
        return;
    };
    let mut effects = before.to_vec();
    let editable = layers.is_editable(layer);
    let gesture = gesture(ui, layer);
    ui.strong("Adjustment layer");
    ui.weak("Changes everything below this layer.");
    ui.add_enabled_ui(editable, |ui| {
        let mut remove = None;
        for (i, effect) in effects.iter_mut().enumerate() {
            ui.separator();
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut effect.enabled, effect.kind.label())
                        .on_hover_text("Switch the effect on or off");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Remove").clicked() {
                            remove = Some(i);
                        }
                    });
                });
                ui.add_enabled_ui(effect.enabled, |ui| {
                    if let Some(color) = effect.kind.color_mut() {
                        ui.horizontal(|ui| {
                            ui.label("Colour");
                            color_button(ui, color);
                        });
                    }
                    param_sliders(ui, effect.kind.params());
                });
            });
        }
        if let Some(i) = remove {
            effects.remove(i);
        }
        ui.separator();
        ui.menu_button("Add Effect", |ui| {
            for kind in EffectKind::ALL.into_iter().filter(|k| {
                !matches!(
                    k,
                    EffectKind::GaussianBlur { .. } | EffectKind::Bloom { .. }
                )
            }) {
                if ui.button(kind.label()).clicked() {
                    effects.push(Effect::new(kind));
                    ui.close();
                }
            }
        });
    });
    if !editable {
        ui.weak("Unlock the layer to change its effects.");
    }
    let changed = session
        .document
        .layers()
        .get(layer)
        .and_then(|l| l.effects())
        .is_some_and(|before| before != effects);
    if changed {
        let command = SetAdjustment::new(layer, effects).in_gesture(gesture);
        let _ = session.execute(Box::new(command));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Pos2, Rect, vec2};

    #[test]
    fn dragging_a_slider_is_one_undo_step() {
        let mut s = Session::new();
        let add = editor::commands::AddLayer::adjustment("Look");
        let id = add.layer_id();
        s.execute(Box::new(add)).unwrap();
        s.select_layer(id);
        let effects = vec![Effect::new(EffectKind::ALL[1])];
        s.execute(Box::new(SetAdjustment::new(id, effects)))
            .unwrap();

        let ctx = egui::Context::default();
        let pass = |s: &mut Session, events: Vec<Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(260.0, 500.0))),
                events,
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| super::super::tool_options::panel(ui, s));
            output.drop_without_applying_deltas();
        };
        pass(&mut s, Vec::new());
        let value = |s: &Session| {
            let effects = s.document.layers().get(id).unwrap().effects().unwrap();
            match effects[0].kind {
                EffectKind::BrightnessContrast { brightness, .. } => brightness,
                _ => panic!("wrong effect"),
            }
        };
        // Find the first slider by pressing down the panel until one moves.
        let mut y = 0.0;
        while value(&s) == 0.0 && y < 300.0 {
            y += 4.0;
            let at = |x| Pos2::new(x, y);
            let press = |x, pressed| Event::PointerButton {
                pos: at(x),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            pass(&mut s, vec![Event::PointerMoved(at(30.0))]);
            pass(&mut s, vec![press(30.0, true)]);
            for x in [40.0, 50.0, 60.0] {
                pass(&mut s, vec![Event::PointerMoved(at(x))]);
            }
            pass(&mut s, vec![press(60.0, false)]);
        }
        assert!(value(&s) < 0.0, "the slider moved: {}", value(&s));
        // The search may have clicked the effect's checkbox on its way.
        s.undo();
        assert_eq!(value(&s), 0.0, "one undo takes the whole drag back");
    }
}
