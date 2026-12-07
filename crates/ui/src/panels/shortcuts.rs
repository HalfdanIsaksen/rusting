//! Keyboard shortcuts.

use crate::session::{DiscardAction, Session};
use editor::Tool;
use egui::{Key, KeyboardShortcut, Modifiers};

/// New document.
pub const NEW: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
/// Open a document.
pub const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
/// Save.
pub const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
/// Save under a new name.
pub const SAVE_AS: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::S);
/// Undo.
pub const UNDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
/// Redo.
pub const REDO: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);
/// Redo (Windows/Linux habit).
pub const REDO_ALT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
/// Select everything on the active layer's current drawing.
pub const SELECT_ALL: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::A);
/// Duplicate the frame under the playhead.
pub const DUPLICATE_FRAME: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::D);
/// Insert a blank frame after the playhead (F5, as in most animation tools).
pub const INSERT_FRAME: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F5);
/// Remove the selected frames, or the frame under the playhead.
pub const DELETE_FRAMES: KeyboardShortcut = KeyboardShortcut::new(Modifiers::SHIFT, Key::F5);
/// Turn the canvas selection (or the selected layers and frames) into an
/// object (F8, as in Flash and Animate).
pub const CONVERT_TO_OBJECT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F8);
/// Copy the canvas selection. The keys reach the app as an
/// [`egui::Event::Copy`]; the constant is for menu labels.
pub const COPY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::C);
/// Cut the canvas selection (an [`egui::Event::Cut`]).
pub const CUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::X);
/// Paste copied items in place (an [`egui::Event::Paste`]).
pub const PASTE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::V);
/// Quit.
pub const QUIT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Q);

/// Show or hide the tool strip.
pub const TOGGLE_TOOLBAR: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Num1);
/// Show or hide the timeline.
pub const TOGGLE_TIMELINE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Num2);
/// Show or hide the tool settings panel.
pub const TOGGLE_TOOL_SETTINGS: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Num3);
/// Show or hide the library panel.
pub const TOGGLE_LIBRARY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Num4);

