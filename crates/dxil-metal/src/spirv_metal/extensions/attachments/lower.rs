//! Lower direct UniformConstant SubpassData loads in the private import copy.
//! Keep the original result IDs and control flow at each read. Removing the
//! old opaque types, pointers and load IDs also prevents an unhandled image
//! consumer from accidentally operating on a newly sampled texture.

use std::collections::{BTreeMap, BTreeSet};

use spirv::{
    BuiltIn, Capability, Decoration as D, Dim, ExecutionMode, ExecutionModel, GlslStd450Op,
    ImageOperands, Op, StorageClass,
};

use super::{
    metal::Attribute, unsupported, Attachments, Error, Extension, Input, Numeric, Options,
    Requirements, Source,
};
use crate::spirv_metal::spv::{
    edit::{string_end, Writer},
    instructions,
};

const SUBPASS: u32 = Dim::DimSubpassData as u32;
const CAP: u32 = Capability::InputAttachment as u32;
const UNIFORM: u32 = StorageClass::UniformConstant as u32;
const INPUT: u32 = StorageClass::Input as u32;
const INDEX: u32 = D::InputAttachmentIndex as u32;
const BUILTIN: u32 = D::BuiltIn as u32;
const LOCATION: u32 = D::Location as u32;
const GLSL: [u32; 4] = [
    u32::from_le_bytes(*b"GLSL"),
    u32::from_le_bytes(*b".std"),
    u32::from_le_bytes(*b".450"),
    0,
];

fn invalid(why: impl std::fmt::Display) -> Error {
    Error::InvalidInput(format!("SPIR-V input attachment: {why}"))
}

