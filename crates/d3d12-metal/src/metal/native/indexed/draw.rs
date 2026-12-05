//! One immutable root template per logical draw, including an entire
//! ExecuteIndirect. The expander patches only inline constants. Tables and
//! other descriptors still use the original image, common to every command.
use super::super::{aliases::Exclusions, r32, slice, tables, Group};
use super::{
    guarded, Aliases, Binding, Check, Directory, Dispatch, Pins, Registry, Shared, FAILED,
};
use super::{Source, Status};
use dxil_metal::native_dxil::indexed::draw::{slot, BAD_INDEX_VIEW, SLOTS, TAG};
use objc2_metal::MTLBuffer;
use std::sync::Arc;

pub(in crate::metal) struct Arguments {
    buffer: Arc<Shared>,
    stride: usize,
}

impl Arguments {
    fn address(&self) -> u64 {
        self.buffer.0.gpuAddress()
    }
}

// The compiler contract has proved a common end and register rebasing
// within each directory. The lowest register covers all other rows.
fn directories(checks: &[Check]) -> [Option<&Check>; SLOTS] {
    let mut dirs: [Option<&Check>; SLOTS] = [None; SLOTS];
    for c in checks.iter().filter(|c| c.access.indexed_draw.is_some()) {
        let entry = &mut dirs[slot(c.stage, c.access.guarded_texture)];
        if entry.is_none_or(|other| other.access.register > c.access.register) {
            *entry = Some(c);
        }
    }
    dirs
}

pub(in crate::metal) fn record(
    group: &mut Group,
    checks: &[Check],
    image: Option<&[u8]>,
) -> Result<Option<u64>, String> {
    let dirs = directories(checks);
    let project = checks.iter().any(slice::eligible)
        || (checks.iter().any(|c| c.r32 == Some(r32::Access::Sample))
            && checks.iter().any(|c| c.r32 == Some(r32::Access::Load)));
    if dirs.iter().all(Option::is_none) {
        if !project {
            return Ok(None);
        }
        let args = tables::Arguments::new(image.ok_or("missing native draw root")?)?;
        let address = args.address();
        group.tables = Some(args);
        return Ok(Some(address));
    }
    let image = image.ok_or("missing indexed draw root")?;
    let stride = image.len().next_multiple_of(256);
    let buffer = Arc::new(Shared::new(
        2 * stride + SLOTS * (size_of::<Dispatch>() + size_of::<Status>()),
    )?);
    let gpu = buffer.0.gpuAddress();
    let tag = (gpu + 2 * stride as u64) | TAG;
    // The bound and original images do not overlap. Only the former
    // receives tags. No guest descriptor or recorded root is mutated.
    let bound = unsafe {
        let p = buffer.0.contents().as_ptr().cast::<u8>();
        p.copy_from_nonoverlapping(image.as_ptr(), image.len());
        p.add(stride)
            .copy_from_nonoverlapping(image.as_ptr(), image.len());
        std::slice::from_raw_parts_mut(p, image.len())
    };
    for pair in dirs.chunks_exact(2) {
        let Some(first) = pair[0].or(pair[1]) else {
            continue;
        };
        let Binding::Table { offset, .. } = first.access.binding else {
            return Err("missing indexed draw table".into());
        };
        // A participating stage restores the original root for *all*
        // ordinary consumers. A different entry cannot interpret its tag.
        if checks.iter().any(|c| {
            matches!(c.access.binding, Binding::Table { offset: o, .. } if o == offset)
                && !dirs.iter().flatten().any(|d| d.stage == c.stage)
        }) {
            return Err(
                first.diagnostic("indexed draw table shared with an unguarded stage".into())
            );
        }
        let at = offset as usize;
        let word = bound
            .get_mut(at..at + 8)
            .ok_or("indexed draw table outside root")?;
        let table = u64::from_le_bytes(image[at..at + 8].try_into().unwrap());
        if table == 0 || table & 7 != 0 || gpu & 7 != 0 {
            return Err(first.diagnostic("invalid indexed draw table alignment".into()));
        }
        word.copy_from_slice(&tag.to_le_bytes());
    }
    group.tables =
        project.then(|| tables::Arguments::indexed(buffer.clone(), bound, stride, image));
    group.draw = Some(Arc::new(Arguments { buffer, stride }));
    Ok(Some(gpu))
}

/// Scoped to one recording under one registry read lock. Visibility,
/// publication bytes and all API lifetimes are stable for precisely this
/// admission. Only the previous managed directory per stage and kind is
/// needed for repeated draws. The mutable reports are always private.
#[derive(Default)]
pub(in crate::metal::native) struct Cache<'a>([Option<Last<'a>>; SLOTS]);

