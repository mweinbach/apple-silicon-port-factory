//! The same reflection and provenance fields are used for freshly built
//! libraries and verified cache entries. Unknown facts remain null.

mod opengl;

use super::{parse_json, JsonObj as Obj, JsonValue as Value};
use dxil_metal::{
    formats::{
        library_target, CachedShaderInfo, DirectDetails, LibraryTarget, OfflineAction,
        OfflineShader, ShaderFormatId,
    },
    hash::hash128,
    native::NativeBindings,
    native_dxbc, native_dxil, RootParameterKind, RootParameterLayoutKind as Param,
    RootSignatureDesc, ShaderProducer, ShaderReflection, StageInfo,
};

fn array(values: impl IntoIterator<Item = Value>) -> Value {
    Value::Array(values.into_iter().collect())
}

fn optional(n: Option<u32>) -> Value {
    n.map_or(Value::Null, |n| Value::UInt(n.into()))
}

fn hash(n: u128) -> String {
    format!("{n:032x}")
}

pub fn target(t: Option<LibraryTarget>) -> Value {
    t.map_or(Value::Null, |t| {
        Obj::new()
            .str("sdk", t.platform.sdk())
            .str("deployment", format!("{}.{}", t.min_os.0, t.min_os.1))
            .build()
    })
}

pub(super) fn declared_ranges(ranges: Option<&[dxil_metal::dxbc::ResourceBinding]>) -> Value {
    ranges.map_or(Value::Null, |rows| {
        array(rows.iter().map(|r| {
            Obj::new()
                .opt_str(
                    "class",
                    dxil_metal::DescriptorRangeType::from_raw(r.range_type)
                        .map(|c| format!("{c:?}")),
                )
                .u64("space", r.space.into())
                .u64("first_register", r.lower_bound.into())
                .val(
                    "last_register",
                    optional((r.upper_bound != u32::MAX).then_some(r.upper_bound)),
                )
                .build()
        }))
    })
}

pub(super) fn library_exports(exports: &[dxil_metal::dxbc::LibraryFunction]) -> Value {
    array(exports.iter().map(|f| {
        Obj::new()
            .str("name", &f.unmangled_name)
            .str("symbol", &f.name)
            .str("stage", f.kind.short_name())
            .u64("payload_bytes", f.payload_size.into())
            .u64("attribute_bytes", f.attribute_size.into())
            .u64("features", f.features)
            .u64("min_shader_target", f.min_shader_target.into())
            .build()
    }))
}

fn reflection(r: &ShaderReflection, producer: ShaderProducer) -> Value {
    let entry = Obj::new()
        .str("stage", format!("{:?}", r.stage))
        .str("metal_entry", &r.function_name);
    if matches!(producer, ShaderProducer::Msl | ShaderProducer::Metallib) {
        return entry
            .str("scope", "public_function_only")
            .val("resources", Value::Null)
            .val("function_constants", Value::Null)
            .build();
    }
    let resources = array(r.resources.iter().map(|v| {
        Obj::new()
            .str("class", format!("{:?}", v.resource_type))
            .str("name", &v.name)
            .val("space", optional((v.space != u32::MAX).then_some(v.space)))
            .val("slot", optional((v.slot != u32::MAX).then_some(v.slot)))
            .val(
                "root_offset_bytes",
                optional((v.top_level_offset != u32::MAX).then_some(v.top_level_offset)),
            )
            .u64("size_bytes", v.size_bytes)
            .build()
    }));
    let constants = array(r.function_constants.iter().map(|v| {
        Obj::new()
            .str("name", &v.name)
            .u64("type", v.ty.into())
            .build()
    }));
    let group = r.threadgroup_size().map_or(Value::Null, |size| {
        array(size.map(|v| Value::UInt(v.into())))
    });
    let metadata = if r.json.is_empty() {
        Value::Null
    } else {
        parse_json(&r.json).unwrap_or_else(|_| Value::Str(r.json.clone()))
    };
    let mut result = entry
        .str("scope", "recorded")
        .val("resources", resources)
        .bool("needs_function_constants", r.needs_function_constants)
        .val("function_constants", constants)
        .val("threadgroup_size", group)
        .val("producer_metadata", metadata);
    if let Some((count, integers, discards)) = r.info.fragment_summary() {
        result = result
            .i64("render_targets", count.into())
            .u64("integer_target_mask", integers.into())
            .bool("discards", discards);
    }
    match &r.info {
        StageInfo::Vertex { inputs, .. } => {
            result = result.val(
                "vertex_inputs",
                array(inputs.iter().map(|i| {
                    Obj::new()
                        .str("name", &i.name)
                        .u64("attribute", i.attribute_index.into())
                        .build()
                })),
            );
        }
        StageInfo::LinkedFragment { outputs, .. } => {
            let colors = outputs.colors.iter().enumerate().filter_map(|(i, field)| {
                let f = field.as_ref()?;
                Some(
                    Obj::new()
                        .usize("slot", i)
                        .str("component", format!("{:?}", f.component))
                        .u64("required_mask", f.mask.into())
                        .u64("metal_width", f.width.into())
                        .bool("unspecified_alpha", outputs.unspecified_alpha & (1 << i) != 0)
                        .bool("float_bits_to_uint", outputs.float_bits_to_uint & (1 << i) != 0)
                        .u64("possibly_unwritten", outputs.possibly_unwritten[i].into())
                        .build(),
                )
            });
            result = result
                .val("color_exports", array(colors))
                .str("depth_export", format!("{:?}", outputs.depth))
                .bool("coverage_export", outputs.coverage);
        }
        _ => {}
    }
    result
        .opt_str(
            "stage_info",
            (!matches!(r.info, StageInfo::None)).then(|| format!("{:?}", r.info)),
        )
        .build()
}