/// Handles global shortcuts. Plain-key shortcuts are skipped while a text
/// field has keyboard focus. While the text tool takes typing
/// ([`crate::ToolController::is_typing`]) the keyboard goes to the text
/// instead (see [`type_on_canvas`]): only the Cmd/Ctrl shortcuts for files
/// and panels still work, and they commit the text first.
pub fn handle(ctx: &egui::Context, session: &mut Session) {
    let typing = ctx.egui_wants_keyboard_input();
    let modal_open = session.dialog().is_some() || session.resize_canvas.is_some();

    // Most specific first: Shift+Cmd+S before Cmd+S (egui ignores extra Shift).
    let (save_as, save, new, open, quit, toolbar, timeline, tool_settings, library) = ctx
        .input_mut(|i| {
            (
                i.consume_shortcut(&SAVE_AS),
                i.consume_shortcut(&SAVE),
                i.consume_shortcut(&NEW),
                i.consume_shortcut(&OPEN),
                i.consume_shortcut(&QUIT),
                i.consume_shortcut(&TOGGLE_TOOLBAR),
                i.consume_shortcut(&TOGGLE_TIMELINE),
                i.consume_shortcut(&TOGGLE_TOOL_SETTINGS),
                i.consume_shortcut(&TOGGLE_LIBRARY),
            )
        });
    if !modal_open {
        if save_as || save || new || open || quit {
            session.commit_text();
        }
        session.view.toolbar ^= toolbar;
        session.view.timeline ^= timeline;
        session.view.tool_settings ^= tool_settings;
        session.view.library ^= library;
        if save_as {
            session.save_as();
        } else if save {
            session.save();
        }
        if new {
            session.request(DiscardAction::New);
        }
        if open {
            session.request(DiscardAction::Open);
        }
        if quit {
            session.request(DiscardAction::Quit);
        }
    }
    if typing || modal_open {
        return;
    }
    if session.tools.is_typing() {
        type_on_canvas(ctx, session);
        return;
    }

    let (redo, undo) = ctx.input_mut(|i| {
        let redo = i.consume_shortcut(&REDO) | i.consume_shortcut(&REDO_ALT);
        (redo, i.consume_shortcut(&UNDO))
    });
    if redo {
        session.redo();
    } else if undo {
        session.undo();
    }
    if ctx.input_mut(|i| i.consume_shortcut(&DUPLICATE_FRAME)) {
        session.duplicate_frame();
    }
    clipboard_events(ctx, session);
    // Shift+F5 first: egui ignores an extra Shift when matching F5.
    let (delete_frames, insert_frame) = ctx.input_mut(|i| {
        (
            i.consume_shortcut(&DELETE_FRAMES),
            i.consume_shortcut(&INSERT_FRAME),
        )
    });
    if delete_frames {
        session.delete_frames();
    } else if insert_frame {
        session.insert_frame();
    }

    let gesture = session.tools.is_active();
    if ctx.input_mut(|i| i.consume_shortcut(&SELECT_ALL)) && !gesture {
        if !session.state.tool.uses_selection() {
            session.state.tool = Tool::Select;
        }
        session.select_all();
    }
    if ctx.input_mut(|i| i.consume_shortcut(&CONVERT_TO_OBJECT)) && !gesture {
        if session.tools.selection_at().is_some() {
            session.convert_selection_to_object();
        } else if session.frame_selection().is_some() {
            session.convert_layers_to_object();
        } else {
            session.set_error(
                "Convert to Object: select items on the canvas, or layers and frames in the \
                 timeline",
            );
        }
    }
    // With a selection (items or an object), arrows nudge it instead of
    // moving the playhead.
    let selecting = session.state.tool.uses_selection()
        && (!session.tools.selection().is_empty() || session.tools.selected_instance().is_some());
    let (select, lasso, transform, escape, delete, shift) = ctx.input(|i| {
        (
            i.modifiers.is_none() && i.key_pressed(Key::V),
            i.modifiers.is_none() && i.key_pressed(Key::L),
            i.modifiers.is_none() && i.key_pressed(Key::Q),
            i.key_pressed(Key::Escape),
            i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace),
            i.modifiers.shift,
        )
    });
    if escape && !gesture {
        session.clear_selection();
    }
    if delete && selecting && !gesture {
        session.delete_selection();
    } else if delete && session.frame_selection().is_some() && !gesture {
        session.delete_frames();
    }
    let (
        brush,
        eraser,
        fill,
        rectangle,
        ellipse,
        eyedropper,
        text,
        left,
        right,
        up,
        down,
        space_down,
        space_up,
    ) = ctx.input_mut(|i| {
        let plain = i.modifiers.is_none();
        let space = |want_pressed: bool| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { key: Key::Space, pressed, repeat: false, .. }
                        if *pressed == want_pressed
                )
            })
        };
        let result = (
            plain && i.key_pressed(Key::B),
            plain && i.key_pressed(Key::E),
            plain && i.key_pressed(Key::K),
            plain && i.key_pressed(Key::R),
            plain && i.key_pressed(Key::O),
            plain && i.key_pressed(Key::I),
            plain && i.key_pressed(Key::T),
            i.num_presses(Key::ArrowLeft),
            i.num_presses(Key::ArrowRight),
            i.num_presses(Key::ArrowUp),
            i.num_presses(Key::ArrowDown),
            space(true),
            space(false),
        );
        // Space belongs to playback and panning, not to a focused button.
        i.events.retain(|e| {
            !matches!(
                e,
                egui::Event::Key {
                    key: Key::Space,
                    ..
                }
            )
        });
        result
    });
    if !gesture {
        if select {
            session.state.tool = Tool::Select;
        }
        if lasso {
            session.state.tool = Tool::Lasso;
        }
        if transform {
            session.state.tool = Tool::Transform;
        }
        if brush {
            session.state.tool = Tool::Brush;
        }
        if eraser {
            session.state.tool = Tool::Eraser;
        }
        if fill {
            session.state.tool = Tool::Fill;
        }
        if rectangle {
            session.state.tool = Tool::Rectangle;
        }
        if ellipse {
            session.state.tool = Tool::Ellipse;
        }
        if eyedropper {
            session.state.tool = Tool::Eyedropper;
        }
        if text {
            session.state.tool = Tool::Text;
        }
    }
    if selecting {
        let step = if shift { 10.0 } else { 1.0 };
        let dx = right as f32 - left as f32;
        let dy = down as f32 - up as f32;
        if !gesture && (dx != 0.0 || dy != 0.0) {
            session.nudge_selection(document::animation_core::Vec2::new(dx, dy) * step);
        }
        return finish_space(session, space_down, space_up, gesture);
    }
    let steps = right as i64 - left as i64;
    if steps != 0 && !gesture {
        session.playback.pause();
        session.step(steps);
    }
    if up > 0 && !gesture {
        session.playback.pause();
        session.jump_to_key(false);
    }
    if down > 0 && !gesture {
        session.playback.pause();
        session.jump_to_key(true);
    }
    finish_space(session, space_down, space_up, gesture);
}

