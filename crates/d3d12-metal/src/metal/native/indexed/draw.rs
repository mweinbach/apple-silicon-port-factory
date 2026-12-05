//! One immutable root template per logical draw, including an entire
//! ExecuteIndirect. The expander patches only inline constants. Tables and
//! other descriptors still use the original image, common to every command.
use super::{
    guarded, Aliases, Binding, Check, Directory, Dispatch, Pins, Registry, Shared, FAILED,
};
use dxil_metal::native_dxil::indexed::draw::{slot, SLOTS, TAG};
use objc2_metal::MTLBuffer;
use std::sync::Arc;

pub(in crate::metal) struct Arguments {
    buffer: Shared,
    stride: usize,
}

impl Arguments {
    pub(in crate::metal) fn address(&self) -> u64 {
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
    checks: &[Check],
    image: Option<&[u8]>,
) -> Result<Option<Arc<Arguments>>, String> {
    let dirs = directories(checks);
    if dirs.iter().all(Option::is_none) {
        return Ok(None);
    }
    let image = image.ok_or("missing indexed draw root")?;
    let stride = image.len().next_multiple_of(256);
    let buffer = Shared::new(2 * stride + SLOTS * size_of::<Dispatch>())?;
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
    Ok(Some(Arc::new(Arguments { buffer, stride })))
}

impl Arguments {
    pub(in crate::metal::native) fn publish(
        self: &Arc<Self>,
        checks: &[Check],
        live: &Registry,
        aliases: &mut Aliases,
        keep: &mut Pins,
    ) -> Result<(), String> {
        let root = self.address() + self.stride as u64;
        for (i, check) in directories(checks).into_iter().enumerate() {
            let Some(check) = check else { continue };
            let directory = Directory::build(check, live, aliases, keep, root)
                .map_err(|e| check.diagnostic(e))?;
            // The queue owns the recording claim. Rebuild each record on a
            // retry after failed admission, before the GPU sees any work.
            unsafe {
                self.buffer
                    .0
                    .contents()
                    .as_ptr()
                    .cast::<u8>()
                    .add(2 * self.stride)
                    .cast::<Dispatch>()
                    .add(i)
                    .write(directory.dispatch);
            }
            keep.reports.push(Box::new(Report {
                _arguments: self.clone(),
                directory,
            }));
        }
        Ok(())
    }
}

struct Report {
    _arguments: Arc<Arguments>,
    directory: Directory,
}

impl guarded::Report for Report {
    fn check(&self) -> Result<(), String> {
        let d = &self.directory;
        // A draw can have no invocations in either stage, including after
        // predication, culling or depth tests. This reports faults only.
        match d.status() {
            [0, 0] => Ok(()),
            [FAILED, register] => Err(d.failure(register)),
            status => Err(format!(
                "native draw {:032x}: invalid GPU indexed report {status:?}",
                d.key
            )),
        }
    }
}
