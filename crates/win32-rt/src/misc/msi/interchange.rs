// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msi/{database.c,suminfo.c,tests/db.c}.
// Copyright 2002, 2003, 2004, 2005 Mike McCormack for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Installer text archives (IDT) and database merges. An import is parsed
//! completely before replacing a table. The database lock never spans file I/O.

mod catalog;
pub(super) use catalog::{storage_schema, storage_table, unique_objects};
mod sequencing;
pub(super) use sequencing::{patch_identity, patch_plan, read_input};
pub use sequencing::{
    MsiDetermineApplicablePatchesA, MsiDetermineApplicablePatchesW, MsiDeterminePatchSequenceA,
    MsiDeterminePatchSequenceW, MsiExtractPatchXMLDataA, MsiExtractPatchXMLDataW,
};
mod transform;
pub(super) use transform::apply_embedded;
pub use transform::{
    MsiCreateTransformSummaryInfoA, MsiCreateTransformSummaryInfoW, MsiDatabaseApplyTransformA,
    MsiDatabaseApplyTransformW, MsiDatabaseGenerateTransformA, MsiDatabaseGenerateTransformW,
};
pub(super) mod validation;
mod writer;
pub(super) use writer::{column_flags, encode_summary, StringPool};

use super::*;
use crate::kernel32::{string, time};
use crate::path;
use crate::strings::{read_ansi_z_opt, read_wide_z_opt};
use std::borrow::Cow;
use std::collections::HashSet;
use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

type MsiResult<T> = Result<T, u32>;

fn database(handle: MSIHANDLE) -> MsiResult<Arc<Mutex<MsiDatabase>>> {
    let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match state.handles.get(&handle) {
        Some(MsiObject::Database(db)) => Ok(Arc::clone(db)),
        _ => Err(ERROR_INVALID_HANDLE),
    }
}

