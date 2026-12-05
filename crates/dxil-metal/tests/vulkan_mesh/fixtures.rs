//! Authored SPIR-V 1.6. IDs are local to each module. The independent
//! spirv-val check in VULKAN_MESH.md consumes these same words.

use spirv::{
    BuiltIn as Bi, Capability as Cap, Decoration as D, ExecutionMode as Mode,
    ExecutionModel as Model, GroupOperation as Group, Op::*, StorageClass as S,
};

struct Module(Vec<u32>);
impl Module {
    fn new(model: Model, interface: &[u32]) -> Self {
        let mut m = Self(vec![spirv::MAGIC_NUMBER, 0x10600, 0, 128, 0]);
        m.op(Capability, &[Cap::MeshShadingEXT as u32]);
        if model == Model::TaskEXT {
            m.op(Capability, &[Cap::GroupNonUniform as u32]);
            m.op(Capability, &[Cap::GroupNonUniformBallot as u32]);
        }
        if model == Model::Fragment {
            m.op(Capability, &[Cap::Shader as u32]);
        }
        m.op(
            Extension,
            &b"SPV_EXT_mesh_shader\0"
                .chunks_exact(4)
                .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                .collect::<Vec<_>>(),
        );
        m.op(MemoryModel, &[0, 1]);
        let mut entry = vec![model as u32, 90, u32::from_le_bytes(*b"main"), 0];
        entry.extend(interface);
        m.op(EntryPoint, &entry);
        m
    }
    fn op(&mut self, op: spirv::Op, args: &[u32]) {
        self.0.push(((args.len() as u32 + 1) << 16) | op as u32);
        self.0.extend(args);
    }
    fn mode(&mut self, mode: Mode, args: &[u32]) {
        self.op(ExecutionMode, &[&[90, mode as u32][..], args].concat());
    }
    fn bi(&mut self, id: u32, builtin: Bi) {
        self.op(Decorate, &[id, D::BuiltIn as u32, builtin as u32]);
    }
    fn types(&mut self) {
        self.op(TypeVoid, &[1]);
        self.op(TypeFunction, &[2, 1]);
        self.op(TypeInt, &[3, 32, 0]);
        self.op(TypeFloat, &[4, 32]);
        self.op(TypeBool, &[5]);
        self.op(TypeVector, &[6, 3, 3]);
        self.op(TypeVector, &[7, 3, 4]);
        self.op(TypeVector, &[8, 4, 4]);
        for n in 0..=4 {
            self.op(Constant, &[3, 10 + n, n]);
        }
        self.op(Constant, &[4, 15, 0]);
        self.op(Constant, &[4, 16, 1f32.to_bits()]);
    }
    fn pointer(&mut self, id: u32, space: S, ty: u32) {
        self.op(TypePointer, &[id, space as u32, ty]);
    }
    fn var(&mut self, id: u32, space: S, ty: u32) {
        self.pointer(id + 1, space, ty);
        self.op(Variable, &[id + 1, id, space as u32]);
    }
    fn payload(&mut self) {
        self.op(TypeArray, &[17, 3, 14]);
        self.op(TypeStruct, &[18, 17]);
        self.var(20, S::TaskPayloadWorkgroupEXT, 18);
        self.pointer(22, S::TaskPayloadWorkgroupEXT, 3);
    }
    fn start(&mut self) {
        self.op(Function, &[1, 90, 0, 2]);
        self.op(Label, &[91]);
    }
}

// Four lanes vote on bits of the supplied mask and compact selected local
// IDs into the payload. Record the actual subgroup lane, exclusive, inclusive
// and total counts for each invocation. Every lane reaches the same emit.
pub fn task() -> Vec<u32> {
    votes(false)
}

