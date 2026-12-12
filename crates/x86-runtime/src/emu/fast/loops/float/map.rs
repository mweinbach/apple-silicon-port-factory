//! Pointwise floating-point transforms. The proof accounts for every
//! store, all arithmetic, and every read before the first store. Each row
//! is loaded in full, in guest order, before storing any of its results.

use super::*;
use Value::{Entry, Read};
mod last;

#[derive(Clone, Copy)]
enum Transform {
    Binary {
        op: u8,
        fixed: Option<u8>,
        reverse: bool,
    },
    ScaleAdd {
        scale: u8,
        bias: Option<u8>,
        scale_left: bool,
        sum_left: bool,
        second: bool,
    },
    Clip {
        scale: u8,
        low: u8,
        high: u8,
    },
}

fn order<T>(a: T, b: T, reverse: bool) -> (T, T) {
    if reverse {
        (b, a)
    } else {
        (a, b)
    }
}

impl Transform {
    // Infer a candidate from the first store, then prove it again for
    // every output. Only the proof decides whether it can run.
    fn candidate(t: &Trace, pair: bool) -> Option<Self> {
        let root = t.get(t.stores.first()?.1)?;
        if root.op == BLEND && !pair {
            let min = t.get(root.a)?;
            let product = t.get(min.b)?;
            return Some(Self::Clip {
                scale: t.fixed(product.b)?,
                low: t.fixed(root.b)?,
                high: t.fixed(min.a)?,
            });
        }
        if root.op > 5 {
            return None;
        }
        for rev in [false, true] {
            let (a, b) = order(root.a, root.b, rev);
            if root.op == 0 {
                if let Some(product) = t.get(a) {
                    if product.op == 2 {
                        let scale_left = t.fixed(product.a).is_some();
                        let (read, k) = order(product.a, product.b, scale_left);
                        let Value::Read(i) = read else { continue };
                        return Some(Self::ScaleAdd {
                            scale: t.fixed(k)?,
                            bias: if pair { None } else { Some(t.fixed(b)?) },
                            scale_left,
                            sum_left: rev,
                            second: pair && i != 0,
                        });
                    }
                }
            }
            if a == Read(0) && matches!(b, Value::Read(_) | Value::Entry(_)) {
                let fixed = if pair { None } else { Some(t.fixed(b)?) };
                return Some(Self::Binary {
                    op: root.op,
                    fixed,
                    reverse: rev,
                });
            }
        }
        None
    }

    fn prove(self, t: &Trace) -> Option<()> {
        let mut proof = Proof::new(t);
        let count = t.stores.len() as u8;
        for (i, &(_, expected)) in t.stores.iter().enumerate() {
            let x = Read(i as u8);
            let y = Read(count + i as u8);
            let actual = match self {
                Self::Binary { op, fixed, reverse } => {
                    let (a, b) = order(x, fixed.map_or(y, Entry), reverse);
                    proof.binary(op, a, b)?
                }
                Self::ScaleAdd {
                    scale,
                    bias,
                    scale_left,
                    sum_left,
                    second,
                } => {
                    let (v, term) = order(x, y, second);
                    let (a, b) = order(v, Entry(scale), scale_left);
                    let product = proof.binary(2, a, b)?;
                    let (a, b) = order(product, bias.map_or(term, Entry), sum_left);
                    proof.binary(0, a, b)?
                }
                Self::Clip { scale, low, high } => {
                    let product = proof.binary(2, x, Entry(scale))?;
                    let a = proof.binary(4, Entry(high), product)?;
                    let mask = proof.binary(LT, product, Entry(low))?;
                    proof.take(Expr {
                        op: BLEND,
                        a,
                        b: Entry(low),
                        mask: Some(mask),
                    })?
                }
            };
            if actual != expected {
                return None;
            }
        }
        proof.complete().then_some(())
    }
}

pub(super) struct Map {
    lanes: Lanes,
    a: Row,
    b: Option<Row>,
    out: Row,
    transform: Transform,
    last: last::Last,
}

