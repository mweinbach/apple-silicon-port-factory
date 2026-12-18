//! One immutable root template per logical draw, including an entire
//! ExecuteIndirect. The expander patches only inline constants. Tables and
//! other descriptors still use the original image, common to every command.
use super::super::{cube, r32, slice, storage::Region, tables, Group};
use super::{
    guarded, Aliases, Binding, Cache, Check, Directory, Dispatch, Pins, Registry, Status, FAILED,
};
use dxil_metal::native_dxil::indexed::draw::{slot, BAD_INDEX_VIEW, SLOTS, TAG};
use std::sync::Arc;

pub(in crate::metal::native) mod visibility;
mod prepared;

pub(in crate::metal) struct Arguments {
    buffer: Region,
    stride: usize,
    visibility: Option<visibility::Input>,
    filters: Option<prepared::Output>,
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
    roots: &mut tables::Roots,
    group: &mut Group,
    checks: &[Check],
    image: Option<&[u8]>,
) -> Result<Option<u64>, String> {
    let dirs = directories(checks);
    // A matching fixed view can still need a relative minimum, even in
    // stages that cannot project a 2D view onto a different texture type.
    let project = checks.iter().any(|c| {
        cube::projection(c).is_some()
            || slice::projection(c).is_some()
            || tables::shared_filter(c)
            || matches!(c.access.binding, Binding::Table { .. })
                && !c.access.heap_lod_samplers.is_empty()
    }) || (checks.iter().any(|c| c.r32 == Some(r32::Access::Sample))
        && checks.iter().any(|c| c.r32 == Some(r32::Access::Load)));
    if dirs.iter().all(Option::is_none) {
        if !project {
            return Ok(None);
        }
        return roots
            .record(group, image.ok_or("missing native draw root")?)
            .map(Some);
    }
    let image = image.ok_or("missing indexed draw root")?;
    let stride = image.len().next_multiple_of(256);
    let buffer = crate::metal::native::storage::reserve_shared(
        2 * stride + SLOTS * (size_of::<Dispatch>() + size_of::<Status>()),
    )?;
    let gpu = buffer.address();
    let tag = (gpu + 2 * stride as u64) | TAG;
    // The bound and original images do not overlap. Only the former
    // receives tags. No guest descriptor or recorded root is mutated.
    let bound = unsafe {
        let p = buffer.ptr(0, 2 * stride)?;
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
    group.tables = project.then(|| roots.capture(buffer.clone(), bound, Some((stride, image))));
    group.draw = Some(Arc::new(Arguments {
        buffer,
        stride,
        visibility: None,
        filters: None,
    }));
    Ok(Some(gpu))
}

impl Arguments {
    fn status_offset(&self, i: usize) -> usize {
        2 * self.stride + SLOTS * size_of::<Dispatch>() + i * size_of::<Status>()
    }

    pub(in crate::metal::native) fn publish<'a>(
        self: &Arc<Self>,
        checks: &[Check],
        live: &'a Registry,
        aliases: &mut Aliases,
        keep: &mut Pins,
        pages: &mut Cache<'a>,
    ) -> Result<(), String> {
        let root = self.buffer.address() + self.stride as u64;
        let dirs = directories(checks);
        let fragment = slot(dxil_metal::ShaderStage::Fragment, true);
        if self.visibility.is_some() && dirs[fragment].is_none() {
            return Err("missing fragment visibility directory".into());
        }
        if self.filters.is_some() && (dirs[fragment].is_none() || self.visibility.is_some()) {
            return Err("missing or conflicting fragment filter directory".into());
        }
        for (i, check) in dirs.into_iter().enumerate() {
            let Some(check) = check else { continue };
            let directory = pages
                .get(check, checks, live, aliases, keep)
                .map_err(|e| check.diagnostic(e))?;
            let offset = self.status_offset(i);
            let (page, at) = self.buffer.range(offset, size_of::<Status>())?;
            let mut dispatch = directory.dispatch(root, super::reset(page, at));
            if let Some(f) = self.filters.as_ref().filter(|_| i == fragment) {
                if !matches!(directory.location, super::Location::Table { .. }) {
                    return Err("fragment filters require a table".into());
                }
                f.reset()?;
            }
            if let Some(v) = self.visibility.as_ref().filter(|_| i == fragment) {
                if !matches!(directory.location, super::Location::Table { .. }) {
                    return Err("fragment visibility requires a table".into());
                }
                dispatch.marker = v.publish()?;
            }
            // The queue owns the recording claim. Rebuild each record on a
            // retry after failed admission, before the GPU sees any work.
            unsafe {
                let at = 2 * self.stride + i * size_of::<Dispatch>();
                self.buffer
                    .ptr(at, size_of::<Dispatch>())?
                    .cast::<Dispatch>()
                    .write(dispatch);
            }
            keep.reports.push(Box::new(Report {
                arguments: self.clone(),
                offset,
                directory,
            }));
        }
        self.publish_visibility(keep);
        if let Some(check) = dirs[fragment] {
            self.publish_filters(keep, check.key);
        }
        Ok(())
    }
}

struct Report {
    arguments: Arc<Arguments>,
    offset: usize,
    directory: Directory,
}

impl guarded::Report for Report {
    fn check(&self) -> Result<(), String> {
        let d = &self.directory;
        // A draw can have no invocations in either stage, including after
        // predication, culling or depth tests. This reports faults only.
        let (page, at) = self
            .arguments
            .buffer
            .range(self.offset, size_of::<Status>())?;
        match super::status(page, at) {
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
