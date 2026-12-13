//! IMetaDataAssemblyImport. cor.h defines this order and Win64 layout.
//! Behavior checked against ECMA-335 II.22 and the .NET runtime's
//! src/coreclr/md/compiler/assemblymd.cpp.

use super::*;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::clr::metadata::AssemblyRow;

const CLDB_S_TRUNCATION: HRESULT = 0x0013_1106;

fn row_index(token: u32, table: u32) -> Option<usize> {
    if token >> 24 != table {
        return None;
    }
    (token as usize & 0x00ff_ffff).checked_sub(1)
}

fn readable_name(name: LPCWSTR) -> Option<String> {
    let bytes = read_terminated_bytes::<2>(name as usize, 32768).ok()?;
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|w| u16::from_le_bytes([w[0], w[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

unsafe fn put<T: Copy>(out: *mut T, value: T) {
    if !out.is_null() {
        out.write_unaligned(value);
    }
}

unsafe fn name(s: &str, buf: LPWSTR, cap: u32, count: *mut u32) -> HRESULT {
    let needed = s.encode_utf16().count() + 1;
    if !buf.is_null() && inaccessible(buf as usize, needed.min(cap as usize) * 2, true).is_some() {
        return E_POINTER;
    }
    write_wide_metadata_str(s, buf, cap, count);
    if !buf.is_null() && (cap as usize) < needed {
        CLDB_S_TRUNCATION
    } else {
        S_OK
    }
}

unsafe fn blob(
    scope: &ParsedScope,
    index: u32,
    out: *mut *const c_void,
    len: *mut u32,
) -> Result<u32, HRESULT> {
    let (ptr, size) = if index == 0 {
        (std::ptr::null(), 0)
    } else {
        scope.blob_slice(index).ok_or(CLDB_E_FILE_CORRUPT)?
    };
    put(out, ptr.cast());
    put(len, size);
    Ok(size)
}

// The caller supplies the locale buffer and capacity in UTF-16 characters.
// Leave the caller's processor and OS array pointers and padding intact.
unsafe fn metadata(scope: &ParsedScope, row: &AssemblyRow, out: *mut c_void) -> HRESULT {
    if out.is_null() {
        return S_OK;
    }
    if inaccessible(out as usize, 56, true).is_some() {
        return E_POINTER;
    }
    let bytes = out.cast::<u8>();
    let locale = bytes.add(8).cast::<LPWSTR>().read_unaligned();
    let count = bytes.add(16).cast::<u32>();
    let hr = name(
        scope.get_string(row.culture),
        locale,
        count.read_unaligned(),
        count,
    );
    if hr < 0 {
        return hr;
    }
    bytes.cast::<[u16; 4]>().write_unaligned(row.version);
    bytes.add(32).cast::<u32>().write_unaligned(0);
    bytes.add(48).cast::<u32>().write_unaligned(0);
    hr
}

unsafe extern "win64" fn get_assembly(
    p: *mut c_void,
    token: u32,
    key: *mut *const c_void,
    key_len: *mut u32,
    alg: *mut u32,
    buf: LPWSTR,
    cap: u32,
    count: *mut u32,
    info: *mut c_void,
    flags: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_asm(p) else {
        return E_INVALIDARG;
    };
    let s = (*obj).data();
    let Some(row) = row_index(token, 0x20).and_then(|i| s.assemblies.get(i)) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let Ok(size) = blob(&s, row.public_key, key, key_len) else {
        return CLDB_E_FILE_CORRUPT;
    };
    let hr = metadata(&s, row, info);
    if hr < 0 {
        return hr;
    }
    put(alg, row.hash_alg);
    put(flags, row.flags | u32::from(size != 0));
    if buf.is_null() && count.is_null() {
        hr
    } else {
        name(s.get_string(row.name), buf, cap, count)
    }
}

unsafe extern "win64" fn get_reference(
    p: *mut c_void,
    token: u32,
    key: *mut *const c_void,
    key_len: *mut u32,
    buf: LPWSTR,
    cap: u32,
    count: *mut u32,
    info: *mut c_void,
    hash: *mut *const c_void,
    hash_len: *mut u32,
    flags: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_asm(p) else {
        return E_INVALIDARG;
    };
    let s = (*obj).data();
    let Some(row) = row_index(token, 0x23).and_then(|i| s.assembly_refs.get(i)) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if blob(&s, row.public_key, key, key_len).is_err()
        || blob(&s, row.hash_value, hash, hash_len).is_err()
    {
        return CLDB_E_FILE_CORRUPT;
    }
    let hr = metadata(&s, row, info);
    if hr < 0 {
        return hr;
    }
    put(flags, row.flags);
    if buf.is_null() && count.is_null() {
        hr
    } else {
        name(s.get_string(row.name), buf, cap, count)
    }
}

unsafe extern "win64" fn get_file(
    p: *mut c_void,
    token: u32,
    buf: LPWSTR,
    cap: u32,
    count: *mut u32,
    hash: *mut *const c_void,
    hash_len: *mut u32,
    flags: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_asm(p) else {
        return E_INVALIDARG;
    };
    let s = (*obj).data();
    let Some(row) = row_index(token, 0x26).and_then(|i| s.files.get(i)) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if blob(&s, row.hash_value, hash, hash_len).is_err() {
        return CLDB_E_FILE_CORRUPT;
    }
    put(flags, row.flags);
    name(s.get_string(row.name), buf, cap, count)
}

unsafe extern "win64" fn get_export(
    p: *mut c_void,
    token: u32,
    buf: LPWSTR,
    cap: u32,
    count: *mut u32,
    implementation: *mut u32,
    type_def: *mut u32,
    flags: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_asm(p) else {
        return E_INVALIDARG;
    };
    let s = (*obj).data();
    let Some(row) = row_index(token, 0x27).and_then(|i| s.exported_types.get(i)) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    put(implementation, row.implementation);
    put(type_def, row.type_def_id);
    put(flags, row.flags);
    let ns = s.get_string(row.namespace);
    let ty = s.get_string(row.name);
    if ns.is_empty() {
        name(ty, buf, cap, count)
    } else {
        name(&format!("{ns}.{ty}"), buf, cap, count)
    }
}

unsafe extern "win64" fn get_resource(
    p: *mut c_void,
    token: u32,
    buf: LPWSTR,
    cap: u32,
    count: *mut u32,
    implementation: *mut u32,
    offset: *mut u32,
    flags: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_asm(p) else {
        return E_INVALIDARG;
    };
    let s = (*obj).data();
    let Some(row) = row_index(token, 0x28).and_then(|i| s.manifest_resources.get(i)) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    put(implementation, row.implementation);
    put(offset, row.offset);
    put(flags, row.flags);
    name(s.get_string(row.name), buf, cap, count)
}

unsafe extern "win64" fn enumerate<const TABLE: usize>(
    p: *mut c_void,
    handle: *mut *mut c_void,
    tokens: *mut u32,
    max: u32,
    count: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_asm(p) else {
        return E_INVALIDARG;
    };
    if max != 0 && tokens.is_null() {
        return E_POINTER;
    }
    let s = (*obj).data();
    enum_step(
        obj,
        handle,
        || {
            (1..=s.table_counts[TABLE])
                .map(|rid| (TABLE as u32) << 24 | rid)
                .collect()
        },
        tokens,
        max,
        count,
    )
}

unsafe extern "win64" fn find_export(
    p: *mut c_void,
    query: LPCWSTR,
    enclosing: u32,
    out: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_asm(p) else {
        return E_INVALIDARG;
    };
    if out.is_null() {
        return E_POINTER;
    }
    let Some(full) = readable_name(query) else {
        return E_INVALIDARG;
    };
    let (ns, ty) = full.rsplit_once('.').unwrap_or(("", &full));
    let s = (*obj).data();
    let found = s.exported_types.iter().position(|r| {
        let parent = if r.implementation >> 24 == 0x27 {
            r.implementation
        } else {
            0
        };
        parent == enclosing && s.get_string(r.name) == ty && s.get_string(r.namespace) == ns
    });
    let Some(i) = found else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    out.write_unaligned(0x2700_0001 + i as u32);
    S_OK
}

unsafe extern "win64" fn find_resource(p: *mut c_void, query: LPCWSTR, out: *mut u32) -> HRESULT {
    let Some(obj) = scope_from_asm(p) else {
        return E_INVALIDARG;
    };
    if out.is_null() {
        return E_POINTER;
    }
    let Some(full) = readable_name(query) else {
        return E_INVALIDARG;
    };
    let s = (*obj).data();
    let Some(i) = s
        .manifest_resources
        .iter()
        .position(|r| s.get_string(r.name) == full)
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    out.write_unaligned(0x2800_0001 + i as u32);
    S_OK
}

unsafe extern "win64" fn close_enum(p: *mut c_void, handle: *mut c_void) {
    if let Some(obj) = scope_from_asm(p) {
        imp_close_enum(obj.cast(), handle);
    }
}

// A null application base selects the GAC alone. Probe the private
// subdirectories only when a base was supplied. The cache and filenames
// are hints. Compare every candidate's own metadata before returning it.
unsafe extern "win64" fn find_assemblies(
    p: *mut c_void,
    base: LPCWSTR,
    private: LPCWSTR,
    query: LPCWSTR,
    out: *mut *mut c_void,
    max: u32,
    count: *mut u32,
) -> HRESULT {
    if scope_from_asm(p).is_none() || query.is_null() {
        return E_INVALIDARG;
    }
    if count.is_null()
        || inaccessible(count as usize, 4, true).is_some()
        || (max != 0
            && (out.is_null() || inaccessible(out as usize, 8 * max as usize, true).is_some()))
    {
        return E_POINTER;
    }
    count.write_unaligned(0);
    let Some(display) = readable_name(query) else {
        return E_INVALIDARG;
    };
    let identity = match crate::misc::mscoree::identity::Query::parse(&display) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let simple = &identity.simple;
    let mut dirs = Vec::new();
    let mut app = String::new();
    if !base.is_null() {
        let Some(base) = readable_name(base).filter(|b| !b.is_empty()) else {
            return E_INVALIDARG;
        };
        app = base.trim_end_matches(['/', '\\']).to_owned();
        dirs.push(String::new());
        if !private.is_null() {
            let Some(paths) = readable_name(private) else {
                return E_INVALIDARG;
            };
            for path in paths.split(';').filter(|x| !x.is_empty()) {
                if path.starts_with(['/', '\\'])
                    || path.contains(':')
                    || path
                        .split(['/', '\\'])
                        .any(|c| c == ".." || c == "." || c.ends_with(' '))
                {
                    return E_INVALIDARG;
                }
                let path = path.trim_end_matches(['/', '\\']);
                dirs.push(path.to_owned());
            }
        }
    }
    if !crate::misc::mscoree::runtime_started() {
        return 0x8004_01f0u32 as i32; // CO_E_NOTINITIALIZED
    }
    if max == 0 {
        return S_FALSE;
    }
    let cached = crate::misc::fusion::metadata_candidate_paths(simple);
    let culture = identity.culture.as_deref().filter(|c| !c.is_empty());
    let local = dirs.into_iter().flat_map(|dir| {
        let dir = if dir.is_empty() {
            app.clone()
        } else {
            format!("{app}\\{dir}")
        };
        let root = match culture {
            Some(c) => format!("{dir}\\{c}"),
            None => dir,
        };
        [
            format!("{root}\\{simple}.dll"),
            format!("{root}\\{simple}\\{simple}.dll"),
            format!("{root}\\{simple}.exe"),
            format!("{root}\\{simple}\\{simple}.exe"),
        ]
    });
    let mut found = 0;
    let mut seen = std::collections::HashSet::new();
    for candidate in cached.into_iter().chain(local) {
        if found == max {
            break;
        }
        let file = crate::strings::to_wide_z(&candidate);
        let Ok((bytes, path)) = crate::misc::mscoree::read_image(file.as_ptr()) else {
            continue;
        };
        if !bytes.starts_with(b"MZ") || !seen.insert(path.to_ascii_lowercase()) {
            continue;
        }
        let Ok(scope) = parse_scope_bytes(&bytes, path) else {
            continue;
        };
        if !identity.matches(&scope, &bytes) {
            continue;
        }
        let hr = open_parsed_scope(scope, &IID_IMetaDataAssemblyImport, out.add(found as usize));
        if hr != S_OK {
            return hr;
        }
        found += 1;
        count.write_unaligned(found);
    }
    if found == 0 {
        S_FALSE
    } else {
        S_OK
    }
}

pub(super) fn vtable() -> *const usize {
    static V: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            asm_qi as *const () as usize,
            asm_addref as *const () as usize,
            asm_release as *const () as usize,
            get_assembly as *const () as usize,
            get_reference as *const () as usize,
            get_file as *const () as usize,
            get_export as *const () as usize,
            get_resource as *const () as usize,
            enumerate::<0x23> as *const () as usize,
            enumerate::<0x26> as *const () as usize,
            enumerate::<0x27> as *const () as usize,
            enumerate::<0x28> as *const () as usize,
            asm_get_assembly_from_scope as *const () as usize,
            find_export as *const () as usize,
            find_resource as *const () as usize,
            close_enum as *const () as usize,
            find_assemblies as *const () as usize,
        ]
    })
}
