// Two descriptor sets, each with an independent dynamic byte offset.
@group(0) @binding(1) var dst: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(6) var<uniform> color: vec4u;
@group(1) @binding(5) var<storage, read_write> result: array<u32>;

@compute @workgroup_size(2, 2)
fn main(@builtin(local_invocation_id) id: vec3u) {
    let i = 2u * id.y + id.x;
    result[i] = arrayLength(&result) + color[i];
    let rgba = color + vec4u(id.xy, 0u, 0u);
    textureStore(dst, vec2i(id.xy), vec4f(rgba) / 255.0);
}
