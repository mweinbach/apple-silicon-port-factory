//! Repeated scalar loads and stores with one or two induction variables.
//! Preserve the exact access sequence even for an invariant source, aliases,
//! overlapping ranges, mixed widths and interleaved cursor updates.

use super::control::{Step, Stop};
use super::stores::Store;
use super::*;

mod fields;

const MAX_MOVES: usize = 8;

#[derive(Clone, Copy)]
pub(super) struct Cursors {
    step: Step,
    second: Companion,
    stop: Stop,
}

#[derive(Clone, Copy)]
enum Companion {
    Independent(Option<Step>),
    // The guest constructs this address afresh before each comparison.
    // Normalize it to the value of the index *after* the last update.
    Address { temp: u8, at: Address },
}

impl Cursors {
    /// The update responsible for the exit comparison can occur anywhere
    /// amongst the accesses. The two updates must be independent.
    pub(super) fn split(body: &[FastOp], cc: u8) -> Option<(Self, &[FastOp])> {
        let (test, body) = body.split_last()?;
        // Compilers encode a positive stride as SUB of a negative immediate
        // when that fits in fewer bytes. Only fold the terminal update here,
        // where CMP overwrites its flags and no later access uses the cursor.
        if let Some((op, actions)) = body.split_last() {
            if op.kind == K_ALU_RI
                && op.x == A_SUB
                && matches!(test.kind, K_CMPJ_RI | K_CMPJ_RR)
                && !actions.iter().any(|op| Step::parse(op).is_some())
            {
                let step = Step::parse(&FastOp {
                    x: A_ADD,
                    imm: op.imm.wrapping_neg(),
                    ..*op
                })?;
                let stop = Stop::parse(test, cc, step)?;
                return Some((
                    Self {
                        step,
                        second: Companion::Independent(None),
                        stop,
                    },
                    actions,
                ));
            }
        }
        if let Some(plan) = Self::derived(body, test, cc) {
            return Some(plan);
        }
        let mut steps = body.iter().filter_map(Step::parse);
        let mut step = steps.next()?;
        let mut second = steps.next();
        if steps.next().is_some() {
            return None;
        }
        if let Some(other) = second {
            if other.reg == step.reg {
                return None;
            }
            if test.r0 == other.reg {
                second = Some(step);
                step = other;
            }
        }
        let (stop, actions) = if let Some(stop) = Stop::parse(test, cc, step) {
            (stop, body)
        } else {
            // One cursor and an independent remaining element count.
            // Both updates follow every access and may occur in either order.
            let [actions @ .., a, b] = body else {
                return None;
            };
            if second.is_some() || actions.iter().any(|op| Step::parse(op).is_some()) {
                return None;
            }
            let dec = if Step::parse(a).is_some() { b } else { a };
            (Stop::remaining(dec, test, cc, step)?, actions)
        };
        if second.is_some_and(|s| s.reg == stop.other()) {
            return None;
        }
        Some((
            Self {
                step,
                second: Companion::Independent(second),
                stop,
            },
            actions,
        ))
    }

