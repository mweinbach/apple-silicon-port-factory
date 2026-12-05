//! Native replay has the same final admission as a live dispatch. Additionally
//! prove coverage against the captured DXIL and recreate the original D3D
//! views, including facts (such as stride) absent from their Metal bytes.

use super::*;
use dxil_metal::native_dxil::{Binding as Location, ResourceKind as Kind};
use std::cell::Cell;

thread_local! {
    static REGISTER: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn registering_native_replay() -> bool {
    REGISTER.get()
}

// A process may already have selected MSC for reference work. Only the
// private resources created and dropped during this call need registration.
pub(super) fn registered<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            REGISTER.set(self.0);
        }
    }
    let _restore = Restore(REGISTER.replace(true));
    f()
}

fn kind_matches(kind: Kind, psv: u32) -> bool {
    matches!(
        (kind, psv),
        (Kind::Texture2d { .. }, 2)
            | (Kind::Texture3d { .. }, 4)
            | (Kind::TextureCube { .. }, 5)
            | (Kind::Texture2dArray { .. }, 7)
            | (Kind::TextureCubeArray { .. }, 9)
            | (Kind::TypedBuffer { .. }, 10)
            | (Kind::Raw, 11)
            | (Kind::Structured { .. }, 12)
            | (Kind::ConstantBuffer { .. }, 13)
            | (Kind::Sampler, 14)
    )
}

/// A recorded zero with no write is neither a null SRV nor evidence that
/// the original never read it. The candidate must guard the exact register
/// and root location. Ordinary overlapping users still go through queue
/// admission. A successful completion proves non-use only on this dispatch.
pub(super) fn check_unwritten(
    s: &Snapshot,
    slots: &[Slot],
    rs: &RootSignature,
    shader: Option<&CompiledShader>,
) -> Result<(), String> {
    if s.unwritten_raw_slots() == 0 {
        return Ok(());
    }
    let Some(NativeBindings::Dxil(rows)) = shader.and_then(|s| s.native_bindings.as_ref()) else {
        return Err("unwritten raw slot requires guarded native replay".into());
    };
    let guard = dxil_metal::native_dxil::indexed_raw::contract(rows)
        .map_err(|e| e.to_string())?
        .ok_or("native shader lacks an indexed raw guard")?;
    let Location::Table {
        offset: root,
        index,
    } = guard.binding
    else {
        return Err("expected a guarded descriptor table".into());
    };
    let layout = rs.layout();
    for (slot, binding) in slots.iter().zip(&s.bindings) {
        if !matches!(
            binding,
            Binding::Table {
                descriptor: Descriptor::UnwrittenRaw,
                ..
            }
        ) {
            continue;
        }
        let covered = match (slot.source, slot.register.checked_sub(guard.register)) {
            (Source::Table { parameter, offset }, Some(n)) => {
                slot.class == guard.class
                    && slot.space == guard.space
                    && n < guard.count.unwrap_or(0)
                    && layout.parameters[parameter as usize].offset == root
                    && index.checked_add(n) == Some(offset)
            }
            _ => false,
        };
        if !covered {
            return Err(format!(
                "unwritten raw slot outside the native guard: {slot:?}"
            ));
        }
    }
    Ok(())
}

pub(super) fn coverage(slots: &[Slot], access: &[ResourceAccess]) -> Result<(), String> {
    let by_register: HashMap<_, _> = slots
        .iter()
        .map(|s| ((s.class, s.space, s.register), (s.psv_kind, s.psv_type == 9)))
        .collect();
    let mut checked = HashSet::new();
    for a in access {
        let count = a
            .count
            .filter(|&n| n > 0 && n as usize <= MAX_SLOTS)
            .ok_or_else(|| format!("unbounded or invalid native selection {a:?}"))?;
        // For typed buffer atomics the checked queue verifies signedness,
        // the exact R32 word range and any aliases on the relocated views.
        if matches!(a.binding, Location::Heap { .. })
            || (a.atomic && !matches!(a.kind, Kind::Raw | Kind::Structured { .. } | Kind::TypedBuffer { .. }))
        {
            return Err(format!("unsupported native access {a:?}"));
        }
        for n in 0..count {
            let register = a
                .register
                .checked_add(n)
                .ok_or("native register overflow")?;
            let key = (a.class, a.space, register);
            let &(psv, counter) = by_register
                .get(&key)
                .ok_or_else(|| format!("native access needs uncaptured {key:?}"))?;
            if !kind_matches(a.kind, psv) {
                return Err(format!("wrong native resource kind for {key:?}"));
            }
            if a.counter != counter {
                return Err(format!("wrong native counter requirement for {key:?}"));
            }
            checked.insert(key);
        }
    }
    // A missing span in cached metadata is indistinguishable here from a
    // proven dead register. Require full coverage, even for sparse selections.
    if let Some(key) = by_register.keys().find(|key| !checked.contains(*key)) {
        return Err(format!(
            "incomplete native requirements for captured {key:?}"
        ));
    }
    Ok(())
}

