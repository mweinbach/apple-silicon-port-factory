//! Minimal zero-dependency MS-CFB (OLE Compound Binary File Format, v3 and v4)
//! reader and writer for Windows Installer (`.msi`/`.msp`/`.mst`) compound files.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const MAXREGSECT: u32 = 0xFFFF_FFFA;
const DIFSECT: u32 = 0xFFFF_FFFC;
const FATSECT: u32 = 0xFFFF_FFFD;
const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
const FREESECT: u32 = 0xFFFF_FFFF;
const NOSTREAM: u32 = 0xFFFF_FFFF;

const HEADER_DIFAT_ENTRIES: usize = 109;
const DIR_ENTRY_SIZE: usize = 128;
const MINI_SECTOR_SIZE: usize = 64;
const MINI_SECTOR_SHIFT: u16 = 6;
const MINI_STREAM_CUTOFF: u64 = 4096;
const ROOT_DIR_NAME: &str = "Root Entry";
const FILETIME_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;

const OBJ_UNKNOWN: u8 = 0;
const OBJ_STORAGE: u8 = 1;
const OBJ_STREAM: u8 = 2;
const OBJ_ROOT: u8 = 5;

const COLOR_RED: u8 = 0;
const COLOR_BLACK: u8 = 1;

const MAX_TREE_DEPTH: usize = 4096;

/// MS-CFB container format major version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Version {
    /// Version 3 (512-byte sectors, 32-bit stream sizes).
    V3,
    /// Version 4 (4096-byte sectors, 64-bit stream sizes).
    V4,
}

impl Version {
    const fn major(self) -> u16 {
        match self {
            Self::V3 => 3,
            Self::V4 => 4,
        }
    }

    const fn sector_shift(self) -> u16 {
        match self {
            Self::V3 => 9,
            Self::V4 => 12,
        }
    }

    const fn sector_size(self) -> usize {
        1usize << self.sector_shift()
    }
}

/// 128-bit Windows CLSID/UUID stored in MS-CFB mixed-endian (little-endian fields) layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Uuid([u8; 16]);

/// Error returned when parsing a [`Uuid`] string fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseUuidError;

impl fmt::Display for ParseUuidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid UUID string")
    }
}

impl std::error::Error for ParseUuidError {}

impl Uuid {
    /// The all-zero UUID.
    pub const fn nil() -> Self {
        Self([0; 16])
    }

    /// Construct from Windows mixed-endian bytes (as stored in MS-CFB directory entries).
    pub const fn from_bytes_le(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Return the Windows mixed-endian bytes (as stored in MS-CFB directory entries).
    pub const fn to_bytes_le(self) -> [u8; 16] {
        self.0
    }
}

impl FromStr for Uuid {
    type Err = ParseUuidError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
            .unwrap_or(s);
        let b = trimmed.as_bytes();
        let mut hex = [0u8; 32];
        match b.len() {
            32 => hex.copy_from_slice(b),
            36 => {
                if b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
                    return Err(ParseUuidError);
                }
                hex[0..8].copy_from_slice(&b[0..8]);
                hex[8..12].copy_from_slice(&b[9..13]);
                hex[12..16].copy_from_slice(&b[14..18]);
                hex[16..20].copy_from_slice(&b[19..23]);
                hex[20..32].copy_from_slice(&b[24..36]);
            }
            _ => return Err(ParseUuidError),
        }
        let nibble = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        };
        let mut be = [0u8; 16];
        for i in 0..16 {
            let hi = nibble(hex[i * 2]).ok_or(ParseUuidError)?;
            let lo = nibble(hex[i * 2 + 1]).ok_or(ParseUuidError)?;
            be[i] = (hi << 4) | lo;
        }
        Ok(Self([
            be[3], be[2], be[1], be[0], be[5], be[4], be[7], be[6], be[8], be[9], be[10], be[11],
            be[12], be[13], be[14], be[15],
        ]))
    }
}

fn invalid_data(msg: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, msg)
}

fn invalid_input(msg: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, msg)
}

fn rd_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn rd_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

fn wr_u16(b: &mut [u8], off: usize, v: u16) {
    b[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn wr_u32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn wr_u64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn filetime_to_system_time(ticks: u64) -> SystemTime {
    if ticks >= FILETIME_UNIX_EPOCH_TICKS {
        let delta = ticks - FILETIME_UNIX_EPOCH_TICKS;
        UNIX_EPOCH
            .checked_add(Duration::new(
                delta / 10_000_000,
                ((delta % 10_000_000) * 100) as u32,
            ))
            .unwrap_or(UNIX_EPOCH)
    } else {
        let delta = FILETIME_UNIX_EPOCH_TICKS - ticks;
        UNIX_EPOCH
            .checked_sub(Duration::new(
                delta / 10_000_000,
                ((delta % 10_000_000) * 100) as u32,
            ))
            .unwrap_or(UNIX_EPOCH)
    }
}

/// MS-CFB §2.6.4 simple 1-to-1 uppercase conversion on BMP UTF-16 code units.
fn cfb_upper_u16(u: u16) -> u16 {
    if (b'a' as u16..=b'z' as u16).contains(&u) {
        return u - 32;
    }
    if u < 0x80 {
        return u;
    }
    let Some(ch) = char::from_u32(u32::from(u)) else {
        return u;
    };
    let mut it = ch.to_uppercase();
    match (it.next(), it.next()) {
        (Some(up), None) if (up as u32) <= 0xFFFF => up as u16,
        _ => u,
    }
}

/// MS-CFB §2.6.4 directory entry ordering: shorter UTF-16 length first, then
/// lexicographical by simple-uppercased UTF-16 code unit.
fn cmp_name(a: &str, b: &str) -> Ordering {
    let alen = a.encode_utf16().count();
    let blen = b.encode_utf16().count();
    alen.cmp(&blen).then_with(|| {
        a.encode_utf16()
            .map(cfb_upper_u16)
            .cmp(b.encode_utf16().map(cfb_upper_u16))
    })
}

fn validate_entry_name(name: &str) -> io::Result<()> {
    let len = name.encode_utf16().count();
    if len == 0 || len > 31 {
        return Err(invalid_input("CFB entry name must be 1..=31 UTF-16 code units"));
    }
    if name.contains(['/', '\\', ':', '!', '\0']) {
        return Err(invalid_input("CFB entry name contains a forbidden character"));
    }
    Ok(())
}

fn split_path(path: &Path) -> io::Result<Vec<&str>> {
    let s = path
        .to_str()
        .ok_or_else(|| invalid_input("CFB path must be valid UTF-8"))?;
    let mut parts = Vec::new();
    for part in s.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(invalid_input("CFB path must not contain '..'"));
        }
        validate_entry_name(part)?;
        parts.push(part);
    }
    Ok(parts)
}

fn join_entry_path(parent: &Path, name: &str) -> PathBuf {
    let mut s = parent.to_string_lossy().into_owned();
    if !s.ends_with('/') {
        s.push('/');
    }
    s.push_str(name);
    PathBuf::from(s)
}

fn decode_dir_name(raw: &[u8]) -> io::Result<String> {
    let byte_len = usize::from(rd_u16(raw, 64));
    if !(4..=64).contains(&byte_len) || byte_len % 2 != 0 {
        return Err(invalid_data("invalid CFB directory entry name length"));
    }
    let count = byte_len / 2;
    let mut units = Vec::with_capacity(count - 1);
    for i in 0..count - 1 {
        let u = rd_u16(raw, i * 2);
        if u == 0 {
            return Err(invalid_data("interior NUL in CFB directory entry name"));
        }
        units.push(u);
    }
    if rd_u16(raw, (count - 1) * 2) != 0 {
        return Err(invalid_data("missing NUL terminator in CFB directory entry name"));
    }
    String::from_utf16(&units).map_err(|_| invalid_data("invalid UTF-16 in CFB directory entry name"))
}

fn read_sector<F: Read + Seek>(inner: &mut F, sector_size: usize, sector: u32) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; sector_size];
    read_sector_into(inner, sector_size, sector, &mut buf)?;
    Ok(buf)
}

fn read_sector_into<F: Read + Seek>(
    inner: &mut F,
    sector_size: usize,
    sector: u32,
    buf: &mut [u8],
) -> io::Result<()> {
    let off = (u64::from(sector) + 1)
        .checked_mul(sector_size as u64)
        .ok_or_else(|| invalid_data("sector offset overflow"))?;
    inner.seek(SeekFrom::Start(off))?;
    inner.read_exact(buf)
}

