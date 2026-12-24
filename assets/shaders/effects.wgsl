// Full-screen passes of adjustment layer effects (ADR-028). Every texture
// holds premultiplied linear colour. Texture coordinates cover the whole
// render target; `rect` is the part of it the canvas covers.

struct Params {
    // Texture coordinates of the canvas's first and last whole pixel centres.
    rect: vec4<f32>,
    a: vec4<f32>,
    b: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var source: texture_2d<f32>;
@group(0) @binding(3) var original: texture_2d<f32>;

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

// Mixes the finished effects over the picture they started from by the
// layer's opacity (`a.x`).
@fragment
fn fs_mix(in: Varying) -> @location(0) vec4<f32> {
    let before = textureSampleLevel(original, samp, in.uv, 0.0);
    let after = textureSampleLevel(source, samp, in.uv, 0.0);
    return mix(before, after, params.a.x);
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