pub(in crate::spirv_metal::extensions) fn lower(
    words: &mut Vec<u32>,
    options: &Options,
    extensions: &mut Vec<Box<dyn Extension>>,
) -> Result<(), Error> {
    let mut capability = false;
    let mut subpass = false;
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::Capability), [_, CAP]) => capability = true,
            (Some(Op::TypeImage), [_, _, _, SUBPASS, ..])
            | (Some(Op::Decorate), [_, _, INDEX, ..]) => subpass = true,
            _ => {}
        }
    }
    if !subpass {
        if options != &Options::default() {
            return Err(invalid("pass options without input attachments"));
        }
        if capability {
            // Some frontends keep OpCapability after removing every input.
            // Leave all actual instructions to the ordinary checked importer.
            let mut out = Writer::new(words);
            for (_, op, w) in instructions(words) {
                if !matches!((op, w), (Some(Op::Capability), [_, CAP])) {
                    out.copy(w);
                }
            }
            *words = out.finish();
        }
        return Ok(());
    }
    if !capability {
        return Err(invalid("missing InputAttachment capability"));
    }
    let mut out = Writer::new(words);
    let mut info = Module::scan(words)?;
    let inputs = info.inputs(words, options)?;
    let mut attributes = BTreeMap::new();
    let mut flat = BTreeMap::new();
    let mut stored = false;
    for (&var, input) in &inputs {
        if let Source::FramebufferColor(slot) = input.source {
            let location = info.location()?;
            attributes.insert(location, Attribute::Color(slot, input.numeric));
            flat.insert(var, location);
        } else {
            stored = true;
        }
    }
    let new_position = if stored && info.position.is_none() {
        Some(out.id()?)
    } else {
        None
    };
    let position = info.position.or(new_position);
    let layer = if stored && options.layered {
        let id = out.id()?;
        let location = info.location()?;
        attributes.insert(location, Attribute::Layer);
        flat.insert(id, location);
        Some(id)
    } else {
        None
    };
    let glsl = if stored && info.glsl.is_none() {
        Some(out.id()?)
    } else {
        info.glsl
    };
    let mut annotated = false;
    let mut types = None;
    // Names and decorations can refer forward to opaque loads. Inspect them
    // before dropping those IDs so no dangling annotation reaches the reader.
    let mut loads = BTreeMap::new();
    let removed = |id: &u32| {
        info.images.contains(id) || info.pointers.contains_key(id) || info.handles.contains(id)
    };

    for (_, op, w) in instructions(words) {
        if !annotated && matches!(op, Some(Op::Decorate | Op::MemberDecorate)) {
            if let Some(id) = new_position {
                out.push(Op::Decorate, &[id, BUILTIN, BuiltIn::FragCoord as u32])?;
            }
            for (&id, &location) in &flat {
                out.push(Op::Decorate, &[id, LOCATION, location])?;
                out.push(Op::Decorate, &[id, D::Flat as u32])?;
            }
            annotated = true;
        }
        match (op, w) {
            (Some(Op::Capability), [_, CAP]) => {}
            (Some(Op::MemoryModel), _) if stored && info.glsl.is_none() => {
                let mut args = vec![glsl.unwrap()];
                args.extend(GLSL);
                out.push(Op::ExtInstImport, &args)?;
                out.copy(w);
            }
            (Some(Op::EntryPoint), _) => {
                let mut args = w[1..].to_vec();
                args.extend(new_position);
                for &id in flat.keys() {
                    if !info.interface.contains(&id) {
                        args.push(id);
                    }
                }
                out.push(Op::EntryPoint, &args)?;
            }
            (Some(Op::TypeImage | Op::TypePointer | Op::Name), [_, id, ..]) if removed(id) => {}
            (Some(Op::Decorate), [_, id, kind, rest @ ..]) if removed(id) => {
                // Computing at full precision is permitted. Other annotations
                // on the eliminated handles need their own implementation.
                if *kind != D::RelaxedPrecision as u32 || !rest.is_empty() {
                    return Err(unsupported(format!(
                        "decoration {kind} on opaque input handle"
                    )));
                }
            }
            // Naga looks up an unnamed int2 while splitting an array coordinate.
            // Keep the original type ID and discard just that optional debug name.
            (Some(Op::Name), [_, id, ..])
                if layer.is_some()
                    && matches!(info.def(*id, Op::TypeVector), Some([_, _, scalar, 2])
                    if info.numeric(*scalar) == Some(Numeric::Sint)) => {}
            (Some(Op::TypeArray | Op::TypeRuntimeArray | Op::TypeSampledImage), [_, _, ty, ..])
                if info.images.contains(ty) =>
            {
                return Err(unsupported("array or sampled wrapper of SubpassData"))
            }
            (Some(Op::FunctionParameter | Op::CopyObject), [_, ty, ..])
                if info.images.contains(ty) || info.pointers.contains_key(ty) =>
            {
                return Err(unsupported("indirect SubpassData parameter or copy"))
            }
            (Some(Op::Variable), [_, _, id, ..]) if inputs.contains_key(id) => {}
            (Some(Op::Decorate), [_, id, kind, ..]) if inputs.contains_key(id) => {
                match D::from_u32(*kind) {
                    Some(D::InputAttachmentIndex) => {}
                    Some(D::DescriptorSet | D::Binding) if flat.contains_key(id) => {}
                    Some(D::DescriptorSet | D::Binding | D::RelaxedPrecision) => out.copy(w),
                    // The replacement is read-only by construction.
                    Some(D::NonWritable) if w.len() == 3 => {}
                    _ => return Err(unsupported(format!("SubpassData decoration {kind}"))),
                }
            }
            (Some(Op::Decorate), [_, _, INDEX, ..]) => {
                return Err(invalid("index on a non-attachment"))
            }
            (Some(Op::Function), _) => {
                loads.clear();
                if types.is_none() {
                    types = Some(info.declare(
                        &mut out,
                        &inputs,
                        new_position,
                        layer,
                        options.layered,
                    )?);
                }
                out.copy(w);
            }
            (Some(Op::Load), [_, ty, id, var, rest @ ..])
                if info.images.contains(ty) || inputs.contains_key(var) =>
            {
                if !inputs.contains_key(var)
                    || info.image(*var)? != *ty
                    || (!rest.is_empty() && rest != [0])
                {
                    return Err(unsupported(
                        "expected a direct, ordinary input attachment load",
                    ));
                }
                loads.insert(*id, *var);
            }
            (Some(Op::ImageRead), [_, ty, result, image, coord, operands @ ..])
                if loads.contains_key(image) =>
            {
                let var = loads[image];
                let input = &inputs[&var];
                if !info.zero_coord(*coord) {
                    return Err(unsupported(
                        "SubpassData requires constant (0,0) coordinates",
                    ));
                }
                let scalar = info.defs[&info.image(var)?][2];
                if !info.vector(*ty, scalar, 4) {
                    return Err(invalid(
                        "OpImageRead result must match the four-component attachment type",
                    ));
                }
                let sample = match (input.multisampled, operands) {
                    (false, [] | [0]) => None,
                    (true, [mask, sample]) if *mask == ImageOperands::SAMPLE.bits() => Some(*sample),
                    _ => return Err(unsupported("SubpassData requires exactly Sample for multisampling and no other image operands")),
                };
                let types = types
                    .as_ref()
                    .ok_or_else(|| invalid("read outside a function"))?;
                if matches!(input.source, Source::FramebufferColor(_)) {
                    out.push(Op::Load, &[*ty, *result, var])?;
                } else {
                    let xy = types.pixel(&mut out, position.unwrap(), glsl.unwrap(), layer)?;
                    types.fetch(&mut out, var, [*ty, *result], xy, sample, input.source)?;
                }
            }
            (
                Some(Op::ImageFetch | Op::ImageQuerySamples | Op::ImageSparseRead),
                [_, _, _, image, ..],
            ) if loads.contains_key(image) => {
                return Err(unsupported("unsupported SubpassData image operation"))
            }
            (Some(Op::ImageWrite), [_, image, ..]) if loads.contains_key(image) => {
                return Err(invalid("write to input attachment"))
            }
            _ => out.copy(w),
        }
    }
    if !annotated || types.is_none() {
        return Err(invalid("missing declarations or functions"));
    }
    let mut inputs: Vec<_> = inputs.into_values().collect();
    inputs.sort_by_key(|i| (i.set, i.binding));
    extensions.push(Box::new(Attachments {
        requirements: Requirements {
            layered: options.layered,
            inputs,
        },
        attributes,
    }));
    *words = out.finish();
    Ok(())
}