fn follow_chain(
    table: &[u32],
    start: u32,
    max_id: usize,
    global_used: &mut [bool],
    strict: bool,
    expected_len: Option<usize>,
) -> io::Result<Vec<u32>> {
    if let Some(need) = expected_len {
        if need > max_id {
            return Err(invalid_data("CFB stream exceeds container size"));
        }
    }
    let mut chain = Vec::new();
    let mut local_seen = if strict { None } else { Some(HashSet::new()) };
    let mut cur = start;
    while cur != ENDOFCHAIN {
        if cur > MAXREGSECT {
            return Err(invalid_data("invalid sector marker in CFB chain"));
        }
        let idx = cur as usize;
        if idx >= max_id || idx >= table.len() {
            return Err(invalid_data("out-of-range sector in CFB chain"));
        }
        if strict {
            if global_used[idx] {
                return Err(invalid_data("overlapping or cyclic sector in CFB chain"));
            }
            global_used[idx] = true;
        } else if !local_seen.as_mut().unwrap().insert(cur) {
            return Err(invalid_data("cyclic sector in CFB chain"));
        }
        chain.push(cur);
        if chain.len() > max_id {
            return Err(invalid_data("CFB chain length exceeds sector count"));
        }
        cur = table[idx];
    }
    if let Some(need) = expected_len {
        if strict {
            if chain.len() != need {
                return Err(invalid_data("CFB stream chain length mismatch"));
            }
        } else if chain.len() < need {
            return Err(invalid_data("truncated CFB stream chain"));
        }
    }
    Ok(chain)
}

fn read_fat_chain_bytes<F: Read + Seek>(
    inner: &mut F,
    sector_size: usize,
    sectors: &[u32],
) -> io::Result<Vec<u8>> {
    let total = sectors
        .len()
        .checked_mul(sector_size)
        .ok_or_else(|| invalid_data("chain byte length overflow"))?;
    let mut out = vec![0u8; total];
    for (i, &sect) in sectors.iter().enumerate() {
        read_sector_into(inner, sector_size, sect, &mut out[i * sector_size..(i + 1) * sector_size])?;
    }
    Ok(out)
}

#[derive(Clone, Debug)]
struct RawEntry {
    name: String,
    obj_type: u8,
    color: u8,
    left: u32,
    right: u32,
    child: u32,
    clsid: Uuid,
    state_bits: u32,
    created: u64,
    modified: u64,
    start_sector: u32,
    size: u64,
}

fn parse_raw_entry(raw: &[u8], version: Version) -> io::Result<RawEntry> {
    let obj_type = raw[66];
    let color = raw[67];
    let left = rd_u32(raw, 68);
    let right = rd_u32(raw, 72);
    let child = rd_u32(raw, 76);
    let clsid = Uuid::from_bytes_le(raw[80..96].try_into().unwrap());
    let state_bits = rd_u32(raw, 96);
    let created = rd_u64(raw, 100);
    let modified = rd_u64(raw, 108);
    let start_sector = rd_u32(raw, 116);
    let size = match version {
        Version::V3 => u64::from(rd_u32(raw, 120)),
        Version::V4 => rd_u64(raw, 120),
    };
    let name = if obj_type == OBJ_UNKNOWN {
        String::new()
    } else {
        decode_dir_name(raw)?
    };
    Ok(RawEntry {
        name,
        obj_type,
        color,
        left,
        right,
        child,
        clsid,
        state_bits,
        created,
        modified,
        start_sector,
        size,
    })
}

/// Metadata for a single entry (root, storage, or stream) in a [`CompoundFile`].
#[derive(Clone, Debug)]
pub struct Entry {
    name: String,
    path: PathBuf,
    obj_type: u8,
    len: u64,
    clsid: Uuid,
    state_bits: u32,
    created: u64,
    modified: u64,
}

impl Entry {
    /// Entry's base name within its parent storage.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Absolute path of the entry inside the compound file (rooted at `/`).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether this entry is the root storage.
    pub fn is_root(&self) -> bool {
        self.obj_type == OBJ_ROOT
    }

    /// Whether this entry is a stream.
    pub fn is_stream(&self) -> bool {
        self.obj_type == OBJ_STREAM
    }

    /// Whether this entry is a storage (including the root storage).
    pub fn is_storage(&self) -> bool {
        matches!(self.obj_type, OBJ_ROOT | OBJ_STORAGE)
    }

    /// Byte length of the stream (or 0 for storages).
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the entry has zero byte length.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Storage CLSID (nil for streams).
    pub fn clsid(&self) -> &Uuid {
        &self.clsid
    }

    /// Directory entry `dwStateBits` field.
    pub fn state_bits(&self) -> u32 {
        self.state_bits
    }

    /// Creation timestamp converted from Windows FILETIME.
    pub fn created(&self) -> SystemTime {
        filetime_to_system_time(self.created)
    }

    /// Modification timestamp converted from Windows FILETIME.
    pub fn modified(&self) -> SystemTime {
        filetime_to_system_time(self.modified)
    }
}

enum NodeKind {
    Storage { children: Vec<usize> },
    Stream { data: StreamData },
}

enum StreamData {
    Disk { start_sector: u32, len: u64 },
    Owned(Vec<u8>),
}

impl StreamData {
    fn len(&self) -> u64 {
        match self {
            Self::Disk { len, .. } => *len,
            Self::Owned(buf) => buf.len() as u64,
        }
    }
}

struct Node {
    name: String,
    obj_type: u8,
    clsid: Uuid,
    state_bits: u32,
    created: u64,
    modified: u64,
    kind: NodeKind,
}

impl Node {
    fn to_entry(&self, path: PathBuf) -> Entry {
        let len = match &self.kind {
            NodeKind::Storage { .. } => 0,
            NodeKind::Stream { data } => data.len(),
        };
        Entry {
            name: self.name.clone(),
            path,
            obj_type: self.obj_type,
            len,
            clsid: self.clsid,
            state_bits: self.state_bits,
            created: self.created,
            modified: self.modified,
        }
    }
}

/// An open MS-CFB compound file backed by `F`.
pub struct CompoundFile<F> {
    inner: F,
    version: Version,
    entries: Vec<Option<Node>>,
    fat: Vec<u32>,
    mini_fat: Vec<u32>,
    mini_stream_sectors: Vec<u32>,
    num_sectors: usize,
    num_mini_sectors: usize,
    min_sectors: usize,
    dirty: bool,
}

struct ParseCtx<'a> {
    raw: &'a [RawEntry],
    fat: &'a [u32],
    mini_fat: &'a [u32],
    num_sectors: usize,
    num_mini_sectors: usize,
    sector_size: usize,
    strict: bool,
    visited: Vec<bool>,
    used_sectors: Vec<bool>,
    used_mini: Vec<bool>,
    nodes: Vec<Option<Node>>,
}

