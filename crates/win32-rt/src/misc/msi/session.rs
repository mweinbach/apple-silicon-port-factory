//! Windows Installer feature metadata and Directory table resolution.
//! Adapted from Wine 12.0-rc2 dlls/msi/install.c and dlls/msi/action.c.
//! Copyright 2004, 2005 Aric Stewart for CodeWeavers. LGPL-2.1-or-later.
//! Target changes are session properties. No files are copied or installed.
use super::*;
use crate::strings::{from_ansi_opt, from_wide_opt};
use std::collections::HashSet;

const ERROR_DIRECTORY: u32 = 267;
const PID_WORDCOUNT: u32 = 15;

fn table<'a>(db: &'a MsiDatabase, name: &str) -> Option<&'a MsiTable> {
    db.tables.get(&db.find_table_key(name)?)
}
fn text<'a>(row: &'a [FieldVal], col: usize) -> Option<&'a str> {
    match row.get(col)? {
        FieldVal::Str(s) => Some(s),
        _ => None,
    }
}
struct Feature {
    attrs: u32,
    title: String,
    help: String,
}
fn feature(session: &MsiInstall, name: &str) -> Result<Feature, u32> {
    let db = session.db.lock().unwrap_or_else(|e| e.into_inner());
    let table = table(&db, "Feature").ok_or(ERROR_UNKNOWN_FEATURE)?;
    let column = table.col_index("Feature").ok_or(ERROR_UNKNOWN_FEATURE)?;
    let row = table
        .rows
        .iter()
        .find(|r| text(r, column) == Some(name))
        .ok_or(ERROR_UNKNOWN_FEATURE)?;
    let string = |name: &str| {
        table
            .col_index(name)
            .and_then(|i| text(row, i))
            .unwrap_or_default()
            .to_owned()
    };
    let flags = table.col_index("Attributes").and_then(|i| row.get(i));
    let raw = match flags {
        Some(FieldVal::Int(n)) => *n as u32,
        Some(FieldVal::Str(s)) => s.parse().unwrap_or(0),
        _ => 0,
    };
    // Feature.Attributes and INSTALLFEATUREATTRIBUTE have different bit
    // positions. UIDisallowAbsent has no corresponding output flag.
    let attrs = if raw == 0 {
        1
    } else {
        ((raw & 0xf) << 1) | (raw & 0x20)
    };
    Ok(Feature {
        attrs: session.feature_attrs.get(name).copied().unwrap_or(attrs),
        title: string("Title"),
        help: string("Description"),
    })
}
fn get_feature(h: MSIHANDLE, name: Option<String>) -> Result<Feature, u32> {
    let name = name.ok_or(ERROR_INVALID_PARAMETER)?;
    let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Install(session)) = state.handles.get(&h) else {
        return Err(ERROR_INVALID_HANDLE);
    };
    feature(session, &name)
}