pub fn votes(two_dimensional: bool) -> Vec<u32> {
    let mut m = Module::new(Model::TaskEXT, &[20, 24, 26, 32]);
    m.op(
        ExecutionModeId,
        &[
            90,
            Mode::LocalSizeId as u32,
            23,
            if two_dimensional { 12 } else { 11 },
            11,
        ],
    );
    m.op(Decorate, &[23, D::SpecId as u32, 7]);
    m.bi(24, Bi::LocalInvocationIndex);
    m.bi(26, Bi::SubgroupLocalInvocationId);
    m.op(Decorate, &[28, D::ArrayStride as u32, 4]);
    m.op(Decorate, &[29, D::Block as u32]);
    m.op(MemberDecorate, &[29, 0, D::Offset as u32, 0]);
    m.op(Decorate, &[32, D::DescriptorSet as u32, 2]);
    m.op(Decorate, &[32, D::Binding as u32, 7]);
    m.types();
    m.payload();
    m.op(SpecConstant, &[3, 23, if two_dimensional { 2 } else { 4 }]);
    m.var(24, S::Input, 3);
    m.op(Variable, &[25, 26, S::Input as u32]);
    m.op(TypeRuntimeArray, &[28, 3]);
    m.op(TypeStruct, &[29, 28]);
    m.var(32, S::StorageBuffer, 29);
    m.pointer(34, S::StorageBuffer, 3);
    m.start();
    m.op(Load, &[3, 40, 24]);
    m.op(Load, &[3, 41, 26]);
    m.op(AccessChain, &[34, 42, 32, 10, 10]);
    m.op(Load, &[3, 43, 42]);
    m.op(ShiftLeftLogical, &[3, 44, 11, 40]);
    m.op(BitwiseAnd, &[3, 45, 43, 44]);
    m.op(INotEqual, &[5, 46, 45, 10]);
    m.op(GroupNonUniformBallot, &[7, 47, 13, 46]);
    for (id, op) in [
        (48, Group::ExclusiveScan),
        (49, Group::InclusiveScan),
        (50, Group::Reduce),
    ] {
        m.op(GroupNonUniformBallotBitCount, &[3, id, 13, op as u32, 47]);
    }
    m.op(IMul, &[3, 51, 40, 14]);
    for (k, value) in [41, 48, 49, 50].into_iter().enumerate() {
        let id = 52 + 2 * k as u32;
        m.op(IAdd, &[3, id, 51, 11 + k as u32]);
        m.op(AccessChain, &[34, id + 1, 32, 10, id]);
        m.op(Store, &[id + 1, value]);
    }
    m.op(SelectionMerge, &[62, 0]);
    m.op(BranchConditional, &[46, 60, 62]);
    m.op(Label, &[60]);
    m.op(AccessChain, &[22, 61, 20, 10, 48]);
    m.op(Store, &[61, 40]);
    m.op(Branch, &[62]);
    m.op(Label, &[62]);
    // Only the first invocation's arguments determine the group dimensions.
    m.op(IEqual, &[5, 63, 40, 10]);
    m.op(Select, &[3, 64, 63, 50, 10]);
    m.op(EmitMeshTasksEXT, &[64, 11, 11, 20]);
    m.op(FunctionEnd, &[]);
    m.0
}