// Check private sampler descriptions before creating any states. Metal
// may intern a rejected comparison sampler with a valid ordinary sampler.
// Publishing that ambiguity to the live registry would invalidate a later
// run of the original. The queue still checks the final IDs and biases.
pub(super) fn samplers(
    s: &Snapshot,
    rs: &RootSignature,
    slots: &[Slot],
    access: &[ResourceAccess],
) -> Result<(), String> {
    let mut checked = vec![];
    for (slot, b) in slots.iter().zip(&s.bindings) {
        let d = match (slot.source, b) {
            (Source::StaticSampler(i), Binding::Embedded) => {
                binding::static_sampler_desc(&rs.desc().static_samplers[i])
            }
            (
                _,
                Binding::Table {
                    descriptor: Descriptor::Sampler(words),
                    ..
                },
            ) => unsafe { std::mem::transmute::<[u32; 13], views::SamplerDesc>(*words) },
            _ => continue,
        };
        let fact =
            crate::metal::native::sampler_fact(&d).map_err(|e| format!("{slot:?}: {e}"))?;
        for a in access.iter().filter(|a| {
            a.class == slot.class
                && a.space == slot.space
                && slot
                    .register
                    .checked_sub(a.register)
                    .is_some_and(|n| a.count.is_some_and(|count| n < count))
        }) {
            if a.comparison != fact.comparison || a.zero_bias && d.mip_lod_bias != 0. {
                return Err(format!(
                    "{slot:?}: sampler filter or bias disagrees with native access"
                ));
            }
            fact.check_lod(
                a,
                dxil_metal::ShaderStage::Compute,
                dxil_metal::ShaderProducer::NativeDxil,
                views::sampler_metadata(&d, true),
            ).map_err(|e| format!("{slot:?}: {e}"))?;
        }
        checked.push(d);
    }
    for d in checked {
        // Reference replay may already have cached the state outside this
        // registration scope. Register it even on a cache hit.
        crate::metal::native::note_sampler(&d, &*views::sampler_state(&d)?);
    }
    Ok(())
}

// Older recordings and the default converter use the unswizzled Metal
// depth view. Adapt only its missing channels for native. Recreate still
// has to match the resulting physical slot exactly, including ranges and
// metadata. Never infer the D3D view from a bare Metal depth format.
pub(super) fn single_depth(slot: Slot, d: &Descriptor) -> Option<Descriptor> {
    let Descriptor::Texture { resource, view, metadata, origin: Some(ViewDesc::Explicit(w)) } = *d else {
        return None;
    };
    if slot.class != Class::Srv
        || view.ty != MTLTextureType::Type2D.0
        || view.swizzle != crate::metal::resource::SWIZZLE_IDENTITY
        || !views::single_depth_srv(MTLPixelFormat(view.format), w[0], w[1], w[2])
    {
        return None;
    }
    Some(Descriptor::Texture {
        resource,
        view: ViewKey { swizzle: views::DEPTH_SRV_SWIZZLE, ..view },
        metadata,
        origin: Some(ViewDesc::Explicit(w)),
    })
}