impl ParseCtx<'_> {
    fn walk_siblings(
        &mut self,
        id: u32,
        parent_red: bool,
        depth: usize,
        prev_name: &mut Option<String>,
        out: &mut Vec<usize>,
    ) -> io::Result<()> {
        if id == NOSTREAM {
            return Ok(());
        }
        if depth >= MAX_TREE_DEPTH {
            return Err(invalid_data("CFB directory tree exceeds depth limit"));
        }
        let idx = id as usize;
        if idx >= self.raw.len() || self.visited[idx] {
            return Err(invalid_data("invalid or cyclic CFB directory sibling link"));
        }
        self.visited[idx] = true;
        let r = &self.raw[idx];
        if !matches!(r.obj_type, OBJ_STORAGE | OBJ_STREAM) {
            return Err(invalid_data("unexpected CFB directory entry object type"));
        }
        if self.strict {
            if !matches!(r.color, COLOR_RED | COLOR_BLACK) {
                return Err(invalid_data("invalid CFB directory entry color"));
            }
            if parent_red && r.color == COLOR_RED {
                return Err(invalid_data("adjacent red nodes in CFB directory tree"));
            }
            validate_entry_name(&r.name).map_err(|_| invalid_data("invalid CFB entry name"))?;
        } else if r.name.is_empty() || r.name.encode_utf16().count() > 31 {
            return Err(invalid_data("invalid CFB entry name length"));
        }
        let left = r.left;
        let right = r.right;
        let is_red = r.color == COLOR_RED;
        let name = r.name.clone();

        self.walk_siblings(left, is_red, depth + 1, prev_name, out)?;
        if self.strict {
            if let Some(prev) = prev_name.as_deref() {
                if cmp_name(prev, &name) != Ordering::Less {
                    return Err(invalid_data("CFB directory tree is not strictly ordered"));
                }
            }
            *prev_name = Some(name);
        }
        out.push(idx);
        // Real-world writers (including upstream cfb after remove_stream) do not
        // always rebalance black-height, so strict mode verifies BST ordering,
        // color validity, and no adjacent red nodes rather than black-height equality.
        self.walk_siblings(right, is_red, depth + 1, prev_name, out)
    }

    fn build_storage(&mut self, child_root: u32, storage_depth: usize) -> io::Result<Vec<usize>> {
        if storage_depth >= MAX_TREE_DEPTH {
            return Err(invalid_data("CFB storage nesting exceeds depth limit"));
        }
        let mut children = Vec::new();
        let mut prev_name = None;
        self.walk_siblings(child_root, false, 0, &mut prev_name, &mut children)?;
        if !self.strict {
            children.sort_by(|&a, &b| cmp_name(&self.raw[a].name, &self.raw[b].name));
            for pair in children.windows(2) {
                if cmp_name(&self.raw[pair[0]].name, &self.raw[pair[1]].name) == Ordering::Equal {
                    return Err(invalid_data("duplicate CFB sibling name"));
                }
            }
        }
        for &idx in &children {
            let r = self.raw[idx].clone();
            let kind = match r.obj_type {
                OBJ_STORAGE => {
                    if self.strict && (r.size != 0 || r.start_sector != 0) {
                        return Err(invalid_data("non-zero stream metadata on CFB storage"));
                    }
                    let sub = self.build_storage(r.child, storage_depth + 1)?;
                    NodeKind::Storage { children: sub }
                }
                OBJ_STREAM => {
                    if self.strict
                        && (r.child != NOSTREAM
                            || r.clsid != Uuid::nil()
                            || r.created != 0
                            || r.modified != 0)
                    {
                        return Err(invalid_data("invalid child, CLSID, or timestamp on CFB stream"));
                    }
                    if r.size == 0 {
                        if r.start_sector != ENDOFCHAIN && (self.strict || r.start_sector != FREESECT) {
                            // Some legacy writers write 0 for empty streams in non-strict mode.
                            if self.strict || r.start_sector != 0 {
                                return Err(invalid_data("invalid start sector for empty CFB stream"));
                            }
                        }
                    } else if r.size < MINI_STREAM_CUTOFF {
                        let need = (r.size as usize).div_ceil(MINI_SECTOR_SIZE);
                        let _ = follow_chain(
                            self.mini_fat,
                            r.start_sector,
                            self.num_mini_sectors,
                            &mut self.used_mini,
                            self.strict,
                            Some(need),
                        )?;
                    } else {
                        let need = usize::try_from(r.size)
                            .map_err(|_| invalid_data("CFB stream size overflow"))?
                            .div_ceil(self.sector_size);
                        let _ = follow_chain(
                            self.fat,
                            r.start_sector,
                            self.num_sectors,
                            &mut self.used_sectors,
                            self.strict,
                            Some(need),
                        )?;
                    }
                    NodeKind::Stream {
                        data: StreamData::Disk {
                            start_sector: r.start_sector,
                            len: r.size,
                        },
                    }
                }
                _ => unreachable!(),
            };
            self.nodes[idx] = Some(Node {
                name: r.name,
                obj_type: r.obj_type,
                clsid: r.clsid,
                state_bits: r.state_bits,
                created: r.created,
                modified: r.modified,
                kind,
            });
        }
        Ok(children)
    }
}

impl<F: Read + Seek> CompoundFile<F> {
    /// Open an existing compound file.
    pub fn open(inner: F) -> io::Result<Self> {
        Self::open_inner(inner, false)
    }

    /// Open an existing compound file with strict MS-CFB header, allocation, and
    /// red-black directory tree validation.
    pub fn open_strict(inner: F) -> io::Result<Self> {
        Self::open_inner(inner, true)
    }

