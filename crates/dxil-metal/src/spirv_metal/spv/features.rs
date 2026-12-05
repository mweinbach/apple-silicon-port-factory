//! Bridge differences between the SPIR-V reader's advertised capabilities
//! and operations actually represented by the pinned IR and MSL writer.

use std::collections::{BTreeMap, BTreeSet};

use spirv::{BuiltIn, Capability as C, ExecutionMode, ExecutionModel, StorageClass};

use super::{
    edit::{string, Writer},
    instructions, unsupported, Error, Op, D,
};

/// Full helper quads have no observable effect for straight-line fragment
/// location copies and composite construction. Exclude all builtins, other
/// storage, discard, derivatives, sampling and inter-invocation operations.
fn independent_fragments(words: &[u32]) -> bool {
    instructions(words).all(|(_, op, w)| match (op, w) {
        (Some(Op::EntryPoint), [_, model, ..]) => *model == ExecutionModel::Fragment as u32,
        (Some(Op::Variable), [_, _, _, space, ..]) => matches!(
            StorageClass::from_u32(*space),
            Some(StorageClass::Input | StorageClass::Output)
        ),
        (Some(Op::Decorate), [_, _, kind, _]) => *kind == D::Location as u32,
        (
            Some(
                Op::Capability
                | Op::Extension
                | Op::MemoryModel
                | Op::ExecutionMode
                | Op::ExtInstImport
                | Op::Source
                | Op::SourceExtension
                | Op::Name
                | Op::TypeVoid
                | Op::TypeFloat
                | Op::TypeInt
                | Op::TypeVector
                | Op::TypeFunction
                | Op::TypePointer
                | Op::Constant
                | Op::ConstantComposite
                | Op::Function
                | Op::FunctionEnd
                | Op::Label
                | Op::Load
                | Op::Store
                | Op::CompositeConstruct
                | Op::CompositeExtract
                | Op::Return,
            ),
            _,
        ) => true,
        _ => false,
    })
}

pub(super) fn lower(words: &mut Vec<u32>) -> Result<Vec<String>, Error> {
    let mut metadata = BTreeMap::new();
    let mut formatless = false;
    let mut full_quads = false;
    let mut draw_index = false;
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::ExtInstImport), [_, id, rest @ ..]) => {
                let name = string(rest)?;
                if name.starts_with("NonSemantic.") {
                    metadata.insert(*id, name);
                }
            }
            (Some(Op::TypeImage), [_, _, _, _, _, _, _, 2, 0, ..]) => formatless = true,
            (Some(Op::ExecutionMode), [_, _, mode])
                if *mode == ExecutionMode::RequireFullQuadsKHR as u32 =>
            {
                full_quads = true
            }
            (Some(Op::Decorate), [_, _, d, v]) | (Some(Op::MemberDecorate), [_, _, _, d, v])
                if *d == D::BuiltIn as u32 && *v == BuiltIn::DrawIndex as u32 =>
            {
                draw_index = true
            }
            _ => {}
        }
    }
    let mut notes = metadata
        .values()
        .map(|name| format!("Omitted non-semantic instruction set {name}"))
        .collect::<Vec<_>>();
    if full_quads {
        if !independent_fragments(words) {
            return Err(unsupported(
                "RequireFullQuadsKHR with potentially observable helper invocations",
            ));
        }
        notes.push("Full helper quads cannot affect independent fragment location copies".into());
    }
    let mut out = Writer::new(words);
    for (_, op, w) in instructions(words) {
        match (op, w) {
            // Naga imports both base builtins, preserving their signed users
            // through its u32 entry wrapper. MSL has native base_vertex and
            // base_instance. There is no analogous direct DrawIndex.
            (Some(Op::Capability), [_, cap]) => match C::from_u32(*cap) {
                Some(C::DrawParameters) if !draw_index => continue,
                // These allow narrower storage and stage interfaces only.
                // Keep all actual scalar types, offsets, strides and conversions.
                // The full IR validator still applies the requested 16-bit caps.
                Some(C::StoragePushConstant16 | C::StorageInputOutput16) => continue,
                Some(C::StorageImageReadWithoutFormat | C::StorageImageWriteWithoutFormat)
                    if !formatless =>
                {
                    continue
                }
                Some(C::QuadControlKHR) if full_quads => continue,
                _ => {}
            },
            (Some(Op::Extension), [_, name @ ..]) => match string(name)?.as_str() {
                "SPV_KHR_shader_draw_parameters" if !draw_index => continue,
                "SPV_KHR_quad_control" if full_quads => continue,
                // Any surviving forward-reference operation below still
                // declines. Only non-semantic sets can be discarded.
                "SPV_KHR_relaxed_extended_instruction" | "SPV_KHR_non_semantic_info"
                    if !metadata.is_empty() =>
                {
                    continue
                }
                _ => {}
            },
            (Some(Op::ExecutionMode), [_, _, mode])
                if *mode == ExecutionMode::RequireFullQuadsKHR as u32 && full_quads =>
            {
                continue
            }
            (Some(Op::ExtInstImport), [_, id, ..]) if metadata.contains_key(id) => continue,
            (Some(Op::ExtInst | Op::ExtInstWithForwardRefsKHR), [_, _, _, set, ..])
                if metadata.contains_key(set) =>
            {
                continue
            }
            _ => {}
        }
        out.copy(w);
    }
    *words = out.finish();
    if !metadata.is_empty() {
        discard_debug_locals(words);
    }
    Ok(notes)
}

