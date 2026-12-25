//! Offscreen render + readback on a real GPU. Skips (passes) when no GPU
//! adapter is available, e.g. on headless CI.

#![allow(clippy::unwrap_used)]

use animation_core::{FrameIndex, Rgba, Vec2};
use document::drawing::{DrawingContent, Fill, FillShape, Gradient, VectorDrawing};
use document::scene::{
    BlendMode, Effect, EffectKind, Layer, LayerStyle, MaskMode, MaskSide, StyleKind,
};
use document::timeline::Keyframe;
use document::{CanvasAnchor, CanvasSize, Document};
use renderer::{DrawListBuilder, OffscreenFrame, OffscreenRenderer, headless_device};

fn rect_fill(min: Vec2, max: Vec2, color: Rgba) -> Fill {
    let contour = vec![min, Vec2::new(max.x, min.y), max, Vec2::new(min.x, max.y)];
    Fill::new(
        FillShape {
            contours: vec![contour],
        },
        color,
        1.0,
    )
}

/// A 100x50 document: opaque red on the left half, 50%-opacity blue on the
/// right half, and a hidden green layer over everything.
fn document() -> Document {
    let mut doc = Document::new(
        "T",
        CanvasSize {
            width: 100,
            height: 50,
        },
    );
    let layers = [
        (
            rect_fill(Vec2::ZERO, Vec2::new(50.0, 50.0), Rgba::rgb(1.0, 0.0, 0.0)),
            1.0,
            true,
        ),
        (
            rect_fill(
                Vec2::new(50.0, 0.0),
                Vec2::new(100.0, 50.0),
                Rgba::rgb(0.0, 0.0, 1.0),
            ),
            0.5,
            true,
        ),
        (
            rect_fill(Vec2::ZERO, Vec2::new(100.0, 50.0), Rgba::rgb(0.0, 1.0, 0.0)),
            1.0,
            false,
        ),
    ];
    for (fill, opacity, visible) in layers {
        let layer = doc.add_layer("L");
        let mut drawing = VectorDrawing::new();
        drawing.push_fill(fill);
        let id = doc.add_drawing(DrawingContent::Vector(drawing));
        doc.track_mut(layer)
            .unwrap()
            .set_key(FrameIndex(0), Keyframe::Drawing(id));
        let l = doc.layer_mut(layer).unwrap();
        l.opacity = opacity;
        l.visible = visible;
    }
    doc
}

fn pixel(p: &renderer::Pixels, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * p.width + x) * 4) as usize;
    p.rgba[i..i + 4].try_into().unwrap()
}

fn close(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 2)
}

#[test]
fn renders_document_at_scale_and_reads_back_pixels() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let doc = document();
    let mut offscreen = OffscreenRenderer::new(&device);
    let mut builder = DrawListBuilder::new(&device, offscreen.stroke_cache_mut());
    builder.render_list(&doc.evaluate(FrameIndex(0)));
    let draws = builder.finish();
    assert_eq!(draws.draws.len(), 2, "hidden layer is excluded");

    // Transparent background at 50%: 50x25 pixels, straight alpha.
    let pixels = offscreen
        .render(
            &device,
            &queue,
            &OffscreenFrame {
                canvas_size: (100, 50),
                scale: 0.5,
                background: None,
                strokes: &draws,
            },
        )
        .unwrap();
    assert_eq!((pixels.width, pixels.height), (50, 25));
    assert_eq!(pixels.rgba.len(), 50 * 25 * 4);
    assert!(
        close(pixel(&pixels, 5, 12), [255, 0, 0, 255]),
        "{:?}",
        pixel(&pixels, 5, 12)
    );
    assert!(
        close(pixel(&pixels, 45, 12), [0, 0, 255, 128]),
        "{:?}",
        pixel(&pixels, 45, 12)
    );

    // White background at 200%: blue at 50% over white, blended in linear
    // space like the canvas (linear 0.5 encodes to sRGB 188).
    let pixels = offscreen
        .render(
            &device,
            &queue,
            &OffscreenFrame {
                canvas_size: (100, 50),
                scale: 2.0,
                background: Some(Rgba::WHITE),
                strokes: &draws,
            },
        )
        .unwrap();
    assert_eq!((pixels.width, pixels.height), (200, 100));
    assert!(close(pixel(&pixels, 10, 50), [255, 0, 0, 255]));
    assert!(
        close(pixel(&pixels, 190, 50), [188, 188, 255, 255]),
        "{:?}",
        pixel(&pixels, 190, 50)
    );
}

