//! Naga always materializes the image sample before returning the pair.
//! Match only that complete helper, including the instruction tag, and
//! preserve its typed sampler call arguments and any struct padding.

use std::collections::BTreeSet;

use naga::{Expression as E, Handle, Literal, Module, SampleLevel, Statement};
use spirv::ImageOperands as I;

use super::super::{residency, Extension, ExtensionOutput, SparseImage, SPARSE_TEXTURE};
use super::{invalid, unsupported, Error, Site, Sparse};
use crate::spirv_metal::MetalSlot;

fn shape() -> Error {
    unsupported("sparse intrinsic identity or result shape changed")
}

impl Site {
    fn resources(&self, m: &Module) -> Result<[naga::ResourceBinding; 2], Error> {
        // Require the same unique, typed intrinsic after every lowering.
        // A missing name alone cannot prove that a call was dead.
        let name = self.name();
        let mut matches = m
            .functions
            .iter()
            .filter(|(_, f)| f.name.as_ref() == Some(&name));
        let (_, f) = matches.next().ok_or_else(shape)?;
        if matches.next().is_some() {
            return Err(shape());
        }
        let Some(Statement::Return { value: Some(value) }) = f.body.last() else {
            return Err(shape());
        };
        let E::Compose { ref components, .. } = f.expressions[*value] else {
            return Err(shape());
        };
        let [tag, sample] = components.as_slice() else {
            return Err(shape());
        };
        let tag = match f.expressions[*tag] {
            E::Constant(c) => &m.global_expressions[m.constants[c].init],
            ref other => other,
        };
        let expected = if self.signed {
            Literal::I32(self.id as i32)
        } else {
            Literal::U32(self.id)
        };
        if !matches!(tag, E::Literal(n) if *n == expected) {
            return Err(shape());
        }
        let E::ImageSample {
            image,
            sampler,
            coordinate,
            level,
            offset,
            gather: None,
            depth_ref: None,
            array_index: None,
            clamp_to_edge: false,
        } = f.expressions[*sample]
        else {
            return Err(shape());
        };
        let param = |h, index| matches!(f.expressions[h], E::FunctionArgument(i) if i == index);
        let mode = self.operands - I::CONST_OFFSET;
        let count = match level {
            SampleLevel::Auto if mode.is_empty() => 1,
            SampleLevel::Exact(v) if mode == I::LOD && param(v, 1) => 2,
            SampleLevel::Bias(v) if mode == I::BIAS && param(v, 1) => 2,
            SampleLevel::Gradient { x, y } if mode == I::GRAD && param(x, 1) && param(y, 2) => 3,
            _ => return Err(shape()),
        };
        if !param(coordinate, 0)
            || f.arguments.len() != count
            || offset.is_some() != self.operands.contains(I::CONST_OFFSET)
        {
            return Err(shape());
        }
        let binding = |h: Handle<E>| match f.expressions[h] {
            E::GlobalVariable(g) => m.global_variables[g].binding.ok_or_else(shape),
            _ => Err(shape()),
        };
        Ok([binding(image)?, binding(sampler)?])
    }