    fn open_inner(mut inner: F, strict: bool) -> io::Result<Self> {
        let file_len = inner.seek(SeekFrom::End(0))?;
        if file_len < 512 {
            return Err(invalid_data("CFB file shorter than 512-byte header"));
        }
        inner.seek(SeekFrom::Start(0))?;
        let mut header = [0u8; 512];
        inner.read_exact(&mut header)?;
        if header[..8] != MAGIC {
            return Err(invalid_data("invalid CFB signature"));
        }
        if rd_u16(&header, 28) != 0xFFFE {
            return Err(invalid_data("invalid CFB byte order marker"));
        }
        let version = match (rd_u16(&header, 26), rd_u16(&header, 30)) {
            (3, 9) => Version::V3,
            (4, 12) => Version::V4,
            _ => return Err(invalid_data("unsupported CFB version or sector shift")),
        };
        let sector_size = version.sector_size();
        if rd_u16(&header, 32) != MINI_SECTOR_SHIFT {
            return Err(invalid_data("unsupported CFB mini-sector shift"));
        }
        if u64::from(rd_u32(&header, 56)) != MINI_STREAM_CUTOFF {
            return Err(invalid_data("unsupported CFB mini-stream cutoff size"));
        }
        if file_len < sector_size as u64 {
            return Err(invalid_data("CFB file shorter than header sector"));
        }
        if strict {
            if file_len % sector_size as u64 != 0 {
                return Err(invalid_data("CFB file length is not a multiple of sector size"));
            }
            if header[8..24] != [0; 16] || header[34..40] != [0; 6] {
                return Err(invalid_data("non-zero reserved bytes in CFB header"));
            }
            if version == Version::V4 {
                let mut pad = vec![0u8; sector_size - 512];
                inner.read_exact(&mut pad)?;
                if pad.iter().any(|&b| b != 0) {
                    return Err(invalid_data("non-zero v4 header sector padding"));
                }
            }
        }
        let num_sectors = usize::try_from(file_len / sector_size as u64 - 1)
            .map_err(|_| invalid_data("CFB sector count overflow"))?;
        if num_sectors == 0 {
            return Err(invalid_data("CFB file has no sectors"));
        }
        let num_dir_sectors = rd_u32(&header, 40) as usize;
        let num_fat_sectors = rd_u32(&header, 44) as usize;
        let first_dir_sector = rd_u32(&header, 48);
        let first_minifat_sector = rd_u32(&header, 60);
        let num_minifat_sectors = rd_u32(&header, 64) as usize;
        let first_difat_sector = rd_u32(&header, 68);
        let num_difat_sectors = rd_u32(&header, 72) as usize;

        if version == Version::V3 && num_dir_sectors != 0 {
            return Err(invalid_data("CFB v3 must have zero num_dir_sectors"));
        }
        if strict && version == Version::V4 && num_dir_sectors == 0 {
            return Err(invalid_data("CFB v4 must have non-zero num_dir_sectors"));
        }
        if num_fat_sectors == 0 || num_fat_sectors > num_sectors {
            return Err(invalid_data("invalid CFB FAT sector count"));
        }
        if num_difat_sectors > num_sectors || num_minifat_sectors > num_sectors {
            return Err(invalid_data("invalid CFB DIFAT or mini-FAT sector count"));
        }

        let entries_per_sect = sector_size / 4;
        let mut difat_slots = Vec::with_capacity(
            HEADER_DIFAT_ENTRIES + num_difat_sectors.saturating_mul(entries_per_sect - 1),
        );
        for i in 0..HEADER_DIFAT_ENTRIES {
            difat_slots.push(rd_u32(&header, 76 + i * 4));
        }

        let mut used_sectors = vec![false; num_sectors];
        let mut difat_sectors = Vec::with_capacity(num_difat_sectors);
        if num_difat_sectors > 0 {
            let mut cur = first_difat_sector;
            for _ in 0..num_difat_sectors {
                if cur > MAXREGSECT || cur as usize >= num_sectors || used_sectors[cur as usize] {
                    return Err(invalid_data("invalid or cyclic CFB DIFAT sector"));
                }
                used_sectors[cur as usize] = true;
                difat_sectors.push(cur);
                let buf = read_sector(&mut inner, sector_size, cur)?;
                for i in 0..entries_per_sect - 1 {
                    difat_slots.push(rd_u32(&buf, i * 4));
                }
                cur = rd_u32(&buf, (entries_per_sect - 1) * 4);
            }
            if strict && cur != ENDOFCHAIN {
                return Err(invalid_data("CFB DIFAT chain not terminated by ENDOFCHAIN"));
            }
        } else if strict && !matches!(first_difat_sector, ENDOFCHAIN | FREESECT) {
            return Err(invalid_data("unexpected first_difat_sector with zero DIFAT sectors"));
        }
        if num_fat_sectors > difat_slots.len() {
            return Err(invalid_data("CFB FAT count exceeds DIFAT capacity"));
        }

        let mut fat_sectors = Vec::with_capacity(num_fat_sectors);
        for &sect in &difat_slots[..num_fat_sectors] {
            if sect > MAXREGSECT || sect as usize >= num_sectors || used_sectors[sect as usize] {
                return Err(invalid_data("invalid or duplicate CFB FAT sector"));
            }
            used_sectors[sect as usize] = true;
            fat_sectors.push(sect);
        }
        if strict && difat_slots[num_fat_sectors..].iter().any(|&s| s != FREESECT) {
            return Err(invalid_data("non-FREE trailing slot in CFB DIFAT"));
        }

        let mut fat = Vec::with_capacity(num_fat_sectors * entries_per_sect);
        let mut sect_buf = vec![0u8; sector_size];
        for &sect in &fat_sectors {
            read_sector_into(&mut inner, sector_size, sect, &mut sect_buf)?;
            for chunk in sect_buf.chunks_exact(4) {
                fat.push(rd_u32(chunk, 0));
            }
        }
        if fat.len() < num_sectors {
            return Err(invalid_data("CFB FAT does not cover all file sectors"));
        }
        if strict {
            for &sect in &difat_sectors {
                if fat[sect as usize] != DIFSECT {
                    return Err(invalid_data("CFB DIFAT sector not marked DIFSECT in FAT"));
                }
            }
            for &sect in &fat_sectors {
                if fat[sect as usize] != FATSECT {
                    return Err(invalid_data("CFB FAT sector not marked FATSECT in FAT"));
                }
            }
        }

        let dir_expected = (strict && version == Version::V4).then_some(num_dir_sectors);
        let dir_sectors = follow_chain(
            &fat,
            first_dir_sector,
            num_sectors,
            &mut used_sectors,
            strict,
            dir_expected,
        )?;
        if dir_sectors.is_empty() {
            return Err(invalid_data("CFB has no directory sectors"));
        }
        let dir_bytes = read_fat_chain_bytes(&mut inner, sector_size, &dir_sectors)?;
        let mut raw_entries = Vec::with_capacity(dir_bytes.len() / DIR_ENTRY_SIZE);
        for chunk in dir_bytes.chunks_exact(DIR_ENTRY_SIZE) {
            raw_entries.push(parse_raw_entry(chunk, version)?);
        }
        if raw_entries.is_empty() || raw_entries[0].obj_type != OBJ_ROOT {
            return Err(invalid_data("CFB directory entry 0 is not root storage"));
        }
        let root_raw = raw_entries[0].clone();
        if root_raw.left != NOSTREAM || root_raw.right != NOSTREAM {
            return Err(invalid_data("CFB root entry must not have siblings"));
        }
        if strict && (root_raw.name != ROOT_DIR_NAME || root_raw.color != COLOR_BLACK) {
            return Err(invalid_data("invalid CFB root entry name or color"));
        }

        let mini_fat = if num_minifat_sectors > 0 {
            let mf_sectors = follow_chain(
                &fat,
                first_minifat_sector,
                num_sectors,
                &mut used_sectors,
                strict,
                strict.then_some(num_minifat_sectors),
            )?;
            let mf_bytes = read_fat_chain_bytes(&mut inner, sector_size, &mf_sectors)?;
            mf_bytes.chunks_exact(4).map(|c| rd_u32(c, 0)).collect()
        } else {
            if strict && first_minifat_sector != ENDOFCHAIN {
                return Err(invalid_data("unexpected first_minifat_sector with zero mini-FAT sectors"));
            }
            Vec::new()
        };

        let (mini_stream_sectors, num_mini_sectors) = if root_raw.size > 0 {
            if strict && (root_raw.size as usize) % MINI_SECTOR_SIZE != 0 {
                return Err(invalid_data("CFB mini-stream size is not a multiple of 64 bytes"));
            }
            let ms_need = usize::try_from(root_raw.size)
                .map_err(|_| invalid_data("CFB mini-stream size overflow"))?
                .div_ceil(sector_size);
            let ms_sectors = follow_chain(
                &fat,
                root_raw.start_sector,
                num_sectors,
                &mut used_sectors,
                strict,
                Some(ms_need),
            )?;
            let cap = ms_sectors.len() * (sector_size / MINI_SECTOR_SIZE);
            let count = (root_raw.size as usize / MINI_SECTOR_SIZE).min(cap);
            if strict && mini_fat.len() < count {
                return Err(invalid_data("CFB mini-FAT does not cover mini-stream"));
            }
            (ms_sectors, count)
        } else {
            if strict && root_raw.start_sector != ENDOFCHAIN {
                return Err(invalid_data("empty CFB mini-stream must start at ENDOFCHAIN"));
            }
            (Vec::new(), 0)
        };

        let entry_count = raw_entries.len();
        let mut visited = vec![false; entry_count];
        visited[0] = true;
        let used_mini = vec![false; num_mini_sectors];
        let mut nodes: Vec<Option<Node>> = (0..entry_count).map(|_| None).collect();
        let mut ctx = ParseCtx {
            raw: &raw_entries,
            fat: &fat,
            mini_fat: &mini_fat,
            num_sectors,
            num_mini_sectors,
            sector_size,
            strict,
            visited,
            used_sectors,
            used_mini,
            nodes: std::mem::take(&mut nodes),
        };
        let root_children = ctx.build_storage(root_raw.child, 0)?;
        if strict {
            for (i, r) in raw_entries.iter().enumerate() {
                if !ctx.visited[i] && r.obj_type != OBJ_UNKNOWN {
                    return Err(invalid_data("unreferenced non-empty CFB directory entry"));
                }
            }
        }
        let mut entries = ctx.nodes;
        entries[0] = Some(Node {
            name: ROOT_DIR_NAME.to_owned(),
            obj_type: OBJ_ROOT,
            clsid: root_raw.clsid,
            state_bits: root_raw.state_bits,
            created: root_raw.created,
            modified: root_raw.modified,
            kind: NodeKind::Storage {
                children: root_children,
            },
        });

        Ok(Self {
            inner,
            version,
            entries,
            fat,
            mini_fat,
            mini_stream_sectors,
            num_sectors,
            num_mini_sectors,
            min_sectors: num_sectors,
            dirty: false,
        })
    }

    fn resolve_chain(&self, start_sector: u32, len: u64) -> io::Result<(Vec<u32>, bool)> {
        if len == 0 {
            return Ok((Vec::new(), false));
        }
        let mut unused = Vec::new();
        if len < MINI_STREAM_CUTOFF {
            let need = (len as usize).div_ceil(MINI_SECTOR_SIZE);
            let mut chain = follow_chain(
                &self.mini_fat,
                start_sector,
                self.num_mini_sectors,
                &mut unused,
                false,
                Some(need),
            )?;
            chain.truncate(need);
            Ok((chain, true))
        } else {
            let need = usize::try_from(len)
                .map_err(|_| invalid_data("CFB stream size overflow"))?
                .div_ceil(self.version.sector_size());
            let mut chain = follow_chain(
                &self.fat,
                start_sector,
                self.num_sectors,
                &mut unused,
                false,
                Some(need),
            )?;
            chain.truncate(need);
            Ok((chain, false))
        }
    }

    /// Open an existing stream for reading.
    pub fn open_stream<P: AsRef<Path>>(&mut self, path: P) -> io::Result<Stream<'_, F>> {
        let id = self.lookup(path.as_ref())?;
        let node = self.entries[id].as_ref().unwrap();
        let NodeKind::Stream { data } = &node.kind else {
            return Err(invalid_input("CFB entry is a storage, not a stream"));
        };
        match data {
            StreamData::Owned(buf) => Ok(Stream {
                len: buf.len() as u64,
                pos: 0,
                source: StreamSource::Owned(buf.as_slice()),
            }),
            StreamData::Disk { start_sector, len } => {
                let len = *len;
                let (sectors, is_mini) = self.resolve_chain(*start_sector, len)?;
                Ok(Stream {
                    len,
                    pos: 0,
                    source: StreamSource::Disk {
                        inner: &mut self.inner,
                        sector_size: self.version.sector_size(),
                        mini_stream_sectors: &self.mini_stream_sectors,
                        sectors,
                        is_mini,
                    },
                })
            }
        }
    }
}

impl<F> CompoundFile<F> {
    fn find_child(&self, parent_id: usize, name: &str) -> Option<usize> {
        let NodeKind::Storage { children } = &self.entries[parent_id].as_ref()?.kind else {
            return None;
        };
        children
            .iter()
            .copied()
            .find(|&cid| cmp_name(&self.entries[cid].as_ref().unwrap().name, name) == Ordering::Equal)
    }