#[test]
fn renders_resized_canvas_with_moved_artwork() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut doc = document();
    let mut offscreen = OffscreenRenderer::new(&device);
    let render = |doc: &Document, offscreen: &mut OffscreenRenderer| {
        let mut builder = DrawListBuilder::new(&device, offscreen.stroke_cache_mut());
        builder.render_list(&doc.evaluate(FrameIndex(0)));
        let draws = builder.finish();
        offscreen
            .render(
                &device,
                &queue,
                &OffscreenFrame {
                    canvas_size: (doc.canvas.width, doc.canvas.height),
                    scale: 1.0,
                    background: None,
                    strokes: &draws,
                },
            )
            .unwrap()
    };
    // Warm the mesh cache at the old size.
    render(&doc, &mut offscreen);

    // Double the width anchored on the right: artwork moves 100 px right,
    // the way the editor's Resize Canvas moves it.
    let new = CanvasSize {
        width: 200,
        height: 50,
    };
    let offset = CanvasAnchor::Right.offset(doc.canvas, new);
    let ids: Vec<_> = doc.drawings().keys().copied().collect();
    for id in ids {
        doc.drawing_mut(id)
            .and_then(DrawingContent::as_vector_mut)
            .unwrap()
            .translate(offset);
    }
    doc.canvas = new;

    let pixels = render(&doc, &mut offscreen);
    assert_eq!((pixels.width, pixels.height), (200, 50));
    assert_eq!(pixel(&pixels, 20, 25)[3], 0, "new area is empty");
    assert!(close(pixel(&pixels, 120, 25), [255, 0, 0, 255]));
    assert!(close(pixel(&pixels, 180, 25), [0, 0, 255, 128]));
}

#[test]
fn renders_gradient_fill() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut doc = Document::new(
        "T",
        CanvasSize {
            width: 100,
            height: 50,
        },
    );
    // Red at the top, blending to blue at the bottom.
    let fill = rect_fill(Vec2::ZERO, Vec2::new(100.0, 50.0), Rgba::rgb(1.0, 0.0, 0.0));
    let gradient = Some(Gradient {
        start: Vec2::new(50.0, 0.0),
        end: Vec2::new(50.0, 50.0),
        end_color: Rgba::rgb(0.0, 0.0, 1.0),
    });
    let layer = doc.add_layer("L");
    let mut drawing = VectorDrawing::new();
    drawing.push_fill(fill.with_gradient(gradient));
    let id = doc.add_drawing(DrawingContent::Vector(drawing));
    doc.track_mut(layer)
        .unwrap()
        .set_key(FrameIndex(0), Keyframe::Drawing(id));

    let mut offscreen = OffscreenRenderer::new(&device);
    let mut builder = DrawListBuilder::new(&device, offscreen.stroke_cache_mut());
    builder.render_list(&doc.evaluate(FrameIndex(0)));
    let draws = builder.finish();
    let pixels = offscreen
        .render(
            &device,
            &queue,
            &OffscreenFrame {
                canvas_size: (100, 50),
                scale: 1.0,
                background: None,
                strokes: &draws,
            },
        )
        .unwrap();
    let (top, mid, bottom) = (
        pixel(&pixels, 50, 0),
        pixel(&pixels, 50, 25),
        pixel(&pixels, 50, 49),
    );
    assert!(top[0] > 240 && top[2] < 30, "{top:?}");
    assert!(bottom[2] > 240 && bottom[0] < 30, "{bottom:?}");
    // Linear 0.5 encodes to sRGB 188.
    assert!(close(mid, [188, 0, 188, 255]), "{mid:?}");
}

/// Hard Light: Multiply or Screen by twice the source.
fn hard_light(cb: f32, cs: f32) -> f32 {
    if cs <= 0.5 {
        cb * 2.0 * cs
    } else {
        let s = 2.0 * cs - 1.0;
        cb + s - cb * s
    }
}

/// Soft Light (W3C formula): darkens or lightens the backdrop by the source.
fn soft_light(cb: f32, cs: f32) -> f32 {
    if cs <= 0.5 {
        cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
    } else {
        let d = if cb <= 0.25 {
            ((16.0 * cb - 12.0) * cb + 4.0) * cb
        } else {
            cb.sqrt()
        };
        cb + (2.0 * cs - 1.0) * (d - cb)
    }
}

/// The blend function B(cb, cs) of one straight linear channel, as the W3C
/// compositing spec defines it.
fn blend(mode: BlendMode, cb: f32, cs: f32) -> f32 {
    match mode {
        BlendMode::Normal => cs,
        BlendMode::Multiply => cb * cs,
        BlendMode::Screen => cb + cs - cb * cs,
        BlendMode::Overlay => hard_light(cs, cb),
        BlendMode::HardLight => hard_light(cb, cs),
        BlendMode::SoftLight => soft_light(cb, cs),
    }
}

fn srgb_byte(linear: f32) -> u8 {
    let c = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (c * 255.0).round() as u8
}

