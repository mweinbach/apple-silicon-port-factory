//! Normalize only the opaque operations. The temporary instruction stream is
//! input to the pinned Naga reader, never a Vulkan binary. OpUnreachable marks
//! an intrinsic with no SPIR-V implementation. Emission must resolve every
//! retained declaration, or the translation fails.

use super::*;
use spirv::{Decoration, StorageClass as Sc};
use std::collections::BTreeSet;

pub(super) fn put(dst: &mut Vec<u32>, op: Op, args: &[u32]) {
    dst.push(((args.len() as u32 + 1) << 16) | op as u32);
    dst.extend_from_slice(args);
}

pub(super) fn literal(s: &str) -> Vec<u32> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
    bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}

fn named(dst: &mut Vec<u32>, id: u32, name: &str) {
    put(dst, Op::Name, &[&[id][..], &literal(name)].concat());
}

fn decl_name(words: &[u32]) -> String {
    words
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .take_while(|&b| b != 0)
        .filter(u8::is_ascii_alphanumeric)
        .map(char::from)
        .collect()
}

#[derive(Default)]
struct Index {
    void: u32,
    query: u32,
    handle: u32,
    query_arrays: BTreeSet<u32>,
    query_ptrs: BTreeMap<u32, u32>,
    array_ptrs: BTreeSet<u32>,
    handle_ptrs: BTreeSet<u32>,
    ints: BTreeSet<u32>,
    types: BTreeMap<u32, u32>,
    constants: BTreeMap<u32, u32>,
    spec: BTreeMap<u32, u32>,
    sets: BTreeMap<u32, u32>,
    bindings: BTreeMap<u32, u32>,
    descriptors: BTreeMap<u32, (u32, u32)>,
    renamed: BTreeSet<u32>,
}

