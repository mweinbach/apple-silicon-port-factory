// The fixed prefix stays accessible even when the descriptor contains zero
// complete tail elements. One invocation publishes the length to the group.
struct Data {
    prefix: array<u32, 4>,
    tail: array<vec3u>,
}

@group(0) @binding(9) var<storage, read_write> data: Data;
var<workgroup> count: u32;

@compute @workgroup_size(4)
fn main(@builtin(local_invocation_index) i: u32) {
    if (i == 0u) {
        count = arrayLength(&data.tail);
    }
    workgroupBarrier();
    data.prefix[i] = count + (3u - i);
}
