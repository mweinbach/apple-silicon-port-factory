//! A texture interval needs only two u32 slice bounds. Use the remaining
//! space for an index into this group's immutable checks and the concrete
//! table or heap slot. Resolve names only if the interval sweep finds a
//! conflict. Never walk the live descriptors a second time.
use super::{Check, Mode, Space};
use crate::metal::native::registry::Pins;
use dxil_metal::native_dxil::Binding;
use std::cmp::Ordering;

#[derive(Clone, Copy)]
pub(in crate::metal::native) enum Origin {
    Other,
    Attachment,
    Descriptor { check: u32, slot: u32 },
    CopyCandidate { check: u32, slot: u32 },
}

impl Origin {
    pub(in crate::metal::native) fn descriptor(check: usize, binding: Binding) -> Self {
        let slot = match binding {
            Binding::Table { index, .. } | Binding::Heap { index } => index,
            _ => return Self::Other,
        };
        match u32::try_from(check) {
            Ok(check) => Self::Descriptor { check, slot },
            Err(_) => Self::Other,
        }
    }

    pub(in crate::metal::native) fn copy_candidate(self) -> Self {
        match self {
            Self::Descriptor { check, slot } => Self::CopyCandidate { check, slot },
            other => other,
        }
    }

    fn describe(self, mode: Mode, group: &[Check]) -> String {
        let (check, slot) = match self {
            Self::Attachment if mode == Mode::Read => {
                return "read-only depth/stencil attachment 8".into()
            }
            Self::Attachment => return format!("{mode:?}"),
            Self::Descriptor { check, slot } | Self::CopyCandidate { check, slot } => (check, slot),
            Self::Other => return format!("{mode:?} (binding unavailable)"),
        };
        let Some(c) = group.get(check as usize) else {
            return format!("{mode:?} (binding unavailable)");
        };
        let a = &c.access;
        let (binding, base) = match a.binding {
            Binding::Table { offset, index } => {
                let Some(delta) = slot.checked_sub(index) else {
                    return format!("{mode:?} (binding unavailable)");
                };
                let register = u64::from(a.register) + u64::from(delta);
                (
                    format!(
                        "{:?}{register} space {} Table {{ offset: {offset}, index: {slot} }}",
                        a.class, a.space
                    ),
                    index,
                )
            }
            Binding::Heap { index } => (format!("{:?} Heap {{ index: {slot} }}", a.class), index),
            _ => return format!("{mode:?} (binding unavailable)"),
        };
        let selection = if c.known_index && a.count == Some(1) {
            if a.index_value.is_some() {
                "root-selected descriptor".into()
            } else {
                "fixed descriptor".into()
            }
        } else if let Some(count) = a.count {
            format!(
                "candidate in descriptor range [{base}, {})",
                u64::from(base) + u64::from(count)
            )
        } else {
            format!("candidate in descriptor range starting at {base}")
        };
        format!(
            "{mode:?} {:?} {:032x} {binding} {:?} ({selection}, shader execution unconfirmed)",
            c.stage, c.key, a.kind
        )
    }
}

#[derive(Clone, Copy)]
pub(super) enum Region {
    Buffer(u64, u64),
    Texture {
        owner: usize,
        mip: u32,
        first: u32,
        end: u32,
        origin: Origin,
    },
}

// Do not grow the sorted vector, including for large indexed ranges.
const _: () = assert!(size_of::<(Region, Mode)>() <= size_of::<(Space, u64, u64, Mode)>());

impl Region {
    // Compare the original keys directly. Expanding both compact slice
    // intervals to 64-bit buffer bounds at every comparison is expensive
    // for large descriptor ranges. Origins never break ties.
    pub(super) fn compare_start(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Buffer(a, _), Self::Buffer(b, _)) => a.cmp(b),
            (Self::Buffer(..), _) => Ordering::Less,
            (_, Self::Buffer(..)) => Ordering::Greater,
            (
                Self::Texture {
                    owner: a,
                    mip: am,
                    first: af,
                    ..
                },
                Self::Texture {
                    owner: b,
                    mip: bm,
                    first: bf,
                    ..
                },
            ) => (a, am, af).cmp(&(b, bm, bf)),
        }
    }

    pub(super) fn bounds(self) -> (Space, u64, u64) {
        match self {
            Self::Buffer(lo, hi) => (Space::Buffer, lo, hi),
            Self::Texture {
                owner,
                mip,
                first,
                end,
                ..
            } => (Space::Texture(owner, mip), first.into(), end.into()),
        }
    }

    pub(super) fn origin(self) -> Origin {
        match self {
            Self::Texture { origin, .. } => origin,
            Self::Buffer(..) => Origin::Other,
        }
    }
}

#[cold]
pub(super) fn context(
    space: Space,
    first: (Origin, Mode),
    second: (Origin, Mode),
    group: &[Check],
    keep: &Pins,
) -> String {
    let Space::Texture(owner, _) = space else {
        return String::new();
    };
    let generation = keep
        .pinned_generation(owner)
        .map_or_else(String::new, |g| format!(" {g:?}"));
    format!(
        ", texture owner={owner:#x}{generation}, {} conflicts with {}",
        first.0.describe(first.1, group),
        second.0.describe(second.1, group)
    )
}