pub fn cache(c: &CachedShaderInfo) -> Value {
    Obj::new()
        .u64("version", c.version.into())
        .str("key", hash(c.key))
        .str("producer", c.producer.as_str())
        .usize("metallib_bytes", c.metallib_len)
        .str("metallib_hash", hash(c.metallib_hash))
        .val("reflection", reflection(&c.reflection, c.producer))
        .val(
            "native_bindings",
            c.native_bindings.as_ref().map_or(Value::Null, bindings),
        )
        .build()
}

pub(super) fn root_signature(d: &RootSignatureDesc) -> Value {
    let layout = d.layout();
    let params = array(
        layout
            .parameters
            .iter()
            .zip(&d.parameters)
            .map(|(p, declared)| {
                let obj = Obj::new()
                    .u64("offset_bytes", p.offset.into())
                    .u64("size_bytes", p.size.into())
                    .u64("visibility", p.visibility.into());
                match (&p.kind, &declared.kind) {
                    (
                        Param::DescriptorTable { ranges, .. },
                        RootParameterKind::DescriptorTable(raw),
                    ) => obj.str("kind", "table").val(
                        "ranges",
                        array(ranges.iter().zip(raw).map(|(r, raw)| {
                            Obj::new()
                                .str("class", format!("{:?}", r.range_type))
                                .u64("space", r.register_space.into())
                                .u64("base_register", r.base_shader_register.into())
                                .val("count", optional(r.num_descriptors))
                                .u64("flags", raw.flags.into())
                                .u64(
                                    "declared_offset",
                                    raw.offset_in_descriptors_from_table_start.into(),
                                )
                                .u64("descriptor_index", r.descriptor_offset.into())
                                .u64("offset_bytes", r.byte_offset)
                                .build()
                        })),
                    ),
                    (
                        Param::Constants {
                            shader_register,
                            register_space,
                            num_32bit_values,
                        },
                        _,
                    ) => obj
                        .str("kind", "constants")
                        .u64("space", (*register_space).into())
                        .u64("register", (*shader_register).into())
                        .u64("words", (*num_32bit_values).into()),
                    (
                        Param::Descriptor {
                            kind,
                            shader_register,
                            register_space,
                        },
                        RootParameterKind::Descriptor(_, raw),
                    ) => obj
                        .str("kind", format!("{kind:?}"))
                        .u64("flags", raw.flags.into())
                        .u64("space", (*register_space).into())
                        .u64("register", (*shader_register).into()),
                    _ => unreachable!("layout is derived from this signature"),
                }
                .build()
            }),
    );
    Obj::new()
        .str("canonical_hash", hash(d.canonical_hash()))
        .str("version", format!("{:?}", d.version))
        .u64("flags", d.flags.into())
        .u64("size_bytes", layout.size.into())
        .val("parameters", params)
        .val(
            "static_sampler_offset_bytes",
            optional(layout.static_samplers.map(|s| s.offset)),
        )
        .val(
            "static_samplers",
            array(d.static_samplers.iter().enumerate().map(|(index, s)| {
                Obj::new()
                    .usize("descriptor_index", index)
                    .u64("space", s.register_space.into())
                    .u64("register", s.shader_register.into())
                    .u64("visibility", s.visibility.into())
                    .u64("filter", s.filter.into())
                    .u64("address_u", s.address_u.into())
                    .u64("address_v", s.address_v.into())
                    .u64("address_w", s.address_w.into())
                    .u64("comparison_func", s.comparison_func.into())
                    .u64("max_anisotropy", s.max_anisotropy.into())
                    .u64("border_color", s.border_color.into())
                    .u64("mip_lod_bias_bits", s.mip_lod_bias.to_bits().into())
                    .u64("min_lod_bits", s.min_lod.to_bits().into())
                    .u64("max_lod_bits", s.max_lod.to_bits().into())
                    .u64("flags", s.flags.into())
                    .build()
            })),
        )
        .build()
}

