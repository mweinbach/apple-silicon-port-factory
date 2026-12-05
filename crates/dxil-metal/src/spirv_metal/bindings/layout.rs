//! Verify every host-visible type, including extension-generated IR. The
//! pinned writer emits native C arrays (ignoring IR stride), adds explicit
//! inter-member and tail padding, and packs a three-vector only when tight.

use super::{unsupported, AddressSpace, BTreeSet, Error, FunctionInfo, TypeInner};

pub(in crate::spirv_metal) fn check(
    module: &naga::Module,
    uses: &FunctionInfo,
    layout: &naga::proc::Layouter,
) -> Result<(), Error> {
    let mut todo: Vec<_> = module
        .global_variables
        .iter()
        .filter_map(|(id, g)| {
            (!uses[id].is_empty()
                && matches!(
                    g.space,
                    AddressSpace::Uniform | AddressSpace::Storage { .. } | AddressSpace::Immediate
                ))
            .then_some(g.ty)
        })
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(t) = todo.pop() {
        if !seen.insert(t) {
            continue;
        }
        match &module.types[t].inner {
            TypeInner::BindingArray { base, .. } => todo.push(*base),
            TypeInner::Array { base, stride, .. } => {
                let native = layout[*base].to_stride();
                if *stride != native {
                    return Err(unsupported(format!(
                        "Metal array stride {native} differs from required {stride}"
                    )));
                }
                todo.push(*base);
            }
            TypeInner::Struct { members, span } => {
                for (i, m) in members.iter().enumerate() {
                    let end = members.get(i + 1).map_or(*span, |next| next.offset);
                    let available = end
                        .checked_sub(m.offset)
                        .ok_or_else(|| unsupported("overlapping Metal block members"))?;
                    let l = layout[m.ty];
                    let tight = matches!(
                        module.types[m.ty].inner,
                        TypeInner::Vector {
                            size: naga::VectorSize::Tri,
                            scalar: naga::Scalar { width: 2 | 4, .. }
                        }
                    ) && available == l.size;
                    let (align, size) = if tight {
                        (l.size / 3, l.size)
                    } else {
                        (l.alignment * 1, l.to_stride())
                    };
                    if m.offset % align != 0 || available < size {
                        return Err(unsupported(format!("Metal cannot place block member {i} at {} in {available} bytes (alignment {align}, size {size})",m.offset)));
                    }
                    todo.push(m.ty);
                }
            }
            _ => {}
        }
    }
    Ok(())
}
