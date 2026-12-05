//! Bind typed physical-memory intrinsics after the ordinary MSL writer.
//!
//! Naga has no integer-to-device-pointer expression. Carry each transfer as
//! a side-effecting Call statement (also for loads) so selection, compaction
//! and specialization keep the original control flow and memory order. The
//! import declaration has an unreachable body. It may never escape the writer
//! unbound. Check identity, IR shape and the entire emitted definition before
//! installing the device operation. No call-site text is rewritten.

use super::*;
use std::{collections::BTreeSet, sync::OnceLock};

pub(super) const PREFIX: &str = "pfPhysicalIntrinsic";

pub(super) struct Intrinsic {
    pub id: u32,
    pub access: usize,
    pub width: u32,
}

impl Intrinsic {
    pub fn name(&self) -> String {
        format!("{PREFIX}{}x", self.id)
    }

    fn check(&self, module: &naga::Module, f: &naga::Function, write: bool) -> Result<(), Error> {
        let scalar = |ty| match module.types[ty].inner {
            naga::TypeInner::Scalar(naga::Scalar {
                kind: naga::ScalarKind::Uint,
                width,
            }) => Some(u32::from(width)),
            _ => None,
        };
        if f.arguments.len() != if write { 2 } else { 1 }
            || scalar(f.arguments[0].ty) != Some(8)
            || (write && scalar(f.arguments[1].ty) != Some(self.width))
            || f.result.as_ref().and_then(|r| scalar(r.ty)) != (!write).then_some(self.width)
            || f.result.is_some() == write
            || !f.body.is_empty()
            || !f.local_variables.is_empty()
        {
            return Err(unsupported(format!(
                "unexpected physical intrinsic IR for {}",
                self.name()
            )));
        }
        Ok(())
    }

    fn definition(&self, write: bool) -> Result<(String, String), Error> {
        let name = self.name();
        let ty = match self.width {
            2 => "ushort",
            4 => "uint",
            8 => "ulong",
            _ => return Err(invalid("unsupported physical lane width")),
        };
        let head = if write {
            format!("void {name}(\n    ulong {name}Address,\n    {ty} {name}Bits\n) {{\n")
        } else {
            format!("{ty} {name}(\n    ulong {name}Address\n) {{\n")
        };
        // Copy exactly one scalar's object representation. Do not impose MSL
        // vector/struct alignment, touch padding, or assume pointee non-aliasing.
        let body = if write {
            format!("    __builtin_memcpy(reinterpret_cast<device uchar*>({name}Address), &{name}Bits, sizeof({ty}));\n")
        } else {
            format!("    {ty} bits;\n    __builtin_memcpy(&bits, reinterpret_cast<const device uchar*>({name}Address), sizeof({ty}));\n    return bits;\n")
        };
        Ok((head, body))
    }
}

/// Index the emitted declarations in one pass. Require the exact whole
/// definition, including its name, argument names, types and empty body.
/// Commit the changes only after checking every surviving declaration.
fn bind(
    source: &mut String,
    mut expected: BTreeMap<String, (String, String)>,
) -> Result<(), Error> {
    let mut result = String::with_capacity(source.len());
    let mut start = 0;
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        if let Some((_, name)) = line
            .split_once(' ')
            .filter(|(_, n)| n.starts_with(PREFIX) && n.ends_with("(\n"))
        {
            let rest = &source[offset..];
            let name = name.trim_end_matches("(\n");
            let (head, body) = expected.remove(name).ok_or_else(|| {
                unsupported("unexpected or duplicate physical intrinsic definition")
            })?;
            if !rest
                .strip_prefix(&head)
                .is_some_and(|s| s.starts_with("}\n"))
            {
                return Err(unsupported(format!(
                    "unexpected Metal definition for {name}"
                )));
            }
            result.push_str(&source[start..offset + head.len()]);
            result.push_str(&body);
            start = offset + head.len();
        }
        offset += line.len();
    }
    if !expected.is_empty() {
        return Err(unsupported("missing physical intrinsic definition"));
    }
    result.push_str(&source[start..]);
    *source = result;
    Ok(())
}

type Identity = (usize, u32);

// Naga preserves the original function instruction span during compaction,
// even though handles can change. Use it as an independent identity at emit.
fn span(module: &naga::Module, h: naga::Handle<naga::Function>) -> Option<(usize, usize)> {
    module
        .functions
        .get_span(h)
        .to_range()
        .map(|r| (r.start, r.end))
}

#[derive(Default)]
pub(super) struct Physical {
    pub accesses: Vec<Access>,
    pub intrinsics: BTreeMap<Identity, Intrinsic>,
    imported: OnceLock<BTreeMap<(usize, usize), Identity>>,
}

