//! Checks on the specialized source, before rewriting any storage classes,
//! control-flow terminators or mesh interface decorations.
use super::*;

impl Source<'_> {
    // WorkgroupSize overrides LocalSize/LocalSizeId in Vulkan. Check it on
    // the specialized original as well as the common reader's resolved IR.
    pub(super) fn workgroup_size(&self) -> Result<[u32; 3]> {
        let mut builtin = None;
        for (&(id, member, d), &v) in &self.decor {
            if d != D::BuiltIn || v != Bi::WorkgroupSize as u32 {
                continue;
            }
            let i = self.def(id)?;
            if member.is_some()
                || builtin.is_some()
                || i.op != Op::ConstantComposite
                || i.a.len() != 5
            {
                return Err(invalid("expected one constant WorkgroupSize vector"));
            }
            builtin = Some([
                self.literal(i.a[2])?,
                self.literal(i.a[3])?,
                self.literal(i.a[4])?,
            ]);
        }
        let size = if let Some(size) = builtin {
            size
        } else {
            let mode = self
                .insts
                .iter()
                .find(|i| {
                    matches!(i.op, Op::ExecutionMode | Op::ExecutionModeId)
                        && (i.a[1] == Mode::LocalSize as u32 || i.a[1] == Mode::LocalSizeId as u32)
                })
                .ok_or_else(|| invalid("missing workgroup size"))?;
            let mut size = [mode.a[2], mode.a[3], mode.a[4]];
            if mode.op == Op::ExecutionModeId {
                for axis in &mut size {
                    *axis = self.literal(*axis)?;
                }
            }
            size
        };
        check_group(size, self.max_group)?;
        Ok(size)
    }

    // Bound specialized aggregates before the reader does u32 offset and
    // stride arithmetic. Also check MatrixStride on arrays of matrices, which
    // the reader otherwise checks only on direct matrix members. Exact external
    // layout is checked against the Metal representation after import.
    pub(super) fn check_types(&self) -> Result<()> {
        let mut spans = BTreeMap::<u32, (u64, u64, Option<u32>)>::new();
        for i in &self.insts {
            let a = &i.a;
            let child = |id: u32| {
                spans
                    .get(&id)
                    .copied()
                    .ok_or_else(|| invalid("missing aggregate element type"))
            };
            let facts = match i.op {
                Op::TypeBool => (1, 1, None),
                Op::TypeInt | Op::TypeFloat => {
                    let bytes = (u64::from(a[1]) / 8).max(1);
                    (bytes, bytes, None)
                }
                Op::TypeImage | Op::TypeSampler | Op::TypeSampledImage if self.extended => continue,
                Op::TypeVector => {
                    let (scalar, _, _) = child(a[1])?;
                    if !matches!(
                        self.def(a[1])?.op,
                        Op::TypeBool | Op::TypeInt | Op::TypeFloat
                    ) {
                        return Err(invalid("vector component type"));
                    }
                    (
                        scalar * u64::from(a[2]),
                        scalar * u64::from(a[2].next_power_of_two()),
                        None,
                    )
                }
                Op::TypeMatrix => {
                    let column = self.def(a[1])?;
                    if column.op != Op::TypeVector || self.def(column.a[1])?.op != Op::TypeFloat {
                        return Err(invalid("matrix column type"));
                    }
                    let (_, stride, _) = child(a[1])?;
                    (stride * u64::from(a[2]), stride, Some(stride as u32))
                }
                Op::TypeArray | Op::TypeRuntimeArray => {
                    if self.extended
                        && matches!(
                            self.def(a[1])?.op,
                            Op::TypeImage | Op::TypeSampler | Op::TypeSampledImage
                        )
                    {
                        continue;
                    }
                    let (size, align, matrix) = child(a[1])?;
                    let stride = self
                        .dec(a[0], None, D::ArrayStride)
                        .map(u64::from)
                        .unwrap_or(size.next_multiple_of(align));
                    let n = if i.op == Op::TypeArray {
                        self.literal(a[2])?
                    } else {
                        1
                    };
                    if stride == 0 || n == 0 {
                        return Err(invalid("zero stride or element count"));
                    }
                    (stride * u64::from(n), align, matrix)
                }
                Op::TypeStruct => {
                    let (mut end, mut alignment) = (0u64, 1u64);
                    for (j, &id) in a[1..].iter().enumerate() {
                        let (size, align, matrix) = child(id)?;
                        let dec = |d| self.dec(a[0], Some(j as u32), d);
                        if dec(D::MatrixStride).is_some() && dec(D::MatrixStride) != matrix {
                            return Err(unsupported("non-natural mesh matrix stride"));
                        }
                        end = dec(D::Offset)
                            .map(u64::from)
                            .unwrap_or(end.next_multiple_of(align))
                            + size;
                        if end > u64::from(naga::valid::MAX_TYPE_SIZE) {
                            return Err(unsupported("mesh member exceeds reader size limit"));
                        }
                        alignment = alignment.max(align);
                    }
                    (end.next_multiple_of(alignment), alignment, None)
                }
                _ => continue,
            };
            if facts.0 > u64::from(naga::valid::MAX_TYPE_SIZE) {
                return Err(unsupported("mesh type exceeds reader size limit"));
            }
            spans.insert(a[0], facts);
        }
        Ok(())
    }

    pub(super) fn check_dataflow(&mut self) -> Result<()> {
        for &(id, member, d) in self.decor.keys() {
            let def = self.def(id)?;
            if let Some(m) = member {
                if def.op != Op::TypeStruct || m as usize >= def.a.len() - 1 {
                    return Err(invalid("member decoration outside struct"));
                }
            }
            if d == D::BuiltIn {
                let bi = self.builtin(id, member)?.unwrap();
                if !matches!(
                    bi,
                    Bi::Position
                        | Bi::PointSize
                        | Bi::ClipDistance
                        | Bi::CullDistance
                        | Bi::PrimitivePointIndicesEXT
                        | Bi::PrimitiveLineIndicesEXT
                        | Bi::PrimitiveTriangleIndicesEXT
                        | Bi::CullPrimitiveEXT
                        | Bi::WorkgroupSize
                        | Bi::WorkgroupId
                        | Bi::NumWorkgroups
                        | Bi::GlobalInvocationId
                        | Bi::LocalInvocationId
                        | Bi::LocalInvocationIndex
                        | Bi::SubgroupLocalInvocationId
                ) {
                    return Err(unsupported(format!("mesh built-in {bi:?}")));
                }
            }
        }
        // Report a conservative diagnostic for a group operation in a
        // structured region or after an earlier exit. A reconverged selection
        // with no exits (e.g. cooperative payload stores) needs no warning.
        // The caller still owns the Vulkan dynamic-uniformity precondition.
        let mut merges = BTreeSet::new();
        let mut early_exit = false;
        let mut groups = 0;
        let mut entry = false;
        let mut first_block = false;
        let mut saw_label = false;
        for i in &self.insts {
            let a = &i.a;
            match i.op {
                Op::Function => {
                    merges.clear();
                    early_exit = false;
                    entry = a[1] == self.entry;
                    saw_label = false;
                }
                Op::SelectionMerge | Op::LoopMerge => {
                    merges.insert(a[0]);
                }
                Op::Label => {
                    merges.remove(&a[0]);
                    first_block = !saw_label;
                    saw_label = true;
                }
                Op::Return | Op::ReturnValue | Op::Unreachable => early_exit = true,
                Op::Variable => {
                    let (space, _) = self.pointer(a[1])?;
                    if space as u32 != a[2] {
                        return Err(invalid("variable storage mismatch"));
                    }
                    if space == Space::Input
                        && self.model != Model::Fragment
                        && !matches!(
                            self.builtin(a[1], None)?,
                            Some(
                                Bi::NumWorkgroups
                                    | Bi::WorkgroupId
                                    | Bi::LocalInvocationId
                                    | Bi::GlobalInvocationId
                                    | Bi::LocalInvocationIndex
                                    | Bi::SubgroupLocalInvocationId
                            )
                        )
                    {
                        return Err(unsupported("unsupported task or mesh input"));
                    }
                }
                Op::FunctionParameter => {
                    if self.def(a[0])?.op == Op::TypePointer
                        && self.pointer(a[1])?.0 != Space::Function
                    {
                        return Err(unsupported("non-local pointer parameter"));
                    }
                }
                Op::CopyObject | Op::Phi | Op::Select if self.def(a[0])?.op == Op::TypePointer => {
                    return Err(unsupported("pointer alias"))
                }
                Op::AccessChain | Op::InBoundsAccessChain => {
                    let (space, mut ty) = self.pointer(a[2])?;
                    for &index in &a[3..] {
                        if self.def(self.ty(index)?)?.op != Op::TypeInt {
                            return Err(invalid("non-integer access index"));
                        }
                        let t = self.def(ty)?;
                        // A vector lane store can become a whole-vector read/modify/write
                        // in Metal, racing another invocation that writes a different lane.
                        if t.op == Op::TypeVector
                            && self.stores.contains(&a[1])
                            && matches!(
                                space,
                                Space::TaskPayloadWorkgroupEXT
                                    | Space::Workgroup
                                    | Space::StorageBuffer
                            )
                        {
                            return Err(unsupported("shared vector component store"));
                        }
                        ty = match t.op {
                            Op::TypeStruct => {
                                *t.a.get(1 + self.literal(index)? as usize)
                                    .ok_or_else(|| invalid("struct member"))?
                            }
                            Op::TypeArray
                            | Op::TypeRuntimeArray
                            | Op::TypeMatrix
                            | Op::TypeVector => t.a[1],
                            _ => return Err(invalid("non-composite access chain")),
                        };
                    }
                    if self.pointer(a[1])? != (space, ty) {
                        return Err(invalid("access chain pointer type"));
                    }
                }
                Op::Load => {
                    let (space, ty) = self.pointer(a[2])?;
                    if ty != a[0] {
                        return Err(invalid("load type"));
                    }
                    if space == Space::Output && self.model == Model::MeshEXT {
                        return Err(unsupported("read from mesh output"));
                    }
                }
                Op::ArrayLength => {
                    let (space, ty) = self.pointer(a[2])?;
                    let t = self.def(ty)?;
                    if space != Space::StorageBuffer
                        || a[0] != self.uint()?
                        || t.op != Op::TypeStruct
                        || a[3] as usize + 2 != t.a.len()
                        || self.def(t.a[a[3] as usize + 1])?.op != Op::TypeRuntimeArray
                    {
                        return Err(invalid("expected storage block runtime array length"));
                    }
                }
                Op::Store => {
                    let (space, ty) = self.pointer(a[0])?;
                    if space == Space::Output
                        && self.model == Model::MeshEXT
                        && entry
                        && first_block
                        && groups == 0
                    {
                        return Err(invalid("entry writes output before setting mesh counts"));
                    }
                    if self.ty(a[1])? != ty
                        || matches!(
                            space,
                            Space::Uniform | Space::Input | Space::PushConstant | Space::UniformConstant
                        )
                        || (space == Space::TaskPayloadWorkgroupEXT && self.model != Model::TaskEXT)
                    {
                        return Err(invalid("store type or read-only destination"));
                    }
                }
                Op::GroupNonUniformBallot | Op::GroupNonUniformBallotBitCount => {
                    if self.literal(a[2])? != spirv::Scope::Subgroup as u32 {
                        return Err(unsupported("non-subgroup ballot"));
                    }
                    let uint = self.uint()?;
                    let vec = if i.op == Op::GroupNonUniformBallot {
                        a[0]
                    } else {
                        if a[0] != uint || a[3] > spirv::GroupOperation::ExclusiveScan as u32 {
                            return Err(unsupported("ballot count mode or type"));
                        }
                        self.ty(a[4])?
                    };
                    let v = self.def(vec)?;
                    if v.op != Op::TypeVector || v.a[1..] != [uint, 4] {
                        return Err(invalid("expected uint4 ballot"));
                    }
                }
                Op::SetMeshOutputsEXT | Op::EmitMeshTasksEXT => {
                    groups += 1;
                    let task = i.op == Op::EmitMeshTasksEXT;
                    if (task && self.model != Model::TaskEXT)
                        || (!task && self.model != Model::MeshEXT)
                    {
                        return Err(invalid("wrong execution model for group operation"));
                    }
                    for &id in &a[..if task { 3 } else { 2 }] {
                        if self.ty(id)? != self.uint()? {
                            return Err(invalid("expected uint group operands"));
                        }
                    }
                    if !merges.is_empty() || early_exit {
                        self.warnings.push(format!("Op{:?} is conditional or follows an exit. Verify dynamic uniformity and execution on all required paths. Nonuniform execution has undefined Vulkan behavior.", i.op));
                    }
                    if task {
                        if a.get(3).copied() != self.payload {
                            return Err(invalid(
                                "emit payload does not match the declared variable",
                            ));
                        }
                        let mut bound = [0; 3];
                        let mut known = BTreeMap::new();
                        for (b, &id) in bound.iter_mut().zip(a) {
                            *b = match self.upper(id, 0, &mut known) {
                                Some(v) => v,
                                None if self.extended => MAX_GRID,
                                None => {
                                    return Err(unsupported(format!(
                                        "cannot bound mesh child grid operand %{id}"
                                    )))
                                }
                            };
                        }
                        if !self.extended {
                            check_child_grid(bound)?;
                        }
                        self.grid_bound = Some(bound);
                    } else {
                        for (&id, limit) in a.iter().zip([self.vertices, self.primitives]) {
                            if self.literal(id).is_ok_and(|n| n > limit) {
                                return Err(invalid("mesh count exceeds declared maximum"));
                            }
                        }
                    }
                }
                _ => (),
            }
        }
        if self.model != Model::Fragment && groups != 1 {
            return Err(unsupported("expected one static mesh group instruction"));
        }
        Ok(())
    }

    // Metal's object grid has a stricter child limit than Vulkan. Prove it
    // before emission. Loads only inherit bounds from nonescaping scalar
    // locals, considering every store, including stores after a loop backedge.
    fn upper(&self, id: u32, depth: u32, known: &mut BTreeMap<u32, Option<u32>>) -> Option<u32> {
        if let Some(&result) = known.get(&id) {
            return result;
        }
        if depth > 32 {
            return None;
        }
        // A cyclic dependency is unknown. An independent mask or modulus
        // may still provide an unconditional bound for that expression.
        known.insert(id, None);
        let i = self.def(id).ok()?;
        let a = &i.a;
        let mut bound = |id| self.upper(id, depth + 1, known);
        let result = match i.op {
            Op::Constant => self.literal(id).ok(),
            Op::ConstantNull => Some(0),
            Op::CopyObject | Op::Bitcast => bound(a[2]),
            Op::GroupNonUniformBallotBitCount => Some(32),
            Op::Select => Some(bound(a[3])?.max(bound(a[4])?)),
            Op::Phi => a[2..]
                .chunks_exact(2)
                .try_fold(0, |n, pair| Some(n.max(bound(pair[0])?))),
            Op::IAdd => bound(a[2])?.checked_add(bound(a[3])?),
            Op::IMul => bound(a[2])?.checked_mul(bound(a[3])?),
            Op::BitwiseAnd => bound(a[2]).into_iter().chain(bound(a[3])).min(),
            Op::UMod => self.literal(a[3]).ok()?.checked_sub(1),
            Op::Load => {
                let ptr = a[2];
                let var = self.def(ptr).ok()?;
                if self.builtin(ptr, None).ok()? == Some(Bi::LocalInvocationIndex) {
                    let result = self.threads?.into_iter().product::<u32>().checked_sub(1);
                    known.insert(id, result);
                    return result;
                }
                if var.op != Op::Variable || var.a[2] != Space::Function as u32 {
                    return None;
                }
                let mut max = match var.a.get(3) {
                    Some(&value) => Some(bound(value)?),
                    None => None,
                };
                for use_ in &self.insts {
                    match (use_.op, use_.a.as_slice()) {
                        (Op::Store, [p, value]) if *p == ptr => {
                            max = Some(max.unwrap_or(0).max(bound(*value)?))
                        }
                        (Op::Variable, [_, p, ..]) | (Op::Load, [_, _, p]) if *p == ptr => (),
                        (op, _) if debug(op) => (),
                        (_, operands) if operands.contains(&ptr) => return None,
                        _ => (),
                    }
                }
                max
            }
            _ => None,
        };
        known.insert(id, result);
        result
    }
}