#[test]
fn blend_modes_match_their_formulas() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let backdrop = Rgba::rgb(0.2, 0.5, 0.8);
    let source = Rgba::rgb(0.7, 0.3, 0.6);
    let mut offscreen = OffscreenRenderer::new(&device);
    for mode in BlendMode::ALL {
        // Backdrop on the left half, the blended layer over everything.
        let mut doc = Document::new(
            "T",
            CanvasSize {
                width: 20,
                height: 10,
            },
        );
        for (fill, blend) in [
            (
                rect_fill(Vec2::ZERO, Vec2::new(10.0, 10.0), backdrop),
                BlendMode::Normal,
            ),
            (rect_fill(Vec2::ZERO, Vec2::new(20.0, 10.0), source), mode),
        ] {
            let layer = doc.add_layer("L");
            let mut drawing = VectorDrawing::new();
            drawing.push_fill(fill);
            let id = doc.add_drawing(DrawingContent::Vector(drawing));
            doc.track_mut(layer)
                .unwrap()
                .set_key(FrameIndex(0), Keyframe::Drawing(id));
            doc.layer_mut(layer).unwrap().blend = blend;
        }
        let mut builder = DrawListBuilder::new(&device, offscreen.stroke_cache_mut());
        builder.render_list(&doc.evaluate(FrameIndex(0)));
        let draws = builder.finish();
        let pixels = offscreen
            .render(
                &device,
                &queue,
                &OffscreenFrame {
                    canvas_size: (20, 10),
                    scale: 1.0,
                    background: None,
                    strokes: &draws,
                },
            )
            .unwrap();

        let [br, bg, bb, _] = backdrop.to_array();
        let [sr, sg, sb, _] = source.to_array();
        let over = [(br, sr), (bg, sg), (bb, sb)].map(|(b, s)| srgb_byte(blend(mode, b, s)));
        let alone = [sr, sg, sb].map(srgb_byte);
        let (left, right) = (pixel(&pixels, 5, 5), pixel(&pixels, 15, 5));
        assert!(
            close(left, [over[0], over[1], over[2], 255]),
            "{mode:?} over backdrop: {left:?} != {over:?}"
        );
        assert!(
            close(right, [alone[0], alone[1], alone[2], 255]),
            "{mode:?} over transparent: {right:?} != {alone:?}"
        );
    }
}

#[test]
fn a_mask_layer_hides_the_layer_below() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut offscreen = OffscreenRenderer::new(&device);
    let red = [255, 0, 0, 255];
    let none = [0, 0, 0, 0];
    // Red over the whole canvas, masked by a blue left half.
    for (mode, left, right) in [
        (MaskMode::Normal, red, none),
        (MaskMode::Inverted, none, red),
    ] {
        let mut doc = Document::new(
            "T",
            CanvasSize {
                width: 20,
                height: 10,
            },
        );
        for (fill, mask) in [
            (
                rect_fill(Vec2::ZERO, Vec2::new(20.0, 10.0), Rgba::rgb(1.0, 0.0, 0.0)),
                None,
            ),
            (
                rect_fill(Vec2::ZERO, Vec2::new(10.0, 10.0), Rgba::rgb(0.0, 0.0, 1.0)),
                Some(mode),
            ),
        ] {
            let layer = doc.add_layer("L");
            let mut drawing = VectorDrawing::new();
            drawing.push_fill(fill);
            let id = doc.add_drawing(DrawingContent::Vector(drawing));
            doc.track_mut(layer)
                .unwrap()
                .set_key(FrameIndex(0), Keyframe::Drawing(id));
            doc.layer_mut(layer).unwrap().mask = mask;
        }
        let mut builder = DrawListBuilder::new(&device, offscreen.stroke_cache_mut());
        builder.render_list(&doc.evaluate(FrameIndex(0)));
        let draws = builder.finish();
        let pixels = offscreen
            .render(
                &device,
                &queue,
                &OffscreenFrame {
                    canvas_size: (20, 10),
                    scale: 1.0,
                    background: None,
                    strokes: &draws,
                },
            )
            .unwrap();
        let (l, r) = (pixel(&pixels, 5, 5), pixel(&pixels, 15, 5));
        assert!(close(l, left), "{mode:?} left: {l:?} != {left:?}");
        assert!(close(r, right), "{mode:?} right: {r:?} != {right:?}");
    }
}

