//!use helio_prelude
// The VR editor's overlay over the final image: panels sample their texture,
// lines and rings are plain colour.

@group(0) @binding(0) var<storage, read> cameras: array<Camera, 2>;
@group(1) @binding(0) var panel_texture: texture_2d<f32>;
@group(1) @binding(1) var panel_sampler: sampler;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) half_width: f32,
    @location(2) other: vec3<f32>,
    @location(3) along: f32,
    @location(4) uv: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) textured: f32,
    @location(7) flags: u32,
}

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) textured: f32,
}

// `point` in this frame's view space. What follows the view is there
// already, so it holds its place on screen exactly, whatever the camera has
// done since it was published.
fn in_view(point: vec3<f32>, already: bool) -> vec3<f32> {
    if already {
        return point;
    }
    return (cameras[0].view * vec4<f32>(point, 1.0)).xyz;
}

@vertex
fn vs_main(vertex: VertexIn) -> VertexOut {
    var position = in_view(vertex.position, (vertex.flags & 1u) != 0u);
    if vertex.half_width != 0.0 {
        let other = in_view(vertex.other, (vertex.flags & 2u) != 0u);
        let axis = other - position;
        position += axis * vertex.along;
        // The eye is at the origin of view space.
        let side = cross(axis, -position);
        let length_squared = dot(side, side);
        if length_squared > 1e-12 {
            position += side * inverseSqrt(length_squared) * vertex.half_width;
        }
    }
    var clip = cameras[0].proj * vec4<f32>(position, 1.0);
    // The final image is resolved without the temporal jitter the projection
    // carries.
    clip = vec4<f32>(clip.xy - cameras[0].jitter_frame.xy * clip.w, clip.zw);
    // Over everything: only what is behind the camera is clipped.
    clip.z = 0.5 * clip.w;
    var out: VertexOut;
    out.clip = clip;
    out.uv = vertex.uv;
    out.color = vertex.color;
    out.textured = vertex.textured;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // Sampled in uniform control flow, whatever the vertex asked for.
    let texel = textureSample(panel_texture, panel_sampler, in.uv);
    if in.textured > 1.5 {
        return vec4<f32>(texel.rgb, texel.a * in.color.a);
    }
    if in.textured > 0.5 {
        return vec4<f32>(texel.rgb, in.color.a);
    }
    return in.color;
}
