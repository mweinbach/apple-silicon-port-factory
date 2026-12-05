use super::{unsupported, Error, Map, Op, Sc, Tensor, Types, D, MAX_ID_BOUND};

const STORAGE: u32 = Sc::StorageBuffer as u32;

pub(super) fn instruction(dst: &mut Vec<u32>, op: Op, args: &[u32]) {
    dst.push(((args.len() as u32 + 1) << 16) | op as u32);
    dst.extend_from_slice(args);
}

pub(super) struct Access {
    pub var: u32,
    pub tensor: Tensor,
    pub coords: u32,
    pub coord_ty: u32,
    pub signed: bool,
    pub ty: u32,
    pub result: u32,
    pub lanes: Option<u32>,
    pub object: Option<u32>,
    pub replacement: Option<u32>,
}

#[derive(Default)]
pub(super) struct Builder {
    next: u32,
    uint: u32,
    boolean: u32,
    void: u32,
    types: Map<(Op, Vec<u32>), u32>,
    literals: Map<(u32, u32), u32>,
    pub globals: Map<u32, u32>,
    helpers: Map<(u32, bool), u32>,
    annotations: Vec<u32>,
    decl: Vec<u32>,
    functions: Vec<u32>,
    pub body: Vec<u32>,
}

impl Builder {
    pub fn new(bound: u32, t: &Types) -> Result<Self, Error> {
        let mut b = Self {
            next: bound,
            types: t.signatures.clone(),
            ..Self::default()
        };
        b.uint = t.uint.unwrap_or_else(|| b.ty(Op::TypeInt, &[32, 0]));
        b.boolean = t.boolean.unwrap_or_else(|| b.ty(Op::TypeBool, &[]));
        b.void = t.void.ok_or_else(|| super::invalid("missing void type"))?;
        Ok(b)
    }

    fn id(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        id
    }

    // Each bounded expansion checks the new bound before starting another.
    fn check_bound(&self) -> Result<(), Error> {
        if self.next > MAX_ID_BOUND {
            return Err(unsupported("tensor lowering exhausted SPIR-V IDs"));
        }
        Ok(())
    }

    fn ty(&mut self, op: Op, args: &[u32]) -> u32 {
        let key = (op, args.to_vec());
        if let Some(&id) = self.types.get(&key) {
            return id;
        }
        let id = self.id();
        instruction(&mut self.decl, op, &[&[id], args].concat());
        self.types.insert(key, id);
        id
    }

    fn literal(&mut self, ty: u32, value: u32) -> u32 {
        if let Some(&id) = self.literals.get(&(ty, value)) {
            return id;
        }
        let id = self.id();
        instruction(&mut self.decl, Op::Constant, &[ty, id, value]);
        self.literals.insert((ty, value), id);
        id
    }

    fn expr(&mut self, op: Op, ty: u32, args: &[u32]) -> u32 {
        let id = self.id();
        instruction(&mut self.body, op, &[&[ty, id], args].concat());
        id
    }

    pub fn descriptor(
        &mut self,
        original: u32,
        t: Tensor,
        set: u32,
        binding: u32,
        readonly: bool,
    ) -> Result<(), Error> {
        let array = self.id();
        instruction(&mut self.decl, Op::TypeRuntimeArray, &[array, t.element]);
        instruction(
            &mut self.annotations,
            Op::Decorate,
            &[array, D::ArrayStride as u32, 4],
        );
        let block = self.id();
        let mut members = vec![block];
        members.extend(std::iter::repeat_n(self.uint, (2 * t.rank) as usize));
        members.push(array);
        instruction(&mut self.decl, Op::TypeStruct, &members);
        instruction(
            &mut self.annotations,
            Op::Decorate,
            &[block, D::Block as u32],
        );
        for i in 0..=2 * t.rank {
            instruction(
                &mut self.annotations,
                Op::MemberDecorate,
                &[block, i, D::Offset as u32, i * 4],
            );
        }
        let ptr = self.ty(Op::TypePointer, &[STORAGE, block]);
        let var = self.id();
        self.globals.insert(original, var);
        instruction(&mut self.decl, Op::Variable, &[ptr, var, STORAGE]);
        instruction(
            &mut self.annotations,
            Op::Decorate,
            &[var, D::DescriptorSet as u32, set],
        );
        instruction(
            &mut self.annotations,
            Op::Decorate,
            &[var, D::Binding as u32, binding],
        );
        // Even a write-only source needs to read the immutable header.
        if readonly {
            instruction(
                &mut self.annotations,
                Op::Decorate,
                &[var, D::NonWritable as u32],
            );
        }
        self.check_bound()
    }

    fn header(&mut self, var: u32, member: u32) -> u32 {
        let ty = self.ty(Op::TypePointer, &[STORAGE, self.uint]);
        let index = self.literal(self.uint, member);
        let ptr = self.expr(Op::AccessChain, ty, &[self.globals[&var], index]);
        self.expr(Op::Load, self.uint, &[ptr])
    }

    pub fn query(&mut self, var: u32, axis: u32, ty: u32, id: u32) -> Result<(), Error> {
        let n = self.header(var, axis);
        let op = if ty == self.uint {
            Op::CopyObject
        } else {
            Op::Bitcast
        };
        instruction(&mut self.body, op, &[ty, id, n]);
        self.check_bound()
    }

