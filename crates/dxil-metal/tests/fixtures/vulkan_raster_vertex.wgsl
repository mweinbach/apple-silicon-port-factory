// Vary clip w at the three corners. Location four requests screen-linear
// interpolation, so its gradient must remain linear in framebuffer space.
struct Outputs {
    @builtin(position) position: vec4f,
    @location(4) @interpolate(linear) uv: vec2f,
    @location(6) perspective_u: f32,
    @location(2) @interpolate(flat) tag: u32,
}

@group(0) @binding(5) var<storage, read> data: array<u32>;

// The stream supplies XY for position and XYZ for UV. Both Vulkan defaults
// (position Z=0 and W=1) are observable in the result.
@vertex fn main(@location(0) pos: vec4f, @location(1) uv: vec2f,
                @builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Outputs {
    let w = f32(1u << v);
    return Outputs(vec4f(pos.xy * 0.5, pos.z + 0.25, pos.w) * w, uv, uv.x, arrayLength(&data) * 16u + i + v);
}
