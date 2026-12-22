//! The vertex descriptor binds IA attributes starting at 11. Stage linkage
//! instead uses the semantic name and index, with the *signature* width even
//! when the pixel instructions consume a subset of that value.
use super::ir::Program;
use super::operand::Local;
use super::signature::{suffix, SignatureElement};
use super::Error::{Invalid, Unsupported};
use super::{Error, Scalar};
use crate::{runtime::STAGE_IN_ATTRIBUTE_START_INDEX, CompileOptions, ShaderStage, StageInfo, VertexAttribute};
use crate::{FragmentComponent, FragmentDepth, FragmentOutputs};
use std::fmt::Write;

pub(super) struct Stage {
    pub header: String,
    pub init: String,
    pub finish: String,
    pub info: StageInfo,
}

fn interpolation(s: &SignatureElement) -> Result<&'static str, Error> {
    if s.scalar != Scalar::Float && s.interpolation != 1 {
        return Err(Invalid(format!("integer varying {} requires flat interpolation", s.semantic_name)));
    }
    match s.interpolation {
        1 => Ok("flat"),
        2 => Ok("center_perspective"),
        3 => Ok("centroid_perspective"),
        4 => Ok("center_no_perspective"),
        5 => Ok("centroid_no_perspective"),
        6 => Ok("sample_perspective"),
        7 => Ok("sample_no_perspective"),
        n => Err(Unsupported(format!("pixel interpolation mode {n}"))),
    }
}

fn width(s: &SignatureElement) -> u32 {
    s.mask.count_ones()
}