#[test]
fn renders_an_imported_image_under_the_layers_strokes() {
    use document::drawing::{Image, ImageData};
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // A 2x1 PNG: green on the left, half-transparent magenta on the right.
    let mut png = Vec::new();
    let mut picture = image::RgbaImage::new(2, 1);
    picture.put_pixel(0, 0, image::Rgba([0, 255, 0, 255]));
    picture.put_pixel(1, 0, image::Rgba([255, 0, 255, 255]));
    picture
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();

    let mut doc = Document::new(
        "T",
        CanvasSize {
            width: 40,
            height: 20,
        },
    );
    let layer = doc.add_layer("L");
    let mut drawing = VectorDrawing::new();
    // A fill pushed before the image still paints above it (ADR-015).
    drawing.push_fill(rect_fill(
        Vec2::new(0.0, 0.0),
        Vec2::new(4.0, 4.0),
        Rgba::rgb(0.0, 0.0, 1.0),
    ));
    drawing.push_image(Image::new(
        ImageData::new(2, 1, png),
        Vec2::ZERO,
        Vec2::new(40.0, 20.0),
    ));
    let id = doc.add_drawing(DrawingContent::Vector(drawing));
    doc.track_mut(layer)
        .unwrap()
        .set_key(FrameIndex(0), Keyframe::Drawing(id));

    let mut offscreen = OffscreenRenderer::new(&device);
    let mut builder = DrawListBuilder::new(&device, offscreen.stroke_cache_mut());
    builder.render_list(&doc.evaluate(FrameIndex(0)));
    let draws = builder.finish();
    let pixels = offscreen
        .render(
            &device,
            &queue,
            &OffscreenFrame {
                canvas_size: (40, 20),
                scale: 1.0,
                background: None,
                strokes: &draws,
            },
        )
        .unwrap();
    // Pixel centres away from the middle sample one texel each.
    assert!(
        close(pixel(&pixels, 5, 10), [0, 255, 0, 255]),
        "{:?}",
        pixel(&pixels, 5, 10)
    );
    assert!(
        close(pixel(&pixels, 35, 10), [255, 0, 255, 255]),
        "{:?}",
        pixel(&pixels, 35, 10)
    );
    assert!(
        close(pixel(&pixels, 1, 1), [0, 0, 255, 255]),
        "fill on top: {:?}",
        pixel(&pixels, 1, 1)
    );
}

/// Adds a layer holding `fill`.
fn add_fill(doc: &mut Document, fill: Fill) -> document::animation_core::LayerId {
    let layer = doc.add_layer("L");
    let mut drawing = VectorDrawing::new();
    drawing.push_fill(fill);
    let id = doc.add_drawing(DrawingContent::Vector(drawing));
    doc.track_mut(layer)
        .unwrap()
        .set_key(FrameIndex(0), Keyframe::Drawing(id));
    layer
}

/// Adds an adjustment layer on top.
fn add_adjustment(doc: &mut Document, opacity: f32, kinds: &[EffectKind]) {
    let mut layer = Layer::adjustment("A");
    layer.opacity = opacity;
    *layer.effects_mut().unwrap() = kinds.iter().copied().map(Effect::new).collect();
    let top = doc.layers().len();
    doc.insert_layer(top, layer);
}

fn blank(width: u32, height: u32) -> Document {
    Document::new("T", CanvasSize { width, height })
}

fn render(
    (device, queue): (&wgpu::Device, &wgpu::Queue),
    doc: &Document,
    scale: f32,
    background: Option<Rgba>,
) -> renderer::Pixels {
    let mut offscreen = OffscreenRenderer::new(device);
    let mut builder = DrawListBuilder::new(device, offscreen.stroke_cache_mut());
    builder.render_list(&doc.evaluate(FrameIndex(0)));
    let strokes = builder.finish();
    let frame = OffscreenFrame {
        canvas_size: (doc.canvas.width, doc.canvas.height),
        scale,
        background,
        strokes: &strokes,
    };
    offscreen.render(device, queue, &frame).unwrap()
}

#[test]
fn colour_effects_change_what_is_below_and_nothing_above() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let red = Rgba::rgb(1.0, 0.0, 0.0);
    let grey = Rgba::rgb(0.2158605, 0.2158605, 0.2158605); // sRGB 128
    let hue = |hue, saturation, lightness| EffectKind::HueSaturation {
        hue,
        saturation,
        lightness,
    };
    let light = |brightness, contrast| EffectKind::BrightnessContrast {
        brightness,
        contrast,
    };
    let tint = |amount| EffectKind::Tint {
        color: Rgba::rgb(0.0, 0.0, 1.0),
        amount,
    };
    for (color, opacity, kinds, expected) in [
        (red, 1.0, vec![hue(120.0, 0.0, 0.0)], [0, 255, 0, 255]),
        (red, 1.0, vec![hue(0.0, -1.0, 0.0)], [54, 54, 54, 255]),
        (red, 1.0, vec![hue(0.0, 0.0, 1.0)], [255, 255, 255, 255]),
        (red, 1.0, vec![hue(0.0, 0.0, -1.0)], [0, 0, 0, 255]),
        (grey, 1.0, vec![light(0.2, 0.0)], [179, 179, 179, 255]),
        (grey, 1.0, vec![light(0.2, 1.0)], [255, 255, 255, 255]),
        (red, 1.0, vec![light(0.0, -1.0)], [128, 128, 128, 255]),
        (red, 1.0, vec![tint(1.0)], [0, 0, 255, 255]),
        (red, 0.5, vec![tint(1.0)], [188, 0, 188, 255]),
        // Effects run first to last.
        (
            red,
            1.0,
            vec![tint(1.0), hue(120.0, 0.0, 0.0)],
            [255, 0, 0, 255],
        ),
        // Starting values change nothing.
        (
            red,
            1.0,
            vec![light(0.0, 0.0), hue(0.0, 0.0, 0.0), tint(0.0)],
            [255, 0, 0, 255],
        ),
    ] {
        let mut doc = blank(30, 10);
        add_fill(
            &mut doc,
            rect_fill(Vec2::ZERO, Vec2::new(20.0, 10.0), color),
        );
        add_adjustment(&mut doc, opacity, &kinds);
        // A layer above, over the second third.
        add_fill(
            &mut doc,
            rect_fill(Vec2::new(10.0, 0.0), Vec2::new(20.0, 10.0), red),
        );
        let pixels = render((&device, &queue), &doc, 1.0, None);
        let at = |x| pixel(&pixels, x, 5);
        assert!(close(at(5), expected), "{kinds:?}: {:?}", at(5));
        assert!(close(at(15), [255, 0, 0, 255]), "above: {:?}", at(15));
        assert_eq!(at(25), [0, 0, 0, 0], "empty stays empty");
    }
}

