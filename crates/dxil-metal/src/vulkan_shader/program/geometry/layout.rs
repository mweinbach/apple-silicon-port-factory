//! Flatten logical stage locations independently of the physical byte layout
//! of Vulkan blocks. Never cast a packed block to a Metal struct (float3 in
//! particular may be followed by a scalar in the same 16 bytes).

use super::{
    import::{id, Attr, Module},
    *,
};
use naga::{ArraySize, Handle, Type, TypeInner as T};
use spirv::{BuiltIn as B, StorageClass as S};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

pub(super) type Ty = Handle<Type>;

pub(super) fn count(size: ArraySize) -> Result<u32> {
    match size {
        ArraySize::Constant(n) => Ok(n.get()),
        _ => Err(unsupported("nonliteral array size")),
    }
}

fn scalar(s: naga::Scalar) -> Result<Scalar> {
    match s {
        naga::Scalar::F32 => Ok(Scalar::F32),
        naga::Scalar::U32 => Ok(Scalar::U32),
        naga::Scalar::I32 => Ok(Scalar::I32),
        _ => Err(unsupported("non-32-bit stage or block component")),
    }
}

fn vector(t: &T) -> Result<(Scalar, u32)> {
    match *t {
        T::Scalar(s) | T::Atomic(s) => Ok((scalar(s)?, 1)),
        T::Vector { size, scalar: s } => Ok((scalar(s)?, size as u32)),
        _ => Err(unsupported("expected scalar or vector")),
    }
}

pub(super) fn vector_of(t: &T) -> Result<(Scalar, u32)> {
    vector(t)
}

pub(super) fn value_type(t: &T) -> Result<String> {
    match *t {
        T::Scalar(naga::Scalar::BOOL) => Ok("bool".into()),
        T::Vector {
            size,
            scalar: naga::Scalar::BOOL,
        } => Ok(format!("bool{}", size as u32)),
        T::Matrix {
            columns,
            rows,
            scalar: naga::Scalar::F32,
        } if rows as u32 >= 3 => Ok(format!("float{}x{}", columns as u32, rows as u32)),
        _ => {
            let (s, n) = vector(t)?;
            Ok(s.msl(n))
        }
    }
}

impl Module {
    pub(super) fn ty(&self, h: Ty) -> Result<String> {
        match self.ir.types[h].inner {
            T::Struct { .. } => Ok(format!("T{}", h.index())),
            T::Array { base, size, .. } => {
                Ok(format!("metal::array<{},{}>", self.ty(base)?, count(size)?))
            }
            ref t => value_type(t),
        }
    }

    fn attr(&self, target: u32, member: Option<u32>) -> Attr {
        self.attrs
            .get(&(target, member))
            .copied()
            .unwrap_or_default()
    }
}

