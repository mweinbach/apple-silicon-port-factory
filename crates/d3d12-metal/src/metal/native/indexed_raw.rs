//! Private arguments for direct indexed raw loads. Build once per operation
//! from the final managed writes. Never inspect selector data on the CPU.
use super::{
    aliases::Aliases,
    guarded::{self, Shared},
    record::{Check, Source},
    registry::{registry, Pins, Registry},
    Group, GroupKind,
};
use dxil_metal::native_dxil::{
    indexed_raw::{Dispatch, Page, View, FAILED, MARKER, STARTED},
    Binding,
};
use objc2_metal::MTLBuffer;
use std::sync::Arc;

pub(in crate::metal) struct Arguments {
    buffer: Shared,
    offset: usize,
    root: u64,
    pub(super) project: bool,
}

pub(super) fn record(group: &mut Group, check: &Check, root: u64) -> Result<u64, String> {
    let (Binding::Table { offset, .. }, Source::Table { heap, .. }) =
        (check.access.binding, &check.source)
    else {
        return Err("expected an indexed raw table".into());
    };
    if root == 0
        || group.kind != GroupKind::Compute
        || group.projection.is_some()
        || group.inactive.is_some()
        || group.raw.is_some()
    {
        return Err("invalid indexed raw dispatch arguments".into());
    }
    let offset = offset as usize;
    let buffer = Shared::new(offset + size_of::<Dispatch>())?;
    let address = buffer.0.gpuAddress();
    // Unmanaged heaps still require full admission. Give them a report
    // for out-of-range indices too. Missing or recycled heaps fail at submit.
    let project = registry()
        .read()
        .unwrap()
        .tracks_resources(*heap)
        .unwrap_or(false);
    group.raw = Some(Arc::new(Arguments {
        buffer,
        offset,
        root,
        project,
    }));
    Ok(address)
}

type Status = [u32; 2];

struct Report {
    // Both allocations stay resident through GPU completion, even if the
    // recording is destroyed. A failed batch drops its unpublished payload.
    _arguments: Arc<Arguments>,
    payload: Shared,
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
        Err(format!("native compute {:032x} rejected indexed raw SRV t{reg} space {}, {location} before this load", self.key, self.space))
    }
}

fn failed_register([flags, register]: Status) -> Result<Option<u32>, String> {
    if flags == STARTED && register == 0 {
        Ok(None)
    } else if flags == (STARTED | FAILED) {
        Ok(Some(register))
    } else {
        Err(format!(
            "missing or inconsistent GPU indexed raw report ({flags}, {register})"
        ))
    }
}

impl Arguments {
    pub(super) fn publish(
        self: &Arc<Self>,
        check: &Check,
        live: &Registry,
        aliases: &Aliases,
        keep: &mut Pins,
    ) -> Result<(), String> {
        let a = &check.access;
        let (Binding::Table { index, .. }, Source::Table { heap, table }, Some(count)) =
            (a.binding, &check.source, a.count)
        else {
            return Err("expected a finite indexed raw table".into());
        };
        // Check the physical extent before allocating anything proportional
        // to it. read() on the registry covers all these writes and owners.
        let mut pages = Vec::new();
        let mut views = Vec::new();
        let mut denied = Vec::new();
        if self.project {
            let reads = live.raw_reads(*heap, *table, a, keep)?;
            let disjoint = aliases.disjoint_buffer_reads();
            pages.resize(count.div_ceil(32) as usize, Page::default());
            for (i, read) in reads {
                let page = &mut pages[(i / 32) as usize];
                let bit = 1 << (i % 32);
                let view = match read {
                    Err(e) => {
                        denied.push((i, e));
                        continue;
                    }
                    Ok(None) => {
                        page.nulls |= bit;
                        continue;
                    }
                    Ok(Some((owner, slot))) => {
                        let lo = slot.gpu_va;
                        let hi = lo
                            .checked_add(slot.metadata)
                            .ok_or("raw SRV end overflow")?;
                        if !disjoint(lo, hi) {
                            denied.push((i, "incompatible overlapping buffer access"));
                            continue;
                        }
                        // Keep placement conflicts fatal for the entire admission.
                        // Only compatible reads can advance ordered placement history.
                        owner
                            .pin(keep)
                            .map_err(|e| format!("slot {}: {e}", index + i))?;
                        View {
                            address: lo,
                            bytes: slot.metadata,
                        }
                    }
                };
                if page.mask == 0 {
                    page.first = views.len() as u32;
                }
                page.mask |= bit;
                views.push(view);
            }
        }

        // One resident allocation for the report, directory and packed views.
        // Even a wholly inactive table gets an in-allocation views pointer.
        let directory = size_of::<Status>();
        let data = (directory + size_of_val(pages.as_slice())).next_multiple_of(align_of::<View>());
        let payload =
            Shared::new(data + views.len().max(usize::from(self.project)) * size_of::<View>())?;
        let gpu = payload.0.gpuAddress();
        let dispatch = Dispatch {
            marker: MARKER,
            root: self.root,
            pages: if self.project {
                gpu + directory as u64
            } else {
                0
            },
            views: if self.project { gpu + data as u64 } else { 0 },
            report: gpu,
        };
        // Exclusive recording claim. Rewrite the complete argument on each
        // retry. No GPU can see it before every group in the batch passes.
        unsafe {
            let p = payload.0.contents().as_ptr().cast::<u8>();
            p.cast::<Status>().write([0; 2]);
            p.add(directory)
                .cast::<Page>()
                .copy_from_nonoverlapping(pages.as_ptr(), pages.len());
            p.add(data)
                .cast::<View>()
                .copy_from_nonoverlapping(views.as_ptr(), views.len());
            self.buffer
                .0
                .contents()
                .as_ptr()
                .cast::<u8>()
                .add(self.offset)
                .cast::<Dispatch>()
                .write(dispatch);
        }
        keep.reports.push(Box::new(Report {
            _arguments: self.clone(),
            payload,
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