/// Feeds this frame's typing to the text tool and removes every key, text
/// and paste event, so no canvas shortcut (tool keys, Space, Delete, F,
/// arrows) and no widget sees them. Enter starts a new line,
/// Cmd/Ctrl+Enter commits, Esc cancels, Backspace deletes the last
/// character.
fn type_on_canvas(ctx: &egui::Context, session: &mut Session) {
    ctx.input_mut(|i| {
        let events = std::mem::take(&mut i.events);
        for event in events {
            match event {
                egui::Event::Text(text) | egui::Event::Paste(text) => session.type_text(&text),
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => match key {
                    Key::Backspace => session.text_backspace(),
                    Key::Enter if modifiers.command => session.commit_text(),
                    Key::Enter => session.type_text("\n"),
                    Key::Escape => session.cancel_text(),
                    _ => {}
                },
                egui::Event::Key { .. } | egui::Event::Copy | egui::Event::Cut => {}
                other => i.events.push(other),
            }
        }
    });
}

/// Cmd/Ctrl+C, X and V arrive as clipboard events, not key presses: copy,
/// cut or paste canvas items, or copy selected timeline frames (see [`crate::clipboard`]). A paste of text
/// some other app put on the clipboard is ignored.
fn clipboard_events(ctx: &egui::Context, session: &mut Session) {
    #[derive(PartialEq)]
    enum Action {
        Copy,
        Cut,
        Paste,
    }
    let mut actions = Vec::new();
    ctx.input_mut(|i| {
        i.events.retain(|event| {
            let action = match event {
                egui::Event::Copy => Action::Copy,
                egui::Event::Cut => Action::Cut,
                egui::Event::Paste(text) if text.trim() == crate::clipboard::CLIPBOARD_MARKER => {
                    Action::Paste
                }
                _ => return true,
            };
            actions.push(action);
            false
        });
    });
    if session.tools.is_active() {
        return;
    }
    for action in actions {
        match action {
            Action::Copy => {
                let copied = if session.frame_selection().is_some() {
                    session.copy_frames()
                } else {
                    session.copy_selection()
                };
                if copied {
                    ctx.copy_text(crate::clipboard::CLIPBOARD_MARKER.to_owned());
                }
            }
            Action::Cut => {
                if session.cut_selection() {
                    ctx.copy_text(crate::clipboard::CLIPBOARD_MARKER.to_owned());
                }
            }
            Action::Paste => session.paste(),
        }
    }
}

