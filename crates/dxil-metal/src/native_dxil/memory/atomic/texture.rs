//! R32 integer texture UAVs. The slot encodes a resource ID, but neither
//! the view format nor the Metal usage flags. Require the actual bound view.
use super::super::super::texture::descriptor;
use super::*;

fn scalar(r: &ResourceAccess) -> Result<&'static str> {
    match r.kind.texture_component() {
        Some(4) => Ok("int"),
        Some(5) => Ok("uint"),
        _ => Err(unsupported("texture atomics require R32Sint or R32Uint")),
    }
}

pub(super) fn check(r: &ResourceAccess, op: Operation) -> Result<usize> {
    if !op.matches_signedness(scalar(r)? == "int") {
        return Err(unsupported(
            "atomic min/max signedness differs from texture view",
        ));
    }
    match r.kind {
        Kind::Texture1d { .. } => Ok(1),
        Kind::Texture1dArray { .. } | Kind::Texture2d { .. } => Ok(2),
        Kind::Texture2dArray { .. } | Kind::Texture3d { .. } => Ok(3),
        kind => Err(unsupported(format!("atomic texture dimension {kind:?}"))),
    }
}

#[cfg(feature = "metal")]
impl ResourceAccess {
    /// Check a non-null atomic texture slot against its live Metal view.
    /// Pass the actual allocation descriptor's usage saved at creation.
    /// Some devices omit ShaderAtomic when querying the live texture.
    /// If creation provenance is unknown, decline the dispatch.
    /// The caller must do this for every possible slot at submission, keep
    /// the view resident and stable through completion and exclude overlapping
    /// accesses through other texture views. The bound mip, slices and full
    /// depth must match the D3D view. Check the logical dimension separately
    /// since a one-row Metal view can represent either D3D 1D or D3D 2D.
    /// Null uses check_descriptor.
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
        let shape = match self.kind {
            Kind::Texture1d { .. } if view.height() == 1 => MTLTextureType::Type2D,
            Kind::Texture1dArray { .. } if view.height() == 1 => MTLTextureType::Type2DArray,
            Kind::Texture2d { .. } => MTLTextureType::Type2D,
            Kind::Texture2dArray { .. } => MTLTextureType::Type2DArray,
            Kind::Texture3d { .. } => MTLTextureType::Type3D,
            _ => return Err(unsupported("atomic texture dimension")),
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
            || view.textureType() != shape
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

/// Keep array slices separate from volume coordinates in Metal. Check
/// bounds before a read-modify-write, including the slice for an array.
fn begin(s: &mut String, ir: &Shader, r: &ResourceAccess, coords: &[Id]) -> Result<&'static str> {
    let slot = descriptor(r)?;
    let x = value(ir, coords[0])?;
    let array = (" && pos.z < t.tex.get_array_size()", "pos.xy, pos.z");
    let single = ("", "pos.xy");
    let (y, z, (bound, args)) = match r.kind {
        Kind::Texture1d { .. } => ("0u".into(), "0u".into(), single),
        Kind::Texture1dArray { .. } => ("0u".into(), value(ir, coords[1])?, array),
        Kind::Texture2d { .. } => (value(ir, coords[1])?, "0u".into(), single),
        Kind::Texture2dArray { .. } => (value(ir, coords[1])?, value(ir, coords[2])?, array),
        Kind::Texture3d { .. } => (
            value(ir, coords[1])?,
            value(ir, coords[2])?,
            (" && pos.z < t.tex.get_depth()", "pos"),
        ),
        _ => return Err(unsupported("atomic texture dimension")),
    };
    writeln!(s, "  {{\n    constant auto& t = {slot};\n    uint3 pos({x}, {y}, {z});\n    if (!is_null_texture(t.tex)) {{").unwrap();
    writeln!(
        s,
        "      bool in_range = pos.x < t.tex.get_width() && pos.y < t.tex.get_height(){bound};"
    )
    .unwrap();
    Ok(args)
}

pub(super) fn emit(
    s: &mut String,
    ir: &Shader,
    r: &ResourceAccess,
    a: &Interlocked,
    dest: Option<Id>,
) -> Result<()> {
    let ty = scalar(r)?;
    if let Some(id) = dest {
        writeln!(s, "  v{id} = 0u;").unwrap();
    }
    let args = begin(s, ir, r, &a.coordinates)?;
    let new = value(ir, a.new)?;
    writeln!(
        s,
        "      if (in_range) {{\n        {ty}4 desired(as_type<{ty}>({new}), 0, 0, 1);"
    )
    .unwrap();
    if let Some(compare) = a.compare {
        let expected = value(ir, compare)?;
        writeln!(s, "        {ty}4 old(as_type<{ty}>({expected}), 0, 0, 1);\n        bool ok;\n        do {{\n          ok = t.tex.atomic_compare_exchange_weak({args}, &old, desired);\n        }} while (!ok && as_type<uint>(old.x) == {expected});").unwrap();
        if let Some(id) = dest {
            writeln!(s, "        v{id} = as_type<uint>(old.x);").unwrap();
        }
    } else {
        let f = a.op.function();
        if let Some(id) = dest {
            writeln!(
                s,
                "        v{id} = as_type<uint>(t.tex.atomic_{f}({args}, desired).x);"
            )
            .unwrap();
        } else {
            writeln!(s, "        t.tex.atomic_{f}({args}, desired);").unwrap();
        }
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
    if op == 66 {
        let id = i.result.unwrap();
        writeln!(s, "  v{id} = uint4(0u);").unwrap();
        let args = begin(s, ir, r, &i.args[2..5])?;
        writeln!(s, "      v{id}.w = 1u;\n      if (in_range) v{id}.x = as_type<uint>(t.tex.atomic_load({args}).x);").unwrap();
    } else {
        let args = begin(s, ir, r, &i.args[1..4])?;
        writeln!(
            s,
            "      if (in_range) t.tex.atomic_store({ty}4(as_type<{ty}>({}), 0, 0, 1), {args});",
            value(ir, i.args[4])?
        )
        .unwrap();
    }
    s.push_str("    }\n  }\n");
    Ok(())
}
