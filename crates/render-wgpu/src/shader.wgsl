// SPDX-License-Identifier: GPL-3.0-or-later
// Every draw: mesh units -> clip space (x, y, w) through a 3x3 projective
// matrix, with the mesh position clipped to a rect in the fragment shader.

struct DrawUniform {
    // Column-major: clip (x, y, w) = m * (pos, 1).
    m: mat3x3<f32>,
    // x0, y0, x1, y1 in mesh units: fragments outside are discarded.
    clip: vec4<f32>,
    // 1.0 when the target format is sRGB (colors must be linearised).
    srgb_target: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var<uniform> draw: DrawUniform;

// Neighbouring clip rects overlap by this much (mesh units), so float error
// in the interpolated position never leaves a sample uncovered on a seam.
const CLIP_EPS: f32 = 0.01;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) mesh_pos: vec2<f32>,
};

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@vertex
fn vs_main(@location(0) pos: vec2<f32>, @location(1) color: vec4<f32>) -> VsOut {
    var out: VsOut;
    let c = draw.m * vec3<f32>(pos, 1.0);
    out.position = vec4<f32>(c.x, c.y, 0.0, c.z);
    out.mesh_pos = pos;
    var rgb = color.rgb;
    if (draw.srgb_target > 0.5) {
        rgb = to_linear(rgb);
    }
    out.color = vec4<f32>(rgb, color.a);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = in.mesh_pos;
    if (any(p < draw.clip.xy - CLIP_EPS) || any(p > draw.clip.zw + CLIP_EPS)) {
        discard;
    }
    return in.color;
}
