//! LLVM RMW/cmpxchg on TGSM and DXIL interlocked UAV operations.
//! Keep the original order through verification. An HLSL interlocked
//! operation has atomicity but does not itself request a memory fence.
use super::super::{
    bindings::{Plan, ResourceAccess, ResourceKind as Kind},
    emit::{buffer, value},
    invalid,
    ir::*,
    unsupported, Result,
};
use crate::DescriptorRangeType as Class;
use std::fmt::Write;

pub(in super::super) mod texture;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Operation {
    Add,
    And,
    Or,
    Xor,
    Min,
    Max,
    UMin,
    UMax,
    Exchange,
    CompareExchange,
}

impl Operation {
    fn matches_signedness(self, signed: bool) -> bool {
        match self {
            Self::Min | Self::Max => signed,
            Self::UMin | Self::UMax => !signed,
            _ => true,
        }
    }

    // LLVM bitcode and dx.op use different numbers, even for signed min/max.
    pub(in super::super) fn llvm(code: u32) -> Result<Self> {
        Ok(match code {
            0 => Self::Exchange,
            1 => Self::Add,
            3 => Self::And,
            5 => Self::Or,
            6 => Self::Xor,
            7 => Self::Max,
            8 => Self::Min,
            9 => Self::UMax,
            10 => Self::UMin,
            _ => return Err(unsupported(format!("LLVM atomicrmw operation {code}"))),
        })
    }

    fn dxil(code: u32) -> Result<Self> {
        Ok(match code {
            0 => Self::Add,
            1 => Self::And,
            2 => Self::Or,
            3 => Self::Xor,
            4 => Self::Min,
            5 => Self::Max,
            6 => Self::UMin,
            7 => Self::UMax,
            8 => Self::Exchange,
            _ => return Err(invalid(format!("DXIL atomic operation {code}"))),
        })
    }

