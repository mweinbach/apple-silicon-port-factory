//! Private arguments for direct indexed SRV reads. Build once per operation
//! from the final managed writes. Never inspect selector data on the CPU.
use super::{
    aliases::Aliases,
    guarded::{self, Shared},
    record::{Check, Source},
    registry::{resource_heap::Read, Pins, Registry},
    Group, GroupKind,
};
use dxil_metal::{
    native_dxil::{
        indexed::{Dispatch, Page, FAILED, MARKER, STARTED},
        indexed_raw::View,
        Binding,
    },
    runtime::DescriptorTableEntry as Slot,
};
use objc2_metal::MTLBuffer;
use std::sync::Arc;

pub(in crate::metal) struct Arguments {
    buffer: Shared,
    offset: usize,
    root: u64,
}

// The checked compiler contract puts raw first and proves all marked
// texture rows share a table, rebasing, kind and upper bound. The lowest
// register covers them all. Recording checks each original root mapping.
fn directories(checks: &[Check]) -> impl Iterator<Item = &Check> + Clone {
    [
        checks.iter().find(|c| c.access.guarded_raw),
        checks
            .iter()
            .filter(|c| c.access.guarded_texture)
            .min_by_key(|c| c.access.register),
    ]
    .into_iter()
    .flatten()
}

pub(super) fn record(group: &mut Group, checks: &[Check], root: u64) -> Result<u64, String> {
    let dirs = directories(checks);
    let check = dirs.clone().next().ok_or("missing indexed SRV table")?;
    let Binding::Table { offset, .. } = check.access.binding else {
        return Err("expected an indexed SRV table".into());
    };
    if root == 0
        || group.kind != GroupKind::Compute
        || group.projection.is_some()
        || group.inactive.is_some()
        || group.indexed.is_some()
    {
        return Err("invalid indexed dispatch arguments".into());
    }
    let offset = offset as usize;
    let buffer = Shared::new(offset + dirs.count() * size_of::<Dispatch>())?;
    let address = buffer.0.gpuAddress();
    group.indexed = Some(Arc::new(Arguments {
        buffer,
        offset,
        root,
    }));
    Ok(address)
}

type Status = [u32; 2];

struct Report {
    // Both allocations stay resident through GPU completion, even if the
    // recording is destroyed. A failed batch drops its unpublished payload.
    _arguments: Arc<Arguments>,
    payload: Shared,
    kind: &'static str,
    key: u128,
    space: u32,
    register: u32,
    count: u32,
    index: u32,
    denied: Vec<(u32, &'static str)>,
}

impl guarded::Report for Report {
    fn check(&self) -> Result<(), String> {
        // Only after ordered queue completion or synchronous timing feedback.
        let status = unsafe {
            self.payload
                .0
                .contents()
                .as_ptr()
                .cast::<Status>()
                .read_volatile()
        };
        let Some(reg) = failed_register(status)
            .map_err(|e| format!("native compute {:032x}: {e}", self.key))?
        else {
            return Ok(());
        };
        let location = match reg.checked_sub(self.register).filter(|&i| i < self.count) {
            Some(i) => {
                let why = self
                    .denied
                    .binary_search_by_key(&i, |&(n, _)| n)
                    .map_or("no tracked compatible write", |n| self.denied[n].1);
                format!("table slot {}: {why}", self.index + i)
            }
            None => format!(
                "outside the checked range starting at t{} ({} entries)",
                self.register, self.count
            ),
        };
        Err(format!(
            "native compute {:032x} rejected indexed {} SRV t{reg} space {}, {location}",
            self.key, self.kind, self.space
        ))
    }
}

fn failed_register([flags, register]: Status) -> Result<Option<u32>, String> {
    if flags == STARTED && register == 0 {
        Ok(None)
    } else if flags == (STARTED | FAILED) {
        Ok(Some(register))
    } else {
        Err(format!(
            "missing or inconsistent GPU indexed report ({flags}, {register})"
        ))
    }
}

impl Arguments {
    pub(super) fn publish(
        self: &Arc<Self>,
        checks: &[Check],
        live: &Registry,
        aliases: &mut Aliases,
        keep: &mut Pins,
    ) -> Result<(), String> {
        for (n, check) in directories(checks).enumerate() {
            self.directory(n, check, live, aliases, keep)
                .map_err(|e| check.diagnostic(e))?;
        }
        Ok(())
    }