    fn lookup_with_path(&self, path: &Path) -> io::Result<(usize, PathBuf)> {
        let parts = split_path(path)?;
        let mut cur = 0usize;
        let mut full = PathBuf::from("/");
        for part in parts {
            let next = self
                .find_child(cur, part)
                .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "CFB entry not found"))?;
            full = join_entry_path(&full, &self.entries[next].as_ref().unwrap().name);
            cur = next;
        }
        Ok((cur, full))
    }

    fn lookup(&self, path: &Path) -> io::Result<usize> {
        self.lookup_with_path(path).map(|(id, _)| id)
    }

    fn lookup_parent<'a>(&self, parts: &[&'a str]) -> io::Result<(usize, &'a str)> {
        let (&leaf, parents) = parts
            .split_last()
            .ok_or_else(|| invalid_input("CFB path cannot refer to root"))?;
        let mut cur = 0usize;
        for &part in parents {
            let next = self
                .find_child(cur, part)
                .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "CFB parent storage not found"))?;
            if !matches!(self.entries[next].as_ref().unwrap().kind, NodeKind::Storage { .. }) {
                return Err(invalid_input("CFB parent path component is not a storage"));
            }
            cur = next;
        }
        Ok((cur, leaf))
    }

    fn alloc_slot(&mut self, node: Node) -> usize {
        if let Some(slot) = self.entries.iter().position(Option::is_none) {
            self.entries[slot] = Some(node);
            slot
        } else {
            self.entries.push(Some(node));
            self.entries.len() - 1
        }
    }

    /// Return metadata for the root storage entry.
    pub fn root_entry(&self) -> Entry {
        self.entries[0].as_ref().unwrap().to_entry(PathBuf::from("/"))
    }

    /// Return metadata for the entry at `path`.
    pub fn entry<P: AsRef<Path>>(&self, path: P) -> io::Result<Entry> {
        let (id, full) = self.lookup_with_path(path.as_ref())?;
        Ok(self.entries[id].as_ref().unwrap().to_entry(full))
    }

    /// Iterate over direct children of the root storage in MS-CFB name order.
    pub fn read_root_storage(&self) -> std::vec::IntoIter<Entry> {
        self.children_entries(0, Path::new("/"))
    }

    /// Iterate over direct children of the storage at `path` in MS-CFB name order.
    pub fn read_storage<P: AsRef<Path>>(&self, path: P) -> io::Result<std::vec::IntoIter<Entry>> {
        let (id, full) = self.lookup_with_path(path.as_ref())?;
        if !matches!(self.entries[id].as_ref().unwrap().kind, NodeKind::Storage { .. }) {
            return Err(invalid_input("CFB entry is not a storage"));
        }
        Ok(self.children_entries(id, &full))
    }

    fn children_entries(&self, id: usize, parent_path: &Path) -> std::vec::IntoIter<Entry> {
        let NodeKind::Storage { children } = &self.entries[id].as_ref().unwrap().kind else {
            return Vec::new().into_iter();
        };
        let mut sorted = children.clone();
        sorted.sort_by(|&a, &b| {
            cmp_name(
                &self.entries[a].as_ref().unwrap().name,
                &self.entries[b].as_ref().unwrap().name,
            )
        });
        sorted
            .into_iter()
            .map(|cid| {
                let node = self.entries[cid].as_ref().unwrap();
                node.to_entry(join_entry_path(parent_path, &node.name))
            })
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// Create a new empty storage at `path`.
    pub fn create_storage<P: AsRef<Path>>(&mut self, path: P) -> io::Result<()> {
        let parts = split_path(path.as_ref())?;
        let (parent, leaf) = self.lookup_parent(&parts)?;
        if self.find_child(parent, leaf).is_some() {
            return Err(io::Error::new(ErrorKind::AlreadyExists, "CFB entry already exists"));
        }
        let id = self.alloc_slot(Node {
            name: leaf.to_owned(),
            obj_type: OBJ_STORAGE,
            clsid: Uuid::nil(),
            state_bits: 0,
            created: 0,
            modified: 0,
            kind: NodeKind::Storage {
                children: Vec::new(),
            },
        });
        let NodeKind::Storage { children } = &mut self.entries[parent].as_mut().unwrap().kind else {
            unreachable!()
        };
        children.push(id);
        self.dirty = true;
        Ok(())
    }

    /// Set the CLSID of the root or a storage at `path`.
    pub fn set_storage_clsid<P: AsRef<Path>>(&mut self, path: P, clsid: Uuid) -> io::Result<()> {
        let id = self.lookup(path.as_ref())?;
        let node = self.entries[id].as_mut().unwrap();
        if !matches!(node.obj_type, OBJ_ROOT | OBJ_STORAGE) {
            return Err(invalid_input("cannot set CLSID on a CFB stream"));
        }
        node.clsid = clsid;
        self.dirty = true;
        Ok(())
    }

    /// Create or truncate a stream at `path`.
    pub fn create_stream<P: AsRef<Path>>(&mut self, path: P) -> io::Result<WriteStream<'_>> {
        self.create_stream_inner(path.as_ref(), true)
    }

    /// Create a new stream at `path`, failing if an entry already exists there.
    pub fn create_new_stream<P: AsRef<Path>>(&mut self, path: P) -> io::Result<WriteStream<'_>> {
        self.create_stream_inner(path.as_ref(), false)
    }

    fn create_stream_inner(&mut self, path: &Path, overwrite: bool) -> io::Result<WriteStream<'_>> {
        let parts = split_path(path)?;
        let (parent, leaf) = self.lookup_parent(&parts)?;
        let id = if let Some(existing) = self.find_child(parent, leaf) {
            if !overwrite {
                return Err(io::Error::new(ErrorKind::AlreadyExists, "CFB entry already exists"));
            }
            let node = self.entries[existing].as_mut().unwrap();
            if node.obj_type != OBJ_STREAM {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "CFB storage exists with the same name",
                ));
            }
            node.kind = NodeKind::Stream {
                data: StreamData::Owned(Vec::new()),
            };
            existing
        } else {
            let id = self.alloc_slot(Node {
                name: leaf.to_owned(),
                obj_type: OBJ_STREAM,
                clsid: Uuid::nil(),
                state_bits: 0,
                created: 0,
                modified: 0,
                kind: NodeKind::Stream {
                    data: StreamData::Owned(Vec::new()),
                },
            });
            let NodeKind::Storage { children } = &mut self.entries[parent].as_mut().unwrap().kind
            else {
                unreachable!()
            };
            children.push(id);
            id
        };
        self.dirty = true;
        let NodeKind::Stream {
            data: StreamData::Owned(buf),
        } = &mut self.entries[id].as_mut().unwrap().kind
        else {
            unreachable!()
        };
        Ok(WriteStream { buf })
    }

    /// Remove an existing stream at `path`.
    pub fn remove_stream<P: AsRef<Path>>(&mut self, path: P) -> io::Result<()> {
        let parts = split_path(path.as_ref())?;
        let (parent, leaf) = self.lookup_parent(&parts)?;
        let id = self
            .find_child(parent, leaf)
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "CFB stream not found"))?;
        if self.entries[id].as_ref().unwrap().obj_type != OBJ_STREAM {
            return Err(invalid_input("CFB entry is a storage, not a stream"));
        }
        let NodeKind::Storage { children } = &mut self.entries[parent].as_mut().unwrap().kind else {
            unreachable!()
        };
        children.retain(|&cid| cid != id);
        self.entries[id] = None;
        self.dirty = true;
        Ok(())
    }

    /// Consume the compound file and return the underlying reader/writer.
    pub fn into_inner(self) -> F {
        self.inner
    }
}

impl<F: Write + Seek> CompoundFile<F> {
    /// Create a new empty version-3 compound file.
    pub fn create(inner: F) -> io::Result<Self> {
        Self::create_with_version(Version::V3, inner)
    }

    /// Create a new empty compound file with the given MS-CFB [`Version`].
    pub fn create_with_version(version: Version, inner: F) -> io::Result<Self> {
        let mut file = Self {
            inner,
            version,
            entries: vec![Some(Node {
                name: ROOT_DIR_NAME.to_owned(),
                obj_type: OBJ_ROOT,
                clsid: Uuid::nil(),
                state_bits: 0,
                created: 0,
                modified: 0,
                kind: NodeKind::Storage {
                    children: Vec::new(),
                },
            })],
            fat: Vec::new(),
            mini_fat: Vec::new(),
            mini_stream_sectors: Vec::new(),
            num_sectors: 0,
            num_mini_sectors: 0,
            min_sectors: 0,
            dirty: true,
        };
        file.write_serialized()?;
        Ok(file)
    }

