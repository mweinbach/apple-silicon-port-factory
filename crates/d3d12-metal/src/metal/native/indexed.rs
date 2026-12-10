//! Private roots and GPU reports for indexed SRV reads. Operations can
//! share immutable pages, but never selector data, roots or fault state.
use super::{
    aliases::Aliases,
    guarded::{self, Shared},
    record::{Check, Source},
    registry::{Pins, Registry},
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

mod cache;
pub(super) use cache::Cache;
mod indirect;
pub(super) use indirect::record as record_indirect;
pub(in crate::metal) use indirect::Expansion;
pub(in crate::metal) mod draw;

pub(in crate::metal) struct Arguments {
    buffer: Shared,
    offset: usize,
    count: usize,
    root: u64,
    indirect: Option<indirect::Batch>,
}

// The checked compiler contract puts raw first and proves all marked
// texture rows share the same table and rebasing or the direct heap.
// Recording checks each original root mapping.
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
    let offset = match check.access.binding {
        Binding::Table { offset, .. } => offset,
        Binding::Heap { .. } if check.access.guarded_heap() => 0,
        _ => return Err("expected an indexed SRV table or checked heap".into()),
    };
    if root == 0
        || !matches!(group.kind, GroupKind::Compute | GroupKind::IndirectCompute)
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
    // Keep each direct report after the contiguous dispatch records.
    // Indirect work already owns one report per expanded command.
    let buffer = Shared::new(offset + count * (size_of::<Dispatch>() + size_of::<Status>()))?;
    let address = buffer.0.gpuAddress();
    group.indexed = Some(Arc::new(Arguments {
        buffer,
        offset,
        count,
        root,
        indirect: None,
    }));
    Ok(address)
}

type Status = [u32; 2];

struct Report {
    // The recording can be destroyed before completion.
    arguments: Arc<Arguments>,
    directories: Vec<Directory>,
}

// The same physical slots can have different register numbers, table
// bases and shader keys. Report failures against the actual consumer.
struct Directory {
    packed: Option<Arc<Packed>>,
    stage: dxil_metal::ShaderStage,
    kind: &'static str,
    key: u128,
    location: Location,
    count: u32,
}

enum Location {
    Table {
        space: u32,
        register: u32,
        index: u32,
    },
    Heap,
}

struct Packed {
    buffer: Shared,
    // A rebased page table may use the original immutable texture
    // records. Retain the allocation (and its residency) through the
    // report's lifetime, independently of any cache eviction.
    #[cfg(feature = "experimental-indexed-payloads")]
    records: Option<Arc<Packed>>,
    views: u64,
    denied: Arc<Vec<(u32, &'static str)>>,
    reads: u32,
}

// The queue exclusively owns the recording claim while publishing. A
// rejected batch can retry, so initialize every report before every commit.
fn reset(buffer: &Shared, offset: usize) -> u64 {
    assert!(offset + size_of::<Status>() <= buffer.0.length());
    unsafe {
        buffer
            .0
            .contents()
            .as_ptr()
            .cast::<u8>()
            .add(offset)
            .cast::<Status>()
            .write([0, 0]);
    }
    buffer.0.gpuAddress() + offset as u64
}

// Only after ordered queue completion or synchronous timing feedback.
fn status(buffer: &Shared, offset: usize) -> Status {
    assert!(offset + size_of::<Status>() <= buffer.0.length());
    unsafe {
        buffer
            .0
            .contents()
            .as_ptr()
            .cast::<u8>()
            .add(offset)
            .cast::<Status>()
            .read_volatile()
    }
}

impl guarded::Report for Report {
    fn check(&self) -> Result<(), String> {
        if let Some(batch) = &self.arguments.indirect {
            return batch.check(&self.directories);
        }
        for (i, d) in self.directories.iter().enumerate() {
            let report = status(&self.arguments.buffer, self.arguments.status_offset(i));
            if let Some(reg) = failed_register(report, d.reads())
                .map_err(|e| format!("native compute {:032x}: {e}", d.key))?
            {
                return Err(d.failure(reg));
            }
        }
        Ok(())
    }
}

impl Directory {
    fn reads(&self) -> u32 {
        match self.location {
            Location::Heap => self.packed.as_ref().expect("managed heap directory").reads,
            Location::Table { .. } => 0,
        }
    }

    fn dispatch(&self, root: u64, report: u64) -> Dispatch {
        let (pages, views) = self
            .packed
            .as_ref()
            .map_or((0, 0), |p| (p.buffer.0.gpuAddress(), p.views));
        Dispatch {
            marker: match self.location {
                Location::Heap => u64::from(self.count),
                Location::Table { .. } => MARKER,
            },
            root,
            pages,
            views,
            report,
        }
    }