pub(super) fn recreate(
    snapshot: &Snapshot,
    rs: &RootSignature,
    slot: Slot,
    desc: &Descriptor,
    images: &[Image],
    expected: [u8; ENTRY],
) -> Result<views::Encoded, String> {
    if slot.class == Class::Cbv {
        return Ok(views::Encoded::plain(expected));
    }
    let (resource, origin) = match desc {
        Descriptor::OmittedTextures(_) | Descriptor::UnwrittenTexture | Descriptor::NullTextureSrv(_) => {
            return Err("texture subset requires guarded native replay".into())
        }
        Descriptor::Sampler(_) => return Err("sampler in resource heap".into()),
        Descriptor::UnwrittenRaw => return Err("unwritten raw slot needs a guarded table".into()),
        Descriptor::NullBufferSrv(_) => return Err("null SRV needs a managed null write".into()),
        Descriptor::Buffer {
            resource, origin, ..
        }
        | Descriptor::Texture {
            resource, origin, ..
        } => (*resource, *origin),
    };
    let r = Some(&images[resource as usize].resource);
    let uav = slot.class == Class::Uav;
    let origin =
        origin.ok_or("missing or ambiguous original D3D view, recapture with view descriptions")?;
    let bytes = match origin {
        ViewDesc::Default => None,
        ViewDesc::Explicit(words) => {
            Some(std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]))
        }
    };
    if ViewDesc::from_d3d(uav, bytes.as_ref()) != Some(origin) {
        return Err("invalid original D3D view description".into());
    }
    let entry = if slot.psv_type == 9 {
        let (Descriptor::Buffer { texture: Some(t), .. }, ViewDesc::Explicit(words)) = (desc, origin) else {
            return Err("counter replay requires the original structured UAV and its backing view".into());
        };
        // The captured element offset belongs to the counter texture. Do
        // not infer the D3D offset from the data pointer or silently override
        // a conflicting description. Rebuilding through the live encoder
        // also records the stride and both owners for final queue admission.
        // Validation requires exactly bias + 1 R32Uint elements.
        let bias = t.view.elements.checked_sub(1).ok_or("empty counter texture")?;
        let offset = u64::from(words[6]) | (u64::from(words[7]) << 32);
        if bias.checked_mul(4).and_then(|n| t.view.offset.checked_add(n)) != Some(offset) {
            return Err("original UAV counter offset differs from captured view".into());
        }
        let counter = &images[t.resource as usize].resource;
        // A zero override makes the encoder use CounterOffsetInBytes.
        views::encode_uav(r, Some((counter, 0)), bytes.as_ref())?
    } else if uav {
        views::encode_uav(r, None, bytes.as_ref())?
    } else if matches!((desc, origin),
        (Descriptor::Texture { view, .. }, ViewDesc::Explicit([22, _, 0x1688, ..]))
            if view.format == MTLPixelFormat::X32_Stencil8.0 && view.swizzle == 0x0000_0200
    ) {
        // Earlier identity X32 views returned (0, stencil, 0, 0).
        // Keep the recorded Metal swizzle exactly. A private force-zero W
        // descriptor is equivalent only if the original DXIL cannot read W.
        let mask = dxil_metal::native_dxil::compute_texture_load_components(
            &snapshot.dxil,
            rs,
            slot.space,
            slot.register,
        )
        .map_err(|e| format!("cannot verify legacy stencil component use: {e}"))?;
        if mask & 8 != 0 {
            return Err("legacy stencil view has zero alpha but the shader reads W. Recapture this dispatch".into());
        }
        let mut legacy = bytes.ok_or("missing legacy stencil SRV")?;
        const RGB_ZERO_ALPHA: u32 = 0x1000 | (4 << 9) | (2 << 6) | (1 << 3);
        legacy[8..12].copy_from_slice(&RGB_ZERO_ALPHA.to_le_bytes());
        eprintln!(
            "dispatch replay preserving legacy stencil zero alpha for t{} space {} (verified component mask {mask:#x})",
            slot.register, slot.space,
        );
        views::encode_srv(r, Some(&legacy))?
    } else {
        views::encode_srv(r, bytes.as_ref())?
    };
    if entry.bytes != expected {
        return Err("recreated D3D view differs from relocated Metal descriptor".into());
    }
    Ok(entry)
}
