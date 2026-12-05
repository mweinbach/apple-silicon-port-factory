//! Adapt host arguments in the pinned Naga writer. Check the complete
//! forms we consume and decline if the writer contract changes.

use super::{compiler, unsupported, Failure};
use crate::spirv_metal::{BindingPlan, MetalSlot, PreparedShader, ShaderTranslation};
use std::collections::BTreeMap;

/// Match the Metal stage input to the physical attribute and reconstruct
/// the Vulkan input after fetch. Vulkan fills absent Y/Z with zero and W
/// with one, and drops excess lanes. Do this explicitly even on GPUs that
/// happen to extend some formats the same way.
pub(super) fn vertex_fetch(
    mut source: String,
    widths: &BTreeMap<u32, (u32, u32)>,
) -> Result<String, Failure> {
    if widths.is_empty() {
        return Ok(source);
    }
    let bad = || unsupported("unexpected MSL vertex input layout");
    let mark = " [[stage_in]]";
    if source.contains("pf_fetch_") || source.matches(mark).count() != 1 {
        return Err(bad());
    }
    let arg_end = source.find(mark).ok_or_else(bad)?;
    let line = source[..arg_end].rsplit_once('\n').ok_or_else(bad)?.1;
    let decl = line.trim().trim_start_matches(", ");
    let (ty, name) = decl.split_once(' ').ok_or_else(bad)?;
    let tag = format!("struct {ty} {{\n");
    let start = source[..arg_end].rfind(&tag).ok_or_else(bad)?;
    let members = &source[start + tag.len()..arg_end];
    let rows = members.split_once("};").ok_or_else(bad)?.0;
    let end = start + tag.len() + rows.len() + 2;
    let mut original = tag.clone();
    let mut fetch = String::from("struct pf_fetch_input {\n");
    let mut values = Vec::new();
    let mut pending = widths.clone();
    for row in rows.lines() {
        let (field, index) = row.trim().split_once(" [[attribute(").ok_or_else(bad)?;
        let loc = index
            .strip_suffix(")]];")
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(bad)?;
        let (kind, field_name) = field.split_once(' ').ok_or_else(bad)?;
        let value = format!("pf_fetch_data.{field_name}");
        original.push_str(&format!("    {field};\n"));
        if let Some((from, to)) = pending.remove(&loc) {
            let scalar = kind
                .trim_start_matches("metal::")
                .trim_end_matches(['2', '3', '4']);
            if !matches!(scalar, "float" | "int" | "uint") {
                return Err(bad());
            }
            let vector = |n| {
                if n == 1 {
                    scalar.to_owned()
                } else {
                    format!("metal::{scalar}{n}")
                }
            };
            if vector(to) != kind {
                return Err(bad());
            }
            fetch.push_str(&format!(
                "    {} {field_name} [[attribute({loc})]];\n",
                vector(from)
            ));
            values.push(if from > to {
                format!("{value}.{}", &"xyz"[..to as usize])
            } else {
                let mut lanes = vec![value];
                lanes.extend((from..to).map(|i| u32::from(i == 3).to_string()));
                format!("{kind}({})", lanes.join(", "))
            });
        } else {
            fetch.push_str(row);
            fetch.push('\n');
            values.push(value);
        }
    }
    if !pending.is_empty() {
        return Err(bad());
    }
    let body = arg_end + source[arg_end..].find(") {\n").ok_or_else(bad)? + 4;
    let local = format!("    const {ty} {name} = {{{}}};\n", values.join(", "));
    let arg = arg_end - decl.len();
    source.insert_str(body, &local);
    source.replace_range(arg..arg_end, "pf_fetch_input pf_fetch_data");
    source.replace_range(start..end, &format!("{original}}};\n{fetch}}};"));
    Ok(source)
}