unsafe fn feature_info<T: Copy>(
    item: Result<Feature, u32>,
    attrs: *mut u32,
    title: *mut T,
    title_len: *mut u32,
    help: *mut T,
    help_len: *mut u32,
    encode: fn(&str) -> Vec<T>,
) -> u32 {
    let item = match item {
        Ok(f) => f,
        Err(e) => return e,
    };
    if !attrs.is_null() {
        attrs.write_unaligned(item.attrs);
    }
    let mut rc = ERROR_SUCCESS;
    for (value, out, size) in [
        (&item.title, title, title_len),
        (&item.help, help, help_len),
    ] {
        if size.is_null() {
            continue;
        }
        let data = encode(value);
        let capacity = size.read_unaligned() as usize;
        size.write_unaligned((data.len() - 1) as u32);
        if !out.is_null() {
            if capacity < data.len() {
                rc = ERROR_MORE_DATA;
            } else {
                std::ptr::copy_nonoverlapping(
                    data.as_ptr().cast::<u8>(),
                    out.cast(),
                    std::mem::size_of_val(data.as_slice()),
                );
            }
        }
    }
    rc
}
pub unsafe extern "win64" fn MsiGetFeatureInfoA(
    h: MSIHANDLE,
    name: LPCSTR,
    attrs: *mut u32,
    title: LPSTR,
    title_len: *mut u32,
    help: LPSTR,
    help_len: *mut u32,
) -> u32 {
    feature_info(
        get_feature(h, from_ansi_opt(name)),
        attrs,
        title,
        title_len,
        help,
        help_len,
        |s| s.bytes().chain([0]).collect(),
    )
}
pub unsafe extern "win64" fn MsiGetFeatureInfoW(
    h: MSIHANDLE,
    name: LPCWSTR,
    attrs: *mut u32,
    title: LPWSTR,
    title_len: *mut u32,
    help: LPWSTR,
    help_len: *mut u32,
) -> u32 {
    feature_info(
        get_feature(h, from_wide_opt(name)),
        attrs,
        title,
        title_len,
        help,
        help_len,
        to_wide_z,
    )
}
fn set_attrs(h: MSIHANDLE, name: Option<String>, attrs: u32) -> u32 {
    let Some(name) = name.filter(|s| !s.is_empty()) else {
        return ERROR_UNKNOWN_FEATURE;
    };
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Install(session)) = state.handles.get_mut(&h) else {
        return ERROR_INVALID_HANDLE;
    };
    if !session
        .properties
        .get("CostingComplete")
        .is_some_and(|s| s != "1")
    {
        return ERROR_FUNCTION_FAILED;
    }
    if let Err(e) = feature(session, &name) {
        return e;
    }
    // Unmap to the supported Feature table flags, then map back. FavorLocal
    // is represented by zero in the table and reports as bit 0 by itself.
    let value = attrs & 0x3e;
    session
        .feature_attrs
        .insert(name, if value == 0 { 1 } else { value });
    ERROR_SUCCESS
}
pub unsafe extern "win64" fn MsiSetFeatureAttributesA(
    h: MSIHANDLE,
    name: LPCSTR,
    attrs: u32,
) -> u32 {
    set_attrs(h, from_ansi_opt(name), attrs)
}
pub unsafe extern "win64" fn MsiSetFeatureAttributesW(
    h: MSIHANDLE,
    name: LPCWSTR,
    attrs: u32,
) -> u32 {
    set_attrs(h, from_wide_opt(name), attrs)
}

pub(super) fn component(default: &str, source: bool, short: bool) -> &str {
    let (target, media) = default.split_once(':').unwrap_or((default, default));
    let part = if source { media } else { target };
    let (s, l) = part.split_once('|').unwrap_or((part, part));
    let name = if source && short { s } else { l };
    if name == "." {
        ""
    } else {
        name
    }
}
fn slash(path: &str) -> String {
    let mut path = path.replace('/', "\\");
    if !path.ends_with('\\') {
        path.push('\\');
    }
    path
}

fn source_root(db: &MsiDatabase, props: &HashMap<String, String>) -> Result<String, u32> {
    if let Some(dir) = props
        .get("SourceDir")
        .or_else(|| props.get("SOURCEDIR"))
        .filter(|s| !s.is_empty())
    {
        return Ok(slash(dir));
    }
    let path = db
        .path
        .as_ref()
        .and_then(|file| crate::path::to_win(file))
        .ok_or(ERROR_DIRECTORY)?;
    Ok(slash(path.rsplit_once('\\').ok_or(ERROR_DIRECTORY)?.0))
}

