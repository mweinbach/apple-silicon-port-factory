//! Result-bearing image exchange. Naga's ImageAtomic is a statement with
//! no result and does not support Exchange. Carry a private intrinsic with
//! typed read/write effects through optimization. Its IR describes the
//! transfer of values, not concurrency. Emission must bind every surviving
//! intrinsic to a single native texture atomic before returning any code.
//! No ordinary image read/write sequence is executable as an exchange.

use spirv::{Dim, ImageFormat as F, Scope, StorageClass as Space};
use std::collections::{BTreeMap, BTreeSet};

use super::{
    edit::{string, Writer},
    extensions::{Extension, ExtensionOutput},
    instructions, unsupported, Error, Op, D,
};
use crate::spirv_metal::{
    BoundsCheckPolicy, ImageClass, MetalBindingType, MetalSlot, ResourceAccess, ShaderCapabilities,
    StorageAccess, StorageFormat,
};

const PREFIX: &str = "pf_image_exchange_";

struct Intrinsic {
    function: u32,
    signature: u32,
    image: u32,
    variable: u32,
    scalar: u32,
    coordinate: u32,
    vector: u32,
    signed: bool,
    descriptor: (u32, u32),
}

impl Intrinsic {
    fn name(&self) -> String {
        format!("{PREFIX}{}x", self.function)
    }

    fn effect_signature(&self, out: &mut Writer) -> Result<(), Error> {
        let (image, xy, value) = (out.id()?, out.id()?, out.id()?);
        out.push(
            Op::Function,
            &[self.scalar, self.function, 0, self.signature],
        )?;

        out.push(Op::FunctionParameter, &[self.coordinate, xy])?;
        out.push(Op::FunctionParameter, &[self.scalar, value])?;
        let label = out.id()?;
        out.push(Op::Label, &[label])?;
        out.push(Op::Load, &[self.image, image, self.variable])?;
        let old = out.value(Op::ImageRead, self.vector, &[image, xy])?;
        let next = out.value(Op::CompositeConstruct, self.vector, &[value; 4])?;
        out.push(Op::ImageWrite, &[image, xy, next])?;
        let result = out.value(Op::CompositeExtract, self.scalar, &[old, 0])?;
        out.push(Op::ReturnValue, &[result])?;
        out.push(Op::FunctionEnd, &[])
    }

