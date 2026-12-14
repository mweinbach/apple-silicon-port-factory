//! Deterministic local database and backup serialization backed by the guest VFS.
//!
//! Files are stored strictly inside configured guest mounts via `crate::path::to_host`,
//! honoring host-write and keystore protection rules. The wire format is an internal
//! page-aligned representation (`ESE0` / `ESB0`) rather than Windows binary EDB/JTX files.

use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

pub(super) const JET_errNoBackupDirectory: i32 = -503;
pub(super) const JET_errBackupDirectoryNotEmpty: i32 = -504;
pub(super) const JET_errMakeBackupDirectoryFail: i32 = -525;
pub(super) const JET_errInvalidBackup: i32 = -526;
pub(super) const JET_errBadBackupDatabaseSize: i32 = -561;
pub(super) const JET_errFileAccessDenied: i32 = -1032;
pub(super) const JET_errInvalidFilename: i32 = -1044;
pub(super) const JET_errInvalidPath: i32 = -1217;

const DB_MAGIC: &[u8; 4] = b"ESE0";
const MANIFEST_MAGIC: &[u8; 4] = b"ESB0";
const FORMAT_VERSION: u32 = 1;
const MAX_ITEMS: usize = 1 << 20;
const MAX_BLOB: usize = 64 << 20;

