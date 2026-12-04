//! Whole-state DXR translation. Link original library exports together before
//! invoking Metal. One isolated stage cannot determine SBT routing or recursion.

use super::{invalid, metadata::Metadata, stream, unsupported, Result};
use crate::{
    dxbc::{self, Container, LibraryFunction, ProgramInfo, ProgramKind},
    RootSignatureDesc,
};
use std::collections::{BTreeMap, BTreeSet};

pub mod abi;
mod emit;
mod import;
mod link;
mod rdat;

pub use link::{
    translate, translate_with_passes, Export, Layout, Pipeline, Program, Record, Stage,
    Translation, ENTRY,
};

/// Checked library index. Indexing checks container and export identities.
/// Stage signatures, resources and instructions require a linked translation.
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryInfo {
    pub profile: ProgramInfo,
    pub functions: Vec<LibraryFunction>,
    pub global_root: Option<RootSignatureDesc>,
}

impl LibraryInfo {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        parse(bytes).map(|(info, _, _)| info)
    }

    /// D3D accepts either spelling. Never resolve an overloaded short name
    /// by picking whichever export came first.
    pub fn resolve(&self, name: &str) -> Result<&LibraryFunction> {
        let mut hits = self
            .functions
            .iter()
            .filter(|f| f.name == name || f.unmangled_name == name);
        let f = hits
            .next()
            .ok_or_else(|| invalid(format!("no ray export {name:?}")))?;
        if hits.next().is_some() {
            return Err(invalid(format!("ambiguous ray export {name:?}")));
        }
        Ok(f)
    }
}

fn parse(bytes: &[u8]) -> Result<(LibraryInfo, stream::Block, Container<'_>)> {
    let c = Container::parse(bytes).map_err(|e| invalid(e.to_string()))?;
    for tag in [
        dxbc::FOURCC_DXIL,
        dxbc::FOURCC_RDAT,
        dxbc::FOURCC_SFI0,
        dxbc::FOURCC_RTS0,
    ] {
        if c.parts.iter().filter(|p| p.fourcc == tag).count() > 1 {
            return Err(invalid(format!(
                "duplicate {} part",
                String::from_utf8_lossy(&tag)
            )));
        }
    }
    let part = c
        .part(dxbc::FOURCC_DXIL)
        .ok_or_else(|| invalid("missing DXIL library"))?;
    let profile = ProgramInfo::parse(part).ok_or_else(|| invalid("bad DXIL library header"))?;
    if profile.kind != ProgramKind::Library {
        return Err(invalid(format!(
            "expected a library, got {}",
            profile.profile()
        )));
    }
    if profile.major != 6 || !(3..=9).contains(&profile.minor) || profile.dxil_version >> 8 != 1 {
        return Err(unsupported(format!("ray profile {}", profile.profile())));
    }
    if profile.dxil_version != 0x100 + u32::from(profile.minor) {
        return Err(unsupported(format!(
            "ray profile {} with DXIL version {:#x}",
            profile.profile(),
            profile.dxil_version
        )));
    }
    if part.len() < 24
        || rdat::word(part, 4)? as usize * 4 != part.len()
        || rdat::word(part, 16)? < 16
    {
        return Err(invalid("bad library program extent"));
    }
    if c.part(dxbc::FOURCC_SFI0).is_some_and(|d| d.len() != 8) {
        return Err(invalid("bad library SFI0"));
    }
    let bc = crate::bitcode::dxil_part_bitcode(part)
        .ok_or_else(|| invalid("truncated library bitcode"))?;
    let module = stream::module(bc)?;
    let (functions, global_root) = rdat::read(&c)?;
    let metadata = Metadata::parse(&module)?;
    let mut names = BTreeSet::new();
    let mut defaults = 0;
    for id in metadata.named_nodes("dx.entryPoints")? {
        let &[f, name, _, _, _] = metadata.node(id)? else {
            return Err(invalid("bad library !dx.entryPoints record"));
        };
        let name = metadata.string(name)?;
        if f == 0 && name.is_empty() {
            defaults += 1;
        } else if name.is_empty() || f == 0 || !names.insert(name) {
            return Err(invalid("empty or duplicate library entry"));
        }
    }
    if defaults != 1
        || names.len() != functions.len()
        || functions.iter().any(|f| !names.remove(&f.name))
    {
        return Err(invalid("RDAT and DXIL entry names disagree"));
    }
    Ok((
        LibraryInfo {
            profile,
            functions,
            global_root,
        },
        module,
        c,
    ))
}

#[cfg(test)]
mod tests;
