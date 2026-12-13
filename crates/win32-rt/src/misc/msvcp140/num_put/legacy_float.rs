// Win64 MSVC num_put::_Fput. The exports in Wine 12.0-rc2
// dlls/msvcp{80,90,100,110,120} have four size_t parameters.
// The last is the byte length. The first three represent runs of
// zeroes around the radix and before the exponent. VC6 uses only
// the final two and has a static helper with no this pointer.

use super::super::{ctype, ios::legacy};
use super::*;
use std::iter::{from_fn, repeat_n};

#[derive(Default, Copy, Clone)]
struct Zeroes {
    before: usize,
    after: usize,
    trailing: usize,
}

// Compute the widths from the least significant end. An indefinitely
// repeated final group must not turn a precision into an allocation,
// or make a short, failing stream wait for all separators to be counted.
fn groups(mut digits: usize, grouping: &[u8]) -> (usize, usize) {
    for index in 0..grouping.len() {
        let Some(width) = numeric::grouping_width(grouping, index) else {
            return (index, digits);
        };
        if digits <= width {
            return (index, digits);
        }
        if index + 1 == grouping.len() {
            let more = (digits - 1) / width;
            return (index + more, digits - more * width);
        }
        digits -= width;
    }
    (0, digits)
}

struct FloatField {
    units: Vec<u16>,
    zero: u16,
    punctuation: Punctuation,
    prefix: usize,
    integral: usize,
    fraction: usize,
    exponent: usize,
    zeroes: Zeroes,
    separators: usize,
    leading: usize,
    length: usize,
}

impl FloatField {
    fn build(
        version: u32,
        flags: i32,
        bytes: &[u8],
        mut units: Vec<u16>,
        zero: u16,
        radix: u8,
        mut punctuation: Punctuation,
        mut z: Zeroes,
    ) -> Option<Self> {
        let modern = version >= 110;
        let mut prefix = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
        let hex = modern && flags & FLOAT_FIELD == FLOAT_FIELD;
        if hex
            && bytes.get(prefix) == Some(&b'0')
            && matches!(bytes.get(prefix + 1), Some(b'x' | b'X'))
        {
            prefix += 2;
        }
        let marker = if hex { b'p' } else { b'e' };
        let exponent = bytes
            .iter()
            .position(|&b| b == marker || (modern && b == marker.to_ascii_uppercase()))
            .unwrap_or(bytes.len());
        if !modern && exponent < bytes.len() && flags & UPPER != 0 {
            units[exponent] = b'E' as u16;
        }
        let integral = bytes[..exponent]
            .iter()
            .position(|&b| b == radix)
            .unwrap_or(exponent);
        let has_radix = integral < exponent;
        let fraction = integral + usize::from(has_radix);
        if version == 60 {
            punctuation.grouping.clear();
        }
        let mut omitted = 0;
        if has_radix {
            units[integral] = punctuation.decimal;
        } else if version != 60 {
            z.trailing = 0;
            // VC8-10's ungrouped path only emits these two runs when
            // the decimal point occurs, but includes them in width().
            if !modern {
                omitted = z.after;
                if numeric::grouping_width(&punctuation.grouping, 0).is_none() {
                    omitted = omitted.checked_add(z.before)?;
                    z.before = 0;
                }
            }
            z.after = 0;
        }
        let digits = integral.checked_sub(prefix)?.checked_add(z.before)?;
        let (separators, leading) = groups(digits, &punctuation.grouping);
        let length = bytes
            .len()
            .checked_add(z.before)?
            .checked_add(z.after)?
            .checked_add(z.trailing)?
            .checked_add(separators)?
            .checked_add(omitted)?;
        Some(Self {
            units,
            zero,
            punctuation,
            prefix,
            integral,
            fraction,
            exponent,
            zeroes: z,
            separators,
            leading,
            length,
        })
    }