impl Extension for Physical {
    fn after_import(&self, module: &mut naga::Module) -> Result<(), Error> {
        let mut named: BTreeMap<_, _> = self
            .intrinsics
            .iter()
            .map(|(&key, f)| (f.name(), key))
            .collect();
        let mut imported = BTreeMap::new();
        for h in module.functions.iter().map(|(h, _)| h).collect::<Vec<_>>() {
            let f = &module.functions[h];
            let Some(name) = f.name.as_deref().filter(|s| s.starts_with(PREFIX)) else {
                continue;
            };
            let key = named
                .remove(name)
                .ok_or_else(|| invalid("unknown or duplicate physical intrinsic"))?;
            let span =
                span(module, h).ok_or_else(|| invalid("physical intrinsic has no source span"))?;
            if imported.insert(span, key).is_some() {
                return Err(invalid("ambiguous physical intrinsic span"));
            }
            let intrinsic = &self.intrinsics[&key];
            let write = self.accesses[intrinsic.access].direction == Direction::Write;
            intrinsic.check(module, f, write)?;
            let name = intrinsic.name();
            let args = &mut module.functions[h].arguments;
            args[0].name = Some(format!("{name}Address"));
            if write {
                args[1].name = Some(format!("{name}Bits"));
            }
        }
        if !named.is_empty() {
            return Err(invalid("missing physical intrinsic"));
        }
        self.imported
            .set(imported)
            .map_err(|_| invalid("physical module imported twice"))
    }

    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        let module = out.prepared.module();
        check_logical_strides(out.prepared)?;
        let imported = self
            .imported
            .get()
            .ok_or_else(|| invalid("missing physical import identities"))?;
        let mut retained = BTreeSet::new();
        let mut expected = BTreeMap::new();
        for (h, f) in module.functions.iter() {
            let Some(key) = span(module, h).and_then(|s| imported.get(&s)) else {
                if f.name.as_deref().is_some_and(|n| n.starts_with(PREFIX)) {
                    return Err(invalid("unidentified physical intrinsic"));
                }
                continue;
            };
            let intrinsic = &self.intrinsics[key];
            if f.name.as_ref() != Some(&intrinsic.name()) {
                return Err(invalid("physical intrinsic identity changed"));
            }
            let write = self.accesses[intrinsic.access].direction == Direction::Write;
            intrinsic.check(module, f, write)?;
            if expected
                .insert(intrinsic.name(), intrinsic.definition(write)?)
                .is_some()
            {
                return Err(invalid("duplicated physical intrinsic"));
            }
            retained.insert(intrinsic.access);
        }
        bind(out.msl_source, expected)?;
        let accesses = retained
            .into_iter()
            .map(|i| self.accesses[i].clone())
            .collect();
        let json = serde_json::to_string(&AddressRequirements::new(accesses)).map_err(invalid)?;
        out.requirements.insert(REQUIREMENT.into(), json);
        Ok(())
    }
}

// Physical layouts have already been consumed. For ordinary bindings, Naga
// 30 writes native MSL arrays even if the imported stride differs. In
// particular a padded table of addresses must not silently turn into ulong[].
fn check_logical_strides(prepared: &crate::spirv_metal::PreparedShader<'_>) -> Result<(), Error> {
    use naga::{AddressSpace as Space, TypeInner as T};
    let module = prepared.module();
    let uses = prepared.info().get_entry_point(0);
    let mut layouts = naga::proc::Layouter::default();
    layouts.update(module.to_ctx()).map_err(invalid)?;
    let mut todo: Vec<_> = module
        .global_variables
        .iter()
        .filter(|(h, g)| {
            !uses[*h].is_empty()
                && matches!(
                    g.space,
                    Space::Uniform | Space::Storage { .. } | Space::Immediate
                )
        })
        .map(|(_, g)| g.ty)
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(ty) = todo.pop() {
        if !seen.insert(ty) {
            continue;
        }
        match &module.types[ty].inner {
            T::Struct { members, .. } => todo.extend(members.iter().map(|m| m.ty)),
            T::BindingArray { base, .. } => todo.push(*base),
            T::Array { base, stride, .. } => {
                if *stride != layouts[*base].to_stride() {
                    return Err(unsupported(
                        "non-native array stride in ordinary address-stage binding",
                    ));
                }
                todo.push(*base);
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_unique_complete_definitions_before_linking() {
        let read = Intrinsic {
            id: 10,
            access: 0,
            width: 4,
        };
        let write = Intrinsic {
            id: 11,
            access: 1,
            width: 8,
        };
        let expected = BTreeMap::from([
            (read.name(), read.definition(false).unwrap()),
            (write.name(), write.definition(true).unwrap()),
        ]);
        let a = format!("{}}}\n", expected[&read.name()].0);
        let b = format!("{}}}\n", expected[&write.name()].0);
        for bad in [
            String::new(),
            format!("{b}{b}"),
            b.replace("ulong", "uint"),
            b.replace("Address", "Other"),
            b.replace("}\n", "    return;\n}\n"),
            b.replace(&write.name(), "pfPhysicalIntrinsic12x"),
        ] {
            let mut actual = format!("{a}{bad}");
            let old = actual.clone();
            assert!(bind(&mut actual, expected.clone()).is_err());
            assert_eq!(actual, old);
        }
        let mut source = format!("{b}{a}");
        bind(&mut source, expected).unwrap();
        assert_eq!(source.matches("__builtin_memcpy").count(), 2);
    }
}