#[derive(Default)]
struct Module<'a> {
    defs: BTreeMap<u32, &'a [u32]>,
    decorations: BTreeMap<(u32, u32), u32>,
    images: BTreeSet<u32>,
    pointers: BTreeMap<u32, u32>,
    handles: BTreeSet<u32>,
    locations: BTreeSet<u32>,
    interface: BTreeSet<u32>,
    glsl: Option<u32>,
    position: Option<u32>,
}

impl<'a> Module<'a> {
    fn scan(words: &'a [u32]) -> Result<Self, Error> {
        let mut m = Self::default();
        let mut entry = None;
        let mut origin = None;
        for (_, op, w) in instructions(words) {
            let mut definition = None;
            match (op, w) {
                (Some(Op::Capability), [_, cap])
                    if matches!(
                        Capability::from_u32(*cap),
                        Some(
                            Capability::FragmentDensityEXT
                                | Capability::FragmentShadingRateKHR
                                | Capability::MultiView
                        )
                    ) =>
                {
                    return Err(unsupported(
                        "multiview, density or shading rate with input attachments",
                    ))
                }
                (Some(Op::EntryPoint), [_, model, id, rest @ ..]) => {
                    if *model != ExecutionModel::Fragment as u32 || entry.replace(*id).is_some() {
                        return Err(unsupported("input attachments require one fragment entry"));
                    }
                    m.interface.extend(&rest[string_end(rest)?..]);
                }
                (Some(Op::ExecutionMode), [_, id, mode, ..]) => {
                    match ExecutionMode::from_u32(*mode) {
                        Some(ExecutionMode::OriginUpperLeft) if w.len() == 3 => origin = Some(*id),
                        Some(
                            ExecutionMode::OriginLowerLeft | ExecutionMode::PixelCenterInteger,
                        ) => {
                            return Err(unsupported("non-Vulkan input attachment pixel convention"))
                        }
                        _ => {}
                    }
                }
                (Some(Op::ExtInstImport), [_, id, name @ ..]) if name == GLSL => m.glsl = Some(*id),
                (Some(Op::Decorate), [_, id, BUILTIN, b]) => match BuiltIn::from_u32(*b) {
                    Some(BuiltIn::FragCoord) => {
                        if m.position.replace(*id).is_some() {
                            return Err(invalid("multiple FragCoord inputs"));
                        }
                    }
                    Some(
                        BuiltIn::Layer
                        | BuiltIn::ViewIndex
                        | BuiltIn::ShadingRateKHR
                        | BuiltIn::FragSizeEXT
                        | BuiltIn::FragInvocationCountEXT,
                    ) => {
                        return Err(unsupported(
                            "explicit layer, view or rate builtin with input attachments",
                        ))
                    }
                    _ => {}
                },
                (Some(Op::MemberDecorate), [_, _, _, BUILTIN, ..]) => {
                    return Err(unsupported("member builtins with input attachments"))
                }
                (Some(Op::Decorate), [_, _, LOCATION, n])
                | (Some(Op::MemberDecorate), [_, _, _, LOCATION, n]) => {
                    m.locations.insert(*n);
                }
                (Some(Op::Decorate), [_, id, kind, args @ ..])
                    if matches!(
                        D::from_u32(*kind),
                        Some(D::DescriptorSet | D::Binding | D::InputAttachmentIndex)
                    ) =>
                {
                    let [n] = args else {
                        return Err(invalid("malformed descriptor decoration"));
                    };
                    if m.decorations.insert((*id, *kind), *n).is_some() {
                        return Err(invalid("duplicate descriptor decoration"));
                    }
                }
                (Some(Op::TypeImage), [_, id, _, SUBPASS, ..]) => {
                    if !matches!(w, [_, _, _, _, 0..=2, 0, 0..=1, 2, 0]) {
                        return Err(unsupported(
                            "expected non-array SubpassData, Sampled=2, Unknown format",
                        ));
                    }
                    m.images.insert(*id);
                    definition = Some(*id);
                }
                (Some(Op::Load), [_, ty, id, ..]) if m.images.contains(ty) => {
                    m.handles.insert(*id);
                    definition = Some(*id);
                }
                (Some(Op::TypePointer), [_, id, storage, base]) if m.images.contains(base) => {
                    if *storage != UNIFORM {
                        return Err(invalid("SubpassData storage class"));
                    }
                    m.pointers.insert(*id, *base);
                    definition = Some(*id);
                }
                (
                    Some(
                        Op::TypeInt
                        | Op::TypeFloat
                        | Op::TypeVector
                        | Op::TypePointer
                        | Op::TypeImage,
                    ),
                    [_, id, ..],
                ) => definition = Some(*id),
                (
                    Some(Op::Constant | Op::ConstantNull | Op::ConstantComposite | Op::Variable),
                    [_, _, id, ..],
                ) => definition = Some(*id),
                _ => {}
            }
            if let Some(id) = definition {
                if id == 0 || id >= words[3] || m.defs.insert(id, w).is_some() {
                    return Err(invalid(format!("duplicate or out-of-bounds ID %{id}")));
                }
            }
        }
        if entry.is_none() || origin != entry {
            return Err(invalid("expected fragment OriginUpperLeft"));
        }
        if let Some(id) = m.position {
            let valid = m.interface.contains(&id) && m.def(id, Op::Variable).is_some_and(|w| {
                let [_, pointer, _, INPUT] = w else { return false };
                let Some([_, _, INPUT, vec]) = m.def(*pointer, Op::TypePointer) else { return false };
                matches!(m.def(*vec, Op::TypeVector), Some([_, _, scalar, 4]) if m.numeric(*scalar) == Some(Numeric::Float))
            });
            if !valid {
                return Err(invalid("expected a float4 FragCoord interface input"));
            }
        }
        Ok(m)
    }

