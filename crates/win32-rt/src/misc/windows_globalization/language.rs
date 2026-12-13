//! Language tag parsing for Windows.Globalization.Language. The grammar and
//! uniqueness checks follow RFC 5646 sections 2.1 and 2.2. Private-use subtags
//! are opaque. Unicode extension keys follow Unicode TR35, part 1.

use super::*;

pub(super) fn well_formed(tag: &str) -> bool {
    if tag.is_empty() || tag.len() > 85 {
        return false;
    }
    let lower = tag.to_ascii_lowercase();
    // The irregular grandfathered tags are the only exceptions to the
    // normal grammar. Regular grandfathered tags already fit that grammar.
    if matches!(
        lower.as_str(),
        "en-gb-oed"
            | "i-ami"
            | "i-bnn"
            | "i-default"
            | "i-enochian"
            | "i-hak"
            | "i-klingon"
            | "i-lux"
            | "i-mingo"
            | "i-navajo"
            | "i-pwn"
            | "i-tao"
            | "i-tay"
            | "i-tsu"
            | "sgn-be-fr"
            | "sgn-be-nl"
            | "sgn-ch-de"
    ) {
        return true;
    }
    let parts = lower.split('-').collect::<Vec<_>>();
    if parts.iter().any(|part| {
        !(1..=8).contains(&part.len()) || !part.bytes().all(|b| b.is_ascii_alphanumeric())
    }) {
        return false;
    }
    if parts[0] == "x" {
        return parts.len() > 1;
    }
    let alpha = |s: &str| s.bytes().all(|b| b.is_ascii_alphabetic());
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if parts[0].len() < 2 || !alpha(parts[0]) {
        return false;
    }
    let mut i = 1;
    if parts[0].len() <= 3 {
        while i <= 3 && i < parts.len() && parts[i].len() == 3 && alpha(parts[i]) {
            i += 1;
        }
    }
    if i < parts.len() && parts[i].len() == 4 && alpha(parts[i]) {
        i += 1;
    }
    if i < parts.len()
        && ((parts[i].len() == 2 && alpha(parts[i])) || (parts[i].len() == 3 && digits(parts[i])))
    {
        i += 1;
    }
    let variants = i;
    while i < parts.len()
        && (parts[i].len() >= 5 || (parts[i].len() == 4 && parts[i].as_bytes()[0].is_ascii_digit()))
    {
        if parts[variants..i].contains(&parts[i]) {
            return false;
        }
        i += 1;
    }
    let mut used = [false; 128];
    while i < parts.len() {
        let singleton = parts[i];
        if singleton.len() != 1 || i + 1 == parts.len() {
            return false;
        }
        if singleton == "x" {
            return true;
        }
        let key = singleton.as_bytes()[0] as usize;
        if used[key] || parts[i + 1].len() < 2 {
            return false;
        }
        used[key] = true;
        i += 1;
        while i < parts.len() && parts[i].len() > 1 {
            i += 1;
        }
    }
    true
}

/// Microsoft Learn Language.GetExtensionSubtags groups the Unicode key and
/// its type into a single result. Unrecognized extensions return one result
/// per subtag. An "x" consumes everything to the end, including singletons.
fn extension_subtags(tag: &str, singleton: &str) -> Vec<String> {
    let mut parts = tag.split('-').peekable();
    while let Some(part) = parts.next() {
        if part.len() != 1 {
            continue;
        }
        if part.eq_ignore_ascii_case("x") {
            return if singleton.eq_ignore_ascii_case("x") {
                parts.map(str::to_owned).collect()
            } else {
                Vec::new()
            };
        }
        if !part.eq_ignore_ascii_case(singleton) {
            continue;
        }
        let mut items = Vec::new();
        while let Some(subtag) = parts.next_if(|s| s.len() > 1) {
            let mut item = subtag.to_owned();
            if singleton.eq_ignore_ascii_case("u") && subtag.len() == 2 {
                while let Some(kind) = parts.next_if(|s| s.len() > 2) {
                    item.push('-');
                    item.push_str(kind);
                }
            }
            items.push(item);
        }
        return items;
    }
    Vec::new()
}

/// Use the existing NLS/ICU implementation for names and preferences. Locale
/// names exclude extension and private-use sequences.
pub(super) fn locale_value(tag: &str, field: u32) -> Option<String> {
    let base = tag
        .split('-')
        .take_while(|part| part.len() != 1)
        .collect::<Vec<_>>()
        .join("-");
    if base.is_empty() {
        return None;
    }
    let name = base.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let mut value = [0u16; 256];
    let len = unsafe {
        crate::kernel32::string::GetLocaleInfoEx(
            name.as_ptr(),
            field,
            value.as_mut_ptr(),
            value.len() as i32,
        )
    };
    (len > 1).then(|| String::from_utf16_lossy(&value[..len as usize - 1]))
}

const V3: usize = std::mem::offset_of!(LanguageObj, vtbl_lang3);
const EXT: usize = std::mem::offset_of!(LanguageObj, vtbl_extensions);

unsafe fn from_view<const OFFSET: usize>(this: *mut c_void) -> *mut LanguageObj {
    this.cast::<u8>().sub(OFFSET).cast()
}

unsafe extern "win64" fn query<const OFFSET: usize>(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    LanguageObj::qi_impl(from_view::<OFFSET>(this), iid, out)
}

unsafe extern "win64" fn add_ref<const OFFSET: usize>(this: *mut c_void) -> u32 {
    (*from_view::<OFFSET>(this))
        .refcount
        .fetch_add(1, Ordering::Relaxed)
        + 1
}

unsafe extern "win64" fn release<const OFFSET: usize>(this: *mut c_void) -> u32 {
    LanguageObj::release_impl(from_view::<OFFSET>(this))
}

unsafe extern "win64" fn get_abbreviated_name(this: *mut c_void, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*from_view::<V3>(this);
    let abbreviation =
        locale_value(&obj.tag, 0x03) // LOCALE_SABBREVLANGNAME
            .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_alphabetic()))
            .unwrap_or_default();
    write_hstring(out, &abbreviation)
}

unsafe extern "win64" fn get_extension_subtags(
    this: *mut c_void,
    singleton: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let key = hstring_to_rust(singleton);
    if key.len() != 1 || !key.as_bytes()[0].is_ascii_alphanumeric() {
        return E_INVALIDARG;
    }
    let obj = &*from_view::<EXT>(this);
    out.write_unaligned(create_hstring_vector_view(extension_subtags(
        &obj.tag, &key,
    )));
    S_OK
}

fn methods<const OFFSET: usize>(method: usize) -> [usize; 7] {
    [
        query::<OFFSET> as *const () as usize,
        add_ref::<OFFSET> as *const () as usize,
        release::<OFFSET> as *const () as usize,
        lang_get_iids as *const () as usize,
        lang_get_class_name as *const () as usize,
        lang_get_trust_level as *const () as usize,
        method,
    ]
}

pub(super) fn lang3_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        methods::<V3>(get_abbreviated_name as *const () as usize)
    })
}

pub(super) fn extensions_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        methods::<EXT>(get_extension_subtags as *const () as usize)
    })
}
