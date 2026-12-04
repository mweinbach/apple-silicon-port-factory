//! Raster order belongs to the resource *in the fragment argument type*.
//! An attribute on a type reached only by reinterpreting a uint pointer
//! disappears from AIR. Keep the original root offsets, live table pointers
//! and 24-byte heap entries, and annotate only the ordered members.
use super::{
    arrays, decode, graphics::Semantic, invalid, ir::*, metadata::Metadata, stream, unsupported,
    ResourceAccess, Result,
};
use crate::{
    bitcode::{dxil_part_bitcode, CONSTANTS_BLOCK, FUNCTION_BLOCK},
    dxbc::{Container, ProgramInfo, ProgramKind, FOURCC_DXIL, FOURCC_SFI0},
};

pub(super) const FEATURE: u64 = 1 << 12;
pub(super) const SHADER_FLAG: u64 = 1 << 18;
pub(super) const ANNOTATION: u32 = 1 << 13;

fn annotated(ir: &Shader) -> Result<bool> {
    for (id, v) in ir.values.iter().enumerate() {
        if v.ty == Ty::Properties
            && matches!(v.data, Data::Aggregate(_))
            && arrays::fields(ir, id, [UINT, UINT])?[0] & ANNOTATION != 0
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn requested(ir: &Shader) -> Result<bool> {
    Ok(ir.resources.iter().any(|r| r.raster_ordered) || annotated(ir)?)
}

/// Check the original DXIL fragment's ordering requirement, including on
/// cache hits. DXC can omit *both* ROV flags for direct heap handles. In that
/// case inspect typed ResourceProperties constants. This needs neither a root
/// signature nor translation. This query alone does not validate a shader.
pub fn requires_raster_order(c: &Container<'_>) -> Result<bool> {
    if c.feature_flags() & FEATURE != 0 {
        return Ok(true);
    }
    let stripped = c.part(FOURCC_SFI0).is_none();
    if !stripped && c.feature_flags() & (1 << 25) == 0 {
        return Ok(false);
    }
    let bits = c
        .part(FOURCC_DXIL)
        .and_then(dxil_part_bitcode)
        .ok_or_else(|| invalid("missing fragment DXIL bitcode"))?;
    let module = stream::constant_prefix(bits)?;
    if module.children(FUNCTION_BLOCK).count() != 1 {
        return Err(unsupported("expected a single fragment function body"));
    }
    let mut reader = decode::Import::module(&module)?;
    if stripped {
        let md = Metadata::parse(&module)?;
        let &[_, _, _, resources, _] = md.node(md.named("dx.entryPoints")?)? else {
            return Err(invalid("bad fragment entry metadata"));
        };
        if md
            .resources(&reader.ir, resources)?
            .iter()
            .any(|r| r.raster_ordered)
        {
            return Ok(true);
        }
    }
    for b in module.one(FUNCTION_BLOCK)?.children(CONSTANTS_BLOCK) {
        reader.constants(b)?;
    }
    annotated(&reader.ir)
}

pub(super) fn check_profile(
    ir: &Shader,
    p: ProgramInfo,
    c: &Container<'_>,
    flags: u64,
) -> Result<()> {
    let declared = ir.resources.iter().any(|r| r.raster_ordered);
    let flagged = flags & SHADER_FLAG != 0;
    let feature = c.feature_flags() & FEATURE != 0;
    let annotation = p.minor >= 6 && annotated(ir)?;
    if !(declared || flagged || feature || annotation) {
        return Ok(());
    }
    if p.kind != ProgramKind::Pixel {
        return Err(invalid("rasterizer-ordered UAV outside the pixel shader"));
    }
    if declared && !flagged || c.part(FOURCC_SFI0).is_some() && flagged != feature {
        return Err(invalid(
            "inconsistent DXIL raster order declaration, shader flag or SFI0",
        ));
    }
    if !declared && !annotation {
        return Err(invalid(
            "raster order flag without an ordered declaration or annotation",
        ));
    }
    if !feature && !requires_raster_order(c)? {
        return Err(unsupported(
            "ordered annotation outside the fragment constant prefix",
        ));
    }
    Ok(())
}

mod layout;
pub(super) use layout::Layout;

impl Layout {
    pub fn check(ir: &Shader, access: &[ResourceAccess]) -> Result<Self> {
        if !access.iter().any(|r| r.raster_ordered) {
            return Ok(Self::default());
        }
        let g = ir
            .graphics
            .as_ref()
            .filter(|g| g.is_pixel(ir))
            .ok_or_else(|| invalid("rasterizer-ordered UAV outside a pixel shader"))?;
        if g.inputs.iter().chain(&g.outputs).any(|f| {
            matches!(
                f.semantic,
                Semantic::SampleIndex
                    | Semantic::Layer
                    | Semantic::Viewport
                    | Semantic::Coverage
                    | Semantic::Depth("less" | "greater")
            ) || matches!(
                f.interpolation,
                "sample_perspective" | "sample_no_perspective"
            )
        }) || ir.blocks.iter().flat_map(|b| &b.code).any(|i| {
            matches!(
                i.op,
                Op::Dx {
                    opcode: 90 | 91,
                    ..
                }
            )
        }) {
            return Err(unsupported("raster order with sample frequency, explicit coverage, conservative depth or layered inputs"));
        }
        Self::from_access(access)
    }
}

pub(crate) fn validate_bindings(access: &[ResourceAccess]) -> Result<()> {
    Layout::from_access(access).map(drop)
}