    fn def(&self, id: u32, op: Op) -> Option<&[u32]> {
        self.defs
            .get(&id)
            .copied()
            .filter(|w| w[0] & 0xffff == op as u32)
    }

    fn numeric(&self, scalar: u32) -> Option<Numeric> {
        match (
            self.def(scalar, Op::TypeFloat),
            self.def(scalar, Op::TypeInt),
        ) {
            (Some([_, _, 32]), _) => Some(Numeric::Float),
            (_, Some([_, _, 32, 1])) => Some(Numeric::Sint),
            (_, Some([_, _, 32, 0])) => Some(Numeric::Uint),
            _ => None,
        }
    }

    fn vector(&self, id: u32, scalar: u32, size: u32) -> bool {
        matches!(self.def(id, Op::TypeVector), Some([_, _, s, n]) if (*s,*n) == (scalar,size))
    }

    fn zero_coord(&self, id: u32) -> bool {
        let Some(w) = self.defs.get(&id) else {
            return false;
        };
        let Some([_, _, scalar, 2]) = self.def(w[1], Op::TypeVector) else {
            return false;
        };
        if !matches!(self.numeric(*scalar), Some(Numeric::Sint | Numeric::Uint)) {
            return false;
        }
        let zero = |id| {
            matches!(self.def(id, Op::Constant), Some([_, t, _, 0]) if t == scalar)
                || matches!(self.def(id, Op::ConstantNull), Some([_, t, _]) if t == scalar)
        };
        matches!(self.def(id, Op::ConstantNull), Some([_, _, _]))
            || matches!(self.def(id, Op::ConstantComposite), Some([_, _, _, x, y]) if zero(*x) && zero(*y))
    }

