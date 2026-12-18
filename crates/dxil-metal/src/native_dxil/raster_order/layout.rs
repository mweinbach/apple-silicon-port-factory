//! Give each argument containing an ordered resource one concrete layout.
//! Every access through it, including ordinary siblings, must follow that
//! type. Mixing untyped pointer walks into a reflected resource tree can
//! lose ordering metadata or fail in the Metal pipeline compiler.
use super::super::{
    arrays, bindings::Plan, invalid, texture, unsupported, Binding, ResourceAccess,
    ResourceKind as Kind, Result,
};
use crate::{runtime, DescriptorRangeType as Class};
use std::{collections::BTreeMap, fmt::Write};

// The D3D visible resource heap has at most a million slots. Bound the
// reflected span (including skipped entries) too. No host allocation scales
// with this number. The Metal texture limit applies across nested arguments.
const MAX_SLOTS: u32 = 1_000_000;

fn check_ordered(r: &ResourceAccess) -> Result<()> {
    if r.class != Class::Uav || r.comparison || r.sampled || r.zero_bias {
        return Err(invalid(
            "raster order requires a UAV load, store or dimensions query",
        ));
    }
    match r.kind {
        Kind::Raw
        | Kind::Texture2d {
            component: 4 | 5 | 9,
        } => {}
        Kind::Structured { stride } => {
            // The wire reader also enters here, without DXIL declaration checks.
            arrays::view_kind(r.class, r.kind.dxil(), stride)?;
        }
        kind => {
            return Err(unsupported(format!(
                "rasterizer-ordered {kind:?} has no tested Metal layout"
            )))
        }
    }
    if r.texel_load && (!r.read || r.kind.texture_component().is_none()) {
        return Err(invalid("inconsistent ordered texture load"));
    }
    Ok(())
}

fn member(r: &ResourceAccess, stage: &[ResourceAccess]) -> Result<String> {
    match r.kind {
        Kind::Raw | Kind::Structured { .. } | Kind::ConstantBuffer { .. } => {
            Ok(if r.raster_ordered {
                "PFOrderedBuffer"
            } else {
                "PFBuffer"
            }
            .into())
        }
        Kind::Sampler => Ok("PFSampler".into()),
        // Ordinary Buffer<T> SRVs can share the ordered root. Both the
        // texture and software layouts use this same 24-byte slot.
        Kind::TypedBuffer { component } if r.class == Class::Srv && !r.write => {
            super::super::typed_buffer::descriptor_type(component, "read")
        }
        Kind::Texture2d { component } if r.raster_ordered => {
            let t = match component {
                4 => "int",
                5 => "uint",
                9 => "float",
                _ => return Err(invalid("invalid ordered texture component")),
            };
            Ok(format!("PFOrderedTexture<{t}>"))
        }
        k if k.texture_component().is_some() => {
            texture::descriptor_type(r, r.needs_texture_read_write(stage))
        }
        k => Err(unsupported(format!("{k:?} sibling in an ordered argument"))),
    }
}

struct Field {
    end: u32,
    ty: String,
}

#[derive(Default)]
struct Table(BTreeMap<u32, Field>);

impl Table {
    // Insert in start order. Merge touching equal types into one array so
    // even overlapping lane-varying selections stay inside a single field.
    fn add(&mut self, index: u32, count: Option<u32>, ty: String) -> Result<()> {
        let n = count
            .ok_or_else(|| unsupported("unbounded descriptor in a raster-ordered argument"))?;
        let end = index
            .checked_add(n)
            .filter(|&e| n != 0 && e <= MAX_SLOTS)
            .ok_or_else(|| {
                unsupported("raster-ordered descriptor span exceeds argument layout limit")
            })?;
        if let Some(mut last) = self.0.last_entry() {
            let prev = last.get_mut();
            if index < prev.end && prev.ty != ty {
                return Err(unsupported(
                    "incompatible overlapping fields in a raster-ordered table or heap",
                ));
            }
            if index <= prev.end && prev.ty == ty {
                prev.end = end.max(prev.end);
                return Ok(());
            }
        }
        self.0.insert(index, Field { end, ty });
        Ok(())
    }

    fn declare(&self, s: &mut String, name: &str) {
        writeln!(s, "struct {name} {{").unwrap();
        let mut cursor = 0;
        for (&first, f) in &self.0 {
            padding(s, cursor * 24, first * 24);
            writeln!(s, "  {} d{first}[{}];", f.ty, f.end - first).unwrap();
            cursor = f.end;
        }
        writeln!(s, "}};").unwrap();
        for &first in self.0.keys() {
            offset_assert(s, name, &format!("d{first}"), first * 24);
        }
    }

