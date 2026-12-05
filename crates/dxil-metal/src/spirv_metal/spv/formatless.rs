//! Metal storage texture signatures encode the scalar class and access.
//! Vulkan can leave the view format to descriptor binding time. Use a typed
//! carrier solely inside Naga and disclose the original absence of a format.

use std::collections::{BTreeMap, BTreeSet};

use spirv::{Dim, ImageFormat as F, StorageClass};

use super::{
    extensions::{Extension, ExtensionOutput},
    instructions, unsupported, Error, Op, D,
};
use crate::spirv_metal::{ImageClass, MetalBindingType, MetalSlot, StorageFormat};

struct Images(BTreeMap<(u32, u32), F>);

impl Extension for Images {
    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        let mut views = Vec::new();
        for r in &mut out.bindings.resources {
            let (set, binding) = (r.source.space, r.source.slot);
            let Some(&f) = self.0.get(&(set, binding)) else {
                continue;
            };
            let (
                MetalSlot::Texture(index),
                MetalBindingType::Texture {
                    class: ImageClass::Storage { format, .. },
                    ..
                },
            ) = (r.slot, r.ty)
            else {
                return Err(unsupported(
                    "formatless descriptor lost its storage image type",
                ));
            };
            let scalar = match (f, format) {
                (F::Rgba32f, StorageFormat::Rgba32Float) => "Float",
                (F::Rgba32i, StorageFormat::Rgba32Sint) => "Sint",
                (F::Rgba32ui, StorageFormat::Rgba32Uint) => "Uint",
                _ => return Err(unsupported("formatless storage image scalar mismatch")),
            };
            r.formatless = true;
            views.push(format!(
                r#"{{"set":{set},"binding":{binding},"texture":{index},"sample_type":"{scalar}"}}"#
            ));
        }
        out.requirements.insert(
            "formatless_storage.v1".into(),
            format!(r#"{{"views":[{}]}}"#, views.join(",")),
        );
        Ok(())
    }
}

pub(super) fn lower(
    words: &mut [u32],
    extensions: &mut Vec<Box<dyn Extension>>,
) -> Result<(), Error> {
    if !instructions(words)
        .any(|(_, op, w)| matches!((op, w), (Some(Op::TypeImage), [_, _, _, _, _, _, 0, 2, 0])))
    {
        return Ok(());
    }
    let mut scalars = BTreeMap::new();
    let mut images = BTreeMap::new();
    let mut edits = Vec::new();
    let mut pointers = BTreeMap::new();
    let mut sets = BTreeMap::new();
    let mut bindings = BTreeMap::new();
    let mut views = BTreeMap::new();
    let mut identified = BTreeSet::new();
    for (at, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::TypeFloat), [_, id, 32]) => {
                scalars.insert(*id, F::Rgba32f);
            }
            (Some(Op::TypeInt), [_, id, 32, sign]) => {
                scalars.insert(*id, if *sign == 0 { F::Rgba32ui } else { F::Rgba32i });
            }
            (Some(Op::TypeImage), [_, id, t, dim, _, _, 0, 2, 0]) if *dim == Dim::Dim2D as u32 => {
                let f = *scalars
                    .get(t)
                    .ok_or_else(|| unsupported("formatless image scalar width"))?;
                images.insert(*id, f);
                edits.push((at + 8, f));
            }
            (Some(Op::TypeArray | Op::TypeRuntimeArray), [_, _, ty, ..])
                if images.contains_key(ty) =>
            {
                return Err(unsupported("array of formatless images"))
            }
            (Some(Op::TypePointer), [_, ptr, s, ty])
                if *s == StorageClass::UniformConstant as u32 && images.contains_key(ty) =>
            {
                pointers.insert(*ptr, *ty);
            }
            (Some(Op::Decorate), [_, id, d, n]) if *d == D::DescriptorSet as u32 => {
                sets.insert(*id, *n);
            }
            (Some(Op::Decorate), [_, id, d, n]) if *d == D::Binding as u32 => {
                bindings.insert(*id, *n);
            }
            (Some(Op::Variable), [_, ptr, id, ..]) if pointers.contains_key(ptr) => {
                let (&set, &binding) = sets
                    .get(id)
                    .zip(bindings.get(id))
                    .ok_or_else(|| unsupported("unbound formatless image"))?;
                let image = pointers[ptr];
                if views.insert((set, binding), images[&image]).is_some() {
                    return Err(unsupported("aliased formatless images"));
                }
                identified.insert(image);
            }
            _ => {}
        }
    }
    if edits.is_empty() {
        return Ok(());
    }
    if images.len() != identified.len() {
        return Err(unsupported("formatless image without a direct descriptor"));
    }
    for (at, f) in edits {
        words[at] = f as u32;
    }
    extensions.push(Box::new(Images(views)));
    Ok(())
}
