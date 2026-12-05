//! A retention request is only a copy budget. Never narrow the shader's
//! interval or write the application's table. A replay must independently
//! validate the actual compiled code and each consumer of an omitted entry.

use super::*;
use std::collections::BTreeSet;

#[derive(Clone)]
pub(super) struct Selection {
    space: u32,
    first: u32,
    keep: BTreeSet<u32>,
}

impl Selection {
    pub fn parse(s: &str) -> Result<Self, String> {
        const SYNTAX: &str =
            "PORT_D3D12_DISPATCH_TEXTURE_SUBSET needs decimal SPACE:FIRST=REG,REG,... or SPACE:FIRST=none";
        fn number(s: &str) -> Result<u32, String> {
            if !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(SYNTAX.into());
            }
            s.parse().map_err(|_| SYNTAX.into())
        }
        let (range, list) = s.split_once('=').ok_or(SYNTAX)?;
        let (space, first) = range.split_once(':').ok_or(SYNTAX)?;
        let (space, first) = (number(space)?, number(first)?);
        let mut keep = BTreeSet::new();
        if list != "none" {
            for reg in list.split(',') {
                let reg = number(reg)?;
                if reg < first || !keep.insert(reg) || keep.len() > MAX_SLOTS {
                    return Err(format!(
                        "invalid, duplicate or excessive texture subset member t{reg}"
                    ));
                }
            }
        }
        Ok(Self { space, first, keep })
    }

    pub fn matches(&self, s: Slot) -> bool {
        s.texture_array() && s.space == self.space && s.first_register == self.first
    }

    pub fn resolve(
        &self,
        ranges: &[Slot],
        dxil: &[u8],
        rs: &RootSignature,
        location: impl Fn(Slot, usize) -> Result<u32, String>,
    ) -> Result<Self, String> {
        let &range = ranges
            .iter()
            .find(|&&s| self.matches(s))
            .ok_or("texture subset does not name a Texture2D SRV array declaration")?;
        let end = self.first + range.count;
        if self.keep.last().is_some_and(|&r| r >= end) {
            return Err("texture subset register outside the declared extent".into());
        }
        let Source::Table { parameter, .. } = range.source else {
            unreachable!()
        };
        let base = location(range, parameter)?;
        let mut needed = Vec::new();

        // Root parameters and register spaces can independently name the
        // same physical entries. Keep these even for an empty request.
        for &other in ranges {
            let Source::Table { parameter, .. } = other.source else {
                continue;
            };
            if other == range || other.class == DescriptorRangeType::Sampler {
                continue;
            }
            let start = location(other, parameter)?;
            let lo = base.max(start);
            let hi = (base + range.count).min(start + other.count);
            if lo < hi {
                needed.push((self.first + (lo - base), self.first + (hi - base)));
            }
        }
        // Keep every independent ordinary selection in this declaration,
        // including an overlapping dynamic interval. No live selector value
        // enters planning. Replay checks the compiled consumers separately.
        let rows = dxil_metal::native_dxil::indexed::source(dxil, rs)
            .map_err(|e| format!("cannot establish texture subset consumers: {e}"))?;
        let mut indexed = false;
        for a in rows {
            if a.class != range.class
                || a.space != self.space
                || !(self.first..end).contains(&a.register)
            {
                continue;
            }
            let hi = a
                .count
                .and_then(|n| a.register.checked_add(n))
                .filter(|&hi| hi > a.register && hi <= end)
                .ok_or("invalid texture access extent")?;
            if a.guarded_texture {
                indexed = true;
            } else {
                needed.push((a.register, hi));
            }
        }
        if !indexed {
            return Err("texture subset requires a guarded indexed texture consumer".into());
        }
        needed.sort_unstable();
        let mut retained = self.clone();
        let mut through = self.first;
        for (lo, hi) in needed {
            for reg in lo.max(through)..hi {
                retained.keep.insert(reg);
                if retained.keep.len() > MAX_BINDINGS {
                    return Err("too many independent texture bindings".into());
                }
            }
            through = through.max(hi);
        }
        Ok(retained)
    }

    pub fn omitted(&self, slot: Slot) -> Option<u32> {
        if !self.matches(slot) {
            return None;
        }
        let next = self
            .keep
            .range(slot.register..)
            .next()
            .copied()
            .unwrap_or(self.first + slot.count);
        (next > slot.register).then_some(next - slot.register)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subset_is_explicit_and_uses_absolute_registers() {
        assert!(Selection::parse("3:7=none").unwrap().keep.is_empty());
        let s = Selection::parse("3:7=10,7").unwrap();
        assert_eq!((s.space, s.first, s.keep), (3, 7, BTreeSet::from([7, 10])));
        for bad in [
            "",
            "none",
            "3:7=",
            "3:7=6",
            "3:7=7,7",
            "3:7=7,",
            "3:7=none,7",
            "3:-7=none",
            "3:7=+7",
            "3:7=4294967296",
            "3:7= 7",
            "3:7=7=7",
        ] {
            assert!(Selection::parse(bad).is_err(), "{bad}");
        }
    }
}
