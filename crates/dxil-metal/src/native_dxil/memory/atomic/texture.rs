//! R32 integer Texture2D UAVs. The slot encodes a resource ID, but neither
//! the view format nor the Metal usage flags. Require the actual bound view.
use super::super::super::texture::descriptor;
use super::*;

fn scalar(r: &ResourceAccess) -> Result<&'static str> {
    match r.kind {
        Kind::Texture2d { component: 4 } => Ok("int"),
        Kind::Texture2d { component: 5 } => Ok("uint"),
        _ => Err(unsupported(
            "texture atomics require R32Sint or R32Uint Texture2D",
        )),
    }
}

pub(super) fn check(r: &ResourceAccess, op: Operation) -> Result<()> {
    let incompatible = match scalar(r)? {
        "int" => matches!(op, Operation::UMin | Operation::UMax),
        _ => matches!(op, Operation::Min | Operation::Max),
    };
    if incompatible {
        return Err(unsupported(
            "atomic min/max signedness differs from texture view",
        ));
    }
    Ok(())
}

#[cfg(feature = "metal")]
impl ResourceAccess {
    /// Check a non-null atomic Texture2D slot against its live Metal view.
    /// Pass the actual allocation descriptor's usage saved at creation.
    /// Some devices omit ShaderAtomic when querying the live texture.
    /// If creation provenance is unknown, decline the dispatch.
    /// The caller must do this for every possible slot at submission, keep
    /// the view resident and stable through completion and exclude overlapping
    /// accesses through other texture views. Null uses check_descriptor.
    pub fn check_atomic_texture(
        &self,
        slot: &crate::runtime::DescriptorTableEntry,
        view: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLTexture>,
        creation_usage: objc2_metal::MTLTextureUsage,
    ) -> Result<()> {
        use objc2_metal::*;
        self.check_slot(slot)?;
        if !(self.atomic && self.read && self.write && self.class == Class::Uav && !self.sampled) {
            return Err(invalid("expected an atomic read/write UAV contract"));
        }
        let format = match scalar(self)? {
            "int" => MTLPixelFormat::R32Sint,
            _ => MTLPixelFormat::R32Uint,
        };
        let rw = MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite;
        if !creation_usage.contains(rw | MTLTextureUsage::ShaderAtomic) {
            return Err(unsupported("atomic texture requires proof of ShaderRead, ShaderWrite and ShaderAtomic at creation"));
        }
        let swizzle = view.swizzle();
        // MTLResourceID has a single opaque uint64_t payload in the descriptor ABI.
        let id = unsafe { std::mem::transmute::<MTLResourceID, u64>(view.gpuResourceID()) };
        if slot.texture_view_id == 0
            || slot.texture_view_id != id
            || !view.device().supportsFamily(MTLGPUFamily::Apple6)
            || view.textureType() != MTLTextureType::Type2D
            || view.pixelFormat() != format
            || !view.usage().contains(rw)
            || view.isSparse()
            || view.isFramebufferOnly()
            || swizzle.red != MTLTextureSwizzle::Red
            || swizzle.green != MTLTextureSwizzle::Green
            || swizzle.blue != MTLTextureSwizzle::Blue
            || swizzle.alpha != MTLTextureSwizzle::Alpha
        {
            return Err(unsupported("atomic texture needs a matching, unswizzled, read/write R32 view on a capable device"));
        }
        Ok(())
    }
}

fn begin(s: &mut String, r: &ResourceAccess, x: String, y: String) -> Result<()> {
    let slot = descriptor(r)?;
    writeln!(s, "  {{\n    constant auto& t = {slot};\n    uint2 xy = uint2({x}, {y});\n    if (!is_null_texture(t.tex)) {{").unwrap();
    Ok(())
}

const IN_RANGE: &str = "xy.x < t.tex.get_width() && xy.y < t.tex.get_height()";

pub(super) fn emit(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    r: &ResourceAccess,
    a: &Interlocked,
) -> Result<()> {
    let ty = scalar(r)?;
    let id = i.result.unwrap();
    writeln!(s, "  v{id} = 0u;").unwrap();
    begin(
        s,
        r,
        value(ir, a.coordinates[0])?,
        value(ir, a.coordinates[1])?,
    )?;
    let new = value(ir, a.new)?;
    writeln!(
        s,
        "      if ({IN_RANGE}) {{\n        {ty}4 desired(as_type<{ty}>({new}), 0, 0, 1);"
    )
    .unwrap();
    if let Some(compare) = a.compare {
        let expected = value(ir, compare)?;
        writeln!(s, "        {ty}4 old(as_type<{ty}>({expected}), 0, 0, 1);\n        bool ok;\n        do {{\n          ok = t.tex.atomic_compare_exchange_weak(xy, &old, desired);\n        }} while (!ok && as_type<uint>(old.x) == {expected});\n        v{id} = as_type<uint>(old.x);").unwrap();
    } else {
        let f = a.op.function();
        writeln!(
            s,
            "        v{id} = as_type<uint>(t.tex.atomic_{f}(xy, desired).x);"
        )
        .unwrap();
    }
    s.push_str("      }\n    }\n  }\n");
    Ok(())
}

/// Keep ordinary accesses on the atomic path for this view, even through
/// different handle IDs. Only R is stored. A non-null R32 read supplies the
/// absent-channel defaults, including alpha one. Null reads return all zero.
pub(in super::super::super) fn load_store(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    r: &ResourceAccess,
    op: u32,
) -> Result<()> {
    let ty = scalar(r)?;
    let v = |n: usize| value(ir, i.args[n]);
    if op == 66 {
        let id = i.result.unwrap();
        writeln!(s, "  v{id} = uint4(0u);").unwrap();
        begin(s, r, v(2)?, v(3)?)?;
        writeln!(s, "      v{id}.w = 1u;\n      if ({IN_RANGE}) v{id}.x = as_type<uint>(t.tex.atomic_load(xy).x);").unwrap();
    } else {
        begin(s, r, v(1)?, v(2)?)?;
        writeln!(
            s,
            "      if ({IN_RANGE}) t.tex.atomic_store({ty}4(as_type<{ty}>({}), 0, 0, 1), xy);",
            v(4)?
        )
        .unwrap();
    }
    s.push_str("    }\n  }\n");
    Ok(())
}
