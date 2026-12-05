//! Keep the exact GPU-expanded Dispatch arguments through completion. The
//! normal expansion kernel handles counts, predicates and inline patches.
//! The CPU may inspect its private output only after the commands finish.
use super::{
    failed_register, layout, Arguments, Check, Directory, Dispatch, Group, Shared, Status,
};
use objc2_metal::MTLBuffer;
use std::sync::Arc;

type Dimensions = [u32; 3];

/// Addresses for the existing expansion kernel and the actual compute
/// dispatches. The kernel still patches ordinary D3D roots in the ring.
pub(in crate::metal) struct Expansion {
    pub(in crate::metal) work: u64,
    pub(in crate::metal) roots: (u64, u64),
}

pub(super) struct Batch {
    work: Shared,
    reports: Shared,
    count: usize,
    directories: usize,
    stride: usize,
    original_stride: u64,
}

pub(in super::super) fn record(
    group: &mut Group,
    checks: &[Check],
    count: u32,
    template: u64,
    patched: Option<(u64, u64)>,
) -> Result<Expansion, String> {
    let (root, original_stride) = patched.unwrap_or((template, 0));
    let (offset, directories) = layout(group, checks, root)?;
    if count == 0 || !checks.iter().any(|c| c.access.guarded_texture) {
        return Err("missing checked indirect texture selection".into());
    }
    if patched.is_some() && original_stride == 0
        || u64::from(count - 1)
            .checked_mul(original_stride)
            .and_then(|n| root.checked_add(n))
            .is_none()
    {
        return Err("invalid indirect root extent".into());
    }

    // Each command needs its own report even with an unchanged root. One
    // started command cannot vouch for the next one. Share immutable pages
    // and packed views across the entire ExecuteIndirect operation.
    let count = count as usize;
    let stride = (offset + directories * size_of::<Dispatch>()).next_multiple_of(256);
    let alloc = |size: usize| {
        Shared::new(
            count
                .checked_mul(size)
                .ok_or("indirect allocation overflow")?,
        )
    };
    let buffer = alloc(stride)?;
    let work = alloc(size_of::<Dimensions>())?;
    let reports = alloc(directories * size_of::<Status>())?;
    let expansion = Expansion {
        work: work.0.gpuAddress(),
        roots: (buffer.0.gpuAddress(), stride as u64),
    };
    group.indexed = Some(Arc::new(Arguments {
        buffer,
        offset,
        root,
        indirect: Some(Batch {
            work,
            reports,
            count,
            directories,
            stride,
            original_stride,
        }),
    }));
    Ok(expansion)
}

impl Batch {
    pub(super) fn publish(&self, args: &Arguments, dirs: &[Directory]) -> Result<(), String> {
        if dirs.len() != self.directories {
            return Err("changed indirect directory count".into());
        }
        // Exclusive claim, before commit. A missing or partial expansion
        // must never look like a legitimate zero-sized command.
        unsafe {
            self.work
                .0
                .contents()
                .as_ptr()
                .cast::<u8>()
                .write_bytes(0xff, self.work.0.length());
            self.reports
                .0
                .contents()
                .as_ptr()
                .cast::<u8>()
                .write_bytes(0, self.reports.0.length());
        }
        for i in 0..self.count {
            let root = args.root + i as u64 * self.original_stride;
            for (n, d) in dirs.iter().enumerate() {
                let offset = (i * self.directories + n) * size_of::<Status>();
                let report = self.reports.0.gpuAddress() + offset as u64;
                args.write(
                    i * self.stride,
                    n,
                    Dispatch {
                        root,
                        report,
                        ..d.dispatch
                    },
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn check(&self, dirs: &[Directory]) -> Result<(), String> {
        // Queue completion or synchronous timing feedback has ordered all
        // GPU writes. Read the same sizes consumed by Metal, never the
        // application's mutable argument, count or predicate buffers.
        let sizes = self.work.0.contents().as_ptr().cast::<Dimensions>();
        let reports = self.reports.0.contents().as_ptr().cast::<Status>();
        for i in 0..self.count {
            let dimensions = unsafe { sizes.add(i).read_volatile() };
            for (n, d) in dirs.iter().enumerate() {
                let status = unsafe { reports.add(i * self.directories + n).read_volatile() };
                let reg = result(dimensions, status).map_err(|e| {
                    format!("native compute {:032x} indirect command {i}: {e}", d.key)
                })?;
                if let Some(reg) = reg {
                    return Err(format!("indirect command {i}: {}", d.failure(reg)));
                }
            }
        }
        Ok(())
    }
}

fn result(dimensions: Dimensions, status: Status) -> Result<Option<u32>, String> {
    // D3D12 Dispatch permits at most 65535 groups on each axis.
    if dimensions.iter().any(|&n| n > 65535) {
        return Err(format!(
            "missing or invalid expanded dimensions {dimensions:?}"
        ));
    }
    if dimensions.contains(&0) {
        return if status == [0, 0] {
            Ok(None)
        } else {
            Err(format!(
                "unexpected GPU report {status:?} for empty dispatch"
            ))
        };
    }
    failed_register(status)
}

#[test]
fn only_proved_empty_work_can_lack_a_report() {
    use super::{FAILED, STARTED};
    for empty in [[0; 3], [0, 1, 1], [65535, 0, 1], [1, 1, 0]] {
        assert_eq!(result(empty, [0; 2]).unwrap(), None);
        for status in [[STARTED, 0], [STARTED | FAILED, 0], [0, 1]] {
            assert!(result(empty, status).is_err());
        }
    }
    for missing in [[u32::MAX; 3], [0, u32::MAX, 0], [1, 65536, 1]] {
        for status in [[0; 2], [STARTED, 0]] {
            assert!(result(missing, status).is_err());
        }
    }
    assert!(result([1; 3], [0; 2]).is_err());
    assert_eq!(result([1; 3], [STARTED, 0]).unwrap(), None);
    assert_eq!(result([1; 3], [STARTED | FAILED, 19]).unwrap(), Some(19));
}
