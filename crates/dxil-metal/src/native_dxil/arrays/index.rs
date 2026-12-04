//! Sound unsigned bounds for common descriptor selectors. This only limits the
//! set the host must validate. The shader still executes the original SSA,
//! including wrapping arithmetic, in each lane. Unknowns widen to the full
//! domain. Neither a uniform bit nor a captured index is a range proof.
use super::super::ir::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bounds {
    pub lo: u32,
    pub hi: u32,
}

impl Bounds {
    const ANY: Self = Self {
        lo: 0,
        hi: u32::MAX,
    };

    pub fn exact(x: u32) -> Self {
        Self { lo: x, hi: x }
    }

    fn union(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    fn binary(self, code: u32, b: Self) -> Option<Self> {
        let (lo, hi) = match code {
            // Ignore nsw/nuw. If wrapping is possible, give up the bound.
            0 => (self.lo.checked_add(b.lo)?, self.hi.checked_add(b.hi)?),
            1 => (self.lo.checked_sub(b.hi)?, self.hi.checked_sub(b.lo)?),
            2 => (self.lo.checked_mul(b.lo)?, self.hi.checked_mul(b.hi)?),
            5 if b.lo != 0 => (0, self.hi.min(b.hi - 1)), // urem
            8 if b.hi < 32 => (self.lo >> b.hi, self.hi >> b.lo), // lshr
            10 => (0, self.hi.min(b.hi)),                 // and
            11 => (self.lo.max(b.lo), self.hi.saturating_add(b.hi)), // or
            _ => return None,
        };
        Some(Self { lo, hi })
    }

    /// One forward pass. A back edge or later definition still has ANY when
    /// read, so even cyclic phis are conservative. Rebuilt on each verification.
    pub fn analyze(ir: &Shader) -> Vec<Self> {
        let mut values = ir
            .values
            .iter()
            .map(|v| match (&v.ty, &v.data) {
                (&UINT, Data::Zero) => Self::exact(0),
                (&UINT, Data::Bits(n)) if *n <= u32::MAX as u64 => Self::exact(*n as u32),
                _ => Self::ANY,
            })
            .collect::<Vec<_>>();
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            let Some(id) = i.result else { continue };
            if ir.values[id].ty != UINT {
                continue;
            }
            let range = match (&i.op, i.args.as_slice()) {
                (Op::Binary { code, .. }, &[a, b]) => values[a].binary(*code, values[b]),
                (Op::Select, &[_, a, b]) => Some(values[a].union(values[b])),
                (Op::Phi(_), ids) => ids.iter().map(|&x| values[x]).reduce(Self::union),
                _ => None,
            };
            values[id] = range.unwrap_or(Self::ANY);
        }
        values
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsigned_bounds_include_each_defined_result_and_widen_on_wrap() {
        let a = Bounds {
            lo: u32::MAX - 3,
            hi: u32::MAX,
        };
        assert_eq!(a.binary(0, Bounds::exact(1)), None);
        assert_eq!(a.binary(2, Bounds::exact(2)), None);
        assert_eq!(Bounds::ANY.binary(1, Bounds::exact(1)), None);
        assert_eq!(Bounds::ANY.binary(5, Bounds::exact(0)), None);
        assert_eq!(Bounds::ANY.binary(8, Bounds::exact(32)), None);
        for code in [0, 1, 2, 5, 8, 10, 11] {
            for lo in [0u32, 1, 7, 30, 0x7ffffffd, u32::MAX - 4] {
                for base in [0u32, 1, 2, 9, 29, u32::MAX - 4] {
                    let (a, b) = (
                        Bounds { lo, hi: lo + 4 },
                        Bounds {
                            lo: base,
                            hi: base + 4,
                        },
                    );
                    let span = a.binary(code, b).unwrap_or(Bounds::ANY);
                    for x in a.lo..=a.hi {
                        for y in b.lo..=b.hi {
                            let actual = match code {
                                0 => x.wrapping_add(y),
                                1 => x.wrapping_sub(y),
                                2 => x.wrapping_mul(y),
                                5 if y != 0 => x % y,
                                8 if y < 32 => x >> y,
                                10 => x & y,
                                11 => x | y,
                                _ => continue,
                            };
                            assert!((span.lo..=span.hi).contains(&actual));
                        }
                    }
                }
            }
        }
    }
}
