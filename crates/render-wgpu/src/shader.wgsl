// SPDX-License-Identifier: GPL-3.0-or-later
// Map tiles: tile units -> clip space through a per-tile affine transform.

struct TileUniform {
    // clip = pos * scale + offset
    scale: vec2<f32>,
    offset: vec2<f32>,
    // 1.0 when the target format is sRGB (colors must be linearised).
    srgb_target: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var<uniform> tile: TileUniform;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@vertex
fn vs_main(@location(0) pos: vec2<f32>, @location(1) color: vec4<f32>) -> VsOut {
    var out: VsOut;
    out.position = vec4<f32>(pos * tile.scale + tile.offset, 0.0, 1.0);
    var rgb = color.rgb;
    if (tile.srgb_target > 0.5) {
        rgb = to_linear(rgb);
    }
    out.color = vec4<f32>(rgb, color.a);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
