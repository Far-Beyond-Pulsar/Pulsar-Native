// Everything a canvas draws is one instance of this: a box (filled,
// bordered, rounded, optionally dashed), a glyph, a line segment or a
// triangle, picture or diamond. `apply_contrast_and_gamma_correction` is the UI's own, appended to
// this source, so glyphs come out as the rest of the window draws them.

struct Globals {
    viewport: vec2<f32>,
    contrast: f32,
    pad: f32,
    gamma_ratios: vec4<f32>,
}

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var pictures: texture_2d<f32>;
@group(0) @binding(3) var smoothing: sampler;

const BOX: u32 = 0u;
const DASHED: u32 = 1u;
const GLYPH: u32 = 2u;
const SEGMENT: u32 = 3u;
const TRIANGLE: u32 = 4u;
const IMAGE: u32 = 5u;
const DIAMOND: u32 = 6u;

struct Instance {
    // Box and glyph: x, y, width, height. Segment: both ends. Triangle: two
    // corners.
    @location(0) rect: vec4<f32>,
    @location(1) color: vec4<f32>,
    // Box: the border's colour. Glyph: its texel in the atlas. Triangle: the
    // third corner.
    @location(2) extra: vec4<f32>,
    // Left, top, right, bottom, in pixels.
    @location(3) clip: vec4<f32>,
    // Corner radius, border (or line) width, kind.
    @location(4) shape: vec4<f32>,
}

struct Varying {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) rect: vec4<f32>,
    @location(1) @interpolate(flat) color: vec4<f32>,
    @location(2) @interpolate(flat) extra: vec4<f32>,
    @location(3) @interpolate(flat) clip: vec4<f32>,
    @location(4) @interpolate(flat) shape: vec4<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, instance: Instance) -> Varying {
    let corner = vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u));
    let kind = u32(instance.shape.z);
    var low = instance.rect.xy;
    var high = instance.rect.xy + instance.rect.zw;
    if kind == SEGMENT {
        let reach = vec2<f32>(instance.shape.y * 0.5 + 1.0);
        low = min(instance.rect.xy, instance.rect.zw) - reach;
        high = max(instance.rect.xy, instance.rect.zw) + reach;
    } else if kind == TRIANGLE {
        low = min(min(instance.rect.xy, instance.rect.zw), instance.extra.xy) - vec2<f32>(1.0);
        high = max(max(instance.rect.xy, instance.rect.zw), instance.extra.xy) + vec2<f32>(1.0);
    } else if kind != GLYPH {
        // Room for the soft edge of a box on a fractional position.
        low -= vec2<f32>(1.0);
        high += vec2<f32>(1.0);
    }
    // Nothing outside the clip is rasterised.
    low = max(low, instance.clip.xy);
    high = max(min(high, instance.clip.zw), low);
    let pixel = mix(low, high, corner);
    var out: Varying;
    out.position = vec4<f32>(
        pixel / globals.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0),
        0.0,
        1.0,
    );
    out.rect = instance.rect;
    out.color = instance.color;
    out.extra = instance.extra;
    out.clip = instance.clip;
    out.shape = instance.shape;
    return out;
}

