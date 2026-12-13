//! MIME field parameters, including IMimeAllocator ownership transfer.
//! ABI and parameter property IDs adapted from Wine 12.0-rc2
//! include/mimeole.idl and dlls/inetcomm/mimeole.c, Copyright 2006–2007
//! Robert Shearman and 2007 Huw Davies for CodeWeavers, LGPL-2.1-or-later.
//! RFC 2045 §5.1 and RFC 2183 §2 specify media type and disposition parameters.

use super::*;
use crate::kernel32::memory::inaccessible;
use std::mem::size_of;

#[repr(C)]
struct Param {
    name: LPSTR,
    value: LPSTR,
}

// Split on semicolons outside quoted strings, nested comments and escapes.
// Preserve the original spelling and order, including repeated attributes.
fn fields(text: &str) -> impl Iterator<Item = &str> {
    let mut comment = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    text.split(move |c| {
        if escaped {
            escaped = false;
        } else if c == '\\' && (quoted || comment > 0) {
            escaped = true;
        } else if c == '"' && comment == 0 {
            quoted = !quoted;
        } else if !quoted && c == '(' {
            comment += 1;
        } else if !quoted && c == ')' && comment > 0 {
            comment -= 1;
        } else if c == ';' && !quoted && comment == 0 {
            return true;
        }
        false
    })
}

pub(super) fn primary(text: &str) -> &str {
    fields(text).next().unwrap_or("").trim()
}

pub(super) fn token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?=".contains(&byte))
}

fn parse_one(field: &str) -> Option<(String, String)> {
    let field = properties::without_comments(field);
    let (name, data) = field.split_once('=')?;
    let name = name.trim();
    if !token(name) {
        return None;
    }
    let data = data.trim();
    let value = if let Some(inner) = data.strip_prefix('"') {
        let mut chars = inner.strip_suffix('"')?.chars();
        let mut value = String::new();
        while let Some(c) = chars.next() {
            match c {
                '\\' => value.push(chars.next()?),
                '"' | '\0' | '\r' | '\n' => return None,
                c => value.push(c),
            }
        }
        value
    } else if token(data) {
        data.to_owned()
    } else {
        return None;
    };
    Some((name.to_owned(), value))
}

pub(super) fn pairs(text: &str) -> impl Iterator<Item = (String, String)> + '_ {
    fields(text).skip(1).filter_map(parse_one)
}

pub(super) fn find(text: &str, key: &str) -> Option<String> {
    pairs(text).find_map(|(name, value)| name.eq_ignore_ascii_case(key).then_some(value))
}

pub(super) unsafe extern "win64" fn free(
    _allocator: LPVOID,
    count: ULONG,
    array: LPVOID,
    free_array: u8,
) -> HRESULT {
    if count != 0
        && (array.is_null()
            || inaccessible(array as usize, count as usize * size_of::<Param>(), true).is_some())
    {
        return E_INVALIDARG;
    }
    for i in 0..count as usize {
        let param = array.cast::<Param>().add(i);
        for ptr in [
            ptr::addr_of_mut!((*param).name),
            ptr::addr_of_mut!((*param).value),
        ] {
            let string = ptr.read_unaligned();
            if !string.is_null() {
                CoTaskMemFree(string.cast());
                ptr.write_unaligned(ptr::null_mut());
            }
        }
    }
    if free_array != 0 {
        CoTaskMemFree(array);
    }
    S_OK
}