    fn native(&self, source: &mut String, bounds: BoundsCheckPolicy) -> Result<(), Error> {
        let scalar = if self.signed { "int" } else { "uint" };
        let bad = || {
            unsupported(format!(
                "cannot resolve unique typed Metal intrinsic {}",
                self.name()
            ))
        };
        let signature = format!("\n{scalar} {}(", self.name());
        if source.matches(&signature).count() != 1 {
            return Err(bad());
        }
        let args = source.find(&signature).ok_or_else(bad)? + signature.len();
        let start = args + source[args..].find('{').ok_or_else(bad)?;
        let params = source[args..start]
            .trim_end()
            .strip_suffix(')')
            .ok_or_else(bad)?;
        let texture = format!("metal::texture2d<{scalar}, metal::access::read_write>");
        let (fields, image) = params.split_once(&texture).ok_or_else(bad)?;
        let image = image.trim();
        let (coord, value) = fields
            .trim_end()
            .strip_suffix(',')
            .and_then(|s| s.split_once(','))
            .ok_or_else(bad)?;
        let (coord, value) = (coord.trim(), value.trim());
        let coord = coord
            .strip_prefix("metal::int2 ")
            .or_else(|| coord.strip_prefix("metal::uint2 "))
            .ok_or_else(bad)?;
        let value = value
            .strip_prefix(scalar)
            .and_then(|v| v.strip_prefix(' '))
            .ok_or_else(bad)?;
        for name in [image, coord, value] {
            if name.is_empty()
                || name == "pf_xy"
                || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return Err(bad());
            }
        }
        let mut depth = 0;
        let mut end = None;
        for (i, b) in source.as_bytes()[start..].iter().enumerate() {
            match b {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(start + i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end.ok_or_else(bad)?;
        let mut body =
            format!("{{\n    metal::uint2 pf_xy = static_cast<metal::uint2>({coord});\n");
        match bounds {
            BoundsCheckPolicy::ReadZeroSkipWrite => body.push_str(&format!(
                "    if (pf_xy.x >= {image}.get_width() || pf_xy.y >= {image}.get_height()) return 0;\n"
            )),
            BoundsCheckPolicy::Restrict => body.push_str(&format!(
                "    pf_xy = metal::min(pf_xy, metal::uint2({image}.get_width(), {image}.get_height()) - 1u);\n"
            )),
            BoundsCheckPolicy::Unchecked => {}
        }
        body.push_str(&format!(
            "    return {image}.atomic_exchange(pf_xy, metal::{scalar}4({value}, 0, 0, 1)).x;\n}}"
        ));
        source.replace_range(start..end, &body);
        Ok(())
    }
}

struct Exchange(Vec<Intrinsic>);

impl Extension for Exchange {
    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        // Naga sanitizes all source names. A collision must never cause the
        // wrong function to be replaced or leave a suffixed signature behind.
        let reserved: BTreeSet<_> = self.0.iter().map(Intrinsic::name).collect();
        if out
            .msl_source
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|s| s.starts_with(PREFIX) && !reserved.contains(s))
        {
            return Err(unsupported("ambiguous Metal image exchange name"));
        }
        let mut views = BTreeSet::new();
        for op in &self.0 {
            let name = op.name();
            if !out
                .prepared
                .module()
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some(name.as_str()))
            {
                if out.msl_source.contains(&name) {
                    return Err(unsupported("unresolved image exchange intrinsic"));
                }
                continue;
            }
            if out.msl.naga_lang_version < (3, 1)
                || !out
                    .options
                    .effective_capabilities()
                    .contains(ShaderCapabilities::TEXTURE_ATOMIC)
            {
                return Err(unsupported(
                    "image exchange requires MSL 3.1 and texture atomics",
                ));
            }
            op.native(out.msl_source, out.options.bounds)?;
            let mut active = false;
            for r in &mut out.bindings.resources {
                let key = (r.source.space, r.source.slot);
                if op.descriptor != key {
                    continue;
                }
                let (
                    MetalSlot::Texture(texture),
                    MetalBindingType::Texture {
                        class: ImageClass::Storage { format, access },
                        ..
                    },
                ) = (r.slot, &mut r.ty)
                else {
                    return Err(unsupported("image exchange lost its texture slot"));
                };
                let expected = if op.signed {
                    StorageFormat::R32Sint
                } else {
                    StorageFormat::R32Uint
                };
                if *format != expected
                    || !access.contains(StorageAccess::LOAD | StorageAccess::STORE)
                {
                    return Err(unsupported(
                        "image exchange requires a read/write R32 integer texture",
                    ));
                }
                *access |= StorageAccess::ATOMIC;
                r.access |= ResourceAccess::ATOMIC | ResourceAccess::READ | ResourceAccess::WRITE;
                views.insert(format!(
                    r#"{{"set":{},"binding":{},"texture":{texture},"format":"{expected:?}"}}"#,
                    key.0, key.1
                ));
                active = true;
            }
            if !active {
                return Err(unsupported("image exchange without a live descriptor"));
            }
        }
        let views = views.into_iter().collect::<Vec<_>>().join(",");
        let requirement = format!(
            r#"{{"usage":["ShaderRead","ShaderWrite","ShaderAtomic"],"views":[{views}],"scope":"device","ordering":"relaxed"}}"#
        );
        out.requirements
            .insert("image_exchange.v1".into(), requirement);
        Ok(())
    }
}