    fn select(&self, base: &str, index: u32, delta: Option<String>) -> Result<String> {
        let (&first, _) = self
            .0
            .range(..=index)
            .next_back()
            .filter(|(_, f)| index < f.end)
            .ok_or_else(|| invalid("missing ordered argument field"))?;
        let mut i = format!("{}u", index - first);
        if let Some(delta) = delta {
            write!(i, " + ({delta})").unwrap();
        }
        Ok(format!("{base}->d{first}[{i}]"))
    }
}

fn padding(s: &mut String, from: u32, to: u32) {
    if to > from {
        writeln!(s, "  uint pad{from}[{}];", (to - from) / 4).unwrap();
    }
}

fn offset_assert(s: &mut String, name: &str, member: &str, offset: u32) {
    writeln!(s, "static_assert(__builtin_offsetof({name}, {member}) == {offset}, \"ordered argument offset\");").unwrap();
}

enum Root {
    Words(bool),
    Constants(u32),
    Table(Table),
}

#[derive(Default)]
pub(in crate::native_dxil) struct Layout {
    root: BTreeMap<u32, Root>,
    heap: Table,
}

impl Layout {
    pub(super) fn from_access(access: &[ResourceAccess]) -> Result<Self> {
        let mut layout = Self::default();
        // The atomic word path can change accesses through *other* bindings
        // in the same stage. Only plain loads and stores have been qualified
        // in a fragment containing ordered accesses.
        if access
            .iter()
            .any(|r| r.atomic || r.counter || r.globally_coherent)
        {
            return Err(unsupported(
                "raster order with atomics, counters or device coherence",
            ));
        }
        for r in access.iter().filter(|r| r.raster_ordered) {
            check_ordered(r)?;
            match r.binding {
                Binding::Heap { .. } | Binding::Root { .. } | Binding::Table { .. } => (),
                _ => return Err(invalid("invalid raster-ordered binding")),
            }
        }
        let mut entries: Vec<_> = access
            .iter()
            .filter(|r| r.uses_ordered_argument(access))
            .collect();
        entries.sort_by_key(|r| match r.binding {
            Binding::Table { index, .. }
            | Binding::Heap { index }
            | Binding::StaticSampler { index, .. } => index,
            _ => 0,
        });
        let conflict =
            || invalid("overlapping or misaligned root members in a raster-ordered argument");
        // Bound the sum across nested arguments as well as each field.
        // Counting overlapping selections twice is conservative. Recording
        // also accounts for untyped siblings and the actual device family.
        let (mut textures, mut samplers) = (0u64, 0u64);
        for r in entries {
            let ty = member(r, access)?;
            if let Some(n) = r.count {
                if r.kind.texture_component().is_some()
                    || matches!(r.kind, Kind::TypedBuffer { .. })
                {
                    textures += u64::from(n);
                } else if r.kind == Kind::Sampler {
                    samplers += u64::from(n);
                }
                if textures > u64::from(MAX_SLOTS) || samplers > 500_000 {
                    return Err(unsupported(
                        "raster-ordered arguments exceed Metal stage limits",
                    ));
                }
            }
            match r.binding {
                Binding::Heap { index } => layout.heap.add(index, r.count, ty)?,
                Binding::Table { offset, index } | Binding::StaticSampler { offset, index }
                    if offset % 8 == 0 =>
                {
                    let Root::Table(table) = layout
                        .root
                        .entry(offset)
                        .or_insert_with(|| Root::Table(Table::default()))
                    else {
                        return Err(conflict());
                    };
                    table.add(index, r.count, ty)?;
                }
                Binding::Root { offset }
                    if offset % 8 == 0
                        && r.count == Some(1)
                        && matches!(
                            r.kind,
                            Kind::Raw | Kind::Structured { .. } | Kind::ConstantBuffer { .. }
                        ) =>
                {
                    let existing = layout
                        .root
                        .entry(offset)
                        .or_insert(Root::Words(r.raster_ordered));
                    if !matches!(existing, Root::Words(o) if *o == r.raster_ordered) {
                        return Err(conflict());
                    }
                }
                Binding::Constants { offset, words }
                    if offset % 4 == 0
                        && (1..=64).contains(&words)
                        && matches!(r.kind, Kind::ConstantBuffer { .. }) =>
                {
                    let existing = layout.root.entry(offset).or_insert(Root::Constants(words));
                    if !matches!(existing, Root::Constants(n) if *n == words) {
                        return Err(conflict());
                    }
                }
                _ => return Err(conflict()),
            }
        }
        // At most 64 D3D root DWORDs, padded pointers and a static sampler table.
        let mut cursor = 0;
        for (&offset, m) in &layout.root {
            if offset < cursor || offset > 64 * 8 {
                return Err(conflict());
            }
            cursor = offset
                + match m {
                    Root::Constants(n) => 4 * n,
                    _ => 8,
                };
        }
        Ok(layout)
    }