    fn reason(&self, i: u32) -> &'static str {
        self.packed
            .as_ref()
            .and_then(|p| {
                let n = p.denied.binary_search_by_key(&i, |&(n, _)| n).ok()?;
                Some(p.denied[n].1)
            })
            .unwrap_or("no tracked compatible write")
    }

    fn failure(&self, reg: u32) -> String {
        let Location::Table {
            space,
            register,
            index,
        } = self.location
        else {
            let why = if reg < self.count {
                self.reason(reg)
            } else {
                "outside the bound heap"
            };
            return format!(
                "native compute {:032x} rejected indexed texture SRV heap slot {reg} ({} entries): {why}",
                self.key, self.count
            );
        };
        let location = match reg.checked_sub(register).filter(|&i| i < self.count) {
            Some(i) => {
                format!("table slot {}: {}", index + i, self.reason(i))
            }
            None => format!(
                "outside the checked range starting at t{} ({} entries)",
                register, self.count
            ),
        };
        format!(
            "native {} {:032x} rejected indexed {} SRV t{reg} space {}, {location}",
            format!("{:?}", self.stage).to_ascii_lowercase(),
            self.key,
            self.kind,
            space
        )
    }
}

fn failed_register([flags, register]: Status, reads: u32) -> Result<Option<u32>, String> {
    // Only accept observations the published directory could have made.
    if flags & !reads == STARTED && register == 0 {
        Ok(None)
    } else if flags & !reads == (STARTED | FAILED) {
        Ok(Some(register))
    } else {
        Err(format!(
            "missing or inconsistent GPU indexed report ({flags}, {register})"
        ))
    }
}

impl Arguments {
    fn status_offset(&self, i: usize) -> usize {
        self.offset + self.count * size_of::<Dispatch>() + i * size_of::<Status>()
    }

    pub(super) fn publish<'a>(
        self: &Arc<Self>,
        checks: &[Check],
        live: &'a Registry,
        aliases: &mut Aliases,
        keep: &mut Pins,
        pages: &mut Cache<'a>,
    ) -> Result<(), String> {
        let directories = directories(checks)
            .map(|check| {
                pages
                    .get(check, checks, live, aliases, keep)
                    .map_err(|e| check.diagnostic(e))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if directories.len() != self.count {
            return Err(if self.indirect.is_some() {
                "changed indirect directory count"
            } else {
                "inconsistent indexed dispatch directory count"
            }
            .into());
        }
        if let Some(batch) = &self.indirect {
            batch.publish(self, &directories)?;
        } else {
            for (n, d) in directories.iter().enumerate() {
                let report = reset(&self.buffer, self.status_offset(n));
                self.write(0, n, d.dispatch(self.root, report))?;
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

// Even an entirely inactive managed table gets an in-allocation views
// pointer. The payload is immutable once published to the first operation.
fn pack<T: Copy>(
    pages: &[Page],
    views: &[T],
    denied: Arc<Vec<(u32, &'static str)>>,
    reads: u32,
) -> Result<Packed, String> {
    let data = size_of_val(pages).next_multiple_of(align_of::<T>());
    let buffer = Shared::new(data + views.len().max(1) * size_of::<T>())?;
    unsafe {
        let p = buffer.0.contents().as_ptr().cast::<u8>();
        p.cast::<Page>()
            .copy_from_nonoverlapping(pages.as_ptr(), pages.len());
        p.add(data)
            .cast::<T>()
            .copy_from_nonoverlapping(views.as_ptr(), views.len());
    }
    Ok(Packed {
        #[cfg(feature = "experimental-indexed-payloads")]
        records: None,
        views: buffer.0.gpuAddress() + data as u64,
        buffer,
        denied,
        reads,
    })
}

#[test]
fn no_missing_or_ambiguous_report_can_pass() {
    use dxil_metal::native_dxil::indexed::heap::{LIVE_READ, NULL_READ};
    let both = LIVE_READ | NULL_READ;
    assert_eq!(failed_register([STARTED, 0], 0).unwrap(), None);
    assert_eq!(failed_register([STARTED | both, 0], both).unwrap(), None);
    assert!(failed_register([STARTED | LIVE_READ, 0], NULL_READ).is_err());
    assert!(failed_register([STARTED | NULL_READ, 0], 0).is_err());
    for register in [0, u32::MAX] {
        assert_eq!(
            failed_register([STARTED | FAILED | both, register], both).unwrap(),
            Some(register)
        );
    }
    for invalid in [[0, 0], [FAILED, 1], [STARTED, 7], [8, 0]] {
        assert!(failed_register(invalid, both).is_err());
    }
}
