// Vary clip w at the three corners. Location four requests screen-linear
// interpolation, so its gradient must remain linear in framebuffer space.
struct Outputs {
    @builtin(position) position: vec4f,
    @location(4) @interpolate(linear) uv: vec2f,
    @location(2) @interpolate(flat) tag: u32,
}

@group(0) @binding(5) var<storage, read> data: array<u32>;

@vertex fn main(@location(0) pos: vec2f, @location(1) uv: vec2f,
                @builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Outputs {
    let w = f32(1u << v);
    return Outputs(vec4f(pos * 0.5, 0.25, 1.0) * w, uv, arrayLength(&data) * 16u + i);
}