impl Index {
    fn read(words: &[u32]) -> Result<Self, Error> {
        use Op::*;
        let mut s = Self::default();
        let mut types = BTreeSet::new();
        let mut in_function = false;
        for (_, op, w) in instructions(words) {
            let op = op.ok_or_else(|| unsupported(format!("SPIR-V opcode {}", w[0] & 0xffff)))?;
            let a = &w[1..];
            let id = || {
                a.first()
                    .copied()
                    .filter(|i| (1..words[3]).contains(i))
                    .ok_or_else(|| invalid(format!("bad {op:?} type ID")))
            };
            if op.is_type() {
                if op != TypeForwardPointer && !types.insert(id()?) {
                    return Err(invalid("duplicate type ID"));
                }
            } else if (in_function || op.is_constant() || matches!(op, Variable | Undef))
                && a.len() >= 2
                && types.contains(&a[0])
            {
                // In the function section only typed result instructions
                // begin with a type ID. Naga independently verifies call types.
                if a[1] == 0
                    || a[1] >= words[3]
                    || types.contains(&a[1])
                    || s.types.insert(a[1], a[0]).is_some()
                {
                    return Err(invalid(format!("invalid or duplicate result %{}", a[1])));
                }
            }
            let name = match (op, a) {
                (Name, [_, rest @ ..]) | (MemberName | EntryPoint, [_, _, rest @ ..]) => rest,
                _ => &[],
            };
            // Naga strips punctuation from debug names. Reserve the full
            // sanitized namespace before allocating any symbols in it.
            if decl_name(name).contains("pfvkq") {
                return Err(unsupported("reserved SPIR-V ray-query identifier"));
            }
            match (op, a) {
                (Function, _) => in_function = true,
                (FunctionEnd, _) => in_function = false,
                (TypeVoid, [id]) => s.void = *id,
                (TypeRayQueryKHR, [id]) if s.query == 0 => s.query = *id,
                (TypeAccelerationStructureKHR, [id]) if s.handle == 0 => s.handle = *id,
                (TypeRayQueryKHR | TypeAccelerationStructureKHR, _) => {
                    return Err(invalid("duplicate or malformed opaque type"))
                }
                (TypeInt, [id, 32, 0 | 1]) => {
                    s.ints.insert(*id);
                }
                (Constant | SpecConstant, [ty, id, v]) if s.ints.contains(ty) => {
                    s.constants.insert(*id, *v);
                }
                (ConstantNull, [ty, id]) if s.ints.contains(ty) => {
                    s.constants.insert(*id, 0);
                }
                (Decorate, [id, d, v]) => {
                    let table = match Decoration::from_u32(*d) {
                        Some(Decoration::DescriptorSet) => &mut s.sets,
                        Some(Decoration::Binding) => &mut s.bindings,
                        Some(Decoration::SpecId) => &mut s.spec,
                        _ => continue,
                    };
                    if table.insert(*id, *v).is_some() {
                        return Err(invalid(format!("duplicate decoration {d} on %{id}")));
                    }
                }
                _ => {}
            }
        }
        if s.void == 0 {
            return Err(invalid("missing void type"));
        }
        s.renamed.extend([s.query, s.handle]);
        s.renamed.remove(&0);
        for (_, op, w) in instructions(words) {
            match (op.unwrap(), &w[1..]) {
                (TypeArray, [id, ty, _]) if *ty != 0 && *ty == s.query => {
                    s.query_arrays.insert(*id);
                    s.renamed.insert(*id);
                }
                (TypePointer, [id, storage, ty])
                    if (*ty != 0 && *ty == s.query) || s.query_arrays.contains(ty) =>
                {
                    if !matches!(Sc::from_u32(*storage), Some(Sc::Private | Sc::Function)) {
                        return Err(invalid("query pointer must be Function or Private"));
                    }
                    s.query_ptrs.insert(*id, *storage);
                    if s.query_arrays.contains(ty) {
                        s.array_ptrs.insert(*id);
                    }
                    s.renamed.insert(*id);
                }
                (TypePointer, [id, storage, ty]) if *ty != 0 && *ty == s.handle => {
                    if *storage != Sc::UniformConstant as u32 {
                        return Err(unsupported("acceleration structure pointer storage class"));
                    }
                    s.handle_ptrs.insert(*id);
                    s.renamed.insert(*id);
                }
                (TypeArray | TypeRuntimeArray, [_, ty, ..]) if s.opaque(*ty) => {
                    return Err(unsupported(
                        "nested/runtime query array or acceleration descriptor array",
                    ))
                }
                (TypeStruct, [_, members @ ..]) if members.iter().any(|ty| s.opaque(*ty)) => {
                    return Err(unsupported("aggregate containing an opaque ray type"))
                }
                (Variable, [ty, id, rest @ ..]) if s.query_ptrs.contains_key(ty) => {
                    if rest != [s.query_ptrs[ty]] {
                        return Err(invalid("query storage or initializer"));
                    }
                    s.renamed.insert(*id);
                }
                (Variable, [ty, id, rest @ ..]) if s.handle_ptrs.contains(ty) => {
                    if rest != [Sc::UniformConstant as u32] {
                        return Err(invalid("acceleration descriptor storage or initializer"));
                    }
                    let (Some(&set), Some(&binding)) = (s.sets.get(id), s.bindings.get(id)) else {
                        return Err(invalid("acceleration descriptor needs set and binding"));
                    };
                    s.descriptors.insert(*id, (set, binding));
                }
                (FunctionParameter, [ty, ..]) if s.handle_ptrs.contains(ty) => {
                    return Err(unsupported("acceleration descriptor pointer parameter"))
                }
                (Load, [ty, _, ptr, ..]) if s.opaque(*ty) || s.opaque_ptr(*ptr) => {
                    if *ty != s.handle || !s.descriptors.contains_key(ptr) {
                        return Err(invalid("invalid opaque load"));
                    }
                }
                (ConstantNull | Undef, [ty, ..]) if s.opaque(*ty) => {
                    return Err(invalid("uninitialized opaque value"))
                }
                (AccessChain | InBoundsAccessChain, [ty, _, ptr, index])
                    if s.types.get(ptr).is_some_and(|p| s.array_ptrs.contains(p))
                        && s.query_ptrs.contains_key(ty)
                        && !s.array_ptrs.contains(ty)
                        && s.query_ptrs[ty] == s.query_ptrs[&s.types[ptr]]
                        && s.types.get(index).is_some_and(|t| s.ints.contains(t)) => {}
                (Store | CopyMemory | CopyMemorySized, [ptr, ..])
                | (
                    AccessChain | InBoundsAccessChain | PtrAccessChain | InBoundsPtrAccessChain,
                    [_, _, ptr, ..],
                ) if s.opaque_ptr(*ptr) => {
                    return Err(invalid("unsupported access through opaque pointer"))
                }
                (CopyMemory | CopyMemorySized, [_, ptr, ..]) if s.opaque_ptr(*ptr) => {
                    return Err(invalid("copy from opaque pointer"))
                }
                _ => {}
            }
        }
        Ok(s)
    }