    fn write_serialized(&mut self) -> io::Result<()> {
        let sector_size = self.version.sector_size();
        let entries_per_sect = sector_size / 4;
        let dir_per_sect = sector_size / DIR_ENTRY_SIZE;
        let difat_per_sect = entries_per_sect - 1;

        let dir_len = self
            .entries
            .iter()
            .rposition(Option::is_some)
            .map_or(1, |last| last + 1);
        let dir_sectors = dir_len.div_ceil(dir_per_sect).max(1);

        let mut fat = Vec::<u32>::new();
        let alloc_contiguous = |count: usize, fat: &mut Vec<u32>| -> u32 {
            let start = fat.len() as u32;
            for i in 0..count {
                let next = if i + 1 == count {
                    ENDOFCHAIN
                } else {
                    start + i as u32 + 1
                };
                fat.push(next);
            }
            start
        };

        // Place directory sectors first starting at sector 0 so first_dir_sector stays stable.
        let first_dir_sector = alloc_contiguous(dir_sectors, &mut fat);

        let mut entry_start = vec![0u32; dir_len];
        let mut entry_size = vec![0u64; dir_len];
        let mut regular_payloads: Vec<(u32, usize)> = Vec::new();
        let mut mini_stream = Vec::<u8>::new();
        let mut mini_fat = Vec::<u32>::new();

        for (id, slot) in self.entries[..dir_len].iter().enumerate() {
            let Some(node) = slot else { continue };
            let NodeKind::Stream { data } = &node.kind else {
                continue;
            };
            let StreamData::Owned(bytes) = data else {
                return Err(invalid_data("unmaterialized disk stream during CFB serialize"));
            };
            let len = bytes.len() as u64;
            if self.version == Version::V3 && len > u64::from(u32::MAX) {
                return Err(invalid_input("CFB v3 stream exceeds 4 GiB limit"));
            }
            entry_size[id] = len;
            if len == 0 {
                entry_start[id] = ENDOFCHAIN;
            } else if len < MINI_STREAM_CUTOFF {
                let count = bytes.len().div_ceil(MINI_SECTOR_SIZE);
                let start = mini_fat.len() as u32;
                for i in 0..count {
                    mini_fat.push(if i + 1 == count {
                        ENDOFCHAIN
                    } else {
                        start + i as u32 + 1
                    });
                }
                mini_stream.extend_from_slice(bytes);
                mini_stream.resize(mini_fat.len() * MINI_SECTOR_SIZE, 0);
                entry_start[id] = start;
            } else {
                let count = bytes.len().div_ceil(sector_size);
                let start = alloc_contiguous(count, &mut fat);
                entry_start[id] = start;
                regular_payloads.push((start, id));
            }
        }

        let (root_start, root_size, first_minifat_sector, num_minifat_sectors, mini_stream_sectors) =
            if !mini_stream.is_empty() {
                let ms_count = mini_stream.len().div_ceil(sector_size);
                let ms_start = alloc_contiguous(ms_count, &mut fat);
                let mf_count = mini_fat.len().div_ceil(entries_per_sect).max(1);
                let mf_start = alloc_contiguous(mf_count, &mut fat);
                let ms_list: Vec<u32> = (0..ms_count as u32).map(|i| ms_start + i).collect();
                (ms_start, mini_stream.len() as u64, mf_start, mf_count, ms_list)
            } else {
                (ENDOFCHAIN, 0, ENDOFCHAIN, 0, Vec::new())
            };
        entry_start[0] = root_start;
        entry_size[0] = root_size;

        let data_sectors = fat.len();
        let mut num_fat = 1usize;
        let mut num_difat = 0usize;
        let total_sectors = loop {
            let total = (data_sectors + num_fat + num_difat).max(self.min_sectors);
            let need_fat = total.div_ceil(entries_per_sect).max(1);
            let need_difat = if need_fat > HEADER_DIFAT_ENTRIES {
                (need_fat - HEADER_DIFAT_ENTRIES).div_ceil(difat_per_sect)
            } else {
                0
            };
            if need_fat == num_fat && need_difat == num_difat {
                break total;
            }
            num_fat = need_fat;
            num_difat = need_difat;
        };

        let fat_start = fat.len() as u32;
        fat.resize(fat.len() + num_fat, FATSECT);
        let difat_start = fat.len() as u32;
        fat.resize(fat.len() + num_difat, DIFSECT);
        let fat_padded_len = num_fat * entries_per_sect;
        fat.resize(fat_padded_len, FREESECT);

        // Build balanced, valid MS-CFB §2.6.4 red-black trees for every storage's children.
        let mut left_link = vec![NOSTREAM; dir_len];
        let mut right_link = vec![NOSTREAM; dir_len];
        let mut child_link = vec![NOSTREAM; dir_len];
        let mut color = vec![COLOR_RED; dir_len];
        color[0] = COLOR_BLACK;
        for (id, slot) in self.entries[..dir_len].iter().enumerate() {
            let Some(node) = slot else { continue };
            let NodeKind::Storage { children } = &node.kind else {
                continue;
            };
            if children.is_empty() {
                continue;
            }
            let mut sorted = children.clone();
            sorted.sort_by(|&a, &b| {
                cmp_name(
                    &self.entries[a].as_ref().unwrap().name,
                    &self.entries[b].as_ref().unwrap().name,
                )
            });
            let max_depth = rb_max_depth(sorted.len());
            child_link[id] = build_rbtree(
                &sorted,
                0,
                max_depth,
                &mut left_link,
                &mut right_link,
                &mut color,
            );
        }

        let mut image = vec![0u8; (total_sectors + 1) * sector_size];
        // Header (512 bytes; remainder of sector is already zero for v4).
        image[0..8].copy_from_slice(&MAGIC);
        wr_u16(&mut image, 24, 0x003E);
        wr_u16(&mut image, 26, self.version.major());
        wr_u16(&mut image, 28, 0xFFFE);
        wr_u16(&mut image, 30, self.version.sector_shift());
        wr_u16(&mut image, 32, MINI_SECTOR_SHIFT);
        wr_u32(
            &mut image,
            40,
            if self.version == Version::V4 {
                dir_sectors as u32
            } else {
                0
            },
        );
        wr_u32(&mut image, 44, num_fat as u32);
        wr_u32(&mut image, 48, first_dir_sector);
        wr_u32(&mut image, 56, MINI_STREAM_CUTOFF as u32);
        wr_u32(&mut image, 60, first_minifat_sector);
        wr_u32(&mut image, 64, num_minifat_sectors as u32);
        wr_u32(
            &mut image,
            68,
            if num_difat > 0 { difat_start } else { ENDOFCHAIN },
        );
        wr_u32(&mut image, 72, num_difat as u32);
        for i in 0..HEADER_DIFAT_ENTRIES {
            let val = if i < num_fat {
                fat_start + i as u32
            } else {
                FREESECT
            };
            wr_u32(&mut image, 76 + i * 4, val);
        }

        let dir_base = (first_dir_sector as usize + 1) * sector_size;
        let total_dir_slots = dir_sectors * dir_per_sect;
        for id in 0..total_dir_slots {
            let off = dir_base + id * DIR_ENTRY_SIZE;
            if let Some(Some(node)) = self.entries.get(id) {
                let units: Vec<u16> = node.name.encode_utf16().collect();
                for (i, &u) in units.iter().enumerate() {
                    wr_u16(&mut image, off + i * 2, u);
                }
                wr_u16(&mut image, off + units.len() * 2, 0);
                wr_u16(&mut image, off + 64, ((units.len() + 1) * 2) as u16);
                image[off + 66] = node.obj_type;
                image[off + 67] = color[id];
                wr_u32(&mut image, off + 68, left_link[id]);
                wr_u32(&mut image, off + 72, right_link[id]);
                wr_u32(&mut image, off + 76, child_link[id]);
                image[off + 80..off + 96].copy_from_slice(&node.clsid.to_bytes_le());
                wr_u32(&mut image, off + 96, node.state_bits);
                wr_u64(&mut image, off + 100, node.created);
                wr_u64(&mut image, off + 108, node.modified);
                wr_u32(&mut image, off + 116, entry_start[id]);
                wr_u64(&mut image, off + 120, entry_size[id]);
            } else {
                wr_u32(&mut image, off + 68, NOSTREAM);
                wr_u32(&mut image, off + 72, NOSTREAM);
                wr_u32(&mut image, off + 76, NOSTREAM);
            }
        }

        for (start, id) in regular_payloads {
            let Some(Node {
                kind: NodeKind::Stream {
                    data: StreamData::Owned(bytes),
                },
                ..
            }) = &self.entries[id]
            else {
                unreachable!()
            };
            let off = (start as usize + 1) * sector_size;
            image[off..off + bytes.len()].copy_from_slice(bytes);
        }

        if !mini_stream.is_empty() {
            let ms_off = (root_start as usize + 1) * sector_size;
            image[ms_off..ms_off + mini_stream.len()].copy_from_slice(&mini_stream);
            let mf_off = (first_minifat_sector as usize + 1) * sector_size;
            let mf_slots = num_minifat_sectors * entries_per_sect;
            for i in 0..mf_slots {
                let val = mini_fat.get(i).copied().unwrap_or(FREESECT);
                wr_u32(&mut image, mf_off + i * 4, val);
            }
        }

        let fat_off = (fat_start as usize + 1) * sector_size;
        for (i, &val) in fat.iter().enumerate() {
            wr_u32(&mut image, fat_off + i * 4, val);
        }

        for d in 0..num_difat {
            let off = (difat_start as usize + d + 1) * sector_size;
            let base_fat_idx = HEADER_DIFAT_ENTRIES + d * difat_per_sect;
            for i in 0..difat_per_sect {
                let idx = base_fat_idx + i;
                let val = if idx < num_fat {
                    fat_start + idx as u32
                } else {
                    FREESECT
                };
                wr_u32(&mut image, off + i * 4, val);
            }
            let next = if d + 1 == num_difat {
                ENDOFCHAIN
            } else {
                difat_start + d as u32 + 1
            };
            wr_u32(&mut image, off + difat_per_sect * 4, next);
        }

        self.inner.seek(SeekFrom::Start(0))?;
        self.inner.write_all(&image)?;
        self.inner.flush()?;

        self.num_mini_sectors = mini_fat.len();
        self.fat = fat;
        self.mini_fat = mini_fat;
        self.mini_stream_sectors = mini_stream_sectors;
        self.num_sectors = total_sectors;
        self.min_sectors = total_sectors;
        self.dirty = false;
        Ok(())
    }
}

