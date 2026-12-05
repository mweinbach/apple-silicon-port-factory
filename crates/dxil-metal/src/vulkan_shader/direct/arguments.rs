//! MoltenVK 1.4.0 tier-2 descriptor sets. The discrete slots emitted by
//! Naga are temporary names here. Only the final set buffer indexes, field
//! IDs, push index and optional dynamic-offset table reach the driver.
//!
//! See MVKDescriptorSetLayout's sorted allocation, MVKDescriptorSetLayoutBinding::
//! initMetalResourceIndexOffsets and MVKMetalArgumentBuffer::getArgumentPointer.

use super::{invalid, unsupported, Descriptor, Failure};
use crate::spirv_metal::{BindingPlan, MetalSlot};
use std::collections::{BTreeMap, BTreeSet};

type Key = (u32, u32);
const NONE: u32 = u32::MAX;
const PUSH: u32 = 8; // kMVKMaxDescriptorSetCount
const DYNAMIC: u32 = 1;

struct Field {
    buffer: u32,
    texture: u32,
    sampler: u32,
    dynamic: Option<u32>,
}

pub(super) struct Arguments {
    fields: BTreeMap<Key, Field>,
    dynamic_slot: u32,
}

impl Arguments {
    pub fn new(sets: &[Vec<Descriptor>], limit: u32, push: bool) -> Result<Self, Failure> {
        if sets.len() > PUSH as usize || limit < PUSH + u32::from(push) {
            return Err(unsupported("argument buffers overlap vertex streams"));
        }
        let mut fields = BTreeMap::new();
        let mut dynamic = 0u32;
        for (set, descs) in sets.iter().enumerate() {
            let mut sorted = descs.clone();
            sorted.sort_unstable_by_key(|d| d.binding);
            // One shared namespace per set, including descriptors visible
            // only to other stages. Buffers reserve ID 0 for byte ranges.
            let mut id = u32::from(
                sorted
                    .iter()
                    .any(|d| d.count != 0 && matches!(d.kind, 6..=9)),
            );
            for d in sorted {
                if d.count == 0 {
                    continue;
                }
                let mut take = || -> Result<u32, Failure> {
                    let old = id;
                    id = id
                        .checked_add(d.count)
                        .ok_or_else(|| invalid("argument ID overflow"))?;
                    Ok(old)
                };
                let mut f = Field {
                    buffer: NONE,
                    texture: NONE,
                    sampler: NONE,
                    dynamic: None,
                };
                match d.kind {
                    0 => f.sampler = take()?,
                    1 => {
                        f.texture = take()?;
                        f.sampler = take()?;
                    }
                    2 | 3 => f.texture = take()?,
                    6..=9 => {
                        f.buffer = take()?;
                        if d.kind >= 8 {
                            f.dynamic = Some(dynamic);
                            dynamic = dynamic
                                .checked_add(d.count)
                                .ok_or_else(|| invalid("dynamic offset overflow"))?;
                        }
                    }
                    _ => return Err(unsupported(format!("argument descriptor type {}", d.kind))),
                }
                if fields.insert((set as u32, d.binding), f).is_some() {
                    return Err(invalid("duplicate argument binding"));
                }
            }
        }
        let dynamic_slot = limit - 1;
        if dynamic != 0 && dynamic_slot < PUSH + u32::from(push) {
            return Err(unsupported("dynamic offsets overlap argument buffers"));
        }
        Ok(Self {
            fields,
            dynamic_slot,
        })
    }

    // Reserved set rows carry the tier-2 contract and optional dynamic
    // descriptor indexes. Older V1 builds reject these as unmatched rows.
    pub fn rows(&self, used: &[Key], push: bool) -> Result<Vec<[u32; 5]>, Failure> {
        let mut rows = vec![[NONE, NONE, NONE, NONE, NONE]];
        if push {
            rows.push([NONE, 0, PUSH, NONE, NONE]);
        }
        for &(set, binding) in used {
            let f = self.fields.get(&(set, binding)).ok_or_else(bad)?;
            rows.push([set, binding, f.buffer, f.texture, f.sampler]);
            if let Some(offset) = f.dynamic {
                rows[0][2] = self.dynamic_slot;
                rows.push([NONE, DYNAMIC, set, binding, offset]);
            }
        }
        Ok(rows)
    }