    fn location(&mut self) -> Result<u32, Error> {
        let n = (0..64)
            .find(|n| !self.locations.contains(n))
            .ok_or_else(|| unsupported("no free input location for attachment lowering"))?;
        self.locations.insert(n);
        Ok(n)
    }

    fn image(&self, var: u32) -> Result<u32, Error> {
        self.def(var, Op::Variable)
            .and_then(|w| self.pointers.get(&w[1]))
            .copied()
            .ok_or_else(|| unsupported("indirect SubpassData access"))
    }

    fn inputs(&self, words: &[u32], options: &Options) -> Result<BTreeMap<u32, Input>, Error> {
        let mut inputs = BTreeMap::new();
        let mut indices = BTreeSet::new();
        let mut slots = BTreeSet::new();
        let mut seen = BTreeSet::new();
        for (_, op, w) in instructions(words) {
            let (Some(Op::Variable), [_, ty, id, ..]) = (op, w) else {
                continue;
            };
            let field = |kind: D| self.decorations.get(&(*id, kind as u32)).copied();
            let binding = field(D::DescriptorSet).zip(field(D::Binding));
            let Some(image) = self.pointers.get(ty) else {
                continue;
            };
            if !matches!(w, [_, _, _, UNIFORM])
                || (words[1] >= 0x10400 && !self.interface.contains(id))
            {
                return Err(invalid(
                    "expected a UniformConstant input attachment in the entry interface",
                ));
            }
            let (set, binding) =
                binding.ok_or_else(|| invalid("missing descriptor set or binding"))?;
            if !seen.insert((set, binding)) {
                return Err(unsupported("aliased input attachment descriptor"));
            }
            let source = options
                .sources
                .get(&(set, binding))
                .copied()
                .unwrap_or(Source::StoredColor);
            let image = self.defs[image];
            let numeric = self
                .numeric(image[2])
                .ok_or_else(|| unsupported("input attachment needs f32, i32 or u32"))?;
            let multisampled = image[6] != 0;
            let index = field(D::InputAttachmentIndex);
            if index.is_none() && source != Source::StoredDepth {
                return Err(unsupported(
                    "unnumbered input requires explicit dynamic depth mapping",
                ));
            }
            if !indices.insert(index) {
                return Err(unsupported("aliased input attachment index"));
            }
            match source {
                Source::StoredDepth if numeric != Numeric::Float => {
                    return Err(unsupported("depth input requires float"))
                }
                Source::FramebufferColor(slot)
                    if multisampled || slot >= 8 || !slots.insert(slot) =>
                {
                    return Err(unsupported(
                        "framebuffer fetch needs distinct single-sample Metal colors 0..7",
                    ))
                }
                _ => {}
            }
            inputs.insert(
                *id,
                Input {
                    set,
                    binding,
                    input_attachment_index: index,
                    numeric,
                    multisampled,
                    source,
                    texture_slot: None,
                },
            );
        }
        if inputs.is_empty() || options.sources.keys().any(|k| !seen.contains(k)) {
            return Err(unsupported(
                "missing direct input attachment descriptor for pass",
            ));
        }
        // In particular a tile input leaves the texture namespace. Do not
        // let an aliased source descriptor silently acquire its old identity.
        for (&(id, kind), &set) in &self.decorations {
            if kind == D::DescriptorSet as u32
                && !inputs.contains_key(&id)
                && self
                    .decorations
                    .get(&(id, D::Binding as u32))
                    .is_some_and(|b| seen.contains(&(set, *b)))
            {
                return Err(unsupported("input attachment aliases another descriptor"));
            }
        }
        Ok(inputs)
    }
}