// Each child reads its compacted local ID and produces two points. Each
// invocation writes one complete vertex and one primitive. Their indices
// are reversed, so primitive colors appear at the opposite lane's Y.
pub fn mesh() -> Vec<u32> {
    let mut m = Module::new(Model::MeshEXT, &[20, 24, 26, 32, 34, 36, 38, 40]);
    m.mode(Mode::LocalSize, &[2, 1, 1]);
    m.mode(Mode::OutputVertices, &[2]);
    m.mode(Mode::OutputPrimitivesEXT, &[2]);
    m.mode(Mode::OutputPoints, &[]);
    m.bi(24, Bi::LocalInvocationIndex);
    m.bi(26, Bi::WorkgroupId);
    m.bi(32, Bi::Position);
    m.bi(34, Bi::PointSize);
    m.bi(36, Bi::PrimitivePointIndicesEXT);
    m.op(Decorate, &[38, D::Location as u32, 5]);
    m.op(Decorate, &[38, D::Flat as u32]);
    m.op(Decorate, &[38, D::PerPrimitiveEXT as u32]);
    m.bi(40, Bi::CullPrimitiveEXT);
    m.op(Decorate, &[40, D::PerPrimitiveEXT as u32]);
    m.op(Decorate, &[46, D::SpecId as u32, 13]);
    m.types();
    m.payload();
    m.var(24, S::Input, 3);
    m.var(26, S::Input, 6);
    for (id, ty) in [(28, 8), (29, 4), (30, 3), (31, 5)] {
        m.op(TypeArray, &[id, ty, 12]);
    }
    m.var(32, S::Output, 28);
    m.var(34, S::Output, 29);
    m.var(36, S::Output, 30);
    m.op(Variable, &[37, 38, S::Output as u32]);
    m.var(40, S::Output, 31);
    for (id, ty) in [(42, 8), (43, 4), (44, 3), (45, 5)] {
        m.pointer(id, S::Output, ty);
    }
    m.op(SpecConstant, &[3, 46, 2]);
    for (id, v) in [(47, 0.5f32), (48, -0.75), (49, -0.5), (50, 8.)] {
        m.op(Constant, &[4, id, v.to_bits()]);
    }
    m.start();
    m.op(Load, &[3, 51, 24]);
    m.op(Load, &[6, 52, 26]);
    m.op(CompositeExtract, &[3, 53, 52, 0]);
    m.op(AccessChain, &[22, 54, 20, 10, 53]);
    m.op(Load, &[3, 55, 54]);
    m.op(IEqual, &[5, 56, 51, 10]);
    m.op(Select, &[3, 57, 56, 12, 11]);
    m.op(SetMeshOutputsEXT, &[57, 57]);
    m.op(ConvertUToF, &[4, 58, 55]);
    m.op(FMul, &[4, 59, 58, 47]);
    m.op(FAdd, &[4, 60, 59, 48]);
    m.op(ConvertUToF, &[4, 61, 51]);
    m.op(FAdd, &[4, 62, 61, 49]);
    m.op(CompositeConstruct, &[8, 63, 60, 62, 15, 16]);
    m.op(ISub, &[3, 64, 11, 51]);
    m.op(IMul, &[3, 65, 51, 14]);
    m.op(IAdd, &[3, 66, 55, 65]);
    m.op(IEqual, &[5, 67, 51, 46]);
    for (j, (ptr, var, value)) in [
        (42, 32, 63),
        (43, 34, 50),
        (44, 36, 64),
        (44, 38, 66),
        (45, 40, 67),
    ]
    .into_iter()
    .enumerate()
    {
        let id = 70 + j as u32;
        m.op(AccessChain, &[ptr, id, var, 51]);
        m.op(Store, &[id, value]);
    }
    m.op(Return, &[]);
    m.op(FunctionEnd, &[]);
    m.0
}

pub fn fragment() -> Vec<u32> {
    let mut m = Module::new(Model::Fragment, &[20, 22]);
    m.mode(Mode::OriginUpperLeft, &[]);
    m.op(Decorate, &[20, D::Location as u32, 5]);
    m.op(Decorate, &[20, D::Flat as u32]);
    m.op(Decorate, &[20, D::PerPrimitiveEXT as u32]);
    m.op(Decorate, &[22, D::Location as u32, 0]);
    m.op(Decorate, &[24, D::SpecId as u32, 17]);
    m.op(Decorate, &[29, D::SpecId as u32, 18]);
    m.types();
    m.var(20, S::Input, 3);
    m.var(22, S::Output, 8);
    m.op(SpecConstant, &[4, 24, 0.125f32.to_bits()]);
    m.op(SpecConstantTrue, &[5, 29]);
    m.start();
    m.op(Load, &[3, 25, 20]);
    m.op(ConvertUToF, &[4, 26, 25]);
    m.op(FMul, &[4, 27, 26, 24]);
    m.op(Select, &[4, 30, 29, 16, 15]);
    m.op(CompositeConstruct, &[8, 28, 27, 15, 30, 16]);
    m.op(Store, &[22, 28]);
    m.op(Return, &[]);
    m.op(FunctionEnd, &[]);
    m.0
}

