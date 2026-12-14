//! One fast guard for the live words of an aligned table row.
//! Keep all addressing inside the successful branch. A short row can
//! still expose some words, and a null address must expose none.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct WordSpan {
    first: u32,
    mask: u32,
    end: u32,
    component: &'static str,
}

impl WordSpan {
    pub(super) fn new(first: u32, mask: u32, ty: Ty) -> Option<Self> {
        if !matches!(mask, 3 | 7 | 15) {
            return None;
        }
        Self::masked(first, mask, ty)
    }

    pub(super) fn masked(first: u32, mask: u32, ty: Ty) -> Option<Self> {
        let component = match ty {
            Ty::Resource(Scalar::F32) | Ty::CBuffer(Scalar::F32) => "float",
            Ty::Resource(Scalar::U32) | Ty::CBuffer(Scalar::U32) => "uint",
            _ => return None,
        };
        if mask > 15 || mask.count_ones() < 2 {
            return None;
        }
        // The last live lane, not the population count, determines the
        // required extent. Table descriptor lengths are 32-bit byte counts.
        let end = first.checked_add(mask.ilog2() + 1)?.checked_mul(4)?;
        Some(Self {
            first,
            mask,
            end,
            component,
        })
    }

    pub(super) fn emit(self, s: &mut String, id: Id) {
        let Self {
            first,
            mask,
            end,
            component,
        } = self;
        writeln!(s, "    if ((p != nullptr) & (uint(size) >= {end}u)) {{").unwrap();
        for lane in 0..4 {
            if mask & (1 << lane) == 0 {
                continue;
            }
            let word = first + lane;
            writeln!(s, "      v{id}[{lane}] = as_type<{component}>(p[{word}u]);").unwrap();
        }
        writeln!(
            s,
            "    }} else {{
      v{id} = as_type<{component}4>(pf_partial_record(p, uint(size) >> 2, {first}u, {mask}u));
    }}"
        )
        .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_require_an_expressible_byte_limit() {
        for mask in 0..=16u32 {
            let ty = Ty::CBuffer(Scalar::U32);
            let last = u32::MAX / 4 - mask.count_ones();
            assert_eq!(
                WordSpan::new(last, mask, ty).is_some(),
                matches!(mask, 3 | 7 | 15)
            );
            assert!(WordSpan::new(last + 1, mask, ty).is_none());
            assert!(WordSpan::new(u32::MAX, mask, ty).is_none());
        }
        assert!(WordSpan::new(0, 15, UINT).is_none());
    }
}
