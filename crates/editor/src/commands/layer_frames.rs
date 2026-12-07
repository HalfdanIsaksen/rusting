//! Frame edits that act on one layer only and keep the animation length.

use super::{drawing_layer, editable_layer, frame_in_range};
use crate::{Command, CommandError};
use animation_core::{DrawingId, FrameIndex, FrameRange, LayerId};
use document::Document;
use document::drawing::DrawingContent;
use document::timeline::{Keyframe, RemovedFrames};
use std::collections::BTreeMap;

/// The layers of `layers` that frame edits may change: drawing layers that
/// are not locked. Fails with [`CommandError::LayerLocked`] if none are left.
fn editable_layers(doc: &Document, layers: &[LayerId]) -> Result<Vec<LayerId>, CommandError> {
    let editable: Vec<LayerId> = layers
        .iter()
        .copied()
        .filter(|&id| editable_layer(doc, id).is_ok() && doc.track(id).is_some())
        .collect();
    if editable.is_empty() {
        Err(CommandError::LayerLocked)
    } else {
        Ok(editable)
    }
}

/// Fails unless `range` is a non-empty span inside the animation.
fn range_in_animation(doc: &Document, range: FrameRange) -> Result<(), CommandError> {
    if range.is_empty() || range.end.0 > doc.frame_count {
        Err(CommandError::FrameOutOfRange {
            frame: range.end,
            frame_count: doc.frame_count,
        })
    } else {
        Ok(())
    }
}

/// Fails with [`CommandError::NoRoomOnLayer`] if shifting the keys of
/// `layer` at or after `at` one frame right would push one past the end.
fn room_to_shift(doc: &Document, layer: LayerId, at: FrameIndex) -> Result<bool, CommandError> {
    let track = doc.track(layer).ok_or(CommandError::LayerNotFound)?;
    match track.keys().last() {
        Some((last, _)) if last >= at => {
            if last.0.saturating_add(1) < doc.frame_count {
                Ok(true)
            } else {
                Err(CommandError::NoRoomOnLayer)
            }
        }
        _ => Ok(false),
    }
}

/// Duplicates the frame at `frame` on one layer: the next frame gets a key
/// showing the same picture.
///
/// - A drawing is deep-copied (new drawing, stroke and fill IDs).
/// - An object gets an instance key that shows the same object frame again.
/// - Nothing (an empty key or no key yet) gives an empty key.
///
/// If the next frame already has a key, the layer's keys from there on move
/// one frame right to make room; other layers and the animation length are
/// left alone. Fails if the next frame is past the end, or if a key would be
/// pushed past it.
#[derive(Debug)]
pub struct DuplicateLayerFrame {
    layer: LayerId,
    frame: FrameIndex,
    /// The copy, built on the first apply and reused on redo.
    copy: Option<(DrawingId, DrawingContent)>,
    /// Whether later keys were moved right.
    shifted: bool,
}

impl DuplicateLayerFrame {
    /// Creates the command for `frame` on `layer`.
    pub fn new(layer: LayerId, frame: FrameIndex) -> Self {
        Self {
            layer,
            frame,
            copy: None,
            shifted: false,
        }
    }

    /// The frame this command keys (right after the duplicated one).
    pub fn new_frame(&self) -> FrameIndex {
        FrameIndex(self.frame.0.saturating_add(1))
    }

    /// The new drawing, once the command has been applied to a drawing frame.
    pub fn copy(&self) -> Option<DrawingId> {
        self.copy.as_ref().map(|(id, _)| *id)
    }
}

impl Command for DuplicateLayerFrame {
    fn label(&self) -> &str {
        "Duplicate Frame"
    }

    fn apply(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        editable_layer(doc, self.layer)?;
        frame_in_range(doc, self.frame)?;
        let new = self.new_frame();
        frame_in_range(doc, new)?;
        let track = doc.track(self.layer).ok_or(CommandError::LayerNotFound)?;
        let shift = track.key_at(new).is_some();
        if shift {
            room_to_shift(doc, self.layer, new)?;
        }

        let key = if let Some(source) = doc.drawing_at(self.layer, self.frame) {
            let copy = match self.copy.take() {
                Some(copy) => copy,
                None => (
                    DrawingId::new(),
                    doc.drawing(source)
                        .ok_or(CommandError::DrawingNotFound)?
                        .duplicate(),
                ),
            };
            let key = Keyframe::Drawing(copy.0);
            doc.insert_drawing(copy.0, copy.1.clone());
            self.copy = Some(copy);
            key
        } else if let Some((at, key)) = track.displayed_instance(self.frame) {
            // Inside a motion tween, the copy shows what this frame
            // displays (ADR-019).
            let length = doc.symbol(key.symbol).map_or(1, |s| s.frame_count);
            Keyframe::Instance(key.advanced(self.frame.0 - at.0, length))
        } else {
            Keyframe::Empty
        };

        let track = doc
            .track_mut(self.layer)
            .ok_or(CommandError::LayerNotFound)?;
        if shift {
            track
                .insert_frames(new, 1)
                .map_err(|_| CommandError::FrameLimit)?;
        }
        track.set_key(new, key);
        self.shifted = shift;
        Ok(())
    }

