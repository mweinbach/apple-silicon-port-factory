//! Private state for a single recorded gather dispatch. The default conflict
//! contract is an independently empty grid. Only final publication can link
//! two such records. Both reports remain mandatory in either case.
use super::{Discard, Pins, Report, Shared, TiledStores, Tiles};
use crate::metal::native::empty::{no_groups, Arguments};
use objc2_metal::MTLBuffer;
use std::{
    mem::offset_of,
    sync::{Arc, OnceLock},
};

// PFImagePair. The indirect addresses point into task. The dependent checker
// sees only the preceding private result, never a replay of its guest inputs.
#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Pair {
    mode: u32,
    reserved: u32,
    writer: u64,
    task: Tiles,
}
const _: () = assert!(size_of::<Pair>() == 128 && offset_of!(Pair, task) == 16);

impl Pair {
    fn new(mode: u32, source: u64) -> Self {
        Self {
            mode,
            task: Tiles {
                args: source,
                observed: [u32::MAX; 3],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    // Reconstruct every field the GPU is permitted to change. In particular
    // neither an unwritten status nor a closed launch proves an empty grid.
    fn verify(self, got: Self, allow_reader: bool) -> Result<bool, String> {
        let p = got.task;
        let mut want = self;
        let [x, y, z] = p.observed;
        let empty = no_groups(p.observed);
        want.task.observed = p.observed;
        let valid = if empty {
            want.task.status = 4;
            matches!(self.mode, 1..=3)
        } else if x == 0 || x > 65535 || x > self.task.capacity || [y, z] != [1, 1] {
            false
        } else if self.mode == 2 {
            let (w, h) = (self.task.width, self.task.height);
            want.task.status = 1;
            want.task.counts = p.observed;
            want.task.discard = [w.div_ceil(8), h.div_ceil(8), 1];
            want.task.index = p.index;
            want.task.tile = p.tile;
            p.index < x && (p.tile & 65535) * 8 < w && (p.tile >> 16) * 8 < h
        } else {
            want.task.status = 5;
            want.task.counts = p.observed;
            self.mode == 3 && allow_reader
        };
        if valid && want == got {
            return Ok(!empty);
        }
        let source = self.task.args;
        if self.mode == 1 {
            return Err(format!("Required an empty GPU dispatch at {source:#x}, observed {:?}, launch {:?}, status {}", p.observed, p.counts, p.status));
        }
        Err(format!(
            "failed ordered GPU tile check at {source:#x} (mode {}, status {}, observed {:?}, capacity {}, witness {} word {:#x}, discard {:?}, launch {:?}, predecessor permits work {allow_reader})",
            self.mode, p.status, p.observed, self.task.capacity, p.index, p.tile, p.discard, p.counts
        ))
    }
}

impl Arguments {
    pub(in crate::metal::native) fn pair(
        start: usize,
        source: u64,
        proof: Arc<TiledStores>,
    ) -> Result<Self, String> {
        Ok(Self {
            start,
            source,
            proof: Some(proof),
            buffer: Shared::new(size_of::<Pair>())?,
        })
    }

    pub(in crate::metal::native) fn pair_addresses(&self) -> [u64; 4] {
        let task = self.address(offset_of!(Pair, task));
        [
            self.address(0),
            task,
            task + offset_of!(Tiles, discard) as u64,
            task + offset_of!(Tiles, target) as u64,
        ]
    }

    fn record_pair(&self) -> *mut Pair {
        debug_assert!(self.proof.is_some());
        self.buffer.0.contents().cast::<Pair>().as_ptr()
    }

    pub(in crate::metal::native) fn forward_pair(&self) {
        // Each admission owns the recording exclusively. A rejected attempt
        // may have installed either role. Forget all pointers and results.
        unsafe { self.record_pair().write(Pair::new(0, self.source)) };
    }

    pub(in crate::metal::native) fn watch_pair(
        self: &Arc<Self>,
        keep: &mut Pins,
        context: String,
    ) -> Arc<Watch> {
        unsafe { self.record_pair().write(Pair::new(1, self.source)) };
        let w = Arc::new(Watch {
            args: self.clone(),
            context,
            role: OnceLock::new(),
            declined: OnceLock::new(),
            notice: Arc::new(OnceLock::new()),
        });
        keep.pair_notices.push(w.notice.clone());
        keep.reports.push(Box::new(w.clone()));
        w
    }
}

struct Link {
    writer: Arc<Arguments>,
    reader: Arc<Arguments>,
    expected: [Pair; 2],
    context: String,
    history: String,
}

// One instance per admission, independent of the lifetime of the recording.
pub(in crate::metal::native) struct Watch {
    args: Arc<Arguments>,
    context: String,
    role: OnceLock<Arc<Link>>,
    declined: OnceLock<String>,
    notice: Arc<OnceLock<String>>,
}

impl Watch {
    pub(in crate::metal::native) fn decline(&self, reason: String) {
        let _ = self.declined.set(reason);
    }

    pub(in crate::metal::native) fn link(
        self: &Arc<Self>,
        reader: &Self,
        list: u64,
        capacity: u32,
        next_capacity: u32,
        target: u64,
        [width, height, _]: [u32; 3],
        history: String,
    ) -> Result<(), String> {
        if list == 0
            || list % 4 != 0
            || capacity == 0
            || next_capacity == 0
            || target == 0
            || width == 0
            || height == 0
            || Arc::ptr_eq(&self.args, &reader.args)
        {
            return Err("invalid ordered tile arguments".into());
        }
        let mut w = Pair::new(2, self.args.source);
        w.task.tiles = list;
        w.task.capacity = capacity;
        w.task.width = width;
        w.task.height = height;
        w.task.target = Discard::new(target, width, height);
        let mut r = Pair::new(3, reader.args.source);
        r.writer = self.args.pair_addresses()[1];
        r.task.capacity = next_capacity;
        let link = Arc::new(Link {
            writer: self.args.clone(),
            reader: reader.args.clone(),
            expected: [w, r],
            context: format!("{}. {}", self.context, reader.context),
            history,
        });
        self.role
            .set(link.clone())
            .map_err(|_| "duplicate tile writer")?;
        reader.role.set(link).map_err(|_| "duplicate tile reader")?;
        unsafe {
            self.args.record_pair().write(w);
            reader.args.record_pair().write(r);
        }
        Ok(())
    }
}

impl Arguments {
    fn observed(&self) -> Pair {
        // Only the ordered completion reads the private record. Reading the
        // guest grid or list here could see an entirely different command.
        unsafe { self.record_pair().read() }
    }
}

impl Report for Arc<Watch> {
    fn check(&self) -> Result<(), String> {
        let message = if let Some(link) = self.role.get() {
            let [w, r] = link.expected;
            let (first, next) = (link.writer.observed(), link.reader.observed());
            let (p, q) = (first.task, next.task);
            let both = format!("{}. Ordered GPU grids {:?} (status {}, args {:#x}) then {:?} (status {}, args {:#x})",
                link.context, p.observed, p.status, link.writer.source, q.observed, q.status, link.reader.source);
            let hit = w.verify(first, false).map_err(|e| format!("{both}. {e}"))?;
            r.verify(next, hit).map_err(|e| format!("{both}. {e}"))?;
            if Arc::ptr_eq(&link.writer, &self.args) {
                return Ok(());
            }
            if !Arc::ptr_eq(&link.reader, &self.args) {
                return Err("stale ordered tile report".into());
            }
            if hit {
                format!("compatibility placed image handoff. {both}. Writer list[{}] = {:#x} hits {}x{}. Metal ordered the aliases and chose transparent black for discarded contents. Unwritten texels can affect later reads and visible results. {}", p.index, p.tile, p.width, p.height, link.history)
            } else {
                format!("compatibility placed image overlap. {both} were independently empty. No shader access, initialization or alias transfer")
            }
        } else {
            let got = self.args.observed();
            let context = &self.context;
            Pair::new(1, self.args.source)
                .verify(got, false)
                .map_err(|e| match self.declined.get() {
                    Some(why) => format!("{context}. {e}. Ordered tile pair declined: {why}"),
                    None => format!("{context}. {e}"),
                })?;
            format!("compatibility placed image overlap. {context}. GPU grid {:?} at {:#x} was empty (status {}). No shader access, initialization or alias transfer", got.task.observed, self.args.source, got.task.status)
        };
        // Unrelated reports and physical completion can still fail.
        self.notice
            .set(message)
            .map_err(|_| "duplicate ordered tile report".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty(mut expected: Pair, grid: [u32; 3]) -> Pair {
        expected.task.observed = grid;
        expected.task.status = 4;
        expected
    }

    #[test]
    fn two_actual_reports_and_all_static_arguments_are_required() {
        let single = Pair::new(1, 0x100);
        for grid in [[0, 1, 1], [234, 0, 15], [65535, 1, 0]] {
            assert_eq!(single.verify(empty(single, grid), false), Ok(false));
        }
        for grid in [[0, 65536, 1], [1; 3], [u32::MAX, 0, 0]] {
            assert!(single.verify(empty(single, grid), false).is_err());
        }
        assert!(single.verify(single, false).is_err());
        let mut reader = Pair::new(3, 0x200);
        reader.writer = 0x300;
        reader.task.capacity = 7;
        let mut actual = reader;
        actual.task.observed = [7, 1, 1];
        actual.task.counts = actual.task.observed;
        actual.task.status = 5;
        assert_eq!(reader.verify(actual, true), Ok(true));
        assert!(reader.verify(actual, false).is_err());
        assert_eq!(reader.verify(empty(reader, [0; 3]), false), Ok(false));
        assert_eq!(reader.verify(empty(reader, [0; 3]), true), Ok(false));
        for i in 0..5 {
            let mut wrong = actual;
            match i {
                0 => wrong.writer += 8,
                1 => wrong.task.args += 4,
                2 => wrong.task.status = 0,
                3 => wrong.task.discard = [1; 3],
                _ => wrong.task.counts[0] += 1,
            }
            assert!(reader.verify(wrong, true).is_err());
        }
    }

    #[test]
    fn a_positive_writer_requires_the_executed_hit_and_both_exact_grids() {
        let mut w = Pair::new(2, 0x200);
        w.task.width = 19;
        w.task.height = 11;
        w.task.capacity = 545;
        w.task.tiles = 0x100;
        w.task.target = Discard::new(9, 19, 11);
        assert_eq!(w.verify(empty(w, [9, 0, 4]), false), Ok(false));
        for x in [1, 86, 545] {
            let mut hit = w;
            hit.task.observed = [x, 1, 1];
            hit.task.counts = hit.task.observed;
            hit.task.discard = [3, 2, 1];
            hit.task.status = 1;
            hit.task.index = x - 1;
            hit.task.tile = 2 | (1 << 16);
            assert_eq!(w.verify(hit, false), Ok(true));
            for n in 0..10 {
                let mut wrong = hit;
                match n {
                    0 => wrong.task.index = x,
                    1 => wrong.task.tile += 1,
                    2 => wrong.task.tile += 65536,
                    3 => wrong.task.discard = [0; 3],
                    4 => wrong.task.counts[2] = 2,
                    5 => wrong.task.observed[1] = 0,
                    6 => wrong.task.target = Discard::new(10, 19, 11),
                    7 => wrong.task.capacity += 1,
                    8 => wrong.task.status = 3,
                    _ => wrong.task.observed[0] = 546,
                }
                assert!(w.verify(wrong, false).is_err());
            }
        }
    }
}