pub(super) unsafe extern "win64" fn get(
    this: *mut ComObj<MimeBodyInner>,
    name: LPCSTR,
    count: *mut ULONG,
    out: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || name.is_null() || !table::writable(count) || !table::writable(out) {
        return E_INVALIDARG;
    }
    count.write_unaligned(0);
    out.write_unaligned(ptr::null_mut());
    let name = match properties::header_name(name) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let text = {
        let state = (*this)
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match state.props.first(&name) {
            Ok(Some(value)) => value,
            Ok(None) => return MIME_E_NOT_FOUND,
            Err(hr) => return hr,
        }
    };
    if !schema::has_parameters(&name) {
        return S_OK;
    }
    let fields: Vec<_> = pairs(&text).collect();
    if fields.is_empty() {
        return S_OK;
    }
    let Ok(len) = ULONG::try_from(fields.len()) else {
        return E_OUTOFMEMORY;
    };
    let array = CoTaskMemAlloc(size_of::<Param>() * fields.len()).cast::<Param>();
    if array.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, (name, data)) in fields.into_iter().enumerate() {
        let param = Param {
            name: alloc_cotask_ansi(&name),
            value: alloc_cotask_ansi(&data),
        };
        let failed = param.name.is_null() || param.value.is_null();
        array.add(i).write_unaligned(param);
        if failed {
            free(ptr::null_mut(), i as ULONG + 1, array.cast(), 1);
            return E_OUTOFMEMORY;
        }
    }
    count.write_unaligned(len);
    out.write_unaligned(array.cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot_raw;

    #[test]
    fn quoted_attributes_and_allocator_follow_the_com_contract() {
        unsafe {
            let mut body = ptr::null_mut();
            assert_eq!(MimeOleCreateBody(&mut body), S_OK);
            let mut allocator = ptr::null_mut();
            assert_eq!(MimeOleGetAllocator(&mut allocator), S_OK);
            let mut storage = [0xabu8; 14];
            let count = storage.as_mut_ptr().add(1).cast::<u32>();
            let out = storage.as_mut_ptr().add(5).cast::<LPVOID>();
            let call = |name: LPCSTR| {
                com_call_slot_raw(body, 21, &[name as u64, count as u64, out as u64]).unwrap()
                    as HRESULT
            };
            assert_eq!(call(ptr::null()), E_INVALIDARG);
            assert_eq!(call(22usize as LPCSTR), MIME_E_NOT_FOUND);
            assert_eq!(count.read_unaligned(), 0);
            assert!(out.read_unaligned().is_null());
            let data = b"attachment (outer (inner; note)); filename=\"a;b\\\"c\\\\z\"; x = UTF-8; bad; X=\"\"\0";
            assert_eq!(
                MimeOleSetPropA(body, 22usize as LPCSTR, 0, data.as_ptr()),
                S_OK
            );
            assert_eq!(call(b"content-disposition\0".as_ptr()), S_OK);
            assert_eq!(count.read_unaligned(), 3);
            let array = out.read_unaligned().cast::<Param>();
            assert!(!array.is_null());
            for (i, (name, value)) in [("filename", "a;b\"c\\z"), ("x", "UTF-8"), ("X", "")]
                .iter()
                .enumerate()
            {
                let p = array.add(i).read_unaligned();
                assert_eq!(strings::from_ansi(p.name), *name);
                assert_eq!(strings::from_ansi(p.value), *value);
            }
            assert_eq!(
                com_call_slot_raw(allocator, 9, &[3, array as u64, 0]),
                Some(0)
            );
            assert!(array.read_unaligned().name.is_null());
            CoTaskMemFree(array.cast());
            assert_eq!(call(22usize as LPCSTR), S_OK);
            assert_eq!(
                com_call_slot_raw(allocator, 9, &[3, out.read_unaligned() as u64, 1]),
                Some(0)
            );
            assert_eq!(
                MimeOleSetPropA(body, 5usize as LPCSTR, 0, data.as_ptr()),
                S_OK
            );
            assert_eq!(call(5usize as LPCSTR), S_OK);
            assert_eq!(count.read_unaligned(), 0);
            assert!(out.read_unaligned().is_null());
            assert_eq!(storage[0], 0xab);
            assert_eq!(storage[13], 0xab);
            com_call_release(allocator);
            assert_eq!(com_call_release(body), 0);
        }
    }
}