fn location(kind: &str, offset: u32, index: Option<u32>, words: Option<u32>) -> Value {
    Obj::new()
        .str("kind", kind)
        .u64(
            "metal_buffer",
            dxil_metal::runtime::ARGUMENT_BUFFER_BIND_POINT,
        )
        .u64("root_offset_bytes", offset.into())
        .val("descriptor_index", optional(index))
        .val("words", optional(words))
        .build()
}

fn bindings(plan: &NativeBindings) -> Value {
    match plan {
        NativeBindings::OpenGl(m) => opengl::bindings(m),
        NativeBindings::VulkanProgram(m) => {
            let build = m.build.as_ref().map_or(Value::Null, |b| {
                Obj::new()
                    .str("namespace", &b.namespace)
                    .str("compiler", &b.compiler)
                    .str("target", &b.target)
                    .str("library_hash", format!("{:032x}", b.library_hash))
                    .build()
            });
            Obj::new()
                .str("kind", "vulkan_program")
                .str("program_kind", m.kind.as_str())
                .str("request_hash", format!("{:032x}", m.request_hash))
                .val("build", build)
                .build()
        }
        NativeBindings::Vulkan(m) => {
            let build = m.build.as_ref().map_or(Value::Null, |b| {
                Obj::new()
                    .str("namespace", &b.namespace)
                    .str("compiler", &b.compiler)
                    .str("target", &b.target)
                    .str("library_hash", format!("{:032x}", b.library_hash))
                    .build()
            });
            Obj::new()
                .str("kind", "vulkan")
                .str("entry", &m.entry)
                .str("original_hash", format!("{:032x}", m.original_hash))
                .u64("flags", m.flags.into())
                .u64("sizes_words", m.sizes_words.into())
                .val("push_constant_size", optional(m.push_constant_size))
                .u64("resources", m.resources.len() as u64)
                .val("build", build)
                .build()
        }
        // SM1–3 has a register image instead of D3D12 descriptor ranges.
        // The common StageMetadata reflection already spells out that layout
        // in reflection.producer_metadata. Preserve the associated identities.
        NativeBindings::Sm13(m) => {
            let build = m.build.as_ref().map_or(Value::Null, |b| {
                Obj::new()
                    .str("namespace", &b.namespace)
                    .str("compiler", &b.compiler)
                    .str("toolchain", &b.toolchain)
                    .val(
                        "target",
                        target(Some(LibraryTarget {
                            platform: b.target.platform,
                            min_os: b.target.min_os,
                        })),
                    )
                    .str("library_hash", hash(b.library_hash))
                    .build()
            });
            Obj::new()
                .str("kind", "sm1-3")
                .str("original_hash", hash(m.original_hash))
                .str("stage_key", hash(m.stage_key))
                .bool("optimize", m.optimize)
                .val("build", build)
                .build()
        }
        NativeBindings::Dxil(rows) => array(rows.iter().map(|a| {
            use native_dxil::Binding::*;
            use native_dxil::ResourceKind as Kind;
            let loc = match a.binding {
                Root { offset } => location("descriptor", offset, None, None),
                Constants { offset, words } => location("constants", offset, None, Some(words)),
                Table { offset, index } => location("table", offset, Some(index), None),
                StaticSampler { offset, index } => {
                    location("static_sampler", offset, Some(index), None)
                }
                Heap { index } => Obj::new()
                    .str("kind", "heap")
                    .val("root_offset_bytes", Value::Null)
                    .u64("descriptor_index", index.into())
                    .u64(
                        "metal_buffer",
                        if a.class == dxil_metal::DescriptorRangeType::Sampler {
                            dxil_metal::runtime::SAMPLER_HEAP_BIND_POINT
                        } else {
                            dxil_metal::runtime::DESCRIPTOR_HEAP_BIND_POINT
                        },
                    )
                    .build(),
            };
            let obj = match a.kind {
                Kind::Structured { stride } => Obj::new().u64("stride_bytes", stride.into()),
                Kind::ConstantBuffer { bytes } => Obj::new().u64("constant_bytes", bytes.into()),
                Kind::TypedBuffer { component } => {
                    Obj::new().u64("component_type", component.into())
                }
                other => Obj::new().val("component_type", optional(other.texture_component())),
            };
            // A finite table can include the last u32 register. Only a
            // direct heap selection lacks a logical register and space.
            let declared = !matches!(a.binding, Heap { .. });
            obj.str("class", format!("{:?}", a.class))
                .val("space", optional(declared.then_some(a.space)))
                .val("register", optional(declared.then_some(a.register)))
                .str("resource", format!("{:?}", a.kind))
                .val("count", optional(a.count))
                .val("index_value", optional(a.index_value))
                .val(
                    "root_index",
                    a.root_index.map_or(Value::Null, |p| {
                        Obj::new()
                            .u64("root_offset_bytes", p.offset.into())
                            .u64("shift", p.shift.into())
                            .u64("mask", p.mask.into())
                            .u64("add", p.add.into())
                            .build()
                    }),
                )
                .bool("nonuniform", a.nonuniform)
                .bool("guarded_raw", a.guarded_raw)
                .bool("guarded_texture", a.guarded_texture)
                .opt_str("indexed_draw", a.indexed_draw.map(|s| format!("{s:?}")))
                .u64("flags", a.flags.into())
                .bool("read", a.read)
                .bool("write", a.write)
                .bool("atomic", a.atomic)
                .bool("sampled", a.sampled)
                .bool("texel_load", a.texel_load)
                .bool("comparison", a.comparison)
                .bool("zero_bias", a.zero_bias)
                .str("sampler_lod", format!("{:?}", a.sampler_lod))
                .val("instruction_clamp", a.instruction_clamp.map_or(Value::Null, Value::Bool))
                .val(
                    "heap_lod_sampler_rows",
                    array(a.heap_lod_samplers.iter().map(|&i| Value::UInt(i.into()))),
                )
                .bool("fractional_lod", a.fractional_lod)
                .val(
                    "cube_sampler_rows",
                    a.cube_samplers.as_ref().map_or(Value::Null, |rows| {
                        array(rows.iter().map(|&i| Value::UInt(i.into())))
                    }),
                )
                .val(
                    "packed_sampler_rows",
                    a.packed_samplers.as_ref().map_or(Value::Null, |rows| {
                        array(rows.iter().map(|&i| Value::UInt(i.into())))
                    }),
                )
                .bool("float16_filter", a.float16_filter)
                .bool("counter", a.counter)
                .bool("globally_coherent", a.globally_coherent)
                .bool("raster_ordered", a.raster_ordered)
                .val("location", loc)
                .build()
        })),
        NativeBindings::Dxbc(rows) => array(rows.iter().map(|a| {
            use native_dxbc::Location::*;
            use native_dxbc::Resource as Kind;
            let loc = match a.location {
                Linear { offset } => location("linear", offset, None, None),
                RootDescriptor { offset } => location("descriptor", offset, None, None),
                Constants { offset, words } => location("constants", offset, None, Some(words)),
                Table { offset, index } => location("table", offset, Some(index), None),
                StaticSampler { offset, index } => {
                    location("static_sampler", offset, Some(index), None)
                }
            };
            let obj = match a.resource {
                Kind::StructuredBuffer { stride } => Obj::new().u64("stride_bytes", stride.into()),
                Kind::ConstantBuffer { vectors } => {
                    Obj::new().u64("constant_bytes", u64::from(vectors) * 16)
                }
                Kind::Texture2D(t)
                | Kind::Texture2DArray(t)
                | Kind::TextureCube(t)
                | Kind::TypedBuffer(t) => Obj::new().str("scalar", format!("{t:?}")),
                _ => Obj::new(),
            };
            obj.str("class", format!("{:?}", a.class))
                .u64("space", 0)
                .u64("register", a.register.into())
                .str("resource", format!("{:?}", a.resource))
                .bool("read", a.read)
                .bool("write", a.write)
                .bool("counter", a.counter)
                .bool("comparison", a.comparison)
                .bool("atomic", a.atomic)
                .val(
                    "float16_sampler_mask",
                    a.filter_samplers
                        .map_or(Value::Null, |m| Value::UInt(m.into())),
                )
                .val("location", loc)
                .build()
        })),
    }
}

