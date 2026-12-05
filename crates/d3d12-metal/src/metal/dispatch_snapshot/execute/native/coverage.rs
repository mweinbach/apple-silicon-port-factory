//! A partial file is executable only with the exact native translation of
//! its original request. Check each source selection and each compiled
//! selection independently. A guarded neighbor cannot authorize an ordinary
//! read of the same register. Never enumerate a large interval per selector.

use super::*;
use dxil_metal::native_dxil::indexed;
use std::collections::BTreeMap;

struct Declaration {
    first: Slot,
    // Sorted, disjoint, half-open. Tag 9 has positive null evidence.
    missing: Vec<(u32, u32)>,
    texture_subset: bool,
    checked_texture: bool,
    covered: Vec<(u32, u32)>,
}

impl Declaration {
    fn location(&self, rs: &RootSignature, register: u32) -> Result<Location, String> {
        let layout = rs.layout();
        let delta = register - self.first.register;
        Ok(match self.first.source {
            Source::Root(i) => Location::Root {
                offset: layout.parameters[i].offset,
            },
            Source::Constants(i) => {
                let p = &layout.parameters[i];
                Location::Constants {
                    offset: p.offset,
                    words: p.size / 4,
                }
            }
            Source::Table { parameter, offset } => Location::Table {
                offset: layout.parameters[parameter].offset,
                index: offset.checked_add(delta).ok_or("table offset overflow")?,
            },
            Source::StaticSampler(i) => Location::StaticSampler {
                offset: layout
                    .static_samplers
                    .ok_or("missing static samplers")?
                    .offset,
                index: i as u32 + delta,
            },
        })
    }

    fn intersects_missing(&self, start: u32, end: u32) -> bool {
        let i = self.missing.partition_point(|&(_, hi)| hi <= start);
        self.missing.get(i).is_some_and(|&(lo, _)| lo < end)
    }

    // Return whether a fully retained UAV array needs the separate
    // original-versus-compiled proof for unselected registers.
    fn finish(mut self) -> Result<bool, String> {
        // A selector can start above the first declared register. Allow
        // gaps only after the original *and* the exact compiled program
        // independently account for the readers of this texture array.
        if self.texture_subset {
            if !self.checked_texture {
                return Err(format!("no indexed texture guard for {:?}", self.first));
            }
            return Ok(false);
        }
        self.covered.sort_unstable();
        let mut next = self.first.register;
        for (lo, hi) in self.covered {
            if lo > next {
                break;
            }
            next = next.max(hi);
        }
        if next != self.first.register + self.first.count {
            if self.first.array_uav() {
                return Ok(true);
            }
            return Err(format!(
                "incomplete native requirements for captured {:?} at {next}",
                self.first
            ));
        }
        Ok(false)
    }
}

// SSA numbers are local to each body. Match the multiset of protected
// readers by their original interval, view kind, modes and flags. Each
// one must independently resolve to the exact original location.
#[derive(PartialEq, Eq, Hash)]
struct Reader {
    space: u32,
    register: u32,
    count: u32,
    component: Option<u32>, // None for the separate raw directory
    flags: u32,
    sampled: bool,
    texel_load: bool,
    nonuniform: bool,
}

type Protected = HashMap<Reader, usize>;