    // One function per variable and direction. Branch before forming the
    // payload pointer, independently of the caller's Naga bounds policy.
    fn helper(&mut self, var: u32, t: Tensor, write: bool) -> u32 {
        if let Some(&f) = self.helpers.get(&(var, write)) {
            return f;
        }
        let el = t.element;
        let ret = if write { self.void } else { el };
        let signature = self.ty(Op::TypeFunction, &[ret, self.boolean, self.uint, el]);
        let pointer = self.ty(Op::TypePointer, &[STORAGE, el]);
        let payload = self.literal(self.uint, 2 * t.rank);
        let [f, valid, index, value, entry, yes, end, addr, read] =
            std::array::from_fn(|_| self.id());
        self.helpers.insert((var, write), f);
        let mut emit = |op, a: &[u32]| instruction(&mut self.functions, op, a);
        emit(Op::Function, &[ret, f, 0, signature]);
        emit(Op::FunctionParameter, &[self.boolean, valid]);
        emit(Op::FunctionParameter, &[self.uint, index]);
        emit(Op::FunctionParameter, &[el, value]);
        emit(Op::Label, &[entry]);
        emit(Op::SelectionMerge, &[end, 0]);
        emit(Op::BranchConditional, &[valid, yes, end]);
        emit(Op::Label, &[yes]);
        emit(
            Op::AccessChain,
            &[pointer, addr, self.globals[&var], payload, index],
        );
        if write {
            emit(Op::Store, &[addr, value]);
            emit(Op::Branch, &[end]);
            emit(Op::Label, &[end]);
            emit(Op::Return, &[]);
        } else {
            emit(Op::Load, &[el, read, addr]);
            emit(Op::ReturnValue, &[read]);
            emit(Op::Label, &[end]);
            emit(Op::ReturnValue, &[value]);
        }
        emit(Op::FunctionEnd, &[]);
        f
    }

    pub fn access(&mut self, a: Access) -> Result<(), Error> {
        let n = a.lanes.unwrap_or(1);
        if n > 256 {
            return Err(unsupported("tensor access exceeds 256 elements"));
        }
        let f = self.helper(a.var, a.tensor, a.object.is_some());
        let rank = a.tensor.rank;
        let el = a.tensor.element;
        let mut offset = self.literal(self.uint, 0);
        let mut valid = None;
        for axis in 0..rank {
            let mut coord = self.expr(Op::CompositeExtract, a.coord_ty, &[a.coords, axis]);
            if a.signed {
                coord = self.expr(Op::Bitcast, self.uint, &[coord]);
            }
            let dim = self.header(a.var, axis);
            let stride = self.header(a.var, rank + axis);
            if axis + 1 == rank {
                let mut result = vec![a.ty, a.result];
                for lane in 0..n {
                    let step = self.literal(self.uint, lane);
                    // Unsigned coordinates cannot wrap into range. A negative
                    // signed start CAN reach zero along the innermost axis.
                    // All valid dimensions fit i32 by the checked byte limit.
                    let x = self.expr(Op::IAdd, self.uint, &[coord, step]);
                    let mut ok = self.expr(Op::ULessThan, self.boolean, &[x, dim]);
                    if !a.signed && lane != 0 {
                        let nowrap = self.expr(Op::UGreaterThanEqual, self.boolean, &[x, coord]);
                        ok = self.expr(Op::LogicalAnd, self.boolean, &[ok, nowrap]);
                    }
                    if let Some(outer) = valid {
                        ok = self.expr(Op::LogicalAnd, self.boolean, &[ok, outer]);
                    }
                    let part = self.expr(Op::IMul, self.uint, &[x, stride]);
                    let index = self.expr(Op::IAdd, self.uint, &[offset, part]);
                    let value = match a.object {
                        Some(id) if a.lanes.is_some() => {
                            self.expr(Op::CompositeExtract, el, &[id, lane])
                        }
                        Some(id) => id,
                        None => a.replacement.unwrap_or_else(|| self.literal(el, 0)),
                    };
                    let ret = if a.object.is_some() { self.void } else { el };
                    let v = self.expr(Op::FunctionCall, ret, &[f, ok, index, value]);
                    result.push(v);
                }
                if a.object.is_none() {
                    let op = if a.lanes.is_some() {
                        Op::CompositeConstruct
                    } else {
                        Op::CopyObject
                    };
                    instruction(&mut self.body, op, &result);
                }
                break;
            }
            let ok = self.expr(Op::ULessThan, self.boolean, &[coord, dim]);
            valid = Some(match valid {
                None => ok,
                Some(outer) => self.expr(Op::LogicalAnd, self.boolean, &[outer, ok]),
            });
            let part = self.expr(Op::IMul, self.uint, &[coord, stride]);
            offset = self.expr(Op::IAdd, self.uint, &[offset, part]);
        }
        self.check_bound()
    }

    pub fn finish(self, mut head: Vec<u32>, declarations: Vec<u32>) -> Vec<u32> {
        // StorageBuffer is core in 1.3. This temporary representation is
        // consumed by Naga only. Never replace the Vulkan module or its hash.
        head[1] = head[1].max(0x0001_0300);
        head[3] = self.next;
        head.extend(self.annotations);
        head.extend(declarations);
        head.extend(self.decl);
        head.extend(self.functions);
        head.extend(self.body);
        head
    }
}
