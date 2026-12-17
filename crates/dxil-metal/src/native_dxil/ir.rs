//! Stage-independent SSA. IDs start as DXIL value numbers (including constants).
//! Typed vector expansion appends new scalar IDs after the original namespace.
//! A void instruction has a source position but consumes no value number.
//! Integer values are bit patterns. Signed interpretation belongs to the op.
use super::{bindings::Resource, invalid, unsupported, Result};
use std::fmt;

pub(super) type Id = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scalar {
    Bool,
    U8,
    U32,
    U64,
    F32,
    F64,
    /// Legacy DXIL half with minimum precision and a four-byte allocation.
    /// Native 16-bit values have a different arithmetic and storage contract.
    MinFloat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ty {
    Void,
    Scalar(Scalar),
    /// Offsets in the original 32-bit address space. Aggregate layout and
    /// index types are checked before erasing the LLVM type table.
    Pointer {
        space: u32,
        scalar: Option<Scalar>,
    },
    Handle,
    Binding,
    Properties,
    /// The fifth resource-return field is a residency status, never a color.
    Resource(Scalar),
    CBuffer(Scalar),
    Dimensions,
    /// DXIL's four-word wave mask. Never a resource result or a residency mask.
    Mask,
    /// LLVM cmpxchg returns the old bits and a success predicate.
    CompareExchange,
    /// dx.op.splitDouble returns the low and high words, in that order.
    SplitDouble,
    /// An opaque declaration or metadata-only type. Cannot be executed.
    Other,
}

pub(super) const BOOL: Ty = Ty::Scalar(Scalar::Bool);
pub(super) const BYTE: Ty = Ty::Scalar(Scalar::U8);
pub(super) const UINT: Ty = Ty::Scalar(Scalar::U32);
pub(super) const ULONG: Ty = Ty::Scalar(Scalar::U64);
pub(super) const FLOAT: Ty = Ty::Scalar(Scalar::F32);
pub(super) const DOUBLE: Ty = Ty::Scalar(Scalar::F64);
pub(super) const MIN_FLOAT: Ty = Ty::Scalar(Scalar::MinFloat);

#[derive(Debug)]
pub(super) enum Data {
    Function(String),
    /// External resource symbol. Only a checked library binding may consume it.
    External(String),
    /// Typed metadata view of an external SM 6.6 handle global.
    ExternalCast(Id),
    /// Constant GEP into a library descriptor array, in elements.
    ExternalElement {
        symbol: Id,
        index: u32,
    },
    Bits(u64),
    Zero,
    Undef,
    Aggregate(Vec<Id>),
    /// LLVM CST_CODE_DATA (for example !dx.viewIdState). These are inline
    /// elements, never value IDs. Stage metadata can reference this constant.
    Packed(Vec<u64>),
    Address {
        base: Id,
        bytes: u32,
    },
    Result,
}

#[derive(Debug)]
pub(super) struct Value {
    pub ty: Ty,
    pub data: Data,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Location {
    pub block: usize,
    pub instruction: usize,
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "block {} instruction {}", self.block, self.instruction)
    }
}

/// Only present between bitcode decoding and typed lane expansion.
#[derive(Debug)]
pub(super) enum Vector {
    Extract,
    Insert,
    Shuffle,
}

#[derive(Debug)]
pub(super) enum Op {
    Vector(Vector),
    Memory(super::memory::Access),
    Binary {
        code: u32,
        flags: u32,
    },
    Cast(u32),
    Extract(u32),
    Compare {
        predicate: u32,
        flags: u32,
    },
    /// Operands in condition, true, false order.
    Select,
    /// One predecessor per operand. All copies on an edge are parallel.
    Phi(Vec<usize>),
    /// Opcode and declaration checked together against the intrinsic signature.
    Dx {
        opcode: u32,
        callee: Id,
    },
}

#[derive(Debug)]
pub(super) struct Inst {
    pub loc: Location,
    pub result: Option<Id>,
    pub op: Op,
    pub args: Vec<Id>,
}

#[derive(Debug, Clone, Default)]
pub(super) enum Exit {
    #[default]
    Return,
    Jump(usize),
    Branch {
        cond: Id,
        yes: usize,
        no: usize,
    },
    Switch {
        selector: Id,
        default: usize,
        cases: Vec<(u32, usize)>,
    },
}

impl Exit {
    pub fn targets(&self) -> Vec<usize> {
        match self {
            Self::Return => vec![],
            Self::Jump(to) => vec![*to],
            Self::Branch { yes, no, .. } => vec![*yes, *no],
            Self::Switch { default, cases, .. } => std::iter::once(*default)
                .chain(cases.iter().map(|c| c.1))
                .collect(),
        }
    }