    fn undo(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        let new = self.new_frame();
        let track = doc
            .track_mut(self.layer)
            .ok_or(CommandError::LayerNotFound)?;
        track
            .remove_key(new)
            .ok_or(CommandError::KeyframeNotFound(new))?;
        if self.shifted {
            track.remove_frames(new, 1);
        }
        if let Some((id, _)) = &self.copy {
            doc.remove_drawing(*id)
                .ok_or(CommandError::DrawingNotFound)?;
        }
        Ok(())
    }
}

/// Inserts a blank frame at `at` on one layer: the exposure covering the
/// frame before gets one frame longer and the layer's later keys move right.
/// Other layers and the animation length are left alone; fails if a key
/// would be pushed past the end.
#[derive(Debug)]
pub struct InsertLayerFrame {
    layer: LayerId,
    at: FrameIndex,
    shifted: bool,
}

impl InsertLayerFrame {
    /// Creates the command.
    pub fn new(layer: LayerId, at: FrameIndex) -> Self {
        Self {
            layer,
            at,
            shifted: false,
        }
    }
}

impl Command for InsertLayerFrame {
    fn label(&self) -> &str {
        "Insert Frame"
    }

    fn apply(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        editable_layer(doc, self.layer)?;
        frame_in_range(doc, self.at)?;
        self.shifted = room_to_shift(doc, self.layer, self.at)?;
        if self.shifted {
            doc.track_mut(self.layer)
                .ok_or(CommandError::LayerNotFound)?
                .insert_frames(self.at, 1)
                .map_err(|_| CommandError::FrameLimit)?;
        }
        Ok(())
    }

    fn undo(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        if self.shifted {
            doc.track_mut(self.layer)
                .ok_or(CommandError::LayerNotFound)?
                .remove_frames(self.at, 1);
        }
        Ok(())
    }
}

/// What [`RemoveLayerFrames`] took out of one layer.
#[derive(Debug)]
struct LayerRemoval {
    layer: LayerId,
    removed: RemovedFrames,
    /// A removed key whose exposure ran past the range was put back at the
    /// range start, so the frames after the range keep their picture.
    carried: bool,
    /// An empty key was added where the layer's frames now end.
    ended: Option<FrameIndex>,
}

/// Removes a range of frames on some layers: keys inside it are dropped and
/// the layer's later keys move left to close the gap. The layer's frames end
/// that many frames earlier (an empty key marks the new end); other layers,
/// the animation length, tags and audio clips are left alone. Locked and
/// audio layers are skipped.
#[derive(Debug)]
pub struct RemoveLayerFrames {
    layers: Vec<LayerId>,
    range: FrameRange,
    removals: Vec<LayerRemoval>,
}

impl RemoveLayerFrames {
    /// Creates the command.
    pub fn new(layers: Vec<LayerId>, range: FrameRange) -> Self {
        Self {
            layers,
            range,
            removals: Vec::new(),
        }
    }
}

impl Command for RemoveLayerFrames {
    fn label(&self) -> &str {
        "Remove Frames"
    }

    fn apply(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        range_in_animation(doc, self.range)?;
        let layers = editable_layers(doc, &self.layers)?;
        let FrameRange { start, end } = self.range;
        let len = self.range.len();
        let frame_count = doc.frame_count;
        let tail = FrameIndex(frame_count - len);
        self.removals.clear();
        for layer in layers {
            let Some(track) = doc.track_mut(layer) else {
                continue;
            };
            let held_past = end.0 < frame_count && track.key_at(end).is_none();
            let removed = track.remove_frames(start, len);
            let carried = match removed.keys.last() {
                Some(&(_, key)) if held_past => {
                    track.set_key(start, key);
                    true
                }
                _ => false,
            };
            // The frames pulled in at the end show nothing.
            let shows_at_tail = track
                .exposed_key(tail)
                .is_some_and(|(at, key)| at < tail && *key != Keyframe::Empty);
            let ended = shows_at_tail.then(|| {
                track.set_key(tail, Keyframe::Empty);
                tail
            });
            self.removals.push(LayerRemoval {
                layer,
                removed,
                carried,
                ended,
            });
        }
        Ok(())
    }

