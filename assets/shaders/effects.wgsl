// Full-screen passes of adjustment layer effects and layer styles (ADR-028). Every texture
// holds premultiplied linear colour. Texture coordinates cover the whole
// render target; `rect` is the part of it the canvas covers.

struct Params {
    // Texture coordinates of the canvas's first and last whole pixel centres.
    rect: vec4<f32>,
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var source: texture_2d<f32>;
@group(0) @binding(3) var original: texture_2d<f32>;
// Only read by fs_mix.
@group(0) @binding(4) var mask: texture_2d<f32>;

struct Varying {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> Varying {
    // One triangle covering the whole target.
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: Varying;
    out.position = vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(corner.x, 1.0 - corner.y);
    return out;
}

fn to_srgb(c: vec3<f32>) -> vec3<f32> {
    let v = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(1.055 * pow(v, vec3<f32>(1.0 / 2.4)) - 0.055, v * 12.92, v <= vec3<f32>(0.0031308));
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let v = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(pow((v + 0.055) / 1.055, vec3<f32>(2.4)), v / 12.92, v <= vec3<f32>(0.04045));
}

// The colour effects, chosen by `a.x`. All but Tint work on sRGB-encoded
// values, where equal steps look equal.
@fragment
fn fs_color(in: Varying) -> @location(0) vec4<f32> {
    let s = textureSampleLevel(source, samp, in.uv, 0.0);
    let straight = s.rgb / max(s.a, 1e-6);
    var c = straight;
    switch u32(params.a.x) {
        // Brightness / Contrast.
        case 0u: {
            let contrast = params.a.z;
            let slope = select(1.0 + contrast, 1.0 / max(1.0 - contrast, 0.004), contrast > 0.0);
            c = to_linear((to_srgb(c) + params.a.y - 0.5) * slope + 0.5);
        }
        // Hue / Saturation: turn around the grey axis, scale the distance
        // from grey, then mix toward black or white.
        case 1u: {
            let axis = vec3<f32>(0.57735027);
            let v = to_srgb(c);
            let turned = v * cos(params.a.y) + cross(axis, v) * sin(params.a.y)
                + axis * dot(axis, v) * (1.0 - cos(params.a.y));
            let grey = vec3<f32>(dot(turned, vec3<f32>(0.2126, 0.7152, 0.0722)));
            let saturated = clamp(mix(grey, turned, 1.0 + params.a.z), vec3<f32>(0.0), vec3<f32>(1.0));
            let end = vec3<f32>(step(0.0, params.a.w));
            c = to_linear(mix(saturated, end, abs(params.a.w)));
        }
        // Tint.
        default: {
            c = mix(c, params.b.rgb, params.a.y);
        }
    }
    return vec4<f32>(c * s.a, s.a);
}

// How much a mask covering a pixel by `coverage` lets show. `kind` as MASK in
// composite.wgsl.
fn shown(kind: f32, coverage: f32) -> f32 {
    return array(1.0, coverage, 1.0 - coverage)[u32(kind)];
}

// Mixes the finished effects over the picture they started from by the
// layer's opacity (`a.x`), where its mask (of kind `a.y`) lets them show.
@fragment
fn fs_mix(in: Varying) -> @location(0) vec4<f32> {
    let before = textureSampleLevel(original, samp, in.uv, 0.0);
    let after = textureSampleLevel(source, samp, in.uv, 0.0);
    let coverage = textureSampleLevel(mask, samp, in.uv, 0.0).a;
    return mix(before, after, params.a.x * shown(params.a.y, coverage));
}

// Reads `source` inside the canvas; outside it, its nearest edge pixel.
fn canvas_sample(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(source, samp, clamp(uv, params.rect.xy, params.rect.zw), 0.0);
}

// Copies `source`, also from and to textures of another size: a bilinear
// sample halves a picture exactly, and enlarges a blurred one smoothly.
@fragment
fn fs_copy(in: Varying) -> @location(0) vec4<f32> {
    return canvas_sample(in.uv);
}

// One direction of a Gaussian blur. `a.xy` is the step between pixels and
// `a.z` the standard deviation in pixels.
@fragment
fn fs_blur(in: Varying) -> @location(0) vec4<f32> {
    let sigma = max(params.a.z, 0.01);
    let reach = min(i32(ceil(sigma * 3.0)), 64);
    var sum = canvas_sample(in.uv);
    var total = 1.0;
    for (var i = 1; i <= reach; i++) {
        let x = f32(i);
        let weight = exp(-0.5 * x * x / (sigma * sigma));
        let offset = params.a.xy * x;
        sum += (canvas_sample(in.uv + offset) + canvas_sample(in.uv - offset)) * weight;
        total += 2.0 * weight;
    }
    return sum / total;
}

// The part of the picture that glows in a bloom: colours whose brightest
// channel is above `a.x`, fading in a little above it.
@fragment
fn fs_bright(in: Varying) -> @location(0) vec4<f32> {
    let s = textureSampleLevel(source, samp, in.uv, 0.0);
    let c = to_srgb(s.rgb / max(s.a, 1e-6));
    let brightest = max(c.r, max(c.g, c.b));
    return s * smoothstep(params.a.x, params.a.x + 0.1, brightest);
}

// Screens the blurred bright parts (`source`) over the picture, `a.x` strong.
@fragment
fn fs_bloom(in: Varying) -> @location(0) vec4<f32> {
    let base = textureSampleLevel(original, samp, in.uv, 0.0);
    let glow = min(textureSampleLevel(source, samp, in.uv, 0.0) * params.a.x, vec4<f32>(1.0));
    return base + glow - base * glow;
}

// A styled layer's shape: `source` where its mask (`original`) lets it
// show. `a.x` is the mask's kind.
@fragment
fn fs_shape(in: Varying) -> @location(0) vec4<f32> {
    let coverage = textureSampleLevel(original, samp, in.uv, 0.0).a;
    return textureSampleLevel(source, samp, in.uv, 0.0) * shown(params.a.x, coverage);
}

// Adds one layer style in colour `b` to the layer so far (`original`), from
// its blurred shape (`source`) moved by `c.xy`. `a` is the kind (0 behind
// the layer, 1 inside its edge, 2 all over it, 3 a line around it), the
// opacity, and how much of the soft edge is solid. For a line, `source` comes
// from fs_flood and `a.z` is its width in pixels.
@fragment
fn fs_style(in: Varying) -> @location(0) vec4<f32> {
    let layer = textureSampleLevel(original, samp, in.uv, 0.0);
    let blurred = textureSampleLevel(source, samp, in.uv - params.c.xy, 0.0).a;
    let kind = u32(params.a.x);
    if kind == 3u {
        let near = textureLoad(source, vec2<i32>(in.position.xy), 0);
        // The edge runs through the nearest pixel, as far along as it is
        // covered. The line's own edge is one pixel soft.
        let distance = length(near.xy) - (near.z - 0.5);
        let line = near.w * saturate(params.a.z + 0.5 - distance) * params.a.y;
        return layer + vec4<f32>(params.b.rgb, 1.0) * line * (1.0 - layer.a);
    }
    // Full from where the blur falls to 2% (twice its deviation: the style's
    // size) when all of the edge is solid.
    let solid = params.a.z;
    let edge = select(blurred, 1.0 - blurred, kind == 1u);
    let ramp = saturate((edge - solid * 0.015) / (pow(0.023, solid) - solid * 0.015));
    let amount = select(ramp, 1.0, kind == 2u) * params.a.y;
    if kind == 0u {
        return layer + vec4<f32>(params.b.rgb, 1.0) * amount * (1.0 - layer.a);
    }
    return vec4<f32>(mix(layer.rgb, params.b.rgb * layer.a, amount), layer.a);
}

// Where a jump flood starts: pixels of the shape (`source`) inside the
// canvas know the way to themselves. `xy` is the way to the nearest pixel of
// the shape, `z` how covered that one is, and `w` is 0 if none is known.
@fragment
fn fs_seed(in: Varying) -> @location(0) vec4<f32> {
    let coverage = textureLoad(source, vec2<i32>(in.position.xy), 0).a;
    let margin = 0.5 / vec2<f32>(textureDimensions(source));
    let inside = all(in.uv > params.rect.xy - margin) && all(in.uv < params.rect.zw + margin);
    // shortcut: fainter paint than this gets no line, and paint that is see-through shows the line's colour behind it; revisit if soft brushes need outlines.
    if !inside || coverage < 0.1 {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(0.0, 0.0, coverage, 1.0);
}

// One step of a jump flood: takes over the nearest pixel known by the eight
// neighbours `a.x` pixels away.
@fragment
fn fs_flood(in: Varying) -> @location(0) vec4<f32> {
    let at = vec2<i32>(in.position.xy);
    let size = vec2<i32>(textureDimensions(source));
    var best = vec4<f32>(0.0);
    var nearest = 1e9;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let jump = vec2<i32>(x, y) * i32(params.a.x);
            let place = at + jump;
            if any(place < vec2<i32>(0)) || any(place >= size) {
                continue;
            }
            let known = textureLoad(source, place, 0);
            let way = known.xy + vec2<f32>(jump);
            let distance = length(way) - known.z;
            if known.w > 0.0 && distance < nearest {
                nearest = distance;
                best = vec4<f32>(way, known.zw);
            }
        }
    }
    return best;
}

// `source` times the opacity `a.x`.
@fragment
fn fs_fade(in: Varying) -> @location(0) vec4<f32> {
    return textureSampleLevel(source, samp, in.uv, 0.0) * params.a.x;
}