#[test]
fn a_mask_can_hide_the_layer_above_or_both() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (red, blue, none) = ([255, 0, 0, 255], [0, 0, 255, 255], [0; 4]);
    let whole = |color| rect_fill(Vec2::ZERO, Vec2::new(20.0, 10.0), color);
    let left = rect_fill(Vec2::ZERO, Vec2::new(10.0, 10.0), Rgba::WHITE);
    let tint = EffectKind::Tint {
        color: BLUE,
        amount: 1.0,
    };
    // Red below the mask; a blue layer or an adjustment making blue above.
    for adjustment in [false, true] {
        for (side, expected) in [
            // A tint only recolours what still shows below it.
            (
                MaskSide::Below,
                [blue, if adjustment { none } else { blue }],
            ),
            (MaskSide::Above, [blue, red]),
            (MaskSide::Both, [blue, none]),
        ] {
            let mut doc = blank(20, 10);
            add_fill(&mut doc, whole(RED));
            let mask = add_fill(&mut doc, left.clone());
            let layer = doc.layer_mut(mask).unwrap();
            (layer.mask, layer.mask_side) = (Some(MaskMode::Normal), side);
            if adjustment {
                add_adjustment(&mut doc, 1.0, &[tint]);
            } else {
                add_fill(&mut doc, whole(BLUE));
            }
            let pixels = render((&device, &queue), &doc, 1.0, None);
            let found = [5, 15].map(|x| pixel(&pixels, x, 5));
            assert!(
                close(found[0], expected[0]) && close(found[1], expected[1]),
                "{side:?}, adjustment {adjustment}: {found:?}"
            );
        }
    }
}

#[test]
fn a_mask_limits_where_an_adjustment_shows() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
    let tint = EffectKind::Tint {
        color: BLUE,
        amount: 1.0,
    };
    let whole = rect_fill(Vec2::ZERO, Vec2::new(20.0, 10.0), RED);
    let left = rect_fill(Vec2::ZERO, Vec2::new(10.0, 10.0), Rgba::WHITE);
    for (mode, opacity, expected) in [
        (MaskMode::Normal, 1.0, [blue, red]),
        (MaskMode::Inverted, 1.0, [red, blue]),
        (MaskMode::Normal, 0.5, [[188, 0, 188, 255], red]),
    ] {
        let mut doc = blank(20, 10);
        add_fill(&mut doc, whole.clone());
        add_adjustment(&mut doc, 1.0, &[tint]);
        let mask = add_fill(&mut doc, left.clone());
        let layer = doc.layer_mut(mask).unwrap();
        (layer.mask, layer.opacity) = (Some(mode), opacity);
        let pixels = render((&device, &queue), &doc, 1.0, None);
        let found = [5, 15].map(|x| pixel(&pixels, x, 5));
        assert!(
            close(found[0], expected[0]) && close(found[1], expected[1]),
            "{mode:?} at {opacity}: {found:?}"
        );
    }

    // An empty mask hides the whole effect, also right below another
    // adjustment with a mask of its own.
    let mut doc = blank(20, 10);
    add_fill(&mut doc, whole);
    add_adjustment(&mut doc, 1.0, &[tint]);
    let empty = doc.add_layer("empty");
    doc.layer_mut(empty).unwrap().mask = Some(MaskMode::Normal);
    let green = EffectKind::Tint {
        color: Rgba::rgb(0.0, 1.0, 0.0),
        amount: 1.0,
    };
    add_adjustment(&mut doc, 1.0, &[green]);
    let mask = add_fill(&mut doc, left);
    doc.layer_mut(mask).unwrap().mask = Some(MaskMode::Normal);
    let pixels = render((&device, &queue), &doc, 1.0, None);
    assert!(close(pixel(&pixels, 5, 5), [0, 255, 0, 255]));
    assert!(close(pixel(&pixels, 15, 5), red));
}