pub(super) fn read_words(buffer: &str, offset: &str, scalar: Scalar, lanes: u32) -> String {
    let args = (0..lanes)
        .map(|i| format!("{buffer}[{offset} + {i}u]"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "as_type<{}>({}({args}))",
        scalar.msl(lanes),
        Scalar::U32.msl(lanes)
    )
}

#[derive(Default)]
struct Cursor {
    next: Option<u32>,
    path: Vec<Axis>,
}

pub(super) struct Io {
    pub input: bool,
    pub field: Field,
}

#[derive(Clone, Copy)]
pub(super) struct StorageGlobal {
    pub slot: u32,
    pub writable: bool,
}

#[derive(Clone, Copy)]
pub(super) struct TextureGlobal {
    pub slot: u32,
    pub access: TextureAccess,
}

#[derive(Default)]
pub(super) struct Layout {
    pub state: String,
    /// State member path. [v] stands for the input primitive's vertex axis.
    pub fields: BTreeMap<String, Io>,
    pub unpack: String,
    pub storage_globals: BTreeMap<Handle<naga::GlobalVariable>, StorageGlobal>,
    pub texture_globals: BTreeMap<Handle<naga::GlobalVariable>, TextureGlobal>,
    pub sampler_globals: BTreeMap<Handle<naga::GlobalVariable>, u32>,
}

impl Layout {
    pub fn lookup(&self, input: bool, semantic: Semantic) -> Result<&str> {
        self.fields
            .iter()
            .find(|(_, io)| io.input == input && io.field.semantic == semantic)
            .map(|(name, _)| name.as_str())
            .ok_or_else(|| invalid(format!("missing {semantic:?}")))
    }

    fn flatten(
        &mut self,
        m: &Module,
        input: bool,
        ty: Ty,
        name: String,
        a: Attr,
        cursor: &mut Cursor,
    ) -> Result<()> {
        if let Some(n) = a.location {
            cursor.next = Some(n);
        }
        if let Some(B::ClipDistance | B::CullDistance) = a.builtin {
            // Common unused gl_PerVertex declarations. No slot is assigned,
            // so any actual access is refused by the body writer.
            return Ok(());
        }
        let t = &m.ir.types[ty];
        match &t.inner {
            T::Struct { members, .. } if a.builtin.is_none() => {
                for (i, member) in members.iter().enumerate() {
                    let mut child = m.attr(id(&t.name)?, Some(i as u32));
                    child.interpolation = child.interpolation.or(a.interpolation);
                    cursor.path.push(Axis::Struct {
                        block: m.attr(id(&t.name)?, None).block,
                        count: members.len() as u32,
                        member: i as u32,
                    });
                    self.flatten(m, input, member.ty, format!("{name}.m{i}"), child, cursor)?;
                    cursor.path.pop();
                }
                return Ok(());
            }
            T::Array { base, size, .. } if a.builtin.is_none() => {
                let count = count(*size)?;
                for i in 0..count {
                    cursor.path.push(Axis::Array { count, element: i });
                    self.flatten(
                        m,
                        input,
                        *base,
                        format!("{name}[{i}]"),
                        Attr {
                            location: None,
                            ..a
                        },
                        cursor,
                    )?;
                    cursor.path.pop();
                }
                return Ok(());
            }
            _ => {}
        }
        let (scalar, lanes) = vector(&t.inner)?;
        let semantic = match (a.builtin, m.stage.stage, input, scalar, lanes) {
            (None, _, _, _, _) => {
                let n = cursor.next.ok_or_else(|| invalid("missing location"))?;
                if n >= 32 {
                    return Err(unsupported("location >= 32"));
                }
                cursor.next = Some(n + 1);
                Semantic::Location(n)
            }
            (Some(B::Position), Source::Vertex, false, Scalar::F32, 4)
            | (Some(B::Position), Source::Geometry, _, Scalar::F32, 4) => Semantic::Position,
            (Some(B::PointSize), Source::Vertex, false, Scalar::F32, 1)
            | (Some(B::PointSize), Source::Geometry, _, Scalar::F32, 1) => Semantic::PointSize,
            (Some(B::PrimitiveId), Source::Geometry, true, Scalar::I32, 1) => Semantic::PrimitiveId,
            (Some(B::InvocationId), Source::Geometry, true, Scalar::I32, 1) => {
                Semantic::InvocationId
            }
            (Some(B::VertexIndex), Source::Vertex, true, Scalar::I32, 1) => Semantic::VertexIndex,
            (Some(B::InstanceIndex), Source::Vertex, true, Scalar::I32, 1) => {
                Semantic::InstanceIndex
            }
            _ => return Err(unsupported(format!("stage builtin {:?}", a.builtin))),
        };
        if self
            .fields
            .values()
            .any(|io| io.input == input && io.field.semantic == semantic)
        {
            return Err(invalid(format!("duplicate {semantic:?}")));
        }
        let interpolation = a.interpolation.unwrap_or_default();
        if input
            && m.stage.stage == Source::Fragment
            && scalar != Scalar::F32
            && interpolation != Interpolation::Flat
        {
            return Err(invalid("integer fragment input must be flat"));
        }
        self.fields.insert(
            name,
            Io {
                input,
                field: Field {
                    semantic,
                    path: cursor.path.clone(),
                    scalar,
                    lanes,
                    interpolation,
                    defined: true,
                },
            },
        );
        Ok(())
    }

    fn connect(&mut self, producer: &StageInfo) -> Result<()> {
        for io in self.fields.values_mut().filter(|io| io.input) {
            let f = &mut io.field;
            if matches!(f.semantic, Semantic::InvocationId | Semantic::PrimitiveId) {
                continue;
            }
            let Some(other) = producer.outputs.iter().find(|p| p.semantic == f.semantic) else {
                if f.semantic == Semantic::PointSize {
                    f.defined = false;
                    continue;
                }
                return Err(invalid(format!("unmatched input {:?}", f.semantic)));
            };
            if (f.scalar, f.lanes) != (other.scalar, other.lanes)
                || (matches!(f.semantic, Semantic::Location(_)) && f.path != other.path)
            {
                return Err(unsupported(format!(
                    "stage type mismatch at {:?}",
                    f.semantic
                )));
            }
            f.defined = other.defined;
        }
        Ok(())
    }
}

// Materialize buffer block byte layout with explicit word offsets. Only blocks
// actually used by the validated function require a binding. Preserve SPIR-V
// offsets and array strides. Accepted matrices have 16-byte columns.
fn block_fields(
    m: &Module,
    fields: &mut Vec<BlockField>,
    name: &str,
    ty: Ty,
    offset: u32,
    max_block: u32,
    allow_runtime: bool,
    has_runtime: &mut bool,
) -> Result<u32> {
    let mut end = offset;
    let addr = |delta: u32| {
        offset
            .checked_add(delta)
            .filter(|v| *v <= max_block)
            .ok_or_else(|| unsupported("block exceeds size limit"))
    };
    let mut leaf = |name: &str, offset: u32, s: Scalar, n: u32| -> Result<u32> {
        if !offset.is_multiple_of(4) || offset > max_block - 4 * n {
            return Err(unsupported("unaligned or oversized block component"));
        }
        fields.push(BlockField {
            member: name.trim_start_matches('.').into(),
            offset_bytes: offset,
            scalar: s,
            lanes: n,
        });
        Ok(offset + 4 * n)
    };
    match &m.ir.types[ty].inner {
        T::Struct { members, .. } => {
            for (i, member) in members.iter().enumerate() {
                let is_last = i + 1 == members.len();
                end = end.max(block_fields(
                    m,
                    fields,
                    &format!("{name}.m{i}"),
                    member.ty,
                    addr(member.offset)?,
                    max_block,
                    allow_runtime && is_last,
                    has_runtime,
                )?);
            }
        }
        T::Array {
            base: _,
            size: ArraySize::Dynamic,
            stride,
        } if allow_runtime && *stride > 0 && stride % 4 == 0 => {
            *has_runtime = true;
            return Ok(offset);
        }
        T::Array { base, size, stride } => {
            for i in 0..count(*size)? {
                end = end.max(block_fields(
                    m,
                    fields,
                    &format!("{name}[{i}]"),
                    *base,
                    addr(
                        i.checked_mul(*stride)
                            .ok_or_else(|| invalid("block stride"))?,
                    )?,
                    max_block,
                    false,
                    has_runtime,
                )?);
            }
        }
        T::Matrix { columns, rows, .. } => {
            for i in 0..*columns as u32 {
                end = leaf(
                    &format!("{name}[{i}]"),
                    addr(16 * i)?,
                    Scalar::F32,
                    *rows as u32,
                )?;
            }
        }
        t => {
            let (s, n) = vector(t)?;
            end = leaf(name, offset, s, n)?;
        }
    }
    if (!*has_runtime && end == 0) || end > max_block {
        return Err(unsupported("block size"));
    }
    Ok(end)
}

fn has_unsized_or_atomic(m: &Module, h: Ty) -> bool {
    match &m.ir.types[h].inner {
        T::Atomic(_) => true,
        T::Array {
            size: ArraySize::Dynamic,
            ..
        } => true,
        T::Array { base, .. } => has_unsized_or_atomic(m, *base),
        T::Struct { members, .. } => members.iter().any(|mb| has_unsized_or_atomic(m, mb.ty)),
        _ => false,
    }
}

pub(super) fn build(
    m: &Module,
    producer: Option<&StageInfo>,
    resources: &mut Resources,
) -> Result<Layout> {
    let mut layout = Layout::default();
    for (h, t) in m.ir.types.iter() {
        if let T::Struct { members, .. } = &t.inner {
            if has_unsized_or_atomic(m, h) {
                continue;
            }
            writeln!(layout.state, "struct T{} {{", h.index()).unwrap();
            for (i, member) in members.iter().enumerate() {
                writeln!(layout.state, "  {} m{i};", m.ty(member.ty)?).unwrap();
            }
            layout.state.push_str("};\n");
        }
    }
    layout.state.push_str("struct State {\n");
    let mut slots = BTreeSet::new();
    let mut tex_slots = BTreeSet::new();
    let mut smp_slots = BTreeSet::new();
    for (h, g) in m.ir.global_variables.iter() {
        if g.space == naga::AddressSpace::Handle {
            if m.info[m.function][h].is_empty() {
                continue;
            }
            let b = g
                .binding
                .ok_or_else(|| invalid("missing texture/sampler descriptor binding"))?;
            let orig = m.split.original(b);
            let combined = m.split.is_combined(b);
            match &m.ir.types[g.ty].inner {
                T::Image {
                    dim: naga::ImageDimension::D2,
                    arrayed: false,
                    class: naga::ImageClass::Sampled { kind, multi: false },
                } => {
                    let tk = match kind {
                        naga::ScalarKind::Float => TextureKind::Sampled2dFloat,
                        naga::ScalarKind::Uint => TextureKind::Sampled2dUint,
                        naga::ScalarKind::Sint => TextureKind::Sampled2dSint,
                        _ => return Err(unsupported("sampled texture scalar kind")),
                    };
                    let idx = resources
                        .textures
                        .iter()
                        .position(|t| t.set == orig.group && t.binding == orig.binding)
                        .unwrap_or(resources.textures.len());
                    if !tex_slots.insert(idx) {
                        return Err(unsupported("aliased texture descriptors in one stage"));
                    }
                    if idx == resources.textures.len() {
                        resources.textures.push(TextureBinding {
                            slot: idx as u32,
                            set: orig.group,
                            binding: orig.binding,
                            kind: tk,
                            access: TextureAccess::Sample,
                            combined,
                            stages: vec![m.stage.stage],
                        });
                    } else {
                        let ex = &mut resources.textures[idx];
                        if ex.kind != tk || ex.access != TextureAccess::Sample || ex.combined != combined {
                            return Err(unsupported("conflicting texture descriptor across stages"));
                        }
                        if !ex.stages.contains(&m.stage.stage) {
                            ex.stages.push(m.stage.stage);
                        }
                    }
                    layout.texture_globals.insert(
                        h,
                        TextureGlobal {
                            slot: idx as u32,
                            access: TextureAccess::Sample,
                        },
                    );
                }
                T::Image {
                    dim: naga::ImageDimension::D2,
                    arrayed: false,
                    class: naga::ImageClass::Storage { format, access },
                } => {
                    let tk = match naga::Scalar::from(*format).kind {
                        naga::ScalarKind::Float => TextureKind::Storage2dFloat,
                        naga::ScalarKind::Uint => TextureKind::Storage2dUint,
                        naga::ScalarKind::Sint => TextureKind::Storage2dSint,
                        _ => return Err(unsupported("storage image scalar kind")),
                    };
                    let r = access.contains(naga::StorageAccess::LOAD);
                    let w = access.contains(naga::StorageAccess::STORE)
                        || access.contains(naga::StorageAccess::ATOMIC);
                    let acc = match (r, w) {
                        (true, true) => TextureAccess::ReadWrite,
                        (false, true) => TextureAccess::Write,
                        (true, false) | (false, false) => TextureAccess::Read,
                    };
                    let idx = resources
                        .textures
                        .iter()
                        .position(|t| t.set == orig.group && t.binding == orig.binding)
                        .unwrap_or(resources.textures.len());
                    if !tex_slots.insert(idx) {
                        return Err(unsupported("aliased storage image descriptors in one stage"));
                    }
                    if idx == resources.textures.len() {
                        resources.textures.push(TextureBinding {
                            slot: idx as u32,
                            set: orig.group,
                            binding: orig.binding,
                            kind: tk,
                            access: acc,
                            combined: false,
                            stages: vec![m.stage.stage],
                        });
                    } else {
                        let ex = &mut resources.textures[idx];
                        if ex.kind != tk {
                            return Err(unsupported("conflicting storage image across stages"));
                        }
                        ex.access = ex.access.merge(acc)?;
                        if !ex.stages.contains(&m.stage.stage) {
                            ex.stages.push(m.stage.stage);
                        }
                    }
                    layout.texture_globals.insert(
                        h,
                        TextureGlobal {
                            slot: idx as u32,
                            access: acc,
                        },
                    );
                }
                T::Sampler { comparison: false } => {
                    let idx = resources
                        .samplers
                        .iter()
                        .position(|s| s.set == orig.group && s.binding == orig.binding)
                        .unwrap_or(resources.samplers.len());
                    if !smp_slots.insert(idx) {
                        return Err(unsupported("aliased sampler descriptors in one stage"));
                    }
                    if idx == resources.samplers.len() {
                        resources.samplers.push(SamplerBinding {
                            slot: idx as u32,
                            set: orig.group,
                            binding: orig.binding,
                            combined,
                            stages: vec![m.stage.stage],
                        });
                    } else {
                        let ex = &mut resources.samplers[idx];
                        if ex.combined != combined {
                            return Err(unsupported("conflicting sampler descriptor across stages"));
                        }
                        if !ex.stages.contains(&m.stage.stage) {
                            ex.stages.push(m.stage.stage);
                        }
                    }
                    layout.sampler_globals.insert(h, idx as u32);
                }
                _ => return Err(unsupported("unsupported image or sampler handle type")),
            }
            continue;
        }
        let var = id(&g.name)?;
        if var == m.emit || var == m.end {
            continue;
        }
        let storage = *m
            .storage
            .get(&var)
            .ok_or_else(|| invalid("unknown global"))?;
        let name = format!("g{}", h.index());
        if matches!(storage, S::Input | S::Output) {
            let input = storage == S::Input;
            // An unused declaration (including an unsized gl_PerVertex
            // materialized as a one-element array) consumes no input.
            let a = m.attr(var, None);
            if input && m.info[m.function][h].is_empty() {
                let element = match m.ir.types[g.ty].inner {
                    T::Array { base, .. } => base,
                    _ => g.ty,
                };
                let t = &m.ir.types[element];
                let builtin_block = if let T::Struct { members, .. } = &t.inner {
                    let ty = id(&t.name)?;
                    (0..members.len()).all(|j| m.attr(ty, Some(j as u32)).builtin.is_some())
                } else {
                    false
                };
                if a.builtin.is_some() || builtin_block {
                    continue;
                }
            }
            let mut ty = g.ty;
            let mut key = format!("s.{name}");
            if let Some(modes) = m
                .modes
                .filter(|_| input && !matches!(a.builtin, Some(B::PrimitiveId | B::InvocationId)))
            {
                let T::Array { base, size, .. } = m.ir.types[ty].inner else {
                    return Err(invalid("geometry input needs a vertex array"));
                };
                if count(size)? != modes.input.vertices() {
                    return Err(invalid("input array disagrees with topology"));
                }
                ty = base;
                key.push_str("[v]");
            }
            layout.flatten(m, input, ty, key, a, &mut Cursor::default())?;
        } else {
            if m.info[m.function][h].is_empty() {
                continue;
            }
            let ty = &m.ir.types[g.ty];
            if !matches!(ty.inner, T::Struct { .. }) || !m.attr(id(&ty.name)?, None).block {
                return Err(unsupported(
                    "expected one Block per descriptor or push image",
                ));
            }
            let is_buf_block = m.attr(id(&ty.name)?, None).buffer_block;
            let (resource, is_storage, writable) = match (storage, is_buf_block, &g.binding) {
                (S::Uniform, false, Some(b)) => (
                    Resource::Uniform {
                        set: b.group,
                        binding: b.binding,
                    },
                    false,
                    false,
                ),
                (S::StorageBuffer, _, Some(b)) | (S::Uniform, true, Some(b)) => {
                    let w = match g.space {
                        naga::AddressSpace::Storage { access } => {
                            access.contains(naga::StorageAccess::STORE)
                                || access.contains(naga::StorageAccess::ATOMIC)
                        }
                        _ => false,
                    };
                    (
                        Resource::Storage {
                            set: b.group,
                            binding: b.binding,
                            writable: w,
                        },
                        true,
                        w,
                    )
                }
                (S::PushConstant, false, None) => (Resource::Push, false, false),
                _ => return Err(unsupported("unsupported geometry buffer resource")),
            };
            let idx = resources
                .bindings
                .iter()
                .position(|b| b.resource.key() == resource.key())
                .unwrap_or(resources.bindings.len());
            if !slots.insert(idx) {
                return Err(unsupported("aliased descriptors in one stage"));
            }
            let slot = 4 + idx as u32;
            let max_block = if is_storage { 1u32 << 28 } else { 65536 };
            let mut fields = Vec::new();
            let mut has_runtime = false;
            let bytes = block_fields(
                m,
                &mut fields,
                "",
                g.ty,
                0,
                max_block,
                is_storage,
                &mut has_runtime,
            )?;
            let min_bytes = if has_runtime { bytes.max(4) } else { bytes };
            if idx == resources.bindings.len() {
                resources.bindings.push(Binding {
                    slot,
                    resource,
                    views: vec![],
                    min_bytes: 0,
                    runtime_array: false,
                });
            } else if let (
                Resource::Storage {
                    writable: ref mut ew,
                    ..
                },
                Resource::Storage { writable: nw, .. },
            ) = (resources.bindings[idx].resource, resource)
            {
                *ew |= nw;
            }
            resources.bindings[idx].views.push(BlockView {
                stage: m.stage.stage,
                fields: fields.clone(),
            });
            resources.bindings[idx].min_bytes = resources.bindings[idx].min_bytes.max(min_bytes);
            resources.bindings[idx].runtime_array |= has_runtime;
            if is_storage {
                layout
                    .storage_globals
                    .insert(h, StorageGlobal { slot, writable });
                continue;
            }
            for field in &fields {
                let value = read_words(
                    &format!("b{slot}"),
                    &format!("{}u", field.offset_bytes / 4),
                    field.scalar,
                    field.lanes,
                );
                writeln!(layout.unpack, "  s.{name}.{} = {value};", field.member).unwrap();
            }
        }
        writeln!(layout.state, "  {} {name};", m.ty(g.ty)?).unwrap();
    }
    layout.state.push_str("};\n");
    if let Some(previous) = producer {
        layout.connect(previous)?;
    }
    Ok(layout)
}