struct Last<'a> {
    check: &'a Check,
    excluded: Exclusions,
    directory: Arc<Directory>,
}

impl<'a> Cache<'a> {
    fn get(
        &mut self,
        check: &'a Check,
        live: &Registry,
        aliases: &mut Aliases,
        keep: &mut Pins,
        root: u64,
    ) -> Result<Arc<Directory>, String> {
        let Source::Table { heap, table } = check.source else {
            return Err("missing indexed draw table".into());
        };
        let entry = &mut self.0[slot(check.stage, check.access.guarded_texture)];
        let excluded = aliases.draw_exclusions(check.access.guarded_texture, check.raw_read_mode());
        if let Some(old) = entry.as_ref() {
            if old.check.key == check.key
                && old.check.stage == check.stage
                && old.check.access == check.access
                && matches!(old.check.source, Source::Table { heap: h, table: t } if h == heap && t == table)
                && old.excluded == excluded
            {
                // Repeat heap/range and placement admission, including
                // switches across intervening alias barriers. Iteration
                // over the already proven immutable slot writes is lazy.
                let _reads = live
                    .indexed_reads(heap, table, &check.access, keep)?
                    .ok_or("missing managed draw directory")?;
                for owner in &old.directory.placed {
                    owner.pin(keep)?;
                }
                return Ok(old.directory.clone());
            }
        }
        let directory = Arc::new(Directory::build(check, live, aliases, keep, root)?);
        // Unmanaged heaps always require ordinary whole-range admission,
        // which can itself add spans for subsequent checks.
        if directory.dispatch.pages != 0 {
            *entry = Some(Last {
                check,
                excluded,
                directory: directory.clone(),
            });
        }
        Ok(directory)
    }
}

impl Arguments {
    fn status_offset(&self, i: usize) -> usize {
        2 * self.stride + SLOTS * size_of::<Dispatch>() + i * size_of::<Status>()
    }

    pub(in crate::metal::native) fn publish<'a>(
        self: &Arc<Self>,
        checks: &'a [Check],
        live: &Registry,
        aliases: &mut Aliases,
        keep: &mut Pins,
        pages: &mut Cache<'a>,
    ) -> Result<(), String> {
        let root = self.address() + self.stride as u64;
        for (i, check) in directories(checks).into_iter().enumerate() {
            let Some(check) = check else { continue };
            let directory = pages
                .get(check, live, aliases, keep, root)
                .map_err(|e| check.diagnostic(e))?;
            // Only a real sparse directory makes every guarded lookup
            // independent of the ordinary table. A dense fallback would
            // still dereference the original interval, holes included.
            if directory.dispatch.pages == 0
                && aliases
                    .tables
                    .as_ref()
                    .is_some_and(|s| s.projects(check.access.binding))
            {
                return Err(
                    check.diagnostic("projected table needs a managed draw directory".into())
                );
            }
            let offset = self.status_offset(i);
            let dispatch = Dispatch {
                root,
                report: self.address() + offset as u64,
                ..directory.dispatch
            };
            // The queue owns the recording claim. Rebuild each record on a
            // retry after failed admission, before the GPU sees any work.
            unsafe {
                let p = self.buffer.0.contents().as_ptr().cast::<u8>();
                p.add(offset).cast::<Status>().write([0, 0]);
                p.add(2 * self.stride)
                    .cast::<Dispatch>()
                    .add(i)
                    .write(dispatch);
            }
            keep.reports.push(Box::new(Report {
                arguments: self.clone(),
                offset,
                directory,
            }));
        }
        Ok(())
    }
}

struct Report {
    arguments: Arc<Arguments>,
    offset: usize,
    directory: Arc<Directory>,
}

impl guarded::Report for Report {
    fn check(&self) -> Result<(), String> {
        let d = &self.directory;
        // A draw can have no invocations in either stage, including after
        // predication, culling or depth tests. This reports faults only.
        let status = unsafe {
            self.arguments
                .buffer
                .0
                .contents()
                .as_ptr()
                .cast::<u8>()
                .add(self.offset)
                .cast::<Status>()
                .read_volatile()
        };
        match status {
            [0, 0] => Ok(()),
            [bits, _] if bits & BAD_INDEX_VIEW != 0 => {
                Err("native indexed vertex work exceeds its index buffer view".into())
            }
            [FAILED, register] => Err(d.failure(register)),
            status => Err(format!(
                "native draw {:032x}: invalid GPU indexed report {status:?}",
                d.key
            )),
        }
    }
}
