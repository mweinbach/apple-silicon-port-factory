//! Checked access for transient USER32 string and structure arguments.

use crate::kernel32::memory::inaccessible;

#[inline]
unsafe fn on_current_stack(address: usize, size: usize) -> bool {
    let teb = crate::teb::current_raw();
    if teb.is_null() {
        return false;
    }
    let base: usize = crate::teb::field(teb, crate::teb::off::STACK_BASE);
    let limit: usize = crate::teb::field(teb, crate::teb::off::STACK_LIMIT);
    limit != 0
        && address >= limit
        && address < base
        && address.checked_add(size).is_some_and(|end| end <= base)
}

pub(crate) unsafe fn valid(address: usize, size: usize, write: bool) -> bool {
    address > u16::MAX as usize
        && inaccessible(address, size, write).is_none()
        && (on_current_stack(address, size)
            || !crate::heap::size(address as *mut _).is_some_and(|limit| size > limit))
}

/// Capture an unaligned guest string before dispatching a callback. Probe each guest
/// page before touching it, including the second byte of a straddling WCHAR.
pub(crate) unsafe fn text(name: *const u8, ansi: bool, max_units: usize) -> Option<String> {
    if ansi {
        let bytes = ansi_bytes(name, max_units)?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        String::from_utf16(&wide_units(name.cast(), max_units)?).ok()
    }
}

/// Keep byte lengths intact for ANSI callbacks and explicit codepage conversion.
pub(super) unsafe fn ansi_bytes(name: *const u8, max_units: usize) -> Option<Vec<u8>> {
    Some(units(name, true, max_units)?.into_iter().map(|c| c as u8).collect())
}

/// Win32 controls can own isolated WCHARs, including unpaired surrogates.
/// Keep those units verbatim where no Unicode scalar conversion is needed.
pub(super) unsafe fn wide_units(name: *const u16, max_units: usize) -> Option<Vec<u16>> {
    units(name.cast(), false, max_units)
}

unsafe fn units(name: *const u8, ansi: bool, max_units: usize) -> Option<Vec<u16>> {
    let start = name as usize;
    if start <= u16::MAX as usize {
        return None;
    }
    let width = if ansi { 1 } else { 2 };
    let limit = crate::heap::size(name.cast_mut().cast()).unwrap_or(usize::MAX);
    let mut checked = start;
    let mut units = Vec::new();
    for i in 0..max_units {
        let offset = i.checked_mul(width)?;
        if offset.checked_add(width)? > limit {
            return None;
        }
        let address = start.checked_add(offset)?;
        let end = address.checked_add(width)?;
        if end > checked {
            let span = (4096 - (address & 4095)).max(width).min(limit - offset);
            checked = address.checked_add(span)?;
            if inaccessible(address, span, false).is_some() {
                return None;
            }
        }
        let unit = if ansi {
            *name.add(offset) as u16
        } else {
            name.add(offset).cast::<u16>().read_unaligned()
        };
        if unit == 0 {
            return Some(units);
        }
        units.push(unit);
    }
    None
}
