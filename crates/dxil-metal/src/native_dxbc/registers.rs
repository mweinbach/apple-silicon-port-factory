//! Register-file bodies for linked vertex and geometry lowering. The caller
//! owns the Metal entry, stage interfaces, primitive assembly and reflection.
//! A decoded GS body alone is insufficient for a standalone Metal pipeline.
mod writes;
pub(super) use writes::check as check_writes;
pub use super::tess::{PhaseKind, Tessellation};

use super::Error::{Invalid, Unsupported};
use super::{
    emit, ir,
    operand::{Reader, Reg, Select},
    Binding, Error, SignatureElement,
};
use crate::{CompileRequest, ShaderStage};

/// D3D primitive and topology numbers from the declarations. Stream zero
/// and statically indexed primitive inputs are accepted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Geometry {
    pub input_primitive: u32,
    pub input_vertices: u32,
    pub output_topology: u32,
    pub max_output_vertices: u32,
}

/// Validated instructions and the original stage contract.
#[derive(Debug)]
pub struct Program {
    p: ir::Program,
    bindings: Vec<Binding>,
    compat: bool,
    compat_fast: bool,
    rtz_half_pack: bool,
    compat_flags: u32,
}

/// Supply the Metal standard library include once. Put each prelude and
/// its containing function in their own namespace when composing stages.
#[derive(Debug)]
pub struct Source {
    pub prelude: String,
    pub body: String,
}

/// Extract a vertex or geometry body. The caller supplies the stage wrapper,
/// so separate-stage-in and geometry-emulation options do not select an entry.
pub fn decode(req: &CompileRequest<'_>) -> Result<Program, Error> {
    let (p, bindings) = super::decode(req, true)?;
    Ok(Program {
        p,
        bindings,
        compat: false,
        compat_fast: false,
        rtz_half_pack: false,
        compat_flags: req.options.compatibility_flags,
    })
}

pub(super) fn translate_with_profile(
    p: ir::Program,
    bindings: Vec<Binding>,
    entry: &str,
    compat: bool,
    compat_fast: bool,
    rtz_half_pack: bool,
    compat_flags: u32,
) -> Result<super::Translation, Error> {
    let program = Program {
        p,
        bindings,
        compat,
        compat_fast,
        rtz_half_pack,
        compat_flags,
    };
    if program.stage() == ShaderStage::Hull {
        writes::check_hull(&program.p)?;
    } else {
        writes::check(&program.p, None)?;
    }
    let (msl, info) = match (program.stage(), entry) {
        (ShaderStage::Hull, _) => crate::native_dxil::tessellation::legacy_hull(&program, entry)?,
        (ShaderStage::Domain, _) => crate::native_dxil::tessellation::legacy_domain(&program, entry)?,
        (ShaderStage::Vertex, crate::native_dxil::tessellation::VERTEX_ENTRY) => {
            crate::native_dxil::tessellation::legacy_vertex(&program, entry)?
        }
        (ShaderStage::Geometry, crate::native_dxil::tessellation::GEOMETRY_ENTRY) => {
            crate::native_dxil::tessellation::legacy_geometry(&program, entry)?
        }
        _ => crate::native_dxil::geometry::legacy(&program, entry)?,
    };
    Ok(super::Translation {
        msl,
        reflection: crate::ShaderReflection {
            stage: program.stage(),
            function_name: entry.into(),
            info,
            resources: program.bindings.iter().map(Binding::reflect).collect(),
            needs_function_constants: false,
            function_constants: vec![],
            json: String::new(),
        },
        optimizations: program.p.optimizations,
        bindings: program.bindings,
        inputs: program.p.inputs,
        outputs: program.p.outputs,
    })
}

