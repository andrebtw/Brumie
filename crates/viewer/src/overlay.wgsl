// SPDX-License-Identifier: GPL-3.0-or-later
// A textured quad. `rect` is (left, top, right, bottom) in clip space.
struct Quad {
    rect: vec4<f32>,
}

@group(0) @binding(0) var<uniform> quad: Quad;
@group(0) @binding(1) var label_tex: texture_2d<f32>;
@group(0) @binding(2) var label_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    let u = f32(i & 1u);
    let v = f32(i >> 1u);
    var out: VsOut;
    out.pos = vec4<f32>(mix(quad.rect.x, quad.rect.z, u), mix(quad.rect.y, quad.rect.w, v), 0.0, 1.0);
    out.uv = vec2<f32>(u, v);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(label_tex, label_sampler, in.uv);
}
