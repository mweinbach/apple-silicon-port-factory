//! Encode invocation-local operations for the common SPIR-V reader. The
//! temporary compute entry is never exported. Output stores go directly to a
//! shared mesh record. Counts stay private until the outer entry selects lane
//! zero. ir.rs restores native task/mesh IR before validation and emission.

use super::{source::Source, *};
use spirv::{
    BuiltIn as Bi, Capability as Cap, Decoration as D, ExecutionMode as Mode, GroupOperation, Op,
    StorageClass as Space,
};

pub(super) struct Adapted {
    pub bytes: Vec<u8>,
    pub vertex: Vec<naga::Binding>,
    pub primitive: Vec<naga::Binding>,
    pub fragment_rate: BTreeMap<u32, bool>,
    pub needs_simd32: bool,
}

fn put(dst: &mut Vec<u32>, op: Op, args: &[u32]) {
    dst.push(((args.len() as u32 + 1) << 16) | op as u32);
    dst.extend(args);
}

struct Builder {
    next: u32,
    names: Vec<u32>,
    decorations: Vec<u32>,
    globals: Vec<u32>,
    body: Vec<u32>,
    interface: Vec<u32>,
    constants: BTreeMap<u32, u32>,
    uint: u32,
}

impl Builder {
    fn id(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        id
    }

    fn name(&mut self, id: u32, name: &str) {
        let mut bytes = name.as_bytes().to_vec();
        bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
        let mut words = vec![id];
        words.extend(
            bytes
                .chunks_exact(4)
                .map(|w| u32::from_le_bytes(w.try_into().unwrap())),
        );
        put(&mut self.names, Op::Name, &words);
    }

    fn ty(&mut self, op: Op, args: &[u32]) -> u32 {
        let id = self.id();
        put(&mut self.globals, op, &[&[id][..], args].concat());
        id
    }

    fn constant(&mut self, value: u32) -> u32 {
        if let Some(&id) = self.constants.get(&value) {
            return id;
        }
        let id = self.id();
        put(&mut self.globals, Op::Constant, &[self.uint, id, value]);
        self.constants.insert(value, id);
        id
    }

    fn var(&mut self, space: Space, ty: u32, name: &str) -> u32 {
        let ptr = self.ty(Op::TypePointer, &[space as u32, ty]);
        let id = self.id();
        self.name(id, name);
        put(&mut self.globals, Op::Variable, &[ptr, id, space as u32]);
        self.interface.push(id);
        id
    }

    fn value(&mut self, op: Op, ty: u32, operands: &[u32]) -> u32 {
        let id = self.id();
        put(&mut self.body, op, &[&[ty, id][..], operands].concat());
        id
    }