    pub fn emit(
        &self,
        mut source: String,
        entry: &str,
        plan: &BindingPlan,
    ) -> Result<String, Failure> {
        if source.contains("pf_mvk_") {
            return Err(unsupported("reserved argument adapter identifier"));
        }
        let mut tags = BTreeMap::new();
        let mut size_sets = BTreeSet::new();
        for r in &plan.resources {
            let set = r.source.space;
            let f = self.fields.get(&(set, r.source.slot)).ok_or_else(bad)?;
            let (kind, id) = match r.slot {
                MetalSlot::Buffer(_) => ("buffer", f.buffer),
                MetalSlot::Texture(_) => ("texture", f.texture),
                MetalSlot::Sampler(_) => ("sampler", f.sampler),
            };
            let index = r.slot.index();
            let tag = format!("[[{kind}({index})]]");
            if id == NONE || tags.insert(tag, (set, id, f.dynamic)).is_some() {
                return Err(bad());
            }
            if r.runtime_array.is_some() {
                size_sets.insert(set);
                source = source.replace(
                    &format!("(_buffer_sizes).pf_bytes[{index}]"),
                    &format!("(_buffer_sizes).pf_mvk_sizes_{set}[{id}]"),
                );
            }
        }
        if plan.sizes_buffer.is_some() {
            if size_sets.is_empty() || source.contains("(_buffer_sizes).pf_bytes") {
                return Err(bad());
            }
            let start = source.find("struct _mslBufferSizes {\n").ok_or_else(bad)?;
            let end = start + source[start..].find("};").ok_or_else(bad)? + 2;
            let mut table = String::from("struct _mslBufferSizes {\n");
            for set in &size_sets {
                table.push_str(&format!("    constant uint* pf_mvk_sizes_{set};\n"));
            }
            table.push_str("};");
            source.replace_range(start..end, &table);
            // Helper calls receive this small table of pointers by value.
            source = source.replace(
                "constant _mslBufferSizes& _buffer_sizes",
                "_mslBufferSizes _buffer_sizes",
            );
        }
        let marker = format!(" {entry}(");
        let start = source.rfind(&marker).ok_or_else(bad)?;
        let mut line = source[..start].rfind('\n').map_or(0, |p| p + 1);
        while source[..line]
            .lines()
            .next_back()
            .is_some_and(|l| l.trim().starts_with("[["))
        {
            line = source[..line - 1].rfind('\n').map_or(0, |p| p + 1);
        }
        let start = start + marker.len();
        let (args, body) = source[start..].split_once(") {\n").ok_or_else(bad)?;
        let mut sets = BTreeMap::<u32, BTreeMap<u32, String>>::new();
        let mut keep = Vec::new();
        let mut aliases = String::new();
        let mut dynamic = false;
        let mut sizes = false;
        let mut push = false;
        for line in args.lines().filter(|l| !l.trim().is_empty()) {
            let arg = line.trim().trim_start_matches(", ").trim_end_matches(',');
            let Some((decl, tag)) = arg.rsplit_once(' ') else {
                return Err(bad());
            };
            if let Some((set, id, offset)) = tags.remove(tag) {
                let (ty, name) = decl.rsplit_once(' ').ok_or_else(bad)?;
                let member = format!("pf_mvk_set_{set}.pf_mvk_field_{id}");
                let field = if let Some(base) = ty.strip_suffix('&') {
                    let ptr = if let Some(index) = offset {
                        dynamic = true;
                        let space = ["constant ", "device ", "const device ", "device const "]
                            .into_iter()
                            .find(|s| base.starts_with(s))
                            .ok_or_else(bad)?;
                        format!("reinterpret_cast<{base}*>(reinterpret_cast<{space}uchar*>({member}) + pf_mvk_offsets[{index}])")
                    } else {
                        member
                    };
                    aliases.push_str(&format!("    {decl} = *{ptr};\n"));
                    format!("{base}*")
                } else if offset.is_none()
                    && (ty.starts_with("metal::texture")
                        || ty.starts_with("metal::depth")
                        || ty == "metal::sampler")
                {
                    aliases.push_str(&format!("    {ty} {name} = {member};\n"));
                    ty.to_owned()
                } else {
                    return Err(bad());
                };
                if sets.entry(set).or_default().insert(id, field).is_some() {
                    return Err(bad());
                }
            } else if decl == "_mslBufferSizes _buffer_sizes"
                && plan
                    .sizes_buffer
                    .is_some_and(|s| tag == format!("[[buffer({s})]]"))
            {
                sizes = true;
            } else if plan.push_constants.is_some() && tag == "[[buffer(0)]]" {
                push = true;
                keep.push(format!("{decl} [[buffer({PUSH})]]"));
            } else if ["[[buffer(", "[[texture(", "[[sampler("]
                .iter()
                .any(|s| arg.contains(s))
            {
                return Err(bad());
            } else {
                keep.push(arg.to_owned());
            }
        }
        if !tags.is_empty()
            || sizes != plan.sizes_buffer.is_some()
            || push != plan.push_constants.is_some()
        {
            return Err(bad());
        }
        if sizes {
            let mut ptrs = Vec::new();
            for set in size_sets {
                if sets
                    .get_mut(&set)
                    .ok_or_else(bad)?
                    .insert(0, "constant uint*".into())
                    .is_some()
                {
                    return Err(bad());
                }
                ptrs.push(format!("pf_mvk_set_{set}.pf_mvk_field_0"));
            }
            aliases.push_str(&format!(
                "    _mslBufferSizes _buffer_sizes = {{{}}};\n",
                ptrs.join(", ")
            ));
        }
        if dynamic {
            keep.push(format!(
                "constant uint* pf_mvk_offsets [[buffer({})]]",
                self.dynamic_slot
            ));
        }
        let mut decls = String::new();
        for (set, fields) in sets {
            let last = *fields.keys().next_back().ok_or_else(bad)?;
            // Each physical tier-2 entry is eight bytes, including unused
            // fields. Bound padding expansion for very sparse large layouts.
            if last >= 65536 {
                return Err(unsupported("argument layout too large to pad"));
            }
            decls.push_str(&format!("struct pf_mvk_args_{set} {{\n"));
            for id in 0..=last {
                let ty = fields.get(&id).map_or("constant void*", String::as_str);
                decls.push_str(&format!("    {ty} pf_mvk_field_{id} [[id({id})]];\n"));
            }
            decls.push_str("};\n");
            keep.push(format!(
                "constant pf_mvk_args_{set}& pf_mvk_set_{set} [[buffer({set})]]"
            ));
        }
        Ok(format!(
            "{}{decls}{}\n  {}\n) {{\n{aliases}{body}",
            &source[..line],
            &source[line..start],
            keep.join(",\n  ")
        ))
    }
}

fn bad() -> Failure {
    unsupported("unexpected direct argument buffer layout or MSL declaration")
}
