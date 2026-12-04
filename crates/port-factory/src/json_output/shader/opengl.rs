//! Guest names and bindings are distinct from Naga's lowered GLSL interface.

use super::{array, hash, optional, Obj, Value};
use dxil_metal::{spirv_metal::opengl as gl, CompilerPolicy};

fn variables(vars: &[gl::Variable]) -> Value {
    array(vars.iter().map(|v| {
        Obj::new()
            .str("name", &v.name)
            .u64("location", v.location.into())
            .bool("explicit", v.explicit)
            .u64("lanes", v.lanes.into())
            .bool("noperspective", v.noperspective)
            .build()
    }))
}

pub(super) fn bindings(m: &gl::StageMetadata) -> Value {
    let build = m.build.as_ref().map_or(Value::Null, |b| {
        Obj::new()
            .str("namespace", &b.namespace)
            .opt_str(
                "policy",
                CompilerPolicy::from_namespace(&b.namespace).map(|p| p.as_str().to_owned()),
            )
            .str("compiler", &b.compiler)
            .str("tools_hash", hash(b.tools_hash))
            .str("target", &b.target)
            .str("library_hash", hash(b.library_hash))
            .build()
    });
    let uniforms = array(m.uniforms.iter().map(|binding| {
        let u = &binding.uniform;
        let combined = binding.sampler.is_some();
        Obj::new()
            .str("name", &u.name)
            .str("type", format!("{:?}", u.ty))
            .usize("words", u.ty.words())
            .val("location", optional(u.location))
            .val("initial_unit", optional(combined.then_some(u.unit)))
            .val(
                "metal_texture",
                optional(combined.then_some(binding.slot.into())),
            )
            .val("metal_sampler", optional(binding.sampler.map(u32::from)))
            .val(
                "metal_buffer",
                optional((!combined).then_some(binding.slot.into())),
            )
            .build()
    }));
    let blocks = array(m.blocks.iter().map(|b| {
        Obj::new()
            .str("name", &b.name)
            .str("layout_hash", hash(b.layout_hash))
            .bool("storage", b.storage)
            .u64("binding", b.binding.into())
            .u64("metal_buffer", b.slot.into())
            .u64("min_bytes", b.min_bytes.into())
            .bool("writable", b.writable)
            .val("size_index", optional(b.size_index))
            .build()
    }));
    let memory = array(m.threadgroup.iter().map(|&(index, length)| {
        Obj::new()
            .u64("index", index.into())
            .u64("length", length.into())
            .build()
    }));
    Obj::new()
        .str("kind", "opengl")
        .str("original_hash", hash(m.original_hash))
        .bool("optimize", m.optimize)
        .val("inputs", variables(&m.inputs))
        .val("outputs", variables(&m.outputs))
        .val("uniforms", uniforms)
        .val("blocks", blocks)
        .u64("reserved_vertex_buffer", gl::VERTEX_BUFFER.into())
        .u64("sizes_words", m.sizes_words.into())
        .val(
            "sizes_buffer",
            optional((m.sizes_words != 0).then_some(gl::SIZES_BUFFER.into())),
        )
        .val("threadgroup_memory", memory)
        .val("build", build)
        .build()
}