/// Space is also "hold to pan" on the canvas: toggle playback on release,
/// unless the canvas used it for panning.
fn finish_space(session: &mut Session, space_down: bool, space_up: bool, gesture: bool) {
    if space_down {
        session.space_panned = false;
    }
    if space_up && !session.space_panned && !gesture {
        session.toggle_playback();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use document::animation_core::FrameIndex;
    use document::timeline::Keyframe;

    fn press(session: &mut Session, shortcut: KeyboardShortcut) {
        let ctx = egui::Context::default();
        let event = |pressed| egui::Event::Key {
            key: shortcut.logical_key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: shortcut.modifiers,
        };
        let input = egui::RawInput {
            events: vec![event(true), event(false)],
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| handle(ui.ctx(), session));
        output.textures_delta.clear();
    }

    #[test]
    fn view_shortcuts_toggle_panels() {
        let mut s = Session::new();
        press(&mut s, TOGGLE_TOOLBAR);
        assert!(!s.view.toolbar);
        assert!(s.view.timeline);
        press(&mut s, TOGGLE_TIMELINE);
        assert!(!s.view.timeline);
        press(&mut s, TOGGLE_TOOL_SETTINGS);
        assert!(!s.view.tool_settings);
        press(&mut s, TOGGLE_LIBRARY);
        assert!(!s.view.library);
        press(&mut s, TOGGLE_TOOLBAR);
        press(&mut s, TOGGLE_TIMELINE);
        press(&mut s, TOGGLE_TOOL_SETTINGS);
        press(&mut s, TOGGLE_LIBRARY);
        assert_eq!(s.view, crate::session::ViewSettings::default());
    }

    #[test]
    fn q_picks_the_transform_tool_and_keeps_the_selection() {
        let mut s = Session::new();
        s.state.tool = Tool::Select;
        press(&mut s, KeyboardShortcut::new(Modifiers::NONE, Key::Q));
        assert_eq!(s.state.tool, Tool::Transform);
        press(&mut s, SELECT_ALL);
        assert_eq!(
            s.state.tool,
            Tool::Transform,
            "Cmd+A keeps the transform tool"
        );
        press(&mut s, KeyboardShortcut::new(Modifiers::NONE, Key::V));
        assert_eq!(s.state.tool, Tool::Select);
    }

    /// Sends `events` through one UI frame of [`handle`].
    fn send(session: &mut Session, events: Vec<egui::Event>) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| handle(ui.ctx(), session));
        output.textures_delta.clear();
    }

    fn key(key: Key, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn typing_session() -> Session {
        let mut s = Session::new();
        s.state.tool = Tool::Text;
        assert!(s.pointer_down(document::animation_core::Vec2::new(20.0, 20.0), 1.0));
        assert!(s.tools.is_typing());
        s
    }

    #[test]
    fn typing_goes_to_the_text_not_to_shortcuts() {
        let mut s = typing_session();
        let frame = s.current_frame();
        // "b", "e" and space would pick the brush, the eraser and play.
        send(
            &mut s,
            vec![
                egui::Event::Text("be".into()),
                key(Key::B, Modifiers::NONE),
                key(Key::E, Modifiers::NONE),
                key(Key::Space, Modifiers::NONE),
                egui::Event::Text(" x".into()),
                key(Key::ArrowRight, Modifiers::NONE),
                key(Key::Delete, Modifiers::NONE),
            ],
        );
        assert_eq!(s.state.tool, Tool::Text);
        assert!(!s.playback.is_playing());
        assert_eq!(s.current_frame(), frame);
        assert_eq!(s.tools.typed_text(), Some("be x"));
        // Backspace deletes; Enter is a new line; Cmd+Z does not undo.
        send(
            &mut s,
            vec![
                key(Key::Backspace, Modifiers::NONE),
                key(Key::Enter, Modifiers::NONE),
                egui::Event::Text("y".into()),
                key(Key::Z, Modifiers::COMMAND),
            ],
        );
        assert_eq!(s.tools.typed_text(), Some("be \ny"));
        assert!(!s.history.can_undo());
    }

    #[test]
    fn cmd_enter_commits_and_escape_cancels() {
        let mut s = typing_session();
        send(&mut s, vec![egui::Event::Text("Hi".into())]);
        send(&mut s, vec![key(Key::Enter, Modifiers::COMMAND)]);
        assert!(!s.tools.is_typing());
        assert_eq!(s.history.undo_label(), Some("Text"));

        let mut s = typing_session();
        send(&mut s, vec![egui::Event::Text("Hi".into())]);
        send(&mut s, vec![key(Key::Escape, Modifiers::NONE)]);
        assert!(!s.tools.is_typing());
        assert!(!s.history.can_undo());
        // Shortcuts work again once typing ends.
        send(&mut s, vec![key(Key::B, Modifiers::NONE)]);
        assert_eq!(s.state.tool, Tool::Brush);
    }

    #[test]
    fn t_picks_the_text_tool() {
        let mut s = Session::new();
        press(&mut s, KeyboardShortcut::new(Modifiers::NONE, Key::T));
        assert_eq!(s.state.tool, Tool::Text);
    }

    #[test]
    fn copy_and_paste_events_paste_on_another_frame() {
        let mut s = Session::new();
        let layer = s.state.active_layer.unwrap();
        s.state.tool = Tool::Brush;
        s.pointer_down(document::animation_core::Vec2::new(5.0, 5.0), 1.0);
        s.pointer_move(document::animation_core::Vec2::new(40.0, 30.0));
        s.pointer_up();
        s.state.tool = Tool::Select;
        s.select_all();
        send(&mut s, vec![egui::Event::Copy]);
        s.execute(Box::new(editor::commands::AddKeyframe::new(
            layer,
            FrameIndex(3),
            editor::commands::KeyframeKind::Empty,
        )))
        .unwrap();
        s.set_frame(FrameIndex(3));
        // Text from another app is not a paste of canvas items.
        send(&mut s, vec![egui::Event::Paste("hello".into())]);
        assert!(s.tools.selection().is_empty());
        send(
            &mut s,
            vec![egui::Event::Paste(
                crate::clipboard::CLIPBOARD_MARKER.into(),
            )],
        );
        assert_eq!(s.tools.selection().len(), 1);
        assert_eq!(s.tools.selection_at(), Some((layer, FrameIndex(3))));
    }

    #[test]
    fn view_shortcuts_do_not_clash() {
        let all = [
            NEW, OPEN, SAVE, SAVE_AS, UNDO, REDO, REDO_ALT, SELECT_ALL, QUIT,
        ];
        for view in [
            TOGGLE_TOOLBAR,
            TOGGLE_TIMELINE,
            TOGGLE_TOOL_SETTINGS,
            TOGGLE_LIBRARY,
            DUPLICATE_FRAME,
            COPY,
            CUT,
            PASTE,
        ] {
            assert!(all.iter().all(|s| s.logical_key != view.logical_key));
        }
    }

    #[test]
    fn f5_inserts_and_shift_f5_deletes_a_frame() {
        let mut s = Session::new();
        let count = s.document.frame_count;
        let layer = s.state.active_layer.unwrap();
        s.execute(Box::new(editor::commands::AddKeyframe::new(
            layer,
            FrameIndex(0),
            editor::commands::KeyframeKind::Drawing,
        )))
        .unwrap();
        s.set_frame(FrameIndex(2));
        press(&mut s, INSERT_FRAME);
        assert_eq!(s.document.frame_count, count, "inserting keeps the length");
        assert_eq!(s.current_frame(), FrameIndex(3));
        let undos = s.history.undo_len();
        press(&mut s, DELETE_FRAMES);
        assert_eq!(s.history.undo_len(), undos + 1);
        assert_eq!(s.document.frame_count, count, "deleting keeps the length");
        s.select_frames_to(FrameIndex(0));
        press(&mut s, KeyboardShortcut::new(Modifiers::NONE, Key::Delete));
        assert_eq!(s.document.frame_count, count);
        assert_eq!(s.frame_selection(), None);
        // Five frames were removed from the layer, so it ends five early.
        let track = s.document.track(layer).unwrap();
        let (end, key) = track.keys().last().unwrap();
        assert_eq!((end, key), (FrameIndex(count - 5), &Keyframe::Empty));
    }

    #[test]
    fn cmd_d_duplicates_the_current_frame_and_undo_reverts() {
        let mut s = Session::new();
        let count = s.document.frame_count;
        s.set_frame(FrameIndex(2));
        let layer = s.state.active_layer.unwrap();
        press(&mut s, DUPLICATE_FRAME);
        assert_eq!(
            s.document.frame_count, count,
            "duplicating keeps the length"
        );
        assert_eq!(s.current_frame(), FrameIndex(3));
        assert!(
            s.document
                .track(layer)
                .unwrap()
                .key_at(FrameIndex(3))
                .is_some()
        );
        press(&mut s, UNDO);
        assert!(
            s.document
                .track(layer)
                .unwrap()
                .key_at(FrameIndex(3))
                .is_none()
        );
    }
}