    fn function(self) -> &'static str {
        match self {
            Self::Add => "fetch_add",
            Self::And => "fetch_and",
            Self::Or => "fetch_or",
            Self::Xor => "fetch_xor",
            Self::Min | Self::UMin => "fetch_min",
            Self::Max | Self::UMax => "fetch_max",
            Self::Exchange => "exchange",
            Self::CompareExchange => unreachable!("strong CAS uses a retry loop"),
        }
    }

    /// The surrounding scope supplies a checked atomic_uint* named cell.
    /// A strong compare-exchange retries only spurious failures. A real
    /// mismatch returns the observed bits, even if they later change again.
    pub(in crate::native_dxil) fn word(
        self,
        s: &mut String,
        dest: Option<Id>,
        new: &str,
        compare: Option<&str>,
        pair: bool,
    ) {
        match self {
            Self::CompareExchange => {
                let expected = compare.unwrap();
                writeln!(s, "    uint old = {expected};\n    bool ok;").unwrap();
                writeln!(s, "    do {{\n      ok = atomic_compare_exchange_weak_explicit(cell, &old, {new}, memory_order_relaxed, memory_order_relaxed);\n    }} while (!ok && old == {expected});").unwrap();
                if let Some(id) = dest {
                    let value = if pair { "uint2(old, uint(ok))" } else { "old" };
                    writeln!(s, "    v{id} = {value};").unwrap();
                }
            }
            Self::Min | Self::Max => {
                // Do not alias atomic_uint with atomic_int. Recompute the
                // candidate after each failed attempt. Even a no-change
                // min/max is a read-modify-write in modification order.
                let f = if self == Self::Min { "min" } else { "max" };
                s.push_str("    uint old = atomic_load_explicit(cell, memory_order_relaxed);\n    uint next;\n    do {\n");
                writeln!(
                    s,
                    "      next = as_type<uint>({f}(as_type<int>(old), as_type<int>({new})));"
                )
                .unwrap();
                s.push_str("    } while (!atomic_compare_exchange_weak_explicit(cell, &old, next, memory_order_relaxed, memory_order_relaxed));\n");
                if let Some(id) = dest {
                    writeln!(s, "    v{id} = old;").unwrap();
                }
            }
            op => {
                let f = op.function();
                s.push_str("    ");
                if let Some(id) = dest {
                    write!(s, "v{id} = ").unwrap();
                }
                writeln!(s, "atomic_{f}_explicit(cell, {new}, memory_order_relaxed);").unwrap();
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Order {
    Monotonic,
    Acquire,
    Release,
    AcqRel,
    SeqCst,
}

impl Order {
    pub(in super::super) fn llvm(code: u32) -> Result<Self> {
        Ok(match code {
            2 => Self::Monotonic,
            3 => Self::Acquire,
            4 => Self::Release,
            5 => Self::AcqRel,
            6 => Self::SeqCst,
            _ => return Err(invalid(format!("LLVM RMW ordering {code}"))),
        })
    }
}

#[derive(Debug)]
pub(in super::super) struct Shared {
    pub op: Operation,
    pub order: Order,
    pub failure: Option<Order>,
}

impl Shared {
    pub(super) fn check(&self, ir: &Shader, i: &Inst, ty: Ty) -> Result<()> {
        let compare = self.op == Operation::CompareExchange;
        if i.args.len() != if compare { 3 } else { 2 }
            || ty != if compare { Ty::CompareExchange } else { UINT }
            || super::pointer(ir.ty(i.args[0])?)? != (super::SHARED, Some(Scalar::U32))
        {
            return Err(invalid("LLVM shared atomic pointer, arity or result"));
        }
        for &id in &i.args[1..] {
            if ir.ty(id)? != UINT {
                return Err(invalid("LLVM shared atomic requires i32 operands"));
            }
        }
        let valid = match self.failure {
            None => !compare,
            Some(Order::Monotonic) => compare,
            Some(Order::Acquire) => {
                compare && matches!(self.order, Order::Acquire | Order::AcqRel | Order::SeqCst)
            }
            Some(Order::SeqCst) => compare && self.order == Order::SeqCst,
            Some(Order::Release | Order::AcqRel) => false,
        };
        if !valid {
            return Err(invalid("invalid cmpxchg failure ordering"));
        }
        Ok(())
    }

    pub(super) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        i: &Inst,
        dest: Option<Id>,
        cell: &str,
        valid: &str,
        compat: bool,
    ) -> Result<()> {
        // MSL 4.0 only permits relaxed RMW. Under strict mode, sandwich ordered
        // updates between SC fences covering all address spaces the group can
        // touch. Under compat mode, honor HLSL Interlocked* semantics (atomicity
        // without an implicit memory fence; explicit barriers remain intact).
        const FENCE: &str = "    atomic_thread_fence(mem_flags::mem_threadgroup | mem_flags::mem_device | mem_flags::mem_texture, memory_order_seq_cst, thread_scope_threadgroup);\n";
        let compare = if self.op == Operation::CompareExchange {
            Some(value(ir, i.args[1])?)
        } else {
            None
        };
        let new = value(ir, *i.args.last().unwrap())?;
        if let Some(id) = dest {
            let zero = if compare.is_some() { "uint2(0u)" } else { "0u" };
            writeln!(s, "  v{id} = {zero};").unwrap();
        }
        writeln!(
            s,
            "  if ({valid}) {{\n    threadgroup atomic_uint* cell = &{cell};"
        )
        .unwrap();
        if !compat && matches!(self.order, Order::Release | Order::AcqRel | Order::SeqCst) {
            s.push_str(FENCE);
        }
        self.op
            .word(s, dest, &new, compare.as_deref(), compare.is_some());
        if !compat && matches!(self.order, Order::Acquire | Order::AcqRel | Order::SeqCst) {
            s.push_str(FENCE);
        }
        s.push_str("  }\n");
        Ok(())
    }
}

// Also use relaxed word accesses for ordinary reads/writes that may alias a
// buffer RMW. Two root arguments, table entries or views can name the same
// bytes. Keep the descriptor layout and the original view bounds in both paths.
pub(in super::super) const HELPERS: &str = r#"
inline uint pf_atomic_load(device uint* p, ulong size, ulong offset) {
    if (p == nullptr || offset + 4ul > size) return 0u;
    return atomic_load_explicit(reinterpret_cast<device atomic_uint*>(p) + (offset >> 2), memory_order_relaxed);
}
inline void pf_atomic_store(device uint* p, ulong size, ulong offset, uint bits) {
    if (p != nullptr && offset + 4ul <= size)
        atomic_store_explicit(reinterpret_cast<device atomic_uint*>(p) + (offset >> 2), bits, memory_order_relaxed);
}
"#;

pub(in super::super) fn may_alias(stage: &[ResourceAccess], r: &ResourceAccess) -> bool {
    may_alias_for(stage, r, false)
}

pub(in super::super) fn may_alias_for(
    stage: &[ResourceAccess],
    r: &ResourceAccess,
    compat: bool,
) -> bool {
    let buffer = |k| {
        matches!(
            k,
            Kind::Raw | Kind::Structured { .. } | Kind::TypedBuffer { component: 4 | 5 }
        )
    };
    // Device-coherent pointers always use words. Submission excludes
    // overlap with the ordinary path, so a coherent handle alone need
    // not force every unrelated access through relaxed atomics.
    // Under compat mode (matching MSC), non-coherent buffer accesses follow
    // normal HLSL/D3D12 data-race freedom instead of routing every buffer
    // load/store in the shader through scalar device atomics.
    buffer(r.kind)
        && (r.globally_coherent
            || (!compat
                && stage
                    .iter()
                    .any(|a| a.atomic && !a.globally_coherent && buffer(a.kind))))
}

pub(in crate::native_dxil) struct Interlocked {
    pub op: Operation,
    pub coordinates: [Id; 3],
    pub compare: Option<Id>,
    pub new: Id,
}

impl Interlocked {
    pub(in crate::native_dxil) fn decode(ir: &Shader, i: &Inst, opcode: u32) -> Result<Self> {
        let a = &i.args;
        Ok(if opcode == 78 {
            Self {
                op: Operation::dxil(ir.uint(a[1])?)?,
                coordinates: [a[2], a[3], a[4]],
                compare: None,
                new: a[5],
            }
        } else {
            Self {
                op: Operation::CompareExchange,
                coordinates: [a[1], a[2], a[3]],
                compare: Some(a[4]),
                new: a[5],
            }
        })
    }
}

pub(in super::super) fn verify(
    ir: &Shader,
    plan: &mut Plan,
    i: &Inst,
    opcode: u32,
    ty: Ty,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    if ty == Ty::Scalar(Scalar::U64) {
        return Err(unsupported("64-bit UAV atomic"));
    }
    let name = if opcode == 78 {
        "atomicBinOp.i32"
    } else {
        "atomicCompareExchange.i32"
    };
    signature(name, UINT, &[Ty::Handle, UINT, UINT, UINT, UINT, UINT])?;
    let n = *plan
        .handles
        .get(&i.args[0])
        .ok_or_else(|| invalid("unresolved atomic handle"))?;
    let r = &mut plan.access[n];
    if r.class != Class::Uav {
        return Err(invalid("interlocked operation requires a UAV"));
    }
    let a = Interlocked::decode(ir, i, opcode)?;
    let count = match r.kind {
        Kind::Raw => 1,
        Kind::TypedBuffer { component } if matches!(component, 4 | 5) => {
            if !a.op.matches_signedness(component == 4) {
                return Err(unsupported(
                    "atomic min/max signedness differs from typed buffer view",
                ));
            }
            1
        }
        Kind::Structured { stride } if stride >= 4 && stride % 4 == 0 => 2,
        k if k.texture_component().is_some() => texture::check(r, a.op)?,
        kind => return Err(unsupported(format!("atomic UAV view {kind:?}"))),
    };
    for &id in &a.coordinates[..count] {
        ir.defined(id)?;
    }
    if a.coordinates[count..].iter().any(|&id| !ir.undef(id)) {
        return Err(invalid("unused atomic coordinates must be undef"));
    }
    ir.defined(a.new)?;
    if let Some(id) = a.compare {
        ir.defined(id)?;
    }
    let byte = a.coordinates[count - 1];
    if matches!(r.kind, Kind::Raw | Kind::Structured { .. })
        && matches!(ir.value(byte)?.data, Data::Bits(_) | Data::Zero)
    {
        let offset = ir.uint(byte)?;
        if offset % 4 != 0 || matches!(r.kind, Kind::Structured { stride } if offset > stride - 4) {
            return Err(unsupported(format!(
                "unaligned or out-of-element atomic byte offset {offset}"
            )));
        }
    }
    r.read = true;
    r.write = true;
    r.atomic = true;
    Ok(())
}

pub(in super::super) fn emit(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    opcode: u32,
    r: &ResourceAccess,
    dest: Option<Id>,
) -> Result<()> {
    let a = Interlocked::decode(ir, i, opcode)?;
    // DXIL interlocked operations only require atomicity. On coherent
    // UAVs choose a stronger legal ordering. Release before the relaxed
    // RMW and acquire after it (including a failed CAS) at its actual
    // program point, even on divergent paths and loop backedges. This
    // orders a chain of tickets on the same word, never waits for peers,
    // and cannot publish another lane's unsynchronized stores. See UAV.md.
    if r.globally_coherent {
        s.push_str(super::barrier::DEVICE_FENCE);
    }
    if r.kind.texture_component().is_some() {
        texture::emit(s, ir, r, &a, dest)?;
    } else {
        emit_buffer(s, ir, i, r, &a, dest)?;
    }
    if r.globally_coherent {
        s.push_str(super::barrier::DEVICE_FENCE);
    }
    Ok(())
}

fn emit_buffer(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    r: &ResourceAccess,
    a: &Interlocked,
    dest: Option<Id>,
) -> Result<()> {
    let index = value(ir, a.coordinates[0])?;
    let compare = a.compare.map(|v| value(ir, v)).transpose()?;
    let new = value(ir, a.new)?;
    writeln!(s, "  {{ // {} interlocked", i.loc).unwrap();
    if let Some(id) = dest {
        writeln!(s, "    v{id} = 0u;").unwrap();
    }
    buffer(s, r)?;
    match r.kind {
        Kind::Raw => writeln!(s, "    ulong offset = ulong({index});").unwrap(),
        Kind::TypedBuffer { component } => {
            super::super::typed_buffer::atomic::offset(s, component, &index)?;
        }
        Kind::Structured { stride } => {
            let field = value(ir, a.coordinates[1])?;
            writeln!(
                s,
                "    ulong offset = ulong({index}) * {stride}ul + ulong({field});"
            )
            .unwrap();
            writeln!(s, "    if ({field} > {}u) size = 0ul;", stride - 4).unwrap();
        }
        _ => return Err(unsupported("atomic UAV view")),
    }
    let q = if r.globally_coherent {
        "coherent(device) "
    } else {
        ""
    };
    writeln!(s, "    if (p != nullptr && (offset & 3ul) == 0ul && offset + 4ul <= size) {{\n    {q}device atomic_uint* cell = reinterpret_cast<{q}device atomic_uint*>(p) + (offset >> 2);").unwrap();
    a.op.word(s, dest, &new, compare.as_deref(), false);
    s.push_str("    }\n  }\n");
    Ok(())
}