fn fnv1a32(data: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in data {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, data: &[u8]) {
        self.u32(data.len() as u32);
        self.buf.extend_from_slice(data);
    }
    fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], i32> {
        let end = self.pos.checked_add(n).ok_or(JET_errInvalidBackup)?;
        if end > self.data.len() {
            return Err(JET_errInvalidBackup);
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8, i32> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, i32> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, i32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, i32> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn bytes(&mut self) -> Result<Vec<u8>, i32> {
        let len = self.u32()? as usize;
        if len > MAX_BLOB {
            return Err(JET_errInvalidBackup);
        }
        Ok(self.take(len)?.to_vec())
    }
    fn str(&mut self) -> Result<String, i32> {
        let raw = self.bytes()?;
        String::from_utf8(raw).map_err(|_| JET_errInvalidBackup)
    }
}

pub(super) fn encode_database(db: &JetDatabase) -> Vec<u8> {
    let mut w = Writer::new();
    w.buf.extend_from_slice(DB_MAGIC);
    w.u32(FORMAT_VERSION);
    w.u32(0); // placeholder for payload_len
    w.u32(db.space.page_size);
    w.u32(db.space.max);
    w.u32(db.space.reserved());
    let mut tables: Vec<_> = db.tables.values().collect();
    tables.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    w.u32(tables.len() as u32);
    for table in tables {
        w.str(&table.name);
        w.u32(table.next_col_id);
        w.u32(table.next_row_id);
        w.u64(table.auto_increment.load(Ordering::Relaxed));
        w.u32(table.next_index);
        w.u32(table.columns.len() as u32);
        for col in &table.columns {
            w.str(&col.name);
            w.u32(col.def.cbStruct);
            w.u32(col.def.columnid);
            w.u32(col.def.coltyp);
            w.u16(col.def.wCountry);
            w.u16(col.def.langid);
            w.u16(col.def.cp);
            w.u16(col.def.wCollate);
            w.u32(col.def.cbMax);
            w.u32(col.def.grbit);
            match &col.default_val {
                Some(v) => {
                    w.u8(1);
                    w.bytes(v);
                }
                None => w.u8(0),
            }
        }
        w.u32(table.indexes.len() as u32);
        for idx in &table.indexes {
            w.u32(idx.id);
            w.str(&idx.name);
            w.u32(idx.flags);
            w.u32(idx.density);
            w.u16(idx.max);
            w.u16(idx.max_segment);
            w.u32(idx.locale);
            w.u32(idx.parts.len() as u32);
            for part in &idx.parts {
                w.u32(part.id);
                w.u8(u8::from(part.descending));
            }
        }
        w.u32(table.records.len() as u32);
        for (&row_id, row) in &table.records {
            w.u32(row_id);
            w.u32(row.len() as u32);
            for (&col_id, values) in row {
                w.u32(col_id);
                w.u32(values.len() as u32);
                for val in values {
                    w.bytes(val);
                }
            }
        }
    }
    let payload_len = w.buf.len() as u32;
    w.buf[8..12].copy_from_slice(&payload_len.to_le_bytes());
    let csum = fnv1a32(&w.buf);
    w.u32(csum);
    let align = (db.space.page_size as usize).max(4096);
    let rem = w.buf.len() % align;
    if rem != 0 {
        w.buf.resize(w.buf.len() + (align - rem), 0);
    }
    w.buf
}

pub(super) fn decode_database(
    bytes: &[u8],
    path: String,
    next_identity: &mut usize,
) -> Result<JetDatabase, i32> {
    if bytes.len() < 16 {
        return Err(JET_errBadBackupDatabaseSize);
    }
    if &bytes[0..4] != DB_MAGIC {
        return Err(JET_errInvalidBackup);
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if version != FORMAT_VERSION {
        return Err(JET_errInvalidBackup);
    }
    let payload_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    if payload_len < 24 || payload_len.checked_add(4).is_none_or(|end| end > bytes.len()) {
        return Err(JET_errBadBackupDatabaseSize);
    }
    let stored = u32::from_le_bytes(bytes[payload_len..payload_len + 4].try_into().unwrap());
    if fnv1a32(&bytes[..payload_len]) != stored {
        return Err(JET_errInvalidBackup);
    }
    let mut r = Reader::new(&bytes[12..payload_len]);
    let page_size = r.u32()?;
    let max_pages = r.u32()?;
    let reserved_pages = r.u32()?;
    let space = database::Space::from_saved(page_size, max_pages, reserved_pages)?;
    let table_count = r.u32()? as usize;
    if table_count > MAX_ITEMS {
        return Err(JET_errInvalidBackup);
    }
    let mut tables = HashMap::with_capacity(table_count);
    for _ in 0..table_count {
        let name = r.str()?;
        let next_col_id = r.u32()?;
        let next_row_id = r.u32()?;
        let auto_inc = r.u64()?;
        let next_index = r.u32()?;
        let col_count = r.u32()? as usize;
        if col_count > MAX_ITEMS {
            return Err(JET_errInvalidBackup);
        }
        let mut columns = Vec::with_capacity(col_count);
        for _ in 0..col_count {
            let cname = r.str()?;
            let def = JET_COLUMNDEF {
                cbStruct: r.u32()?,
                columnid: r.u32()?,
                coltyp: r.u32()?,
                wCountry: r.u16()?,
                langid: r.u16()?,
                cp: r.u16()?,
                wCollate: r.u16()?,
                cbMax: r.u32()?,
                grbit: r.u32()?,
            };
            let has_default = r.u8()?;
            let default_val = match has_default {
                0 => None,
                1 => Some(r.bytes()?),
                _ => return Err(JET_errInvalidBackup),
            };
            columns.push(JetColumn {
                name: cname,
                def,
                default_val,
            });
        }
        let idx_count = r.u32()? as usize;
        if idx_count > MAX_ITEMS {
            return Err(JET_errInvalidBackup);
        }
        let mut indexes = Vec::with_capacity(idx_count);
        for _ in 0..idx_count {
            let id = r.u32()?;
            let iname = r.str()?;
            let flags = r.u32()?;
            let density = r.u32()?;
            let max = r.u16()?;
            let max_segment = r.u16()?;
            let locale = r.u32()?;
            let part_count = r.u32()? as usize;
            if part_count > 64 {
                return Err(JET_errInvalidBackup);
            }
            let mut parts = Vec::with_capacity(part_count);
            for _ in 0..part_count {
                let pid = r.u32()?;
                let desc = r.u8()? != 0;
                parts.push(index::Part {
                    id: pid,
                    descending: desc,
                });
            }
            indexes.push(index::Index {
                id,
                name: iname,
                parts,
                flags,
                density,
                max,
                max_segment,
                locale,
                stats_pages: 0,
            });
        }
        let rec_count = r.u32()? as usize;
        if rec_count > MAX_ITEMS {
            return Err(JET_errInvalidBackup);
        }
        let mut records = BTreeMap::new();
        for _ in 0..rec_count {
            let row_id = r.u32()?;
            let field_count = r.u32()? as usize;
            if field_count > MAX_ITEMS {
                return Err(JET_errInvalidBackup);
            }
            let mut row = BTreeMap::new();
            for _ in 0..field_count {
                let col_id = r.u32()?;
                let val_count = r.u32()? as usize;
                if val_count > MAX_ITEMS {
                    return Err(JET_errInvalidBackup);
                }
                let mut vals = Vec::with_capacity(val_count);
                for _ in 0..val_count {
                    vals.push(r.bytes()?);
                }
                row.insert(col_id, vals);
            }
            records.insert(row_id, row);
        }
        let identity = *next_identity;
        *next_identity = next_identity.wrapping_add(1).max(1);
        let key = name.to_ascii_lowercase();
        tables.insert(
            key,
            JetTable {
                name,
                next_col_id,
                columns,
                identity,
                records,
                next_row_id,
                auto_increment: Arc::new(AtomicU64::new(auto_inc)),
                next_index,
                indexes,
                stats_pages: 0,
                revision: 0,
            },
        );
    }
    Ok(JetDatabase {
        path,
        attached: false,
        read_only: false,
        space,
        tables,
    })
}

#[derive(Clone)]
pub(super) struct BackupManifest {
    pub(super) gen_low: u32,
    pub(super) gen_high: u32,
    pub(super) base_name: [u8; 3],
    pub(super) signature: [u8; 28],
    pub(super) databases: Vec<(String, String)>, // (original_win_path, rel_backup_filename)
}

pub(super) fn encode_manifest(m: &BackupManifest) -> Vec<u8> {
    let mut w = Writer::new();
    w.buf.extend_from_slice(MANIFEST_MAGIC);
    w.u32(FORMAT_VERSION);
    w.u32(m.gen_low);
    w.u32(m.gen_high);
    w.buf.extend_from_slice(&m.base_name);
    w.u8(0);
    w.buf.extend_from_slice(&m.signature);
    w.u32(m.databases.len() as u32);
    for (orig, rel) in &m.databases {
        w.str(orig);
        w.str(rel);
    }
    let csum = fnv1a32(&w.buf);
    w.u32(csum);
    w.buf
}

pub(super) fn decode_manifest(bytes: &[u8]) -> Result<BackupManifest, i32> {
    if bytes.len() < 48 || &bytes[0..4] != MANIFEST_MAGIC {
        return Err(JET_errInvalidBackup);
    }
    let body_len = bytes.len() - 4;
    let stored = u32::from_le_bytes(bytes[body_len..].try_into().unwrap());
    if fnv1a32(&bytes[..body_len]) != stored {
        return Err(JET_errInvalidBackup);
    }
    let mut r = Reader::new(&bytes[4..body_len]);
    if r.u32()? != FORMAT_VERSION {
        return Err(JET_errInvalidBackup);
    }
    let gen_low = r.u32()?;
    let gen_high = r.u32()?;
    let base_raw = r.take(4)?;
    let mut base_name = [0u8; 3];
    base_name.copy_from_slice(&base_raw[..3]);
    let sig_raw = r.take(28)?;
    let mut signature = [0u8; 28];
    signature.copy_from_slice(sig_raw);
    let count = r.u32()? as usize;
    if count > MAX_ITEMS {
        return Err(JET_errInvalidBackup);
    }
    let mut databases = Vec::with_capacity(count);
    for _ in 0..count {
        let orig = r.str()?;
        let rel = r.str()?;
        databases.push((orig, rel));
    }
    Ok(BackupManifest {
        gen_low,
        gen_high,
        base_name,
        signature,
        databases,
    })
}

pub(super) fn resolve_guest_path(win_path: &str) -> Result<PathBuf, i32> {
    if win_path.is_empty() {
        return Err(JET_errInvalidPath);
    }
    crate::path::to_host(win_path).ok_or(JET_errInvalidFilename)
}

pub(super) fn write_guest_file(host_path: &Path, bytes: &[u8]) -> Result<(), i32> {
    if crate::path::is_protected_host_write(host_path) {
        return Err(JET_errFileAccessDenied);
    }
    if let Some(parent) = host_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            if crate::path::is_protected_host_write(parent) {
                return Err(JET_errFileAccessDenied);
            }
            std::fs::create_dir_all(parent).map_err(|_| JET_errFileAccessDenied)?;
        }
    }
    std::fs::write(host_path, bytes).map_err(|_| JET_errFileAccessDenied)
}

