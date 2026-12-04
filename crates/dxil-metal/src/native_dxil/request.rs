//! Check externally supplied identities before an unsupported feature can
//! obscure a mismatched request. Libraries need their own export selection.
use super::{dxbc, invalid, metadata, stream, Result, ShaderStage};

pub(super) fn container(
    bytes: &[u8],
    c: &dxbc::Container<'_>,
    expected: Option<ShaderStage>,
) -> Result<()> {
    // Container::parse has already checked each individual extent. The
    // native path additionally needs one unambiguous executable and no
    // overlapping parts or offsets back into the part directory.
    let mut ranges = vec![];
    for (i, p) in c.parts.iter().enumerate() {
        let at = 32 + i * 4;
        let start = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        ranges.push((start, start + 8 + p.data.len()));
    }
    ranges.sort_unstable();
    let mut end = 32 + 4 * c.parts.len();
    for (start, next) in ranges {
        if start < end {
            return Err(invalid("overlapping DXBC parts or directory"));
        }
        end = next;
    }
    if c.parts
        .iter()
        .filter(|p| {
            matches!(
                p.fourcc,
                dxbc::FOURCC_DXIL | dxbc::FOURCC_SHDR | dxbc::FOURCC_SHEX
            )
        })
        .count()
        > 1
    {
        return Err(invalid("multiple executable shader parts"));
    }
    let Some(expected) = expected else {
        return Ok(());
    };
    let profile = c
        .program()
        .ok_or_else(|| invalid("missing or malformed program header"))?;
    use dxbc::ProgramKind as Kind;
    let actual = match profile.kind {
        Kind::Pixel => ShaderStage::Fragment,
        Kind::Vertex => ShaderStage::Vertex,
        Kind::Compute => ShaderStage::Compute,
        Kind::Hull => ShaderStage::Hull,
        Kind::Domain => ShaderStage::Domain,
        Kind::Geometry => ShaderStage::Geometry,
        Kind::Mesh => ShaderStage::Mesh,
        Kind::Amplification => ShaderStage::Amplification,
        Kind::RayGeneration => ShaderStage::RayGeneration,
        Kind::Intersection => ShaderStage::Intersection,
        Kind::AnyHit => ShaderStage::AnyHit,
        Kind::ClosestHit => ShaderStage::ClosestHit,
        Kind::Miss => ShaderStage::Miss,
        Kind::Callable => ShaderStage::Callable,
        Kind::Library | Kind::Node | Kind::Unknown(_) => return Ok(()),
    };
    if expected != actual {
        return Err(invalid(format!("expected {expected:?}, got {actual:?}")));
    }
    Ok(())
}

pub(super) fn entry(module: &stream::Block, requested: &str) -> Result<()> {
    let m = metadata::Metadata::parse(module)?;
    let &[_, name, _, _, _] = m.node(m.named("dx.entryPoints")?)? else {
        return Err(invalid("bad !dx.entryPoints"));
    };
    let actual = m.string(name)?;
    if requested != actual {
        return Err(invalid(format!(
            "requested entry {requested:?}, module defines {actual:?}"
        )));
    }
    Ok(())
}
