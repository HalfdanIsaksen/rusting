// Composites one layer (or a run of Normal layers) onto the canvas below it
// with a blend mode. Both textures and the output hold premultiplied linear
// colour; each target pixel reads the same pixel of both.

// Index into `BlendMode::ALL`.
override MODE: u32 = 0u;
// Layer mask (ADR-027): 0 none, 1 the layer shows where the mask has paint,
// 2 inverted: where it has none.
override MASK: u32 = 0u;

@group(0) @binding(0) var backdrop: texture_2d<f32>;
@group(0) @binding(1) var layer: texture_2d<f32>;
@group(0) @binding(2) var mask: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    // One triangle covering the whole target.
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

// Hard Light: Multiply or Screen by twice the source.
fn hard_light(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    let multiply = cb * 2.0 * cs;
    let s = 2.0 * cs - 1.0;
    let screen = cb + s - cb * s;
    return select(screen, multiply, cs <= vec3<f32>(0.5));
}

// Soft Light (W3C formula): darkens or lightens the backdrop by the source.
fn soft_light(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    let d = select(sqrt(cb), ((16.0 * cb - 12.0) * cb + 4.0) * cb, cb <= vec3<f32>(0.25));
    let darken = cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
    let lighten = cb + (2.0 * cs - 1.0) * (d - cb);
    return select(lighten, darken, cs <= vec3<f32>(0.5));
}

// The blend function B(cb, cs) of straight backdrop and source colours
// (W3C Compositing and Blending, separable modes).
fn blend(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    switch MODE {
        // Multiply.
        case 1u: {
            return cb * cs;
        }
        // Screen.
        case 2u: {
            return cb + cs - cb * cs;
        }
        // Overlay.
        case 3u: {
            return hard_light(cs, cb);
        }
        // Hard Light.
        case 4u: {
            return hard_light(cb, cs);
        }
        // Soft Light.
        case 5u: {
            return soft_light(cb, cs);
        }
        default: {
            return cs;
        }
    }
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let b = textureLoad(backdrop, pixel, 0);
    var s = textureLoad(layer, pixel, 0);
    if MASK != 0u {
        let coverage = textureLoad(mask, pixel, 0).a;
        s *= select(coverage, 1.0 - coverage, MASK == 2u);
    }
    let cb = b.rgb / max(b.a, 1e-6);
    let cs = s.rgb / max(s.a, 1e-6);
    // Source-over with the blended colour where both are present.
    let rgb = s.rgb * (1.0 - b.a) + b.rgb * (1.0 - s.a) + s.a * b.a * blend(cb, cs);
    return vec4<f32>(rgb, s.a + b.a * (1.0 - s.a));
}
