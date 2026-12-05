//! The recorded checker and the original dispatch use the same final
//! bindings. Only admission writes these private arguments. A rejected
//! attempt can retry, so give each attempt its own completion result.
use super::{Arguments, Discard, Pins, Report, Shared, Work};
use dxil_metal::native_dxil::{image_witness as ir, ImageOffset};
use objc2_metal::MTLBuffer;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};

// image_store.metal. Steps immediately follow the header in one allocation.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Scalar {
    word: u64,
    literal: u32,
    scale: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Value {
    xy: [Scalar; 2],
    image: u64,
    channel: u32,
    texture: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Step {
    stores: u64,
    yes: u32,
    no: u32,
    predicate: u32,
    reserved: u32,
    operands: [Value; 2],
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Header {
    counts: [u32; 3],
    status: u32,
    requested: [u32; 3],
    length: u32,
    required: u64,
    observed: u64,
    steps: u64,
    discards: u64,
    targets: u32,
    stopped: u32,
}
const _: () = assert!(
    size_of::<Scalar>() == 16
        && size_of::<Value>() == 48
        && size_of::<Step>() == 120
        && std::mem::offset_of!(Step, operands) == 24
        && size_of::<Header>() == 72
        && std::mem::offset_of!(Header, steps) == 48
);

struct Run {
    possible: u64,
    required: AtomicU64,
    confirmed: AtomicU64,
}

pub(super) struct Witness {
    buffer: Shared,
    run: Mutex<Option<Arc<Run>>>,
}

impl Witness {
    pub(super) fn new(steps: &[ir::Step]) -> Result<Self, String> {
        Ok(Self {
            buffer: Shared::new(size_of::<Header>() + steps.len() * size_of::<Step>())?,
            run: Mutex::new(None),
        })
    }

    fn header(&self) -> *mut Header {
        self.buffer.0.contents().cast::<Header>().as_ptr()
    }

    pub(super) fn ordinary(&self, groups: [u32; 3]) {
        *self.run.lock().unwrap() = None;
        // A disabled checker reads no addresses and the original dispatch
        // has its normal counts, even after a rejected guarded admission.
        unsafe {
            self.header().write(Header {
                counts: groups,
                ..Default::default()
            });
        }
    }

    pub(super) fn required(&self) -> bool {
        self.run
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|r| r.required.load(Ordering::Relaxed) != 0)
    }
}

impl Arguments {
    pub(in crate::metal) fn witness_address(&self) -> Option<u64> {
        self.witness.as_ref().map(|w| w.buffer.0.gpuAddress())
    }

    pub(in crate::metal::native) fn prepare_store(
        self: &Arc<Self>,
        keep: &mut Pins,
        word: impl Fn(ImageOffset) -> Option<u64>,
        texel: impl Fn(usize, u32) -> Option<u64>,
    ) {
        let Some(w) = &self.witness else {
            return;
        };
        let (discards, targets) = match &self.work {
            Work::Observe => (0, 0),
            Work::Color(d) => (d.0.gpuAddress(), self.proof.stores().len() as u32),
            Work::Volume(_) => return,
        };
        let scalar = |s: ir::Scalar| -> Option<Scalar> {
            let (word, literal) = match s.input {
                ir::Input::Word(offset) => (word(offset)?, 0),
                ir::Input::Literal(bits) => (0, bits),
            };
            Some(Scalar {
                word,
                literal,
                scale: s.multiplier.unwrap_or(0),
            })
        };
        let divisor = |v| match v {
            None => Some(Scalar {
                literal: 1f32.to_bits(),
                ..Default::default()
            }),
            Some(v) => scalar(v),
        };
        let value = |v| -> Option<Value> {
            Some(match v {
                ir::Value::Scalar(s) => Value {
                    xy: [scalar(s)?, Scalar::default()],
                    ..Default::default()
                },
                ir::Value::Texel {
                    row,
                    channel,
                    divisors: [x, y],
                } => Value {
                    xy: [divisor(x)?, divisor(y)?],
                    image: texel(row, channel)?,
                    channel,
                    texture: 1,
                },
            })
        };

        // Publish length only after *all* addresses resolve. Partial writes
        // below a disabled header are never dereferenced.
        let steps = self.proof.witness();
        let mut possible = 0;
        for (i, s) in steps.iter().enumerate() {
            let mut step = Step {
                stores: s.stores,
                yes: s.next,
                ..Default::default()
            };
            if let Some(test) = s.test {
                let [Some(a), Some(b)] = test.operands.map(value) else {
                    return;
                };
                step.operands = [a, b];
                step.no = test.otherwise;
                step.predicate = test.predicate;
            }
            unsafe { w.header().add(1).cast::<Step>().add(i).write(step) };
            possible |= step.stores;
        }
        let run = Arc::new(Run {
            possible,
            required: AtomicU64::new(0),
            confirmed: AtomicU64::new(0),
        });
        unsafe {
            w.header().write(Header {
                counts: self.groups,
                requested: self.groups,
                length: steps.len() as u32,
                steps: w.buffer.0.gpuAddress() + size_of::<Header>() as u64,
                discards,
                targets,
                ..Default::default()
            });
        }
        *w.run.lock().unwrap() = Some(run.clone());
        keep.reports.push(Box::new(Completion {
            args: self.clone(),
            run,
        }));
    }

    fn candidate(&self, n: usize) -> Option<(Arc<Run>, u64)> {
        let store = self.proof.stores().get(n)?;
        let run = self.witness.as_ref()?.run.lock().unwrap().clone()?;
        let bit = 1u64 << n;
        (!store.unconditional && run.possible & bit != 0).then_some((run, bit))
    }

    // Publication additionally requires successful Metal feedback and
    // all reports for this submission. Never poll shared GPU memory here.
    pub(in crate::metal::native) fn store_witness(
        self: &Arc<Self>,
        n: usize,
    ) -> Option<Arc<dyn Fn() -> bool + Send + Sync>> {
        let (run, bit) = self.candidate(n)?;
        Some(Arc::new(move || {
            run.confirmed.load(Ordering::Acquire) & bit != 0
        }))
    }

    pub(in crate::metal::native) fn require_store(
        self: &Arc<Self>,
        n: usize,
    ) -> Result<(), String> {
        let (run, bit) = self
            .candidate(n)
            .ok_or("missing conditional image store proof after a prior accepted use")?;
        let (Some(w), Work::Color(d)) = (&self.witness, &self.work) else {
            return Err("missing conditional image store arguments".into());
        };
        // Close *every* initialization and the guest grid together. This
        // includes discards selected before this destination. Later ones
        // also start closed while any bit is required.
        unsafe {
            let discards = d.0.contents().cast::<Discard>().as_ptr();
            if (*discards.add(n)).target == 0 {
                return Err("conditional image store requires a selected discard".into());
            }
            let required = run.required.fetch_or(bit, Ordering::Relaxed) | bit;
            (*w.header()).required = required;
            (*w.header()).counts = [0; 3];
            for i in 0..self.proof.stores().len() {
                (*discards.add(i)).counts = [0; 3];
            }
        }
        Ok(())
    }
}

struct Completion {
    args: Arc<Arguments>,
    run: Arc<Run>,
}

impl Report for Completion {
    fn check(&self) -> Result<(), String> {
        let w = self.args.witness.as_ref().unwrap();
        let h = unsafe { w.header().read_volatile() };
        let required = self.run.required.load(Ordering::Relaxed);
        let passed = h.status == 1
            && h.required == required
            && h.counts == self.args.groups
            && h.observed & !self.run.possible == 0
            && h.observed & required == required;
        if required == 0 {
            if passed {
                self.run.confirmed.store(h.observed, Ordering::Release);
            }
            return Ok(());
        }
        let Work::Color(d) = &self.args.work else {
            return Err("conditional store without image arguments".into());
        };
        let discard = |i| unsafe {
            d.0.contents()
                .cast::<Discard>()
                .as_ptr()
                .add(i)
                .read_volatile()
        };
        let targets = 0..self.args.proof.stores().len();
        if passed
            && targets.clone().all(|i| {
                let d = discard(i);
                d.counts
                    == if d.target == 0 {
                        [0; 3]
                    } else {
                        [d.width.div_ceil(8), d.height.div_ceil(8), 1]
                    }
            })
        {
            self.run.confirmed.store(h.observed, Ordering::Release);
        } else {
            let discards: Vec<_> = targets.map(|i| discard(i).counts).collect();
            return Err(format!(
                "placed image handoff failed the GPU conditional store check (status {}, required {required:#x}, observed {:#x}, stopped at step {}, dispatched {:?}, discards {discards:?})",
                h.status, h.observed, h.stopped, h.counts
            ));
        }
        Ok(())
    }
}