// IDT fields can supply filenames. Never feed an untrusted stream name to
// host path joining or let it select a different drive, device or directory.
pub(super) fn valid_leaf(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.bytes().any(|b| b < 32 || b"\\/:*?\"<>|".contains(&b))
    {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    path::device_name(&base).is_none()
        && !matches!(base.as_str(), "AUX" | "PRN" | "CLOCK$")
        && !matches!(
            base.strip_prefix("COM").or_else(|| base.strip_prefix("LPT")),
            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        )
}

pub(super) struct ArchiveDir {
    guest: String,
    host: PathBuf,
    pub(super) dir: File,
}

impl ArchiveDir {
    pub(super) fn open(folder: &str) -> MsiResult<Self> {
        let guest = path::absolute(folder);
        // Canonicalize only the configured mount. On Darwin, O_NOFOLLOW_ANY
        // then prevents traversing links inside the guest-controlled suffix.
        let (prefix, root) = path::list_mounts()
            .into_iter()
            .find(|(prefix, _)| {
                guest
                    .get(..prefix.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                    && (guest.len() == prefix.len() || guest.as_bytes().get(prefix.len()) == Some(&b'\\'))
            })
            .ok_or(ERROR_FUNCTION_FAILED)?;
        let mount = root.canonicalize().map_err(|_| ERROR_FUNCTION_FAILED)?;
        // The default Z: alias of / is not a bounded installer root.
        if mount.parent().is_none() {
            log::warn!("MSI refused a guest mapping to the entire host filesystem");
            return Err(ERROR_FUNCTION_FAILED);
        }
        // Reject an unbounded root before to_host performs a case-insensitive
        // lookup. The active mount and the VFS result must agree.
        if path::is_host_private_keystore_path(&mount)
            || !guest[prefix.len()..]
                .split('\\')
                .filter(|s| !s.is_empty())
                .all(valid_leaf)
        {
            return Err(ERROR_FUNCTION_FAILED);
        }
        let host = path::to_host(&guest).ok_or(ERROR_FUNCTION_FAILED)?;
        let suffix = host.strip_prefix(&root).map_err(|_| ERROR_FUNCTION_FAILED)?;
        let anchored = mount.join(suffix);
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
            .open(anchored)
            .map_err(|_| ERROR_FUNCTION_FAILED)?;
        Ok(Self { guest, host, dir })
    }

    pub(super) fn child(&self, name: &str, write: bool) -> MsiResult<(String, PathBuf, CString)> {
        if !valid_leaf(name) {
            return Err(ERROR_FUNCTION_FAILED);
        }
        let guest = format!(r"{}\{name}", self.guest.trim_end_matches('\\'));
        let host = path::to_host(&guest).ok_or(ERROR_FUNCTION_FAILED)?;
        let leaf = host
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(ERROR_FUNCTION_FAILED)?;
        if !leaf.eq_ignore_ascii_case(name)
            || host.parent() != Some(self.host.as_path())
            || (write && path::is_protected_host_open_for_write(&host))
        {
            return Err(ERROR_FUNCTION_FAILED);
        }
        let leaf = CString::new(leaf).map_err(|_| ERROR_FUNCTION_FAILED)?;
        Ok((guest, host, leaf))
    }

    fn streams(&self, name: &str, create: bool) -> MsiResult<Self> {
        let (guest, host, leaf) = self.child(name, create)?;
        let parent = self.dir.as_raw_fd();
        if create && !host.exists() && unsafe { libc::mkdirat(parent, leaf.as_ptr(), 0o755) } != 0 {
            return Err(ERROR_FUNCTION_FAILED);
        }
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let fd = unsafe { libc::openat(parent, leaf.as_ptr(), flags) };
        if fd < 0 {
            return Err(ERROR_FUNCTION_FAILED);
        }
        Ok(Self {
            guest,
            host,
            dir: unsafe { File::from_raw_fd(fd) },
        })
    }

    pub(super) fn file(&self, name: &str, write: bool) -> MsiResult<File> {
        let (_, host, leaf) = self.child(name, write)?;
        let flags = libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | libc::O_CLOEXEC
            | if !write {
                libc::O_RDONLY
            } else if host.exists() {
                libc::O_WRONLY
            } else {
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL
            };
        let fd = unsafe { libc::openat(self.dir.as_raw_fd(), leaf.as_ptr(), flags, 0o644 as libc::c_int) };
        if fd < 0 {
            return Err(ERROR_FUNCTION_FAILED);
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let info = file.metadata().map_err(|_| ERROR_FUNCTION_FAILED)?;
        if !info.is_file() || (write && (info.nlink() != 1 || path::is_protected_fd(fd))) {
            return Err(ERROR_FUNCTION_FAILED);
        }
        Ok(file)
    }

    fn output(&self, name: &str, source: Option<&PathBuf>) -> MsiResult<storage::Location> {
        let (guest, host, _) = self.child(name, true)?;
        let output = storage::Location::open(&guest, true).ok_or(ERROR_FUNCTION_FAILED)?;
        if host != output.host || source == Some(&host) {
            return Err(ERROR_FUNCTION_FAILED);
        }
        // Preflight existing files without truncating them. Location::replace
        // checks identity again before atomically publishing the complete data.
        match host.symlink_metadata() {
            Ok(info) if info.is_file() && info.nlink() == 1 && !info.permissions().readonly() => {
                if let Some(db) = source.and_then(|p| p.metadata().ok()) {
                    if (info.dev(), info.ino()) == (db.dev(), db.ino()) {
                        return Err(ERROR_FUNCTION_FAILED);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(ERROR_FUNCTION_FAILED),
        }
        Ok(output)
    }

    pub(super) fn read(&self, name: &str, budget: &mut usize) -> MsiResult<Vec<u8>> {
        let file = self.file(name, false)?;
        let len = file.metadata().map_err(|_| ERROR_FUNCTION_FAILED)?.len();
        let size = usize::try_from(len).map_err(|_| ERROR_OUTOFMEMORY)?;
        *budget = budget.checked_sub(size).ok_or(ERROR_OUTOFMEMORY)?;
        let mut data = Vec::new();
        data.try_reserve_exact(size).map_err(|_| ERROR_OUTOFMEMORY)?;
        file.take(len + 1)
            .read_to_end(&mut data)
            .map_err(|_| ERROR_FUNCTION_FAILED)?;
        if data.len() != size {
            return Err(ERROR_FUNCTION_FAILED);
        }
        Ok(data)
    }
}

const SUMMARY: &str = "_SummaryInformation";
const CODEPAGE: &str = "_ForceCodepage";
const SUMMARY_HEADER: &str = "PropertyId\tValue\r\ni2\tl255\r\n_SummaryInformation\tPropertyId\r\n";

// See Microsoft, Archive File Format and Code Page Handling of Imported
// and Exported Tables. The IDT escape alphabet is distinct from C escapes.
// Wine also accepts a literal embedded NUL as a line feed.
fn decode_field(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            '\x15' => '\0',
            '\x1b' => '\x08',
            '\x10' => '\t',
            '\x19' | '\0' => '\n',
            '\x18' => '\x0c',
            '\x11' => '\r',
            _ => c,
        })
        .collect()
}

fn encode_field(value: &str) -> String {
    value
        .chars()
        .map(|c| match c {
            '\0' => '\x15',
            '\x08' => '\x1b',
            '\t' => '\x10',
            '\n' => '\x19',
            '\x0c' => '\x18',
            '\r' => '\x11',
            _ => c,
        })
        .collect()
}

fn valid_codepage(cp: u32) -> bool {
    cp == 0 || (!matches!(cp, 1200 | 1201 | 65000) && string::icu_cp_name(cp).is_some())
}

// A non-ASCII IDT carries its numeric code page as an extra field at the
// start of line three. Read that ASCII field before decoding any data bytes.
fn decode_archive(bytes: &[u8]) -> MsiResult<(Cow<'_, str>, u32)> {
    let marker = bytes
        .split(|&b| b == b'\n')
        .nth(2)
        .and_then(|line| line.split(|&b| b == b'\t').next())
        .filter(|s| !s.is_empty() && s.iter().all(u8::is_ascii_digit));
    let mut cp = match marker {
        Some(s) => std::str::from_utf8(s)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or(ERROR_FUNCTION_FAILED)?,
        None => 0,
    };
    if !valid_codepage(cp) {
        return Err(ERROR_FUNCTION_FAILED);
    }
    if cp == 0 && !bytes.is_ascii() {
        cp = crate::strings::ACP;
    }
    if bytes.is_ascii() || cp == crate::strings::ACP {
        let text = std::str::from_utf8(bytes).map_err(|_| ERROR_FUNCTION_FAILED)?;
        return Ok((Cow::Borrowed(text), cp));
    }
    let wide = string::decode_cp_to_utf16(cp, bytes).map_err(|_| ERROR_FUNCTION_FAILED)?;
    let text = String::from_utf16(&wide).map_err(|_| ERROR_FUNCTION_FAILED)?;
    Ok((Cow::Owned(text), cp))
}

fn encode_archive(mut text: String, cp: u32) -> MsiResult<Vec<u8>> {
    if text.is_ascii() {
        return Ok(text.into_bytes());
    }
    let cp = if cp == 0 { crate::strings::ACP } else { cp };
    if !valid_codepage(cp) {
        return Err(ERROR_FUNCTION_FAILED);
    }
    let offset = text.match_indices('\n').nth(1).ok_or(ERROR_FUNCTION_FAILED)?.0 + 1;
    text.insert_str(offset, &format!("{cp}\t"));
    if cp == crate::strings::ACP {
        return Ok(text.into_bytes());
    }
    let wide = text.encode_utf16().collect::<Vec<_>>();
    let (bytes, lossy) = string::encode_utf16_to_cp(cp, &wide, None).map_err(|_| ERROR_FUNCTION_FAILED)?;
    if lossy {
        return Err(ERROR_FUNCTION_FAILED);
    }
    Ok(bytes)
}

fn parse_timestamp(value: &str) -> Option<FILETIME> {
    let triple = |s: &str, sep: char| -> Option<[u16; 3]> {
        let mut fields = s.split(sep);
        let values = [
            fields.next()?.parse().ok()?,
            fields.next()?.parse().ok()?,
            fields.next()?.parse().ok()?,
        ];
        fields.next().is_none().then_some(values)
    };
    let (date, clock) = value.trim().split_once(' ').unwrap_or((value.trim(), "00:00:00"));
    let [year, month, day] = triple(date, '/')?;
    let [hour, minute, second] = triple(clock.trim_start(), ':')?;
    let local = SYSTEMTIME {
        wYear: year,
        wMonth: month,
        wDay: day,
        wHour: hour,
        wMinute: minute,
        wSecond: second,
        ..SYSTEMTIME::default()
    };
    time::systemtime_to_filetime(&local)?;
    let mut utc = SYSTEMTIME::default();
    if unsafe { time::TzSpecificLocalTimeToSystemTime(std::ptr::null(), &local, &mut utc) } == FALSE {
        return None;
    }
    time::systemtime_to_filetime(&utc).map(FILETIME::from_u64)
}

fn parse_summary(id: u32, value: &str) -> MsiResult<SummaryProp> {
    Ok(match id {
        1 => {
            let cp = value.parse::<i32>().map_err(|_| ERROR_FUNCTION_FAILED)?;
            if !(-32768..=65535).contains(&cp) {
                return Err(ERROR_FUNCTION_FAILED);
            }
            let cp = i32::from(cp as u16);
            if cp != 1200 && !valid_codepage(cp as u32) {
                return Err(ERROR_FUNCTION_FAILED);
            }
            SummaryProp::Int(cp)
        }
        2..=9 | 18 => SummaryProp::Str(decode_field(value)),
        11..=13 => SummaryProp::FileTime(parse_timestamp(value).ok_or(ERROR_FUNCTION_FAILED)?),
        14..=16 | 19 => SummaryProp::Int(value.parse().map_err(|_| ERROR_FUNCTION_FAILED)?),
        _ => return Err(ERROR_FUNCTION_FAILED),
    })
}

fn export_summary(summary: &BTreeMap<u32, SummaryProp>) -> MsiResult<String> {
    if summary.is_empty() {
        return Err(ERROR_FUNCTION_FAILED);
    }
    let mut out = SUMMARY_HEADER.to_owned();
    for (id, prop) in summary {
        let text = match prop {
            SummaryProp::Int(n) if *id == 1 => (*n as u16).to_string(),
            SummaryProp::Int(n) => n.to_string(),
            SummaryProp::Str(s) => encode_field(s),
            SummaryProp::FileTime(ft) if ft.to_u64() <= i64::MAX as u64 => {
                let st = time::filetime_to_systemtime(ft.to_u64());
                format!(
                    "{:04}/{:02}/{:02} {:02}:{:02}:{:02}",
                    st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
                )
            }
            _ => return Err(ERROR_FUNCTION_FAILED),
        };
        out.push_str(&format!("{id}\t{text}\r\n"));
    }
    Ok(out)
}

// The IDT type letter is uppercase for a nullable column. MSI reserves
// -32768 and -2147483648 as nulls in its respective integer encodings.
fn column_type(token: &str) -> MsiResult<String> {
    let Some((&kind, width)) = token.as_bytes().split_first() else {
        return Err(ERROR_FUNCTION_FAILED);
    };
    if !kind.is_ascii() || !width.iter().all(u8::is_ascii_digit) {
        return Err(ERROR_FUNCTION_FAILED);
    }
    let width = token[1..].parse::<u8>().map_err(|_| ERROR_FUNCTION_FAILED)?;
    match (kind.to_ascii_lowercase(), width) {
        (b'i', 0..=2) => Ok(format!("{}2", kind as char)),
        (b'i', 4) | (b'v', 0) | (b'l' | b's', _) => Ok(format!("{}{width}", kind as char)),
        _ => Err(ERROR_FUNCTION_FAILED),
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('`') && !name.chars().any(char::is_control)
}

// System catalogs are derived from the persistent user tables. Including
// them in an IDT import, merge or transform would duplicate schema changes.
fn data_table(name: &str) -> bool {
    valid_name(name)
        && ![
            "_Tables",
            "_Columns",
            "_Streams",
            "_Storages",
            "_TransformView",
            "_StringPool",
            "_StringData",
            CODEPAGE,
            SUMMARY,
        ]
        .iter()
        .any(|s| name.eq_ignore_ascii_case(s))
}

fn physical_table(name: &str) -> bool {
    !name.contains(['\0', '/', '\\', ':', '!']) && compound::encode(name, true).is_some()
}

// Database-to-database operations use the same projection as a commit.
// Scratch columns and temporary rows must not become permanent via a diff.
fn persistent_tables(db: &MsiDatabase) -> impl Iterator<Item = (&str, Cow<'_, MsiTable>)> {
    db.tables
        .values()
        .filter(|t| t.persistent && data_table(&t.name))
        .map(|t| (t.name.as_str(), db.sql.persistent(t)))
}

fn persistent_width(table: &MsiTable) -> usize {
    table.columns.iter().take_while(|c| !view::temporary(c)).count()
}

// Match the SQL engine, table writer and MST column-count field.
const MAX_COLUMNS: usize = 255;

fn parse_columns(names: &str, types: &str, keys: &[&str]) -> MsiResult<Vec<MsiColumn>> {
    let mut columns = Vec::new();
    let mut seen = HashMap::new();
    let mut types = types.split('\t');
    for name in names.split('\t') {
        if !valid_name(name)
            || seen.insert(name.to_ascii_uppercase(), columns.len()).is_some()
            || columns.len() == MAX_COLUMNS
        {
            return Err(ERROR_FUNCTION_FAILED);
        }
        columns.push(MsiColumn {
            name: name.to_owned(),
            col_type: column_type(types.next().ok_or(ERROR_FUNCTION_FAILED)?)?,
            is_key: false,
        });
    }
    if types.next().is_some() || keys.is_empty() || keys.len() > columns.len() {
        return Err(ERROR_FUNCTION_FAILED);
    }
    for key in keys {
        let idx = *seen.get(&key.to_ascii_uppercase()).ok_or(ERROR_FUNCTION_FAILED)?;
        let col = &mut columns[idx];
        if col.name != *key || col.is_key || col.col_type.starts_with(['V', 'v']) {
            return Err(ERROR_FUNCTION_FAILED);
        }
        col.is_key = true;
    }
    Ok(columns)
}

fn parse_integer(value: &str, kind: &str) -> MsiResult<i32> {
    let n = value.trim().parse::<i32>().map_err(|_| ERROR_FUNCTION_FAILED)?;
    if n == MSI_NULL_INTEGER || (kind.ends_with('2') && !(-32767..=32767).contains(&n)) {
        return Err(ERROR_FUNCTION_FAILED);
    }
    Ok(n)
}

#[derive(Debug)]
enum Archive {
    Table(MsiTable),
    Summary(BTreeMap<u32, SummaryProp>),
    Codepage(u32),
}

// Cap the aggregate in-memory import, including stream references that
// repeatedly point at one sidecar and rows consisting almost entirely of NULLs.
const IMPORT_BUDGET: usize = 256 * 1024 * 1024;

fn parse_archive(
    text: &str,
    budget: &mut usize,
    line_number: &mut usize,
    mut read_stream: impl FnMut(&str, &str, &mut usize) -> MsiResult<Vec<u8>>,
) -> MsiResult<Archive> {
    let mut lines = text.trim_start_matches('\u{feff}').trim_end_matches('\0').lines();
    *line_number = 1;
    let names = lines.next().ok_or(ERROR_FUNCTION_FAILED)?;
    *line_number = 2;
    let types = lines.next().ok_or(ERROR_FUNCTION_FAILED)?;
    *line_number = 3;
    let labels = lines.next().ok_or(ERROR_FUNCTION_FAILED)?;
    let mut rows = lines.enumerate().filter(|(_, line)| !line.is_empty());
    if names.is_empty() && types.is_empty() {
        let (cp, tag) = labels.split_once('\t').ok_or(ERROR_FUNCTION_FAILED)?;
        let cp = cp.parse::<u32>().map_err(|_| ERROR_FUNCTION_FAILED)?;
        if tag != CODEPAGE || rows.next().is_some() || !valid_codepage(cp) {
            return Err(ERROR_FUNCTION_FAILED);
        }
        return Ok(Archive::Codepage(cp));
    }

    let mut label_fields = labels.split('\t');
    let mut table = label_fields.next().ok_or(ERROR_FUNCTION_FAILED)?;
    if !table.is_empty() && table.bytes().all(|b| b.is_ascii_digit()) {
        table = label_fields.next().ok_or(ERROR_FUNCTION_FAILED)?;
    }
    if table != SUMMARY && !data_table(table) {
        return Err(ERROR_FUNCTION_FAILED);
    }
    let keys: Vec<_> = label_fields.take(MAX_COLUMNS + 1).collect();
    let columns = parse_columns(names, types, &keys)?;
    if table == SUMMARY {
        if columns.len() != 2
            || columns[0].name != "PropertyId"
            || columns[1].name != "Value"
            || !columns[0].is_key
            || columns[1].is_key
        {
            return Err(ERROR_FUNCTION_FAILED);
        }
        let mut props = BTreeMap::new();
        for (offset, row) in rows {
            *line_number = offset + 4;
            let (id, value) = row.split_once('\t').ok_or(ERROR_FUNCTION_FAILED)?;
            if value.contains(['\t', '\r']) {
                return Err(ERROR_FUNCTION_FAILED);
            }
            let id = id.parse().map_err(|_| ERROR_FUNCTION_FAILED)?;
            if props.insert(id, parse_summary(id, value)?).is_some() {
                return Err(ERROR_FUNCTION_FAILED);
            }
        }
        return Ok(Archive::Summary(props));
    }

    // A persistent table has one CFB name and a single object stream per
    // primary key. Reject layouts that could not survive a commit.
    if !physical_table(table)
        || columns
            .iter()
            .filter(|c| c.col_type.starts_with(['V', 'v']))
            .count()
            > 1
    {
        return Err(ERROR_FUNCTION_FAILED);
    }
    let mut table = MsiTable {
        name: table.to_owned(),
        columns,
        rows: Vec::new(),
        persistent: true,
    };
    let mut object_names = HashSet::new();
    let row_cost =
        table.columns.len() * std::mem::size_of::<FieldVal>() + std::mem::size_of::<Vec<FieldVal>>();
    for (offset, line) in rows {
        *line_number = offset + 4;
        *budget = budget.checked_sub(row_cost).ok_or(ERROR_OUTOFMEMORY)?;
        let mut row = Vec::with_capacity(table.columns.len());
        let mut fields = line.split('\t');
        for col in &table.columns {
            let value = fields
                .next()
                .ok_or(ERROR_FUNCTION_FAILED)?
                .trim_start_matches('\r');
            let kind = col.col_type.as_bytes()[0];
            if value.contains('\r') || (value.is_empty() && kind.is_ascii_lowercase()) {
                return Err(ERROR_FUNCTION_FAILED);
            }
            row.push(if value.is_empty() {
                FieldVal::Null
            } else {
                match kind.to_ascii_lowercase() {
                    b'i' => FieldVal::Int(parse_integer(value, &col.col_type)?),
                    b'v' => FieldVal::Stream {
                        data: read_stream(&table.name, value, budget)?,
                        pos: 0,
                    },
                    _ => FieldVal::Str(decode_field(value)),
                }
            });
        }
        if fields.next().is_some() {
            return Err(ERROR_FUNCTION_FAILED);
        }
        if row.iter().any(|v| matches!(v, FieldVal::Stream { .. })) {
            // Distinct composite keys can yield an identical dot-separated
            // object name. Discover the collision before replacing the table.
            let id = catalog::object_id(&table, &row).ok_or(ERROR_FUNCTION_FAILED)?;
            if !object_names.insert(id) {
                return Err(ERROR_FUNCTION_FAILED);
            }
        }
        table.rows.push(row);
    }
    index_rows(&table)?;
    Ok(Archive::Table(table))
}

#[derive(Copy, Clone)]
enum SchemaCheck {
    Import,
    Merge,
    Transform,
}

fn check_schema(base: &MsiTable, incoming: &MsiTable, mode: SchemaCheck) -> ApiResult {
    let result = match mode {
        SchemaCheck::Merge => ERROR_DATATYPE_MISMATCH,
        SchemaCheck::Import => ERROR_FUNCTION_FAILED,
        SchemaCheck::Transform => transform::ERROR_INSTALL_TRANSFORM_FAILURE,
    };
    let issue = |number, column: Option<usize>| {
        let mut failure = InstallerError::table(result, number, &base.name);
        if let Some(i) = column {
            failure.record.fields.push(FieldVal::Int(i as i32 + 1));
        }
        failure
    };
    let width = if matches!(mode, SchemaCheck::Merge) {
        persistent_width(base)
    } else {
        base.columns.len()
    };
    let shared = &base.columns[..width];
    match mode {
        SchemaCheck::Import if base.columns.len() != incoming.columns.len() => {
            return Err(issue(2269, None));
        }
        // The Wine database tests exercise both directions of a mismatched
        // trailing column count. Only nullable destination fields can safely
        // be padded with NULL. Never drop or insert a primary key.
        SchemaCheck::Merge
            if !incoming.rows.is_empty()
                && base
                    .columns
                    .iter()
                    .skip(width.min(incoming.columns.len()))
                    .any(|c| !c.col_type.starts_with(char::is_uppercase)) =>
        {
            return Err(issue(2269, None));
        }
        SchemaCheck::Transform if base.columns.len() > incoming.columns.len() => {
            return Err(issue(2249, None));
        }
        _ => {}
    }
    if base.persistent != incoming.persistent
        || shared.iter().filter(|c| c.is_key).count() != incoming.columns.iter().filter(|c| c.is_key).count()
    {
        return Err(issue(2256, None));
    }
    for (i, (a, b)) in shared.iter().zip(&incoming.columns).enumerate() {
        if a.name != b.name {
            return Err(issue(2270, Some(i)));
        }
        if a.is_key != b.is_key {
            return Err(issue(2256, None));
        }
        // Transforms cannot change column types. Import and merge permit
        // localizable string and width changes while preserving nullability.
        if a.col_type != b.col_type
            && (matches!(mode, SchemaCheck::Transform)
                || !matches!(
                    (a.col_type.as_bytes().first(), b.col_type.as_bytes().first()),
                    (Some(b'l' | b's'), Some(b'l' | b's')) | (Some(b'L' | b'S'), Some(b'L' | b'S'))
                ))
        {
            return Err(issue(2248, Some(i)));
        }
    }
    Ok(())
}

// SQL parameters can arrive in their textual or integer representation.
// Compare numeric keys by value. Keep string keys case-sensitive and streams
// independent of the record's current read cursor.
#[derive(Eq, Hash, PartialEq)]
enum Cell<'a> {
    Null,
    Number(i32),
    Text(Cow<'a, str>),
    Stream(&'a [u8]),
}

fn cell<'a>(col: &MsiColumn, value: &'a FieldVal) -> MsiResult<Cell<'a>> {
    Ok(match value {
        FieldVal::Null => Cell::Null,
        FieldVal::Int(v) if col.col_type.starts_with(['s', 'S', 'l', 'L']) => {
            Cell::Text(Cow::Owned(v.to_string()))
        }
        FieldVal::Int(v) => Cell::Number(*v),
        FieldVal::Str(v) if col.col_type.starts_with(['i', 'I']) => {
            Cell::Number(parse_integer(v, &col.col_type)?)
        }
        FieldVal::Str(v) => Cell::Text(Cow::Borrowed(v)),
        FieldVal::Stream { data, .. } if !col.is_key => Cell::Stream(data),
        _ => return Err(ERROR_FUNCTION_FAILED),
    })
}

fn key<'a>(columns: &[MsiColumn], row: &'a [FieldVal]) -> MsiResult<Vec<Cell<'a>>> {
    if columns.len() != row.len() {
        return Err(ERROR_FUNCTION_FAILED);
    }
    columns
        .iter()
        .zip(row)
        .filter(|(c, _)| c.is_key)
        .map(|(c, f)| cell(c, f))
        .collect()
}

fn index_rows(table: &MsiTable) -> MsiResult<HashMap<Vec<Cell<'_>>, &[FieldVal]>> {
    if !table.columns.iter().any(|c| c.is_key) {
        return Err(ERROR_FUNCTION_FAILED);
    }
    let mut index = HashMap::new();
    for row in &table.rows {
        if index.insert(key(&table.columns, row)?, row.as_slice()).is_some() {
            return Err(ERROR_FUNCTION_FAILED);
        }
    }
    Ok(index)
}

fn apply_archive(db: &mut MsiDatabase, data: Archive, cp: u32) -> MsiResult<()> {
    if db.read_only {
        return Err(ERROR_ACCESS_DENIED);
    }
    match data {
        Archive::Table(table) => {
            if catalog::has_objects(&table) {
                let retained = db
                    .tables
                    .values()
                    .filter(|t| t.persistent && !t.name.eq_ignore_ascii_case(&table.name));
                if !unique_objects(retained.chain(std::iter::once(&table))) {
                    return Err(ERROR_FUNCTION_FAILED);
                }
            }
            if let Some(k) = db.find_table_key(&table.name) {
                let existing = db.tables.get_mut(&k).ok_or(ERROR_INVALID_TABLE)?;
                check_schema(existing, &table, SchemaCheck::Import).map_err(|e| e.result)?;
                db.sql.reset(&k);
                existing.columns = table.columns;
                existing.rows = table.rows;
            } else {
                db.sql.reset(&table.name);
                db.tables.insert(table.name.clone(), table);
            }
        }
        Archive::Summary(properties) => db.summary.extend(properties),
        Archive::Codepage(forced) => {
            db.codepage = forced;
            return Ok(());
        }
    }
    if db.codepage == 0 {
        db.codepage = cp;
    }
    Ok(())
}

fn import(handle: MSIHANDLE, folder: Option<String>, file: Option<String>) -> ApiResult {
    let db = database(handle)?;
    let folder = folder.ok_or(ERROR_INVALID_PARAMETER)?;
    let file = file.ok_or(ERROR_INVALID_PARAMETER)?;
    let package = {
        let db = db.lock().unwrap_or_else(|e| e.into_inner());
        if db.read_only {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        database_name(&db)
    };
    let input = FieldVal::Str(format!(r"{}\{file}", folder.trim_end_matches(['/', '\\'])));
    let open_error = |code| InstallerError::message(code, 2215, [package.clone(), input.clone()]);
    let invalid = |code, line: usize| {
        InstallerError::message(
            code,
            2216,
            [package.clone(), input.clone(), FieldVal::Int(line as i32)],
        )
    };
    let dir = ArchiveDir::open(&folder).map_err(open_error)?;
    let mut budget = IMPORT_BUDGET;
    let bytes = dir.read(&file, &mut budget).map_err(open_error)?;
    let (text, cp) = decode_archive(&bytes).map_err(|e| invalid(e, 3))?;
    let mut sidecars = None;
    let mut line = 1;
    let data = parse_archive(&text, &mut budget, &mut line, |table, name, budget| {
        let streams = match sidecars.as_ref() {
            Some(s) => s,
            None => {
                // Windows uses the table name. Wine imports legacy archives
                // with a differently named IDT using its filename stem.
                let child = dir.child(table, false)?.1;
                let sidecar_name = if child.try_exists().map_err(|_| ERROR_FUNCTION_FAILED)? {
                    table
                } else {
                    file.rsplit_once('.').ok_or(ERROR_FUNCTION_FAILED)?.0
                };
                sidecars.insert(dir.streams(sidecar_name, false)?)
            }
        };
        streams.read(name, budget)
    })
    .map_err(|e| invalid(e, line))?;
    let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(data, Archive::Codepage(_)) && cp != 0 && db.codepage != 0 && cp != db.codepage {
        return Err(InstallerError::message(
            ERROR_FUNCTION_FAILED,
            2221,
            [package, input],
        ));
    }
    apply_archive(&mut db, data, cp).map_err(|e| InstallerError::message(e, 2220, [package]))
}

fn scalar(field: &FieldVal) -> MsiResult<String> {
    match field {
        FieldVal::Null => Ok(String::new()),
        FieldVal::Int(n) => Ok(n.to_string()),
        FieldVal::Str(s) => Ok(encode_field(s)),
        FieldVal::Stream { .. } => Err(ERROR_FUNCTION_FAILED),
    }
}

struct Output {
    text: String,
    streams: Vec<(String, Vec<u8>)>,
}

fn render_archive(data: Archive) -> MsiResult<Output> {
    let mut streams = Vec::new();
    let text = match data {
        Archive::Codepage(cp) => format!("\r\n\r\n{cp}\t_ForceCodepage\r\n"),
        Archive::Summary(summary) => export_summary(&summary)?,
        Archive::Table(table) => {
            let primary = table
                .columns
                .iter()
                .position(|c| c.is_key)
                .ok_or(ERROR_FUNCTION_FAILED)?;
            if !valid_name(&table.name)
                || table
                    .columns
                    .iter()
                    .any(|c| !valid_name(&c.name) || column_type(&c.col_type).is_err())
            {
                return Err(ERROR_FUNCTION_FAILED);
            }
            let mut out = String::new();
            for fields in [
                table.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
                table.columns.iter().map(|c| c.col_type.as_str()).collect(),
                std::iter::once(table.name.as_str())
                    .chain(table.columns.iter().filter(|c| c.is_key).map(|c| c.name.as_str()))
                    .collect(),
            ] {
                out.push_str(&fields.join("\t"));
                out.push_str("\r\n");
            }
            let mut used = HashSet::new();
            for row in table.rows {
                if row.len() != table.columns.len() {
                    return Err(ERROR_FUNCTION_FAILED);
                }
                // The .ibd file name is based on the primary key, even if
                // a custom schema puts its OBJECT or another field first.
                let first_key = scalar(&row[primary])?;
                for (i, field) in row.into_iter().enumerate() {
                    if i != 0 {
                        out.push('\t');
                    }
                    if let FieldVal::Stream { data, .. } = field {
                        // Each OBJECT is a separate .ibd in the table's
                        // subfolder. Reject filename collisions before opening it.
                        let name = format!("{first_key}.ibd");
                        if !valid_leaf(&first_key) {
                            return Err(ERROR_FUNCTION_FAILED);
                        }
                        if !used.insert(name.to_uppercase()) {
                            log::warn!("MsiDatabaseExport cannot represent colliding binary sidecar names");
                            return Err(ERROR_FUNCTION_FAILED);
                        }
                        out.push_str(&name);
                        streams.push((name, data));
                    } else {
                        out.push_str(&scalar(&field)?);
                    }
                }
                out.push_str("\r\n");
            }
            out
        }
    };
    Ok(Output { text, streams })
}

fn export(
    handle: MSIHANDLE,
    table: Option<String>,
    folder: Option<String>,
    file: Option<String>,
) -> ApiResult {
    let db = database(handle)?;
    let table = table.ok_or(ERROR_INVALID_PARAMETER)?;
    let folder = folder.ok_or(ERROR_INVALID_PARAMETER)?;
    let file = file.ok_or(ERROR_INVALID_PARAMETER)?;
    let (data, cp, source, package) = {
        let db = db.lock().unwrap_or_else(|e| e.into_inner());
        let data = match table.as_str() {
            CODEPAGE => Archive::Codepage(db.codepage),
            SUMMARY => Archive::Summary(db.summary.clone()),
            name if name.eq_ignore_ascii_case("_Tables") || name.eq_ignore_ascii_case("_Columns") => {
                Archive::Table(view::table(&db, name)?.into_owned())
            }
            _ => {
                let k = db.find_table_key(&table).ok_or(ERROR_BAD_QUERY_SYNTAX)?;
                Archive::Table(db.tables[&k].clone())
            }
        };
        (data, db.codepage, db.path.clone(), database_name(&db))
    };
    let output_path = FieldVal::Str(format!(r"{}\{file}", folder.trim_end_matches(['/', '\\'])));
    let failed = |code| InstallerError::message(code, 2214, [package.clone(), output_path.clone()]);
    let dir = ArchiveDir::open(&folder).map_err(failed)?;
    let output = render_archive(data).map_err(failed)?;
    let bytes = encode_archive(output.text, cp).map_err(failed)?;
    let archive = dir.output(&file, source.as_ref()).map_err(failed)?;
    if !output.streams.is_empty() {
        // Reserve distinct names for the archive and its sidecar directory,
        // even when neither path exists yet.
        if file.eq_ignore_ascii_case(&table) {
            return Err(failed(ERROR_FUNCTION_FAILED));
        }
        let dir = dir.streams(&table, true).map_err(failed)?;
        // Preflight the complete sidecar set before replacing any payload.
        for (name, _) in &output.streams {
            dir.output(name, source.as_ref()).map_err(failed)?;
        }
        for (name, data) in output.streams {
            dir.output(&name, source.as_ref())
                .map_err(failed)?
                .replace(&data)
                .ok_or_else(|| failed(ERROR_FUNCTION_FAILED))?;
        }
    }
    archive
        .replace(&bytes)
        .ok_or_else(|| failed(ERROR_FUNCTION_FAILED))
}

fn merge_report(name: &str, rows: Vec<Vec<FieldVal>>) -> MsiTable {
    MsiTable {
        name: name.to_owned(),
        columns: vec![
            MsiColumn {
                name: "Table".into(),
                col_type: "s255".into(),
                is_key: true,
            },
            MsiColumn {
                name: "NumRowMergeConflicts".into(),
                col_type: "i2".into(),
                is_key: false,
            },
        ],
        rows,
        persistent: true,
    }
}

// Microsoft, Column Definition Format. Merge keeps destination localization
// and nullability, widening strings when the incoming declaration is longer.
fn wider_type(dst: &str, src: &str) -> Option<String> {
    let kind = dst.chars().next()?;
    if !matches!(kind, 's' | 'S' | 'l' | 'L') {
        return None;
    }
    let old = dst.get(1..)?.parse::<u8>().ok()?;
    let new = src.get(1..)?.parse::<u8>().ok()?;
    (old != 0 && (new == 0 || new > old)).then(|| format!("{kind}{new}"))
}

fn merge_tables(db: &mut MsiDatabase, sources: Vec<MsiTable>, errors: Option<&str>) -> ApiResult {
    if db.read_only {
        return Err(InstallerError::message(
            ERROR_ACCESS_DENIED,
            2272,
            [database_name(db)],
        ));
    }
    // Schema mismatch takes precedence and must leave every table untouched.
    for src in &sources {
        if let Some(k) = db.find_table_key(&src.name) {
            check_schema(&db.tables[&k], src, SchemaCheck::Merge).map_err(|mut failure| {
                failure.record.fields[2] = database_name(db);
                failure
            })?;
        }
    }
    let mut changes = Vec::new();
    let mut conflicts = Vec::new();
    for mut src in sources {
        for value in src.rows.iter_mut().flatten() {
            if let FieldVal::Stream { pos, .. } = value {
                *pos = 0;
            }
        }
        index_rows(&src)?;
        let Some(k) = db.find_table_key(&src.name) else {
            changes.push(src);
            continue;
        };
        let dst = &db.tables[&k];
        let index = index_rows(dst)?;
        let width = persistent_width(dst);
        // Scratch columns are private to the destination. Never compare an
        // incoming value with them, change their types, or populate them.
        src.columns.truncate(width);
        let mut count = 0i32;
        for mut row in std::mem::take(&mut src.rows) {
            row.truncate(width);
            row.resize(dst.columns.len(), FieldVal::Null);
            if let Some(previous) = index.get(&key(&dst.columns, &row)?) {
                for ((col, a), b) in dst.columns[..width].iter().zip(*previous).zip(&row) {
                    if cell(col, a)? != cell(col, b)? {
                        count = count.checked_add(1).ok_or(ERROR_FUNCTION_FAILED)?;
                        break;
                    }
                }
            } else {
                src.rows.push(row);
            }
        }
        if count > 0 {
            // A conflicting table is skipped as a whole. Other tables can
            // still merge. A schema error above aborts the entire operation.
            conflicts.push(vec![FieldVal::Str(dst.name.clone()), FieldVal::Int(count)]);
        } else {
            let mut widened = false;
            for (a, b) in dst.columns.iter().zip(&mut src.columns) {
                if let Some(kind) = wider_type(&a.col_type, &b.col_type) {
                    b.col_type = kind;
                    widened = true;
                } else {
                    b.col_type.clone_from(&a.col_type);
                }
            }
            if widened || !src.rows.is_empty() {
                src.name = k;
                changes.push(src);
            }
        }
    }

    let conflict_count = conflicts.len() as i32;
    if conflict_count > 0 {
        if let Some(name) = errors {
            let report_error = || InstallerError::message(ERROR_FUNCTION_FAILED, 2274, [database_name(db)]);
            if conflicts
                .iter()
                .any(|r| matches!(r[1], FieldVal::Int(n) if n > i16::MAX as i32))
            {
                return Err(report_error());
            }
            let mut report = merge_report(name, conflicts);
            if changes.iter().any(|t| t.name.eq_ignore_ascii_case(name)) {
                return Err(report_error());
            }
            if let Some(k) = db.find_table_key(name) {
                let existing = &db.tables[&k];
                if check_schema(existing, &report, SchemaCheck::Import).is_err() {
                    return Err(report_error());
                }
                let keys = index_rows(existing)?;
                for row in &report.rows {
                    if keys.contains_key(&key(&report.columns, row)?) {
                        return Err(report_error());
                    }
                }
                report.name = k;
            }
            changes.push(report);
        }
    }
    // A merge appends rows instead of replacing the destination. Check
    // incoming and existing OBJECT names together, using the destination
    // layout for padded or truncated rows, before publishing any changes.
    let schema = |table: &MsiTable| db.tables.get(&table.name);
    if changes
        .iter()
        .any(|t| catalog::has_objects(schema(t).unwrap_or(t)))
    {
        let current = db
            .tables
            .values()
            .filter(|t| t.persistent)
            .map(|t| (t, t.rows.as_slice()));
        let incoming = changes
            .iter()
            .map(|t| (schema(t).unwrap_or(t), t.rows.as_slice()));
        if !catalog::unique_object_rows(current.chain(incoming)) {
            return Err(ERROR_FUNCTION_FAILED.into());
        }
    }
    for table in changes {
        if let Some(dst) = db.tables.get_mut(&table.name) {
            for (a, b) in dst.columns.iter_mut().zip(table.columns) {
                a.col_type = b.col_type;
            }
            dst.rows.extend(table.rows);
        } else {
            db.sql.reset(&table.name);
            db.tables.insert(table.name.clone(), table);
        }
    }
    if conflict_count > 0 {
        Err(InstallerError::message(
            ERROR_FUNCTION_FAILED,
            2268,
            [database_name(db), FieldVal::Int(conflict_count)],
        ))
    } else {
        Ok(())
    }
}

fn merge(target: MSIHANDLE, source: MSIHANDLE, report: Option<String>) -> ApiResult {
    if report
        .as_deref()
        .is_some_and(|s| !data_table(s) || !physical_table(s))
    {
        return Err(ERROR_INVALID_TABLE.into());
    }
    let db = database(target)?;
    let source = database(source)?;
    if Arc::ptr_eq(&db, &source) {
        let state = db.lock().unwrap_or_else(|e| e.into_inner());
        return Err(InstallerError::message(
            ERROR_FUNCTION_FAILED,
            2273,
            [database_name(&state)],
        ));
    }
    // Snapshot before locking the destination. Simultaneous merges in
    // opposite directions must not take nested locks.
    let (tables, cp) = {
        let source = source.lock().unwrap_or_else(|e| e.into_inner());
        let tables = persistent_tables(&source).map(|(_, t)| t.into_owned()).collect();
        (tables, source.codepage)
    };
    let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
    if db.codepage != 0 && cp != 0 && db.codepage != cp {
        return Err(InstallerError::message(
            ERROR_FUNCTION_FAILED,
            2222,
            [
                database_name(&db),
                FieldVal::Int(cp as i32),
                FieldVal::Int(db.codepage as i32),
            ],
        ));
    }
    merge_tables(&mut db, tables, report.as_deref())
}

// MsiGetLastErrorRecord exposes an Installer message ID independently
// of the UINT returned to the caller. Delegate storage to the MSI runtime and set
// it only after releasing all database locks.
fn database_name(db: &MsiDatabase) -> FieldVal {
    db.path
        .as_ref()
        .and_then(|p| path::to_win(p))
        .map_or(FieldVal::Null, FieldVal::Str)
}

#[derive(Debug)]
struct InstallerError {
    result: u32,
    record: MsiRecord,
}

type ApiResult<T = ()> = Result<T, InstallerError>;

impl InstallerError {
    fn message(result: u32, number: i32, details: impl IntoIterator<Item = FieldVal>) -> Self {
        let mut record = MsiRecord::new(1);
        record.fields[1] = FieldVal::Int(number);
        record.fields.extend(details);
        Self { result, record }
    }

    fn table(result: u32, number: i32, name: &str) -> Self {
        Self::message(result, number, [FieldVal::Null, FieldVal::Str(name.to_owned())])
    }
}

impl From<u32> for InstallerError {
    fn from(result: u32) -> Self {
        Self::message(result, result as i32, [])
    }
}

fn status<E: Into<InstallerError>>(operation: impl FnOnce() -> Result<(), E>) -> u32 {
    set_error_record(None);
    match operation() {
        Ok(()) => ERROR_SUCCESS,
        Err(e) => {
            let failure = e.into();
            set_error_record(Some(failure.record));
            failure.result
        }
    }
}

// Preserve an optional null argument (e.g. a compare-only generate call),
// while rejecting a non-null, inaccessible or unterminated guest string.
unsafe fn input_a(ptr: LPCSTR) -> MsiResult<Option<String>> {
    if ptr.is_null() {
        Ok(None)
    } else {
        read_input(ptr, 32768, read_ansi_z_opt).map(Some)
    }
}

unsafe fn input_w(ptr: LPCWSTR) -> MsiResult<Option<String>> {
    if ptr.is_null() {
        Ok(None)
    } else {
        read_input(ptr, 32768, read_wide_z_opt).map(Some)
    }
}

pub unsafe extern "win64" fn MsiDatabaseExportA(
    db: MSIHANDLE,
    table: LPCSTR,
    folder: LPCSTR,
    file: LPCSTR,
) -> u32 {
    status(|| export(db, input_a(table)?, input_a(folder)?, input_a(file)?))
}

pub unsafe extern "win64" fn MsiDatabaseExportW(
    db: MSIHANDLE,
    table: LPCWSTR,
    folder: LPCWSTR,
    file: LPCWSTR,
) -> u32 {
    status(|| export(db, input_w(table)?, input_w(folder)?, input_w(file)?))
}

// Wine's .spec labels the first argument as a string. Both msiquery.h and
// database.c correctly use a 32-bit MSIHANDLE for the ANSI and Unicode APIs.
pub unsafe extern "win64" fn MsiDatabaseImportA(db: MSIHANDLE, folder: LPCSTR, file: LPCSTR) -> u32 {
    status(|| import(db, input_a(folder)?, input_a(file)?))
}

pub unsafe extern "win64" fn MsiDatabaseImportW(db: MSIHANDLE, folder: LPCWSTR, file: LPCWSTR) -> u32 {
    status(|| import(db, input_w(folder)?, input_w(file)?))
}

pub unsafe extern "win64" fn MsiDatabaseMergeA(db: MSIHANDLE, source: MSIHANDLE, report: LPCSTR) -> u32 {
    status(|| merge(db, source, input_a(report)?))
}

pub unsafe extern "win64" fn MsiDatabaseMergeW(db: MSIHANDLE, source: MSIHANDLE, report: LPCWSTR) -> u32 {
    status(|| merge(db, source, input_w(report)?))
}

#[cfg(test)]
pub(super) use sequencing::test_msp;
#[cfg(test)]
pub(super) use transform::test_mst;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::ptr::{null, null_mut};

    pub(super) struct TestDir {
        pub(super) root: PathBuf,
        pub(super) folder: String,
        _mount: path::tests::ScopedMountGuard,
    }

    const FOLDER_A: &[u8] = b"M:\\MsiArchive\0";

    impl TestDir {
        pub(super) fn new() -> Self {
            let tag = unsafe { libc::arc4random() };
            let root = std::env::temp_dir().join(format!("msi-idt-{}-{tag}", std::process::id()));
            fs::create_dir(&root).unwrap();
            let folder = format!("M:\\MsiArchive{tag}\0");
            let mount = path::tests::scoped_mount_for_test(folder.trim_end_matches('\0'), &root);
            Self {
                root,
                folder,
                _mount: mount,
            }
        }

        pub(super) fn import(&self, db: MSIHANDLE, bytes: &[u8]) -> u32 {
            fs::write(self.root.join("input.idt"), bytes).unwrap();
            unsafe { MsiDatabaseImportA(db, self.folder.as_ptr(), b"input.idt\0".as_ptr()) }
        }

        pub(super) fn export(&self, db: MSIHANDLE, table: &str) -> Vec<u8> {
            let name = format!("{table}\0");
            assert_eq!(
                unsafe { MsiDatabaseExportA(db, name.as_ptr(), self.folder.as_ptr(), b"out.idt\0".as_ptr()) },
                ERROR_SUCCESS
            );
            fs::read(self.root.join("out.idt")).unwrap()
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    pub(super) struct Db(pub(super) MSIHANDLE);

    impl Db {
        pub(super) fn new(read_only: bool) -> Self {
            let db = MsiDatabase::new(None, read_only);
            let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            Self(state.alloc(MsiObject::Database(Arc::new(Mutex::new(db)))))
        }

        pub(super) fn snapshot(&self) -> MsiDatabase {
            database(self.0).unwrap().lock().unwrap().clone()
        }
    }

    impl Drop for Db {
        fn drop(&mut self) {
            unsafe { MsiCloseHandle(self.0) };
        }
    }

    pub(super) fn odd_wide(text: &str) -> Vec<u8> {
        let mut bytes = vec![0x99];
        bytes.extend(to_wide_z(text).into_iter().flat_map(u16::to_le_bytes));
        bytes
    }

    #[test]
    fn registrations_match_wine() {
        macro_rules! check {
            ($ordinal:literal, $name:ident, $($ty:ty),+) => {{
                let handler: unsafe extern "win64" fn($($ty),+) -> u32 = $name;
                let expected = Some(handler as *const ());
                assert_eq!(crate::lookup("msi.dll", stringify!($name)), expected);
                assert_eq!(crate::lookup_ordinal("msi.dll", $ordinal), expected);
            }}
        }
        check!(18, MsiDatabaseApplyTransformA, MSIHANDLE, LPCSTR, i32);
        check!(19, MsiDatabaseApplyTransformW, MSIHANDLE, LPCWSTR, i32);
        check!(21, MsiDatabaseExportA, MSIHANDLE, LPCSTR, LPCSTR, LPCSTR);
        check!(22, MsiDatabaseExportW, MSIHANDLE, LPCWSTR, LPCWSTR, LPCWSTR);
        check!(
            23,
            MsiDatabaseGenerateTransformA,
            MSIHANDLE,
            MSIHANDLE,
            LPCSTR,
            i32,
            i32
        );
        check!(
            24,
            MsiDatabaseGenerateTransformW,
            MSIHANDLE,
            MSIHANDLE,
            LPCWSTR,
            i32,
            i32
        );
        check!(27, MsiDatabaseImportA, MSIHANDLE, LPCSTR, LPCSTR);
        check!(28, MsiDatabaseImportW, MSIHANDLE, LPCWSTR, LPCWSTR);
        check!(29, MsiDatabaseMergeA, MSIHANDLE, MSIHANDLE, LPCSTR);
        check!(30, MsiDatabaseMergeW, MSIHANDLE, MSIHANDLE, LPCWSTR);
        check!(
            185,
            MsiCreateTransformSummaryInfoA,
            MSIHANDLE,
            MSIHANDLE,
            LPCSTR,
            i32,
            i32
        );
        check!(
            186,
            MsiCreateTransformSummaryInfoW,
            MSIHANDLE,
            MSIHANDLE,
            LPCWSTR,
            i32,
            i32
        );
        check!(241, MsiExtractPatchXMLDataA, LPCSTR, u32, LPSTR, *mut u32);
        check!(242, MsiExtractPatchXMLDataW, LPCWSTR, u32, LPWSTR, *mut u32);
        check!(
            253,
            MsiDeterminePatchSequenceA,
            LPCSTR,
            LPCSTR,
            u32,
            u32,
            *mut sequencing::MSIPATCHSEQUENCEINFOA
        );
        check!(
            254,
            MsiDeterminePatchSequenceW,
            LPCWSTR,
            LPCWSTR,
            u32,
            u32,
            *mut sequencing::MSIPATCHSEQUENCEINFOW
        );
        check!(
            277,
            MsiDetermineApplicablePatchesA,
            LPCSTR,
            u32,
            *mut sequencing::MSIPATCHSEQUENCEINFOA
        );
        check!(
            278,
            MsiDetermineApplicablePatchesW,
            LPCWSTR,
            u32,
            *mut sequencing::MSIPATCHSEQUENCEINFOW
        );
    }

    fn message(id: i32, args: &[(u32, i32)]) {
        unsafe {
            let error = MsiGetLastErrorRecord();
            assert_ne!(error, 0);
            assert_eq!(MsiRecordGetInteger(error, 1), id);
            for &(field, value) in args {
                assert_eq!(
                    MsiRecordGetInteger(error, field),
                    value,
                    "message {id} field {field}"
                );
            }
            assert_eq!(MsiCloseHandle(error), ERROR_SUCCESS);
            assert_eq!(MsiGetLastErrorRecord(), 0);
        }
    }

    fn execute(db: &Db, statement: &str) {
        let sql = format!("{statement}\0");
        let mut handle = 0;
        unsafe {
            assert_eq!(
                MsiDatabaseOpenViewA(db.0, sql.as_ptr(), &mut handle),
                ERROR_SUCCESS,
                "{statement}"
            );
            assert_eq!(MsiViewExecute(handle, 0), ERROR_SUCCESS, "{statement}");
            assert_eq!(MsiCloseHandle(handle), ERROR_SUCCESS);
        }
    }

    #[test]
    fn temporary_sql_content_stays_local_during_merge_generate_and_apply() {
        let dir = TestDir::new();
        let base = Db::new(false);
        let changed = Db::new(false);
        let merged = Db::new(false);
        let initial = b"ID\tLabel\ni2\tS32\nEntry\tID\n1\told\n";
        assert_eq!(dir.import(base.0, initial), ERROR_SUCCESS);
        assert_eq!(dir.import(changed.0, initial), ERROR_SUCCESS);
        execute(&base, "INSERT INTO Entry VALUES (2,'temporary') TEMPORARY");
        execute(&base, "ALTER TABLE Entry ADD Scratch SHORT TEMPORARY HOLD");
        execute(&base, "UPDATE Entry SET Scratch=8");
        unsafe {
            assert_eq!(
                MsiDatabaseGenerateTransformA(base.0, changed.0, null(), 0, 0),
                232
            );
            assert_eq!(
                MsiDatabaseGenerateTransformA(changed.0, base.0, null(), 0, 0),
                232
            );
            assert_eq!(MsiDatabaseMergeA(merged.0, base.0, null()), ERROR_SUCCESS);
        }
        let copy = merged.snapshot();
        assert_eq!(copy.tables["Entry"].columns.len(), 2);
        assert_eq!(copy.tables["Entry"].rows.len(), 1);
        execute(&changed, "ALTER TABLE Entry ADD Extra SHORT");
        let updated = b"ID\tLabel\tExtra\ni2\tS32\tI2\nEntry\tID\n1\tnew\t7\n3\tinsert\t9\n";
        assert_eq!(dir.import(changed.0, updated), ERROR_SUCCESS);
        let name = format!("{}\\update.mst\0", dir.folder.trim_end_matches('\0'));
        unsafe {
            assert_eq!(
                MsiDatabaseGenerateTransformA(changed.0, base.0, name.as_ptr(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiDatabaseApplyTransformA(base.0, name.as_ptr(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiDatabaseGenerateTransformA(base.0, changed.0, null(), 0, 0),
                232
            );
        }
        let state = base.snapshot();
        let table = &state.tables["Entry"];
        assert_eq!(table.columns[2].name, "Extra");
        assert_eq!(table.columns[3].name, "Scratch");
        assert_eq!(table.rows[0][1], FieldVal::Str("new".into()));
        assert_eq!(table.rows[0][2..], [FieldVal::Int(7), FieldVal::Int(8)]);
        assert_eq!(table.rows[1][2..], [FieldVal::Null, FieldVal::Int(8)]);
        assert_eq!(table.rows[2][2..], [FieldVal::Int(9), FieldVal::Null]);
        let bytes = compound::write::package(&state).unwrap();
        let saved = compound::database(&bytes, None).unwrap();
        assert_eq!(saved.tables["Entry"].columns.len(), 3);
        assert_eq!(
            saved.tables["Entry"].rows,
            changed.snapshot().tables["Entry"].rows
        );
        execute(&base, "ALTER TABLE Entry FREE");
        assert_eq!(base.snapshot().tables["Entry"].columns.len(), 3);
    }

    #[test]
    fn merge_preserves_destination_scratch_columns_without_false_conflicts() {
        let dir = TestDir::new();
        let base = Db::new(false);
        let changed = Db::new(false);
        assert_eq!(
            dir.import(base.0, b"ID\tLabel\ni2\tS32\nEntry\tID\n1\tone\n"),
            ERROR_SUCCESS
        );
        execute(&base, "ALTER TABLE Entry ADD Scratch SHORT TEMPORARY HOLD");
        execute(&base, "UPDATE Entry SET Scratch=42");
        assert_eq!(
            dir.import(
                changed.0,
                b"ID\tLabel\tOther\ni2\tS32\tS8\nEntry\tID\n1\tone\tX\n2\ttwo\tY\n"
            ),
            ERROR_SUCCESS
        );
        assert_eq!(
            unsafe { MsiDatabaseMergeA(base.0, changed.0, null()) },
            ERROR_SUCCESS
        );
        let state = base.snapshot();
        let entry = &state.tables["Entry"];
        assert_eq!(entry.columns[2].name, "Scratch");
        assert_eq!(entry.columns[2].col_type, "J2");
        assert_eq!(entry.rows[0][2], FieldVal::Int(42));
        assert_eq!(entry.rows[1][2], FieldVal::Null);
        execute(&base, "ALTER TABLE Entry FREE");
        assert_eq!(base.snapshot().tables["Entry"].columns.len(), 2);
    }

    #[test]
    fn exports_reflect_the_current_schema_even_before_a_commit() {
        let dir = TestDir::new();
        let db = Db::new(false);
        assert_eq!(dir.import(db.0, b"ID\ni2\nEntry\tID\n1\n"), ERROR_SUCCESS);
        let tables = String::from_utf8(dir.export(db.0, "_Tables")).unwrap();
        assert!(
            tables.contains("_Tables\tName\r\n") && tables.lines().any(|n| n == "Entry"),
            "{tables:?}"
        );
        execute(&db, "ALTER TABLE Entry ADD Label CHAR(5)");
        let columns = String::from_utf8(dir.export(db.0, "_Columns")).unwrap();
        assert!(columns.contains("Entry\t1\tID\t"));
        assert!(columns.contains("Entry\t2\tLabel\t"));
        execute(&db, "DROP TABLE Entry");
        assert!(!String::from_utf8(dir.export(db.0, "_Tables"))
            .unwrap()
            .contains("Entry"));
    }

    #[test]
    fn import_reports_line_and_codepage_and_success_clears_pending_error() {
        let dir = TestDir::new();
        let db = Db::new(false);
        unsafe {
            assert_eq!(
                MsiDatabaseImportA(db.0, dir.folder.as_ptr(), b"missing.idt\0".as_ptr()),
                ERROR_FUNCTION_FAILED
            );
            message(2215, &[]);
            assert_eq!(
                dir.import(db.0, b"ID\tName\ni2\ts32\nData\tID\n1\tok\nbad\twrong\n"),
                ERROR_FUNCTION_FAILED
            );
            message(2216, &[(4, 5)]);
            assert_eq!(dir.import(db.0, b"\n\n1252\t_ForceCodepage"), ERROR_SUCCESS);
            assert_eq!(
                dir.import(db.0, b"ID\ni2\n1251\tData\tID\n1"),
                ERROR_FUNCTION_FAILED
            );
            message(2221, &[]);
            assert!(!db.snapshot().tables.contains_key("Data"));
            assert_eq!(
                MsiDatabaseImportA(db.0, usize::MAX as LPCSTR, null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(dir.import(db.0, b"ID\ni2\nData\tID\n1"), ERROR_SUCCESS);
            assert_eq!(MsiGetLastErrorRecord(), 0);
        }
    }

    #[test]
    fn export_preflights_all_stream_destinations_before_replacing_any_file() {
        let dir = TestDir::new();
        let db = Db::new(false);
        let binary = dir.root.join("Binary");
        fs::create_dir(&binary).unwrap();
        fs::write(binary.join("one.bin"), [1, 2, 3]).unwrap();
        fs::write(binary.join("two.bin"), [4, 5, 6]).unwrap();
        let rows = b"Name\tData\ns72\tV0\nBinary\tName\nA\tone.bin\nB\ttwo.bin";
        assert_eq!(dir.import(db.0, rows), ERROR_SUCCESS);
        let file = dir.root.join("out.idt");
        fs::write(&file, b"previous archive").unwrap();
        fs::write(binary.join("A.ibd"), b"previous stream").unwrap();
        std::os::unix::fs::symlink(&file, binary.join("B.ibd")).unwrap();
        let export = || unsafe {
            MsiDatabaseExportA(
                db.0,
                b"Binary\0".as_ptr(),
                dir.folder.as_ptr(),
                b"out.idt\0".as_ptr(),
            )
        };
        assert_eq!(export(), ERROR_FUNCTION_FAILED);
        message(2214, &[]);
        assert_eq!(fs::read(&file).unwrap(), b"previous archive");
        assert_eq!(fs::read(binary.join("A.ibd")).unwrap(), b"previous stream");
        fs::remove_file(binary.join("B.ibd")).unwrap();
        database(db.0).unwrap().lock().unwrap().path = Some(file.clone());
        assert_eq!(export(), ERROR_FUNCTION_FAILED);
        assert_eq!(fs::read(&file).unwrap(), b"previous archive");
        database(db.0).unwrap().lock().unwrap().path = None;
        assert_eq!(export(), ERROR_SUCCESS);
        assert_eq!(fs::read(binary.join("A.ibd")).unwrap(), [1, 2, 3]);
        assert_eq!(fs::read(binary.join("B.ibd")).unwrap(), [4, 5, 6]);
        assert!(fs::read_to_string(&file)
            .unwrap()
            .ends_with("A\tA.ibd\r\nB\tB.ibd\r\n"));
    }

    #[test]
    fn archive_and_sidecars_must_have_distinct_names_before_export() {
        let dir = TestDir::new();
        let db = Db::new(false);
        fs::create_dir(dir.root.join("input")).unwrap();
        fs::write(dir.root.join("input/image"), b"original").unwrap();
        let rows = b"ID\tSeq\tData\ns24\ti2\tV0\nBinary\tID\tSeq\nA\t1\timage\n";
        assert_eq!(dir.import(db.0, rows), ERROR_SUCCESS);
        let export = |name: &[u8]| unsafe {
            MsiDatabaseExportA(db.0, b"Binary\0".as_ptr(), dir.folder.as_ptr(), name.as_ptr())
        };
        assert_eq!(export(b"binary\0"), ERROR_FUNCTION_FAILED);
        assert!(!dir.root.join("Binary").exists());
        let collision = [rows.as_slice(), b"A\t2\timage"].concat();
        assert_eq!(dir.import(db.0, &collision), ERROR_SUCCESS);
        assert_eq!(export(b"out.idt\0"), ERROR_FUNCTION_FAILED);
        assert!(!dir.root.join("Binary").exists());
        assert!(!dir.root.join("out.idt").exists());
    }

    #[test]
    fn idt_rejects_unrepresentable_schema_or_ambiguous_object_streams() {
        let dir = TestDir::new();
        let db = Db::new(false);
        let names = (0..256)
            .map(|i| format!("Field{i}"))
            .collect::<Vec<_>>()
            .join("\t");
        let types = vec!["I2"; 256].join("\t");
        let too_many = format!("{names}\n{types}\nRows\tField0\n");
        assert_eq!(dir.import(db.0, too_many.as_bytes()), ERROR_FUNCTION_FAILED);
        assert!(!db.snapshot().tables.contains_key("Rows"));
        let ambiguous = "ID\ni2\nTable\u{483f}\tID\n1\n";
        assert_eq!(dir.import(db.0, ambiguous.as_bytes()), ERROR_FUNCTION_FAILED);
        assert!(db.snapshot().tables.is_empty());
        fs::create_dir(dir.root.join("Blob")).unwrap();
        fs::write(dir.root.join("Blob/bytes"), b"data").unwrap();
        let header = "First\tLast\tPayload\ns72\ts72\tV0\nBlob\tFirst\tLast\n";
        let ok = format!("{header}X\tY\tbytes");
        assert_eq!(dir.import(db.0, ok.as_bytes()), ERROR_SUCCESS);
        for row in [
            "a.b\tc\tbytes\na\tb.c\tbytes",
            "x/y\tz\tbytes",
            "x:y\tz\tbytes",
            "\u{3800}\tz\tbytes",
        ] {
            assert_eq!(
                dir.import(db.0, format!("{header}{row}").as_bytes()),
                ERROR_FUNCTION_FAILED
            );
            assert_eq!(db.snapshot().tables["Blob"].rows[0][0], FieldVal::Str("X".into()));
        }
        let long = format!("{header}{}\tZ\tbytes", "X".repeat(65));
        assert_eq!(dir.import(db.0, long.as_bytes()), ERROR_FUNCTION_FAILED);
        assert_eq!(db.snapshot().tables["Blob"].rows.len(), 1);
        // A missing OBJECT requires no stream. Its composite text keys
        // can exceed the CFB name limit without losing data on reopen.
        let null = format!("{header}{}\t{}\t\n", "X".repeat(70), "Y".repeat(70));
        assert_eq!(dir.import(db.0, null.as_bytes()), ERROR_SUCCESS);
        let bytes = compound::write::package(&db.snapshot()).unwrap();
        let saved = compound::database(&bytes, None).unwrap();
        assert_eq!(saved.tables["Blob"].rows, db.snapshot().tables["Blob"].rows);
    }

    #[test]
    fn null_objects_must_not_alias_live_payloads_across_table_edits() {
        let dir = TestDir::new();
        let target = Db::new(false);
        let empty = Db::new(false);
        let change = Db::new(false);
        fs::create_dir(dir.root.join("Blob")).unwrap();
        fs::write(dir.root.join("Blob/bytes"), b"payload").unwrap();
        let header = "First\tLast\tData\ns72\ts72\tV0\nBlob\tFirst\tLast\n";
        let present = format!("{header}a.b\tc\tbytes\n");
        let absent = format!("{header}a\tb.c\t\n");
        assert_eq!(dir.import(target.0, present.as_bytes()), ERROR_SUCCESS);
        assert_eq!(dir.import(empty.0, header.as_bytes()), ERROR_SUCCESS);
        assert_eq!(dir.import(change.0, absent.as_bytes()), ERROR_SUCCESS);
        let original = target.snapshot().tables["Blob"].rows.clone();
        for invalid in [format!("{present}a\tb.c\t\n"), format!("{absent}a.b\tc\tbytes\n")] {
            assert_eq!(dir.import(target.0, invalid.as_bytes()), ERROR_FUNCTION_FAILED);
            assert_eq!(target.snapshot().tables["Blob"].rows, original);
        }
        // The prefix belongs to the name too. Even two tables can alias.
        let other = b"ID\tData\ns72\tV0\nBlob.a\tID\nb.c\t\n";
        assert_eq!(dir.import(target.0, other), ERROR_FUNCTION_FAILED);
        assert!(!target.snapshot().tables.contains_key("Blob.a"));
        let file = format!("{}\\null.mst\0", dir.folder.trim_end_matches('\0'));
        unsafe {
            assert_eq!(
                MsiDatabaseMergeA(target.0, change.0, null()),
                ERROR_FUNCTION_FAILED
            );
            assert_eq!(target.snapshot().tables["Blob"].rows, original);
            assert_eq!(
                MsiDatabaseGenerateTransformA(change.0, empty.0, file.as_ptr(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiDatabaseApplyTransformA(target.0, file.as_ptr(), 0),
                transform::ERROR_INSTALL_TRANSFORM_FAILURE
            );
            assert_eq!(target.snapshot().tables["Blob"].rows, original);
        }
        // With no live stream neither row has a payload to shadow.
        let both_null = format!("{absent}a.b\tc\t\n");
        assert_eq!(dir.import(target.0, both_null.as_bytes()), ERROR_SUCCESS);
        let bytes = compound::write::package(&target.snapshot()).unwrap();
        let saved = compound::database(&bytes, None).unwrap();
        assert_eq!(saved.tables["Blob"].rows, target.snapshot().tables["Blob"].rows);
    }

    #[test]
    fn commit_preserves_the_previous_msi_when_sql_creates_an_object_alias() {
        let dir = TestDir::new();
        fs::create_dir(dir.root.join("Blob")).unwrap();
        fs::write(dir.root.join("Blob/bytes"), b"payload").unwrap();
        let file = format!("{}\\original.msi\0", dir.folder.trim_end_matches('\0'));
        let package = dir.root.join("original.msi");
        unsafe {
            let mut handle = 0;
            assert_eq!(
                MsiOpenDatabaseA(file.as_ptr(), MSIDBOPEN_CREATE as LPCSTR, &mut handle),
                ERROR_SUCCESS
            );
            let db = Db(handle);
            let rows = b"First\tLast\tData\ns72\ts72\tV0\nBlob\tFirst\tLast\na.b\tc\tbytes\n";
            assert_eq!(dir.import(db.0, rows), ERROR_SUCCESS);
            assert_eq!(MsiDatabaseCommit(db.0), ERROR_SUCCESS);
            let original = fs::read(&package).unwrap();
            execute(&db, "INSERT INTO Blob (First, Last) VALUES ('a', 'b.c')");
            assert_eq!(db.snapshot().tables["Blob"].rows[1][2], FieldVal::Null);
            assert!(!unique_objects(db.snapshot().tables.values()));
            let reference = Db::new(false);
            let dest = format!("{}\\bad.mst\0", dir.folder.trim_end_matches('\0'));
            assert_eq!(
                MsiDatabaseGenerateTransformA(db.0, reference.0, dest.as_ptr(), 0, 0),
                transform::ERROR_INSTALL_TRANSFORM_FAILURE
            );
            assert!(!dir.root.join("bad.mst").exists());
            assert_eq!(MsiDatabaseCommit(db.0), ERROR_FUNCTION_FAILED);
            assert_eq!(fs::read(&package).unwrap(), original);
        }
    }

    #[test]
    fn merge_matches_shared_columns_but_cannot_pad_required_fields() {
        let dir = TestDir::new();
        let base = Db::new(false);
        let extra = Db::new(false);
        assert_eq!(dir.import(base.0, b"A\tB\ni2\tI2\nRows\tA\n1\t2"), ERROR_SUCCESS);
        assert_eq!(
            dir.import(extra.0, b"A\tB\tC\ni2\tI2\tI2\nRows\tA\n2\t3\t4"),
            ERROR_SUCCESS
        );
        unsafe {
            assert_eq!(MsiDatabaseMergeA(extra.0, base.0, null()), ERROR_SUCCESS);
            assert_eq!(
                extra.snapshot().tables["Rows"].rows[1],
                [FieldVal::Int(1), FieldVal::Int(2), FieldVal::Null]
            );
            assert_eq!(MsiDatabaseMergeA(base.0, extra.0, null()), ERROR_SUCCESS);
            assert_eq!(
                base.snapshot().tables["Rows"].rows[1],
                [FieldVal::Int(2), FieldVal::Int(3)]
            );
            for (schema, number) in [
                ("A\tB\tC\ni2\tI2\ti2\nRows\tA\n2\t3\t4", 2269),
                ("A\tOther\ni2\tI2\nRows\tA\n2\t3", 2270),
                ("A\tB\ni2\tI2\nRows\tA\tB\n2\t3", 2256),
            ] {
                let destination = Db::new(false);
                assert_eq!(dir.import(destination.0, schema.as_bytes()), ERROR_SUCCESS);
                let before = destination.snapshot().serialize();
                assert_eq!(
                    MsiDatabaseMergeA(destination.0, base.0, null()),
                    ERROR_DATATYPE_MISMATCH
                );
                message(number, &[]);
                assert_eq!(destination.snapshot().serialize(), before);
            }
        }
    }

    #[test]
    fn import_export_query_composite_keys_and_unaligned_arguments() {
        let dir = TestDir::new();
        let db = Db::new(false);
        fs::write(dir.root.join("seed.idt"),
            b"Name\tSeq\tSize\tText\ns72\ti2\tI4\tL0\nParts\tName\tSeq\nA\t7\t2147483647\tone\x11\x19two\0three\nA\t8\t\t\0"
        ).unwrap();
        let folder = odd_wide(dir.folder.trim_end_matches('\0'));
        let seed = odd_wide("seed.idt");
        let name = odd_wide("Parts");
        let output = odd_wide("out.idt");
        unsafe {
            let folder = folder.as_ptr().add(1).cast();
            let name = name.as_ptr().add(1).cast();
            assert_eq!(
                MsiDatabaseImportW(db.0, folder, seed.as_ptr().add(1).cast()),
                ERROR_SUCCESS
            );
            let mut keys = 0;
            assert_eq!(MsiDatabaseGetPrimaryKeysW(db.0, name, &mut keys), ERROR_SUCCESS);
            assert_eq!(MsiRecordGetFieldCount(keys), 2);
            MsiCloseHandle(keys);
            let (mut view, mut record) = (0, 0);
            let query = b"SELECT * FROM Parts ORDER BY Seq\0";
            assert_eq!(
                MsiDatabaseOpenViewA(db.0, query.as_ptr(), &mut view),
                ERROR_SUCCESS
            );
            assert_eq!(MsiViewExecute(view, 0), ERROR_SUCCESS);
            assert_eq!(MsiViewFetch(view, &mut record), ERROR_SUCCESS);
            assert_eq!(MsiRecordGetInteger(record, 2), 7);
            assert_eq!(MsiRecordGetInteger(record, 3), i32::MAX);
            let mut buf = [0; 32];
            let mut n = buf.len() as u32;
            assert_eq!(
                MsiRecordGetStringA(record, 4, buf.as_mut_ptr(), &mut n),
                ERROR_SUCCESS
            );
            assert_eq!(&buf[..n as usize], b"one\r\ntwo\nthree");
            MsiCloseHandle(record);
            assert_eq!(MsiViewFetch(view, &mut record), ERROR_SUCCESS);
            assert_eq!(MsiRecordGetInteger(record, 2), 8);
            assert_eq!(MsiRecordIsNull(record, 3), TRUE);
            assert_eq!(MsiRecordIsNull(record, 4), TRUE);
            MsiCloseHandle(record);
            MsiCloseHandle(view);
            assert_eq!(
                MsiDatabaseExportW(db.0, name, folder, output.as_ptr().add(1).cast()),
                ERROR_SUCCESS
            );
        }
        assert_eq!(fs::read(dir.root.join("out.idt")).unwrap(),
            b"Name\tSeq\tSize\tText\r\ns72\ti2\tI4\tL0\r\nParts\tName\tSeq\r\nA\t7\t2147483647\tone\x11\x19two\x19three\r\nA\t8\t\t\r\n");
    }

    #[test]
    fn old_view_records_cannot_update_a_new_table_with_the_same_keys() {
        let dir = TestDir::new();
        let db = Db::new(false);
        assert_eq!(
            dir.import(db.0, b"ID\tName\ni2\ts32\nData\tID\n1\told"),
            ERROR_SUCCESS
        );
        unsafe {
            let mut view = 0;
            let mut record = 0;
            assert_eq!(
                MsiDatabaseOpenViewA(db.0, b"SELECT * FROM Data\0".as_ptr(), &mut view),
                ERROR_SUCCESS
            );
            assert_eq!(MsiViewExecute(view, 0), ERROR_SUCCESS);
            assert_eq!(MsiViewFetch(view, &mut record), ERROR_SUCCESS);
            assert_eq!(
                dir.import(db.0, b"ID\tName\ni2\ts32\nData\tID\nbad\tinvalid"),
                ERROR_FUNCTION_FAILED
            );
            assert_eq!(MsiViewModify(view, MSIMODIFY_REFRESH, record), ERROR_SUCCESS);
            assert_eq!(
                dir.import(db.0, b"ID\tName\ni2\ts32\nData\tID\n1\tnew"),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiViewModify(view, MSIMODIFY_REFRESH, record),
                ERROR_FUNCTION_FAILED
            );
            assert_eq!(
                MsiViewModify(view, MSIMODIFY_UPDATE, record),
                ERROR_FUNCTION_FAILED
            );
            assert_eq!(
                db.snapshot().tables["Data"].rows[0][1],
                FieldVal::Str("new".into())
            );
            assert_eq!(MsiCloseHandle(record), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(view), ERROR_SUCCESS);
        }
    }

    #[test]
    fn imports_validate_rows_before_replacing_existing_data() {
        let dir = TestDir::new();
        let db = Db::new(false);
        let original = b"ID\tX\r\ni2\tS12\r\nItems\tID\r\n1\tOld\r\n";
        assert_eq!(dir.import(db.0, original), ERROR_SUCCESS);
        for data in [
            "",
            "ID\tX\ni2\nItems\tID\n1\tnew",
            "ID\tX\ni2\tS12\nItems\tMissing\n1\tnew",
            "ID\tX\ni3\tS12\nItems\tID\n1\tnew",
            "ID\tX\ni2\tS12\nItems\tID\n1\tnew\n2",
            "ID\tX\ni2\tS12\nItems\tID\n1\tnew\n01\tdupe",
            "ID\tX\ni2\tS12\nItems\tID\n32768\tbig",
            "ID\tX\ni2\tS12\nItems\tID\n-32768\treserved",
            "ID\tX\ni2\tS12\nItems\tID\n\tmissing",
            "ID\tX\ni2\tS12\nItems\tID\njunk\tbad",
            "ID\tX\ri2\tS12\nItems\tID\n1\tbad",
            "ID\tX\ni2\té\nItems\tID\n1\tbad",
        ] {
            assert_eq!(
                dir.import(db.0, data.as_bytes()),
                ERROR_FUNCTION_FAILED,
                "{data:?}"
            );
            assert_eq!(dir.export(db.0, "Items"), original);
        }
        let updated = b"ID\tX\ni2\tS20\nItems\tID\n-5\tnew";
        assert_eq!(dir.import(db.0, updated), ERROR_SUCCESS);
        assert_eq!(
            dir.export(db.0, "Items"),
            b"ID\tX\r\ni2\tS20\r\nItems\tID\r\n-5\tnew\r\n"
        );
        let mut budget = 1;
        assert_eq!(
            parse_archive("K\ni2\nT\tK\n1", &mut budget, &mut 1, |_, _, _| unreachable!()).unwrap_err(),
            ERROR_OUTOFMEMORY
        );
    }

    #[test]
    fn escaped_nulls_survive_commit_and_reopen_with_both_string_encodings() {
        let dir = TestDir::new();
        let path = format!("{}\\nulls.msi\0", dir.folder.trim_end_matches('\0'));
        let rows = b"ID\tText\r\ni2\tL0\r\n1252\tStrings\tID\r\n1\tCaf\xe9\x15B\x15\r\n2\t\x15\r\n";
        let summary = format!("{SUMMARY_HEADER}1\t1200\r\n2\tA\x15B\x15\r\n");
        unsafe {
            let mut handle = 0;
            assert_eq!(
                MsiOpenDatabaseA(path.as_ptr(), MSIDBOPEN_CREATE as LPCSTR, &mut handle),
                ERROR_SUCCESS
            );
            let open = Db(handle);
            assert_eq!(dir.import(open.0, rows), ERROR_SUCCESS);
            assert_eq!(dir.import(open.0, summary.as_bytes()), ERROR_SUCCESS);
            assert_eq!(MsiDatabaseCommit(open.0), ERROR_SUCCESS);
            drop(open);
            assert_eq!(
                MsiOpenDatabaseA(path.as_ptr(), null(), &mut handle),
                ERROR_SUCCESS
            );
            let saved = Db(handle);
            assert_eq!(dir.export(saved.0, "Strings"), rows);
            assert_eq!(dir.export(saved.0, SUMMARY), summary.as_bytes());
        }
    }

    #[test]
    fn stamped_codepage_control_characters_and_summary_metadata_persist() {
        let dir = TestDir::new();
        let db = Db::new(false);
        assert_eq!(dir.export(db.0, CODEPAGE), b"\r\n\r\n0\t_ForceCodepage\r\n");
        let localized =
            b"Key\tValue\r\ns32\tL0\r\n1252\tStrings\tKey\r\nA\tCaf\xe9\x10\x11\x19\x18\x1b\x15\r\n";
        assert_eq!(dir.import(db.0, localized), ERROR_SUCCESS);
        assert_eq!(dir.export(db.0, CODEPAGE), b"\r\n\r\n1252\t_ForceCodepage\r\n");
        assert_eq!(
            db.snapshot().tables["Strings"].rows[0][1],
            FieldVal::Str("Café\t\r\n\x0c\x08\0".into())
        );
        assert_eq!(dir.export(db.0, "Strings"), localized);
        assert_eq!(
            dir.import(db.0, b"Key\tValue\ns32\tL0\n65001\tStrings\tKey\nA\tZ"),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(dir.export(db.0, "Strings"), localized);
        assert_eq!(
            dir.import(db.0, b"\r\n\r\n850\t_ForceCodepage\r\n"),
            ERROR_SUCCESS
        );
        assert_eq!(
            dir.import(db.0, b"\r\n\r\n9999\t_ForceCodepage\r\n"),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(dir.export(db.0, CODEPAGE), b"\r\n\r\n850\t_ForceCodepage\r\n");
        let summary =
            format!("{SUMMARY_HEADER}1\t1252\r\n2\tTitle\r\n12\t2024/02/29 13:04:05\r\n14\t200\r\n19\t2\r\n");
        assert_eq!(dir.import(db.0, summary.as_bytes()), ERROR_SUCCESS);
        assert!(!db.snapshot().tables.contains_key(SUMMARY));
        let text = String::from_utf8(dir.export(db.0, SUMMARY)).unwrap();
        assert!(text.starts_with(&format!("{SUMMARY_HEADER}1\t1252\r\n2\tTitle\r\n12\t")));
        assert!(text.ends_with("\r\n14\t200\r\n19\t2\r\n"));
        let bad = format!("{SUMMARY_HEADER}2\tSpoiled\n12\t2023/02/29 13:04:05");
        assert_eq!(dir.import(db.0, bad.as_bytes()), ERROR_FUNCTION_FAILED);
        let reopened = MsiDatabase::deserialize(&db.snapshot().serialize(), None, true).unwrap();
        assert_eq!(reopened.codepage, 850);
        assert!(matches!(reopened.summary.get(&2), Some(SummaryProp::Str(s)) if s == "Title"));
        assert!(matches!(reopened.summary.get(&12), Some(SummaryProp::FileTime(ft)) if ft.to_u64() > 0));
        unsafe {
            let mut summary = 0;
            assert_eq!(
                MsiGetSummaryInformationW(db.0, null(), 0, &mut summary),
                ERROR_SUCCESS
            );
            let (mut kind, mut value) = (0, 0);
            assert_eq!(
                MsiSummaryInfoGetPropertyA(
                    summary,
                    1,
                    &mut kind,
                    &mut value,
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                ERROR_SUCCESS
            );
            assert_eq!((kind, value), (2, 1252));
            MsiCloseHandle(summary);
        }
    }

    #[test]
    fn object_streams_use_scoped_sidecars_and_survive_merge() {
        let dir = TestDir::new();
        let src = Db::new(false);
        let dst = Db::new(false);
        fs::create_dir(dir.root.join("input")).unwrap();
        fs::write(dir.root.join("input/source.ibd"), [0, 2, 0, 0xff, 4]).unwrap();
        let archive = b"Name\tData\ns72\tV0\nBinary\tName\nAlpha\tsource.ibd";
        assert_eq!(dir.import(src.0, archive), ERROR_SUCCESS);
        assert_eq!(unsafe { MsiDatabaseMergeA(dst.0, src.0, null()) }, ERROR_SUCCESS);
        let out = dir.export(dst.0, "Binary");
        assert_eq!(
            out,
            b"Name\tData\r\ns72\tV0\r\nBinary\tName\r\nAlpha\tAlpha.ibd\r\n"
        );
        assert_eq!(
            fs::read(dir.root.join("Binary/Alpha.ibd")).unwrap(),
            [0, 2, 0, 0xff, 4]
        );
        assert_eq!(dir.import(dst.0, &out), ERROR_SUCCESS);
        assert_eq!(
            dir.import(dst.0, b"Name\tData\ns72\tV0\nBinary\tName\nBeta\t..\\input.idt"),
            ERROR_FUNCTION_FAILED
        );
        unsafe {
            let (mut view, mut record) = (0, 0);
            assert_eq!(
                MsiDatabaseOpenViewA(dst.0, b"SELECT Data FROM Binary\0".as_ptr(), &mut view),
                ERROR_SUCCESS
            );
            assert_eq!(MsiViewExecute(view, 0), ERROR_SUCCESS);
            assert_eq!(MsiViewFetch(view, &mut record), ERROR_SUCCESS);
            let mut bytes = [0xcc; 7];
            let mut count = 7;
            assert_eq!(
                MsiRecordReadStream(record, 1, bytes.as_mut_ptr(), &mut count),
                ERROR_SUCCESS
            );
            assert_eq!(count, 5);
            assert_eq!(bytes, [0, 2, 0, 0xff, 4, 0xcc, 0xcc]);
            MsiCloseHandle(record);
            MsiCloseHandle(view);
        }
    }

    #[test]
    fn mapped_paths_fail_closed_for_traversal_links_and_redirected_mounts() {
        let dir = TestDir::new();
        let db = Db::new(false);
        assert_eq!(
            dir.import(
                db.0,
                b"Property\tValue\ns72\tl0\nProperty\tProperty\nSetting\tKeep"
            ),
            ERROR_SUCCESS
        );
        assert!(dir.export(db.0, "Property").ends_with(b"Setting\tKeep\r\n"));
        let keep = dir.root.join("keep.txt");
        fs::write(&keep, b"preserve").unwrap();
        std::os::unix::fs::symlink(&keep, dir.root.join("link.idt")).unwrap();
        std::os::unix::fs::symlink(dir.root.join("absent"), dir.root.join("dangling.idt")).unwrap();
        fs::hard_link(&keep, dir.root.join("alias.idt")).unwrap();
        let guest = dir.folder.trim_end_matches('\0');
        let host_alias = format!(r"{guest}\HostAlias");
        let _alias = path::tests::scoped_mount_for_test(&host_alias, std::path::Path::new("/"));
        assert!(matches!(
            ArchiveDir::open(&host_alias),
            Err(ERROR_FUNCTION_FAILED)
        ));
        let _redirect = path::tests::scoped_mount_for_test(&format!(r"{guest}\redirect.idt"), &keep);
        for leaf in [
            "..\\keep.txt",
            "M:\\other.idt",
            "a/b",
            "NUL.idt",
            "alias.idt",
            "redirect.idt",
            "link.idt",
            "dangling.idt",
        ] {
            let file = format!("{leaf}\0");
            let r = unsafe {
                MsiDatabaseExportA(db.0, b"Property\0".as_ptr(), dir.folder.as_ptr(), file.as_ptr())
            };
            assert_eq!(r, ERROR_FUNCTION_FAILED, "{leaf}");
        }
        assert_eq!(fs::read(&keep).unwrap(), b"preserve");
        assert!(!dir.root.join("absent").exists());
        std::os::unix::fs::symlink(&dir.root, dir.root.join("Binary")).unwrap();
        let data = b"Name\tData\ns72\tV0\nBinary\tName\nBad\tkeep.txt";
        assert_eq!(dir.import(db.0, data), ERROR_FUNCTION_FAILED);
        assert!(!db.snapshot().tables.contains_key("Binary"));
    }

    #[test]
    fn merge_preflights_schema_then_reports_only_conflicting_tables() {
        let dir = TestDir::new();
        let src = Db::new(false);
        let dst = Db::new(false);
        assert_eq!(
            dir.import(src.0, b"A\tB\ns12\tI4\nAdded\tA\nx\t42"),
            ERROR_SUCCESS
        );
        assert_eq!(
            dir.import(src.0, b"A\tB\ns12\tI4\nRows\tA\nx\t1\ny\t3\nz\t9"),
            ERROR_SUCCESS
        );
        assert_eq!(
            dir.import(dst.0, b"A\tB\ns12\tI2\nRows\tA\nx\t2\ny\t4"),
            ERROR_SUCCESS
        );
        let err = odd_wide("Conflicts");
        unsafe {
            let err = err.as_ptr().add(1).cast();
            assert_eq!(MsiDatabaseMergeW(dst.0, src.0, err), ERROR_DATATYPE_MISMATCH);
            message(2248, &[(4, 2)]);
            assert!(!dst.snapshot().tables.contains_key("Added"));
            assert!(!dst.snapshot().tables.contains_key("Conflicts"));
            assert_eq!(
                MsiDatabaseMergeA(dst.0, src.0, b"\0".as_ptr()),
                ERROR_INVALID_TABLE
            );
            for invalid in ["_Columns", "Bad/Name", "Conflicts\u{3800}"] {
                let name = to_wide_z(invalid);
                assert_eq!(
                    MsiDatabaseMergeW(dst.0, src.0, name.as_ptr()),
                    ERROR_INVALID_TABLE
                );
            }
            let mut view = 0;
            assert_eq!(
                MsiDatabaseOpenViewA(dst.0, b"DROP TABLE Rows\0".as_ptr(), &mut view),
                ERROR_SUCCESS
            );
            assert_eq!(MsiViewExecute(view, 0), ERROR_SUCCESS);
            MsiCloseHandle(view);
            assert_eq!(
                dir.import(dst.0, b"A\tB\ns12\tI4\nRows\tA\nx\t2\ny\t4"),
                ERROR_SUCCESS
            );
            assert_eq!(MsiDatabaseMergeW(dst.0, src.0, err), ERROR_FUNCTION_FAILED);
            message(2268, &[(3, 1)]);
        }
        assert_eq!(
            dir.export(dst.0, "Conflicts"),
            b"Table\tNumRowMergeConflicts\r\ns255\ti2\r\nConflicts\tTable\r\nRows\t2\r\n"
        );
        assert_eq!(
            dir.export(dst.0, "Added"),
            b"A\tB\r\ns12\tI4\r\nAdded\tA\r\nx\t42\r\n"
        );
        assert_eq!(
            dir.export(dst.0, "Rows"),
            b"A\tB\r\ns12\tI4\r\nRows\tA\r\nx\t2\r\ny\t4\r\n"
        );
        assert_eq!(src.snapshot().tables["Rows"].rows.len(), 3);
    }

    #[test]
    fn merge_skips_equal_keys_and_compares_the_entire_composite_key() {
        let dir = TestDir::new();
        let dst = Db::new(false);
        let src = Db::new(false);
        assert_eq!(
            dir.import(dst.0, b"A\tB\tC\ns8\ti2\tL0\nRows\tA\tB\none\t1\tsame"),
            ERROR_SUCCESS
        );
        assert_eq!(
            dir.import(
                src.0,
                b"A\tB\tC\nl12\ti2\tS10\nRows\tA\tB\none\t1\tsame\none\t2\tdifferent"
            ),
            ERROR_SUCCESS
        );
        unsafe {
            for _ in 0..2 {
                assert_eq!(MsiDatabaseMergeA(dst.0, src.0, null()), ERROR_SUCCESS);
            }
            assert_eq!(MsiDatabaseMergeW(dst.0, dst.0, null()), ERROR_FUNCTION_FAILED);
            message(2273, &[]);
        }
        let snapshot = dst.snapshot();
        let table = &snapshot.tables["Rows"];
        assert_eq!(table.columns[0].col_type, "s12");
        assert_eq!(table.columns[2].col_type, "L0");
        let rows = &table.rows;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1][2], FieldVal::Str("different".into()));
        // A neutral source can be merged into a localized database
        // (Wine tests/db.c test_dbmerge). Two different non-neutral
        // code pages are a conflict.
        assert_eq!(dir.import(dst.0, b"\n\n850\t_ForceCodepage\n"), ERROR_SUCCESS);
        assert_eq!(unsafe { MsiDatabaseMergeA(dst.0, src.0, null()) }, ERROR_SUCCESS);
        assert_eq!(dst.snapshot().codepage, 850);
        assert_eq!(dir.import(src.0, b"\n\n1252\t_ForceCodepage\n"), ERROR_SUCCESS);
        assert_eq!(
            unsafe { MsiDatabaseMergeA(dst.0, src.0, null()) },
            ERROR_FUNCTION_FAILED
        );
        message(2222, &[(3, 1252), (4, 850)]);
    }

    #[test]
    fn invalid_handles_missing_parameters_and_read_only_targets() {
        let db = Db::new(false);
        let readonly = Db::new(true);
        unsafe {
            let record = MsiCreateRecord(1);
            assert_eq!(MsiDatabaseImportW(record, null(), null()), ERROR_INVALID_HANDLE);
            assert_eq!(
                MsiDatabaseExportA(0, null(), null(), null()),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(MsiDatabaseMergeA(db.0, record, null()), ERROR_INVALID_HANDLE);
            assert_eq!(MsiDatabaseMergeW(0, db.0, null()), ERROR_INVALID_HANDLE);
            assert_eq!(
                MsiDatabaseImportA(db.0, FOLDER_A.as_ptr(), null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDatabaseExportW(db.0, null(), null(), null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDatabaseImportA(readonly.0, FOLDER_A.as_ptr(), b"input.idt\0".as_ptr()),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(MsiDatabaseMergeA(readonly.0, db.0, null()), ERROR_ACCESS_DENIED);
            message(2272, &[]);
            MsiCloseHandle(record);
        }
    }
}