// Existing scalar/vector types must be reused, including the type shared by
// multiple Vulkan variables whose selected Metal views differ (e.g. depth
// and color). Emit all new declarations after the original global section.
struct Declarations<'a> {
    out: &'a mut Writer,
    ids: BTreeMap<(Op, Vec<u32>), u32>,
}

impl Declarations<'_> {
    fn ty(&mut self, op: Op, operands: &[u32]) -> Result<u32, Error> {
        let key = (op, operands.to_vec());
        if let Some(&id) = self.ids.get(&key) {
            return Ok(id);
        }
        let id = self.out.id()?;
        let mut args = vec![id];
        args.extend_from_slice(operands);
        self.out.push(op, &args)?;
        self.ids.insert(key, id);
        Ok(id)
    }

    fn variable(&mut self, id: u32, storage: u32, ty: u32) -> Result<(), Error> {
        let ptr = self.ty(Op::TypePointer, &[storage, ty])?;
        self.out.push(Op::Variable, &[ptr, id, storage])
    }
}

fn value(out: &mut Writer, op: Op, ty: u32, operands: &[u32]) -> Result<u32, Error> {
    let id = out.id()?;
    let mut args = vec![ty, id];
    args.extend_from_slice(operands);
    out.push(op, &args)?;
    Ok(id)
}

struct Types {
    float4: u32,
    float2: u32,
    int2: u32,
    int3: u32,
    int: u32,
    uint: u32,
    lod: u32,
    depth: Option<(u32, u32, u32)>,
    textures: BTreeMap<u32, u32>,
}