    fn directory(
        self: &Arc<Self>,
        n: usize,
        check: &Check,
        live: &Registry,
        aliases: &mut Aliases,
        keep: &mut Pins,
    ) -> Result<(), String> {
        let a = &check.access;
        let (Binding::Table { index, .. }, Source::Table { heap, table }, Some(count)) =
            (a.binding, &check.source, a.count)
        else {
            return Err("expected a finite indexed SRV table".into());
        };
        let mut pages = Vec::new();
        let mut raw = Vec::new();
        let mut textures = Vec::new();
        let mut denied = Vec::new();
        if let Some(reads) = live.indexed_reads(*heap, *table, a, keep)? {
            let buffer = aliases.disjoint_buffer_reads(check.raw_read_mode());
            let texture = aliases.disjoint_texture_reads();
            pages.resize(count.div_ceil(32) as usize, Page::default());
            if a.guarded_texture {
                // Shared only by proven compatible explicit nulls.
                textures.push(Slot::NULL);
            }
            for (i, read) in reads {
                let page = &mut pages[(i / 32) as usize];
                let bit = 1 << (i % 32);
                let (owner, position) = match read {
                    Err(e) => {
                        denied.push((i, e));
                        continue;
                    }
                    Ok(Read::Null) => {
                        page.nulls |= bit;
                        continue;
                    }
                    Ok(Read::Raw(owner, slot)) => {
                        let lo = slot.gpu_va;
                        let hi = lo
                            .checked_add(slot.metadata)
                            .ok_or("raw SRV end overflow")?;
                        if !buffer(lo, hi) {
                            denied.push((i, "incompatible overlapping buffer access"));
                            continue;
                        }
                        let position = raw.len();
                        raw.push(View {
                            address: lo,
                            bytes: slot.metadata,
                        });
                        (owner, position)
                    }
                    Ok(Read::Texture(owner, slot, mips, slices)) => {
                        if !texture(Arc::as_ptr(owner) as usize, mips, slices) {
                            denied.push((i, "incompatible overlapping texture access"));
                            continue;
                        }
                        let position = textures.len();
                        textures.push(slot);
                        (owner, position)
                    }
                };
                // Placement conflicts remain fatal. Only fully admitted
                // views advance the ordered activity history.
                owner
                    .pin(keep)
                    .map_err(|e| format!("slot {}: {e}", index + i))?;
                if page.mask == 0 {
                    page.first = position as u32;
                }
                page.mask |= bit;
            }
        } else {
            // An unmanaged table gets no sparse exemption. Every ordinary
            // slot must pass. The direct GPU bounds report still applies.
            check.admit(live, keep, aliases)?;
        }
        let (payload, dispatch) = if a.guarded_texture {
            pack(self.root, &pages, &textures)?
        } else {
            pack(self.root, &pages, &raw)?
        };
        let offset = self.offset + n * size_of::<Dispatch>();
        if offset + size_of::<Dispatch>() > self.buffer.0.length() {
            return Err("inconsistent indexed dispatch directory count".into());
        }
        // Exclusive recording claim. Rewrite every argument on each retry.
        // No GPU can see it before every group in the batch passes.
        unsafe {
            self.buffer
                .0
                .contents()
                .as_ptr()
                .cast::<u8>()
                .add(offset)
                .cast::<Dispatch>()
                .write(dispatch);
        }
        keep.reports.push(Box::new(Report {
            _arguments: self.clone(),
            payload,
            kind: if a.guarded_texture { "texture" } else { "raw" },
            key: check.key,
            space: a.space,
            register: a.register,
            count,
            index,
            denied,
        }));
        Ok(())
    }
}

// One resident allocation for the report, directory and packed views.
// Even a wholly inactive table gets an in-allocation views pointer.
fn pack<T: Copy>(root: u64, pages: &[Page], views: &[T]) -> Result<(Shared, Dispatch), String> {
    let directory = size_of::<Status>();
    let data = (directory + size_of_val(pages)).next_multiple_of(align_of::<T>());
    let project = !pages.is_empty();
    let records = if project { views.len().max(1) } else { 0 };
    let payload = Shared::new(data + records * size_of::<T>())?;
    let gpu = payload.0.gpuAddress();
    let dispatch = Dispatch {
        marker: MARKER,
        root,
        pages: if project { gpu + directory as u64 } else { 0 },
        views: if project { gpu + data as u64 } else { 0 },
        report: gpu,
    };
    unsafe {
        let p = payload.0.contents().as_ptr().cast::<u8>();
        p.cast::<Status>().write([0; 2]);
        p.add(directory)
            .cast::<Page>()
            .copy_from_nonoverlapping(pages.as_ptr(), pages.len());
        p.add(data)
            .cast::<T>()
            .copy_from_nonoverlapping(views.as_ptr(), views.len());
    }
    Ok((payload, dispatch))
}

#[test]
fn no_missing_or_ambiguous_report_can_pass() {
    assert_eq!(failed_register([STARTED, 0]).unwrap(), None);
    for register in [0, u32::MAX] {
        assert_eq!(
            failed_register([STARTED | FAILED, register]).unwrap(),
            Some(register)
        );
    }
    for invalid in [[0, 0], [FAILED, 1], [STARTED, 7], [8, 0]] {
        assert!(failed_register(invalid).is_err());
    }
}