    fn derive_lane(&mut self, s: &Source<'_>, dst: u32, local: u32) -> Result<()> {
        // Naga's native subgroup-index input requires a one-dimensional
        // workgroup. A multidimensional local index need not equal the SIMD
        // lane. Ballot each bit of the *unique* local index at entry. Keep
        // matching lanes, including our own, and start with the active mask
        // to exclude holes. The sole surviving bit gives the hardware lane.
        let boolean = s
            .insts
            .iter()
            .find(|i| i.op == Op::TypeBool)
            .map(|i| i.a[0])
            .unwrap_or_else(|| self.ty(Op::TypeBool, &[]));
        let vector = s
            .insts
            .iter()
            .find(|i| i.op == Op::TypeVector && i.a[1..] == [self.uint, 4])
            .map(|i| i.a[0])
            .unwrap_or_else(|| self.ty(Op::TypeVector, &[self.uint, 4]));
        let yes = self.id();
        put(&mut self.globals, Op::ConstantTrue, &[boolean, yes]);
        let subgroup = self.constant(spirv::Scope::Subgroup as u32);
        let index = self.value(Op::Load, self.uint, &[local]);
        let all = self.value(Op::GroupNonUniformBallot, vector, &[subgroup, yes]);
        let mut mask = self.value(Op::CompositeExtract, self.uint, &[all, 0]);
        let zero = self.constant(0);
        let threads = check_group(
            s.threads.ok_or_else(|| invalid("ballot stage"))?,
            s.max_group,
        )?;
        for bit in 0..threads.next_power_of_two().ilog2() {
            let k = self.constant(1 << bit);
            let value = self.value(Op::BitwiseAnd, self.uint, &[index, k]);
            let set = self.value(Op::INotEqual, boolean, &[value, zero]);
            let votes = self.value(Op::GroupNonUniformBallot, vector, &[subgroup, set]);
            let ones = self.value(Op::CompositeExtract, self.uint, &[votes, 0]);
            let zeros = self.value(Op::Not, self.uint, &[ones]);
            let matching = self.value(Op::Select, self.uint, &[set, ones, zeros]);
            mask = self.value(Op::BitwiseAnd, self.uint, &[mask, matching]);
        }
        let one = self.constant(1);
        let lower = self.value(Op::ISub, self.uint, &[mask, one]);
        let lane = self.value(Op::BitCount, self.uint, &[lower]);
        put(&mut self.body, Op::Store, &[dst, lane]);
        Ok(())
    }

    fn ballot_count(&mut self, a: &[u32], lane: u32) {
        // A checked 32-wide Metal SIMD group occupies exactly word zero.
        // Count the saved ballot, even inside a later divergent branch.
        // A fresh vote here would count the wrong set of invocations.
        let mut bits = self.value(Op::CompositeExtract, self.uint, &[a[4], 0]);
        if a[3] != GroupOperation::Reduce as u32 {
            let index = self.value(Op::Load, self.uint, &[lane]);
            let one = self.constant(1);
            let bit = self.value(Op::ShiftLeftLogical, self.uint, &[one, index]);
            let mut mask = self.value(Op::ISub, self.uint, &[bit, one]);
            if a[3] == GroupOperation::InclusiveScan as u32 {
                mask = self.value(Op::BitwiseOr, self.uint, &[mask, bit]);
            }
            bits = self.value(Op::BitwiseAnd, self.uint, &[bits, mask]);
        }
        put(&mut self.body, Op::BitCount, &[a[0], a[1], bits]);
    }
}

struct Field {
    ty: u32,
    binding: naga::Binding,
    primitive: bool,
}

