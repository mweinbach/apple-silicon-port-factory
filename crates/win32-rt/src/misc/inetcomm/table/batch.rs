//! IMimePropertySet::CopyProps, MoveProps and DeleteExcept.
//! Microsoft Learn documents 0/NULL as "all" and rejects mismatched pairs.
//! ABI adapted from Wine 12.0-rc2 include/mimeole.idl, Copyright 2007
//! Robert Shearman for CodeWeavers, LGPL-2.1-or-later.

use super::*;
use std::collections::HashSet;

type Body = *mut ComObj<MimeBodyInner>;

struct Selected(HashSet<String>);

impl Selected {
    unsafe fn capture(count: ULONG, names: *const LPCSTR) -> Result<Self, HRESULT> {
        if (count == 0) != names.is_null() {
            return Err(E_INVALIDARG);
        }
        let mut requested = HashSet::new();
        if count != 0 {
            if inaccessible(names as usize, count as usize * size_of::<LPCSTR>(), false).is_some() {
                return Err(E_INVALIDARG);
            }
            for index in 0..count as usize {
                let input = names.add(index).read_unaligned();
                let name = properties::header_name(input)?;
                requested.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                requested.insert(name.to_ascii_lowercase());
            }
        }
        Ok(Self(requested))
    }

    fn matches(&self, name: &str) -> bool {
        self.0.is_empty() || self.0.contains(&name.to_ascii_lowercase())
    }
}

fn retain(state: &mut MimeBodyState, keep: impl Fn(&str) -> bool) {
    let before = state.props.items.len();
    state.props.items.retain(|row| keep(&row.name));
    if state.props.items.len() != before {
        state.props.changed();
        state.dirty = true;
    }
}

pub(in super::super) unsafe extern "win64" fn delete_except(
    this: Body,
    count: ULONG,
    names: *const LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let selected = match Selected::capture(count, names) {
        Ok(names) => names,
        Err(hr) => return hr,
    };
    let mut state = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Err(hr) = state.membership.check_write() {
        return hr;
    }
    retain(&mut state, |name| count != 0 && selected.matches(name));
    S_OK
}

unsafe fn transfer(
    this: Body,
    count: ULONG,
    names: *const LPCSTR,
    destination: LPVOID,
    remove: bool,
) -> Result<(), HRESULT> {
    if this.is_null() || destination.is_null() {
        return Err(E_INVALIDARG);
    }
    let selected = Selected::capture(count, names)?;
    if this.cast::<c_void>() == destination {
        return Ok(());
    }

    // Take a detached snapshot before calling a potentially foreign object.
    // A rejection from the destination must never remove anything at source.
    let (revision, entries) = {
        let state = (*this)
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if remove {
            state.membership.check_write()?;
        }
        let mut entries = Vec::new();
        for row in state
            .props
            .items
            .iter()
            .filter(|r| selected.matches(&r.name))
        {
            let text = row.plain()?;
            entries.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            entries.push((row.name.clone(), text));
        }
        (state.props.revision, entries)
    };
    let mut sent = HashSet::new();
    for (name, value) in entries {
        let first = sent.insert(name.to_ascii_lowercase());
        let mut name = name.into_bytes();
        name.push(0);
        let text = strings::to_wide_z(&value);
        let mut pv = PROPVARIANT_MINI {
            vt: VT_LPWSTR,
            r1: 0,
            r2: 0,
            r3: 0,
            val_lo: text.as_ptr() as u64,
            val_hi: 0,
        };
        let slot = if first { 12 } else { 13 }; // SetProp, then AppendProp
        let hr = stream::call(
            destination,
            slot,
            &[name.as_ptr() as u64, 0, ptr::addr_of_mut!(pv) as u64],
        );
        if hr != S_OK {
            return Err(hr);
        }
    }
    if remove {
        let mut state = (*this)
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.props.revision != revision {
            return Err(stream::STG_E_REVERTED);
        }
        retain(&mut state, |name| !selected.matches(name));
    }
    Ok(())
}

pub(in super::super) unsafe extern "win64" fn copy(
    this: Body,
    count: ULONG,
    names: *const LPCSTR,
    destination: LPVOID,
) -> HRESULT {
    transfer(this, count, names, destination, false).map_or_else(|hr| hr, |()| S_OK)
}