impl Module<'_> {
    fn declare(
        &self,
        out: &mut Writer,
        inputs: &BTreeMap<u32, Input>,
        position: Option<u32>,
        layer: Option<u32>,
        layered: bool,
    ) -> Result<Types, Error> {
        let mut d = Declarations {
            out,
            ids: BTreeMap::new(),
        };
        for (&id, &w) in &self.defs {
            if let Some(
                op @ (Op::TypeInt
                | Op::TypeFloat
                | Op::TypeVector
                | Op::TypePointer
                | Op::TypeImage),
            ) = Op::from_u32(w[0] & 0xffff)
            {
                d.ids.insert((op, w[2..].to_vec()), id);
            }
        }
        let float = d.ty(Op::TypeFloat, &[32])?;
        let float4 = d.ty(Op::TypeVector, &[float, 4])?;
        let float2 = d.ty(Op::TypeVector, &[float, 2])?;
        let int = d.ty(Op::TypeInt, &[32, 1])?;
        let uint = d.ty(Op::TypeInt, &[32, 0])?;
        let int2 = d.ty(Op::TypeVector, &[int, 2])?;
        let int3 = d.ty(Op::TypeVector, &[int, 3])?;
        let lod = value(d.out, Op::Constant, int, &[0])?;
        if let Some(id) = position {
            d.variable(id, INPUT, float4)?;
        }
        if let Some(id) = layer {
            d.variable(id, INPUT, uint)?;
        }
        let mut depth = None;
        let mut textures = BTreeMap::new();
        for (&var, input) in inputs {
            let scalar = self.defs[&self.image(var)?][2];
            if matches!(input.source, Source::FramebufferColor(_)) {
                let ty = d.ty(Op::TypeVector, &[scalar, 4])?;
                d.variable(var, INPUT, ty)?;
                continue;
            }
            let is_depth = input.source == Source::StoredDepth;
            if is_depth && depth.is_none() {
                depth = Some((
                    float,
                    value(d.out, Op::Constant, float, &[0])?,
                    value(d.out, Op::Constant, float, &[1.0_f32.to_bits()])?,
                ));
            }
            let ty = d.ty(
                Op::TypeImage,
                &[
                    scalar,
                    Dim::Dim2D as u32,
                    is_depth as u32,
                    layered as u32,
                    input.multisampled as u32,
                    1,
                    0,
                ],
            )?;
            d.variable(var, UNIFORM, ty)?;
            textures.insert(var, ty);
        }
        Ok(Types {
            float4,
            float2,
            int2,
            int3,
            int,
            uint,
            lod,
            depth,
            textures,
        })
    }
}

impl Types {
    fn pixel(
        &self,
        out: &mut Writer,
        position: u32,
        glsl: u32,
        layer: Option<u32>,
    ) -> Result<u32, Error> {
        let p = value(out, Op::Load, self.float4, &[position])?;
        let xy = value(out, Op::VectorShuffle, self.float2, &[p, p, 0, 1])?;
        let xy = value(
            out,
            Op::ExtInst,
            self.float2,
            &[glsl, GlslStd450Op::Floor as u32, xy],
        )?;
        let xy = value(out, Op::ConvertFToS, self.int2, &[xy])?;
        if let Some(layer) = layer {
            let index = value(out, Op::Load, self.uint, &[layer])?;
            let index = value(out, Op::Bitcast, self.int, &[index])?;
            value(out, Op::CompositeConstruct, self.int3, &[xy, index])
        } else {
            Ok(xy)
        }
    }

    fn fetch(
        &self,
        out: &mut Writer,
        var: u32,
        [ty, result]: [u32; 2],
        xy: u32,
        sample: Option<u32>,
        source: Source,
    ) -> Result<(), Error> {
        let tex = value(out, Op::Load, self.textures[&var], &[var])?;
        let (mask, index) = match sample {
            Some(index) => (ImageOperands::SAMPLE.bits(), index),
            None => (ImageOperands::LOD.bits(), self.lod),
        };
        if source == Source::StoredDepth {
            // Naga splats the scalar depth fetch for SPIR-V. Retain D in R
            // and apply Vulkan image component substitution to the other lanes.
            let (float, zero, one) = self.depth.unwrap();
            let rgba = value(out, Op::ImageFetch, ty, &[tex, xy, mask, index])?;
            let r = value(out, Op::CompositeExtract, float, &[rgba, 0])?;
            out.push(Op::CompositeConstruct, &[ty, result, r, zero, zero, one])
        } else {
            out.push(Op::ImageFetch, &[ty, result, tex, xy, mask, index])
        }
    }
}