fn selections(
    rs: &RootSignature,
    slots: &[Slot],
    bindings: &[Binding],
    rows: &[ResourceAccess],
) -> Result<(Protected, bool), String> {
    let mut spaces = HashMap::<_, BTreeMap<u32, Declaration>>::new();
    for (&slot, b) in slots.iter().zip(bindings) {
        let space = spaces.entry((slot.class, slot.space)).or_default();
        let d = space
            .entry(slot.first_register)
            .or_insert_with(|| Declaration {
                first: slot,
                missing: vec![],
                texture_subset: false,
                checked_texture: false,
                covered: vec![],
            });
        let Binding::Table { descriptor, .. } = b else {
            continue;
        };
        let len = match descriptor {
            Descriptor::OmittedTextures(n) => *n,
            Descriptor::UnwrittenTexture | Descriptor::UnwrittenRaw => 1,
            Descriptor::NullTextureSrv(_) => {
                d.texture_subset = true;
                continue;
            }
            _ => continue,
        };
        d.texture_subset |= slot.texture_array();
        d.missing.push((slot.register, slot.register + len));
    }

    // Validate the shared dispatch contract. Never use the merged texture
    // range to infer permission for another selection in that range.
    let texture = indexed::texture_range(rows).map_err(|e| e.to_string())?;
    let mut protected = Protected::new();
    for a in rows {
        let limit = if a.guarded_texture {
            MAX_HEAP_ENTRIES
        } else {
            MAX_SLOTS as u32
        };
        let count = a
            .count
            .filter(|&n| n != 0 && n <= limit)
            .ok_or_else(|| format!("unbounded or invalid native selection {a:?}"))?;
        let end = a
            .register
            .checked_add(count)
            .ok_or("native register overflow")?;
        if matches!(a.binding, Location::Heap { .. })
            || (a.atomic
                && !matches!(
                    a.kind,
                    Kind::Raw | Kind::Structured { .. } | Kind::TypedBuffer { .. }
                ))
        {
            return Err(format!("unsupported native access {a:?}"));
        }
        let d = spaces
            .get_mut(&(a.class, a.space))
            .and_then(|v| v.range_mut(..=a.register).next_back())
            .map(|(_, d)| d)
            .filter(|d| end <= d.first.register + d.first.count)
            .ok_or_else(|| format!("native access needs uncaptured registers {a:?}"))?;
        if !kind_matches(a.kind, d.first.psv_kind) || a.binding != d.location(rs, a.register)? {
            return Err(format!(
                "wrong native resource kind or root location for {a:?}"
            ));
        }
        if a.counter != (d.first.psv_type == 9) {
            return Err(format!("wrong native counter requirement for {a:?}"));
        }
        let checked = if d.texture_subset {
            a.guarded_texture && texture.is_some()
        } else {
            a.guarded_raw
        };
        if d.intersects_missing(a.register, end) && !checked {
            return Err(format!(
                "ordinary native selection reaches an unavailable descriptor: {a:?}"
            ));
        }
        if checked && (d.texture_subset || !d.missing.is_empty()) {
            d.checked_texture |= a.guarded_texture;
            let reader = Reader {
                space: a.space,
                register: a.register,
                count,
                component: a.kind.texture_component(),
                flags: a.flags,
                sampled: a.sampled,
                texel_load: a.texel_load,
                nonuniform: a.nonuniform,
            };
            *protected.entry(reader).or_default() += 1;
        }
        d.covered.push((a.register, end));
    }
    let mut array_gap = false;
    for d in spaces.into_values().flat_map(BTreeMap::into_values) {
        array_gap |= d.finish()?;
    }
    Ok((protected, array_gap))
}

pub(in crate::metal::dispatch_snapshot::execute) fn check(
    s: &Snapshot,
    shader: &CompiledShader,
    access: &[ResourceAccess],
) -> Result<(), String> {
    let rs = RootSignature::new_deferred(plan::signature(&s.root_signature)?);
    let slots = s.slots()?;
    let (compiled, mut array_gap) = selections(&rs, &slots, &s.bindings, access)?;
    let indexed = s.requires_indexed_replay();
    let arrays = s.checked_array_uavs(&slots);
    // A supplied access list can hide a gap by inventing a selector. Check
    // both programs independently, including in cache-only processes.
    if indexed || arrays || array_gap || slots.iter().any(|s| s.count > 1 && s.array_uav()) {
        let source = indexed::source(&s.dxil, &rs).map_err(|e| e.to_string())?;
        let (expected, original_gap) = selections(&rs, &slots, &s.bindings, &source)?;
        array_gap |= original_gap;
        if indexed && array_gap {
            return Err("cannot combine an array UAV gap with indexed replay".into());
        }
        if arrays || array_gap {
            array_uav::check(s, &slots, &rs, &source, Some(access))?;
        }
        if indexed {
            // SSA simplification can remove a repeated selector. Every distinct
            // protected interval and use must survive. For fewer occurrences,
            // reproduce the verified passes and require their entire binding
            // list, including the exact remaining SSA selectors.
            let agrees = compiled == expected
                || (compiled.len() == expected.len()
                    && compiled.iter().all(|(reader, n)| {
                        expected.get(reader).is_some_and(|original| n <= original)
                    })
                    && indexed::matches_optimized_access(&s.dxil, &rs, access)
                        .map_err(|e| e.to_string())?);
            if compiled.is_empty() || !agrees {
                return Err("guarded selections disagree with original DXIL".into());
            }
        }
    }
    if array_gap || s.requires_guarded_replay() || axis::needed(s, &slots) {
        // CompiledShader is public. Matching a key, producer or even every
        // binding row alone would allow an arbitrary library to bypass the
        // guard. Use exactly the build or trusted cache entry for this input.
        let (original, _, _) = s.compile_native_identified()?;
        if original.as_ref() != shader {
            return Err(
                "guarded replay requires the exact native artifact for the original DXIL and root"
                    .into(),
            );
        }
    }
    Ok(())
}