// Payload-free 2D object stage. Only lane 1 counts the previously saved
// ballot, then hands its result to lane 0 through ordinary shared memory.
// A fresh vote inside the branch would lose one of the two selected lanes.
pub fn dispatch() -> Vec<u32> {
    let mut m = Module::new(Model::TaskEXT, &[20, 24]);
    m.mode(Mode::LocalSize, &[2, 2, 1]);
    m.bi(24, Bi::LocalInvocationIndex);
    m.types();
    m.op(TypeArray, &[17, 3, 14]);
    m.var(20, S::Workgroup, 17);
    m.pointer(22, S::Workgroup, 3);
    m.var(24, S::Input, 3);
    m.op(Constant, &[3, 27, 0x108]); // AcquireRelease | WorkgroupMemory
    m.start();
    m.op(Load, &[3, 30, 24]);
    m.op(BitwiseAnd, &[3, 31, 30, 11]);
    m.op(INotEqual, &[5, 32, 31, 10]);
    m.op(GroupNonUniformBallot, &[7, 33, 13, 32]);
    m.op(IEqual, &[5, 34, 30, 11]);
    m.op(SelectionMerge, &[44, 0]);
    m.op(BranchConditional, &[34, 35, 44]);
    m.op(Label, &[35]);
    for (id, op) in [
        (36, Group::ExclusiveScan),
        (37, Group::InclusiveScan),
        (38, Group::Reduce),
    ] {
        m.op(GroupNonUniformBallotBitCount, &[3, id, 13, op as u32, 33]);
    }
    m.op(ISub, &[3, 39, 37, 36]);
    m.op(IMul, &[3, 40, 39, 38]);
    m.op(AccessChain, &[22, 41, 20, 30]);
    m.op(Store, &[41, 40]);
    m.op(Branch, &[44]);
    m.op(Label, &[44]);
    m.op(ControlBarrier, &[12, 12, 27]);
    m.op(AccessChain, &[22, 45, 20, 11]);
    m.op(Load, &[3, 46, 45]);
    m.op(BitwiseAnd, &[3, 47, 46, 13]);
    m.op(EmitMeshTasksEXT, &[47, 12, 12]);
    m.op(FunctionEnd, &[]);
    m.0
}

// Each root publishes its flattened index in a scalar payload. A one-group
// child grid must start at the origin again for every parent.
pub fn parents() -> Vec<u32> {
    let mut m = Module::new(Model::TaskEXT, &[20, 26, 80]);
    m.mode(Mode::LocalSize, &[1, 1, 1]);
    m.bi(20, Bi::NumWorkgroups);
    m.bi(26, Bi::WorkgroupId);
    m.types();
    m.var(20, S::Input, 6);
    m.op(Variable, &[21, 26, S::Input as u32]);
    m.var(80, S::TaskPayloadWorkgroupEXT, 3);
    m.start();
    flatten(&mut m);
    m.op(Store, &[80, 63]);
    m.op(EmitMeshTasksEXT, &[11, 11, 11, 80]);
    m.op(FunctionEnd, &[]);
    m.0
}

fn flatten(m: &mut Module) {
    m.op(Load, &[6, 52, 26]);
    m.op(Load, &[6, 53, 20]);
    for (id, var, k) in [
        (54, 52, 0),
        (55, 52, 1),
        (56, 52, 2),
        (57, 53, 0),
        (58, 53, 1),
        (59, 53, 2),
    ] {
        m.op(CompositeExtract, &[3, id, var, k]);
    }
    m.op(IMul, &[3, 60, 56, 58]);
    m.op(IAdd, &[3, 61, 60, 55]);
    m.op(IMul, &[3, 62, 61, 57]);
    m.op(IAdd, &[3, 63, 62, 54]);
}