    pub fn operand(&self) -> Option<Id> {
        match self {
            Self::Branch { cond, .. } => Some(*cond),
            Self::Switch { selector, .. } => Some(*selector),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Block {
    pub code: Vec<Inst>,
    pub exit: Exit,
}

#[derive(Debug, Default)]
pub(super) struct Shader {
    pub entry: String,
    pub wave: super::wave::Context,
    pub graphics: Option<super::graphics::Interface>,
    pub mesh: Option<super::mesh::Interface>,
    /// DXIL's DisableOptimizations flag also gates optional middle-end passes.
    pub disable_optimizations: bool,
    /// DXIL's DisableMathRefactoring / EnableStrictness flag (bit 1).
    pub disable_math_refactoring: bool,
    /// Original instruction locations tagged with `!dx.precise` metadata.
    pub precise: std::collections::BTreeSet<Location>,
    /// False unless the importer has proved compute refactoring is allowed.
    pub can_refactor_float: bool,
    /// Permission for bounded quotients and closed reductions, not general fast math.
    pub can_quantize: bool,
    pub geometry: Option<super::geometry::State>,
    pub tessellation: Option<super::tessellation::Interface>,
    pub threads: [u32; 3],
    pub resources: Vec<Resource>,
    pub globals: std::collections::BTreeMap<Id, super::memory::Global>,
    pub values: Vec<Value>,
    /// Private copies of explicit undef constants used only by the indicated
    /// PHI. Still unknown to folding, bounds, alias and convergence analysis.
    /// Fresh value IDs survive block renumbering and preserve source provenance.
    pub refined: std::collections::BTreeMap<Id, super::PhiRefinement>,
    /// The separately lowered patch function can read the hull body's
    /// output control points. Include those reads in its access checks.
    pub refined_control_points: bool,
    /// Optional edge schedule, derived only after all bindings are final.
    pub null_regions: super::emit::NullRegions,
    pub sample_joins: super::emit::SampleJoins,
    pub sample_runs: super::emit::SampleRuns,
    pub blocks: Vec<Block>,
}

impl Shader {
    pub fn value(&self, id: Id) -> Result<&Value> {
        self.values
            .get(id)
            .ok_or_else(|| invalid(format!("undefined value %{id}")))
    }

    pub fn ty(&self, id: Id) -> Result<Ty> {
        Ok(self.value(id)?.ty)
    }

    pub fn bits(&self, id: Id) -> Result<u64> {
        match self.value(id)?.data {
            Data::Zero => Ok(0),
            Data::Bits(x) => Ok(x),
            _ => Err(invalid(format!("expected constant %{id}"))),
        }
    }

    pub fn uint(&self, id: Id) -> Result<u32> {
        self.bits(id)?
            .try_into()
            .map_err(|_| invalid(format!("constant %{id} exceeds u32")))
    }

    pub fn defined(&self, id: Id) -> Result<()> {
        match self.value(id)?.data {
            Data::Undef => Err(unsupported(format!("live undef %{id}"))),
            Data::Packed(ref items) => Err(unsupported(format!(
                "live packed constant %{id} ({} elements)",
                items.len()
            ))),
            Data::Result | Data::Bits(_) | Data::Zero | Data::Address { .. } => Ok(()),
            _ => Err(invalid(format!("expected executable operand %{id}"))),
        }
    }

    pub fn undef(&self, id: Id) -> bool {
        matches!(self.values.get(id).map(|v| &v.data), Some(Data::Undef))
    }
}

impl Shader {
    pub fn dump(&self) -> String {
        use std::fmt::Write;
        let mut s = format!(
            "entry {:?} threads {:?} disable_optimizations={}\n",
            self.entry, self.threads, self.disable_optimizations
        );
        for r in &self.resources {
            writeln!(s, "resource {r:?}").unwrap();
        }
        for (id, g) in &self.globals {
            writeln!(s, "global %{id} {g:?}").unwrap();
        }
        for (id, v) in self.values.iter().enumerate() {
            if !matches!(v.data, Data::Result) {
                writeln!(s, "%{id} {:?} = {:?}", v.ty, v.data).unwrap();
            }
        }
        for (n, b) in self.blocks.iter().enumerate() {
            writeln!(s, "block {n}").unwrap();
            for i in &b.code {
                s.push_str("  ");
                if let Some(id) = i.result {
                    write!(s, "%{id} {:?} = ", self.values[id].ty).unwrap();
                }
                write!(s, "{:?}", i.op).unwrap();
                for id in &i.args {
                    write!(s, " %{id}").unwrap();
                }
                writeln!(s, "  // {}", i.loc).unwrap();
            }
            writeln!(s, "  {:?}", b.exit).unwrap();
        }
        s
    }
}