    fn undo(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        for removal in self.removals.drain(..).rev() {
            let track = doc
                .track_mut(removal.layer)
                .ok_or(CommandError::LayerNotFound)?;
            if let Some(at) = removal.ended {
                track.remove_key(at);
            }
            if removal.carried {
                track.remove_key(self.range.start);
            }
            track.restore_frames(&removal.removed);
        }
        Ok(())
    }
}

/// Moves the keys inside a range of frames to start at `to`, on some layers
/// only. Frames are not added or removed, and other layers, tags and audio
/// clips stay where they are. Locked and audio layers are skipped.
///
/// Fails with [`CommandError::KeyframeExists`] if a key outside the range
/// sits where a moved key would land, so a move never replaces a drawing.
#[derive(Debug)]
pub struct MoveLayerFrames {
    layers: Vec<LayerId>,
    range: FrameRange,
    to: FrameIndex,
    /// The layers actually moved, kept for undo.
    moved: Vec<LayerId>,
}

impl MoveLayerFrames {
    /// Creates the command.
    pub fn new(layers: Vec<LayerId>, range: FrameRange, to: FrameIndex) -> Self {
        Self {
            layers,
            range,
            to,
            moved: Vec::new(),
        }
    }

    /// Where the range lands.
    pub fn target(&self) -> FrameRange {
        FrameRange::new(
            self.to,
            FrameIndex(self.to.0.saturating_add(self.range.len())),
        )
    }

    /// The first key outside the range, on the layers that move, that
    /// blocks the move, if any.
    pub fn blocked_by(&self, doc: &Document) -> Option<FrameIndex> {
        let target = self.target();
        self.layers
            .iter()
            .filter(|&&id| doc.layers().is_editable(id))
            .filter_map(|&id| doc.track(id))
            .find_map(|track| {
                track
                    .keys()
                    .map(|(f, _)| f)
                    .find(|f| target.contains(*f) && !self.range.contains(*f))
            })
    }
}

/// Moves the keys of `layers` inside `range` to start at `to`. The caller
/// has checked that nothing is in the way.
fn move_keys(doc: &mut Document, layers: &[LayerId], range: FrameRange, to: FrameIndex) {
    for &layer in layers {
        let Some(track) = doc.track_mut(layer) else {
            continue;
        };
        let moved: Vec<(FrameIndex, Keyframe)> = track
            .keys()
            .filter(|(f, _)| range.contains(*f))
            .map(|(f, k)| (f, *k))
            .collect();
        for &(f, _) in &moved {
            track.remove_key(f);
        }
        for (f, key) in moved {
            track.set_key(FrameIndex(f.0 - range.start.0 + to.0), key);
        }
    }
}

impl Command for MoveLayerFrames {
    fn label(&self) -> &str {
        "Move Frames"
    }

    fn apply(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        range_in_animation(doc, self.range)?;
        range_in_animation(doc, self.target())?;
        let layers = editable_layers(doc, &self.layers)?;
        if let Some(frame) = self.blocked_by(doc) {
            return Err(CommandError::KeyframeExists(frame));
        }
        move_keys(doc, &layers, self.range, self.to);
        self.moved = layers;
        Ok(())
    }

    fn undo(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        move_keys(doc, &self.moved, self.target(), self.range.start);
        Ok(())
    }
}

/// What [`ReverseLayerFrames`] or [`PasteLayerFrames`] did to one layer, so
/// undo and redo can put it back exactly.
#[derive(Debug)]
struct LayerRewrite {
    layer: LayerId,
    /// The keys inside the range and at its end, before the reverse.
    before: Vec<(FrameIndex, Keyframe)>,
    /// The same frames after it.
    after: Vec<(FrameIndex, Keyframe)>,
    /// Drawings copied so no two keys share one.
    copies: Vec<(DrawingId, DrawingContent)>,
}

/// Reverses the order of the frames in a range, on some layers only: the
/// last frame becomes the first and so on, the middle staying in place.
/// Held frames keep their length. The frames after the range keep their
/// picture, and other layers, tags and audio clips are left alone. Locked
/// and audio layers are skipped.
///
/// A drawing that ends up on more than one key (one held from before the
/// range, or held across frames that now come apart) is copied, so editing
/// one frame never changes another.
#[derive(Debug)]
pub struct ReverseLayerFrames {
    layers: Vec<LayerId>,
    range: FrameRange,
    reversals: Vec<LayerRewrite>,
}

