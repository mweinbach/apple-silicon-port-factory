//! Compile variable-length streams into ordered memory operations,
//! pointer additions and shifts. Register renames and constant bit
//! projections are folded into their consumers. Every reload has a new
//! value number even when a store used exactly the same address.

use super::*;

const ZERO: u8 = 16;
const FIRST: usize = ZERO as usize + 1;
const MAX: usize = 96;
// Value numbers are seven bits. Masking an operand keeps every array
// access in bounds without a branch inside each projection.
const SLOTS: usize = (FIRST + MAX).next_power_of_two();
type Values = [u64; SLOTS];

// One ledger per invocation, shared only by passes through the same
// program. Each pass snapshots all inputs, leaves slot ZERO unchanged
// and defines each temporary before any use, including on a guard exit.
// Fixed-width passes never need to initialize this buffer.
#[derive(Default)]
pub(super) struct Scratch(Option<Values>);

#[inline(always)]
fn value(values: &Values, slot: u8) -> u64 {
    debug_assert!(usize::from(slot) < FIRST + MAX);
    values[usize::from(slot) & (SLOTS - 1)]
}
pub(super) const MAX_BYTES: usize = MAX * core::mem::size_of::<Step>();
const _: () = assert!(FIRST + MAX <= u8::MAX as usize);

pub(super) fn candidate(ops: &[FastOp]) -> bool {
    // Delay the full dataflow pass until all the blocks are available.
    if !ops
        .iter()
        .take(5)
        .any(|op| op.kind == K_SHIFT_RI && (48..64).contains(&op.imm))
    {
        return false;
    }
    let (mut lookups, mut shifts, mut stores) = (0, 0, 0);
    for op in ops {
        match (op.kind, op.w) {
            (K_MOV_RM, 32) if op.x >> 6 == 2 && op.index < 16 => lookups += 1,
            (K_SHIFT_RCL, 64) if op.x == S_SHL => shifts += 1,
            (K_MOV_MR, 16) => stores += 1,
            _ => {}
        }
    }
    lookups >= 2 && shifts >= 2 && stores >= 2
}

// An unsigned projection is (x << left) >> right, with right >= left.
// Zero extension and logical right shifts compose without a new slot.
#[derive(Clone, Copy)]
struct Field {
    slot: u8,
    left: u8,
    right: u8,
}

impl Field {
    const fn new(slot: u8) -> Self {
        Self {
            slot,
            left: 0,
            right: 0,
        }
    }

    fn narrow(mut self, width: u8) -> Self {
        let more = (64 - width).saturating_sub(self.right);
        self.left += more;
        self.right += more;
        self
    }

    fn shr(mut self, by: u8) -> Self {
        self.right += by;
        if self.right >= 64 {
            Self::new(ZERO)
        } else {
            self
        }
    }

    fn raw(self, width: u8) -> Option<u8> {
        (self.left == self.right && self.right <= 64 - width).then_some(self.slot)
    }

    fn entry(self) -> Option<u8> {
        self.raw(64).filter(|&r| r < ZERO)
    }

    #[inline(always)]
    fn get(&self, values: &Values) -> u64 {
        (value(values, self.slot) << self.left) >> self.right
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Reload,
    Save,
    Lookup,
    Emit,
    Shift,
    Add,
    Decode,
    DecodeEmit,
    DecodeSpill,
    DecodeSpillReload,
    DecodeAdvance,
    DecodeReloadAdvance,
    AddSave,
}

struct Step {
    disp: u64,
    a: Field,
    b: Field,
    reg: u8,
    kind: Kind,
}

impl Step {
    fn new(kind: Kind, a: Field, b: Field, reg: u8, disp: i64) -> Self {
        Self {
            kind,
            a,
            b,
            reg,
            disp: disp as u64,
        }
    }

    #[inline(always)]
    fn address(&self, values: &Values) -> u64 {
        self.a
            .get(values)
            .wrapping_add(self.b.get(values))
            .wrapping_add(self.disp)
    }