// Flatten a real 3D child grid using its reported dimensions. Every group
// writes two indexed, overlapping points and distinct storage words. The
// final color tests primitive order independently of the storage side effect.
pub fn grid(parent: bool) -> Vec<u32> {
    let mut interface = vec![20, 24, 26, 32, 34, 36, 38, 46];
    if parent {
        interface.push(80);
    }
    let mut m = Module::new(Model::MeshEXT, &interface);
    m.mode(Mode::LocalSize, &[2, 1, 1]);
    m.mode(Mode::OutputVertices, &[2]);
    m.mode(Mode::OutputPrimitivesEXT, &[2]);
    m.mode(Mode::OutputPoints, &[]);
    m.bi(20, Bi::NumWorkgroups);
    m.bi(24, Bi::LocalInvocationIndex);
    m.bi(26, Bi::WorkgroupId);
    m.bi(32, Bi::Position);
    m.bi(34, Bi::PointSize);
    m.bi(36, Bi::PrimitivePointIndicesEXT);
    m.op(Decorate, &[38, D::Location as u32, 5]);
    m.op(Decorate, &[38, D::Flat as u32]);
    m.op(Decorate, &[38, D::PerPrimitiveEXT as u32]);
    m.op(Decorate, &[40, D::ArrayStride as u32, 4]);
    m.op(Decorate, &[41, D::Block as u32]);
    m.op(MemberDecorate, &[41, 0, D::Offset as u32, 0]);
    m.op(Decorate, &[46, D::DescriptorSet as u32, 1]);
    m.op(Decorate, &[46, D::Binding as u32, 9]);
    m.types();
    m.var(20, S::Input, 6);
    m.var(24, S::Input, 3);
    m.op(Variable, &[21, 26, S::Input as u32]);
    for (id, ty) in [(28, 8), (29, 4), (30, 3)] {
        m.op(TypeArray, &[id, ty, 12]);
    }
    m.var(32, S::Output, 28);
    m.var(34, S::Output, 29);
    m.var(36, S::Output, 30);
    m.op(Variable, &[37, 38, S::Output as u32]);
    m.op(TypeRuntimeArray, &[40, 3]);
    m.op(TypeStruct, &[41, 40]);
    for (id, ty) in [(42, 8), (43, 4), (44, 3)] {
        m.pointer(id, S::Output, ty);
    }
    m.var(46, S::StorageBuffer, 41);
    m.pointer(48, S::StorageBuffer, 3);
    m.op(ConstantComposite, &[8, 49, 15, 15, 15, 16]);
    m.op(Constant, &[4, 50, 8f32.to_bits()]);
    if parent {
        m.var(80, S::TaskPayloadWorkgroupEXT, 3);
    }
    m.start();
    m.op(Load, &[3, 51, 24]);
    flatten(&mut m);
    let group = if parent {
        m.op(Load, &[3, 82, 80]);
        m.op(IAdd, &[3, 83, 63, 82]);
        83
    } else {
        63
    };
    m.op(IAdd, &[3, 64, group, 51]);
    m.op(IMul, &[3, 65, group, 12]);
    m.op(IAdd, &[3, 66, 65, 51]);
    m.op(AccessChain, &[48, 67, 46, 10, 66]);
    m.op(IAdd, &[3, 68, 64, 59]);
    m.op(ArrayLength, &[3, 75, 46, 0]);
    m.op(IAdd, &[3, 76, 68, 75]);
    m.op(Store, &[67, 76]);
    m.op(SetMeshOutputsEXT, &[12, 12]);
    for (j, (ptr, var, value)) in [(42, 32, 49), (43, 34, 50), (44, 36, 51), (44, 38, 64)]
        .into_iter()
        .enumerate()
    {
        let id = 70 + j as u32;
        m.op(AccessChain, &[ptr, id, var, 51]);
        m.op(Store, &[id, value]);
    }
    m.op(Return, &[]);
    m.op(FunctionEnd, &[]);
    m.0
}
