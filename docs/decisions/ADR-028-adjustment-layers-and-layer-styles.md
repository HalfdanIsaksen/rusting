# ADR-028: Adjustment layers and layer styles

**Status:** Proposed

## Context
Animators want to blur or recolour everything below a point in the stack, and to give a layer a shadow, glow or outline, without redrawing any frame. Photoshop, Krita and After Effects call these adjustment (or filter) layers and layer styles, and keep both editable.

## Decision
- **An adjustment layer is a layer kind.** `LayerKind::Adjustment(Vec<Effect>)`, with an empty track like an audio layer. Its effects (Gaussian Blur, Bloom, Brightness / Contrast, Hue / Saturation, Colour Tint) run in list order on everything composited below it. The layer's opacity mixes the result with the original.
- **Styles are a list on the layer.** `Layer.styles: Vec<LayerStyle>`, each `StyleKind` at most once: Drop Shadow, Inner Shadow, Outer Glow, Inner Glow, Colour Overlay, Stroke Outline. They are made from the alpha of what the layer shows, after its mask. The layer is drawn at full opacity and faded together with its styles.
- **One table of settings.** Every effect and style lists its numbers as `Param`s (label, range, unit). Sliders, commands and the file check all use that table, so a range is written once. Sizes are in canvas units, so zoom, preview and export match.
- **Settings are constant** for the whole animation.
- **Whole-list commands.** `SetAdjustment` and `SetLayerStyles` replace the list. Changes between two pointer presses merge into one undo step.
- **One shader file, a few passes.** `effects.wgsl` works in `Rgba16Float` textures that are made the first time something needs them. Wide blurs run on a halved picture (mip levels), so their cost doesn't grow with the radius. Outlines use a jump flood for the distance to the shape, because a blurred edge gives uneven wide lines. Editor, preview and every export share this path.
- **Only the canvas counts.** Blurs repeat the canvas's edge pixels, so artwork running off it gets no rim. When a frame has an adjustment, the editor composites the artwork apart from the workspace and checkerboard, so they don't smear into it.
- **Format v16.** Older builds must refuse these files: they would fail on the layer kind or drop the styles.

## Consequences
- Documents without effects or styles run no extra passes. At 1080p on an M1 Pro a drop shadow adds about 2 ms a frame, a 4 px outline about 4 ms, and a wide blur or a bloom about 2 ms (debug build, including reading the frame back).
- An adjustment changes everything below it: the background colour, layers outside its group, and onion skins. A mask layer next to it limits where it shows (ADR-027). Limiting it to one layer could come later.
- Styles on layers inside an object don't show, like masks and blend modes there. The styles of the layer holding the object do. Converting one layer to an object moves its styles to that layer; converting several drops their look.
- Artwork outside the canvas, or outside the window when zoomed in, casts no shadow or glow into view.
- Shadows and glows follow the layer's own shape, not its outline. Paint fainter than 10% gets no outline, and see-through paint shows the outline's colour behind it.