#[test]
fn an_adjustment_changes_the_background_colour() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut doc = blank(10, 10);
    let kind = EffectKind::HueSaturation {
        hue: 120.0,
        saturation: 0.0,
        lightness: 0.0,
    };
    add_adjustment(&mut doc, 1.0, &[kind]);
    let red = Some(Rgba::rgb(1.0, 0.0, 0.0));
    let pixels = render((&device, &queue), &doc, 1.0, red);
    assert!(close(pixel(&pixels, 5, 5), [0, 255, 0, 255]));
}

/// How much of a Gaussian blur of standard deviation `sigma` around `x`
/// lies left of 0.
fn left_of_zero(x: f32, sigma: f32) -> f32 {
    let weight = |t: f32| (-0.5 * t * t).exp();
    let steps: Vec<f32> = (-4000..4000).map(|i| i as f32 / 1000.0).collect();
    let all: f32 = steps.iter().map(|&t| weight(t)).sum();
    let left: f32 = steps
        .iter()
        .filter(|&&t| x + t * sigma < 0.0)
        .map(|&t| weight(t))
        .sum();
    left / all
}

#[test]
fn gaussian_blur_follows_its_curve_at_every_scale() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    for (radius, scale) in [
        (4.0, 1.0),
        (4.0, 2.0),
        (30.0, 1.0),
        (30.0, 2.0),
        (90.0, 1.0),
    ] {
        // White left half on black.
        let mut doc = blank(400, 60);
        add_fill(
            &mut doc,
            rect_fill(Vec2::ZERO, Vec2::new(200.0, 60.0), Rgba::WHITE),
        );
        add_adjustment(&mut doc, 1.0, &[EffectKind::GaussianBlur { radius }]);
        let pixels = render((&device, &queue), &doc, scale, Some(Rgba::BLACK));
        for x in (100..300).step_by(7) {
            let at = pixel(&pixels, (x as f32 * scale) as u32, (30.0 * scale) as u32);
            let center = ((x as f32 * scale).floor() + 0.5) / scale - 200.0;
            // Compare linear light: sRGB bytes exaggerate dark differences.
            let linear = (f32::from(at[0]) / 255.0).powf(2.2);
            let expected = left_of_zero(center, radius / 2.0);
            assert!(
                (linear - expected).abs() < 0.015,
                "radius {radius} at {scale}x, x {x}: {linear} != {expected}"
            );
        }
        // No dark or transparent rim where the picture meets the edge.
        for (x, y) in [(0, 0), (0, pixels.height - 1)] {
            let corner = pixel(&pixels, x, y);
            let expected = left_of_zero(-200.0, radius / 2.0);
            assert!(expected > 0.99);
            assert!(close(corner, [255; 4]), "radius {radius}: {corner:?}");
        }
    }
}

#[test]
fn blur_spreads_transparency_without_darkening() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut doc = blank(80, 40);
    let red = Rgba::rgb(1.0, 0.0, 0.0);
    add_fill(&mut doc, rect_fill(Vec2::ZERO, Vec2::new(40.0, 40.0), red));
    let blur = EffectKind::GaussianBlur { radius: 10.0 };
    add_adjustment(&mut doc, 1.0, &[blur, blur]);
    let pixels = render((&device, &queue), &doc, 1.0, None);
    let edge = pixel(&pixels, 40, 20);
    assert!((115..=135).contains(&edge[3]), "{edge:?}");
    assert!(edge[0] > 250 && edge[1] < 5, "still pure red: {edge:?}");
}

#[test]
fn bloom_makes_only_bright_areas_glow() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let bloom = |threshold, intensity| EffectKind::Bloom {
        threshold,
        radius: 12.0,
        intensity,
    };
    // Pixels beside a square of `color` on black.
    let beside = |color, kind| {
        let mut doc = blank(80, 40);
        add_fill(
            &mut doc,
            rect_fill(Vec2::ZERO, Vec2::new(40.0, 40.0), color),
        );
        add_adjustment(&mut doc, 1.0, &[kind]);
        let pixels = render((&device, &queue), &doc, 1.0, Some(Rgba::BLACK));
        (pixel(&pixels, 10, 20), pixel(&pixels, 43, 20))
    };
    let dark = Rgba::rgb(0.05, 0.05, 0.05);
    let (inside, outside) = beside(Rgba::WHITE, bloom(0.6, 1.0));
    assert!(close(inside, [255; 4]) && outside[0] > 60, "{outside:?}");
    let (inside, outside) = beside(dark, bloom(0.6, 1.0));
    assert!(close(inside, [63, 63, 63, 255]), "{inside:?}");
    assert!(close(outside, [0, 0, 0, 255]), "{outside:?}");
    let (_, outside) = beside(Rgba::WHITE, bloom(0.6, 0.0));
    assert!(close(outside, [0, 0, 0, 255]), "{outside:?}");
    let (_, outside) = beside(Rgba::WHITE, bloom(1.0, 1.0));
    assert!(close(outside, [0, 0, 0, 255]), "{outside:?}");
}