impl Map {
    pub(super) fn prove(t: &Trace) -> Option<Self> {
        let count = t.stores.len();
        if t.incoming & t.written != 0
            || !matches!(count, 1 | 2 | 4)
            || !(t.reads.len() == count || t.reads.len() == 2 * count)
        {
            return None;
        }
        let (a, b) = t.reads.split_at(count);
        let transform = Transform::candidate(t, !b.is_empty())?;
        transform.prove(t)?;
        let bytes = t.lanes.bytes();
        let dst: Vec<_> = t.stores.iter().map(|s| s.0).collect();
        Some(Self {
            lanes: t.lanes,
            a: Row::new(a, bytes)?,
            b: if b.is_empty() {
                None
            } else {
                Some(Row::new(b, bytes)?)
            },
            out: Row::new(&dst, bytes)?,
            transform,
            last: last::Last::new(t),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.last.heap_bytes()
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, n: u32) -> bool {
        let bytes = self.lanes.bytes();
        if bytes == 16 && !mem::tso_vec() {
            return false;
        }
        let (Some(a), Some(out)) = (self.a.bind(cpu, n, bytes), self.out.bind(cpu, n, bytes))
        else {
            return false;
        };
        let b = if let Some(row) = self.b {
            let Some(b) = row.bind(cpu, n, bytes) else {
                return false;
            };
            Some(b)
        } else {
            None
        };
        {
            let rows = Rows {
                a,
                b,
                out,
                n: n - 1,
                count: self.out.count,
            };
            unsafe {
                match self.lanes {
                    Lanes::Ss => rows.run::<f32>(cpu, self),
                    Lanes::Sd => rows.run::<f64>(cpu, self),
                    Lanes::Ps => rows.run::<Packed<false>>(cpu, self),
                    Lanes::Pd => rows.run::<Packed<true>>(cpu, self),
                }
            }
        }
        true
    }
}

struct Rows {
    a: Range,
    b: Option<Range>,
    out: Range,
    n: u32,
    count: u8,
}

impl Rows {
    #[inline(always)]
    unsafe fn run<T: Element>(&self, cpu: &mut Cpu, map: &Map) {
        if self.n != 0 && !(map.lanes == Lanes::Ps && unsafe { self.scale_ps(cpu, map.transform) })
        {
            unsafe { self.apply::<T>(cpu, map.transform) };
        }
        unsafe { map.last.publish::<T>(cpu, self) };
    }

    // A normal, finite multiplier cannot produce 0 * infinity. Thus a
    // NaN result can only come from the other input, whose sign and
    // payload x86 preserves while setting its quiet bit. Avoid a horizontal
    // test and a scalar branch per vector. Keep the ordinary FP path if
    // even one scale lane can be zero, subnormal, infinite or NaN.
    #[inline(never)]
    unsafe fn scale_ps(&self, cpu: &Cpu, transform: Transform) -> bool {
        let (scale, reverse) = match transform {
            Transform::Binary {
                op: 2,
                fixed: Some(scale),
                reverse,
            } => (scale, reverse),
            Transform::Clip { scale, .. } if !crate::emu::denorm::minmax_flush() => (scale, false),
            Transform::ScaleAdd {
                scale,
                scale_left,
                bias: None,
                ..
            } => (scale, scale_left),
            _ => return false,
        };
        let bits = cpu.xmm[usize::from(scale)];
        if !(0..4).all(|i| matches!((bits >> (i * 32 + 23)) & 255, 1..=254)) {
            return false;
        }
        #[cfg(target_os = "macos")]
        if hw_tso::mapped(
            self.n as usize * usize::from(self.count),
            self.b.is_some(),
            move || unsafe { self.scale_rows::<true>(cpu, transform, bits, reverse) },
        ) {
            return true;
        }
        unsafe { self.scale_rows::<false>(cpu, transform, bits, reverse) };
        true
    }

    unsafe fn scale_rows<const HW: bool>(
        &self,
        cpu: &Cpu,
        transform: Transform,
        bits: u128,
        reverse: bool,
    ) {
        use core::arch::aarch64::*;
        unsafe {
            let f = |v| core::mem::transmute::<u128, float32x4_t>(v);
            let factor = f(bits);
            let multiply = |x: Packed<false, HW>| {
                let src = f(x.bits());
                let (a, b) = order(src, factor, reverse);
                let product = vmulq_f32(a, b);
                let quiet = vorrq_u32(vreinterpretq_u32_f32(src), vdupq_n_u32(0x0040_0000));
                let result = vbslq_u32(vceqq_f32(src, src), vreinterpretq_u32_f32(product), quiet);
                vreinterpretq_f32_u32(result)
            };
            let pack =
                |v| Packed::<false, HW>::unpack(core::mem::transmute::<float32x4_t, u128>(v));
            match transform {
                Transform::Clip { low, high, .. } => {
                    let lo = f(cpu.xmm[usize::from(low)]);
                    let hi = f(cpu.xmm[usize::from(high)]);
                    self.stream::<Packed<false, HW>, false>(!HW, |x, _| {
                        let p = multiply(x);
                        // MINPS returns its second input on equality or
                        // unordered. The later blend compares the original
                        // product with the lower bound, even if low > high.
                        let upper = vbslq_f32(vcltq_f32(hi, p), hi, p);
                        pack(vbslq_f32(vcltq_f32(p, lo), lo, upper))
                    });
                }
                Transform::ScaleAdd {
                    sum_left, second, ..
                } => {
                    self.stream::<Packed<false, HW>, true>(!HW, |x, y| {
                        let (v, term) = order(x, y, second);
                        let (a, b) = order(pack(multiply(v)), term, sum_left);
                        a.binary(0, b, false)
                    });
                }
                _ => self.stream::<Packed<false, HW>, false>(!HW, |x, _| pack(multiply(x))),
            }
        }
    }

    #[inline(never)]
    unsafe fn apply<T: Element>(&self, cpu: &Cpu, transform: Transform) {
        let k = |r: u8| T::unpack(cpu.xmm[usize::from(r)]);
        match transform {
            Transform::Binary {
                op: 2,
                fixed: Some(kreg),
                reverse,
            } => {
                let factor = k(kreg);
                unsafe {
                    self.map::<T, false>(|x, _| {
                        let (a, b) = order(x, factor, reverse);
                        a.binary(2, b, false)
                    })
                }
            }
            Transform::Binary { op, fixed, reverse } => {
                let rhs = fixed.map(k);
                let flush = op >= 4 && crate::emu::denorm::minmax_flush();
                let binary = |x, y| {
                    let (a, b) = order(x, rhs.unwrap_or(y), reverse);
                    a.binary(op, b, flush)
                };
                if fixed.is_some() {
                    unsafe { self.map::<T, false>(binary) }
                } else {
                    unsafe { self.map::<T, true>(binary) }
                }
            }
            Transform::ScaleAdd {
                scale,
                bias,
                scale_left,
                sum_left,
                second,
            } => {
                let factor = k(scale);
                let bias = bias.map(k);
                let calculate = |x: T, y: T| {
                    let (v, term) = order(x, y, second);
                    let (a, b) = order(v, factor, scale_left);
                    let p = a.binary(2, b, false);
                    let (a, b) = order(p, bias.unwrap_or(term), sum_left);
                    a.binary(0, b, false)
                };
                if bias.is_some() {
                    unsafe { self.map::<T, false>(calculate) }
                } else {
                    unsafe { self.map::<T, true>(calculate) }
                }
            }
            Transform::Clip { scale, low, high } => {
                let (factor, lo, hi) = (k(scale), k(low), k(high));
                unsafe {
                    self.map::<T, false>(|x, _| {
                        let p = x.binary(2, factor, false);
                        let upper = hi.binary(4, p, false);
                        let mask = sk::cmp_ps(p.bits(), lo.bits(), 1);
                        T::unpack(sk::blendvps(upper.bits(), lo.bits(), mask))
                    })
                }
            }
        }
    }

    #[inline(always)]
    unsafe fn map<T: Element, const PAIR: bool>(&self, f: impl Fn(T, T) -> T) {
        unsafe { self.stream::<T, PAIR>(false, f) };
    }

    #[inline(always)]
    unsafe fn stream<T: Element, const PAIR: bool>(&self, hints: bool, f: impl Fn(T, T) -> T) {
        let b = if PAIR {
            self.b.expect("proved second stream")
        } else {
            self.a
        };
        debug_assert_eq!(PAIR, self.b.is_some());
        macro_rules! row {
            ($k:literal) => {
                for i in 0..self.n {
                    // Software barriers can stall successive cache misses.
                    // Look ahead by 64 packed vectors, staying inside the
                    // validated rows and leaving all guest accesses in order.
                    const AHEAD: u32 = 64 / $k;
                    if hints && self.n >= 512 && i + AHEAD < self.n {
                        let future = i + AHEAD;
                        unsafe {
                            core::arch::asm!(
                                "prfm pldl1keep, [{addr}]",
                                addr = in(reg) self.a.at(future),
                                options(nostack, preserves_flags)
                            );
                            if PAIR {
                                core::arch::asm!(
                                    "prfm pldl1keep, [{addr}]",
                                    addr = in(reg) b.at(future),
                                    options(nostack, preserves_flags)
                                );
                            }
                            core::arch::asm!(
                                "prfm pstl1keep, [{addr}]",
                                addr = in(reg) self.out.at(future),
                                options(nostack, preserves_flags)
                            );
                        }
                    }
                    let read = |s: Range| -> [T; $k] {
                        core::array::from_fn(|j| unsafe { T::load(s.at(i) + j * T::BYTES) })
                    };
                    let lhs = read(self.a);
                    let rhs = if PAIR { read(b) } else { lhs };
                    for j in 0..$k {
                        let r = f(lhs[j], rhs[j]);
                        unsafe { r.store(self.out.at(i) + j * T::BYTES) };
                    }
                }
            };
        }
        match self.count {
            1 => {
                row!(1)
            }
            2 => {
                row!(2)
            }
            4 => {
                row!(4)
            }
            _ => unreachable!(),
        }
    }
}