impl ReverseLayerFrames {
    /// Creates the command.
    pub fn new(layers: Vec<LayerId>, range: FrameRange) -> Self {
        Self {
            layers,
            range,
            reversals: Vec::new(),
        }
    }
}

/// What a key shows: an empty key shows the same as no key.
fn shown(key: Option<Keyframe>) -> Option<Keyframe> {
    key.filter(|k| *k != Keyframe::Empty)
}

/// What `layer` shows on each frame of `range` (`None`: nothing).
fn exposed_frames(doc: &Document, layer: LayerId, range: FrameRange) -> Vec<Option<Keyframe>> {
    let Some(track) = doc.track(layer) else {
        return Vec::new();
    };
    (range.start.0..range.end.0)
        .map(|f| track.exposed_key(FrameIndex(f)).map(|(_, k)| *k))
        .collect()
}

/// Builds the keys that make `layer` show `frames` from `range.start` on,
/// without changing the document. The frame after the range keeps its
/// picture. Drawings come from `pool` and are always copied when it is
/// given; otherwise they come from the document and are copied only when
/// one would be on two keys.
fn plan_frames(
    doc: &Document,
    layer: LayerId,
    range: FrameRange,
    frames: &[Option<Keyframe>],
    pool: Option<&BTreeMap<DrawingId, DrawingContent>>,
) -> Option<LayerRewrite> {
    let track = doc.track(layer)?;
    let FrameRange { start, end } = range;
    let exposed = |f: FrameIndex| track.exposed_key(f).map(|(_, k)| *k);
    let in_or_end = |f: FrameIndex| range.contains(f) || f == end;
    let before: Vec<(FrameIndex, Keyframe)> = track
        .keys()
        .filter(|(f, _)| in_or_end(*f))
        .map(|(f, k)| (f, *k))
        .collect();

    let mut after = Vec::new();
    let mut prev = start.0.checked_sub(1).and_then(|f| exposed(FrameIndex(f)));
    // Pasted frames always start their own key, and the frame after them
    // gets its own key back.
    let pasting = pool.is_some();
    for (i, key) in frames.iter().enumerate() {
        if shown(*key) != shown(prev) || (pasting && i == 0) {
            after.push((
                FrameIndex(start.0 + i as u32),
                key.unwrap_or(Keyframe::Empty),
            ));
        }
        prev = *key;
    }
    // The frame after the range keeps showing what it showed.
    if end.0 < doc.frame_count {
        let at_end = exposed(end);
        if shown(at_end) != shown(prev) || (pasting && shown(at_end).is_some()) {
            after.push((end, at_end.unwrap_or(Keyframe::Empty)));
        }
    }

    // Keys outside the range keep their drawings; any other repeat is copied.
    let mut used: Vec<DrawingId> = track
        .keys()
        .filter(|(f, _)| !in_or_end(*f))
        .filter_map(|(_, k)| k.drawing())
        .collect();
    let mut copies = Vec::new();
    for &mut (at, ref mut key) in &mut after {
        let Some(id) = key.drawing() else { continue };
        let from_pool = pool.is_some() && at != end;
        if from_pool || used.contains(&id) {
            let content = match pool {
                Some(pool) if from_pool => pool.get(&id)?,
                _ => doc.drawing(id)?,
            };
            let copy = (DrawingId::new(), content.duplicate());
            *key = Keyframe::Drawing(copy.0);
            copies.push(copy);
        } else {
            used.push(id);
        }
    }
    Some(LayerRewrite {
        layer,
        before,
        after,
        copies,
    })
}

/// Replaces the keys of `layer` inside `range` and at its end with `keys`.
fn set_range_keys(
    doc: &mut Document,
    layer: LayerId,
    range: FrameRange,
    keys: &[(FrameIndex, Keyframe)],
) -> Result<(), CommandError> {
    let track = doc.track_mut(layer).ok_or(CommandError::LayerNotFound)?;
    for f in range.start.0..=range.end.0 {
        track.remove_key(FrameIndex(f));
    }
    for &(f, key) in keys {
        track.set_key(f, key);
    }
    Ok(())
}

impl Command for ReverseLayerFrames {
    fn label(&self) -> &str {
        "Reverse Frames"
    }

