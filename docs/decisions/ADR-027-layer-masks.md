# ADR-027: Layer masks

**Status:** Proposed

## Context
Animators want to show a layer only inside a shape (a character seen through a window, a reveal wipe), or everywhere except inside it (a hole). Doing that by erasing would mean redrawing every frame. A mask layer makes it a single setting.

## Decision
- **A mask is a layer flag.** `Layer.mask: Option<MaskMode>` (`Normal` or `Inverted`; absent in files means an ordinary layer, format v15). A mask layer hides the layer **directly next to it in the stack**: the one below, the one above, or both (`Layer.mask_side: MaskSide`; absent in files means below, format v17). A target must be a drawing or adjustment layer that isn't a mask itself. With no target the mask does nothing and is not drawn.
- **One mask per layer.** Between two masks that both reach a layer, the shown one above it counts.
- **A masked adjustment layer** (ADR-028) changes the picture below it only where the mask lets it. Its `RenderAdjustment` carries the `MaskRole`, and the pass that mixes the effects in reads the mask's alpha.
- **The mask's own artwork is never shown.** Its alpha decides how much of the target shows: `Normal` shows the target where the mask has paint, `Inverted` where it has none. Soft brush edges, gradients, picture alpha and the mask layer's opacity all give partial masking.
- **Hidden mask, no masking.** A hidden mask layer leaves its target as it is. An empty mask on a frame hides all of the target (`Normal`) or none of it (`Inverted`). A target that shows nothing on a frame makes its mask draw nothing.
- **Evaluation tags, the renderer composites.** `Document::evaluate` gives the target's render layers `MaskRole::Masked { inverted }` and the mask's `MaskRole::Mask`, in that order. A mask hiding two layers comes after each of them. The canvas makes a masked layer its own composite group. It draws the mask's draws into a fourth canvas texture (`mask_view`), and the composite shader multiplies the layer by the mask's alpha, or one minus it, before blending. The composite pipelines gain a `MASK` override constant (none, normal, inverted), 3 × 6 pipelines. Editor, preview and every export share this path.
- **Not stencil.** The canvas depth buffer has no stencil, and a stencil mask would be binary per sample: soft edges and textured brush stamps (which are quads) would mask as hard shapes or rectangles.
- **Document level only.** Inside an object (ADR-018) a mask flag is ignored, and the object's layers composite as part of the layer holding the instance, which can itself be masked or be a mask.

## Consequences
- A masked layer costs one extra MSAA pass and resolve per frame, and one more canvas-sized texture is always allocated.
- One mask hides at most the two layers next to it. Masking more layers means grouping their art on one layer (or in an object) first. A mask over a group could come later.
- Onion skin leaves mask layers out, since their art is never shown.
- While drawing the first stroke on an empty mask layer, the live preview shows the stroke unmasked until it is released.
- **Show Mask** (editor only, a session setting, not saved): since a mask's artwork is never shown, the editor can draw the active mask layer's paint again on top of the canvas, unmasked and tinted with a translucent colour (`MASK_TINT`, `DrawListBuilder::set_tint`), live previews included. This follows Photoshop's mask overlay (`\`) and Clip Studio Paint's Show Mask Area, rather than Animate's "unlock the mask to see its art and lose the masking", so the masked result and the mask's shape show together. Toggled from the mask layer's icon or View → Show Mask.
- Older builds must refuse v15 files, or they would draw the mask's artwork, and v17 files, or they would mask the wrong layer.