    // When a table row shifts its own input, compute both results at
    // the read. Their immutable value numbers keep intervening uses of
    // the old stream intact. The final compare kills all shift flags.
    fn shift_at_lookup(
        steps: &mut [Self],
        src: Field,
        count: Field,
        dst: u8,
        end: &mut usize,
    ) -> Option<Field> {
        if (count.left, count.right) != (32, 48) {
            return None;
        }
        let n = usize::from(count.slot).checked_sub(FIRST)?;
        let read = steps.get_mut(n)?;
        if !matches!(read.kind, Kind::Lookup) || src.raw(64)? != read.a.slot {
            return None;
        }
        *end -= 1;
        read.b = Field::new(*end as u8);
        read.reg = dst;
        read.kind = Kind::Decode;
        Some(read.b)
    }

    // Keep all memory slots. A refused store needs the exact prefix of
    // the memory log, including the lookup in an incomplete group.
    fn combine(steps: &mut [Self]) {
        for i in 0..steps.len() {
            let slot = (FIRST + i) as u8;
            match &mut steps[i..] {
                // Frame accesses can separate a lookup from its store.
                // Keep both before the output even when the frame aliases it.
                [read, save, access, emit, ..]
                    if matches!(read.kind, Kind::Decode)
                        && matches!(save.kind, Kind::Save)
                        && matches!(emit.kind, Kind::Emit)
                        && emit.reg == slot =>
                {
                    match access.kind {
                        Kind::Save => read.kind = Kind::DecodeSpill,
                        Kind::Reload => read.kind = Kind::DecodeSpillReload,
                        _ => {}
                    }
                }
                [read, emit, ..]
                    if matches!(read.kind, Kind::Decode)
                        && matches!(emit.kind, Kind::Emit)
                        && emit.reg == slot =>
                {
                    read.kind = Kind::DecodeEmit;
                }
                [add, save, ..]
                    if matches!(add.kind, Kind::Add)
                        && matches!(save.kind, Kind::Save)
                        && save.a.raw(64) == Some(slot) =>
                {
                    add.kind = Kind::AddSave;
                }
                _ => {}
            }
        }

        // A common output increments a pointer by the most significant
        // byte of the freshly decoded row. A spilled pointer must be
        // reloaded *after* the output, which may have aliased the spill.
        for i in 0..steps.len() {
            let [read, _, rest @ ..] = &mut steps[i..] else {
                break;
            };
            let slot = (FIRST + i) as u8;
            if !matches!(read.kind, Kind::DecodeEmit) {
                continue;
            }
            let (reload, add) = match rest {
                [ld, add, ..] if matches!(ld.kind, Kind::Reload) => (true, add),
                [add, ..] => (false, add),
                [] => continue,
            };
            if matches!(add.kind, Kind::Add | Kind::AddSave)
                && add.disp == 0
                && add.a.raw(64).is_some()
                && (!reload || add.a.slot == slot + 2)
                && (add.b.slot, add.b.left, add.b.right) == (slot, 32, 56)
            {
                read.kind = if reload {
                    Kind::DecodeReloadAdvance
                } else {
                    Kind::DecodeAdvance
                };
            }
        }
    }
}

// The frame and lookup table are entry-relative. Only output addresses
// depend on data that may have been modified earlier in this region.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Table {
    base: u8,
    shift: u8,
    disp: i64,
}

struct Frame {
    base: u8,
    lo: i32,
    hi: i32,
}

pub(super) struct Program {
    steps: Box<[Step]>,
    outputs: [Field; 16],
    writes: u16,
    table: Table,
    frame: Option<Frame>,
}