    fn rewrite(&self, msl: &mut String) -> Result<(), Error> {
        let name = self.name();
        // A sanitized source name collision or a writer rename must fail
        // closed. Require the exact definition, separate from invocations.
        if msl.match_indices(&name).any(|(at, _)| {
            !msl[at + name.len()..].starts_with('(')
                || msl[..at]
                    .bytes()
                    .next_back()
                    .is_some_and(|b| b == b'_' || b.is_ascii_alphanumeric())
        }) {
            return Err(shape());
        }
        let suffix = format!(" {name}(");
        let mut defs = msl.lines().filter_map(|line| {
            let ty = line.strip_suffix(&suffix)?;
            identifier(ty).then_some((line, ty))
        });
        let (decl, ty) = defs.next().ok_or_else(shape)?;
        if defs.next().is_some() {
            return Err(shape());
        }
        let start = msl.find(&format!("\n{decl}\n")).ok_or_else(shape)? + 1;
        let (params, rest) = msl[start..].split_once("\n) {\n").ok_or_else(shape)?;
        if params.contains(['{', '}', ';']) {
            return Err(shape());
        }
        let body_start = msl.len() - rest.len();
        let (body, _) = rest.split_once("\n}").ok_or_else(shape)?;
        let (sample, result) = body.split_once('\n').ok_or_else(shape)?;
        let (var, call) = sample
            .trim()
            .strip_prefix("metal::float4 ")
            .and_then(|s| s.split_once(" = "))
            .ok_or_else(shape)?;
        let (texture, args) = call.split_once(".sample(").ok_or_else(shape)?;
        let (sampler, _) = args.split_once(", ").ok_or_else(shape)?;
        let mut signature = params
            .lines()
            .skip(1)
            .map(|p| p.trim().trim_end_matches(','));
        let texture_arg = format!("metal::texture2d<float, metal::access::sample> {texture}");
        let sampler_arg = format!("metal::sampler {sampler}");
        if !identifier(sampler)
            || !signature.clone().any(|s| s == texture_arg)
            || !signature.any(|s| s == sampler_arg)
        {
            return Err(shape());
        }
        if !identifier(var)
            || !identifier(texture)
            || !args.ends_with(");")
            || args[..args.len() - 1].contains([';', '{', '}'])
            || args.contains(".sample(")
        {
            return Err(shape());
        }
        let (code, suffix) = if self.signed {
            ("int", "")
        } else {
            ("uint", "u")
        };
        let padding = ["", "{}, "]
            .into_iter()
            .find(|pad| {
                result.trim() == format!("return {ty} {{{}{suffix}, {pad}{var}}};", self.id)
            })
            .ok_or_else(shape)?;
        let replacement = format!(
            "    auto {var} = {texture}.sparse_sample({args}\n    return {ty} {{{code}(!{var}.resident()), {padding}{var}.value()}};"
        );
        msl.replace_range(body_start..body_start + body.len(), &replacement);
        Ok(())
    }
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl Extension for Sparse {
    fn after_import(&self, m: &mut Module) -> Result<(), Error> {
        for site in &self.sites {
            site.resources(m)?;
        }
        Ok(())
    }

    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        if out.msl.naga_lang_version < (2, 3) {
            return Err(unsupported(
                "native sparse sampling requires Metal 2.3 or later",
            ));
        }
        let module = out.prepared.module();
        let mut pairs = BTreeSet::new();
        for site in &self.sites {
            let [texture, sampler] = site.resources(module)?;
            let slot = |rb, image: bool| {
                let src = out.prepared.original_binding(rb);
                out.bindings
                    .resources
                    .iter()
                    .find_map(|b| {
                        if (b.source.space, b.source.slot) != (src.group, src.binding) {
                            return None;
                        }
                        match (image, b.slot) {
                            (true, MetalSlot::Texture(i)) | (false, MetalSlot::Sampler(i)) => {
                                Some((src.group, src.binding, i))
                            }
                            _ => None,
                        }
                    })
                    .ok_or_else(|| invalid("missing sparse texture or sampler binding"))
            };
            let (set, binding, texture) = slot(texture, true)?;
            let (sampler_set, sampler_binding, sampler) = slot(sampler, false)?;
            pairs.insert(SparseImage {
                set,
                binding,
                texture,
                sampler_set,
                sampler_binding,
                sampler,
            });
            site.rewrite(out.msl_source)?;
        }
        out.requirements.insert(
            SPARSE_TEXTURE.into(),
            residency::encode(pairs.into_iter().collect())?,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_complete_tagged_definition_can_be_rewritten() {
        let site = Site {
            id: 47,
            function: 19,
            signed: false,
            operands: I::LOD,
        };
        let source = r#"
Result pfSparse19Intrinsic(
    metal::float2 uv,
    float lod,
    metal::texture2d<float, metal::access::sample> img,
    metal::sampler s
) {
    metal::float4 v = img.sample(s, uv, metal::level(lod));
    return Result {47u, {}, v};
}
"#;
        let mut msl = source.to_owned();
        site.rewrite(&mut msl).unwrap();
        assert!(msl.contains("img.sparse_sample(s, uv, metal::level(lod))"));
        assert!(msl.contains("uint(!v.resident()), {}, v.value()"));
        assert!(site.rewrite(&mut msl).is_err());
        for mut bad in [
            source.repeat(2),
            source.replace("47u", "48u"),
            source.replace("pfSparse19Intrinsic", "pfSparse19Intrinsic_1"),
            source.replace("metal::sampler s", "metal::sampler other"),
            source.replace("img.sample", "other.sample"),
            source.replace("return Result", "side_effect(); return Result"),
            source.replace("metal::float4 v", "metal::int4 v"),
        ] {
            let copy = bad.clone();
            assert!(site.rewrite(&mut bad).is_err());
            assert_eq!(bad, copy);
        }
    }
}