pub(in super::super) unsafe extern "win64" fn move_props(
    this: Body,
    count: ULONG,
    names: *const LPCSTR,
    destination: LPVOID,
) -> HRESULT {
    transfer(this, count, names, destination, true).map_or_else(|hr| hr, |()| S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot_raw;

    unsafe fn string(obj: LPVOID, name: LPCSTR, flags: u32) -> Result<String, HRESULT> {
        let mut p = ptr::null_mut();
        let hr = MimeOleGetPropW(obj, name, flags, &mut p);
        if hr != S_OK {
            return Err(hr);
        }
        let value = strings::from_wide(p);
        CoTaskMemFree(p.cast());
        Ok(value)
    }

    #[test]
    fn copies_selected_rows_and_moves_only_after_destination_success() {
        unsafe {
            let mut src = ptr::null_mut();
            let mut dst = ptr::null_mut();
            assert_eq!(MimeOleCreatePropertySet(ptr::null_mut(), &mut src), S_OK);
            assert_eq!(MimeOleCreatePropertySet(ptr::null_mut(), &mut dst), S_OK);
            let subject = 5usize as LPCSTR;
            let received = 13usize as LPCSTR;
            let text = strings::to_wide_z("café");
            assert_eq!(MimeOleSetPropW(src, subject, 0, text.as_ptr()), S_OK);
            assert_eq!(MimeOleSetPropA(src, received, 0, b"one\0".as_ptr()), S_OK);
            let mut variant = PROPVARIANT_MINI {
                vt: VT_LPSTR,
                r1: 0,
                r2: 0,
                r3: 0,
                val_lo: b"two\0".as_ptr() as u64,
                val_hi: 0,
            };
            assert_eq!(
                body_append_prop(src.cast(), received, 0, &mut variant),
                S_OK
            );
            let mut list = [0xabu8; 10];
            let names = list.as_mut_ptr().add(1).cast::<LPCSTR>();
            names.write_unaligned(subject);
            assert_eq!(copy(src.cast(), 0, names, dst), E_INVALIDARG);
            assert_eq!(copy(src.cast(), 1, ptr::null(), dst), E_INVALIDARG);
            assert_eq!(
                delete_except(src.cast(), 1, 1usize as *const LPCSTR),
                E_INVALIDARG
            );
            assert_eq!(delete_except(src.cast(), 0, names), E_INVALIDARG);
            assert_eq!(
                move_props(src.cast(), 1, names, 1usize as LPVOID),
                E_INVALIDARG
            );
            assert_eq!(string(src, subject, 0).unwrap(), "café");
            assert_eq!(
                com_call_slot_raw(src, 15, &[1, names as u64, dst as u64]),
                Some(0)
            );
            assert_eq!(string(dst, subject, 0).unwrap(), "café");
            assert_eq!(string(dst, received, 0), Err(MIME_E_NOT_FOUND));
            names.write_unaligned(received);
            assert_eq!(
                com_call_slot_raw(src, 16, &[1, names as u64, dst as u64]),
                Some(0)
            );
            assert_eq!(string(dst, received, 32).unwrap(), "one\r\ntwo");
            assert_eq!(string(src, received, 0), Err(MIME_E_NOT_FOUND));
            assert_eq!(string(src, subject, 0).unwrap(), "café");
            assert_eq!(com_call_slot_raw(dst, 17, &[1, names as u64]), Some(0));
            assert_eq!(string(dst, subject, 0), Err(MIME_E_NOT_FOUND));
            assert_eq!(move_props(dst.cast(), 0, ptr::null(), src), S_OK);
            assert_eq!(string(src, received, 32).unwrap(), "one\r\ntwo");
            assert_eq!(delete_except(src.cast(), 0, ptr::null()), S_OK);
            assert_eq!(string(src, subject, 0), Err(MIME_E_NOT_FOUND));
            assert_eq!(string(src, received, 0), Err(MIME_E_NOT_FOUND));
            assert_eq!(com_call_release(src), 0);
            assert_eq!(com_call_release(dst), 0);
        }
    }
}