/// Naga models a writable device buffer as read/write. Widen the *type*
/// only if the validated transitive uses still satisfy NonReadable. Reflection
/// and optimization continue to use those actual accesses.
pub(super) fn storage(module: &mut naga::Module) -> Result<(), Error> {
    use naga::{
        valid::{Capabilities, GlobalUse, ValidationFlags, Validator},
        AddressSpace, StorageAccess,
    };
    let mut write_only = Vec::new();
    for (h, var) in module.global_variables.iter_mut() {
        if let AddressSpace::Storage { access } = &mut var.space {
            if *access == StorageAccess::STORE {
                write_only.push(h);
                *access |= StorageAccess::LOAD;
            }
        }
    }
    if write_only.is_empty() {
        return Ok(());
    }
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(module)
        .map_err(|e| super::invalid(format!("storage IR validation failed: {e:?}")))?;
    for i in 0..module.entry_points.len() {
        for &h in &write_only {
            if info.get_entry_point(i)[h].intersects(GlobalUse::READ | GlobalUse::ATOMIC) {
                return Err(unsupported("read from a NonReadable storage buffer"));
            }
        }
    }
    Ok(())
}

// DebugDeclare can be the only reference to a local of an empty marker
// type. Naga rejects such structs even after all debug uses have gone.
// Drop only unused declarations, walking back one edge at a time. Counting
// ambiguous literal operands as possible uses can only retain a declaration.
fn discard_debug_locals(words: &mut Vec<u32>) {
    for kind in [Op::Variable, Op::TypePointer, Op::TypeStruct] {
        let mut candidates = BTreeSet::new();
        let mut used = BTreeSet::new();
        for (_, op, w) in instructions(words) {
            match (op, w) {
                (Some(Op::Name | Op::String), _) => continue,
                (Some(Op::Constant), [_, ty, ..]) => {
                    used.insert(*ty);
                }
                (Some(Op::Variable), [_, ty, id, s])
                    if kind == Op::Variable && *s == StorageClass::Function as u32 =>
                {
                    candidates.insert(*id);
                    used.insert(*ty);
                }
                (Some(Op::TypePointer), [_, id, s, ty])
                    if kind == Op::TypePointer && *s == StorageClass::Function as u32 =>
                {
                    candidates.insert(*id);
                    used.insert(*ty);
                }
                (Some(Op::TypeStruct), [_, id]) if kind == Op::TypeStruct => {
                    candidates.insert(*id);
                }
                _ => used.extend(&w[1..]),
            }
        }
        candidates.retain(|id| !used.contains(id));
        if candidates.is_empty() {
            continue;
        }
        let mut out = Writer::new(words);
        for (_, op, w) in instructions(words) {
            let id = match op {
                Some(Op::Name) => w.get(1),
                Some(Op::Variable) if kind == Op::Variable => w.get(2),
                Some(k) if k == kind => w.get(1),
                _ => None,
            };
            if !id.is_some_and(|id| candidates.contains(id)) {
                out.copy(w);
            }
        }
        *words = out.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observable_quads_and_draw_index_are_not_erased() {
        let mut w = Writer::new(&[spirv::MAGIC_NUMBER, 0x10600, 0, 10, 0]);
        w.push(Op::Capability, &[C::DrawParameters as u32]).unwrap();
        w.push(
            Op::Decorate,
            &[1, D::BuiltIn as u32, BuiltIn::DrawIndex as u32],
        )
        .unwrap();
        let mut words = w.finish();
        let original = words.clone();
        lower(&mut words).unwrap();
        assert_eq!(words, original);
        let mut w = Writer::new(&words);
        w.push(
            Op::ExecutionMode,
            &[1, ExecutionMode::RequireFullQuadsKHR as u32],
        )
        .unwrap();
        w.push(Op::DPdx, &[2, 3, 4]).unwrap();
        assert!(lower(&mut w.finish())
            .unwrap_err()
            .to_string()
            .contains("observable"));
    }
}