fn adapt_sizes(
    shader: &PreparedShader<'_>,
    plan: &BindingPlan,
    mut source: String,
) -> Result<String, Failure> {
    let bad = || compiler("unrecognized MSL runtime byte-size interface");
    let tag = "struct _mslBufferSizes {\n";
    let start = source.find(tag).ok_or_else(bad)?;
    let end = start + source[start..].find("};").ok_or_else(bad)?;
    let fields = source[start + tag.len()..end]
        .lines()
        .map(|line| {
            line.trim()
                .strip_prefix("uint ")?
                .strip_suffix(';')
                .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(bad)?;
    let module = shader.module();
    let arrays: Vec<_> = module
        .global_variables
        .iter()
        .filter(|(_, var)| {
            module.types[var.ty]
                .inner
                .needs_host_buffer_byte_size(&module.types)
        })
        .collect();
    if fields.len() != arrays.len() || fields.is_empty() {
        return Err(bad());
    }

    // MoltenVK writes the bound byte range at the Metal buffer index. Naga
    // numbers only runtime arrays, in global order. Size the replacement
    // table through the last *read* slot, leaving descriptor holes intact.
    let mut count = 0;
    for r in &plan.resources {
        let Some(array) = r.runtime_array else {
            continue;
        };
        let MetalSlot::Buffer(slot) = r.slot else {
            return Err(bad());
        };
        count = count.max(u32::from(slot) + 1);
        let index = array.size_index as usize;
        let (_, var) = *arrays.get(index).ok_or_else(bad)?;
        let rb = shader.original_binding(var.binding.ok_or_else(bad)?);
        if (rb.group, rb.binding) != (r.source.space, r.source.slot) {
            return Err(bad());
        }
        let ty = match &module.types[var.ty].inner {
            naga::TypeInner::Struct { members, .. } => members.last().ok_or_else(bad)?.ty,
            _ => var.ty,
        };
        let naga::TypeInner::Array { base, .. } = module.types[ty].inner else {
            return Err(bad());
        };
        let element = module.types[base].inner.size(module.to_ctx());
        let field = &fields[index];
        let offset = array.offset;
        let stride = array.stride;
        // With unchecked (non-robust) access the only size reads are
        // OpArrayLength. Vulkan counts complete strides and permits zero.
        // Naga's WebGPU expression assumes a first element and counts a
        // partially padded last one. Translate that whole expression.
        let old = format!("1 + (_buffer_sizes.{field} - {offset} - {element}) / {stride}");
        let bytes = format!("(_buffer_sizes).pf_bytes[{slot}]");
        let new = if offset == 0 {
            format!("({bytes} / {stride}u)")
        } else {
            format!("({bytes} < {offset}u ? 0u : ({bytes} - {offset}u) / {stride}u)")
        };
        source = source.replace(&old, &new);
    }
    if count == 0 || source.contains("_buffer_sizes.") {
        return Err(bad());
    }
    source.replace_range(
        start + tag.len()..end,
        &format!("    uint pf_bytes[{count}];\n"),
    );
    Ok(source)
}

fn static_workgroup(source: &str, entry: &str, count: usize) -> Result<String, Failure> {
    // The driver never sets dynamic threadgroup lengths for direct modules.
    // Move each already-specialized reference to an uninitialized, statically
    // sized declaration in this kernel. Keep all uses and barriers in place.
    let bad = || unsupported("unexpected MSL threadgroup declaration");
    let marker = format!(" {entry}(");
    let start = source.rfind(&marker).ok_or_else(bad)? + marker.len();
    let (args, body) = source[start..].split_once(") {\n").ok_or_else(bad)?;
    let mut keep = Vec::new();
    let mut shared = Vec::new();
    for line in args.lines().filter(|l| !l.trim().is_empty()) {
        let arg = line.trim().trim_start_matches(", ").trim_end_matches(',');
        if let Some(decl) = arg.strip_prefix("threadgroup ") {
            let (ty, name) = decl.split_once("& ").ok_or_else(bad)?;
            if ty.is_empty()
                || name.is_empty()
                || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return Err(bad());
            }
            shared.push(format!("    threadgroup {ty} {name};\n"));
        } else {
            keep.push(arg);
        }
    }
    if shared.len() != count {
        return Err(bad());
    }
    Ok(format!(
        "{}\n  {}\n) {{\n{}{body}",
        &source[..start],
        keep.join(",\n  "),
        shared.concat()
    ))
}

pub(super) fn adapt(
    shader: &PreparedShader<'_>,
    output: &ShaderTranslation,
) -> Result<String, Failure> {
    let msl = output.translation();
    let plan = output.bindings();
    let mut source = msl.msl_source.clone();
    if plan.sizes_buffer.is_some() {
        source = adapt_sizes(shader, plan, source)?;
    }
    if !plan.threadgroup_memory.is_empty() {
        if msl.stage != crate::ShaderStage::Compute {
            return Err(unsupported("graphics threadgroup memory"));
        }
        source = static_workgroup(
            &source,
            &msl.metal_function_name,
            plan.threadgroup_memory.len(),
        )?;
    }
    Ok(source)
}