    /// LEA tmp,[base+index*scale+disp], optional ADD tmp,k, advance
    /// index, CMP tmp,end. The comparison reads the previous index while
    /// the next row uses the new one. No operation may consume the old tmp.
    fn derived<'a>(body: &'a [FastOp], test: &FastOp, cc: u8) -> Option<(Self, &'a [FastOp])> {
        let (inc, before) = body.split_last()?;
        let step = Step::parse(inc)?;
        let (actions, lea, bias) = match before {
            [actions @ .., lea, add] if lea.kind == K_LEA && add.r0 == lea.r0 => {
                (actions, lea, Step::parse(add)?.delta)
            }
            [actions @ .., lea] if lea.kind == K_LEA => (actions, lea, 0),
            _ => return None,
        };
        let temp = lea.r0;
        if lea.w != 64
            || !distinct(&[temp, step.reg])
            || actions.iter().any(|op| Step::parse(op).is_some())
        {
            return None;
        }
        let mut at = Address::new(lea)?;
        let delta = at.scale(step.reg) * step.delta;
        // For a 32-bit JNE, trips_to requires less than one complete
        // turn of the counter even with the maximum burst of 65535 rows.
        if delta == 0 || (test.w == 32 && delta > u64::from(u16::MAX)) || at.scale(temp) != 0 {
            return None;
        }
        let stop = Stop::parse(test, cc, Step { reg: temp, delta })?;
        if !matches!(stop, Stop::Compare { .. }) || stop.other() == step.reg {
            return None;
        }
        at.disp = at.disp.wrapping_add(bias).wrapping_sub(delta);
        let second = Companion::Address { temp, at };
        Some((Self { step, second, stop }, actions))
    }

    fn updates(&self) -> impl Iterator<Item = Step> {
        let second = match self.second {
            Companion::Independent(step) => step,
            Companion::Address { .. } => None,
        };
        core::iter::once(self.step).chain(second)
    }

    fn changes(&self, r: u8) -> bool {
        self.updates().any(|s| s.reg == r) || self.reserved(r)
    }

    fn reserved(&self, r: u8) -> bool {
        self.stop.changed(r) || matches!(self.second, Companion::Address { temp, .. } if temp == r)
    }

    fn invariant(&self, r: u8) -> bool {
        r == self.stop.other()
            || matches!(self.second, Companion::Address { at, .. } if at.scale(r) != 0)
    }

    pub(super) fn trips(&self, cpu: &Cpu, limit: u32) -> u32 {
        match self.second {
            Companion::Independent(_) => self.stop.trips(cpu, self.step, limit),
            Companion::Address { at, .. } => {
                let delta = at.scale(self.step.reg) * self.step.delta;
                self.stop.trips_from(cpu, at.at(cpu), delta, limit)
            }
        }
    }

    pub(super) fn finish(&self, cpu: &mut Cpu, n: u32) {
        match self.second {
            Companion::Independent(second) => {
                if let Some(s) = second {
                    s.finish(cpu, n);
                }
                self.stop.finish(cpu, self.step, n);
            }
            Companion::Address { temp, at } => {
                self.step.finish(cpu, n);
                cpu.rset(temp, 64, at.at(cpu));
                self.stop.finish_test(cpu, temp, n);
            }
        }
    }

    /// Fold all preceding pointer updates into the initial displacement.
    /// A changing counter or data register is never part of a stream address.
    pub(super) fn stream(&self, op: &FastOp, advanced: u16, temps: u16) -> Option<Stream> {
        let mut addr = Address::new(op)?;
        for reg in [addr.base, addr.index] {
            if self.reserved(reg) || reg < 16 && (temps & (1 << reg)) != 0 {
                return None;
            }
        }
        let mut stride = 0;
        for step in self.updates() {
            let offset = step.delta * addr.scale(step.reg);
            if advanced & (1 << step.reg) != 0 {
                addr.disp = addr.disp.wrapping_add(offset);
            }
            stride += offset;
        }
        Some(Stream { addr, stride })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Stream {
    addr: Address,
    stride: u64,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Range {
    first: u64,
    stride: u64,
}

impl Stream {
    pub(super) fn single(op: &FastOp, cursor: control::Cursor) -> Option<Self> {
        let addr = Address::new(op)?;
        cursor.valid_address(addr).then_some(Self {
            addr,
            stride: addr.scale(cursor.step.reg) * cursor.step.delta,
        })
    }

    /// True if consecutive iterations consume exactly one run of `bytes`.
    pub(super) fn contiguous(&self, bytes: u64) -> bool {
        self.stride == bytes
    }

    /// Compare the addresses symbolically, including already-folded updates.
    pub(super) fn follows(&self, first: &Self, offset: u64) -> bool {
        self.stride == first.stride && self.addr.follows(&first.addr, offset)
    }

    #[inline]
    pub(super) fn bind(&self, cpu: &Cpu, n: u32, bytes: usize) -> Option<Range> {
        let first = self.addr.at(cpu);
        span(first, self.stride, bytes, n).then_some(Range {
            first,
            stride: self.stride,
        })
    }
}

impl Range {
    #[inline(always)]
    fn aligned(&self, bits: u32) -> bool {
        (self.first | self.stride) & u64::from(bits / 8 - 1) == 0
    }

    #[inline(always)]
    pub(super) fn at(&self, i: u32) -> usize {
        (self.first + self.stride * u64::from(i)) as usize
    }
}

enum Source {
    Constant(u64),
    Register(u8),
    Load {
        from: Stream,
        temp: u8,
        width: u8,
        signed: bool,
    },
}

struct Move {
    source: Source,
    target: Stream,
    bits: u8,
}

pub(super) struct Transfer {
    cursors: Cursors,
    moves: Box<[Move]>,
}

impl Transfer {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        if !body.iter().any(|op| matches!(op.kind, K_MOV_MR | K_MOV_MI)) {
            return None;
        }
        let (cursors, body) = Cursors::split(body, cc)?;
        let mut temps = 0u16;
        for op in body {
            if matches!(op.kind, K_MOV_RM | K_MOVZX_RM | K_MOVSX_RM) {
                if !writable(op.r0) || cursors.changes(op.r0) || cursors.invariant(op.r0) {
                    return None;
                }
                temps |= 1 << op.r0;
            }
        }
        let mut advanced = 0u16;
        let mut pending = None;
        let mut moves = Vec::new();
        for op in body {
            if let Some(step) = Step::parse(op) {
                advanced |= 1 << step.reg;
                continue;
            }
            if !matches!(op.w, 8 | 16 | 32 | 64) {
                return None;
            }
            let addr = cursors.stream(op, advanced, temps)?;
            let source = match op.kind {
                K_MOV_RM | K_MOVZX_RM | K_MOVSX_RM if pending.is_none() => {
                    let bits = if op.kind == K_MOV_RM { op.w } else { op.x & 63 };
                    pending = Some((addr, op, bits));
                    continue;
                }
                K_MOV_MI if pending.is_none() => Source::Constant(op.imm),
                K_MOV_MR if op.r1 < 16 => match pending.take() {
                    Some((from, load, bits)) if op.r1 == load.r0 && op.w == bits => Source::Load {
                        from,
                        temp: load.r0,
                        width: load.w,
                        signed: load.kind == K_MOVSX_RM,
                    },
                    None if !cursors.changes(op.r1) && temps & (1 << op.r1) == 0 => {
                        Source::Register(op.r1)
                    }
                    _ => return None,
                },
                _ => return None,
            };
            if moves.len() == MAX_MOVES || addr.stride == 0 {
                return None;
            }
            moves.push(Move {
                source,
                target: addr,
                bits: op.w,
            });
        }
        if pending.is_some() || moves.is_empty() {
            return None;
        }
        Some(Self {
            cursors,
            moves: moves.into_boxed_slice(),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.moves)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.cursors.trips(cpu, limit);
        if n == 0 {
            return 0;
        }
        if let [m] = &*self.moves {
            let Some(mut bound) = m.bind(cpu, n) else {
                return 0;
            };
            unsafe {
                match m.bits {
                    8 => bound.repeat::<8>(n),
                    16 => bound.repeat::<16>(n),
                    32 => bound.repeat::<32>(n),
                    64 => bound.repeat::<64>(n),
                    _ => unreachable!(),
                }
            }
            m.commit(cpu, bound.value);
        } else {
            // Validate every stream before the first write. Commit the final
            // iteration's temporaries in order, including partial registers.
            let mut scratch = [Bound::default(); MAX_MOVES];
            let ready = &mut scratch[..self.moves.len()];
            for (b, m) in ready.iter_mut().zip(self.moves.iter()) {
                let Some(bound) = m.bind(cpu, n) else {
                    return 0;
                };
                *b = bound;
            }
            if ready.iter().all(|b| b.source.is_none()) {
                let uniform = ready.iter().all(|b| b.bits == ready[0].bits);
                if uniform || n < 4 || !unsafe { fields::repeat(ready, n) } {
                    let mut stores = [Store::default(); MAX_MOVES];
                    for (slot, b) in stores.iter_mut().zip(&*ready) {
                        *slot = Store {
                            first: b.target.first,
                            stride: b.target.stride,
                            value: b.value,
                            bits: b.bits,
                        };
                    }
                    unsafe { stores::repeat(&stores[..ready.len()], n, |_| false) };
                }
            } else {
                let start = if n > 1
                    && unsafe {
                        copy_fields(ready, n - 1) || n >= 4 && fields::repeat(ready, n - 1)
                    } {
                    n - 1
                } else {
                    0
                };
                for i in start..n {
                    for m in &mut *ready {
                        unsafe { m.perform(i, m.bits) };
                    }
                }
                for (m, b) in self.moves.iter().zip(ready) {
                    m.commit(cpu, b.value);
                }
            }
        }
        self.cursors.finish(cpu, n);
        n
    }
}

#[derive(Default, Clone, Copy)]
struct Bound {
    source: Option<Range>,
    target: Range,
    value: u64,
    bits: u32,
}

// A complete load/store pair per field lets us omit temporary register
// writes until the final record. Neither stream has to be contiguous, and
// the original load/store order matters for overlapping ranges.
unsafe fn copy_fields(ops: &[Bound], n: u32) -> bool {
    let bits = ops[0].bits;
    if ops.iter().any(|m| m.source.is_none()) {
        return false;
    }
    let (src, dst) = (ops[0].source.unwrap(), ops[0].target);
    let mut bytes = 0;
    let mut previous = bits;
    let packed = ops.iter().all(|m| {
        let r = m.source.unwrap();
        // Equal-size words followed by at most one of each smaller
        // width, e.g. two qwords, one word and one byte. Both streams
        // must follow the same displacement at every pair.
        let ok = (m.bits < previous || m.bits == previous && m.bits == bits)
            && r.stride == src.stride
            && m.target.stride == dst.stride
            && r.first == src.first + bytes
            && m.target.first == dst.first + bytes;
        previous = m.bits;
        bytes += u64::from(m.bits / 8);
        ok
    });
    if packed && previous == bits && src.stride == bytes && dst.stride == bytes {
        // A fully contiguous run can use the scalar stream kernel. Its
        // alignment proof applies even when one endpoint is misaligned.
        let mut flat = ops[0];
        flat.source.as_mut().unwrap().stride = u64::from(bits / 8);
        flat.target.stride = u64::from(bits / 8);
        let count = n * ops.len() as u32;
        unsafe {
            match bits {
                8 => flat.repeat::<8>(count),
                16 => flat.repeat::<16>(count),
                32 => flat.repeat::<32>(count),
                64 => flat.repeat::<64>(count),
                _ => unreachable!(),
            }
        }
        return true;
    }
    if !ops
        .iter()
        .all(|m| m.target.aligned(m.bits) && m.source.unwrap().aligned(m.bits))
    {
        return false;
    }
    if packed && bits >= 32 && previous != bits {
        unsafe {
            if bits == 64 {
                packed_rows::<64>(src, dst, n, bytes as usize);
            } else {
                packed_rows::<32>(src, dst, n, bytes as usize);
            }
        }
        return true;
    }
    if !ops.iter().all(|m| m.bits == bits) {
        return false;
    }
    #[inline(never)]
    unsafe fn copy<const N: usize, const W: u32>(ops: &[Bound], n: u32) {
        let pairs: [(Range, Range); N] =
            core::array::from_fn(|i| (ops[i].source.unwrap(), ops[i].target));
        for i in 0..n {
            for (src, dst) in &pairs {
                let v = unsafe { mem::load_acq_aligned(src.at(i), W) };
                unsafe { mem::store_rel_aligned(dst.at(i), W, v) };
            }
        }
    }
    macro_rules! group {
        ($w:literal) => {
            match ops.len() {
                2 => copy::<2, $w>(ops, n),
                3 => copy::<3, $w>(ops, n),
                4 => copy::<4, $w>(ops, n),
                5 => copy::<5, $w>(ops, n),
                6 => copy::<6, $w>(ops, n),
                7 => copy::<7, $w>(ops, n),
                8 => copy::<8, $w>(ops, n),
                _ => return false,
            }
        };
    }
    unsafe {
        match bits {
            8 => group!(8),
            16 => group!(16),
            32 => group!(32),
            64 => group!(64),
            _ => unreachable!(),
        }
    }
    true
}

/// The remainder encodes the proved descending tail without rounding
/// any access up. Each constituent was checked for natural alignment.
unsafe fn packed_rows<const W: u32>(src: Range, dst: Range, n: u32, bytes: usize) {
    let word = W as usize / 8;
    let tail = bytes % word;
    for i in 0..n {
        let (a, b) = (src.at(i), dst.at(i));
        let mut off = 0;
        let mut pair = |bits| {
            let value = unsafe { mem::load_acq_aligned(a + off, bits) };
            unsafe { mem::store_rel_aligned(b + off, bits, value) };
            off += bits as usize / 8;
        };
        for _ in 0..bytes / word {
            pair(W);
        }
        for part in [4, 2, 1] {
            if tail & part != 0 {
                pair(part as u32 * 8);
            }
        }
    }
}

impl Move {
    fn bind(&self, cpu: &Cpu, n: u32) -> Option<Bound> {
        let bytes = usize::from(self.bits / 8);
        let target = self.target.bind(cpu, n, bytes)?;
        let (source, value) = match self.source {
            Source::Constant(v) => (None, v),
            Source::Register(r) => (None, cpu.rget(r, self.bits)),
            Source::Load { from, .. } => (Some(from.bind(cpu, n, bytes)?), 0),
        };
        Some(Bound {
            source,
            target,
            value,
            bits: u32::from(self.bits),
        })
    }

    fn commit(&self, cpu: &mut Cpu, value: u64) {
        if let Source::Load {
            temp,
            width,
            signed,
            ..
        } = self.source
        {
            let value = if signed {
                super::super::exec::sext(value, self.bits)
            } else {
                value
            };
            cpu.rset(temp, width, value);
        }
    }
}

impl Bound {
    #[inline(always)]
    unsafe fn perform(&mut self, i: u32, bits: u32) {
        if let Some(src) = self.source {
            self.value = unsafe { mem::load_acq(src.at(i), bits) };
        }
        unsafe { mem::store_rel(self.target.at(i), bits, self.value) };
    }

    #[inline(never)]
    unsafe fn repeat<const W: u32>(&mut self, n: u32) {
        // A multiple-of-width stride proves that each stream has one
        // alignment class for every trip. Count only the unaligned
        // endpoints that would require a separate per-element fence.
        let mask = u64::from(W / 8 - 1);
        if self.target.stride & mask == 0 && self.source.is_none_or(|r| r.stride & mask == 0) {
            let aligned = self.target.first & mask == 0;
            if let Some(src) = self.source {
                let bytes = u64::from(W / 8);
                let flat = W > 8 && n >= 512 && src.stride == bytes && self.target.stride == bytes;
                let src_aligned = src.first & mask == 0;
                #[cfg(target_os = "macos")]
                let fences = usize::from(!aligned) + usize::from(!src_aligned);
                #[cfg(target_os = "macos")]
                if flat && n as usize * fences >= hw_tso::MIN_FENCES {
                    if let Some(value) =
                        unsafe { hw_tso::copy::<W>(src.at(0), self.target.at(0), n as usize) }
                    {
                        self.value = value;
                        return;
                    }
                }
                macro_rules! stream {
                    ($load:ident, $store:ident) => {{
                        if flat {
                            let (s, d) = (src.at(0), self.target.at(0));
                            self.value = unrolled(n as usize, |i| {
                                let off = i * (W as usize / 8);
                                let value = unsafe { mem::$load(s + off, W) };
                                unsafe { mem::$store(d + off, W, value) };
                                value
                            });
                        } else {
                            for i in 0..n {
                                self.value = unsafe { mem::$load(src.at(i), W) };
                                unsafe { mem::$store(self.target.at(i), W, self.value) };
                            }
                        }
                    }};
                }
                match (src_aligned, aligned) {
                    (true, true) => stream!(load_acq_aligned, store_rel_aligned),
                    (false, true) => stream!(load_acq_misaligned, store_rel_aligned),
                    (true, false) => stream!(load_acq_aligned, store_rel_misaligned),
                    (false, false) => stream!(load_acq_misaligned, store_rel_misaligned),
                }
            } else {
                if aligned {
                    for i in 0..n {
                        unsafe { mem::store_rel_aligned(self.target.at(i), W, self.value) };
                    }
                } else if W > 8 && n >= 512 && self.target.stride == u64::from(W / 8) {
                    let dst = self.target.at(0);
                    let value = self.value;
                    #[cfg(target_os = "macos")]
                    if n as usize >= hw_tso::MIN_FENCES
                        && unsafe { hw_tso::fill::<W>(dst, n as usize, value) }
                    {
                        return;
                    }
                    unrolled(n as usize, |i| unsafe {
                        mem::store_rel_misaligned(dst + i * (W as usize / 8), W, value);
                    });
                } else {
                    for i in 0..n {
                        unsafe { mem::store_rel_misaligned(self.target.at(i), W, self.value) };
                    }
                }
            }
            return;
        }
        for i in 0..n {
            unsafe { self.perform(i, W) };
        }
    }
}

// The hardware and software paths visit precisely the same elements.
// Never widen accesses, read ahead or re-read the final scalar temporary.
#[inline(always)]
pub(super) fn unrolled<T: Default>(count: usize, mut element: impl FnMut(usize) -> T) -> T {
    let mut last = T::default();
    let bulk = count & !7;
    for i in (0..bulk).step_by(8) {
        for j in 0..8 {
            last = element(i + j);
        }
    }
    for i in bulk..count {
        last = element(i);
    }
    last
}