impl Program {
    pub(super) fn compile(body: &[FastOp]) -> Option<Self> {
        let mut fields: [Field; 16] = core::array::from_fn(|i| Field::new(i as u8));
        let zero = Field::new(ZERO);
        let mut steps = Vec::new();
        // Ordinary results grow from FIRST. Second results of fused
        // lookups grow down from the other end of the same array.
        let mut end = FIRST + MAX;
        let (mut table, mut frame) = (None, None);
        let (mut reads, mut shifts, mut emitted, mut writes) = (0, 0, 0, 0u16);
        for op in body {
            let field = |r: u8| fields.get(r as usize).copied();
            let addr = |r: u8| if r == RNONE { Some(zero) } else { field(r) };
            let dst = op.r0;
            if op.kind != K_MOV_MR && (!writable(dst) || !matches!(op.w, 32 | 64)) {
                return None;
            }
            let result = Field::new((FIRST + steps.len()) as u8);
            let value = match op.kind {
                K_MOV_RR => field(op.r1)?,
                K_SHIFT_RI if op.x == S_SHR && (1..u64::from(op.w)).contains(&op.imm) => {
                    field(dst)?.narrow(op.w).shr(op.imm as u8)
                }
                K_SHIFT_RCL if op.w == 64 && op.x == S_SHL => {
                    shifts += 1;
                    let (src, count) = (field(dst)?, field(1)?);
                    Step::shift_at_lookup(&mut steps, src, count, dst, &mut end).unwrap_or_else(
                        || {
                            steps.push(Step::new(Kind::Shift, src, count, dst, 0));
                            result
                        },
                    )
                }
                K_LEA if op.w == 64 && op.x >> 6 == 0 => {
                    steps.push(Step::new(
                        Kind::Add,
                        addr(op.base)?,
                        addr(op.index)?,
                        0,
                        op.disp,
                    ));
                    result
                }
                K_MOV_RM if op.w == 32 && op.x >> 6 == 2 => {
                    let index = field(op.index)?;
                    if index.left != 0 || !(48..64).contains(&index.right) {
                        return None;
                    }
                    let t = Table {
                        base: field(op.base)?.entry()?,
                        shift: index.right,
                        disp: op.disp,
                    };
                    if *table.get_or_insert(t) != t {
                        return None;
                    }
                    reads += 1;
                    steps.push(Step::new(Kind::Lookup, index, zero, 0, 0));
                    result
                }
                K_MOV_RM | K_MOV_MR if op.w == 64 && op.index == RNONE => {
                    let base = field(op.base)?.entry()?;
                    let disp = i32::try_from(op.disp).ok()?;
                    let bounds = frame.get_or_insert(Frame {
                        base,
                        lo: disp,
                        hi: disp,
                    });
                    if bounds.base != base {
                        return None;
                    }
                    bounds.lo = bounds.lo.min(disp);
                    bounds.hi = bounds.hi.max(disp);
                    let step = if op.kind == K_MOV_MR {
                        Step::new(Kind::Save, field(op.r1)?, zero, 0, op.disp)
                    } else {
                        Step::new(Kind::Reload, zero, zero, 0, op.disp)
                    };
                    steps.push(step);
                    result
                }
                K_MOV_MR if op.w == 16 && op.x >> 6 == 0 => {
                    emitted += 1;
                    steps.push(Step::new(
                        Kind::Emit,
                        addr(op.base)?,
                        addr(op.index)?,
                        field(op.r1)?.raw(16)?,
                        op.disp,
                    ));
                    result
                }
                _ => return None,
            };
            if FIRST + steps.len() > end {
                return None;
            }
            if op.kind != K_MOV_MR {
                fields[dst as usize] = value.narrow(op.w);
                if op.kind != K_SHIFT_RCL {
                    writes |= 1 << dst;
                }
            }
        }
        if reads < 2 || shifts < 2 || emitted < 2 {
            return None;
        }
        Step::combine(&mut steps);
        Some(Self {
            steps: steps.into(),
            outputs: fields,
            writes,
            table: table?,
            frame,
        })
    }

    // An address formed from a reload can fail after observable accesses.
    // Recover the exact prefix from the ledger, then use FastOp starting
    // at the refused store. This never repeats a guest read or write.
    #[cold]
    unsafe fn resume(&self, cpu: &mut Cpu, parts: &[&[FastOp]], values: &Values, before: usize) {
        let mut previous = self.steps[..before]
            .iter()
            .enumerate()
            .filter(|(_, step)| !matches!(step.kind, Kind::Add | Kind::AddSave | Kind::Shift));
        let saved_ip = cpu.rip;
        for part in parts {
            cpu.rip = part[0].ip;
            for (i, op) in part.iter().enumerate() {
                if matches!(op.kind, K_CMPJ_RR | K_CMPJ_RI) {
                    cpu.rip = saved_ip;
                    return;
                }
                if i + 1 == part.len() {
                    cpu.rip = next(op);
                }
                if matches!(op.kind, K_MOV_MR | K_MOV_RM) {
                    if let Some((n, _)) = previous.next() {
                        if op.kind == K_MOV_RM {
                            cpu.rset(op.r0, op.w, values[FIRST + n]);
                        }
                        continue;
                    }
                }
                let fx = unsafe { exec(cpu, op) };
                debug_assert!(matches!(fx, Fx::Done));
            }
        }
        unreachable!("a proved stream ends with a register comparison")
    }

