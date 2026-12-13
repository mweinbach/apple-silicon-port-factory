//! The build script, runtime and source catalog consume the same rows.
//! An explicit upstream stub has an exception payload, not a Win64
//! prototype. A forward names one exact export in a specific DLL.

use std::collections::{BTreeMap, BTreeSet};

pub const FILE: &str = "db/wine12_exports.tsv";

/// Names whose presence is used to detect Wine. The normal Windows catalog
/// excludes these. Only the optional runtime feature adds the exact pairs.
pub const EXTENSIONS: &[(&str, &str)] = &[
    ("kernel32.dll", "wine_get_dos_file_name"),
    ("kernel32.dll", "wine_get_unix_file_name"),
    ("ntdll.dll", "__wine_ctrl_routine"),
    ("ntdll.dll", "__wine_dbg_get_channel_flags"),
    ("ntdll.dll", "__wine_dbg_header"),
    ("ntdll.dll", "__wine_dbg_output"),
    ("ntdll.dll", "__wine_dbg_strdup"),
    ("ntdll.dll", "__wine_dbg_write"),
    ("ntdll.dll", "__wine_unix_spawnvp"),
    ("ntdll.dll", "wine_get_build_id"),
    ("ntdll.dll", "wine_get_host_version"),
    ("ntdll.dll", "wine_get_version"),
    ("ntdll.dll", "wine_server_call"),
    ("ntdll.dll", "wine_server_fd_to_handle"),
    ("ntdll.dll", "wine_server_handle_to_fd"),
];

pub fn is_marker(name: &str) -> bool {
    name.starts_with("wine_") || name.starts_with("__wine_")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route<'a> {
    Stub {
        syscall: bool,
        name: Option<&'a str>,
    },
    Forward {
        dll: &'a str,
        name: &'a str,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row<'a> {
    /// Filename used in the exception record.
    pub module: &'a str,
    /// Filename used by the Rust provider.
    pub dll: &'a str,
    pub key: &'a str,
    pub ordinal: Option<u16>,
    pub route: Route<'a>,
}

fn registry_name(module: &str) -> &str {
    match module {
        "vulkan-1.dll" => "vulkan_1.dll",
        "windows.networking.dll" => "windows_networking.dll",
        "windows.storage.dll" => "windows_storage.dll",
        other => other,
    }
}

fn valid_module(name: &str) -> bool {
    name.strip_suffix(".dll").is_some_and(|stem| {
        !stem.is_empty()
            && !stem.contains("..")
            && stem.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
            })
    })
}

fn valid_symbol(name: &str) -> bool {
    !matches!(name, "" | "-" | "=" | "@")
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'"' | b'#'))
}

fn parse_line(line: &str) -> Option<Row<'_>> {
    let mut fields = line.split('\t');
    let (module, key, slot, kind, target) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    if fields.next().is_some() || !valid_module(module) {
        return None;
    }
    let dll = registry_name(module);
    let ordinal = if slot == "-" {
        None
    } else {
        Some(
            slot.parse::<u16>()
                .ok()
                .filter(|n| *n != 0 && n.to_string() == slot)?,
        )
    };
    let hidden = key.starts_with('#');
    if hidden {
        if ordinal.is_none() || key.strip_prefix('#') != Some(slot) {
            return None;
        }
    } else if !valid_symbol(key) {
        return None;
    }
    let route = match kind {
        "stub" | "syscall" => {
            let syscall = kind == "syscall";
            if syscall && (hidden || !matches!(module, "ntdll.dll" | "win32u.dll")) {
                return None;
            }
            let name = match (hidden, target) {
                (false, "=") => Some(key),
                (true, "-") => None,
                (true, name) if valid_symbol(name) => Some(name),
                _ => return None,
            };
            Route::Stub { syscall, name }
        }
        provider if valid_module(provider) && registry_name(provider) != dll => {
            let name = if target == "=" { key } else { target };
            if !valid_symbol(name) {
                return None;
            }
            Route::Forward {
                dll: registry_name(provider),
                name,
            }
        }
        _ => return None,
    };
    Some(Row {
        module,
        dll,
        key,
        ordinal,
        route,
    })
}

/// Reject ambiguous or malformed rows at build time and during sync.
pub fn parse(input: &str) -> Result<Vec<Row<'_>>, String> {
    let mut lines = input.lines();
    if lines.next() != Some("module\tsymbol\tordinal\troute\ttarget") {
        return Err(format!("{FILE}: bad header"));
    }
    let mut symbols = BTreeSet::new();
    let mut slots = BTreeSet::new();
    lines
        .enumerate()
        .map(|(i, line)| {
            let n = i + 2;
            let row = parse_line(line).ok_or_else(|| format!("{FILE}:{n}: malformed row"))?;
            if !symbols.insert((row.dll, row.key))
                || row.ordinal.is_some_and(|o| !slots.insert((row.dll, o)))
            {
                return Err(format!("{FILE}:{n}: duplicate name or slot"));
            }
            Ok(row)
        })
        .collect()
}

/// Build identical supplements for runtime addresses and catalog indices.
/// Explicit implementations take priority. A hidden slot can also
/// forward to another DLL's named stub.
pub fn additions<'a, T: Copy>(
    rows: &[Row<'a>],
    native: impl Fn(&str, &str) -> Option<T>,
    stub: impl Fn(usize) -> T,
) -> Vec<(Row<'a>, T)> {
    let mut result = Vec::new();
    let mut stubs = BTreeMap::new();
    let mut next = 0;
    for &row in rows {
        if let Route::Stub { .. } = row.route {
            let index = next;
            next += 1;
            if native(row.dll, row.key).is_none() {
                let value = stub(index);
                stubs.insert((row.dll, row.key), value);
                result.push((row, value));
            }
        }
    }
    for &row in rows {
        if let Route::Forward { dll, name } = row.route {
            if native(row.dll, row.key).is_some() {
                continue;
            }
            let target = native(dll, name).or_else(|| stubs.get(&(dll, name)).copied());
            if let Some(value) = target {
                result.push((row, value));
            }
        }
    }
    result
}