pub(in crate::spirv_metal) fn lower(
    words: &mut Vec<u32>,
    extensions: &mut Vec<Box<dyn Extension>>,
) -> Result<(), Error> {
    if !instructions(words).any(|(_, op, _)| op == Some(Op::ImageTexelPointer)) {
        return Ok(());
    }
    let mut out = Writer::new(words);
    let mut ints = BTreeMap::new();
    let mut vectors = BTreeMap::new();
    let mut new_vectors = Vec::new();
    let mut images = BTreeMap::new();
    let mut pointers = BTreeMap::new();
    let mut globals = BTreeMap::new();
    let mut sets = BTreeMap::new();
    let mut bindings = BTreeMap::new();
    let mut constants = BTreeMap::new();
    let mut values = BTreeMap::new();
    let mut texels = BTreeMap::new();
    let mut signatures = BTreeMap::new();
    let mut calls = BTreeMap::new();
    let mut new_signatures = Vec::new();
    let mut helpers = BTreeMap::<(u32, u32), Intrinsic>::new();
    let bad = || unsupported("expected direct R32 integer 2D device-scope relaxed image exchange");
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::Name), [_, _, name @ ..]) if string(name)?.starts_with(PREFIX) => {
                return Err(unsupported("reserved image exchange intrinsic name"))
            }
            (Some(Op::Decorate), [_, id, d, n]) if *d == D::DescriptorSet as u32 => {
                sets.insert(*id, *n);
            }
            (Some(Op::Decorate), [_, id, d, n]) if *d == D::Binding as u32 => {
                bindings.insert(*id, *n);
            }
            (Some(Op::TypeInt), [_, id, 32, s]) => {
                ints.insert(*id, *s == 1);
            }
            (Some(Op::TypeVector), [_, id, t, n]) => {
                vectors.insert((*t, *n), *id);
            }
            (Some(Op::TypeFunction), [_, id, result, coord, value]) if result == value => {
                signatures.insert((*result, *coord), *id);
            }
            (Some(Op::TypeImage), [_, id, t, dim, _, 0, 0, 2, f])
                if *dim == Dim::Dim2D as u32
                    && matches!(F::from_u32(*f), Some(F::R32ui | F::R32i)) =>
            {
                images.insert(*id, (*t, *f == F::R32i as u32));
            }
            (Some(Op::TypePointer), [_, id, s, t]) => {
                pointers.insert(*id, (*s, *t));
            }
            (Some(Op::Variable), [_, ptr, id, ..]) => {
                globals.insert(*id, *ptr);
            }
            (Some(Op::Constant), [_, t, id, v]) if ints.contains_key(t) => {
                constants.insert(*id, *v);
            }
            (Some(Op::ImageTexelPointer), [_, ptr, id, image, coord, sample]) => {
                let (space, scalar) = *pointers.get(ptr).ok_or_else(bad)?;
                let (storage, ty) = *globals
                    .get(image)
                    .and_then(|p| pointers.get(p))
                    .ok_or_else(bad)?;
                let (component, signed) = *images.get(&ty).ok_or_else(bad)?;
                let coordinate = *values.get(coord).ok_or_else(bad)?;
                if space != Space::Image as u32
                    || storage != Space::UniformConstant as u32
                    || component != scalar
                    || ints.get(&scalar) != Some(&signed)
                    || constants.get(sample) != Some(&0)
                    || !ints
                        .keys()
                        .any(|&t| vectors.get(&(t, 2)) == Some(&coordinate))
                {
                    return Err(bad());
                }
                texels.insert(*id, (*image, *coord, ty, scalar, coordinate, signed));
            }
            (Some(Op::AtomicExchange), [_, t, id, p, scope, semantics, value])
                if texels.contains_key(p) =>
            {
                let (image, coord, ty, scalar, coordinate, signed) = texels[p];
                if *t != scalar
                    || constants.get(scope) != Some(&(Scope::Device as u32))
                    || constants.get(semantics) != Some(&0)
                {
                    return Err(bad());
                }
                let key = (image, coordinate);
                if let std::collections::btree_map::Entry::Vacant(e) = helpers.entry(key) {
                    let vector = match vectors.get(&(scalar, 4)) {
                        Some(&v) => v,
                        None => {
                            let v = out.id()?;
                            vectors.insert((scalar, 4), v);
                            new_vectors.push([v, scalar, 4]);
                            v
                        }
                    };
                    let signature = match signatures.get(&(scalar, coordinate)) {
                        Some(&id) => id,
                        None => {
                            let id = out.id()?;
                            signatures.insert((scalar, coordinate), id);
                            new_signatures.push([id, scalar, coordinate, scalar]);
                            id
                        }
                    };
                    e.insert(Intrinsic {
                        function: out.id()?,
                        signature,
                        image: ty,
                        variable: image,
                        scalar,
                        coordinate,
                        vector,
                        signed,
                        descriptor: (
                            *sets.get(&image).ok_or_else(bad)?,
                            *bindings.get(&image).ok_or_else(bad)?,
                        ),
                    });
                }
                calls.insert(*id, (helpers[&key].function, coord, *value));
            }
            (
                Some(
                    Op::Load
                    | Op::CompositeConstruct
                    | Op::CompositeExtract
                    | Op::VectorShuffle
                    | Op::Bitcast
                    | Op::ConvertFToS
                    | Op::ConvertFToU
                    | Op::SConvert
                    | Op::UConvert
                    | Op::IAdd
                    | Op::ISub
                    | Op::CopyObject
                    | Op::Phi
                    | Op::Select
                    | Op::FunctionParameter
                    | Op::FunctionCall
                    | Op::ConstantComposite
                    | Op::ConstantNull,
                ),
                [_, ty, id, ..],
            ) => {
                values.insert(*id, *ty);
            }
            _ => {}
        }
    }
    if helpers.is_empty() {
        return Err(bad());
    }
    let mut named = false;
    let mut defined = false;
    for (_, op, w) in instructions(words) {
        if !named
            && (matches!(op, Some(Op::Decorate | Op::MemberDecorate))
                || op.is_some_and(Op::is_type))
        {
            for h in helpers.values() {
                let mut name = h.name().into_bytes();
                name.push(0);
                name.resize(name.len().next_multiple_of(4), 0);
                let mut args = vec![h.function];
                args.extend(
                    name.chunks_exact(4)
                        .map(|b| u32::from_le_bytes(b.try_into().unwrap())),
                );
                out.push(Op::Name, &args)?;
            }
            named = true;
        }
        if !defined && op == Some(Op::Function) {
            for v in &new_vectors {
                out.push(Op::TypeVector, v)?;
            }
            for signature in &new_signatures {
                out.push(Op::TypeFunction, signature)?;
            }
            for h in helpers.values() {
                h.effect_signature(&mut out)?;
            }
            defined = true;
        }
        match (op, w) {
            (Some(Op::TypePointer), [_, _, s, _]) if *s == Space::Image as u32 => continue,
            (Some(Op::ImageTexelPointer), _) => continue,
            (Some(Op::Name), [_, id, ..])
                if texels.contains_key(id)
                    || pointers
                        .get(id)
                        .is_some_and(|(s, _)| *s == Space::Image as u32) =>
            {
                continue
            }
            (Some(Op::AtomicExchange), [_, ty, id, ..]) if calls.contains_key(id) => {
                let (function, coord, value) = calls[id];
                out.push(Op::FunctionCall, &[*ty, *id, function, coord, value])?;
                continue;
            }
            // Texel pointers can only feed atomics. Any unhandled use now
            // refers to an undefined ID and fails import. Don't match IDs
            // against unrelated literal operands such as shuffle indices.
            _ => {}
        }
        out.copy(w);
    }
    *words = out.finish();
    extensions.push(Box::new(Exchange(helpers.into_values().collect())));
    Ok(())
}