fn direct(d: &DirectDetails) -> Value {
    Obj::new()
        .str("policy", d.policy.as_str())
        .opt_str("backend", d.backend.map(|k| format!("{k:?}")))
        .opt_str("namespace", d.namespace.clone())
        .opt_str(
            "min_gpu_family_option",
            d.min_gpu_family.map(|family| format!("{family:?}")),
        )
        .str("root_origin", d.root_origin)
        .bool("overrides_embedded", d.overrides_embedded)
        .val("root", d.root.as_ref().map_or(Value::Null, root_signature))
        .opt_str("fallback", d.fallback.clone())
        .build()
}

/// Add input paths and written outputs in the command, outside compiler identity.
pub fn report(s: &OfflineShader) -> Obj {
    let lib = s.compiled();
    let reflection = reflection(s.reflection(), s.producer());
    let toolchain = s.toolchain.clone().or_else(|| match s.native_bindings() {
        Some(NativeBindings::Sm13(m)) => Some(m.build.as_ref()?.toolchain.clone()),
        _ if s.producer() == ShaderProducer::Naga => Some(
            reflection
                .get("producer_metadata")?
                .get("toolchain")?
                .as_str()?
                .to_owned(),
        ),
        _ => None,
    });
    let converted = match s.action {
        OfflineAction::Pipeline => Value::Null,
        action => Value::Bool(matches!(
            action,
            OfflineAction::Translate | OfflineAction::Compile
        )),
    };
    Obj::new()
        .str("format_code", s.source_format.code())
        .str("action", s.action.as_str())
        .val("converted", converted)
        .str("producer", s.producer().as_str())
        .opt_str("source_entry", s.source_entry.clone())
        .val("reflection", reflection)
        .val(
            "native_bindings",
            s.native_bindings().map_or(Value::Null, bindings),
        )
        .val("direct3d", s.direct.as_ref().map_or(Value::Null, direct))
        .val(
            "requested_target",
            target(s.requested_target.map(|t| LibraryTarget {
                platform: t.platform,
                min_os: t.min_os,
            })),
        )
        .val(
            "library_target",
            target(lib.and_then(|l| library_target(&l.metallib))),
        )
        .opt_str("toolchain", toolchain)
        .opt_str(
            "key",
            lib.filter(|_| s.source_format != ShaderFormatId::MetalMetallib)
                .map(|l| hash(l.key)),
        )
        .opt_str(
            "msl_hash",
            s.msl_source
                .as_ref()
                .map(|src| hash(hash128(src.as_bytes()))),
        )
        .opt_str("metallib_hash", lib.map(|l| hash(hash128(&l.metallib))))
        .usize("metallib_bytes", lib.map_or(0, |l| l.metallib.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_fragment_reports_exact_lanes_alongside_the_legacy_summary() {
        use dxil_metal::{FragmentComponent, FragmentOutputs, FragmentTarget, ShaderStage};
        let mut outputs = FragmentOutputs::default();
        outputs.colors[3] =
            Some(FragmentTarget { component: FragmentComponent::Sint, mask: 2, width: 4 });
        outputs.possibly_unwritten[3] = 2;
        outputs.colors[5] =
            Some(FragmentTarget { component: FragmentComponent::Float, mask: 9, width: 4 });
        outputs.unspecified_alpha = 1 << 5;
        outputs.colors[6] =
            Some(FragmentTarget { component: FragmentComponent::Uint, mask: 1, width: 1 });
        outputs.float_bits_to_uint = 1 << 6;
        let r = ShaderReflection {
            stage: ShaderStage::Fragment,
            function_name: "pixel".into(),
            resources: vec![],
            needs_function_constants: false,
            function_constants: vec![],
            info: StageInfo::LinkedFragment {
                outputs,
                discards: true,
            },
            json: String::new(),
        };
        let report = reflection(&r, ShaderProducer::NativeDxil);
        assert_eq!(report.get("render_targets").unwrap().as_u64(), Some(3));
        assert_eq!(report.get("integer_target_mask").unwrap().as_u64(), Some(72));
        assert_eq!(report.get("discards").unwrap().as_bool(), Some(true));
        let colors = report.get("color_exports").unwrap().as_array().unwrap();
        assert_eq!(colors.len(), 3);
        let f = &colors[0];
        assert_eq!(f.get("slot").unwrap().as_u64(), Some(3));
        assert_eq!(f.get("required_mask").unwrap().as_u64(), Some(2));
        assert_eq!(f.get("metal_width").unwrap().as_u64(), Some(4));
        assert_eq!(f.get("component").unwrap().as_str(), Some("Sint"));
        assert_eq!(f.get("possibly_unwritten").unwrap().as_u64(), Some(2));
        assert_eq!(colors[1].get("possibly_unwritten").unwrap().as_u64(), Some(0));
        for (field, alpha, bits) in
            [(&colors[0], false, false), (&colors[1], true, false), (&colors[2], false, true)]
        {
            assert_eq!(field.get("unspecified_alpha").unwrap().as_bool(), Some(alpha));
            assert_eq!(field.get("float_bits_to_uint").unwrap().as_bool(), Some(bits));
        }
    }

    fn example_accesses() -> (native_dxil::ResourceAccess, native_dxil::ResourceAccess) {
        let heap = native_dxil::ResourceAccess {
            class: dxil_metal::DescriptorRangeType::Uav,
            register: u32::MAX,
            space: u32::MAX,
            kind: native_dxil::ResourceKind::Raw,
            binding: native_dxil::Binding::Heap { index: 7 },
            count: None,
            index_value: Some(42),
            mip_guard: None,
            inactive: None,
            guarded_raw: false,
            guarded_texture: false,
            indexed_draw: None,
            root_index: Some(native_dxil::RootIndex {
                offset: 12,
                shift: 16,
                mask: 255,
                add: u32::MAX,
            }),
            nonuniform: true,
            flags: 3,
            read: true,
            write: true,
            atomic: true,
            sampled: false,
            texel_load: false,
            comparison: false,
            zero_bias: false,
            sampler_lod: Default::default(),
            instruction_clamp: None,
            heap_lod_samplers: Box::default(),
            fractional_lod: false,
            cube_samplers: None,
            packed_samplers: None,
            float16_filter: false,
            counter: false,
            globally_coherent: false,
            raster_ordered: false,
        };
        let last = native_dxil::ResourceAccess {
            binding: native_dxil::Binding::Table {
                offset: 8,
                index: 2,
            },
            space: 7,
            count: Some(1),
            index_value: None,
            root_index: None,
            nonuniform: false,
            ..heap.clone()
        };
        (heap, last)
    }

    #[test]
    fn sampler_clamp_distinguishes_legacy_from_both_proven_states() {
        use native_dxil::SamplerLod::{Explicit, Implicit, Unknown};
        let (_, table) = example_accesses();
        for (lod, name, clamp, expected) in [
            (Unknown, "Unknown", None, Value::Null),
            (Explicit, "Explicit", Some(false), Value::Bool(false)),
            (Implicit, "Implicit", Some(true), Value::Bool(true)),
        ] {
            let sampler = native_dxil::ResourceAccess {
                class: dxil_metal::DescriptorRangeType::Sampler,
                kind: native_dxil::ResourceKind::Sampler,
                register: 2,
                flags: 1,
                write: false,
                atomic: false,
                sampler_lod: lod,
                instruction_clamp: clamp,
                ..table.clone()
            };
            let report = bindings(&NativeBindings::Dxil(vec![sampler]));
            let row = &report.as_array().unwrap()[0];
            assert_eq!(row.get("instruction_clamp"), Some(&expected));
            assert_eq!(row.get("sampler_lod").unwrap().as_str(), Some(name));
        }
    }

    #[test]
    fn heap_minimum_links_use_stage_row_numbers() {
        use dxil_metal::DescriptorRangeType as Class;
        use native_dxil::{Binding, ResourceKind, SamplerLod};
        let (heap, _) = example_accesses();
        let image = native_dxil::ResourceAccess {
            class: Class::Srv,
            kind: ResourceKind::Texture2d { component: 9 },
            count: Some(1),
            index_value: None,
            root_index: None,
            sampled: true,
            write: false,
            atomic: false,
            nonuniform: false,
            heap_lod_samplers: Box::new([1, 2]),
            fractional_lod: true,
            packed_samplers: Some(Box::new([1, 2])),
            float16_filter: true,
            ..heap
        };
        let sampler = |index| native_dxil::ResourceAccess {
            class: Class::Sampler,
            kind: ResourceKind::Sampler,
            binding: Binding::Heap { index },
            sampled: false,
            instruction_clamp: Some(false),
            sampler_lod: SamplerLod::ImplicitGradient,
            heap_lod_samplers: Box::default(),
            fractional_lod: false,
            packed_samplers: None,
            float16_filter: false,
            ..image.clone()
        };
        let (a, b) = (sampler(8), sampler(12));
        let report = bindings(&NativeBindings::Dxil(vec![image, a, b]));
        let rows = report.as_array().unwrap();
        assert_eq!(rows[0].get("float16_filter"), Some(&Value::Bool(true)));
        assert_eq!(rows[0].get("fractional_lod"), Some(&Value::Bool(true)));
        assert_eq!(rows[1].get("fractional_lod"), Some(&Value::Bool(false)));
        assert_eq!(rows[1].get("float16_filter"), Some(&Value::Bool(false)));
        assert_eq!(
            rows[0].get("packed_sampler_rows"),
            rows[0].get("heap_lod_sampler_rows")
        );
        let links = |i: usize| {
            report.as_array().unwrap()[i]
                .get("heap_lod_sampler_rows")
                .unwrap()
                .as_array()
                .unwrap()
        };
        assert_eq!(links(0), [Value::UInt(1), Value::UInt(2)]);
        assert!(links(1).is_empty() && links(2).is_empty());
    }

    #[test]
    fn half_sample_report_distinguishes_unknown_from_no_samplers() {
        for (filter_samplers, expected) in [
            (None, Value::Null),
            (Some(0), Value::UInt(0)),
            (Some(0x8001), Value::UInt(0x8001)),
        ] {
            let report = bindings(&NativeBindings::Dxbc(vec![native_dxbc::Binding {
                class: dxil_metal::DescriptorRangeType::Srv,
                register: 2,
                resource: native_dxbc::Resource::Texture2D(native_dxbc::Scalar::Float),
                location: native_dxbc::Location::Table {
                    offset: 8,
                    index: 2,
                },
                read: true,
                write: false,
                counter: false,
                comparison: false,
                atomic: false,
                filter_samplers,
            }]));
            let image = &report.as_array().unwrap()[0];
            assert_eq!(image.get("float16_sampler_mask"), Some(&expected));
        }
    }

    #[test]
    fn direct_heap_preserves_unknown_extent_dynamic_index_and_atomic_access() {
        let (heap, last) = example_accesses();
        let report = bindings(&NativeBindings::Dxil(vec![heap, last]));
        let rows = report.as_array().unwrap();
        let access = &rows[0];
        for key in ["count", "register", "space"] {
            assert_eq!(access.get(key), Some(&Value::Null));
        }
        assert_eq!(access.get("instruction_clamp"), Some(&Value::Null));
        assert_eq!(access.get("index_value").unwrap().as_u64(), Some(42));
        let proof = access.get("root_index").unwrap();
        for (key, value) in [
            ("root_offset_bytes", 12),
            ("shift", 16),
            ("mask", 255),
            ("add", u32::MAX),
        ] {
            assert_eq!(proof.get(key).unwrap().as_u64(), Some(value.into()));
        }
        assert_eq!(access.get("atomic").unwrap().as_bool(), Some(true));
        assert_eq!(access.get("raster_ordered").unwrap().as_bool(), Some(false));
        let loc = access.get("location").unwrap();
        assert_eq!(loc.get("metal_buffer").unwrap().as_u64(), Some(0));
        assert_eq!(loc.get("descriptor_index").unwrap().as_u64(), Some(7));
        assert_eq!(rows[1].get("space").unwrap().as_u64(), Some(7));
        assert_eq!(
            rows[1].get("register").unwrap().as_u64(),
            Some(u32::MAX.into())
        );
        assert_eq!(rows[1].get("root_index"), Some(&Value::Null));
    }
}