    fn opaque(&self, id: u32) -> bool {
        id != 0 && (id == self.query || id == self.handle || self.query_arrays.contains(&id))
    }

    fn opaque_ptr(&self, id: u32) -> bool {
        self.types
            .get(&id)
            .is_some_and(|ty| self.query_ptrs.contains_key(ty) || self.handle_ptrs.contains(ty))
    }

    fn selector(&self, id: u32, values: &BTreeMap<String, f64>) -> Result<bool, Error> {
        let default = *self.constants.get(&id).ok_or_else(|| {
            unsupported(format!(
                "ray query intersection selector %{id} needs a 32-bit integer constant"
            ))
        })?;
        let n = self
            .spec
            .get(&id)
            .and_then(|key| values.get(&key.to_string()))
            .copied()
            .unwrap_or(f64::from(default));
        match n {
            0.0 => Ok(false),
            1.0 => Ok(true),
            _ => Err(invalid(format!(
                "intersection selector %{id} must be 0 or 1"
            ))),
        }
    }
}

#[derive(Default)]
struct Builder {
    next: u32,
    debug: Vec<u32>,
    decorations: Vec<u32>,
    early_types: Vec<u32>,
    signatures: Vec<u32>,
    functions: Vec<u32>,
    intern: BTreeMap<(Intrinsic, u32, Vec<u32>), u32>,
    queries: Queries,
    vector: u32,
    header: u32,
}

impl Builder {
    fn id(&mut self) -> Result<u32, Error> {
        let id = self.next;
        if id >= crate::spirv_metal::MAX_ID_BOUND {
            return Err(unsupported("SPIR-V ID space exhausted by ray queries"));
        }
        self.next += 1;
        Ok(id)
    }

    fn types(&mut self, s: &Index) -> Result<(), Error> {
        let uint = self.id()?;
        put(&mut self.early_types, Op::TypeInt, &[uint, 32, 0]);
        self.vector = self.id()?;
        put(
            &mut self.early_types,
            Op::TypeVector,
            &[self.vector, uint, 4],
        );
        if s.query != 0 {
            named(&mut self.debug, s.query, STATE);
            put(&mut self.early_types, Op::TypeStruct, &[s.query, uint]);
            for id in &s.query_arrays {
                named(&mut self.debug, *id, &format!("pfvkqArray{id}x"));
            }
        }
        if s.handle != 0 {
            named(&mut self.debug, s.handle, HANDLE);
            put(
                &mut self.early_types,
                Op::TypeStruct,
                &[s.handle, self.vector],
            );
            self.header = self.id()?;
            named(&mut self.debug, self.header, HEADER);
            put(
                &mut self.early_types,
                Op::TypeStruct,
                &[
                    self.header,
                    self.vector,
                    self.vector,
                    self.vector,
                    self.vector,
                ],
            );
            put(
                &mut self.decorations,
                Op::Decorate,
                &[self.header, Decoration::Block as u32],
            );
            for i in 0..4 {
                put(
                    &mut self.decorations,
                    Op::MemberDecorate,
                    &[self.header, i, Decoration::Offset as u32, 16 * i],
                );
            }
            for &id in s.descriptors.keys() {
                put(
                    &mut self.decorations,
                    Op::Decorate,
                    &[id, Decoration::NonWritable as u32],
                );
            }
        }
        Ok(())
    }