impl Source<'_> {
    fn output_field(&self, a: &[u32]) -> Result<(Option<u32>, Field)> {
        let root = a[2];
        if self.def(root)?.op != Op::Variable {
            return Err(unsupported("nested mesh output pointer"));
        }
        let array = self.def(self.pointer(root)?.1)?;
        if array.op != Op::TypeArray {
            return Err(invalid("expected mesh output array"));
        }
        let element = self.def(array.a[1])?;
        let (id, member) = match (element.op, &a[4..]) {
            (Op::TypeStruct, [index]) => (array.a[1], Some(self.literal(*index)?)),
            (Op::TypeStruct, _) => {
                return Err(unsupported("expected one mesh output block member"))
            }
            (_, []) => (root, None),
            _ => return Err(unsupported("partial mesh output store")),
        };
        let has = |d| self.dec(root, None, d).is_some() || self.dec(id, member, d).is_some();
        let mut primitive = has(D::PerPrimitiveEXT);
        // Check the original leaf before constructing any shared arrays or
        // applying the position transform. The source pointers disappear.
        let ty = self.pointer(a[1])?.1;
        let leaf = self.def(ty)?;
        let (scalar, lanes) = if leaf.op == Op::TypeVector {
            (self.def(leaf.a[1])?, leaf.a[2])
        } else {
            (leaf, 1)
        };
        let binding = if let Some(bi) = self.builtin(id, member)? {
            use naga::BuiltIn as N;
            let (builtin, expected_primitive) = match bi {
                Bi::Position if scalar.op == Op::TypeFloat && lanes == 4 => {
                    (N::Position { invariant: false }, false)
                }
                Bi::PointSize
                    if self.topology == Some(Topology::Points)
                        && scalar.op == Op::TypeFloat
                        && lanes == 1 =>
                {
                    (N::PointSize, false)
                }
                Bi::PrimitivePointIndicesEXT if scalar.a[0] == self.uint()? && lanes == 1 => {
                    (N::PointIndex, true)
                }
                Bi::PrimitiveLineIndicesEXT if scalar.a[0] == self.uint()? && lanes == 2 => {
                    (N::LineIndices, true)
                }
                Bi::PrimitiveTriangleIndicesEXT if scalar.a[0] == self.uint()? && lanes == 3 => {
                    (N::TriangleIndices, true)
                }
                Bi::CullPrimitiveEXT if primitive && scalar.op == Op::TypeBool && lanes == 1 => {
                    (N::CullPrimitive, true)
                }
                _ => return Err(unsupported(format!("written mesh output {bi:?}"))),
            };
            if primitive && !expected_primitive {
                return Err(invalid("primitive decoration on vertex output"));
            }
            primitive = expected_primitive;
            naga::Binding::BuiltIn(builtin)
        } else {
            if !matches!(scalar.op, Op::TypeInt | Op::TypeFloat) {
                return Err(unsupported(
                    "mesh location needs a numeric scalar or vector",
                ));
            }
            let location = if let Some(base) = self.dec(root, None, D::Location) {
                if let Some(m) = member {
                    // A block base advances one location per scalar/vector.
                    if self.dec(id, Some(m), D::Location).is_some()
                        || element.a[1..].iter().any(|t| {
                            !self.def(*t).is_ok_and(|v| {
                                matches!(v.op, Op::TypeInt | Op::TypeFloat | Op::TypeVector)
                            })
                        })
                    {
                        return Err(unsupported("mixed or multi-location mesh block"));
                    }
                    base.checked_add(m)
                        .ok_or_else(|| invalid("location overflow"))?
                } else {
                    base
                }
            } else {
                self.dec(id, member, D::Location)
                    .ok_or_else(|| invalid("mesh output has no location"))?
            };
            if location >= 31 {
                return Err(unsupported("mesh varying location >= 31"));
            }
            let flat = primitive || has(D::Flat);
            if flat && has(D::NoPerspective) {
                return Err(unsupported("conflicting interpolation"));
            }
            let interpolation = if flat {
                naga::Interpolation::Flat
            } else if has(D::NoPerspective) {
                naga::Interpolation::Linear
            } else {
                naga::Interpolation::Perspective
            };
            naga::Binding::Location {
                location,
                interpolation: Some(interpolation),
                sampling: (!flat).then_some(naga::Sampling::Center),
                blend_src: None,
                per_primitive: primitive,
            }
        };
        let limit = if primitive {
            self.primitives
        } else {
            self.vertices
        };
        if self.literal(array.a[2])? != limit {
            return Err(invalid(
                "mesh output array length differs from execution mode",
            ));
        }
        Ok((
            member,
            Field {
                ty,
                binding,
                primitive,
            },
        ))
    }
}

struct Outputs {
    record: u32,
    counts: [u32; 2],
    // SPIR-V pointer result -> record array index, field index and Y transform.
    access: BTreeMap<u32, (u32, u32, bool)>,
}