impl<F: Read + Write + Seek> CompoundFile<F> {
    /// Flush any pending changes to the underlying storage.
    pub fn flush(&mut self) -> io::Result<()> {
        if !self.dirty {
            return self.inner.flush();
        }
        // Materialize any surviving disk-backed streams before rewriting sector 0..end.
        // Newly created files (`File::create_new`) never have disk-backed streams, so no
        // read syscall is issued on write-only handles.
        let disk_streams: Vec<(usize, u32, u64)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(id, slot)| match slot.as_ref()?.kind {
                NodeKind::Stream {
                    data: StreamData::Disk { start_sector, len },
                } => Some((id, start_sector, len)),
                _ => None,
            })
            .collect();
        for (id, start_sector, len) in disk_streams {
            let (sectors, is_mini) = self.resolve_chain(start_sector, len)?;
            let mut buf = vec![0u8; len as usize];
            read_chain_range(
                &mut self.inner,
                self.version.sector_size(),
                &self.mini_stream_sectors,
                &sectors,
                is_mini,
                0,
                &mut buf,
            )?;
            self.entries[id].as_mut().unwrap().kind = NodeKind::Stream {
                data: StreamData::Owned(buf),
            };
        }
        self.write_serialized()
    }
}

fn rb_max_depth(n: usize) -> usize {
    if n <= 1 {
        0
    } else {
        1 + rb_max_depth(n / 2).max(rb_max_depth(n - 1 - n / 2))
    }
}

fn build_rbtree(
    sorted: &[usize],
    depth: usize,
    max_depth: usize,
    left: &mut [u32],
    right: &mut [u32],
    color: &mut [u8],
) -> u32 {
    if sorted.is_empty() {
        return NOSTREAM;
    }
    let mid = sorted.len() / 2;
    let id = sorted[mid];
    left[id] = build_rbtree(&sorted[..mid], depth + 1, max_depth, left, right, color);
    right[id] = build_rbtree(&sorted[mid + 1..], depth + 1, max_depth, left, right, color);
    color[id] = if max_depth > 0 && depth == max_depth {
        COLOR_RED
    } else {
        COLOR_BLACK
    };
    id as u32
}

enum StreamSource<'a, F> {
    Owned(&'a [u8]),
    Disk {
        inner: &'a mut F,
        sector_size: usize,
        mini_stream_sectors: &'a [u32],
        sectors: Vec<u32>,
        is_mini: bool,
    },
}

/// Readable stream handle borrowed from a [`CompoundFile`].
pub struct Stream<'a, F> {
    len: u64,
    pos: u64,
    source: StreamSource<'a, F>,
}

impl<F> Stream<'_, F> {
    /// Total byte length of the stream.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the stream has zero bytes.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

fn read_chain_range<F: Read + Seek>(
    inner: &mut F,
    sector_size: usize,
    mini_stream_sectors: &[u32],
    sectors: &[u32],
    is_mini: bool,
    mut pos: u64,
    mut dst: &mut [u8],
) -> io::Result<()> {
    let minis_per_sector = sector_size / MINI_SECTOR_SIZE;
    while !dst.is_empty() {
        let (file_off, take) = if is_mini {
            let idx = (pos / MINI_SECTOR_SIZE as u64) as usize;
            let in_mini = (pos % MINI_SECTOR_SIZE as u64) as usize;
            let mini_sect = *sectors
                .get(idx)
                .ok_or_else(|| invalid_data("mini-sector index out of bounds"))?
                as usize;
            let outer_idx = mini_sect / minis_per_sector;
            let outer_in = (mini_sect % minis_per_sector) * MINI_SECTOR_SIZE + in_mini;
            let outer_sect = *mini_stream_sectors
                .get(outer_idx)
                .ok_or_else(|| invalid_data("mini-stream sector out of bounds"))?;
            let off = (u64::from(outer_sect) + 1) * sector_size as u64 + outer_in as u64;
            let avail = MINI_SECTOR_SIZE - in_mini;
            (off, avail.min(dst.len()))
        } else {
            let idx = (pos / sector_size as u64) as usize;
            let in_sect = (pos % sector_size as u64) as usize;
            let sect = *sectors
                .get(idx)
                .ok_or_else(|| invalid_data("sector index out of bounds"))?;
            let off = (u64::from(sect) + 1) * sector_size as u64 + in_sect as u64;
            let avail = sector_size - in_sect;
            (off, avail.min(dst.len()))
        };
        inner.seek(SeekFrom::Start(file_off))?;
        inner.read_exact(&mut dst[..take])?;
        pos += take as u64;
        dst = &mut dst[take..];
    }
    Ok(())
}

impl<F: Read + Seek> Read for Stream<'_, F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let avail = (self.len - self.pos).min(buf.len() as u64) as usize;
        match &mut self.source {
            StreamSource::Owned(data) => {
                let start = self.pos as usize;
                buf[..avail].copy_from_slice(&data[start..start + avail]);
            }
            StreamSource::Disk {
                inner,
                sector_size,
                mini_stream_sectors,
                sectors,
                is_mini,
            } => {
                read_chain_range(
                    *inner,
                    *sector_size,
                    mini_stream_sectors,
                    sectors,
                    *is_mini,
                    self.pos,
                    &mut buf[..avail],
                )?;
            }
        }
        self.pos += avail as u64;
        Ok(avail)
    }
}

impl<F: Read + Seek> Seek for Stream<'_, F> {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let target: i128 = match style {
            SeekFrom::Start(n) => i128::from(n),
            SeekFrom::End(n) => i128::from(self.len) + i128::from(n),
            SeekFrom::Current(n) => i128::from(self.pos) + i128::from(n),
        };
        if target < 0 || target > i128::from(self.len) {
            return Err(invalid_input("seek out of CFB stream bounds"));
        }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

/// Writable stream handle returned by [`CompoundFile::create_stream`] and
/// [`CompoundFile::create_new_stream`].
pub struct WriteStream<'a> {
    buf: &'a mut Vec<u8>,
}

