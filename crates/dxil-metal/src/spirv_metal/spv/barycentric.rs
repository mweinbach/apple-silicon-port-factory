//! Naga 30 counts both interpolation forms as a single built-in when
//! checking duplicates. Metal accepts both attributes in one stage. Reserve
//! one unused IR location for the second argument, validate its exact type,
//! and consume it in the checked triangle adapter during emission. There is no
//! matching producer varying for that location.

use std::collections::{BTreeMap, BTreeSet};

use naga::{
    Binding, BuiltIn, Interpolation, Module, Sampling, Scalar, ShaderStage, TypeInner, VectorSize,
};

use super::{invalid, unsupported, Error};

const PERSPECTIVE: Binding = Binding::BuiltIn(BuiltIn::Barycentric { perspective: true });
const LINEAR: Binding = Binding::BuiltIn(BuiltIn::Barycentric { perspective: false });

pub(super) fn lower(module: &mut Module) -> Result<BTreeMap<String, u32>, Error> {
    let mut slots = BTreeMap::new();
    for ep in &mut module.entry_points {
        let args = &mut ep.function.arguments;
        if ep.stage != ShaderStage::Fragment || !args.iter().any(|a| a.binding == Some(PERSPECTIVE))
        {
            continue;
        }
        let Some(index) = args.iter().position(|a| a.binding == Some(LINEAR)) else {
            continue;
        };
        if args.iter().filter(|a| a.binding == Some(LINEAR)).count() != 1
            || !matches!(
                module.types[args[index].ty].inner,
                TypeInner::Vector {
                    size: VectorSize::Tri,
                    scalar: Scalar::F32
                }
            )
        {
            return Err(invalid(
                "duplicate or mistyped nonperspective barycentric input",
            ));
        }
        let mut used = BTreeSet::new();
        for a in args.iter() {
            if let Some(Binding::Location { location, .. }) = a.binding {
                used.insert(location);
            }
            if a.binding.is_none() {
                return Err(unsupported("unflattened paired barycentric interface"));
            }
        }
        let location = (0..u32::MAX)
            .find(|i| !used.contains(i))
            .ok_or_else(|| unsupported("no free barycentric IR location"))?;
        args[index].binding = Some(Binding::Location {
            location,
            interpolation: Some(Interpolation::Linear),
            sampling: Some(Sampling::Center),
            blend_src: None,
            per_primitive: false,
        });
        slots.insert(ep.name.clone(), location);
    }
    Ok(slots)
}