impl Program {
    pub fn stage(&self) -> ShaderStage {
        self.p.stage
    }
    pub fn inputs(&self) -> &[SignatureElement] {
        &self.p.inputs
    }
    pub fn outputs(&self) -> &[SignatureElement] {
        &self.p.outputs
    }
    pub fn patch_constants(&self) -> &[SignatureElement] {
        &self.p.patch_constants
    }
    pub fn tessellation(&self) -> Option<Tessellation> {
        self.p.tess
    }
    pub(crate) fn has_domain_location(&self) -> bool {
        self.p.locals.contains_key(&super::operand::Local::DomainLocation)
    }
    pub(crate) fn phase_count(&self) -> usize {
        self.p.phases.len()
    }
    pub(crate) fn phase_meta(&self, index: usize) -> (PhaseKind, u32) {
        let ph = &self.p.phases[index];
        (ph.kind, ph.instances)
    }
    pub(crate) fn emit_phase(&self, index: usize, init: &str, on_return: &str, shared_out: bool) -> Result<Source, Error> {
        let ph = &self.p.phases[index];
        emit::body_in(
            &self.p,
            &ph.locals,
            &ph.indexable_temps,
            &ph.code,
            shared_out,
            &self.bindings,
            init,
            on_return,
            "",
            "",
            self.compat,
            self.compat_fast,
            self.rtz_half_pack,
            self.compat_flags,
        )
    }
    pub fn optimizations(&self) -> super::Optimizations {
        self.p.optimizations
    }
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }
    pub fn geometry(&self) -> Option<Geometry> {
        (self.p.stage == ShaderStage::Geometry).then_some(self.p.geometry.info)
    }

    /// Mesh groups per input primitive, including the implicit single instance.
    pub fn geometry_instance_count(&self) -> Option<u32> {
        self.geometry().map(|_| self.p.geometry.instances.unwrap_or(1))
    }

    /// Emit statements inside a caller-owned function. Provide
    /// `constant uint *root` if there are bindings. `init` runs after register
    /// declarations. Fill the declared lanes in `uint4 vN` (VS) or
    /// `uint4 vN[vertex]` (GS). A GS using the dedicated system registers
    /// reads `uint primitiveID` and `uint gsInstanceID` from the containing
    /// function. Values are raw register bits. `on_return`
    /// must transfer control and may read `uint4 oN`. `on_emit` snapshots
    /// those outputs and `on_cut` ends a strip. Each event is scoped in
    /// braces, including conditional returns. Hooks are trusted MSL supplied
    /// by the backend, never strings taken from guest bytecode.
    pub fn emit(&self, init: &str, on_return: &str, on_emit: &str, on_cut: &str) -> Result<Source, Error> {
        emit::body(
            &self.p,
            &self.bindings,
            init,
            on_return,
            on_emit,
            on_cut,
            self.compat,
            self.compat_fast,
            self.rtz_half_pack,
            self.compat_flags,
        )
    }
}

#[derive(Debug, Default)]
pub(super) struct Declarations {
    pub info: Geometry,
    stream: bool,
    instances: Option<u32>,
}

fn stream_zero(r: &mut Reader<'_>) -> Result<(), Error> {
    let a = r.operand()?;
    a.plain()?;
    match (a.reg, a.select) {
        (Reg::Stream(0), Select::None) => Ok(()),
        (Reg::Stream(i), Select::None) => Err(Unsupported(format!("geometry stream {i}"))),
        _ => Err(Invalid("expected geometry stream operand".into())),
    }
}

impl Declarations {
    pub fn has_instances(&self) -> bool {
        self.instances.is_some()
    }

    pub fn declare(&mut self, op: u32, flags: u32, r: &mut Reader<'_>) -> Result<(), Error> {
        ir::controls(flags, if matches!(op, 92 | 93) { 0x1f800 } else { 0 })?;
        let n = flags >> 11;
        match op {
            92 if self.info.output_topology == 0 => {
                if !matches!(n, 1 | 3 | 5) {
                    return Err(Unsupported(format!("geometry output topology {n}")));
                }
                self.info.output_topology = n;
            }
            93 if self.info.input_primitive == 0 => {
                let count = match n {
                    1 => 1,
                    2 => 2,
                    3 => 3,
                    6 => 4,
                    7 => 6,
                    _ => return Err(Unsupported(format!("geometry input primitive {n}"))),
                };
                self.vertices(count)?;
                self.info.input_primitive = n;
            }
            94 if self.info.max_output_vertices == 0 => {
                let count = r.word()?;
                if !(1..=1024).contains(&count) {
                    return Err(Invalid(format!("geometry max output count {count}")));
                }
                self.info.max_output_vertices = count;
            }
            143 if !self.stream => {
                stream_zero(r)?;
                self.stream = true;
            }
            206 if self.instances.is_none() => {
                let count = r.word()?;
                if !(1..=32).contains(&count) {
                    return Err(Invalid(format!("geometry instance count {count}")));
                }
                self.instances = Some(count);
            }
            _ => return Err(Invalid("duplicate geometry declaration".into())),
        }
        Ok(())
    }

    pub fn vertices(&mut self, count: u32) -> Result<(), Error> {
        if !matches!(count, 1..=4 | 6) || (self.info.input_vertices != 0 && self.info.input_vertices != count) {
            return Err(Invalid(format!("conflicting geometry input vertex count {count}")));
        }
        self.info.input_vertices = count;
        Ok(())
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.info.input_primitive == 0 || self.info.output_topology == 0 || self.info.max_output_vertices == 0 {
            return Err(Invalid("missing geometry primitive, topology or output count".into()));
        }
        if self.instances.unwrap_or(1) * self.info.max_output_vertices > 1024 {
            return Err(Invalid("geometry instances exceed 1024 output vertices per input primitive".into()));
        }
        Ok(())
    }

    pub fn event(&self, op: u32, r: &mut Reader<'_>) -> Result<ir::Op, Error> {
        self.validate()?;
        if op >= 117 {
            stream_zero(r)?;
            if !self.stream {
                return Err(Invalid("operation on undeclared geometry stream".into()));
            }
        }
        Ok(ir::Op::Stream { emit: matches!(op, 19 | 20 | 117 | 119), cut: matches!(op, 9 | 20 | 118 | 119) })
    }
}