    fn render(
        &self,
        version: u32,
        fill: u16,
        width: i64,
        flags: i32,
    ) -> impl Iterator<Item = u16> + '_ {
        let pad = (width.max(0) as usize).saturating_sub(self.length);
        let adjust = flags & ADJUST;
        let start = if adjust == INTERNAL { self.prefix } else { 0 };
        let mut digits = self.units[self.prefix..self.integral]
            .iter()
            .copied()
            .chain(repeat_n(self.zero, self.zeroes.before));
        let mut left = self.leading;
        let mut separators = self.separators;
        let grouped = from_fn(move || {
            if left == 0 && separators > 0 {
                separators -= 1;
                left = numeric::grouping_width(&self.punctuation.grouping, separators)?;
                if version >= 110 || self.punctuation.thousands != 0 {
                    return Some(self.punctuation.thousands);
                }
            }
            left = left.checked_sub(1)?;
            digits.next()
        });
        self.units[..start]
            .iter()
            .copied()
            .chain(repeat_n(fill, if adjust == LEFT { 0 } else { pad }))
            .chain(self.units[start..self.prefix].iter().copied())
            .chain(grouped)
            .chain(self.units[self.integral..self.fraction].iter().copied())
            .chain(repeat_n(self.zero, self.zeroes.after))
            .chain(self.units[self.fraction..self.exponent].iter().copied())
            .chain(repeat_n(self.zero, self.zeroes.trailing))
            .chain(self.units[self.exponent..].iter().copied())
            .chain(repeat_n(fill, if adjust == LEFT { pad } else { 0 }))
    }
}

unsafe fn localize(
    version: u32,
    kind: Kind,
    this: *const Facet,
    ios: *const BasicIos,
    flags: i32,
    input: *const u8,
    count: usize,
    zeroes: Zeroes,
) -> Option<FloatField> {
    let mut bytes = Vec::<u8>::new();
    if count > isize::MAX as usize / 2 || bytes.try_reserve_exact(count).is_err() {
        return None;
    }
    if count > 0 {
        ptr::copy_nonoverlapping(input, bytes.as_mut_ptr(), count);
        bytes.set_len(count);
    }
    let radix = crt_locale::numeric_decimal_narrow(ptr::null_mut())
        .first()
        .copied()
        .unwrap_or(b'.');
    let (units, zero, punctuation) = if version >= 110 {
        let held = numeric::HeldLocale::from_ios(ios, true);
        let zero = match kind {
            Kind::Char => {
                let facet = ctype::use_char_facet(&held.words);
                if facet.is_null() {
                    return None;
                }
                u16::from(ctype::char_widen_ch(facet, b'0'))
            }
            Kind::Wide | Kind::Short => {
                let facet = ctype::use_wide_facet(&held.words, kind == Kind::Short);
                if facet.is_null() {
                    return None;
                }
                ctype::wide_widen_ch(facet, b'0')
            }
        };
        (
            numeric::widen(&held.words, kind, &bytes)?,
            zero,
            punctuation(&held.words, kind)?,
        )
    } else {
        let held = numeric::HeldEarlyLocale::from_ios(version, ios);
        let p = held.view().punctuation(kind)?;
        let units = if kind == Kind::Char {
            bytes.iter().copied().map(u16::from).collect()
        } else if version == 60 {
            held.view().widen(kind, &bytes)?
        } else {
            let cvt = this.cast::<u8>().add(16).cast::<u64>();
            let mut state = 0;
            let mut dest = vec![0; count];
            for (source, out) in bytes.iter().zip(dest.iter_mut()) {
                if super::super::codecvt::legacy::mbrtowc_100(out, source, 1, &mut state, cvt) != 1
                {
                    return None;
                }
            }
            dest
        };
        (units, b'0' as u16, p)
    };
    FloatField::build(
        version,
        flags,
        &bytes,
        units,
        zero,
        radix,
        punctuation,
        zeroes,
    )
}

pub(in crate::misc) unsafe extern "win64" fn fput<const V: u32, const K: u8>(
    this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u32,
    input: *const u8,
    before: usize,
    after: usize,
    trailing: usize,
    count: usize,
) -> *mut OutputIterator {
    if result.is_null()
        || first.is_null()
        || ios.is_null()
        || (count != 0 && input.is_null())
        || ((80..=100).contains(&V) && K != b'D' && this.is_null())
    {
        return ptr::null_mut();
    }
    let kind = numeric::early_kind(K);
    let fill = if K == b'D' {
        u16::from(fill as u8)
    } else {
        fill as u16
    };
    let mut out = EarlyIterator::load(first, V);
    let flags = legacy::flags(V, ios);
    let z = Zeroes {
        before,
        after,
        trailing,
    };
    if let Some(field) = localize(V, kind, this, ios, flags, input, count, z) {
        out.emit(V, kind, field.render(V, fill, legacy::width(V, ios), flags));
    } else {
        out.body.failed = 1;
    }
    legacy::set_width(V, ios, 0);
    out.store(result, V);
    result
}

