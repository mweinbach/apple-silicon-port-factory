//! A Wine stub never reads the undeclared arguments or returns to the caller.

use crate::{BuiltinDll, Export, Ptr};
use port_manifest::wine;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

#[cfg(target_arch = "x86_64")]
type Thunk = unsafe extern "win64" fn() -> !;
#[cfg(not(target_arch = "x86_64"))]
type Thunk = unsafe extern "C" fn() -> !;

struct Stub {
    thunk: Thunk,
    dll: &'static str,
    key: &'static str,
    module: &'static [u8],
    target: Option<&'static [u8]>,
    ordinal: u16,
}

static STUBS: &[Stub] = include!(concat!(env!("OUT_DIR"), "/wine_stubs.rs"));

#[cfg(target_arch = "x86_64")]
unsafe extern "win64" fn invoke<const INDEX: usize>() -> ! {
    fail(INDEX)
}

#[cfg(not(target_arch = "x86_64"))]
unsafe extern "C" fn invoke<const INDEX: usize>() -> ! {
    fail(INDEX)
}

#[cold]
#[inline(never)]
unsafe fn fail(index: usize) -> ! {
    let s = &STUBS[index];
    crate::wine_unavailable::raise(
        s.thunk as *const () as usize,
        s.dll,
        s.key,
        s.module,
        s.target,
        s.ordinal,
    )
}

/// Report upstream exception thunks separately from implementations,
/// including aliases through a different DLL's export directory.
pub fn is_wine_stub(ptr: *const ()) -> bool {
    static INDEX: OnceLock<HashSet<usize>> = OnceLock::new();
    INDEX
        .get_or_init(|| STUBS.iter().map(|s| s.thunk as usize).collect())
        .contains(&(ptr as usize))
}

pub(crate) fn install(dlls: &mut Vec<BuiltinDll>) {
    let rows = wine::parse(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../db/wine12_exports.tsv"
    )))
    .expect("validated in build.rs");
    // Do not call lookup() here. It would re-enter builtin_dlls().
    let tables: HashMap<_, HashMap<_, _>> = dlls
        .iter()
        .map(|d| (d.name, d.exports.iter().map(|e| (e.name, e.ptr)).collect()))
        .collect();
    // A shared SDK implementation takes the same precedence as a
    // direct one. Check before inserting any exception thunks.
    let native = |dll: &str, key: &str| {
        let get = |provider: &str| tables.get(provider)?.get(key).copied();
        get(dll).or_else(|| {
            let donor = port_manifest::crt_forwards::provider(dll, key)
                .or_else(|| port_manifest::d3dx_forwards::provider(dll, key))?;
            get(donor)
        })
    };
    let additions = wine::additions(&rows, native, |i| Ptr(STUBS[i].thunk as *const ()));
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (row, ptr) in additions {
        groups.entry(row.dll).or_default().push((row, ptr));
    }
    for (name, rows) in groups {
        let target = if let Some(i) = dlls.iter().position(|dll| dll.name == name) {
            &mut dlls[i]
        } else {
            dlls.push(BuiltinDll {
                name,
                exports: &[],
                ordinals: &[],
            });
            dlls.last_mut().unwrap()
        };
        let mut exports = target.exports.to_vec();
        let mut slots = target.ordinals.to_vec();
        for (row, ptr) in rows {
            if let Some(ordinal) = row.ordinal {
                assert!(
                    !slots.iter().any(|&(o, _)| o == ordinal),
                    "occupied {name}!#{ordinal}"
                );
                slots.push((ordinal, row.key));
            }
            exports.push(Export { name: row.key, ptr });
        }
        slots.sort_unstable_by_key(|&(ordinal, _)| ordinal);
        // Same process lifetime as misc::dlls().
        target.exports = exports.leak();
        target.ordinals = slots.leak();
    }
}