impl Write for WriteStream<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn uuid_parse_and_roundtrip() {
        let u: Uuid = "000c108400000000c000000000000046".parse().unwrap();
        let expected = [
            0x84, 0x10, 0x0c, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x46,
        ];
        assert_eq!(u.to_bytes_le(), expected);
        let h: Uuid = "{000C1084-0000-0000-C000-000000000046}".parse().unwrap();
        assert_eq!(h, u);
        assert!("not-a-uuid".parse::<Uuid>().is_err());
        assert!("000c1084-00000000-c000-000000000046".parse::<Uuid>().is_err());
    }

    #[test]
    fn filetime_roundtrips_with_unix_epoch_conversion() {
        let to_ticks = |t: SystemTime| -> u64 {
            let elapsed = match t.duration_since(UNIX_EPOCH) {
                Ok(v) => v.as_nanos() as i128,
                Err(e) => -(e.duration().as_nanos() as i128),
            };
            u64::try_from(elapsed / 100 + i128::from(FILETIME_UNIX_EPOCH_TICKS)).unwrap()
        };
        for ticks in [
            0u64,
            5,
            FILETIME_UNIX_EPOCH_TICKS - 1,
            FILETIME_UNIX_EPOCH_TICKS,
            FILETIME_UNIX_EPOCH_TICKS + 1,
            133_500_000_001_234_567,
        ] {
            assert_eq!(to_ticks(filetime_to_system_time(ticks)), ticks, "{ticks}");
        }
    }

    #[test]
    fn rbtree_invariants_hold_for_zero_through_128_siblings() {
        for n in 0..=128usize {
            let mut left = vec![NOSTREAM; n];
            let mut right = vec![NOSTREAM; n];
            let mut color = vec![COLOR_RED; n];
            let sorted: Vec<usize> = (0..n).collect();
            let root = build_rbtree(&sorted, 0, rb_max_depth(n), &mut left, &mut right, &mut color);
            if n == 0 {
                assert_eq!(root, NOSTREAM);
                continue;
            }
            assert_eq!(color[root as usize], COLOR_BLACK, "n={n}");
            fn check(
                id: u32,
                parent_red: bool,
                left: &[u32],
                right: &[u32],
                color: &[u8],
                order: &mut Vec<usize>,
            ) -> usize {
                if id == NOSTREAM {
                    return 0;
                }
                let i = id as usize;
                let is_red = color[i] == COLOR_RED;
                assert!(!(parent_red && is_red));
                let lh = check(left[i], is_red, left, right, color, order);
                order.push(i);
                let rh = check(right[i], is_red, left, right, color, order);
                assert_eq!(lh, rh);
                lh + usize::from(!is_red)
            }
            let mut order = Vec::new();
            let _ = check(root, false, &left, &right, &color, &mut order);
            assert_eq!(order, sorted, "n={n}");
        }
    }

    #[test]
    fn roundtrip_v3_and_v4_streams_storages_rmw_and_shrink() {
        for version in [Version::V3, Version::V4] {
            let empty = CompoundFile::create_with_version(version, Cursor::new(Vec::new()))
                .unwrap()
                .into_inner()
                .into_inner();
            assert_eq!(
                CompoundFile::open_strict(Cursor::new(&empty))
                    .unwrap()
                    .read_root_storage()
                    .count(),
                0
            );

            let mut ours = CompoundFile::create_with_version(version, Cursor::new(Vec::new())).unwrap();
            let clsid: Uuid = "000c1084-0000-0000-c000-000000000046".parse().unwrap();
            ours.set_storage_clsid("/", clsid).unwrap();
            ours.create_new_stream("Empty").unwrap();
            ours.create_new_stream("Small").unwrap().write_all(b"mini payload").unwrap();
            ours.create_new_stream("caf\u{00e9}").unwrap().write_all(b"u").unwrap();
            ours.create_new_stream("\u{00df}").unwrap().write_all(b"s").unwrap();
            let big: Vec<u8> = (0..12_345u32).map(|i| ((i * 73) ^ (i >> 3)) as u8).collect();
            ours.create_new_stream("\u{4840}Table").unwrap().write_all(&big).unwrap();
            ours.create_storage("Sub").unwrap();
            let sub_clsid: Uuid = "000c108200000000c000000000000046".parse().unwrap();
            ours.set_storage_clsid("Sub", sub_clsid).unwrap();
            for i in 0..20 {
                ours.create_new_stream(format!("Sub/item_{i:02}"))
                    .unwrap()
                    .write_all(format!("v{i}").as_bytes())
                    .unwrap();
            }
            ours.flush().unwrap();
            let bytes = ours.into_inner().into_inner();
            assert_eq!(bytes.len() % version.sector_size(), 0);
            assert_eq!(rd_u32(&bytes, 48), 0);

            let mut reopened = CompoundFile::open_strict(Cursor::new(bytes)).unwrap();
            assert_eq!(reopened.root_entry().clsid().to_bytes_le(), clsid.to_bytes_le());
            assert_eq!(reopened.entry("Sub").unwrap().clsid().to_bytes_le(), sub_clsid.to_bytes_le());
            let mut got = Vec::new();
            reopened.open_stream("\u{4840}Table").unwrap().read_to_end(&mut got).unwrap();
            assert_eq!(got, big);
            got.clear();
            // Exercise unaligned small-chunk reads across 64-byte mini-sector boundary.
            let mut small = reopened.open_stream("Small").unwrap();
            let mut chunk = [0u8; 5];
            loop {
                let n = small.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&chunk[..n]);
            }
            assert_eq!(got, b"mini payload");
            drop(small);
            got.clear();
            reopened.open_stream("CAF\u{00c9}").unwrap().read_to_end(&mut got).unwrap();
            assert_eq!(got, b"u");

            // Remove streams, shrink payload, overwrite existing stream, and add a new one.
            reopened.remove_stream("\u{4840}Table").unwrap();
            reopened.create_stream("Small").unwrap().write_all(b"replaced").unwrap();
            reopened.create_new_stream("Added").unwrap().write_all(&[0x5a; 4096]).unwrap();
            reopened.flush().unwrap();
            let bytes2 = reopened.into_inner().into_inner();
            assert_eq!(rd_u32(&bytes2, 48), 0);

            let mut check = CompoundFile::open_strict(Cursor::new(&bytes2)).unwrap();
            assert!(check.open_stream("\u{4840}Table").is_err());
            got.clear();
            check.open_stream("Small").unwrap().read_to_end(&mut got).unwrap();
            assert_eq!(got, b"replaced");
            got.clear();
            check.open_stream("Added").unwrap().read_to_end(&mut got).unwrap();
            assert_eq!(got, &[0x5a; 4096]);
            got.clear();
            check.open_stream("Sub/item_19").unwrap().read_to_end(&mut got).unwrap();
            assert_eq!(got, b"v19");
        }
    }

    #[test]
    fn difat_chain_over_109_fat_sectors_roundtrips() {
        // 110 FAT sectors in v3 hold 110 * 128 = 14080 sectors (~7.2 MiB).
        let payload = vec![0x3cu8; 110 * 128 * 512];
        let mut ours = CompoundFile::create_with_version(Version::V3, Cursor::new(Vec::new())).unwrap();
        ours.create_new_stream("Huge").unwrap().write_all(&payload).unwrap();
        ours.flush().unwrap();
        let bytes = ours.into_inner().into_inner();
        assert!(rd_u32(&bytes, 44) > 109);
        assert!(rd_u32(&bytes, 72) >= 1);

        let mut back = CompoundFile::open_strict(Cursor::new(&bytes)).unwrap();
        let mut got = Vec::new();
        back.open_stream("Huge").unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got, payload);
    }

    #[test]
    fn case_insensitive_names_and_strict_rejections() {
        let mut cf = CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        cf.create_new_stream("Alpha").unwrap().write_all(b"1").unwrap();
        assert_eq!(cf.create_new_stream("ALPHA").err().unwrap().kind(), ErrorKind::AlreadyExists);
        cf.create_stream("alpha").unwrap().write_all(b"2").unwrap();
        cf.flush().unwrap();
        let bytes = cf.into_inner().into_inner();

        let mut reopened = CompoundFile::open_strict(Cursor::new(&bytes)).unwrap();
        assert_eq!(reopened.entry("AlPhA").unwrap().name(), "Alpha");
        let mut s = reopened.open_stream("ALPHA").unwrap();
        assert_eq!(s.len(), 1);
        let mut b = [0u8; 1];
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"2");

        // Corrupt reserved byte -> open_strict rejects.
        let mut bad_hdr = bytes.clone();
        bad_hdr[10] = 1;
        assert!(CompoundFile::open_strict(Cursor::new(&bad_hdr)).is_err());

        // Corrupt FAT to form a cycle on directory sector 0 -> both open and open_strict reject.
        let fat_sect = rd_u32(&bytes, 76) as usize;
        let mut bad_fat = bytes.clone();
        wr_u32(&mut bad_fat, (fat_sect + 1) * 512, 0);
        assert!(CompoundFile::open(Cursor::new(&bad_fat)).is_err());
        assert!(CompoundFile::open_strict(Cursor::new(&bad_fat)).is_err());

        // Write-only File::create_new handle must succeed without calling read().
        let tmp = std::env::temp_dir().join(format!("ms-cfb-wo-{}.cfb", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let mut f = CompoundFile::create(std::fs::File::create_new(&tmp).unwrap()).unwrap();
        f.create_stream("Only").unwrap().write_all(b"write-only").unwrap();
        f.flush().unwrap();
        drop(f);
        let mut r = CompoundFile::open_strict(std::fs::File::open(&tmp).unwrap()).unwrap();
        let mut out = Vec::new();
        r.open_stream("Only").unwrap().read_to_end(&mut out).unwrap();
        assert_eq!(out, b"write-only");
        let _ = std::fs::remove_file(&tmp);
    }
}