    fn function(
        &mut self,
        intrinsic: Intrinsic,
        result: u32,
        args: Vec<u32>,
    ) -> Result<u32, Error> {
        let key = (intrinsic, result, args);
        if let Some(&id) = self.intern.get(&key) {
            return Ok(id);
        }
        let ft = self.id()?;
        let id = self.id()?;
        let name = format!("pfvkqF{id}x");
        named(&mut self.debug, id, &name);
        self.queries.functions.insert(name, intrinsic);
        put(
            &mut self.signatures,
            Op::TypeFunction,
            &[&[ft, result][..], &key.2].concat(),
        );
        put(&mut self.functions, Op::Function, &[result, id, 0, ft]);
        for (i, &ty) in key.2.iter().enumerate() {
            let arg = self.id()?;
            named(&mut self.debug, arg, &format!("pfvkqA{id}x{i}y"));
            put(&mut self.functions, Op::FunctionParameter, &[ty, arg]);
        }
        let label = self.id()?;
        put(&mut self.functions, Op::Label, &[label]);
        if let Intrinsic::Load(global) = intrinsic {
            // Represent an opaque descriptor read in IR. This preserves the
            // exact global dependency through transitive calls and compaction.
            // The Metal load returns a reference to the whole bound header.
            let load = self.id()?;
            let first = self.id()?;
            let handle = self.id()?;
            put(&mut self.functions, Op::Load, &[self.header, load, global]);
            put(
                &mut self.functions,
                Op::CompositeExtract,
                &[self.vector, first, load, 0],
            );
            put(
                &mut self.functions,
                Op::CompositeConstruct,
                &[result, handle, first],
            );
            put(&mut self.functions, Op::ReturnValue, &[handle]);
        } else {
            put(&mut self.functions, Op::Unreachable, &[]);
        }
        put(&mut self.functions, Op::FunctionEnd, &[]);
        self.intern.insert(key, id);
        Ok(id)
    }