fn rounded_box(point: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let q = abs(point) - half_size + vec2<f32>(radius);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

fn to_segment(point: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let t = clamp(dot(point - a, ab) / max(dot(ab, ab), 0.0001), 0.0, 1.0);
    return length(point - a - ab * t);
}

fn side(point: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let edge = b - a;
    return (edge.x * (point.y - a.y) - edge.y * (point.x - a.x)) / max(length(edge), 0.0001);
}

@fragment
fn fs_main(in: Varying) -> @location(0) vec4<f32> {
    let pixel = in.position.xy;
    // Sampled before any branch: every invocation takes the same path to it.
    let texel = vec2<i32>(in.extra.xy + floor(pixel - in.rect.xy));
    let coverage = textureLoad(atlas, texel, 0).r;
    let corrected = apply_contrast_and_gamma_correction(
        coverage, in.color.rgb, globals.contrast, globals.gamma_ratios);
    let across = clamp((pixel - in.rect.xy) / max(in.rect.zw, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
    let picture = textureSampleLevel(pictures, smoothing, mix(in.extra.xy, in.extra.zw, across), 0.0);
    if pixel.x < in.clip.x || pixel.y < in.clip.y || pixel.x > in.clip.z || pixel.y > in.clip.w {
        discard;
    }
    let kind = u32(in.shape.z);
    if kind == GLYPH {
        return vec4<f32>(in.color.rgb, in.color.a * corrected);
    }
    if kind == IMAGE {
        let inside = clamp(in.rect.zw * 0.5 - abs(pixel - in.rect.xy - in.rect.zw * 0.5) + vec2<f32>(0.5),
            vec2<f32>(0.0), vec2<f32>(1.0));
        return vec4<f32>(picture.rgb, in.color.a * inside.x * inside.y);
    }
    if kind == DIAMOND {
        let reach = max(in.rect.zw * 0.5, vec2<f32>(0.5));
        let offset = abs(pixel - in.rect.xy - reach);
        let dist = (offset.x * reach.y + offset.y * reach.x - reach.x * reach.y) / length(reach);
        return vec4<f32>(in.color.rgb, in.color.a * clamp(0.5 - dist, 0.0, 1.0));
    }
    if kind == SEGMENT {
        let dist = to_segment(pixel, in.rect.xy, in.rect.zw) - in.shape.y * 0.5;
        return vec4<f32>(in.color.rgb, in.color.a * clamp(0.5 - dist, 0.0, 1.0));
    }
    if kind == TRIANGLE {
        let a = side(pixel, in.rect.xy, in.rect.zw);
        let b = side(pixel, in.rect.zw, in.extra.xy);
        let c = side(pixel, in.extra.xy, in.rect.xy);
        // Inside is where all three agree; either winding.
        let dist = min(max(a, max(b, c)), max(-a, max(-b, -c)));
        return vec4<f32>(in.color.rgb, in.color.a * clamp(0.5 - dist, 0.0, 1.0));
    }
    let half_size = in.rect.zw * 0.5;
    let local = pixel - in.rect.xy - half_size;
    let radius = in.shape.x;
    var dist: f32;
    if radius > 0.0 {
        dist = rounded_box(local, half_size, radius);
    } else {
        // Square boxes cover exactly their share of each edge pixel.
        let overlap = clamp(half_size - abs(local) + vec2<f32>(0.5), vec2<f32>(0.0),
            min(in.rect.zw, vec2<f32>(1.0)));
        dist = rounded_box(local, half_size, 0.0);
        if in.shape.y <= 0.0 {
            return vec4<f32>(in.color.rgb, in.color.a * overlap.x * overlap.y);
        }
    }
    let outer = clamp(0.5 - dist, 0.0, 1.0);
    var edge = 0.0;
    if in.shape.y > 0.0 {
        edge = clamp(dist + in.shape.y + 0.5, 0.0, 1.0);
        if kind == DASHED {
            // Along whichever edge is nearer.
            let from_edge = half_size - abs(local);
            let along = select(local.y + half_size.y, local.x + half_size.x, from_edge.y < from_edge.x);
            if fract(along / 6.0) > 0.6 {
                edge = 0.0;
            }
        }
    }
    // The fill and the border, mixed as premultiplied colours.
    let fill = vec4<f32>(in.color.rgb * in.color.a, in.color.a);
    let line = vec4<f32>(in.extra.rgb * in.extra.a, in.extra.a);
    let mixed = mix(fill, line, edge);
    if mixed.a <= 0.0 {
        discard;
    }
    return vec4<f32>(mixed.rgb / mixed.a, mixed.a * outer);
}