impl Stage {
    pub fn build(p: &Program, entry: &str, opts: &CompileOptions, root: bool, auto_early_depth: bool) -> Result<Self, Error> {
        let mut args = vec![];
        if root {
            args.push(format!("constant uint *root [[buffer({})]]", crate::runtime::ARGUMENT_BUFFER_BIND_POINT));
        }
        if p.stage != ShaderStage::Fragment && opts.sample_mask.is_some() {
            return Err(Unsupported("sample mask on non-pixel stage".into()));
        }
        if p.stage == ShaderStage::Compute {
            let mut init = String::new();
            for (local, attr) in [
                (Local::Dispatch, "thread_position_in_grid"),
                (Local::Group, "threadgroup_position_in_grid"),
                (Local::Thread, "thread_position_in_threadgroup"),
                (Local::Flat, "thread_index_in_threadgroup"),
            ] {
                if !p.locals.contains_key(&local) {
                    continue;
                }
                let name = local.name();
                if local == Local::Flat {
                    args.push(format!("uint in_{name} [[{attr}]]"));
                    writeln!(init, "  const uint4 {name}(in_{name});").unwrap();
                } else {
                    args.push(format!("uint3 in_{name} [[{attr}]]"));
                    writeln!(init, "  const uint4 {name}(in_{name}, 0u);").unwrap();
                }
            }
            return Ok(Self {
                header: format!("[[host_name(\"{entry}\")]] kernel void pf_main({}) {{\n", args.join(", ")),
                init,
                finish: "return;".into(),
                info: StageInfo::Compute { threadgroup_size: p.group.unwrap() },
            });
        }
        let vs = p.stage == ShaderStage::Vertex;
        let mut ia = vec![];
        let (mut vertex_id_index, mut instance_id_index) = (-1, -1);
        let mut fields = String::new();
        let mut init = String::new();
        let mut builtins = std::collections::BTreeSet::new();
        for (i, s) in p.inputs.iter().enumerate().filter(|(_, s)| s.declared_mask != 0) {
            let ty = s.scalar.vector(width(s));
            let bad = || {
                Unsupported(format!(
                    "{:?} input {}{} (system {}, type {ty}, mask {:#x})",
                    p.stage, s.semantic_name, s.semantic_index, s.system_value, s.mask
                ))
            };
            if s.system_value != 0 && !builtins.insert(s.system_value) {
                return Err(Invalid(format!("duplicate system input {}", s.system_value)));
            }
            let expr = match (vs, s.system_value) {
                (true, 0) => {
                    if ia.len() >= 20 {
                        return Err(Unsupported("more than 20 Metal vertex attributes".into()));
                    }
                    let n = ia.len() as u8;
                    let name = format!("{}{}", s.semantic_name, s.semantic_index);
                    if ia.iter().any(|a: &VertexAttribute| a.name.eq_ignore_ascii_case(&name)) {
                        return Err(Unsupported(format!("ambiguous IA semantic with concatenated index {name}")));
                    }
                    ia.push(VertexAttribute { name, attribute_index: n });
                    writeln!(fields, "  {ty} a{i} [[attribute({})]];", STAGE_IN_ATTRIBUTE_START_INDEX + u64::from(n))
                        .unwrap();
                    format!("in.a{i}")
                }
                (true, 6 | 8) if s.scalar == Scalar::Uint && width(s) == 1 => {
                    let builtin = if s.system_value == 6 {
                        vertex_id_index = s.register as i32;
                        "vertex"
                    } else {
                        instance_id_index = s.register as i32;
                        "instance"
                    };
                    args.push(format!("uint {builtin}_index [[{builtin}_id]]"));
                    args.push(format!("uint {builtin}_base [[base_{builtin}]]"));
                    format!("{builtin}_index - {builtin}_base")
                }
                (false, 0) => {
                    writeln!(fields, "  {ty} a{i} [[user({}), {}]];", s.varying(), interpolation(s)?).unwrap();
                    format!("in.a{i}")
                }
                (false, 1) if s.scalar == Scalar::Float && s.mask == 15 && matches!(s.interpolation, 0 | 4) => {
                    args.push("float4 position_in [[position]]".into());
                    "position_in".into()
                }
                (false, 9) if s.scalar == Scalar::Uint && width(s) == 1 => {
                    args.push("bool front [[front_facing]]".into());
                    "front ? ~0u : 0u".into()
                }
                (false, 4 | 5) if s.scalar == Scalar::Uint && width(s) == 1 && s.interpolation == 1 => {
                    let attr = if s.system_value == 4 { "render_target_array_index" } else { "viewport_array_index" };
                    args.push(format!("uint sys{i} [[{attr}]]"));
                    format!("sys{i}")
                }
                (false, 7 | 10) if s.scalar == Scalar::Uint && width(s) == 1 => {
                    let attr = if s.system_value == 7 { "primitive_id" } else { "sample_id" };
                    args.push(format!("uint sys{i} [[{attr}]]"));
                    format!("sys{i}")
                }
                _ => return Err(bad()),
            };
            writeln!(
                init,
                "  v{}.{} = as_type<{}>({expr});",
                s.register,
                suffix(s.mask),
                Scalar::Uint.vector(width(s))
            )
            .unwrap();
        }

        let mut header = String::new();
        if !fields.is_empty() {
            writeln!(header, "struct PFIn {{\n{fields}}};").unwrap();
            args.push("PFIn in [[stage_in]]".into());
        }
        let mut fields = String::new();
        let mut values = vec![];
        let (mut targets, mut integers, mut position) = (0u8, 0u8, false);
        let mut outputs = FragmentOutputs::default();
        if opts.native_fragment.is_some() && p.outputs.iter().any(|s| s.declared_mask == 0) {
            return Err(Unsupported("undeclared pixel signature row".into()));
        }
        let (mut size, mut alignment) = (0u32, 1u32);
        for (i, s) in p.outputs.iter().enumerate().filter(|(_, s)| s.declared_mask != 0) {
            let mut mask = s.mask;
            let mut scalar = s.scalar;
            let mut supply_alpha = false;
            let ty = s.scalar.vector(width(s));
            let local = s.local(false);
            let semantic = s.semantic_name.to_ascii_lowercase();
            let bad = || {
                Unsupported(format!(
                    "{:?} output {}{} (system {}, type {ty}, mask {:#x})",
                    p.stage, s.semantic_name, s.semantic_index, s.system_value, s.mask
                ))
            };
            let attr = if vs {
                match s.system_value {
                    1 if s.scalar == Scalar::Float && s.mask == 15 && s.declared_mask == 15 && !position => {
                        position = true;
                        "position".into()
                    }
                    0 if local != Local::Depth => format!("user({})", s.varying()),
                    _ => return Err(bad()),
                }
            } else if local == Local::Depth
                && semantic == "sv_depth"
                && matches!(s.system_value, 0 | 65)
                && s.semantic_index == 0
                && s.scalar == Scalar::Float
                && s.mask == 1
            {
                outputs.depth = FragmentDepth::Any;
                "depth(any)".into()
            } else if semantic == "sv_target"
                && matches!(s.system_value, 0 | 64)
                && s.semantic_index == s.register
                && s.register < 8
                && matches!(s.mask, 1 | 3 | 7 | 15)
            {
                if let Some(slots) = &opts.native_fragment {
                    let slot = s.register as usize;
                    let component = match s.scalar {
                        Scalar::Float => FragmentComponent::Float,
                        Scalar::Int => FragmentComponent::Sint,
                        Scalar::Uint => FragmentComponent::Uint,
                    };
                    let available = s.declared_mask & !s.read_write_mask;
                    slots.link_color(&mut outputs, slot, component, s.mask, available).map_err(Unsupported)?;
                    let Some(export) = outputs.colors[slot] else { continue };
                    if outputs.float_bits_to_uint & (1 << slot) != 0 {
                        // SM4/5 locals already contain the raw register words.
                        scalar = Scalar::Uint;
                    }
                    supply_alpha = outputs.unspecified_alpha & (1 << slot) != 0;
                    mask = (1 << export.width) - 1;
                }
                let bit = 1u8 << s.register;
                targets |= bit;
                if scalar != Scalar::Float {
                    integers |= bit;
                }
                format!("color({})", s.register)
            } else {
                return Err(bad());
            };
            let ty = scalar.vector(mask.count_ones());
            writeln!(fields, "  {ty} o{i} [[{attr}]];").unwrap();
            if supply_alpha {
                // Read only declared lanes. Pad through RGB as needed, then
                // supply the explicit +0.0 blend alpha.
                let source = s.scalar.vector(width(s));
                let padding = ", 0.0f".repeat(3 - width(s) as usize);
                values.push(format!(
                    "float4(as_type<{source}>({}.{}){padding}, 0.0f)",
                    local.name(), suffix(s.mask)
                ));
            } else if vs && s.system_value == 1 {
                values.push(format!("pf_pos_f32x4({}.{})", local.name(), suffix(mask)));
            } else {
                values.push(format!("as_type<{ty}>({}.{})", local.name(), suffix(mask)));
            }
            let bytes = 4 * width(s).next_power_of_two();
            size = size.next_multiple_of(bytes) + bytes;
            alignment = alignment.max(bytes);
        }
        let info = if vs {
            if !position {
                return Err(Unsupported("raster vertex stage requires a float4 SV_Position output".into()));
            }
            StageInfo::Vertex {
                instance_id_index,
                vertex_id_index,
                vertex_output_size_in_bytes: size.next_multiple_of(alignment),
                needs_draw_params: false,
                inputs: ia,
            }
        } else {
            if opts.int_rt_mask & targets & !integers != 0 {
                return Err(Unsupported("floating output bound to integer render target".into()));
            }
            if let Some(mask) = opts.sample_mask {
                fields.push_str("  uint coverage [[sample_mask]];\n");
                values.push(format!("{mask}u"));
                outputs.coverage = true;
            }
            if opts.native_fragment.is_some() {
                super::registers::check_writes(p, Some(&outputs))?;
                StageInfo::LinkedFragment {
                    outputs,
                    discards: p.discards,
                }
            } else {
                StageInfo::Fragment {
                    num_render_targets: targets.count_ones() as i32,
                    rt_index_int: integers,
                    discards: p.discards,
                }
            }
        };
        let (ret, finish) = if fields.is_empty() {
            ("void", "return;".into())
        } else {
            writeln!(header, "struct PFOut {{\n{fields}}};").unwrap();
            ("PFOut", format!("return PFOut{{ {} }};", values.join(", ")))
        };
        let stage_early_depth = auto_early_depth
            && !vs
            && match &info {
                StageInfo::LinkedFragment { outputs, discards } => {
                    !discards && matches!(outputs.depth, FragmentDepth::None) && !outputs.coverage
                }
                StageInfo::Fragment { discards, .. } => {
                    !discards && matches!(outputs.depth, FragmentDepth::None) && !outputs.coverage
                }
                _ => false,
            };
        if (p.early_depth && opts.sample_mask.is_none()) || stage_early_depth {
            header.push_str("[[early_fragment_tests]]\n");
        }
        let kind = if vs { "vertex" } else { "fragment" };
        writeln!(header, "[[host_name(\"{entry}\")]] {kind} {ret} pf_main({}) {{", args.join(", ")).unwrap();
        Ok(Self { header, init, finish, info })
    }
}
