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

pub(super) fn coverage(slots: &[Slot], access: &[ResourceAccess]) -> Result<(), String> {
    let by_register: HashMap<_, _> =
        slots.iter().map(|s| ((s.class, s.space, s.register), s.psv_kind)).collect();
    let mut checked = HashSet::new();
    for a in access {
        let count = a
            .count
            .filter(|&n| n > 0 && n as usize <= MAX_SLOTS)
            .ok_or_else(|| format!("unbounded or invalid native selection {a:?}"))?;
        if matches!(a.binding, Location::Heap { .. })
            || (a.atomic && !matches!(a.kind, Kind::Raw | Kind::Structured { .. }))
        {
            return Err(format!("unsupported native access {a:?}"));
        }
        for n in 0..count {
            let register = a.register.checked_add(n).ok_or("native register overflow")?;
            let key = (a.class, a.space, register);
            let &psv =
                by_register.get(&key).ok_or_else(|| format!("native access needs uncaptured {key:?}"))?;
            if !kind_matches(a.kind, psv) {
                return Err(format!("wrong native resource kind for {key:?}"));
            }
            checked.insert(key);
        }
    }
    // A missing span in cached metadata is indistinguishable here from a
    // proven dead register. Require full coverage, even for sparse selections.
    if let Some(key) = by_register.keys().find(|key| !checked.contains(*key)) {
        return Err(format!("incomplete native requirements for captured {key:?}"));
    }
    Ok(())
}

// The sampler may already be cached from reference replay, before this
// scope enabled registration. Register the actual state even on a cache hit.
pub(super) fn sampler(d: &views::SamplerDesc) -> Result<(), String> {
    crate::metal::native::note_sampler(d, &*views::sampler_state(d)?);
    Ok(())
}

pub(super) fn recreate(
    slot: Slot,
    desc: &Descriptor,
    images: &[Image],
    expected: [u8; ENTRY],
) -> Result<(), String> {
    if slot.class == Class::Cbv {
        return Ok(());
    }
    let (resource, origin) = match desc {
        Descriptor::Sampler(words) => {
            return sampler(&unsafe { std::mem::transmute::<[u32; 13], views::SamplerDesc>(*words) });
        }
        Descriptor::Buffer { resource, origin, .. } | Descriptor::Texture { resource, origin, .. } => {
            (*resource, *origin)
        }
    };
    if slot.psv_type == 9 {
        return Err("native replay does not admit counter UAVs".into());
    }
    let r = Some(&images[resource as usize].resource);
    let uav = slot.class == Class::Uav;
    let origin = origin.ok_or("missing or ambiguous original D3D view, recapture with view descriptions")?;
    let bytes = match origin {
        ViewDesc::Default => None,
        ViewDesc::Explicit(words) => {
            Some(unsafe { std::mem::transmute::<[u32; 10], [u8; 40]>(words.map(u32::to_le)) })
        }
    };
    if ViewDesc::from_d3d(uav, bytes.as_ref()) != Some(origin) {
        return Err("invalid original D3D view description".into());
    }
    let entry = if uav { views::uav_entry(r, bytes.as_ref())? } else { views::srv_entry(r, bytes.as_ref())? };
    if entry != expected {
        return Err("recreated D3D view differs from relocated Metal descriptor".into());
    }
    Ok(())
}
