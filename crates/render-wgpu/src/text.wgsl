// SPDX-License-Identifier: GPL-3.0-or-later
// Label sprites: SDF glyphs and icons from the glyph atlas (R8, 128/255 on
// the edge, larger inside), drawn in screen px with premultiplied alpha.

struct TextUniform {
    // Column-major: clip (x, y, w) = m * (screen px, 1).
    m: mat3x3<f32>,
    // 1.0 when the target format is sRGB (colors must be linearised).
    srgb_target: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var<uniform> u: TextUniform;
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var atlas_sampler: sampler;

// SDF value on the glyph edge.
const EDGE: f32 = 128.0 / 255.0;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) fill: vec4<f32>,
    @location(2) halo: vec4<f32>,
    // Halo edge (SDF value), opacity.
    @location(3) params: vec2<f32>,
};

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn target_color(c: vec4<f32>) -> vec4<f32> {
    if (u.srgb_target > 0.5) {
        return vec4<f32>(to_linear(c.rgb), c.a);
    }
    return c;
}

@vertex
fn vs_main(
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) fill: vec4<f32>,
    @location(3) halo: vec4<f32>,
    @location(4) params: vec2<f32>,
) -> VsOut {
    var out: VsOut;
    let c = u.m * vec3<f32>(pos, 1.0);
    out.position = vec4<f32>(c.x, c.y, 0.0, c.z);
    out.uv = uv;
    out.fill = target_color(fill);
    out.halo = target_color(halo);
    out.params = params;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let d = textureSample(atlas, atlas_sampler, in.uv).r;
    // Half the SDF change across one screen pixel: a one-pixel ramp.
    let e = max(0.5 * fwidth(d), 1.0e-4);
    let fill_a = smoothstep(EDGE - e, EDGE + e, d) * in.fill.a;
    let halo_a = smoothstep(in.params.x - e, in.params.x + e, d) * in.halo.a;
    // Fill over halo, premultiplied, then the sprite's opacity.
    let rgb = in.fill.rgb * fill_a + in.halo.rgb * halo_a * (1.0 - fill_a);
    let a = fill_a + halo_a * (1.0 - fill_a);
    return vec4<f32>(rgb, a) * in.params.y;
}