pub(super) fn resolve(session: &MsiInstall, name: &str, source: bool) -> Result<String, u32> {
    let db = session.db.lock().unwrap_or_else(|e| e.into_inner());
    let dirs = table(&db, "Directory").ok_or(ERROR_DIRECTORY)?;
    let id = dirs.col_index("Directory").ok_or(ERROR_DIRECTORY)?;
    let parent = dirs.col_index("Directory_Parent").ok_or(ERROR_DIRECTORY)?;
    let default = dirs.col_index("DefaultDir").ok_or(ERROR_DIRECTORY)?;
    let map: HashMap<_, _> = dirs
        .rows
        .iter()
        .filter_map(|r| Some((text(r, id)?, r)))
        .collect();
    let word_count = match db.summary.get(&PID_WORDCOUNT) {
        Some(SummaryProp::Int(n)) => *n,
        _ => 0,
    };
    let short = word_count & 1 != 0;
    let compressed = word_count & 2 != 0;
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    let mut key = if source && name == "SourceDir" {
        "TARGETDIR"
    } else {
        name
    };
    let mut result = loop {
        if !seen.insert(key) {
            return Err(ERROR_DIRECTORY);
        }
        let row = map.get(key).ok_or(ERROR_DIRECTORY)?;
        if source {
            if compressed || key == "TARGETDIR" {
                break source_root(&db, &session.properties)?;
            }
        } else {
            if let Some(value) = session.properties.get(key).filter(|s| !s.is_empty()) {
                break slash(value);
            }
            if key == "TARGETDIR" {
                let system_drive = &crate::kernel32::sysinfo::WINDOWS_DIR[..3];
                break slash(
                    session
                        .properties
                        .get("ROOTDRIVE")
                        .map(String::as_str)
                        .unwrap_or(system_drive),
                );
            }
        }
        let part = component(text(row, default).ok_or(ERROR_DIRECTORY)?, source, short);
        if !part.is_empty() {
            names.push(part);
        }
        let Some(next) = text(row, parent).filter(|p| !p.is_empty() && *p != key) else {
            if source {
                return Err(ERROR_DIRECTORY);
            }
            break String::new();
        };
        key = next;
    };
    for part in names.into_iter().rev() {
        result.push_str(&slash(part));
        if result.len() > 4 * 32768 {
            return Err(ERROR_DIRECTORY);
        }
    }
    if result.is_empty() {
        return Err(ERROR_DIRECTORY);
    }
    Ok(result)
}
fn directory(h: MSIHANDLE, name: Option<String>, source: bool) -> Result<String, u32> {
    set_error_record(None);
    let name = name.ok_or(ERROR_INVALID_PARAMETER)?;
    let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Install(session)) = state.handles.get(&h) else {
        return Err(ERROR_INVALID_HANDLE);
    };
    resolve(session, &name, source)
}
pub unsafe extern "win64" fn MsiGetSourcePathA(
    h: MSIHANDLE,
    name: LPCSTR,
    out: LPSTR,
    len: *mut u32,
) -> u32 {
    match directory(h, from_ansi_opt(name), true) {
        Ok(path) => write_msi_string_a(&path, out, len),
        Err(e) => e,
    }
}
pub unsafe extern "win64" fn MsiGetSourcePathW(
    h: MSIHANDLE,
    name: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    match directory(h, from_wide_opt(name), true) {
        Ok(path) => write_msi_string_w(&path, out, len),
        Err(e) => e,
    }
}
pub unsafe extern "win64" fn MsiGetTargetPathA(
    h: MSIHANDLE,
    name: LPCSTR,
    out: LPSTR,
    len: *mut u32,
) -> u32 {
    match directory(h, from_ansi_opt(name), false) {
        Ok(path) => write_msi_string_a(&path, out, len),
        Err(e) => e,
    }
}
pub unsafe extern "win64" fn MsiGetTargetPathW(
    h: MSIHANDLE,
    name: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    match directory(h, from_wide_opt(name), false) {
        Ok(path) => write_msi_string_w(&path, out, len),
        Err(e) => e,
    }
}
pub(super) fn set_path(h: MSIHANDLE, name: Option<String>, path: Option<String>) -> u32 {
    set_error_record(None);
    let (Some(name), Some(path)) = (name, path) else {
        return ERROR_INVALID_PARAMETER;
    };
    if path.is_empty() {
        return ERROR_DIRECTORY;
    }
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Install(session)) = state.handles.get_mut(&h) else {
        return ERROR_INVALID_HANDLE;
    };
    if let Err(e) = resolve(session, &name, false) {
        return e;
    }
    let path = crate::path::absolute(&path);
    if let Some(meta) = crate::path::to_host(&path).and_then(|p| std::fs::metadata(p).ok()) {
        if !meta.is_dir() || meta.permissions().readonly() {
            return ERROR_FUNCTION_FAILED;
        }
    }
    feature::set_target_path(session, name, slash(&path))
}
pub unsafe extern "win64" fn MsiSetTargetPathA(h: MSIHANDLE, name: LPCSTR, path: LPCSTR) -> u32 {
    set_path(h, from_ansi_opt(name), from_ansi_opt(path))
}
pub unsafe extern "win64" fn MsiSetTargetPathW(h: MSIHANDLE, name: LPCWSTR, path: LPCWSTR) -> u32 {
    set_path(h, from_wide_opt(name), from_wide_opt(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    fn make_table(name: &str, columns: &[&str], rows: Vec<Vec<FieldVal>>) -> MsiTable {
        MsiTable {
            name: name.into(),
            columns: columns
                .iter()
                .enumerate()
                .map(|(i, c)| MsiColumn {
                    name: (*c).into(),
                    is_key: i == 0,
                    col_type: "s72".into(),
                })
                .collect(),
            rows,
            persistent: true,
        }
    }
    fn fixture() -> MSIHANDLE {
        let mut db = MsiDatabase::new(None, true);
        let s = |text: &str| FieldVal::Str(text.into());
        db.tables.insert(
            "Feature".into(),
            make_table(
                "Feature",
                &["Feature", "Title", "Description", "Attributes"],
                vec![vec![
                    s("Core"),
                    s("Café"),
                    s("Main package"),
                    FieldVal::Int(0x21),
                ]],
            ),
        );
        db.tables.insert(
            "Directory".into(),
            make_table(
                "Directory",
                &["Directory", "Directory_Parent", "DefaultDir"],
                vec![
                    vec![s("TARGETDIR"), FieldVal::Null, s("SourceDir")],
                    vec![
                        s("App"),
                        s("TARGETDIR"),
                        s("APPS~1|Application:APP~1|Media"),
                    ],
                    vec![s("Tools"), s("App"), s("Tools:.")],
                    vec![s("A"), s("B"), s("a")],
                    vec![s("B"), s("A"), s("b")],
                ],
            ),
        );
        db.set_property("TARGETDIR", Some(r"Q:\Target"));
        db.set_property("SourceDir", Some(r"R:\Source"));
        let database = msi_state()
            .lock()
            .unwrap()
            .alloc(MsiObject::Database(Arc::new(Mutex::new(db))));
        let mut install = 0;
        unsafe {
            assert_eq!(
                MsiOpenPackageW(to_wide_z(&format!("#{database}")).as_ptr(), &mut install),
                ERROR_SUCCESS
            );
            assert_eq!(MsiCloseHandle(database), ERROR_SUCCESS);
        }
        install
    }
    #[test]
    fn session_directory_source_target_and_overrides_follow_real_directory_rows() {
        let install = fixture();
        let mut bytes = [0xccu8; 130];
        let mut n = 64;
        unsafe {
            let out = bytes.as_mut_ptr().add(1).cast::<u16>();
            let tools = to_wide_z("Tools");
            assert_eq!(
                MsiGetTargetPathW(install, tools.as_ptr(), out, &mut n),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(out, 64), "Q:\\Target\\Application\\Tools\\");
            n = 64;
            assert_eq!(
                MsiGetSourcePathA(install, b"Tools\0".as_ptr(), out.cast(), &mut n),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(out.cast(), 64), "R:\\Source\\Media\\");
            assert_eq!(
                MsiSetTargetPathA(install, b"App\0".as_ptr(), b"Q:\\New\0".as_ptr()),
                ERROR_SUCCESS
            );
            n = 64;
            assert_eq!(
                MsiGetTargetPathW(install, tools.as_ptr(), out, &mut n),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(out, 64), "Q:\\New\\Tools\\");
            assert_eq!(
                MsiGetSourcePathW(install, to_wide_z("A").as_ptr(), out, &mut n),
                ERROR_DIRECTORY
            );
            assert_eq!(
                MsiGetTargetPathA(install, null(), null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(MsiCloseHandle(install), ERROR_SUCCESS);
            assert_eq!(
                MsiGetTargetPathW(install, tools.as_ptr(), out, &mut n),
                ERROR_INVALID_HANDLE
            );
            assert_eq!((bytes[0], bytes[129]), (0xcc, 0xcc));
        }
    }
    #[test]
    fn feature_info_maps_flags_and_keeps_undersized_buffers_untouched() {
        let install = fixture();
        let core = b"Core\0".as_ptr();
        let mut title = [0xccu8; 8];
        let mut desc = [0xccu8; 20];
        let (mut n, mut m, mut attrs) = (5, 20, 0);
        unsafe {
            assert_eq!(
                MsiGetFeatureInfoA(
                    install,
                    core,
                    &mut attrs,
                    title.as_mut_ptr(),
                    &mut n,
                    desc.as_mut_ptr(),
                    &mut m
                ),
                ERROR_MORE_DATA
            );
            assert_eq!((n, m, attrs, title[0]), (5, 12, 0x22, 0xcc));
            assert_eq!(read_ansi_z(desc.as_ptr(), 20), "Main package");
            assert_eq!(
                MsiSetFeatureAttributesA(install, core, 4),
                ERROR_FUNCTION_FAILED
            );
            assert_eq!(
                MsiSetPropertyA(install, b"CostingComplete\0".as_ptr(), b"0\0".as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(MsiSetFeatureAttributesA(install, core, 4), ERROR_SUCCESS);
            assert_eq!(
                MsiGetFeatureInfoW(
                    install,
                    to_wide_z("Core").as_ptr(),
                    &mut attrs,
                    null_mut(),
                    &mut n,
                    null_mut(),
                    null_mut()
                ),
                ERROR_SUCCESS
            );
            assert_eq!((attrs, n), (4, 4));
            assert_eq!(
                MsiGetFeatureInfoA(
                    install,
                    b"Missing\0".as_ptr(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                ERROR_UNKNOWN_FEATURE
            );
            assert_eq!(MsiCloseHandle(install), ERROR_SUCCESS);
        }
    }
}
