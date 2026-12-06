//! Resolve handles symbolically. The index stays in the verified SSA and the
//! descriptor is read by the resource operation on the GPU. In particular,
//! never broadcast an index, copy a volatile view or assume disjoint selections.
use super::{
    bindings::{Plan, Resource, ResourceKind as Kind},
    invalid,
    ir::*,
    unsupported, Binding, ResourceAccess, Result,
};
use crate::{dxbc, root_signature::flags, runtime, DescriptorRangeType as Class, RootSignature};
pub(super) use index::Bounds;
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
};

mod index;
mod layout;
mod properties;
mod root;

pub(super) use layout::{check_table, descriptor_flags, table_span, upper};
pub(super) use properties::view_kind;
pub(super) use root::derive;
pub use root::RootIndex;

pub(super) const SHADER_FLAGS: u64 = 3 << 30;
pub(super) const FEATURES: u64 = 3 << 25;

fn bit(ir: &Shader, id: Id, name: &str) -> Result<bool> {
    match (ir.ty(id)?, ir.uint(id).ok()) {
        (BOOL, Some(n @ 0..=1)) => Ok(n != 0),
        _ => Err(invalid(format!("{name} must be a constant i1"))),
    }
}

pub(super) fn check_profile(
    ir: &Shader,
    p: dxbc::ProgramInfo,
    c: &dxbc::Container<'_>,
    flags: u64,
) -> Result<()> {
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let Op::Dx {
            opcode: op @ 216..=218,
            ..
        } = i.op
        else {
            continue;
        };
        if p.major != 6 || p.minor < 6 || p.dxil_version < 0x106 {
            return Err(
                invalid("binding, heap and annotated handles require SM 6.6 and DXIL 1.6")
                    .at(i.loc),
            );
        }
        if op == 218 {
            let heap = *i
                .args
                .get(1)
                .ok_or_else(|| invalid("short heap handle").at(i.loc))?;
            let sampler = bit(ir, heap, "samplerHeap").map_err(|e| e.at(i.loc))? as u32;
            if flags & (1 << (30 + sampler)) == 0 {
                return Err(invalid("missing direct heap shader flag").at(i.loc));
            }
            if c.part(dxbc::FOURCC_SFI0).is_some() && c.feature_flags() & (1 << (25 + sampler)) == 0
            {
                return Err(invalid("missing direct heap SFI0 requirement").at(i.loc));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Selection {
    first: u32,
    last: u32,
    value: Option<u32>,
    nonuniform: bool,
}

impl Selection {
    fn count(self) -> Option<u32> {
        // A proved interval can end at UINT_MAX. Only the full unsigned
        // domain lacks a representable length.
        (self.last - self.first).checked_add(1)
    }
}

#[derive(Clone, Copy)]
enum Pending {
    Declared(usize),
    Heap { sampler: bool, selection: Selection },
}

struct Declaration {
    base: ResourceAccess,
    selections: BTreeMap<Selection, usize>,
}

pub(super) struct Selections {
    // DXC can annotate GetDimensions/data uses without bit 15 on the
    // very same declaration. Only a counter handle can issue opcode 70.
    pub counter_handles: BTreeSet<Id>,
    root_flags: Option<u32>,
    pending: BTreeMap<Id, Pending>,
    declared: BTreeMap<usize, Declaration>,
    bounds: OnceCell<Vec<Bounds>>,
}

impl Selections {
    /// An unbounded HLSL array may have a fixed-size descriptor table.
    /// Relocate that entire declared span, with the same D3D valid-index
    /// requirement as for a fixed shader array. This says nothing about the
    /// values a particular dispatch reads from memory.
    ///
    /// When both declarations are unbounded, only an independent bound on
    /// every original selector can justify omitting the rest of the heap.
    pub(super) fn relocation_last(&self, declaration: usize) -> Result<u32> {
        let selected = self
            .declared
            .get(&declaration)
            .ok_or_else(|| unsupported("no selection for unbounded declaration"))?;
        if let Some(count) = selected.base.count {
            return count
                .checked_sub(1)
                .and_then(|n| selected.base.register.checked_add(n))
                .ok_or_else(|| invalid("invalid descriptor table extent"));
        }
        let mut last = None;
        for s in selected.selections.keys() {
            if let Some(id) = s.value {
                let bounds = self
                    .bounds
                    .get()
                    .and_then(|b| b.get(id as usize))
                    .ok_or_else(|| invalid("missing descriptor selector bounds"))?;
                if bounds.lo != s.first || bounds.hi != s.last {
                    return Err(unsupported("descriptor selection depends on a clipped range"));
                }
            }
            last = Some(last.map_or(s.last, |n: u32| n.max(s.last)));
        }
        last.filter(|&n| n != u32::MAX)
            .ok_or_else(|| unsupported("no finite descriptor selection proof"))
    }

    pub fn new(root: Option<&RootSignature>) -> Self {
        Self {
            counter_handles: BTreeSet::new(),
            root_flags: root.map(|r| r.desc().flags),
            pending: BTreeMap::new(),
            declared: BTreeMap::new(),
            bounds: OnceCell::new(),
        }
    }

    /// A library resource global already identifies its checked declaration.
    /// SM 6.6 still requires annotateHandle before using the handle.
    pub(super) fn library(&mut self, id: Id, declaration: usize) {
        self.pending.insert(id, Pending::Declared(declaration));
    }

    fn selection(&self, ir: &Shader, index: Id, nonuniform: Id) -> Result<Selection> {
        self.index(ir, index, bit(ir, nonuniform, "nonUniformIndex")?)
    }

    /// The library importer converts element GEPs to absolute registers.
    /// Without proving lane uniformity, conservatively allow divergence.
    pub(super) fn library_index(
        &mut self,
        ir: &Shader,
        access: &mut Vec<ResourceAccess>,
        declaration: usize,
        index: Id,
    ) -> Result<usize> {
        let selection = self.index(ir, index, matches!(ir.value(index)?.data, Data::Result))?;
        self.declared(access, declaration, selection)
    }

    fn index(&self, ir: &Shader, index: Id, nonuniform: bool) -> Result<Selection> {
        ir.defined(index)?;
        let (value, bounds) = match ir.value(index)?.data {
            Data::Result => {
                let id =
                    u32::try_from(index).map_err(|_| invalid("index value number overflow"))?;
                (
                    Some(id),
                    self.bounds.get_or_init(|| Bounds::analyze(ir))[index],
                )
            }
            _ => (None, Bounds::exact(ir.uint(index)?)),
        };
        Ok(Selection {
            first: bounds.lo,
            last: bounds.hi,
            value,
            nonuniform,
        })
    }

    fn heap(&self, ir: &Shader, a: &[Id]) -> Result<Pending> {
        let sampler = bit(ir, a[1], "samplerHeap")?;
        let required = if sampler {
            flags::SAMPLER_HEAP_DIRECTLY_INDEXED
        } else {
            flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
        };
        let root = self
            .root_flags
            .ok_or_else(|| unsupported("direct heap requires an explicit global root signature"))?;
        if root & flags::LOCAL_ROOT_SIGNATURE != 0 || root & required == 0 {
            return Err(invalid(format!(
                "direct heap requires global root flag {required:#x}"
            )));
        }
        Ok(Pending::Heap {
            sampler,
            selection: self.selection(ir, a[0], a[2])?,
        })
    }

    fn declared(
        &mut self,
        access: &mut Vec<ResourceAccess>,
        n: usize,
        mut selection: Selection,
    ) -> Result<usize> {
        // Preserve declaration order for the first use, then append distinct
        // selections. Only identical expressions share accumulated effects.
        let declaration = self.declared.entry(n).or_insert_with(|| Declaration {
            base: access[n].clone(),
            selections: BTreeMap::new(),
        });
        let mut r = declaration.base.clone();
        let upper = r.count.map_or(u32::MAX, |n| r.register + (n - 1));
        // Record whether anything bounded the selection before intersecting.
        // A nonzero base register alone cannot bound an unrestricted index.
        let bounded = r.count.is_some() || selection.count().is_some();
        // Defined executions must index within the declared and bound range.
        // This intersection only describes possible accesses. No shader clamp.
        selection.first = selection.first.max(r.register);
        selection.last = selection.last.min(upper);
        if selection.first > selection.last {
            return Err(invalid(format!(
                "descriptor index outside {:?} range {}..={upper} space {}",
                r.class, r.register, r.space
            )));
        }
        if let Some(&slot) = declaration.selections.get(&selection) {
            return Ok(slot);
        }
        let count = if bounded { selection.count() } else { None };
        match &mut r.binding {
            Binding::Table { index, .. } => {
                *index = index
                    .checked_add(selection.first - r.register)
                    .ok_or_else(|| invalid("descriptor selection offset overflow"))?;
                if let Some(count) = count {
                    index
                        .checked_add(count - 1)
                        .ok_or_else(|| invalid("descriptor selection span overflow"))?;
                }
            }
            _ if selection.value.is_some() => {
                return Err(unsupported("dynamic indexing requires a descriptor table"))
            }
            _ => {}
        }
        r.register = selection.first;
        r.count = count;
        r.index_value = selection.value;
        r.nonuniform = selection.nonuniform;
        let index = if declaration.selections.is_empty() {
            access[n] = r;
            n
        } else {
            access.push(r);
            access.len() - 1
        };
        declaration.selections.insert(selection, index);
        Ok(index)
    }
}

pub(super) fn verify(
    ir: &Shader,
    i: &Inst,
    plan: &mut Plan,
    op: u32,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    use Ty::Handle as H;
    let a = &i.args;
    let id = i.result.ok_or_else(|| invalid("missing handle result"))?;
    let selectors = &mut plan.selections;
    match op {
        57 => {
            signature("createHandle", H, &[BYTE, UINT, UINT, BOOL])?;
            let class = Class::from_raw(ir.uint(a[0])?).ok_or_else(|| invalid("resource class"))?;
            let range = ir.uint(a[1])?;
            let n = ir
                .resources
                .iter()
                .position(|r| r.class == class && r.id == range)
                .ok_or_else(|| invalid(format!("unknown {class:?} range {range}")))?;
            let selection = selectors.selection(ir, a[2], a[3])?;
            let n = selectors.declared(&mut plan.access, n, selection)?;
            if plan.access[n].counter {
                selectors.counter_handles.insert(id);
            }
            plan.handles.insert(id, n);
        }
        217 => {
            signature("createHandleFromBinding", H, &[Ty::Binding, UINT, BOOL])?;
            let [lo, hi, space, class] = fields(ir, a[0], [UINT, UINT, UINT, BYTE])?;
            let class = Class::from_raw(class).ok_or_else(|| invalid("resource class"))?;
            let n = ir
                .resources
                .iter()
                .position(|r| {
                    r.class == class
                        && r.space == space
                        && r.register == lo
                        && r.upper.unwrap_or(u32::MAX) == hi
                })
                .ok_or_else(|| {
                    invalid(format!(
                        "unknown binding {class:?} {lo}..={hi} space {space}"
                    ))
                })?;
            let selection = selectors.selection(ir, a[1], a[2])?;
            let n = selectors.declared(&mut plan.access, n, selection)?;
            selectors.pending.insert(id, Pending::Declared(n));
        }
        218 => {
            signature("createHandleFromHeap", H, &[UINT, BOOL, BOOL])?;
            let origin = selectors.heap(ir, a)?;
            selectors.pending.insert(id, origin);
        }
        216 => {
            signature("annotateHandle", H, &[H, Ty::Properties])?;
            let origin = *selectors
                .pending
                .get(&a[0])
                .ok_or_else(|| invalid("annotation without a binding or heap handle"))?;
            let [basic, detail] = fields(ir, a[1], [UINT, UINT])?;
            let n = match origin {
                Pending::Declared(n) => {
                    properties::check(&plan.access[n], basic, detail)?;
                    n
                }
                Pending::Heap { sampler, selection } => {
                    let (class, kind) = properties::direct(basic, detail)?;
                    if sampler != (class == Class::Sampler) {
                        return Err(invalid("annotation disagrees with selected heap"));
                    }
                    plan.access.push(ResourceAccess {
                        class,
                        kind,
                        space: u32::MAX,
                        register: u32::MAX,
                        binding: Binding::Heap {
                            index: selection.first,
                        },
                        count: selection.count(),
                        index_value: selection.value,
                        root_index: None,
                        mip_guard: None,
                        inactive: None,
                        guarded_raw: false,
                        guarded_texture: false,
                        indexed_draw: None,
                        nonuniform: selection.nonuniform,
                        flags: flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV,
                        read: false,
                        write: false,
                        atomic: false,
                        raster_ordered: basic & super::raster_order::ANNOTATION != 0,
                        globally_coherent: basic & (1 << 14) != 0,
                        counter: class == Class::Uav && basic & (1 << 15) != 0,
                        sampled: false,
                        texel_load: false,
                        comparison: sampler && basic & properties::COMPARISON != 0,
                        zero_bias: false,
                        instruction_clamp: sampler.then_some(false),
                        heap_lod_samplers: Box::default(),
                        fractional_lod: false,
                        cube_samplers: None,
                        packed_samplers: None,
                        float16_filter: false,
                        sampler_lod: if sampler {
                            super::SamplerLod::Explicit
                        } else {
                            super::SamplerLod::Unknown
                        },
                    });
                    plan.access.len() - 1
                }
            };
            if plan.access[n].counter && basic & (1 << 15) != 0 {
                selectors.counter_handles.insert(id);
            }
            plan.handles.insert(id, n);
        }
        _ => return Err(invalid("unknown handle opcode")),
    }
    Ok(())
}

pub(super) fn fields<const N: usize>(ir: &Shader, id: Id, types: [Ty; N]) -> Result<[u32; N]> {
    let mut out = [0; N];
    match &ir.value(id)?.data {
        Data::Zero => {}
        Data::Aggregate(fields) if fields.len() == N => {
            for (i, &field) in fields.iter().enumerate() {
                if ir.ty(field)? != types[i] {
                    return Err(invalid("binding constant field type"));
                }
                out[i] = ir.uint(field)?;
            }
        }
        _ => return Err(invalid("expected constant binding aggregate")),
    }
    Ok(out)
}

fn heap_name(sampler: bool) -> (&'static str, u64) {
    if sampler {
        ("pf_samplers", runtime::SAMPLER_HEAP_BIND_POINT)
    } else {
        ("pf_resources", runtime::DESCRIPTOR_HEAP_BIND_POINT)
    }
}

pub(super) fn parameter((name, slot): (&str, u64)) -> String {
    format!("constant ulong* {name} [[buffer({slot})]]")
}

/// Separately cached stages cannot specialize a caller's arguments to a
/// callee's accesses. Pass both heaps in the linked ABI. Admission still
/// checks only the actual accesses of each original stage.
pub(super) fn linked_parameters() -> String {
    [false, true].map(heap_name).map(parameter).join(", ")
}

/// Heap names and slots in entry parameter order. Linked stages also need
/// these names to forward the pointers to their inline bodies.
pub(super) fn heaps(plan: &Plan) -> impl Iterator<Item = (&'static str, u64)> + '_ {
    [false, true]
        .into_iter()
        .filter(move |&sampler| {
            plan.access.iter().any(|r| {
                matches!(r.binding, Binding::Heap { .. })
                    && !r.guarded_heap()
                    && (r.class == Class::Sampler) == sampler
            })
        })
        .map(heap_name)
}

/// Append these parameters to every stage wrapper using the common body.
pub(super) fn parameters(plan: &Plan) -> Vec<String> {
    heaps(plan)
        .map(parameter)
        .collect()
}

pub(super) fn table_slot(offset: u32, ty: &str, subscript: &str) -> String {
    format!(
        "reinterpret_cast<constant PFTable<{ty}>*>(root + {})->slots[{subscript}]",
        offset / 4
    )
}

pub(super) fn table(r: &ResourceAccess, ty: &str) -> Result<String> {
    match r.binding {
        Binding::Table { offset, index } | Binding::StaticSampler { offset, index } => {
            // Both DXIL handle encodings supply an absolute logical register.
            // Rebase once, then add in 64 bits before scaling by sizeof(slot).
            let subscript = match r.index_value {
                Some(v) => format!("{index}ul + ulong(v{v} - {}u)", r.register),
                None => format!("{index}u"),
            };
            let slot = table_slot(offset, ty, &subscript);
            if let Some(g) = r.inactive {
                // Select the address before loading any typed descriptor. An
                // excluded arm must never fetch the mismatched Metal object.
                let n = g.group;
                Ok(format!("(*(pf_exclude{n} ? reinterpret_cast<constant {ty}*>(pf_args[{n}].unused) : &{slot}))"))
            } else {
                Ok(slot)
            }
        }
        Binding::Heap { index } => {
            let (heap, _) = heap_name(r.class == Class::Sampler);
            let subscript = r
                .index_value
                .map_or_else(|| format!("{index}u"), |v| format!("v{v}"));
            Ok(format!(
                "reinterpret_cast<constant {ty}*>({heap})[{subscript}]"
            ))
        }
        _ => Err(invalid("expected descriptor table or direct heap")),
    }
}