impl Outputs {
    fn build(s: &Source<'_>, b: &mut Builder, result: &mut Adapted) -> Result<Self> {
        let mut fields = BTreeMap::new();
        let mut access = BTreeMap::new();
        let mut types = [Vec::new(), Vec::new()];
        for i in &s.insts {
            let a = &i.a;
            if !matches!(i.op, Op::AccessChain | Op::InBoundsAccessChain)
                || s.pointer(a[1])?.0 != Space::Output
            {
                continue;
            }
            if !s.stores.contains(&a[1]) {
                return Err(unsupported("mesh output access without a direct store"));
            }
            let (member, field) = s.output_field(a)?;
            let group = usize::from(field.primitive);
            let flip = matches!(
                field.binding,
                naga::Binding::BuiltIn(naga::BuiltIn::Position { .. })
            );
            let index = *fields.entry((a[2], member)).or_insert_with(|| {
                let index = types[group].len() as u32;
                types[group].push(field.ty);
                if field.primitive {
                    result.primitive.push(field.binding);
                } else {
                    result.vertex.push(field.binding);
                }
                index
            });
            let slot = b.constant(group as u32);
            let index = b.constant(index);
            access.insert(a[1], (slot, index, flip));
        }
        if types.iter().any(Vec::is_empty) || fields.len() > 64 {
            return Err(unsupported("missing or excessive mesh output fields"));
        }
        let mut arrays = [0; 2];
        for (j, count) in [s.vertices, s.primitives].into_iter().enumerate() {
            let ty = b.ty(Op::TypeStruct, &types[j]);
            b.name(ty, ["pfVertex", "pfPrimitive"][j]);
            let len = b.constant(count);
            arrays[j] = b.ty(Op::TypeArray, &[ty, len]);
        }
        let ty = b.ty(Op::TypeStruct, &[arrays[0], arrays[1], b.uint, b.uint]);
        b.name(ty, "pfRecords");
        let record = b.var(Space::Workgroup, ty, "pfOutput");
        let counts =
            ["pfVertexCount", "pfPrimitiveCount"].map(|name| b.var(Space::Private, b.uint, name));
        Ok(Self {
            record,
            counts,
            access,
        })
    }
}

