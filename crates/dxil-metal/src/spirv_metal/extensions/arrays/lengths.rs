//! Per-descriptor byte lengths for blocks ending in runtime arrays.
//!
//! Naga 30.0.1 emits one inline length array per such global. Its
//! put_dynamic_array_max_index selects the right descriptor for arrayLength
//! and Restrict. Its put_bounds_checks instead uses the *data* subscript as
//! a descriptor subscript for ReadZeroSkipWrite. Repair precisely that writer
//! form and make the length array indirect. Require the complete size layout,
//! entry signature, typed table slot, guarded access and both subscripts to
//! agree. A different writer shape must fail closed.

use std::ops::Range;

use super::*;
use crate::spirv_metal::{BoundsCheckPolicy, RuntimeArray};

fn shape() -> Error {
    unsupported("unrecognized Metal descriptor length or guarded access")
}

fn unique<'a>(s: &'a str, pattern: &str) -> Result<(&'a str, &'a str), Error> {
    let (a, b) = s.split_once(pattern).ok_or_else(shape)?;
    if b.contains(pattern) {
        return Err(shape());
    }
    Ok((a, b))
}

fn ident(s: &str) -> Result<&str, Error> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(shape());
    }
    Ok(s)
}

/// Naga emits a single signature and uniquely names globals across helper
/// functions. Resolve the table variable via the *assigned Metal slot* in
/// that entry. Check the wrapper, pointee and trailing array declaration.
fn target<'a>(source: &'a str, signature: &'a str, slot: u8) -> Result<(&'a str, &'a str), Error> {
    unique(
        source,
        "template <typename T>\nstruct NagaArgumentBufferWrapper {\n    T inner;\n};",
    )?;
    let (decl, _) = unique(signature, &format!(" [[buffer({slot})]]"))?;
    let decl = decl
        .rsplit('\n')
        .next()
        .ok_or_else(shape)?
        .trim_start_matches([',', ' ']);
    let rest = decl
        .strip_prefix("device NagaArgumentBufferWrapper<device ")
        .ok_or_else(shape)?;
    let (block, var) = rest.split_once("*>* ").ok_or_else(shape)?;
    let block = ident(block.strip_prefix("const ").unwrap_or(block))?;
    let (_, rest) = unique(source, &format!("struct {block} {{\n"))?;
    let fields = rest.split_once("\n};").ok_or_else(shape)?.0;
    let last = fields
        .lines()
        .rev()
        .find(|l| !l.trim_start().starts_with("char _pad"))
        .ok_or_else(shape)?;
    let (ty, field) = last
        .trim()
        .strip_suffix(';')
        .ok_or_else(shape)?
        .split_once(' ')
        .ok_or_else(shape)?;
    let (def, _) = unique(source, &format!(" {}[1];", ident(ty)?))?;
    if !def
        .rsplit('\n')
        .next()
        .is_some_and(|s| s.starts_with("typedef "))
    {
        return Err(shape());
    }
    Ok((ident(var)?, ident(field)?))
}

/// Split after a matched subscript, allowing a nested, already emitted index.
fn subscript(s: &str) -> Result<(&str, &str), Error> {
    let mut depth = 1usize;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 && i != 0 {
                    return Ok((&s[..i], &s[i + 1..]));
                }
            }
            b';' | b'{' | b'}' | b'\n' => return Err(shape()),
            _ => {}
        }
    }
    Err(shape())
}

/// Skip only the remaining conjunctions in Naga's bounds predicate. The
/// first operation of the success branch must be this exact table access.
/// Do not search ahead for a convenient match in another branch or line.
fn success(s: &str) -> Result<&str, Error> {
    let mut depth = 0usize;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' | b'[' => depth += 1,
            b')' | b']' if depth != 0 => depth -= 1,
            b'?' if depth == 0 => return Ok(s[i + 1..].trim_start()),
            b')' if depth == 0 => {
                return Ok(s[i..].strip_prefix(") {\n").ok_or_else(shape)?.trim_start())
            }
            b';' | b'{' | b'}' | b'\n' | b':' if depth == 0 => return Err(shape()),
            _ => {}
        }
    }
    Err(shape())
}

struct Tail<'a> {
    var: &'a str,
    field: &'a str,
    count: u32,
    size: u32,
    layout: RuntimeArray,
}

impl Tail<'_> {
    fn edits(
        &self,
        source: &str,
        member: &str,
        policy: BoundsCheckPolicy,
        edits: &mut Vec<(Range<usize>, String)>,
    ) -> Result<(), Error> {
        let RuntimeArray { offset, stride, .. } = self.layout;
        let lookup = format!("_buffer_sizes.{member}[");
        for (pos, _) in source.match_indices(&lookup) {
            let (index, rest) = subscript(&source[pos + lookup.len()..])?;
            let Some(next) = rest.strip_prefix(" != 0u") else {
                // arrayLength and Restrict are correct once the size field
                // points to complete-stride lengths. Verify the arithmetic.
                if !rest.starts_with(&format!(" - {offset} - {}) / {stride}", self.size)) {
                    return Err(shape());
                }
                continue;
            };
            if policy != BoundsCheckPolicy::ReadZeroSkipWrite {
                return Err(shape());
            }
            let index = if let Some(expr) = index
                .strip_prefix("unsigned(")
                .and_then(|s| s.strip_suffix(')'))
            {
                expr
            } else {
                index
                    .strip_suffix('u')
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or_else(shape)?
            };
            let before = format!("uint({index}) < {} && ", self.count);
            if !source[..pos].ends_with(&before) {
                return Err(shape());
            }
            let access = success(next)?
                .strip_prefix(self.var)
                .and_then(|s| s.strip_prefix('['))
                .ok_or_else(shape)?;
            let (selector, rest) = subscript(access)?;
            let tail = rest
                .strip_prefix(&format!(".inner->{}[", self.field))
                .ok_or_else(shape)?;
            let (actual, _) = subscript(tail)?;
            if actual != index {
                return Err(shape());
            }
            // Naga expressions used as indices are side-effect-free. Loads,
            // calls and atomics have already been sequenced by the IR writer.
            let predicate = format!(
                "uint({index}) < (({lookup}unsigned({selector})] - {offset}u) / {stride}u)"
            );
            edits.push((pos - before.len()..source.len() - next.len(), predicate));
        }
        Ok(())
    }
}