pub(in crate::misc) unsafe extern "win64" fn fput60<const K: u8>(
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u32,
    input: *const u8,
    trailing: usize,
    count: usize,
) -> *mut OutputIterator {
    fput::<60, K>(
        ptr::null(),
        result,
        first,
        ios,
        fill,
        input,
        0,
        0,
        trailing,
        count,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msvcp140::streambuf::legacy as sb;

    #[test]
    fn floating_runs_group_from_right_and_preserve_hex_prefix() {
        let punctuation = Punctuation {
            decimal: 44,
            thousands: 46,
            grouping: vec![3, 2],
            ..Default::default()
        };
        let input = b"-0x12abef.45p+9";
        let flags = FLOAT_FIELD | INTERNAL;
        let field = FloatField::build(
            120,
            flags,
            input,
            input.iter().copied().map(u16::from).collect(),
            48,
            46,
            punctuation,
            Zeroes {
                before: 2,
                after: 1,
                trailing: 3,
            },
        )
        .unwrap();
        let actual: Vec<u16> = field.render(120, 95, 27, flags).collect();
        assert_eq!(
            String::from_utf16(&actual).unwrap(),
            "-0x___1.2a.be.f00,045000p+9"
        );
        assert_eq!(groups(10, &[3, 2, 127]), (2, 5));
        assert_eq!(groups(10, &[127]), (0, 10));
        assert_eq!(groups(usize::MAX, &[1]), (usize::MAX - 1, 1));
    }

    unsafe fn check<const V: u32>(capacity: usize) {
        let mut storage = [0u8; 114];
        let buf = storage.as_mut_ptr().add(1).cast();
        let mut buffer = [0xabu8; 28];
        let mut raw = [0u8; 74];
        let ios = raw.as_mut_ptr().add(1).cast();
        let classic: unsafe extern "win64" fn() -> *const usize = std::mem::transmute(
            crate::lookup(&format!("msvcp{V}.dll"), "?classic@locale@std@@SAAEBV12@XZ").unwrap(),
        );
        write_field(ios, 64, classic());
        write_field(ios, 24, INTERNAL | UPPER);
        legacy::set_width(V, ios, 16);
        sb::init_empty::<V>(buf);
        let output = buffer.as_mut_ptr().add(1);
        sb::char_setp::<V>(buf, output, output.add(capacity));
        let mut source = EarlyIterator::new(buf.cast());
        source.container = std::mem::MaybeUninit::new(0x9abc);
        let mut returned = [0xcdu8; 26];
        let result = returned.as_mut_ptr().add(1).cast();
        let input = b"-12.3e+4!";
        let invoke =
            |first, text, n| fput::<V, b'D'>(ptr::null(), result, first, ios, 95, text, 1, 2, 3, n);
        assert!(invoke(source.address(V), ptr::null(), 8).is_null());
        assert_eq!(legacy::width(V, ios), 16);
        assert_eq!(returned, [0xcd; 26]);
        assert_eq!(invoke(source.address(V), input.as_ptr(), 8), result);
        let out = EarlyIterator::load(result, V);
        assert_eq!(out.body.failed, u8::from(capacity < 16));
        assert_eq!(source.body.failed, 0);
        if V == 80 {
            assert_eq!(out.container.assume_init(), 0x9abc);
        }
        assert_eq!(legacy::width(V, ios), 0);
        let expected = if V >= 110 {
            b"-__120.003000e+4"
        } else {
            b"-__120.003000E+4"
        };
        assert_eq!(&buffer[1..=capacity], &expected[..capacity]);
        assert_eq!(buffer[capacity + 1], 0xab);
        assert_eq!(
            [returned[0], returned[if V == 80 { 25 } else { 17 }]],
            [0xcd; 2]
        );
    }

    #[test]
    fn legacy_float_uses_indirect_iterator_and_consumes_width_on_exhaustion() {
        unsafe {
            check::<80>(16);
            check::<90>(5);
            check::<100>(16);
            check::<110>(16);
            check::<120>(2);
        }
    }
}