pub(super) fn adapt(s: &Source<'_>) -> Result<Adapted> {
    let mesh = s.model == Model::MeshEXT;
    let task = s.model == Model::TaskEXT;
    let fragment = s.model == Model::Fragment;
    let mut result = Adapted {
        bytes: vec![],
        vertex: vec![],
        primitive: vec![],
        fragment_rate: BTreeMap::new(),
        needs_simd32: s.ballot,
    };
    let mut b = Builder {
        next: s.stage.words[3],
        names: vec![],
        decorations: vec![],
        globals: vec![],
        body: vec![],
        interface: vec![],
        constants: BTreeMap::new(),
        uint: if fragment { 0 } else { s.uint()? },
    };
    let mut header = s.stage.words[..5].to_vec();
    put(&mut header, Op::Capability, &[Cap::Shader as u32]);
    let mut modes = vec![];
    let mut original = vec![];
    let mut lane = s
        .insts
        .iter()
        .find(|i| {
            i.op == Op::Variable
                && s.dec(i.a[1], None, D::BuiltIn) == Some(Bi::SubgroupLocalInvocationId as u32)
        })
        .map(|i| i.a[1]);
    let scans = s.insts.iter().any(|i| {
        i.op == Op::GroupNonUniformBallotBitCount && i.a[3] != GroupOperation::Reduce as u32
    });
    let multidimensional = s.threads.is_some_and(|size| size[1..] != [1, 1]);
    let derive_lane = multidimensional && (scans || lane.is_some());
    if derive_lane {
        result.needs_simd32 = true;
        if !s
            .insts
            .iter()
            .any(|i| i.op == Op::Capability && i.a[0] == Cap::GroupNonUniformBallot as u32)
        {
            put(
                &mut header,
                Op::Capability,
                &[Cap::GroupNonUniformBallot as u32],
            );
        }
    }
    let mut local = None;
    if let Some(id) = s.payload {
        b.name(id, "pfPayload");
    }
    for i in s.insts.iter().take_while(|i| i.op != Op::Function) {
        let a = &i.a;
        match i.op {
            op if source::debug(op) => (),
            Op::Capability if a[0] == Cap::Shader as u32 || a[0] == Cap::MeshShadingEXT as u32 => {}
            Op::Capability | Op::ExtInstImport | Op::MemoryModel => put(&mut header, i.op, a),
            Op::Extension | Op::EntryPoint | Op::Nop => (),
            Op::ExecutionMode | Op::ExecutionModeId => {
                if fragment || a[1] == Mode::LocalSize as u32 || a[1] == Mode::LocalSizeId as u32 {
                    put(&mut modes, i.op, a);
                }
            }
            Op::Decorate | Op::MemberDecorate => {
                let member = i.op == Op::MemberDecorate;
                let d =
                    D::from_u32(a[1 + usize::from(member)]).ok_or_else(|| invalid("decoration"))?;
                if d == D::SpecId || d == D::PerPrimitiveEXT {
                    continue;
                }
                if derive_lane && lane == Some(a[0]) && d == D::BuiltIn {
                    continue;
                }
                if mesh
                    && (member
                        || (s.def(a[0])?.op == Op::Variable && s.pointer(a[0])?.0 == Space::Output))
                    && matches!(d, D::BuiltIn | D::Location | D::Flat | D::NoPerspective)
                {
                    continue;
                }
                put(&mut b.decorations, i.op, a);
            }
            Op::TypePointer
                if (mesh && a[1] == Space::Output as u32)
                    || a[1] == Space::TaskPayloadWorkgroupEXT as u32 =>
            {
                put(&mut original, i.op, &[a[0], Space::Workgroup as u32, a[2]])
            }
            Op::Variable => {
                let (space, _) = s.pointer(a[1])?;
                if mesh && space == Space::Output {
                    continue;
                }
                if space == Space::Input {
                    if s.builtin(a[1], None)? == Some(Bi::LocalInvocationIndex) {
                        local = Some(a[1]);
                    }
                    if fragment {
                        let loc = s.dec(a[1], None, D::Location).ok_or_else(|| {
                            unsupported("fragment input must have a direct location")
                        })?;
                        if loc >= 31
                            || result
                                .fragment_rate
                                .insert(loc, s.dec(a[1], None, D::PerPrimitiveEXT).is_some())
                                .is_some()
                        {
                            return Err(unsupported("duplicate or excessive fragment location"));
                        }
                    }
                }
                if s.stage.words[1] >= 0x10400 || matches!(space, Space::Input | Space::Output) {
                    b.interface.push(a[1]);
                }
                if derive_lane && lane == Some(a[1]) {
                    if s.pointer(a[1])? != (Space::Input, b.uint) {
                        return Err(invalid("subgroup lane input type"));
                    }
                    let ptr = b.id();
                    put(
                        &mut original,
                        Op::TypePointer,
                        &[ptr, Space::Private as u32, b.uint],
                    );
                    put(
                        &mut original,
                        Op::Variable,
                        &[ptr, a[1], Space::Private as u32],
                    );
                } else if space == Space::TaskPayloadWorkgroupEXT {
                    put(&mut original, i.op, &[a[0], a[1], Space::Workgroup as u32]);
                } else {
                    put(&mut original, i.op, a);
                }
            }
            _ => put(&mut original, i.op, a),
        }
    }
    let outputs = if mesh {
        Some(Outputs::build(s, &mut b, &mut result)?)
    } else {
        None
    };
    let grid = if task {
        let vec3 = s
            .insts
            .iter()
            .find(|i| i.op == Op::TypeVector && i.a[1..] == [b.uint, 3])
            .map(|i| i.a[0])
            .unwrap_or_else(|| b.ty(Op::TypeVector, &[b.uint, 3]));
        Some((vec3, b.var(Space::Private, vec3, "pfGrid")))
    } else {
        None
    };
    let mut derive = None;
    if derive_lane {
        let local = local.unwrap_or_else(|| {
            let id = b.var(Space::Input, b.uint, "pfLocal");
            put(
                &mut b.decorations,
                Op::Decorate,
                &[id, D::BuiltIn as u32, Bi::LocalInvocationIndex as u32],
            );
            id
        });
        let id = lane.unwrap_or_else(|| b.var(Space::Private, b.uint, "pfLane"));
        lane = Some(id);
        derive = Some((id, local));
    } else if scans && lane.is_none() {
        let id = b.var(Space::Input, b.uint, "pfLane");
        put(
            &mut b.decorations,
            Op::Decorate,
            &[id, D::BuiltIn as u32, Bi::SubgroupLocalInvocationId as u32],
        );
        lane = Some(id);
    }
    let mut in_entry = false;
    for i in s.insts.iter().skip_while(|i| i.op != Op::Function) {
        let a = &i.a;
        if i.op == Op::Function {
            in_entry = a[1] == s.entry;
        }
        if in_entry
            && !matches!(i.op, Op::Function | Op::Label | Op::Variable)
            && !source::debug(i.op)
        {
            if let Some((dst, local)) = derive.take() {
                b.derive_lane(s, dst, local)?;
            }
        }
        match i.op {
            op if source::debug(op) => (),
            Op::GroupNonUniformBallotBitCount => {
                if a[3] != GroupOperation::Reduce as u32 && lane.is_none() {
                    return Err(invalid("missing ballot lane"));
                }
                b.ballot_count(a, lane.unwrap_or(0));
            }
            Op::EmitMeshTasksEXT => {
                let (ty, ptr) = grid.ok_or_else(|| invalid("missing task grid"))?;
                let value = b.value(Op::CompositeConstruct, ty, &a[..3]);
                put(&mut b.body, Op::Store, &[ptr, value]);
                put(&mut b.body, Op::Return, &[]);
            }
            Op::SetMeshOutputsEXT => {
                let output = outputs
                    .as_ref()
                    .ok_or_else(|| invalid("missing mesh outputs"))?;
                for (ptr, &value) in output.counts.into_iter().zip(a) {
                    put(&mut b.body, Op::Store, &[ptr, value]);
                }
            }
            Op::AccessChain | Op::InBoundsAccessChain
                if mesh && s.pointer(a[1])?.0 == Space::Output =>
            {
                let out = outputs.as_ref().unwrap();
                let (group, field, _) = out.access[&a[1]];
                put(
                    &mut b.body,
                    Op::AccessChain,
                    &[a[0], a[1], out.record, group, a[3], field],
                );
            }
            Op::Store if mesh && s.pointer(a[0])?.0 == Space::Output => {
                let (_, _, flip) = outputs
                    .as_ref()
                    .unwrap()
                    .access
                    .get(&a[0])
                    .ok_or_else(|| unsupported("whole mesh output array store"))?;
                let mut value = a[1];
                if *flip {
                    // Vulkan positive-height viewports map increasing NDC Y down.
                    let ty = s.ty(value)?;
                    let neg = b.value(Op::FNegate, ty, &[value]);
                    value = b.value(Op::VectorShuffle, ty, &[value, neg, 0, 5, 2, 3]);
                }
                put(&mut b.body, Op::Store, &[a[0], value]);
            }
            _ => put(&mut b.body, i.op, a),
        }
    }
    if b.next > 0x003f_ffff || b.interface.len() > 65_530 {
        return Err(unsupported("SPIR-V adapter limits"));
    }
    header[3] = b.next;
    let model = if fragment {
        Model::Fragment
    } else {
        Model::GLCompute
    };
    let mut entry = vec![model as u32, s.entry, u32::from_le_bytes(*b"main"), 0];
    entry.extend(b.interface);
    put(&mut header, Op::EntryPoint, &entry);
    for section in [modes, b.names, b.decorations, original, b.globals, b.body] {
        header.extend(section);
    }
    result.bytes = header.into_iter().flat_map(u32::to_le_bytes).collect();
    Ok(result)
}