const RED: Rgba = Rgba::rgb(1.0, 0.0, 0.0);
const BLUE: Rgba = Rgba::rgb(0.0, 0.0, 1.0);

/// An 80x40 document with a red square at 20..40 x 10..30 with `styles`.
fn styled_square(styles: &[StyleKind]) -> (Document, document::animation_core::LayerId) {
    let mut doc = blank(80, 40);
    let square = rect_fill(Vec2::new(20.0, 10.0), Vec2::new(40.0, 30.0), RED);
    let layer = add_fill(&mut doc, square);
    doc.layer_mut(layer).unwrap().styles = styles.iter().copied().map(LayerStyle::new).collect();
    (doc, layer)
}

fn shadow(angle: f32, distance: f32, size: f32) -> StyleKind {
    StyleKind::DropShadow {
        color: BLUE,
        opacity: 1.0,
        angle,
        distance,
        size,
        spread: 0.0,
    }
}

#[test]
fn a_drop_shadow_falls_away_from_the_light_and_behind_the_layer() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let gpu = (&device, &queue);
    let (red, blue, none) = ([255, 0, 0, 255], [0, 0, 255, 255], [0; 4]);
    for (angle, shaded, clear) in [
        (180.0, (45, 20), (15, 20)),
        (0.0, (15, 20), (45, 20)),
        (90.0, (30, 35), (30, 5)),
        (-90.0, (30, 5), (30, 35)),
    ] {
        let (doc, _) = styled_square(&[shadow(angle, 8.0, 0.0)]);
        let pixels = render(gpu, &doc, 1.0, None);
        let at = |(x, y)| pixel(&pixels, x, y);
        assert!(close(at((30, 20)), red), "{angle}: {:?}", at((30, 20)));
        assert!(close(at(shaded), blue), "{angle}: {:?}", at(shaded));
        assert_eq!(at(clear), none, "{angle}");
    }

    // The layer's opacity fades the shadow with it, and 0 hides both.
    let (mut doc, layer) = styled_square(&[shadow(180.0, 8.0, 0.0)]);
    doc.layer_mut(layer).unwrap().opacity = 0.5;
    let pixels = render(gpu, &doc, 1.0, None);
    assert!(close(pixel(&pixels, 30, 20), [255, 0, 0, 128]));
    assert!(close(pixel(&pixels, 45, 20), [0, 0, 255, 128]));

    // A mask cuts the shape first, so the shadow follows the mask.
    let (mut doc, _) = styled_square(&[shadow(180.0, 8.0, 0.0)]);
    let half = rect_fill(Vec2::ZERO, Vec2::new(30.0, 40.0), Rgba::WHITE);
    let mask = add_fill(&mut doc, half);
    doc.layer_mut(mask).unwrap().mask = Some(MaskMode::Normal);
    let pixels = render(gpu, &doc, 1.0, None);
    let at = |x| pixel(&pixels, x, 20);
    assert!(close(at(25), red) && close(at(34), blue), "{:?}", at(34));
    assert_eq!(at(45), none);

    // A soft shadow looks the same at every export scale.
    let (doc, _) = styled_square(&[shadow(120.0, 6.0, 10.0)]);
    let (small, large) = (render(gpu, &doc, 1.0, None), render(gpu, &doc, 3.0, None));
    for (x, y) in [(44, 20), (46, 34), (30, 36), (18, 20)] {
        let (a, b) = (pixel(&small, x, y), pixel(&large, x * 3 + 1, y * 3 + 1));
        assert!(a[3].abs_diff(b[3]) <= 4, "{x},{y}: {a:?} != {b:?}");
    }
}