    fn apply(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        range_in_animation(doc, self.range)?;
        if self.reversals.is_empty() {
            for layer in editable_layers(doc, &self.layers)? {
                let mut frames = exposed_frames(doc, layer, self.range);
                frames.reverse();
                self.reversals
                    .extend(plan_frames(doc, layer, self.range, &frames, None));
            }
        }
        for r in &self.reversals {
            for (id, content) in &r.copies {
                doc.insert_drawing(*id, content.clone());
            }
            set_range_keys(doc, r.layer, self.range, &r.after)?;
        }
        Ok(())
    }

    fn undo(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        for r in self.reversals.iter().rev() {
            set_range_keys(doc, r.layer, self.range, &r.before)?;
            for (id, _) in &r.copies {
                doc.remove_drawing(*id)
                    .ok_or(CommandError::DrawingNotFound)?;
            }
        }
        Ok(())
    }
}

/// Frames copied from the timeline: what each layer showed on each frame of
/// the copied range, with their own copy of every drawing, so later edits
/// don't change what gets pasted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CopiedFrames {
    /// One row per copied layer, top layer first.
    rows: Vec<Vec<Option<Keyframe>>>,
    drawings: BTreeMap<DrawingId, DrawingContent>,
}

impl CopiedFrames {
    /// Copies `range` of the drawing layers among `layers` (audio layers
    /// are left out). Locked layers can be copied.
    pub fn from_document(doc: &Document, layers: &[LayerId], range: FrameRange) -> Self {
        let rows: Vec<Vec<Option<Keyframe>>> = layers
            .iter()
            .filter(|&&id| drawing_layer(doc, id).is_ok())
            .map(|&id| exposed_frames(doc, id, range))
            .filter(|row| !row.is_empty())
            .collect();
        let drawings = rows
            .iter()
            .flatten()
            .filter_map(|k| k.and_then(|k| k.drawing()))
            .filter_map(|id| Some((id, doc.drawing(id)?.clone())))
            .collect();
        Self { rows, drawings }
    }

    /// How many layers were copied.
    pub fn layer_count(&self) -> usize {
        self.rows.len()
    }

    /// How many frames were copied.
    pub fn frame_count(&self) -> u32 {
        self.rows.first().map_or(0, |r| r.len() as u32)
    }

    /// Whether nothing was copied.
    pub fn is_empty(&self) -> bool {
        self.frame_count() == 0
    }
}

/// Pastes copied frames from `at` on, the first copied layer onto the
/// first of `layers`, the second onto the second and so on. The frames they
/// cover are replaced, cut short at the end of the animation; the frame
/// after keeps its picture. Every pasted drawing is a new copy. Locked and
/// audio target layers are skipped.
#[derive(Debug)]
pub struct PasteLayerFrames {
    layers: Vec<LayerId>,
    at: FrameIndex,
    copied: CopiedFrames,
    pasted: Vec<LayerRewrite>,
}

impl PasteLayerFrames {
    /// Creates the command.
    pub fn new(layers: Vec<LayerId>, at: FrameIndex, copied: CopiedFrames) -> Self {
        Self {
            layers,
            at,
            copied,
            pasted: Vec::new(),
        }
    }

    /// The frames the paste covers in a document `frame_count` frames long.
    pub fn target(&self, frame_count: u32) -> FrameRange {
        let end = self.at.0.saturating_add(self.copied.frame_count());
        FrameRange::new(self.at, FrameIndex(end.min(frame_count)))
    }
}

impl Command for PasteLayerFrames {
    fn label(&self) -> &str {
        "Paste Frames"
    }

    fn apply(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        let range = self.target(doc.frame_count);
        range_in_animation(doc, range)?;
        if self.pasted.is_empty() {
            for (&layer, row) in self.layers.iter().zip(&self.copied.rows) {
                if editable_layer(doc, layer).is_ok() {
                    let row = &row[..range.len() as usize];
                    self.pasted.extend(plan_frames(
                        doc,
                        layer,
                        range,
                        row,
                        Some(&self.copied.drawings),
                    ));
                }
            }
            if self.pasted.is_empty() {
                return Err(CommandError::LayerLocked);
            }
        }
        for r in &self.pasted {
            for (id, content) in &r.copies {
                doc.insert_drawing(*id, content.clone());
            }
            set_range_keys(doc, r.layer, range, &r.after)?;
        }
        Ok(())
    }

