// SPDX-License-Identifier: LGPL-2.1-or-later
// StringList contracts and dispatch IDs adapted from Wine 12.0-rc2
// dlls/msi/{automation.c,msiserver.idl,tests/automation.c}, copyright
// 2007 Misha Koshelev and Mike McCormack. See LICENSE-LGPL-2.1 and
// THIRD_PARTY_NOTICES.md.
//! Automation snapshots the guest installer registry. The list and every
//! enumerator own references independent of the underlying registry handles,
//! native enumeration cursors and originating Installer or Session.

use super::*;
use dispatch::{check, Args};

pub(super) unsafe fn collection(entries: Vec<String>) -> Interface {
    allocate_with_entries(Kind::StringList, 0, null_mut(), entries)
}

fn name(args: &Args, index: usize) -> Call<String> {
    let w = args.text(index)?;
    String::from_utf16(&w[..w.len() - 1]).map_err(|_| args.mismatch(index))
}

pub(super) unsafe fn lookup(id: i32, args: &Args) -> Call<Output> {
    let entries = match id {
        23 | 33 | 34 | 36 | 39 => {
            let group = name(args, 0)?;
            let pairs = match id {
                23 | 36 => registration::features(&group),
                33 | 34 => registration::qualifiers(&group),
                _ => registration::patches(&group),
            }
            .map_err(|_| DISP_E_EXCEPTION)?;
            if matches!(id, 23 | 33) {
                let key = name(args, 1)?;
                let (_, value) = pairs
                    .into_iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&key))
                    .ok_or(DISP_E_EXCEPTION)?;
                return Ok(Output::Text(value.encode_utf16().collect()));
            }
            pairs.into_iter().map(|(key, _)| key).collect()
        }
        35 => {
            let products =
                registration::product::products(None, None, 7).map_err(|_| DISP_E_EXCEPTION)?;
            // The StringList lacks the USER_SID and context carried by
            // MsiEnumProductsEx. Publish one copy of each product code.
            let mut seen = std::collections::HashSet::new();
            products
                .into_iter()
                .map(|(code, _, _)| code)
                .filter(|code| seen.insert(code.clone()))
                .collect()
        }
        37 => registration::component_codes(None).map_err(|_| DISP_E_EXCEPTION)?,
        38 => registration::component_codes(Some(&name(args, 0)?)).map_err(|_| DISP_E_EXCEPTION)?,
        40 => registration::product::related_products(&name(args, 0)?)
            .map_err(|_| DISP_E_EXCEPTION)?,
        _ => return Err(DISP_E_MEMBERNOTFOUND),
    };
    Ok(Output::Object(collection(entries)))
}

pub(super) unsafe fn run(this: Interface, id: i32, args: &Args) -> Call<Output> {
    let entries = &ComObj::inner(this).entries;
    match id {
        -4 => Ok(Output::Enumerator(enumerator(this, 0))),
        0 => {
            let index = usize::try_from(args.int(0)?).map_err(|_| DISP_E_BADINDEX)?;
            let text = entries.get(index).ok_or(DISP_E_BADINDEX)?;
            Ok(Output::Text(text.encode_utf16().collect()))
        }
        1 => Ok(Output::Number(
            i32::try_from(entries.len()).map_err(|_| E_OUTOFMEMORY)?,
        )),
        _ => Err(DISP_E_MEMBERNOTFOUND),
    }
}

const IID_ENUM_VARIANT: Guid = guid("00020404-0000-0000-c000-000000000046");
pub(super) struct Enumerator {
    list: Interface,
    position: Mutex<usize>,
}
pub(super) type Cursor = *mut ComObj<Enumerator>;

impl Drop for Enumerator {
    fn drop(&mut self) {
        unsafe {
            ComObj::release(self.list);
        }
    }
}

unsafe fn enumerator(list: Interface, pos: usize) -> Cursor {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Enumerator> as *const () as usize,
            com_release::<Enumerator> as *const () as usize,
            next as *const () as usize,
            skip as *const () as usize,
            reset as *const () as usize,
            duplicate as *const () as usize,
        ]
    });
    ComObj::add_ref(list);
    ComObj::new(
        vtable,
        Enumerator {
            list,
            position: Mutex::new(pos),
        },
    )
}

pub(super) unsafe extern "win64" fn query(
    this: Cursor,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if check(out, 1, true).is_err() {
        return E_POINTER;
    }
    if check(iid, 1, false).is_err() {
        write_null_out(out);
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID_ENUM_VARIANT])
}

pub(super) unsafe extern "win64" fn next(
    this: Cursor,
    count: u32,
    out: *mut u8,
    fetched: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !fetched.is_null() {
        if check(fetched, 1, true).is_err() {
            return E_POINTER;
        }
        fetched.write_unaligned(0);
    }
    let count = count as usize;
    if let Err(hr) = check(out.cast::<[u8; 24]>(), count, true) {
        return hr;
    }
    let cursor = ComObj::inner(this);
    let entries = &ComObj::inner(cursor.list).entries;
    let mut pos = cursor.position.lock().unwrap_or_else(|e| e.into_inner());
    let remaining = &entries[*pos..];
    let n = count.min(remaining.len());
    for (i, text) in remaining[..n].iter().enumerate() {
        let value = Output::Text(text.encode_utf16().collect());
        if let Err(hr) = value.store(out.add(i * 24)) {
            // Failed Next calls publish no partial elements and do not
            // move the cursor. Each successfully built variant is a BSTR.
            for index in 0..i {
                oleaut32::VariantClear(out.add(index * 24));
            }
            return hr;
        }
    }
    *pos += n;
    if !fetched.is_null() {
        fetched.write_unaligned(n as u32);
    }
    if count == n {
        S_OK
    } else {
        S_FALSE
    }
}

pub(super) unsafe extern "win64" fn skip(this: Cursor, count: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let cursor = ComObj::inner(this);
    let mut pos = cursor.position.lock().unwrap_or_else(|e| e.into_inner());
    let len = ComObj::inner(cursor.list).entries.len();
    let n = (count as usize).min(len - *pos);
    *pos += n;
    if n == count as usize {
        S_OK
    } else {
        S_FALSE
    }
}

pub(super) unsafe extern "win64" fn reset(this: Cursor) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this)
        .position
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

pub(super) unsafe extern "win64" fn duplicate(this: Cursor, out: *mut Cursor) -> HRESULT {
    if check(out, 1, true).is_err() {
        return E_POINTER;
    }
    if this.is_null() {
        out.write_unaligned(null_mut());
        return E_INVALIDARG;
    }
    let cursor = ComObj::inner(this);
    let pos = *cursor.position.lock().unwrap_or_else(|e| e.into_inner());
    out.write_unaligned(enumerator(cursor.list, pos));
    S_OK
}