    #[inline(always)]
    pub(super) unsafe fn execute(
        &self,
        cpu: &mut Cpu,
        parts: &[&[FastOp]],
        scratch: &mut Scratch,
    ) -> Option<()> {
        let values = scratch.0.get_or_insert_with(|| [0; SLOTS]);
        if cpu.jx.lb_on != 0 {
            unsafe { self.execute_inner::<true>(cpu, parts, values) }
        } else {
            unsafe { self.execute_inner::<false>(cpu, parts, values) }
        }
    }

    #[inline(never)]
    unsafe fn execute_inner<const TRACK: bool>(
        &self,
        cpu: &mut Cpu,
        parts: &[&[FastOp]],
        values: &mut Values,
    ) -> Option<()> {
        debug_assert_eq!(values[ZERO as usize], 0);
        let table = cpu.gpr[self.table.base as usize].wrapping_add_signed(self.table.disp);
        if table & 3 != 0 || !is_valid_guest_range(table, 4 << (64 - self.table.shift)) {
            return None;
        }
        let mut frame = 0;
        if let Some(bounds) = &self.frame {
            frame = cpu.gpr[bounds.base as usize];
            let first = frame.wrapping_add_signed(i64::from(bounds.lo));
            let bytes = (i64::from(bounds.hi) - i64::from(bounds.lo)) as usize + 8;
            if !is_valid_guest_range(first, bytes) {
                return None;
            }
        }
        values[..16].copy_from_slice(&cpu.gpr);
        let mut writes = self.writes;
        let mut steps = self.steps.iter().enumerate();
        while let Some((i, step)) = steps.next() {
            let value = match step.kind {
                Kind::Reload => unsafe {
                    mem::load_acq(frame.wrapping_add(step.disp) as usize, 64)
                },
                Kind::Save => {
                    unsafe {
                        mem::store_rel(
                            frame.wrapping_add(step.disp) as usize,
                            64,
                            step.a.get(values),
                        )
                    };
                    continue;
                }
                Kind::Lookup => {
                    let p = table + 4 * (value(values, step.a.slot) >> self.table.shift);
                    unsafe { mem::load_acq_aligned(p as usize, 32) }
                }
                Kind::Shift => {
                    let amount = step.b.get(values) & 63;
                    writes |= u16::from(amount != 0) << step.reg;
                    step.a.get(values) << amount
                }
                Kind::Add => step.address(values),
                Kind::AddSave => {
                    let (_, save) = steps.next().expect("combined save");
                    let p = step.address(values);
                    unsafe { mem::store_rel(frame.wrapping_add(save.disp) as usize, 64, p) };
                    p
                }
                Kind::Decode
                | Kind::DecodeEmit
                | Kind::DecodeSpill
                | Kind::DecodeSpillReload
                | Kind::DecodeAdvance
                | Kind::DecodeReloadAdvance
                | Kind::Emit => {
                    let (n, emit, word) = if !matches!(step.kind, Kind::Emit) {
                        let src = value(values, step.a.slot);
                        let p = table + 4 * (src >> self.table.shift);
                        let row = unsafe { mem::load_acq_aligned(p as usize, 32) };
                        let amount = (row >> 16) & 63;
                        writes |= u16::from(amount != 0) << step.reg;
                        values[FIRST + i] = row;
                        values[usize::from(step.b.slot) & (SLOTS - 1)] = src << amount;
                        if matches!(step.kind, Kind::Decode) {
                            continue;
                        }
                        if matches!(step.kind, Kind::DecodeSpill | Kind::DecodeSpillReload) {
                            let (_, save) = steps.next().expect("combined spill");
                            unsafe {
                                mem::store_rel(
                                    frame.wrapping_add(save.disp) as usize,
                                    64,
                                    save.a.get(values),
                                )
                            };
                            let (idx, follow) = steps.next().expect("combined frame access");
                            let addr = frame.wrapping_add(follow.disp) as usize;
                            if matches!(step.kind, Kind::DecodeSpillReload) {
                                values[FIRST + idx] = unsafe { mem::load_acq(addr, 64) };
                            } else {
                                unsafe { mem::store_rel(addr, 64, follow.a.get(values)) };
                            }
                        }
                        let (n, emit) = steps.next().expect("combined output");
                        (n, emit, row)
                    } else {
                        (i, step, value(values, step.reg))
                    };
                    let p = emit.address(values);
                    if !is_valid_guest_range(p, 2) {
                        unsafe { self.resume(cpu, parts, values, n) };
                        return Some(());
                    }
                    unsafe { emit_pair(p, word) };
                    if matches!(step.kind, Kind::DecodeAdvance | Kind::DecodeReloadAdvance) {
                        if matches!(step.kind, Kind::DecodeReloadAdvance) {
                            let (slot, reload) = steps.next().expect("combined reload");
                            values[FIRST + slot] = unsafe {
                                mem::load_acq(frame.wrapping_add(reload.disp) as usize, 64)
                            };
                        }
                        let (slot, add) = steps.next().expect("combined advance");
                        let addr = value(values, add.a.slot).wrapping_add(word >> 24);
                        values[FIRST + slot] = addr;
                        if matches!(add.kind, Kind::AddSave) {
                            let (_, save) = steps.next().expect("combined pointer save");
                            unsafe {
                                mem::store_rel(frame.wrapping_add(save.disp) as usize, 64, addr)
                            };
                        }
                    }
                    continue;
                }
            };
            values[FIRST + i] = value;
        }
        if TRACK {
            while writes != 0 {
                let i = writes.trailing_zeros() as usize;
                cpu.rset_mode(true, i as u8, 64, self.outputs[i].get(values));
                writes &= writes - 1;
            }
        } else {
            // All 16 outputs have a definition. An untouched register
            // projects its own input. A zero-count 64-bit shift also
            // projects the unchanged value. Only width tracking needs
            // to distinguish those cases from actual register writes.
            for (dst, field) in cpu.gpr.iter_mut().zip(&self.outputs) {
                *dst = field.get(values);
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_pointer_updates_require_the_exact_reload_and_high_byte() {
        let row = FIRST as u8;
        let zero = Field::new(ZERO);
        let stride = Field::new(row).narrow(32).shr(24);
        for change in 0..7 {
            let mut steps = [
                Step::new(Kind::Decode, Field::new(3), Field::new(100), 3, 0),
                Step::new(Kind::Emit, Field::new(14), zero, row, 0),
                Step::new(Kind::Reload, zero, zero, 0, 8),
                Step::new(Kind::Add, Field::new(row + 2), stride, 0, 0),
                Step::new(Kind::Save, Field::new(row + 3), zero, 0, 8),
            ];
            match change {
                0 => {}
                1 => steps[1].reg = 3,
                2 => steps[2].kind = Kind::Save,
                3 => steps[3].a.slot = 14,
                4 => steps[3].a = steps[3].a.narrow(32),
                5 => steps[3].b.right -= 1,
                _ => steps[3].disp = 1,
            }
            Step::combine(&mut steps);
            assert_eq!(
                matches!(steps[0].kind, Kind::DecodeReloadAdvance),
                change == 0
            );
            assert!(matches!(steps[3].kind, Kind::AddSave));
        }
    }

    #[test]
    fn fields_compose_zero_extension_and_right_shifts_without_wrapping_the_shift_count() {
        let mut v = [0; SLOTS];
        for x in [u64::MAX, 1 << 63, 0x7131_981a_5982_ae65, 0x1_8000_0001] {
            v[0] = x;
            for w in [32, 64] {
                for n in 1..w {
                    let high = Field::new(0).narrow(w).shr(n);
                    let y = (if w == 32 { x as u32 as u64 } else { x }) >> n;
                    assert_eq!(high.get(&v), y);
                    for m in 1..32 {
                        assert_eq!(high.narrow(32).shr(m).get(&v), (y as u32 >> m) as u64);
                        assert_eq!(high.narrow(64).shr(m).get(&v), y >> m);
                    }
                }
            }
        }
    }
}