#[test]
fn glows_inner_shadow_and_overlay_stay_on_their_side_of_the_edge() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let gpu = (&device, &queue);
    let (red, none) = ([255, 0, 0, 255], [0; 4]);
    let outer = |spread| StyleKind::OuterGlow {
        color: BLUE,
        opacity: 1.0,
        size: 6.0,
        spread,
    };
    let (doc, _) = styled_square(&[outer(0.0)]);
    let pixels = render(gpu, &doc, 1.0, None);
    let at = |x| pixel(&pixels, x, 20);
    assert!(close(at(21), red), "inside is untouched: {:?}", at(21));
    assert!(
        at(41)[3] > at(43)[3] && at(43)[3] > 10,
        "fades: {:?}",
        at(43)
    );
    assert!(close(at(41), [0, 0, 255, at(41)[3]]));
    assert_eq!(at(60), none);
    let (doc, _) = styled_square(&[outer(1.0)]);
    let pixels = render(gpu, &doc, 1.0, None);
    let at = |x| pixel(&pixels, x, 20);
    assert!(at(44)[3] > 250, "solid up to its size: {:?}", at(44));
    assert!(at(48)[3] < 5, "{:?}", at(48));

    let inner = StyleKind::InnerGlow {
        color: BLUE,
        opacity: 1.0,
        size: 6.0,
        spread: 0.0,
    };
    let (mut doc, layer) = styled_square(&[inner]);
    // At half opacity the glow still only follows the edge.
    doc.layer_mut(layer).unwrap().opacity = 0.5;
    let pixels = render(gpu, &doc, 1.0, None);
    let at = |x| pixel(&pixels, x, 20);
    assert!(at(20)[2] > 150 && at(20)[3] == at(30)[3], "{:?}", at(20));
    assert!(close(at(30), [255, 0, 0, 128]), "{:?}", at(30));
    assert_eq!(at(42), none, "nothing outside");

    // Artwork running off the canvas has no edge there.
    let mut doc = blank(80, 40);
    let square = rect_fill(Vec2::new(-20.0, -20.0), Vec2::new(40.0, 60.0), RED);
    let layer = add_fill(&mut doc, square);
    doc.layer_mut(layer).unwrap().styles = vec![LayerStyle::new(inner)];
    let pixels = render(gpu, &doc, 1.0, None);
    assert!(close(pixel(&pixels, 0, 0), red));

    let cut = StyleKind::InnerShadow {
        color: BLUE,
        opacity: 1.0,
        angle: 180.0,
        distance: 5.0,
        size: 0.0,
        spread: 0.0,
    };
    let (doc, _) = styled_square(&[cut]);
    let pixels = render(gpu, &doc, 1.0, None);
    let at = |x| pixel(&pixels, x, 20);
    assert!(close(at(22), [0, 0, 255, 255]), "{:?}", at(22));
    assert!(close(at(30), red) && at(42) == none);

    let overlay = StyleKind::ColorOverlay {
        color: BLUE,
        opacity: 0.5,
    };
    let (doc, _) = styled_square(&[overlay]);
    let pixels = render(gpu, &doc, 1.0, None);
    assert!(close(pixel(&pixels, 30, 20), [188, 0, 188, 255]));
    assert_eq!(pixel(&pixels, 60, 20), none);
}

#[test]
fn a_stroke_outline_is_even_all_the_way_round() {
    let Ok((device, queue)) = pollster::block_on(headless_device()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let gpu = (&device, &queue);
    let (red, blue, none) = ([255, 0, 0, 255], [0, 0, 255, 255], [0; 4]);
    let outline = |size| StyleKind::Stroke {
        color: BLUE,
        opacity: 1.0,
        size,
    };
    for scale in [1.0, 3.0] {
        let (doc, _) = styled_square(&[outline(6.0)]);
        let pixels = render(gpu, &doc, scale, None);
        let at = |x: f32, y: f32| pixel(&pixels, (x * scale) as u32, (y * scale) as u32);
        assert!(close(at(20.5, 20.5), red), "{:?}", at(20.5, 20.5));
        assert!(close(at(39.5, 10.5), red), "{:?}", at(39.5, 10.5));
        for (x, y) in [(40.5, 20.5), (45.5, 20.5), (14.5, 20.5), (30.5, 35.5)] {
            assert!(close(at(x, y), blue), "{scale}: {x},{y} {:?}", at(x, y));
        }
        for (x, y) in [(46.5, 20.5), (13.5, 20.5), (30.5, 36.5)] {
            assert_eq!(at(x, y), none, "{scale}: {x},{y}");
        }
        // Corners are round: as wide on the diagonal as on the sides.
        assert!(close(at(43.5, 33.5), blue), "{:?}", at(43.5, 33.5));
        assert_eq!(at(45.5, 35.5), none, "{scale}");
    }

    // Artwork running off the canvas has no edge there, and only what is on
    // the canvas is outlined.
    let mut doc = blank(80, 40);
    let layer = add_fill(
        &mut doc,
        rect_fill(Vec2::new(-20.0, -20.0), Vec2::new(20.0, 60.0), RED),
    );
    doc.layer_mut(layer).unwrap().styles = vec![LayerStyle::new(outline(5.0))];
    let pixels = render(gpu, &doc, 1.0, None);
    for y in [0, 20, 39] {
        assert!(close(pixel(&pixels, 0, y), red), "{y}");
        assert!(close(pixel(&pixels, 24, y), blue), "{y}");
        assert_eq!(pixel(&pixels, 26, y), none, "{y}");
    }
}
