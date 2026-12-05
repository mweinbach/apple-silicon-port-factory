struct Colors {
    @location(0) raster: vec4f,
    @location(1) gradient: vec4f,
}

@group(0) @binding(5) var<storage, read> data: array<u32>;

@fragment fn main(@builtin(position) p: vec4f, @builtin(front_facing) front: bool,
                  @location(2) @interpolate(flat) tag: u32,
                  @location(6) perspective_u: f32,
                  @location(4) @interpolate(linear) uv: vec2f) -> Colors {
    let raster = vec4f(f32(tag), p.xy - 0.5, select(128.0, 255.0, front)) / 255.0;
    let gradient = vec4f(uv, p.z + 0.5 * perspective_u, f32(data[0] + arrayLength(&data)) / 255.0);
    return Colors(raster, gradient);
}