pub(super) fn read_guest_file(host_path: &Path) -> Result<Vec<u8>, i32> {
    std::fs::read(host_path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => JET_errFileNotFound,
        std::io::ErrorKind::PermissionDenied => JET_errFileAccessDenied,
        _ => JET_errInvalidBackup,
    })
}

pub(super) fn ensure_backup_dir(host_dir: &Path, create_if_missing: bool) -> Result<(), i32> {
    if crate::path::is_protected_host_write(host_dir) {
        return Err(JET_errFileAccessDenied);
    }
    if host_dir.is_dir() {
        return Ok(());
    }
    if host_dir.exists() {
        return Err(JET_errInvalidPath);
    }
    if create_if_missing {
        std::fs::create_dir_all(host_dir).map_err(|_| JET_errMakeBackupDirectoryFail)
    } else {
        Err(JET_errNoBackupDirectory)
    }
}

pub(super) fn dir_is_empty(host_dir: &Path) -> Result<bool, i32> {
    let mut rd = std::fs::read_dir(host_dir).map_err(|_| JET_errFileAccessDenied)?;
    Ok(rd.next().is_none())
}

pub(super) fn is_safe_rel_filename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
}

pub(super) fn win_basename(win_path: &str) -> String {
    win_path
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("database.edb")
        .to_string()
}

pub(super) fn join_win_path(dir: &str, file: &str) -> String {
    let trimmed = dir.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        file.to_string()
    } else {
        format!("{trimmed}\\{file}")
    }
}

/// Best-effort VFS load used by `JetAttachDatabase*` when a database is not yet
/// in the instance's in-memory catalog (for example after `JetRestore*`,
/// `JetExternalRestore*`, or `JetCompact*` in another instance).
pub(super) fn try_load_from_vfs(
    win_path: &str,
    next_identity: &mut usize,
) -> Option<Result<JetDatabase, i32>> {
    let host = crate::path::to_host(win_path)?;
    if !host.is_file() {
        return None;
    }
    let bytes = match read_guest_file(&host) {
        Ok(b) => b,
        Err(e) => return Some(Err(e)),
    };
    Some(decode_database(&bytes, win_path.to_string(), next_identity))
}

/// Persist an existing database snapshot into the guest VFS if its path maps
/// into an active guest mount. Unmounted synthetic names stay memory-only.
pub(super) fn try_sync_to_vfs(db: &JetDatabase) -> Result<bool, i32> {
    let Some(host) = crate::path::to_host(&db.path) else {
        return Ok(false);
    };
    let bytes = encode_database(db);
    write_guest_file(&host, &bytes)?;
    Ok(true)
}