    fn call(
        &mut self,
        dst: &mut Vec<u32>,
        s: &Index,
        op: Intrinsic,
        result: u32,
        id: u32,
        args: &[u32],
    ) -> Result<(), Error> {
        if result == 0 || id == 0 {
            return Err(invalid("missing intrinsic type or result"));
        }
        let types = args
            .iter()
            .map(|a| {
                s.types
                    .get(a)
                    .copied()
                    .ok_or_else(|| invalid(format!("unknown operand %{a}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let fun = self.function(op, result, types)?;
        put(
            dst,
            Op::FunctionCall,
            &[&[result, id, fun][..], args].concat(),
        );
        Ok(())
    }
}

pub(in crate::spirv_metal::extensions) fn lower(
    words: &mut Vec<u32>,
    values: &BTreeMap<String, f64>,
    extensions: &mut Vec<Box<dyn super::Extension>>,
) -> Result<(), Error> {
    use Op::*;
    // In SPV_KHR_ray_query the primitive-culling capability implicitly
    // declares RayQueryKHR, which in turn implicitly declares Shader.
    let query_caps = [
        spirv::Capability::RayQueryKHR as u32,
        spirv::Capability::RayTraversalPrimitiveCullingKHR as u32,
    ];
    if !instructions(words)
        .any(|(_, op, w)| op == Some(Capability) && w.len() == 2 && query_caps.contains(&w[1]))
    {
        return Ok(());
    }
    // Standalone ray pipeline stages have their own linker and ABI.
    if instructions(words)
        .any(|(_, op, w)| op == Some(EntryPoint) && !matches!(w.get(1), Some(0 | 4 | 5)))
    {
        return Ok(());
    }
    let ext = literal("SPV_KHR_ray_query");
    if !instructions(words).any(|(_, op, w)| op == Some(Extension) && w[1..] == ext) {
        return Err(invalid("missing SPV_KHR_ray_query declaration"));
    }
    let s = Index::read(words)?;
    let mut b = Builder {
        next: words[3],
        ..Default::default()
    };
    b.types(&s)?;
    let mut body = Vec::new();
    let mut debug_end = None;
    let mut types_start = None;
    let mut funcs_start = None;
    let mut shader = false;
    for (at, op, w) in instructions(words) {
        let op = op.unwrap(); // Index::read checked all opcodes
        let a = &w[1..];
        if op.is_annotation() || op.is_type() {
            debug_end.get_or_insert(body.len());
        }
        if op.is_type() {
            types_start.get_or_insert(body.len());
        }
        if op == Function {
            funcs_start.get_or_insert(body.len());
        }
        match (op, a) {
            (Capability, [c]) if query_caps.contains(c) => {}
            (Capability, [c]) if *c == spirv::Capability::Shader as u32 => {
                shader = true;
                body.extend_from_slice(w);
            }
            (Extension, name) if name == ext => {}
            (TypeRayQueryKHR | TypeAccelerationStructureKHR, _) => {}
            (Name, [id, ..]) if s.renamed.contains(id) => {}
            (TypePointer, [id, _, _]) if s.handle_ptrs.contains(id) => put(
                &mut body,
                TypePointer,
                &[*id, Sc::StorageBuffer as u32, b.header],
            ),
            (Variable, [ty, id, _]) if s.handle_ptrs.contains(ty) => {
                put(&mut body, Variable, &[*ty, *id, Sc::StorageBuffer as u32])
            }
            (Variable, [ty, id, _]) if s.query_ptrs.contains_key(ty) => {
                named(&mut b.debug, *id, &format!("pfvkqV{id}x"));
                body.extend_from_slice(w);
            }
            (Load, [ty, id, ptr, rest @ ..]) if *ty != 0 && *ty == s.handle => {
                if !(rest.is_empty() || rest == [0]) {
                    return Err(unsupported(
                        "memory operands on acceleration descriptor load",
                    ));
                }
                b.call(&mut body, &s, Intrinsic::Load(*ptr), *ty, *id, &[])?;
            }
            (ConvertUToAccelerationStructureKHR, [ty, id, addr]) => {
                if *ty == 0 || *ty != s.handle || s.types.get(id) != Some(ty) {
                    return Err(invalid("bad acceleration conversion result ID or type"));
                }
                b.call(&mut body, &s, Intrinsic::Address, *ty, *id, &[*addr])?
            }
            (ConvertUToAccelerationStructureKHR, _) => {
                return Err(invalid("malformed acceleration address conversion"))
            }
            (RayQueryGetIntersectionTriangleVertexPositionsKHR, _) => {
                return Err(unsupported("ray query triangle position fetch"))
            }
            _ if signature(op).is_some() => {
                let (ret, args, select) = signature(op).unwrap();
                let n = if ret == Shape::Void { 0 } else { 2 };
                if a.len() != n + args.len() + usize::from(select) {
                    return Err(invalid(format!("bad {op:?} length at word {at}")));
                }
                let (ty, id) = if n == 0 {
                    (s.void, b.id()?)
                } else {
                    (a[0], a[1])
                };
                if n != 0 && s.types.get(&id) != Some(&ty) {
                    return Err(invalid("bad query result ID or type"));
                }
                let committed = select && s.selector(a[n + args.len()], values)?;
                b.call(
                    &mut body,
                    &s,
                    Intrinsic::Query(op, committed),
                    ty,
                    id,
                    &a[n..n + args.len()],
                )?;
            }
            _ => body.extend_from_slice(w),
        }
    }
    let (Some(d), Some(t), Some(f)) = (debug_end, types_start, funcs_start) else {
        return Err(invalid("missing declarations or functions"));
    };
    if !(d <= t && t <= f) {
        return Err(invalid("out-of-order declarations"));
    }
    let mut dst = words[..5].to_vec();
    dst[3] = b.next;
    if !shader {
        put(&mut dst, Capability, &[spirv::Capability::Shader as u32]);
    }
    dst.extend_from_slice(&body[..d]);
    dst.extend(b.debug);
    dst.extend_from_slice(&body[d..t]);
    dst.extend(b.decorations);
    dst.extend(b.early_types);
    dst.extend_from_slice(&body[t..f]);
    dst.extend(b.signatures);
    dst.extend_from_slice(&body[f..]);
    dst.extend(b.functions);
    *words = dst;

    // A declaration with no users (common in shared vertex/fragment headers)
    // has no execution requirements. Naga discards its inactive binding.
    if !b.queries.functions.is_empty() {
        b.queries.descriptors = s.descriptors;
        extensions.push(Box::new(b.queries));
    }
    Ok(())
}
