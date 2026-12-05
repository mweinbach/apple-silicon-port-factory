//! Private arguments for indexed SRV reads. Build once per operation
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

mod indirect;
pub(super) use indirect::record as record_indirect;
pub(in crate::metal) use indirect::Expansion;
pub(in crate::metal) mod draw;

pub(in crate::metal) struct Arguments {
    buffer: Shared,
    offset: usize,
    root: u64,
    indirect: Option<indirect::Batch>,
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

fn layout(group: &Group, checks: &[Check], root: u64) -> Result<(usize, usize), String> {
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
    Ok((offset as usize, dirs.count()))
}

pub(super) fn record(group: &mut Group, checks: &[Check], root: u64) -> Result<u64, String> {
    let (offset, count) = layout(group, checks, root)?;
    let buffer = Shared::new(offset + count * size_of::<Dispatch>())?;
    let address = buffer.0.gpuAddress();
    group.indexed = Some(Arc::new(Arguments {
        buffer,
        offset,
        root,
        indirect: None,
    }));
    Ok(address)
}

type Status = [u32; 2];

struct Report {
    // All allocations stay resident through GPU completion, even if the
    // recording is destroyed. A failed batch drops its unpublished payload.
    arguments: Arc<Arguments>,
    directories: Vec<Directory>,
}

struct Directory {
    payload: Shared,
    dispatch: Dispatch,
    stage: dxil_metal::ShaderStage,
    kind: &'static str,
    key: u128,
    space: u32,
    register: u32,
    count: u32,
    index: u32,
    denied: Vec<(u32, &'static str)>,
    // Immutable draw pages may be reused, but each placed allocation
    // must participate in the placement history of every operation.
    placed: Vec<Arc<super::registry::Resident>>,
}

impl guarded::Report for Report {
    fn check(&self) -> Result<(), String> {
        if let Some(batch) = &self.arguments.indirect {
            return batch.check(&self.directories);
        }
        for d in &self.directories {
            if let Some(reg) = failed_register(d.status())
                .map_err(|e| format!("native compute {:032x}: {e}", d.key))?
            {
                return Err(d.failure(reg));
            }
        }
        Ok(())
    }
}

impl Directory {
    fn status(&self) -> Status {
        // Only after ordered queue completion or synchronous timing feedback.
        unsafe {
            self.payload
                .0
                .contents()
                .as_ptr()
                .cast::<Status>()
                .read_volatile()
        }
    }

    fn failure(&self, reg: u32) -> String {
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
        format!(
            "native {} {:032x} rejected indexed {} SRV t{reg} space {}, {location}",
            format!("{:?}", self.stage).to_ascii_lowercase(),
            self.key,
            self.kind,
            self.space
        )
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
        let directories = directories(checks)
            .map(|check| {
                Directory::build(check, live, aliases, keep, self.root)
                    .map_err(|e| check.diagnostic(e))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(batch) = &self.indirect {
            batch.publish(self, &directories)?;
        } else {
            for (n, d) in directories.iter().enumerate() {
                self.write(0, n, d.dispatch)?;
            }
        }
        keep.reports.push(Box::new(Report {
            arguments: self.clone(),
            directories,
        }));
        Ok(())
    }

    fn write(&self, base: usize, n: usize, dispatch: Dispatch) -> Result<(), String> {
        let offset = base + self.offset + n * size_of::<Dispatch>();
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
        Ok(())
    }
}

impl Directory {
    fn build(
        check: &Check,
        live: &Registry,
        aliases: &mut Aliases,
        keep: &mut Pins,
        root: u64,
    ) -> Result<Self, String> {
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
        let mut placed = Vec::new();
        let mut seen = std::collections::HashSet::new();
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
                if a.indexed_draw.is_some() && owner.placed() && seen.insert(Arc::as_ptr(owner)) {
                    placed.push(owner.clone());
                }
                if page.mask == 0 {
                    page.first = position as u32;
                }
                page.mask |= bit;
            }
        } else {
            // An unmanaged table gets no sparse exemption. Every ordinary
            // slot must pass. The GPU bounds report still applies.
            check.admit(live, keep, aliases)?;
        }
        let (payload, dispatch) = if a.guarded_texture {
            pack(root, &pages, &textures)?
        } else {
            pack(root, &pages, &raw)?
        };
        Ok(Self {
            dispatch,
            stage: check.stage,
            payload,
            kind: if a.guarded_texture { "texture" } else { "raw" },
            key: check.key,
            space: a.space,
            register: a.register,
            count,
            index,
            denied,
            placed,
        })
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