pub(super) fn lower(out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
    if !out
        .bindings
        .resources
        .iter()
        .any(|r| r.descriptor_array.is_some() && r.runtime_array.is_some())
    {
        return Ok(());
    }
    let source = out.msl_source.as_str();
    let (_, entry) = unique(source, &format!(" {}(\n", out.metal_function_name))?;
    let signature = entry.split_once("\n) {").ok_or_else(shape)?.0;
    let slot = out.bindings.sizes_buffer.ok_or_else(shape)?;
    unique(
        signature,
        &format!("constant _mslBufferSizes& _buffer_sizes [[buffer({slot})]]"),
    )?;
    let mut old = String::from("struct _mslBufferSizes {\n");
    let mut new = old.clone();
    let mut edits = Vec::new();
    let module = out.prepared.module();
    let mut ordinal = 0;
    let mut word = 0u32;
    for (h, g) in module.global_variables.iter() {
        let inner = &module.types[g.ty].inner;
        if !inner.needs_host_buffer_byte_size(&module.types) {
            continue;
        }
        let rb = out.prepared.original_binding(g.binding.ok_or_else(shape)?);
        let resource = out
            .bindings
            .resources
            .iter_mut()
            .find(|r| r.source.space == rb.group && r.source.slot == rb.binding);
        let member = format!("size{}", h.index());
        if let TypeInner::BindingArray { base, size } = *inner {
            let r = resource.ok_or_else(shape)?;
            let MetalSlot::Buffer(table) = r.slot else {
                return Err(shape());
            };
            let count = match size {
                ArraySize::Constant(n) => n.get(),
                ArraySize::Dynamic => u32::MAX,
                _ => return Err(shape()),
            };
            let TypeInner::Struct { ref members, .. } = module.types[base].inner else {
                return Err(shape());
            };
            let last = members.last().ok_or_else(shape)?;
            let TypeInner::Array {
                base,
                size: ArraySize::Dynamic,
                stride,
            } = module.types[last.ty].inner
            else {
                return Err(shape());
            };
            let a = r.runtime_array.as_mut().ok_or_else(shape)?;
            if (a.size_index, a.offset, a.stride) != (ordinal, last.offset, stride) {
                return Err(shape());
            }
            let (var, field) = target(source, signature, table)?;
            let size = module.types[base].inner.size(module.to_ctx());
            Tail {
                var,
                field,
                count,
                size,
                layout: *a,
            }
            .edits(source, &member, out.options.bounds, &mut edits)?;
            old.push_str(&format!("    uint {member}[{count}];\n"));
            new.push_str(&format!("    device const uint* {member};\n"));
            word = word.next_multiple_of(2);
            a.size_index = word;
            word += 2;
        } else {
            if let Some(r) = resource {
                let a = r.runtime_array.as_mut().ok_or_else(shape)?;
                if a.size_index != ordinal {
                    return Err(shape());
                }
                a.size_index = word;
            }
            let field = format!("    uint {member};\n");
            old.push_str(&field);
            new.push_str(&field);
            word += 1;
        }
        ordinal += 1;
    }
    if ordinal != out.bindings.sizes_word_count {
        return Err(shape());
    }
    old.push_str("};");
    new.push_str("};");
    let (before, _) = unique(source, &old)?;
    edits.push((before.len()..before.len() + old.len(), new));
    edits.sort_by_key(|(r, _)| r.start);
    let mut end = source.len();
    for (range, replacement) in edits.into_iter().rev() {
        if range.end > end {
            return Err(shape());
        }
        end = range.start;
        out.msl_source.replace_range(range, &replacement);
    }
    out.bindings.sizes_word_count = word.next_multiple_of(2);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_correct_the_corresponding_guarded_access() {
        let t = Tail {
            var: "table",
            field: "values",
            count: 7,
            size: 4,
            layout: RuntimeArray {
                size_index: 0,
                offset: 16,
                stride: 4,
            },
        };
        let src="uint(j) < 7 && _buffer_sizes.size3[unsigned(j)] != 0u && uint(d) < 7 ? table[d].inner->values[j] : DefaultConstructible()";
        let edit = |s: &str| {
            let mut edits = vec![];
            t.edits(s, "size3", BoundsCheckPolicy::ReadZeroSkipWrite, &mut edits)?;
            Ok::<_, Error>(edits)
        };
        let edits = edit(src).unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(
            edits[0].1,
            "uint(j) < ((_buffer_sizes.size3[unsigned(d)] - 16u) / 4u)"
        );
        for (from, to) in [
            ("table", "other"),
            ("values", "unknown"),
            ("[j]", "[k]"),
            ("unsigned(j)", "unsigned(d)"),
            ("< 7", "< 6"),
            (" ? table", " ? other : table"),
        ] {
            assert!(edit(&src.replacen(from, to, 1)).is_err());
        }
    }
}