    pub fn typed(&self, r: &ResourceAccess) -> bool {
        match r.binding {
            Binding::Heap { .. } => !self.heap.0.is_empty() && r.class != Class::Sampler,
            _ => !self.root.is_empty(),
        }
    }

    pub fn slot(&self, r: &ResourceAccess) -> Result<String> {
        match r.binding {
            Binding::Table { offset, index } | Binding::StaticSampler { offset, index } => {
                let delta = r.index_value.map(|v| format!("v{v} - {}u", r.register));
                let Some(Root::Table(t)) = self.root.get(&offset) else {
                    return Err(invalid("missing ordered root table"));
                };
                t.select(&format!("pf_ordered_root->b{offset}"), index, delta)
            }
            Binding::Heap { index } => {
                let delta = r.index_value.map(|v| format!("v{v} - {index}u"));
                self.heap.select("pf_ordered_heap", index, delta)
            }
            _ => Err(invalid("expected descriptor in an ordered argument")),
        }
    }

    pub fn parameters(&self, s: &mut String, args: &mut Vec<String>, plan: &Plan, root: bool) -> bool {
        let heap = !self.heap.0.is_empty();
        if heap || !self.root.is_empty() {
            s.push_str(r#"struct PFOrderedBuffer { device uint* data [[raster_order_group(0)]]; ulong view; ulong meta; };
template<typename T> struct PFOrderedTexture { ulong unused; texture2d<T, access::read_write> tex [[raster_order_group(0)]]; ulong meta; };
static_assert(sizeof(PFOrderedBuffer) == 24 && sizeof(PFOrderedTexture<uint>) == 24, "ordered descriptor ABI");
"#);
        }
        for (name, slot) in arrays::heaps(plan) {
            if heap && slot == runtime::DESCRIPTOR_HEAP_BIND_POINT {
                self.heap.declare(s, "PFOrderedHeap");
                args.push(format!(
                    "constant PFOrderedHeap* pf_ordered_heap [[buffer({slot})]]"
                ));
            } else {
                args.push(arrays::parameter((name, slot)));
            }
        }
        let slot = runtime::ARGUMENT_BUFFER_BIND_POINT;
        if !self.root.is_empty() {
            for (offset, m) in &self.root {
                if let Root::Table(table) = m {
                    table.declare(s, &format!("PFOrderedTable{offset}"));
                }
            }
            s.push_str("struct PFOrderedRoot {\n");
            let mut cursor = 0;
            for (&offset, m) in &self.root {
                padding(s, cursor, offset);
                let bytes = match m {
                    Root::Words(ordered) => {
                        let attr = if *ordered {
                            " [[raster_order_group(0)]]"
                        } else {
                            ""
                        };
                        writeln!(s, "  device uint* b{offset}{attr};").unwrap();
                        8
                    }
                    Root::Constants(n) => {
                        writeln!(s, "  uint b{offset}[{n}];").unwrap();
                        n * 4
                    }
                    Root::Table(_) => {
                        writeln!(s, "  constant PFOrderedTable{offset}* b{offset};").unwrap();
                        8
                    }
                };
                cursor = offset + bytes;
            }
            s.push_str("};\n");
            for &offset in self.root.keys() {
                offset_assert(s, "PFOrderedRoot", &format!("b{offset}"), offset);
            }
            args.push(format!(
                "constant PFOrderedRoot* pf_ordered_root [[buffer({slot})]]"
            ));
        } else if root && plan.compat {
            // Every runtime graphics root argument buffer is >= 64-byte aligned
            // (256 B on UploadRing / native Pages, >= 64 B on indirect tlab_stride,
            // page-aligned on dedicated MTLBuffer). Declare `constant ulong2*`
            // (16-byte aligned) in `compat` without altering `Profile::Strict`.
            args.push(format!("constant ulong2* pf_root_raw [[buffer({slot})]]"));
            return true;
        } else if root {
            args.push(format!("constant uint* root [[buffer({slot})]]"));
        }
        false
    }
}