    fn undo(&mut self, doc: &mut Document) -> Result<(), CommandError> {
        let range = self.target(doc.frame_count);
        for r in self.pasted.iter().rev() {
            set_range_keys(doc, r.layer, range, &r.before)?;
            for (id, _) in &r.copies {
                doc.remove_drawing(*id)
                    .ok_or(CommandError::DrawingNotFound)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::History;
    use animation_core::Vec2;
    use document::CanvasSize;
    use document::drawing::{BrushStyle, Stroke, StrokePoint, VectorDrawing};

    fn drawing_with_stroke() -> DrawingContent {
        let mut v = VectorDrawing::new();
        v.push_stroke(Stroke::new(
            vec![
                StrokePoint::new(Vec2::ZERO),
                StrokePoint::new(Vec2::new(5.0, 5.0)),
            ],
            BrushStyle::default(),
        ));
        DrawingContent::Vector(v)
    }

    fn key_frames(d: &Document, layer: LayerId) -> Vec<u32> {
        d.track(layer).unwrap().keys().map(|(f, _)| f.0).collect()
    }

    /// 24 frames. Layer `a` has drawings at 0 and 3 and an empty key at 6;
    /// layer `b` has one drawing at 2.
    fn sample() -> (Document, LayerId, LayerId) {
        let mut d = Document::new(
            "T",
            CanvasSize {
                width: 10,
                height: 10,
            },
        );
        let a = d.add_layer("A");
        let b = d.add_layer("B");
        let a0 = d.add_drawing(drawing_with_stroke());
        let a3 = d.add_drawing(drawing_with_stroke());
        let b2 = d.add_drawing(drawing_with_stroke());
        let ta = d.track_mut(a).unwrap();
        ta.set_key(FrameIndex(0), Keyframe::Drawing(a0));
        ta.set_key(FrameIndex(3), Keyframe::Drawing(a3));
        ta.set_key(FrameIndex(6), Keyframe::Empty);
        d.track_mut(b)
            .unwrap()
            .set_key(FrameIndex(2), Keyframe::Drawing(b2));
        (d, a, b)
    }

    fn roundtrip(d: &mut Document, cmd: Box<dyn Command>) {
        let before = d.clone();
        let mut h = History::new();
        h.execute(d, cmd).unwrap();
        let after = d.clone();
        h.undo(d).unwrap();
        assert_eq!(*d, before);
        h.redo(d).unwrap();
        assert_eq!(*d, after, "redo gives the same result");
    }

    #[test]
    fn duplicate_keys_the_next_frame_on_one_layer_only() {
        let (mut d, a, b) = sample();
        let mut cmd = DuplicateLayerFrame::new(a, FrameIndex(4));
        cmd.apply(&mut d).unwrap();
        assert_eq!(d.frame_count, 24, "the length stays");
        assert_eq!(key_frames(&d, a), [0, 3, 5, 6], "no shift: 5 had no key");
        assert_eq!(key_frames(&d, b), [2], "other layers are untouched");
        let copy = cmd.copy().unwrap();
        assert_eq!(d.drawing_at(a, FrameIndex(5)), Some(copy));
        assert_ne!(Some(copy), d.drawing_at(a, FrameIndex(4)));
    }

    #[test]
    fn duplicate_onto_a_key_shifts_that_layer() {
        let (mut d, a, b) = sample();
        roundtrip(&mut d, Box::new(DuplicateLayerFrame::new(a, FrameIndex(2))));
        assert_eq!(key_frames(&d, a), [0, 3, 4, 7]);
        assert_eq!(key_frames(&d, b), [2]);
        assert_eq!(d.frame_count, 24);
    }

    #[test]
    fn duplicating_nothing_adds_an_empty_key() {
        let (mut d, a, _) = sample();
        roundtrip(&mut d, Box::new(DuplicateLayerFrame::new(a, FrameIndex(8))));
        assert_eq!(
            d.track(a).unwrap().key_at(FrameIndex(9)),
            Some(&Keyframe::Empty)
        );
    }

    #[test]
    fn duplicate_refuses_the_last_frame_and_full_layers() {
        let (mut d, a, _) = sample();
        let before = d.clone();
        assert!(matches!(
            DuplicateLayerFrame::new(a, FrameIndex(23)).apply(&mut d),
            Err(CommandError::FrameOutOfRange { .. })
        ));
        d.track_mut(a)
            .unwrap()
            .set_key(FrameIndex(23), Keyframe::Empty);
        let full = d.clone();
        assert_eq!(
            DuplicateLayerFrame::new(a, FrameIndex(2)).apply(&mut d),
            Err(CommandError::NoRoomOnLayer)
        );
        assert_eq!(d, full);
        assert_ne!(d, before);
    }

    #[test]
    fn duplicate_refuses_locked_layers() {
        let (mut d, a, _) = sample();
        d.layer_mut(a).unwrap().locked = true;
        assert_eq!(
            DuplicateLayerFrame::new(a, FrameIndex(3)).apply(&mut d),
            Err(CommandError::LayerLocked)
        );
    }

    #[test]
    fn insert_shifts_one_layer_and_keeps_the_length() {
        let (mut d, a, b) = sample();
        roundtrip(&mut d, Box::new(InsertLayerFrame::new(a, FrameIndex(4))));
        assert_eq!(key_frames(&d, a), [0, 3, 7]);
        assert_eq!(key_frames(&d, b), [2]);
        assert_eq!(d.frame_count, 24);
    }

    #[test]
    fn insert_after_the_last_key_changes_nothing() {
        let (mut d, _, b) = sample();
        let before = d.clone();
        roundtrip(&mut d, Box::new(InsertLayerFrame::new(b, FrameIndex(5))));
        assert_eq!(d, before);
    }

    fn range(start: u32, end: u32) -> FrameRange {
        FrameRange::new(FrameIndex(start), FrameIndex(end))
    }

    #[test]
    fn remove_pulls_one_layers_keys_left_and_keeps_the_length() {
        let (mut d, a, b) = sample();
        // a: 0, 3, empty 6. Removing 1..3 pulls 3 → 1 and 6 → 4.
        roundtrip(
            &mut d,
            Box::new(RemoveLayerFrames::new(vec![a], range(1, 3))),
        );
        assert_eq!(key_frames(&d, a), [0, 1, 4]);
        assert_eq!(key_frames(&d, b), [2], "other layers are untouched");
        assert_eq!(d.frame_count, 24);
    }

    #[test]
    fn remove_ends_a_held_layer_earlier() {
        let (mut d, _, b) = sample();
        // b's drawing at 2 is held to the end; removing 5..9 ends it at 20.
        roundtrip(
            &mut d,
            Box::new(RemoveLayerFrames::new(vec![b], range(5, 9))),
        );
        assert_eq!(key_frames(&d, b), [2, 20]);
        assert_eq!(
            d.track(b).unwrap().key_at(FrameIndex(20)),
            Some(&Keyframe::Empty)
        );
    }

    #[test]
    fn remove_keeps_the_picture_after_the_range() {
        let (mut d, a, _) = sample();
        let shown = d.drawing_at(a, FrameIndex(5));
        // Removing 3..5 drops the key at 3, but 5 showed it: it moves to 3.
        roundtrip(
            &mut d,
            Box::new(RemoveLayerFrames::new(vec![a], range(3, 5))),
        );
        assert_eq!(d.drawing_at(a, FrameIndex(3)), shown);
        assert_eq!(key_frames(&d, a), [0, 3, 4]);
    }

    #[test]
    fn remove_skips_locked_layers_and_refuses_if_all_are() {
        let (mut d, a, b) = sample();
        d.layer_mut(a).unwrap().locked = true;
        roundtrip(
            &mut d,
            Box::new(RemoveLayerFrames::new(vec![a, b], range(0, 1))),
        );
        assert_eq!(key_frames(&d, a), [0, 3, 6]);
        assert_eq!(key_frames(&d, b), [1, 23]);
        assert_eq!(
            RemoveLayerFrames::new(vec![a], range(0, 1)).apply(&mut d),
            Err(CommandError::LayerLocked)
        );
    }

    #[test]
    fn move_shifts_only_the_given_layers() {
        let (mut d, a, b) = sample();
        roundtrip(
            &mut d,
            Box::new(MoveLayerFrames::new(vec![b], range(2, 3), FrameIndex(5))),
        );
        assert_eq!(key_frames(&d, b), [5]);
        assert_eq!(key_frames(&d, a), [0, 3, 6]);
    }

    #[test]
    fn move_is_blocked_only_by_keys_on_the_moving_layers() {
        let (mut d, a, b) = sample();
        // b's key at 2 moving to 3 would hit a's key at 3, but a is not moving.
        let cmd = MoveLayerFrames::new(vec![b], range(2, 3), FrameIndex(3));
        assert_eq!(cmd.blocked_by(&d), None);
        let mut cmd = MoveLayerFrames::new(vec![a], range(3, 4), FrameIndex(6));
        assert_eq!(
            cmd.apply(&mut d),
            Err(CommandError::KeyframeExists(FrameIndex(6)))
        );
        let mut past = MoveLayerFrames::new(vec![a], range(3, 4), FrameIndex(24));
        assert!(matches!(
            past.apply(&mut d),
            Err(CommandError::FrameOutOfRange { .. })
        ));
    }

    #[test]
    fn reverse_swaps_the_ends_and_keeps_the_middle() {
        let (mut d, a, _) = sample();
        let t = d.track_mut(a).unwrap();
        let ids: Vec<DrawingId> = (0..11).map(|_| DrawingId::new()).collect();
        for (i, id) in ids.iter().enumerate() {
            t.set_key(FrameIndex(10 + i as u32), Keyframe::Drawing(*id));
        }
        let mut d2 = d.clone();
        for id in &ids {
            d2.insert_drawing(*id, drawing_with_stroke());
        }
        roundtrip(
            &mut d2,
            Box::new(ReverseLayerFrames::new(vec![a], range(10, 21))),
        );
        assert_eq!(d2.drawing_at(a, FrameIndex(10)), Some(ids[10]), "20 → 10");
        assert_eq!(d2.drawing_at(a, FrameIndex(12)), Some(ids[8]), "18 → 12");
        assert_eq!(
            d2.drawing_at(a, FrameIndex(15)),
            Some(ids[5]),
            "middle stays"
        );
        assert_eq!(d2.drawing_at(a, FrameIndex(20)), Some(ids[0]), "10 → 20");
    }

    #[test]
    fn reverse_keeps_hold_lengths_and_the_frames_after() {
        let (mut d, a, _) = sample();
        // a: drawing 0 held 0..3, drawing 3 held 3..6, empty from 6.
        let first = d.drawing_at(a, FrameIndex(0));
        let second = d.drawing_at(a, FrameIndex(3));
        roundtrip(
            &mut d,
            Box::new(ReverseLayerFrames::new(vec![a], range(1, 5))),
        );
        // Frames 1..5 showed [0, 0, 3, 3]; now [3, 3, 0, 0], and 5 still shows 3.
        assert_eq!(d.drawing_at(a, FrameIndex(0)), first);
        assert_eq!(d.drawing_at(a, FrameIndex(1)), second);
        assert_eq!(d.drawing_at(a, FrameIndex(2)), second);
        let moved = d.drawing_at(a, FrameIndex(3));
        assert!(
            moved.is_some() && moved != first,
            "a repeated drawing is copied"
        );
        assert_eq!(d.drawing_at(a, FrameIndex(4)), moved);
        let after = d.drawing_at(a, FrameIndex(5));
        assert!(
            after.is_some() && after != second,
            "5 keeps its picture, copied"
        );
        assert_eq!(d.drawing_at(a, FrameIndex(6)), None);
    }

    #[test]
    fn copied_frames_paste_elsewhere_as_new_drawings() {
        let (mut d, a, b) = sample();
        // a shows [0, 0, 0, 3] on 0..4, b shows [-, -, 2, 2].
        let copied = CopiedFrames::from_document(&d, &[a, b], range(0, 4));
        assert_eq!((copied.layer_count(), copied.frame_count()), (2, 4));
        let a0 = d.drawing_at(a, FrameIndex(0));
        roundtrip(
            &mut d,
            Box::new(PasteLayerFrames::new(vec![b, a], FrameIndex(10), copied)),
        );
        // a's frames went onto b.
        let pasted = d.drawing_at(b, FrameIndex(10));
        assert!(pasted.is_some() && pasted != a0, "a new copy");
        assert_eq!(d.drawing_at(b, FrameIndex(12)), pasted);
        assert_ne!(d.drawing_at(b, FrameIndex(13)), pasted);
        // b's frames went onto a: nothing, nothing, then its drawing.
        assert_eq!(d.drawing_at(a, FrameIndex(11)), None);
        assert!(d.drawing_at(a, FrameIndex(12)).is_some());
        assert_eq!(
            d.drawing_at(a, FrameIndex(14)),
            None,
            "after keeps its picture"
        );
        let held = d.drawing_at(b, FrameIndex(14));
        assert!(held.is_some() && held != pasted, "b's held drawing, copied");
    }

    #[test]
    fn paste_is_cut_short_at_the_end() {
        let (mut d, a, _) = sample();
        let copied = CopiedFrames::from_document(&d, &[a], range(0, 6));
        roundtrip(
            &mut d,
            Box::new(PasteLayerFrames::new(vec![a], FrameIndex(21), copied)),
        );
        assert!(d.drawing_at(a, FrameIndex(23)).is_some());
        assert!(d.track(a).unwrap().keys().all(|(f, _)| f.0 < 24));
    }
}
