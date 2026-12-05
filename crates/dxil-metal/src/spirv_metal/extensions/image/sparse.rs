//! Keep each sparse instruction in a distinct typed intrinsic. Naga can
//! validate its descriptor pair, coordinates, derivatives and offset, but
//! has no sparse result type. The first field carries the instruction ID
//! across Naga. Emission must consume the entire intrinsic and obtain both
//! fields from ONE Metal sparse access. No intermediate IR is executable.

mod emit;
mod input;

use std::collections::{btree_map::Entry, BTreeMap};

use spirv::{Capability, ImageOperands, Op};

use input::{Sample, Types};

use super::{instructions, invalid, unsupported, Error, Writer};

pub(super) struct Sparse {
    sites: Vec<Site>,
}

struct Site {
    id: u32,
    function: u32,
    signed: bool,
    operands: ImageOperands,
}

impl Site {
    fn name(&self) -> String {
        format!("pfSparse{}Intrinsic", self.function)
    }
}

fn name(out: &mut Writer, id: u32, name: &str) -> Result<(), Error> {
    let mut bytes = name.as_bytes().to_vec();
    bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
    let mut args = vec![id];
    args.extend(
        bytes
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap())),
    );
    out.push(Op::Name, &args)
}

// Allocate all IDs in the final module. Accumulate declarations and
// function bodies separately so they can precede the original callers.
struct Intrinsics {
    module: Writer,
    declarations: Writer,
    functions: Writer,
    sites: Vec<Site>,
    calls: BTreeMap<u32, Vec<u32>>,
    zeros: BTreeMap<u32, u32>,
}

impl Intrinsics {
    fn add(
        &mut self,
        sample: Sample<'_>,
        signatures: &mut BTreeMap<Vec<u32>, u32>,
    ) -> Result<(), Error> {
        let ids = &mut self.module;
        let function = ids.id()?;
        let mut signature = vec![sample.pair];
        signature.extend(&sample.parameters);
        let function_ty = if let Some(&ty) = signatures.get(&signature) {
            ty
        } else {
            let ty = ids.id()?;
            signatures.insert(signature.clone(), ty);
            signature.insert(0, ty);
            self.declarations.push(Op::TypeFunction, &signature)?;
            ty
        };
        let tag = ids.id()?;
        self.declarations
            .push(Op::Constant, &[sample.code, tag, sample.id])?;
        if let Entry::Vacant(slot) = self.zeros.entry(sample.code) {
            let zero = ids.id()?;
            slot.insert(zero);
            self.declarations
                .push(Op::Constant, &[sample.code, zero, 0])?;
        }

        let body = &mut self.functions;
        let mut params = Vec::new();
        body.push(Op::Function, &[sample.pair, function, 0, function_ty])?;
        for &ty in &sample.parameters {
            let param = ids.id()?;
            params.push(param);
            body.push(Op::FunctionParameter, &[ty, param])?;
        }
        body.push(Op::Label, &[ids.id()?])?;
        let image = sample.descriptor(ids, body)?;
        let value = ids.id()?;
        let mut operands = vec![sample.color, value, image, params[0]];
        let mut call = vec![sample.pair, sample.id, function, sample.coord];
        // Keep ConstOffset in the helper as a constant. Evaluate coordinates,
        // gradients, bias and LOD at the original (possibly looping) call site.
        let mask = if let Some((&mask, rest)) = sample.args.split_first() {
            let (dynamic, offset) = rest.split_at(params.len() - 1);
            call.extend_from_slice(dynamic);
            operands.push(mask);
            operands.extend_from_slice(&params[1..]);
            operands.extend_from_slice(offset);
            ImageOperands::from_bits_retain(mask)
        } else {
            ImageOperands::empty()
        };
        body.push(sample.op, &operands)?;
        let result = ids.id()?;
        body.push(Op::CompositeConstruct, &[sample.pair, result, tag, value])?;
        body.push(Op::ReturnValue, &[result])?;
        body.push(Op::FunctionEnd, &[])?;
        if self.calls.insert(sample.id, call).is_some() {
            return Err(invalid("duplicate sparse sample ID"));
        }
        self.sites.push(Site {
            id: sample.id,
            function,
            signed: sample.signed,
            operands: mask,
        });
        Ok(())
    }
}

pub(super) fn lower(words: &mut Vec<u32>) -> Result<Sparse, Error> {
    let mut t = Types::read(words)?;
    if t.samples.is_empty() {
        return Err(unsupported(
            "SparseResidency without a supported sparse sample",
        ));
    }
    let mut helpers = Intrinsics {
        module: Writer::new(words),
        declarations: Writer::new(words),
        functions: Writer::new(words),
        sites: Vec::new(),
        calls: BTreeMap::new(),
        zeros: BTreeMap::new(),
    };
    for (op, w) in std::mem::take(&mut t.samples) {
        let sample = t.sample(op, w)?;
        if sample.id == 0 || sample.id >= words[3] {
            return Err(invalid("sparse result outside original ID bound"));
        }
        helpers.add(sample, &mut t.signatures)?;
    }
    let Intrinsics {
        module: mut out,
        declarations,
        functions,
        calls,
        zeros,
        sites,
    } = helpers;
    let declarations = declarations.finish();
    let functions = functions.finish();
    let mut named = false;
    let mut declared = false;
    for (_, op, w) in instructions(words) {
        if !named && matches!(op, Some(Op::Decorate | Op::MemberDecorate | Op::TypeVoid)) {
            for site in &sites {
                name(&mut out, site.function, &site.name())?;
            }
            named = true;
        }
        if !declared && op == Some(Op::Function) {
            out.copy(&declarations[5..]);
            out.copy(&functions[5..]);
            declared = true;
        }
        match (op, w) {
            (Some(Op::Capability), [_, cap]) if *cap == Capability::SparseResidency as u32 => {}
            // Some producers declare ImageGatherExtended for ConstOffset.
            // Retain it if any gather remains. The ordinary importer also
            // checks the operand mask of every normalized image operation.
            (Some(Op::Capability), [_, cap])
                if *cap == Capability::ImageGatherExtended as u32 && !t.has_gather => {}
            (
                Some(Op::ImageSparseSampleExplicitLod | Op::ImageSparseSampleImplicitLod),
                [_, _, id, ..],
            ) => out.push(Op::FunctionCall, &calls[id])?,
            (Some(Op::ImageSparseTexelsResident), [_, ty, id, code]) => {
                let zero = t
                    .code_types
                    .get(code)
                    .and_then(|ty| zeros.get(ty))
                    .ok_or_else(|| {
                        unsupported("expected a matching 32-bit sparse residency code")
                    })?;
                out.push(Op::IEqual, &[*ty, *id, *code, *zero])?;
            }
            _ => out.copy(w),
        }
    }
    if !named || !declared {
        return Err(invalid("missing sparse declarations or caller"));
    }
    *words = out.finish();
    Ok(Sparse { sites })
}
