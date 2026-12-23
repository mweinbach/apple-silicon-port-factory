//! PE32+ parsing helpers for the Alan Wake 2 hybrid loader.
//!
//! Parses DOS/COFF/optional headers, the section table, and the data directories
//! that the loader needs (base relocations, imports, delay-load imports, exports
//! incl. forwarders, TLS, `.pdata`, load config) directly without eager parsing
//! of unrelated tables.
//!
//! Everything here is pure data parsing: no memory mapping, no OS calls, so the
//! crate builds and tests on any host (native arm64 included).

use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashMap;

pub mod consts {
    pub const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;
    pub const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
    pub const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;
    pub const IMAGE_NT_OPTIONAL_HDR32_MAGIC: u16 = 0x010b;
    pub const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020b;
    pub const IMAGE_ROM_OPTIONAL_HDR_MAGIC: u16 = 0x0107;
    pub const IMAGE_FILE_RELOCS_STRIPPED: u16 = 0x0001;
    pub const IMAGE_FILE_DLL: u16 = 0x2000;

    pub const IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE: u16 = 0x0040;

    pub const IMAGE_DIRECTORY_ENTRY_EXPORT: usize = 0;
    pub const IMAGE_DIRECTORY_ENTRY_IMPORT: usize = 1;
    pub const IMAGE_DIRECTORY_ENTRY_RESOURCE: usize = 2;
    pub const IMAGE_DIRECTORY_ENTRY_EXCEPTION: usize = 3;
    pub const IMAGE_DIRECTORY_ENTRY_SECURITY: usize = 4;
    pub const IMAGE_DIRECTORY_ENTRY_BASERELOC: usize = 5;
    pub const IMAGE_DIRECTORY_ENTRY_DEBUG: usize = 6;
    pub const IMAGE_DIRECTORY_ENTRY_TLS: usize = 9;
    pub const IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG: usize = 10;
    pub const IMAGE_DIRECTORY_ENTRY_IAT: usize = 12;
    pub const IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT: usize = 13;
    pub const IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR: usize = 14;

    pub const COMIMAGE_FLAGS_ILONLY: u32 = 0x0000_0001;
    pub const COMIMAGE_FLAGS_32BITREQUIRED: u32 = 0x0000_0002;
    pub const COMIMAGE_FLAGS_IL_LIBRARY: u32 = 0x0000_0004;
    pub const COMIMAGE_FLAGS_STRONGNAMESIGNED: u32 = 0x0000_0008;
    pub const COMIMAGE_FLAGS_NATIVE_ENTRYPOINT: u32 = 0x0000_0010;
    pub const COMIMAGE_FLAGS_TRACKDEBUGDATA: u32 = 0x0001_0000;
    pub const COMIMAGE_FLAGS_32BITPREFERRED: u32 = 0x0002_0000;

    /// ECMA-335 CLI metadata root signature (`"BSJB"` in little-endian).
    pub const CLR_METADATA_SIGNATURE_BSJB: u32 = 0x424A_5342;

    pub const IMAGE_SCN_CNT_CODE: u32 = 0x0000_0020;
    pub const IMAGE_SCN_CNT_UNINITIALIZED_DATA: u32 = 0x0000_0080;
    pub const IMAGE_SCN_MEM_DISCARDABLE: u32 = 0x0200_0000;
    pub const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
    pub const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
    pub const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;

    pub const IMAGE_REL_BASED_ABSOLUTE: u8 = 0;
    pub const IMAGE_REL_BASED_HIGH: u8 = 1;
    pub const IMAGE_REL_BASED_LOW: u8 = 2;
    pub const IMAGE_REL_BASED_HIGHLOW: u8 = 3;
    pub const IMAGE_REL_BASED_HIGHADJ: u8 = 4;
    pub const IMAGE_REL_BASED_DIR64: u8 = 10;

    pub const DLL_PROCESS_DETACH: u32 = 0;
    pub const DLL_PROCESS_ATTACH: u32 = 1;
    pub const DLL_THREAD_ATTACH: u32 = 2;
    pub const DLL_THREAD_DETACH: u32 = 3;
}
use consts::*;

/// How the bytes handed to [`Pe`] are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Raw file on disk: RVAs must be translated through the section table.
    File,
    /// Already mapped image: offset == RVA.
    Mapped,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DataDirectory {
    pub rva: u32,
    pub size: u32,
}

#[derive(Debug, Clone)]
pub struct Section {
    pub name: String,
    pub rva: u32,
    pub virtual_size: u32,
    pub raw_offset: u32,
    pub raw_size: u32,
    pub characteristics: u32,
}

impl Section {
    pub fn is_exec(&self) -> bool {
        self.characteristics & IMAGE_SCN_MEM_EXECUTE != 0
    }
    pub fn is_write(&self) -> bool {
        self.characteristics & IMAGE_SCN_MEM_WRITE != 0
    }
    pub fn is_read(&self) -> bool {
        self.characteristics & IMAGE_SCN_MEM_READ != 0
    }
    /// Size the section occupies in memory (virtual size, or raw size when the
    /// linker left virtual size zero).
    pub fn mem_size(&self) -> u32 {
        if self.virtual_size == 0 {
            self.raw_size
        } else {
            self.virtual_size
        }
    }
    pub fn contains_rva(&self, rva: u32) -> bool {
        rva >= self.rva && rva < self.rva.wrapping_add(self.mem_size().max(self.raw_size))
    }
}

/// The interesting fields of the COFF + optional header.
#[derive(Debug, Clone)]
pub struct Headers {
    pub machine: u16,
    pub characteristics: u16,
    pub image_base: u64,
    pub entry_rva: u32,
    pub section_alignment: u32,
    pub file_alignment: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub subsystem: u16,
    pub dll_characteristics: u16,
    pub stack_reserve: u64,
    pub stack_commit: u64,
    pub heap_reserve: u64,
    pub heap_commit: u64,
    pub major_os_version: u16,
    pub minor_os_version: u16,
    pub data_dirs: [DataDirectory; 16],
}

impl Headers {
    pub fn is_dll(&self) -> bool {
        self.characteristics & IMAGE_FILE_DLL != 0
    }
    pub fn relocs_stripped(&self) -> bool {
        self.characteristics & IMAGE_FILE_RELOCS_STRIPPED != 0
    }
    pub fn dir(&self, idx: usize) -> DataDirectory {
        self.data_dirs[idx]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImportName {
    Name { hint: u16, name: String },
    Ordinal(u16),
}

impl std::fmt::Display for ImportName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportName::Name { name, .. } => f.write_str(name),
            ImportName::Ordinal(o) => write!(f, "#{o}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImportEntry {
    pub name: ImportName,
    /// RVA of the IAT slot the loader must fill.
    pub iat_rva: u32,
}

/// `ImgDelayDescr` (delayimp.h).
#[derive(Debug, Clone, Copy, Default)]
pub struct DelayDescriptor {
    pub attributes: u32,
    pub dll_name_rva: u32,
    pub module_handle_rva: u32,
    pub iat_rva: u32,
    pub int_rva: u32,
    pub bound_iat_rva: u32,
    pub unload_iat_rva: u32,
    pub timestamp: u32,
}

#[derive(Debug, Clone)]
pub struct ImportDll {
    pub dll: String,
    pub entries: Vec<ImportEntry>,
    /// `Some` for delay-load imports.
    pub delay: Option<DelayDescriptor>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportTarget {
    Rva(u32),
    /// `"OTHERDLL.Function"` or `"OTHERDLL.#12"`.
    Forwarder(String),
}

#[derive(Debug, Clone)]
pub struct Export {
    /// Biased ordinal (what `GetProcAddress(h, MAKEINTRESOURCE(n))` takes).
    pub ordinal: u32,
    pub name: Option<String>,
    pub target: ExportTarget,
}

#[derive(Debug, Clone, Default)]
pub struct Exports {
    pub dll_name: String,
    pub ordinal_base: u32,
    pub entries: Vec<Export>,
    by_name: HashMap<String, usize>,
    by_ordinal: HashMap<u32, usize>,
}

impl Exports {
    pub fn by_name(&self, name: &str) -> Option<&Export> {
        self.by_name.get(name).map(|&i| &self.entries[i])
    }
    pub fn by_ordinal(&self, ordinal: u32) -> Option<&Export> {
        self.by_ordinal.get(&ordinal).map(|&i| &self.entries[i])
    }
    pub fn lookup(&self, name: &ImportName) -> Option<&Export> {
        match name {
            ImportName::Name { name, .. } => self.by_name(name),
            ImportName::Ordinal(o) => self.by_ordinal(*o as u32),
        }
    }
    /// Nearest named export at or below `rva` (for symbolizing addresses).
    pub fn nearest(&self, rva: u32) -> Option<(&str, u32)> {
        let mut best: Option<(&str, u32)> = None;
        for e in &self.entries {
            if let (Some(n), ExportTarget::Rva(r)) = (&e.name, &e.target) {
                if *r <= rva && best.map_or(true, |(_, b)| *r > b) {
                    best = Some((n.as_str(), *r));
                }
            }
        }
        best
    }
}

/// `IMAGE_TLS_DIRECTORY64`. Addresses are VAs relative to the *preferred*
/// image base as stored in the file (they are covered by base relocations).
#[derive(Debug, Clone, Copy, Default)]
pub struct TlsDirectory {
    pub start_raw_data_va: u64,
    pub end_raw_data_va: u64,
    pub index_va: u64,
    pub callbacks_va: u64,
    pub size_of_zero_fill: u32,
    pub characteristics: u32,
}

impl TlsDirectory {
    pub fn template_size(&self) -> usize {
        self.end_raw_data_va.saturating_sub(self.start_raw_data_va) as usize
    }
    pub fn block_size(&self) -> usize {
        self.template_size() + self.size_of_zero_fill as usize
    }
}

/// `RUNTIME_FUNCTION` from `.pdata`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct RuntimeFunction {
    pub begin_rva: u32,
    pub end_rva: u32,
    pub unwind_rva: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaseReloc {
    pub rva: u32,
    pub kind: u8,
    /// Signed 16-bit low-word adjustment carried by the companion slot of
    /// `IMAGE_REL_BASED_HIGHADJ` (always 0 for other relocation types).
    pub addend: i16,
}

/// Subset of `IMAGE_LOAD_CONFIG_DIRECTORY64` the loader cares about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoadConfig {
    pub size: u32,
    pub security_cookie_va: u64,
    pub guard_cf_check_function_pointer_va: u64,
    pub guard_cf_dispatch_function_pointer_va: u64,
    pub guard_flags: u32,
    /// `IMAGE_LOAD_CONFIG_DIRECTORY64.VolatileMetadataPointer` (`+0x100`), if present.
    pub volatile_metadata_va: u64,
}

/// One compiler-certified code RVA range `[start_rva, end_rva)` from
/// `IMAGE_VOLATILE_METADATA::VolatileInfoRangeTable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolatileRange {
    pub start_rva: u32,
    pub end_rva: u32,
}

/// Parsed PE `IMAGE_VOLATILE_METADATA` table (`VolatileMetadataPointer`).
///
/// Within any range in [`Self::ranges`], the MSVC compiler (`/volatileMetadata`) certifies
/// that memory accesses NOT listed in [`Self::access_rvas`] (and not explicit `LOCK`/fence
/// instructions) are non-volatile/non-atomic and do not require x86 TSO acquire/release
/// ordering on weakly-ordered architectures.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VolatileMetadata {
    pub version: u32,
    /// Sorted, non-overlapping covered code RVA half-open ranges `[start_rva, end_rva)`.
    pub ranges: Vec<VolatileRange>,
    /// Sorted, deduplicated instruction RVAs that perform volatile/atomic memory accesses.
    pub access_rvas: Vec<u32>,
}

impl VolatileMetadata {
    /// True if no covered code ranges are present.
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// True if instruction `rva` lies inside a compiler-certified covered range.
    #[inline]
    pub fn in_covered_range(&self, rva: u32) -> bool {
        let idx = self.ranges.partition_point(|r| r.start_rva <= rva);
        idx > 0 && rva < self.ranges[idx - 1].end_rva
    }

    /// True if instruction `rva` is explicitly listed in `VolatileAccessTable`.
    #[inline]
    pub fn is_volatile_access(&self, rva: u32) -> bool {
        self.access_rvas.binary_search(&rva).is_ok()
    }

    /// True if TSO ordering may be safely elided for a non-`LOCK` access at `rva`:
    /// inside a covered range AND not listed in `VolatileAccessTable`.
    #[inline]
    pub fn can_elide_tso(&self, rva: u32) -> bool {
        self.in_covered_range(rva) && !self.is_volatile_access(rva)
    }
}

/// Error returned when a file is structurally recognized as a PE image, but is
/// not a 64-bit AMD64 PE32+ image (for example, a 32-bit PE32 `0x10b` DLL or a
/// non-AMD64 PE32+ image such as ARM64 `0xaa64`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrongArchError {
    pub machine: u16,
    pub magic: u16,
}

impl std::fmt::Display for WrongArchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
            write!(
                f,
                "not a PE32+ image (magic 0x{:x}, machine 0x{:x})",
                self.magic, self.machine
            )
        } else {
            write!(
                f,
                "unsupported machine 0x{:x} (expected AMD64 0x{:x})",
                self.machine, IMAGE_FILE_MACHINE_AMD64
            )
        }
    }
}

impl std::error::Error for WrongArchError {}

/// Extract [`WrongArchError`] from anywhere in an `anyhow::Error` chain.
pub fn wrong_arch_error(err: &anyhow::Error) -> Option<WrongArchError> {
    err.chain()
        .find_map(|cause| cause.downcast_ref::<WrongArchError>().copied())
}

/// Result of a fast header-only PE architecture probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeArchProbe {
    /// Valid 64-bit AMD64 PE32+ (`Machine == 0x8664`, `Magic == 0x20b`).
    Amd64Pe32Plus,
    /// Valid PE header, but wrong architecture (PE32 `0x10b`, ROM `0x107`, or non-AMD64 `Machine`).
    WrongArch(WrongArchError),
    /// Not a PE image (missing `MZ`/`PE\0\0`, truncated headers, or missing/unknown optional header).
    NotPe,
}

const MAX_PROBE_LFANEW: usize = 16 * 1024 * 1024;

fn classify_pe_header_prefix(hdr: &[u8; 26]) -> PeArchProbe {
    if &hdr[0..4] != b"PE\0\0" {
        return PeArchProbe::NotPe;
    }
    let machine = u16::from_le_bytes([hdr[4], hdr[5]]);
    let size_of_opt = u16::from_le_bytes([hdr[20], hdr[21]]);
    if size_of_opt < 2 {
        return PeArchProbe::NotPe;
    }
    let magic = u16::from_le_bytes([hdr[24], hdr[25]]);
    if magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC && machine == IMAGE_FILE_MACHINE_AMD64 {
        PeArchProbe::Amd64Pe32Plus
    } else if matches!(
        magic,
        IMAGE_NT_OPTIONAL_HDR32_MAGIC
            | IMAGE_NT_OPTIONAL_HDR64_MAGIC
            | IMAGE_ROM_OPTIONAL_HDR_MAGIC
    ) {
        PeArchProbe::WrongArch(WrongArchError { machine, magic })
    } else {
        PeArchProbe::NotPe
    }
}

/// Fast header-only PE architecture probe on in-memory bytes.
pub fn probe_pe_arch_bytes(data: &[u8]) -> PeArchProbe {
    if data.len() < 0x40 || &data[0..2] != b"MZ" {
        return PeArchProbe::NotPe;
    }
    let lfanew = u32::from_le_bytes(data[0x3C..0x40].try_into().unwrap()) as usize;
    if !(0x40..=MAX_PROBE_LFANEW).contains(&lfanew) {
        return PeArchProbe::NotPe;
    }
    let Some(hdr_slice) = lfanew.checked_add(26).and_then(|end| data.get(lfanew..end)) else {
        return PeArchProbe::NotPe;
    };
    classify_pe_header_prefix(hdr_slice.try_into().unwrap())
}

/// Fast header-only PE architecture probe on a file on disk (reads at most 90 header bytes).
pub fn probe_pe_arch_file(path: &std::path::Path) -> std::io::Result<PeArchProbe> {
    probe_pe_arch_open(&mut std::fs::File::open(path)?)
}

/// Probe an already opened image without resolving its pathname again.
/// Reads from the start of the file and advances the file position.
pub fn probe_pe_arch_open(f: &mut std::fs::File) -> std::io::Result<PeArchProbe> {
    use std::io::{ErrorKind, Read, Seek, SeekFrom};

    let meta = f.metadata()?;
    if !meta.is_file() {
        return Ok(PeArchProbe::NotPe);
    }
    let file_len = meta.len();
    if file_len < 0x40 + 26 {
        return Ok(PeArchProbe::NotPe);
    }
    let mut dos = [0u8; 64];
    f.rewind()?;
    match f.read_exact(&mut dos) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(PeArchProbe::NotPe),
        Err(e) => return Err(e),
    }
    if &dos[0..2] != b"MZ" {
        return Ok(PeArchProbe::NotPe);
    }
    let lfanew = u32::from_le_bytes(dos[0x3C..0x40].try_into().unwrap()) as u64;
    if lfanew < 0x40 || lfanew > MAX_PROBE_LFANEW as u64 {
        return Ok(PeArchProbe::NotPe);
    }
    let Some(hdr_end) = lfanew.checked_add(26) else {
        return Ok(PeArchProbe::NotPe);
    };
    if hdr_end > file_len {
        return Ok(PeArchProbe::NotPe);
    }
    f.seek(SeekFrom::Start(lfanew))?;
    let mut hdr = [0u8; 26];
    match f.read_exact(&mut hdr) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(PeArchProbe::NotPe),
        Err(e) => return Err(e),
    }
    Ok(classify_pe_header_prefix(&hdr))
}

/// A parsed PE32+ image (borrowing the bytes).
pub struct Pe<'a> {
    data: &'a [u8],
    layout: Layout,
    pub headers: Headers,
    pub sections: Vec<Section>,
}

fn rd_u16(d: &[u8], o: usize) -> Result<u16> {
    o.checked_add(2)
        .and_then(|end| d.get(o..end))
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| anyhow!("read u16 out of bounds at 0x{o:x}"))
}
fn rd_u32(d: &[u8], o: usize) -> Result<u32> {
    o.checked_add(4)
        .and_then(|end| d.get(o..end))
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| anyhow!("read u32 out of bounds at 0x{o:x}"))
}
fn rd_u64(d: &[u8], o: usize) -> Result<u64> {
    o.checked_add(8)
        .and_then(|end| d.get(o..end))
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| anyhow!("read u64 out of bounds at 0x{o:x}"))
}

const SIZEOF_DOS_HEADER: usize = 0x40;
const SIZEOF_COFF_HEADER: usize = 20;
const SIZEOF_SECTION_HEADER: usize = 40;
const SIZEOF_COFF_SYMBOL: usize = 18;

struct ParsedCoff {
    machine: u16,
    number_of_sections: u16,
    pointer_to_symbol_table: u32,
    number_of_symbols: u32,
    size_of_optional_header: u16,
    characteristics: u16,
    opt_off: usize,
    opt_magic: Option<u16>,
}

fn parse_coff(data: &[u8]) -> Result<ParsedCoff> {
    if data.len() < SIZEOF_DOS_HEADER || rd_u16(data, 0)? != 0x5a4d {
        bail!("PE header: missing or truncated MZ DOS header");
    }
    let pe_off = rd_u32(data, 0x3c)? as usize;
    if pe_off < SIZEOF_DOS_HEADER {
        bail!("PE header: e_lfanew (0x{pe_off:x}) overlaps DOS header");
    }
    let sig = rd_u32(data, pe_off).context("PE header: truncated signature")?;
    if sig != 0x0000_4550 {
        bail!("PE header: invalid PE signature 0x{sig:08x}");
    }
    let coff_off = pe_off
        .checked_add(4)
        .ok_or_else(|| anyhow!("PE header: offset overflow"))?;
    let opt_off = coff_off
        .checked_add(SIZEOF_COFF_HEADER)
        .ok_or_else(|| anyhow!("PE header: offset overflow"))?;
    if opt_off > data.len() {
        bail!("PE header: truncated COFF header");
    }
    let size_of_optional_header = rd_u16(data, coff_off + 16)?;
    let opt_magic = if size_of_optional_header > 0 {
        let magic = rd_u16(data, opt_off).context("PE header: truncated optional header magic")?;
        if !matches!(
            magic,
            IMAGE_NT_OPTIONAL_HDR32_MAGIC | IMAGE_NT_OPTIONAL_HDR64_MAGIC
        ) {
            bail!("PE header: unsupported optional header magic 0x{magic:04x}");
        }
        let min_opt = if magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC {
            112
        } else {
            96
        };
        if opt_off.checked_add(min_opt).is_none_or(|end| end > data.len()) {
            bail!("PE header: truncated optional header");
        }
        Some(magic)
    } else {
        None
    };
    Ok(ParsedCoff {
        machine: rd_u16(data, coff_off)?,
        number_of_sections: rd_u16(data, coff_off + 2)?,
        pointer_to_symbol_table: rd_u32(data, coff_off + 8)?,
        number_of_symbols: rd_u32(data, coff_off + 12)?,
        size_of_optional_header,
        characteristics: rd_u16(data, coff_off + 18)?,
        opt_off,
        opt_magic,
    })
}

fn decode_coff_b64_offset(raw: &[u8]) -> Option<usize> {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let mut acc = 0usize;
    for &b in &raw[..end] {
        let d = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as usize;
        acc = acc.checked_shl(6)?.checked_add(d)?;
    }
    Some(acc)
}

fn parse_section_name(data: &[u8], raw: &[u8; 8], strtab_off: usize) -> Result<String> {
    if raw[0] == b'/' && strtab_off != 0 {
        let idx = if raw[1] == b'/' {
            decode_coff_b64_offset(&raw[2..])
                .ok_or_else(|| anyhow!("PE section table: invalid indirect section name"))?
        } else {
            let end = raw[1..].iter().position(|&b| b == 0).unwrap_or(7);
            std::str::from_utf8(&raw[1..1 + end])
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or_else(|| anyhow!("PE section table: invalid indirect section name"))?
        };
        let start = strtab_off
            .checked_add(idx)
            .ok_or_else(|| anyhow!("PE section table: string table offset overflow"))?;
        let tail = data
            .get(start..)
            .ok_or_else(|| anyhow!("PE section table: string table offset out of bounds"))?;
        let nul = tail
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| anyhow!("PE section table: unterminated string table entry"))?;
        return Ok(String::from_utf8_lossy(&tail[..nul]).into_owned());
    }
    let nul = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    Ok(String::from_utf8_lossy(&raw[..nul]).into_owned())
}

fn parse_sections(data: &[u8], coff: &ParsedCoff) -> Result<Vec<Section>> {
    let nsections = coff.number_of_sections as usize;
    let start = coff
        .opt_off
        .checked_add(coff.size_of_optional_header as usize)
        .ok_or_else(|| anyhow!("PE section table: offset overflow"))?;
    let total = nsections
        .checked_mul(SIZEOF_SECTION_HEADER)
        .ok_or_else(|| anyhow!("PE section table: size overflow"))?;
    if start.checked_add(total).is_none_or(|end| end > data.len()) {
        bail!("PE section table: truncated ({nsections} sections at 0x{start:x})");
    }
    let strtab_off = if coff.pointer_to_symbol_table != 0 {
        (coff.pointer_to_symbol_table as usize).saturating_add(
            (coff.number_of_symbols as usize).saturating_mul(SIZEOF_COFF_SYMBOL),
        )
    } else {
        0
    };
    let mut sections = Vec::with_capacity(nsections);
    for i in 0..nsections {
        let o = start + i * SIZEOF_SECTION_HEADER;
        let raw_name: [u8; 8] = data[o..o + 8].try_into().unwrap();
        sections.push(Section {
            name: parse_section_name(data, &raw_name, strtab_off)?,
            virtual_size: rd_u32(data, o + 8)?,
            rva: rd_u32(data, o + 12)?,
            raw_size: rd_u32(data, o + 16)?,
            raw_offset: rd_u32(data, o + 20)?,
            characteristics: rd_u32(data, o + 36)?,
        });
    }
    Ok(sections)
}

impl<'a> Pe<'a> {
    /// Parse a PE file as laid out on disk.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        Self::parse_with_layout(data, Layout::File)
    }

    /// Parse an image that has already been mapped (offset == RVA).
    pub fn parse_mapped(data: &'a [u8]) -> Result<Self> {
        Self::parse_with_layout(data, Layout::Mapped)
    }

    pub fn parse_with_layout(data: &'a [u8], layout: Layout) -> Result<Self> {
        let coff = parse_coff(data)?;
        let magic = coff
            .opt_magic
            .ok_or_else(|| anyhow!("PE has no optional header"))?;
        if magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC || coff.machine != IMAGE_FILE_MACHINE_AMD64 {
            return Err(WrongArchError {
                machine: coff.machine,
                magic,
            }
            .into());
        }
        let opt_off = coff.opt_off;
        // PE32+ optional header: data directories start at +112.
        let nrva = (rd_u32(data, opt_off + 108)? as usize).min(16);
        let mut data_dirs = [DataDirectory::default(); 16];
        for (i, dd) in data_dirs.iter_mut().enumerate().take(nrva) {
            let o = opt_off + 112 + i * 8;
            *dd = DataDirectory {
                rva: rd_u32(data, o)?,
                size: rd_u32(data, o + 4)?,
            };
        }
        let headers = Headers {
            machine: coff.machine,
            characteristics: coff.characteristics,
            image_base: rd_u64(data, opt_off + 24)?,
            entry_rva: rd_u32(data, opt_off + 16)?,
            section_alignment: rd_u32(data, opt_off + 32)?,
            file_alignment: rd_u32(data, opt_off + 36)?,
            size_of_image: rd_u32(data, opt_off + 56)?,
            size_of_headers: rd_u32(data, opt_off + 60)?,
            subsystem: rd_u16(data, opt_off + 68)?,
            dll_characteristics: rd_u16(data, opt_off + 70)?,
            stack_reserve: rd_u64(data, opt_off + 72)?,
            stack_commit: rd_u64(data, opt_off + 80)?,
            heap_reserve: rd_u64(data, opt_off + 88)?,
            heap_commit: rd_u64(data, opt_off + 96)?,
            major_os_version: rd_u16(data, opt_off + 40)?,
            minor_os_version: rd_u16(data, opt_off + 42)?,
            data_dirs,
        };
        let sections = parse_sections(data, &coff)?;
        Ok(Pe {
            data,
            layout,
            headers,
            sections,
        })
    }

    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    pub fn section_for_rva(&self, rva: u32) -> Option<&Section> {
        self.sections.iter().find(|s| s.contains_rva(rva))
    }

    /// Translate an RVA to an offset into `data`.
    pub fn rva_to_offset(&self, rva: u32) -> Option<usize> {
        match self.layout {
            Layout::Mapped => ((rva as usize) < self.data.len()).then_some(rva as usize),
            Layout::File => {
                if rva < self.headers.size_of_headers {
                    return Some(rva as usize);
                }
                let s = self
                    .sections
                    .iter()
                    .find(|s| rva >= s.rva && rva < s.rva.saturating_add(s.raw_size.max(s.virtual_size)))?;
                let delta = rva - s.rva;
                if delta >= s.raw_size {
                    return None; // in the zero-filled tail; not backed by file data
                }
                (s.raw_offset as usize).checked_add(delta as usize)
            }
        }
    }

    /// Bytes at `rva` (up to `len`), or an error if not file-backed.
    pub fn bytes_at(&self, rva: u32, len: usize) -> Result<&'a [u8]> {
        let o = self
            .rva_to_offset(rva)
            .ok_or_else(|| anyhow!("rva 0x{rva:x} not backed by file data"))?;
        o.checked_add(len)
            .and_then(|end| self.data.get(o..end))
            .ok_or_else(|| anyhow!("rva 0x{rva:x}+0x{len:x} out of bounds"))
    }

    pub fn u16_at(&self, rva: u32) -> Result<u16> {
        rd_u16(self.bytes_at(rva, 2)?, 0)
    }
    pub fn u32_at(&self, rva: u32) -> Result<u32> {
        rd_u32(self.bytes_at(rva, 4)?, 0)
    }
    pub fn u64_at(&self, rva: u32) -> Result<u64> {
        rd_u64(self.bytes_at(rva, 8)?, 0)
    }

    /// NUL-terminated ASCII string at `rva`.
    pub fn cstr_at(&self, rva: u32) -> Result<String> {
        let o = self
            .rva_to_offset(rva)
            .ok_or_else(|| anyhow!("string rva 0x{rva:x} not mapped"))?;
        let tail = &self.data[o..];
        let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
        Ok(String::from_utf8_lossy(&tail[..end]).into_owned())
    }

    fn va_to_rva(&self, va: u64) -> Result<u32> {
        va.checked_sub(self.headers.image_base)
            .filter(|r| *r < self.headers.size_of_image as u64)
            .map(|r| r as u32)
            .ok_or_else(|| anyhow!("VA 0x{va:x} outside image"))
    }

    /// Return a contiguous slice of `len` bytes at `rva` only when the entire range lies inside
    /// a single file-backed region (headers or one section's `raw_size`, or the mapped image).
    fn contiguous_bytes_at(&self, rva: u32, len: usize) -> Option<&'a [u8]> {
        match self.layout {
            Layout::Mapped => {
                let o = rva as usize;
                self.data.get(o..o.checked_add(len)?)
            }
            Layout::File => {
                let len32 = u32::try_from(len).ok()?;
                let end_rva = rva.checked_add(len32)?;
                if end_rva <= self.headers.size_of_headers {
                    let o = rva as usize;
                    return self.data.get(o..o.checked_add(len)?);
                }
                let s = self
                    .sections
                    .iter()
                    .find(|s| rva >= s.rva && rva < s.rva.saturating_add(s.raw_size.max(s.virtual_size)))?;
                let delta = rva - s.rva;
                if delta.checked_add(len32)? > s.raw_size {
                    return None;
                }
                let o = (s.raw_offset as usize).checked_add(delta as usize)?;
                self.data.get(o..o.checked_add(len)?)
            }
        }
    }

    // ---------------------------------------------------------------- relocs

    /// Visit each base relocation (`IMAGE_REL_BASED_ABSOLUTE` padding skipped). Returning
    /// `false` stops iteration early and makes this method return `Ok(false)`.
    pub fn try_for_each_relocation(&self, mut f: impl FnMut(BaseReloc) -> bool) -> Result<bool> {
        let dir = self.headers.dir(IMAGE_DIRECTORY_ENTRY_BASERELOC);
        if dir.rva == 0 || dir.size == 0 {
            return Ok(true);
        }
        let mut pos = 0u32;
        while let Some(hdr_end) = pos.checked_add(8) {
            if hdr_end > dir.size {
                break;
            }
            let block_rva = dir
                .rva
                .checked_add(pos)
                .ok_or_else(|| anyhow!("base relocation block RVA overflow at +0x{pos:x}"))?;
            let (page, block) = if let Some(hdr) = self.contiguous_bytes_at(block_rva, 8) {
                (
                    u32::from_le_bytes(hdr[0..4].try_into().unwrap()),
                    u32::from_le_bytes(hdr[4..8].try_into().unwrap()),
                )
            } else {
                (self.u32_at(block_rva)?, self.u32_at(block_rva + 4)?)
            };
            let avail = dir.size - pos;
            if block < 8 || block > avail {
                break;
            }
            let n = ((block - 8) / 2) as usize;
            let entries_rva = block_rva + 8;
            let entries = self.contiguous_bytes_at(entries_rva, n * 2);
            let mut i = 0usize;
            while i < n {
                let e = if let Some(buf) = entries {
                    u16::from_le_bytes([buf[i * 2], buf[i * 2 + 1]])
                } else {
                    self.u16_at(entries_rva + (i as u32) * 2)?
                };
                i += 1;
                let kind = (e >> 12) as u8;
                if kind == IMAGE_REL_BASED_ABSOLUTE {
                    continue;
                }
                let addend = if kind == IMAGE_REL_BASED_HIGHADJ {
                    if i >= n {
                        bail!("truncated IMAGE_REL_BASED_HIGHADJ entry at reloc +0x{pos:x}");
                    }
                    let extra = if let Some(buf) = entries {
                        u16::from_le_bytes([buf[i * 2], buf[i * 2 + 1]])
                    } else {
                        self.u16_at(entries_rva + (i as u32) * 2)?
                    };
                    i += 1;
                    extra as i16
                } else {
                    0
                };
                if !f(BaseReloc {
                    rva: page.wrapping_add((e & 0xfff) as u32),
                    kind,
                    addend,
                }) {
                    return Ok(false);
                }
            }
            pos += block;
        }
        Ok(true)
    }

    /// All base relocations (`IMAGE_REL_BASED_ABSOLUTE` padding entries skipped).
    pub fn relocations(&self) -> Result<Vec<BaseReloc>> {
        let dir = self.headers.dir(IMAGE_DIRECTORY_ENTRY_BASERELOC);
        if dir.rva == 0 || dir.size == 0 {
            return Ok(Vec::new());
        }
        let est = ((dir.size as usize) / 2).min(self.data.len() / 2);
        let mut out = Vec::with_capacity(est);
        self.try_for_each_relocation(|r| {
            out.push(r);
            true
        })?;
        Ok(out)
    }

    // ---------------------------------------------------------------- imports

    fn read_thunk_list(&self, int_rva: u32, iat_rva: u32) -> Result<Vec<ImportEntry>> {
        let mut out = Vec::new();
        // Some linkers leave the INT (OriginalFirstThunk) zero; fall back to the IAT.
        let names_rva = if int_rva != 0 { int_rva } else { iat_rva };
        for i in 0.. {
            let thunk = self.u64_at(names_rva + i * 8)?;
            if thunk == 0 {
                break;
            }
            let name = if thunk & (1 << 63) != 0 {
                ImportName::Ordinal((thunk & 0xffff) as u16)
            } else {
                let hn = (thunk & 0x7fff_ffff) as u32;
                ImportName::Name {
                    hint: self.u16_at(hn)?,
                    name: self.cstr_at(hn + 2)?,
                }
            };
            out.push(ImportEntry {
                name,
                iat_rva: iat_rva + i * 8,
            });
        }
        Ok(out)
    }

    /// Regular (eagerly bound) imports.
    pub fn imports(&self) -> Result<Vec<ImportDll>> {
        let dir = self.headers.dir(IMAGE_DIRECTORY_ENTRY_IMPORT);
        let mut out = Vec::new();
        if dir.rva == 0 {
            return Ok(out);
        }
        for i in 0.. {
            let d = dir.rva + i * 20;
            let int_rva = self.u32_at(d)?;
            let name_rva = self.u32_at(d + 12)?;
            let iat_rva = self.u32_at(d + 16)?;
            if int_rva == 0 && name_rva == 0 && iat_rva == 0 {
                break;
            }
            let dll = self.cstr_at(name_rva)?;
            let entries = self
                .read_thunk_list(int_rva, iat_rva)
                .with_context(|| format!("imports of {dll}"))?;
            out.push(ImportDll {
                dll,
                entries,
                delay: None,
            });
        }
        Ok(out)
    }

    /// Delay-load imports (`IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT`).
    pub fn delay_imports(&self) -> Result<Vec<ImportDll>> {
        let dir = self.headers.dir(IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT);
        let mut out = Vec::new();
        if dir.rva == 0 {
            return Ok(out);
        }
        for i in 0.. {
            let d = dir.rva + i * 32;
            let desc = DelayDescriptor {
                attributes: self.u32_at(d)?,
                dll_name_rva: self.u32_at(d + 4)?,
                module_handle_rva: self.u32_at(d + 8)?,
                iat_rva: self.u32_at(d + 12)?,
                int_rva: self.u32_at(d + 16)?,
                bound_iat_rva: self.u32_at(d + 20)?,
                unload_iat_rva: self.u32_at(d + 24)?,
                timestamp: self.u32_at(d + 28)?,
            };
            if desc.dll_name_rva == 0 {
                break;
            }
            if desc.attributes & 1 == 0 {
                // Pre-VC7 delay descriptors use VAs; never seen in x64 binaries.
                bail!("VA-based (attributes=0) delay import descriptor unsupported");
            }
            let dll = self.cstr_at(desc.dll_name_rva)?;
            let entries = self
                .read_thunk_list(desc.int_rva, desc.iat_rva)
                .with_context(|| format!("delay imports of {dll}"))?;
            out.push(ImportDll {
                dll,
                entries,
                delay: Some(desc),
            });
        }
        Ok(out)
    }

    // ---------------------------------------------------------------- exports

    pub fn exports(&self) -> Result<Exports> {
        let dir = self.headers.dir(IMAGE_DIRECTORY_ENTRY_EXPORT);
        let mut ex = Exports::default();
        if dir.rva == 0 {
            return Ok(ex);
        }
        let d = dir.rva;
        ex.dll_name = self.cstr_at(self.u32_at(d + 12)?).unwrap_or_default();
        ex.ordinal_base = self.u32_at(d + 16)?;
        let n_funcs = self.u32_at(d + 20)?;
        let n_names = self.u32_at(d + 24)?;
        let funcs = self.u32_at(d + 28)?;
        let names = self.u32_at(d + 32)?;
        let ords = self.u32_at(d + 36)?;
        let names_len = (n_names as usize).checked_mul(4);
        let ords_len = (n_names as usize).checked_mul(2);
        let funcs_len = (n_funcs as usize).checked_mul(4);
        let names_buf = names_len.and_then(|l| self.contiguous_bytes_at(names, l));
        let ords_buf = ords_len.and_then(|l| self.contiguous_bytes_at(ords, l));
        let funcs_buf = funcs_len.and_then(|l| self.contiguous_bytes_at(funcs, l));
        let cap_names = (n_names as usize).min(self.data.len() / 6);
        let cap_funcs = (n_funcs as usize).min(self.data.len() / 4);
        let mut names_by_index: HashMap<u32, Vec<String>> = HashMap::with_capacity(cap_names);
        for i in 0..n_names {
            let iu = i as usize;
            let name_rva = if let Some(b) = names_buf {
                u32::from_le_bytes(b[iu * 4..iu * 4 + 4].try_into().unwrap())
            } else {
                self.u32_at(names + i * 4)?
            };
            let name = self.cstr_at(name_rva)?;
            let idx = if let Some(b) = ords_buf {
                u16::from_le_bytes([b[iu * 2], b[iu * 2 + 1]]) as u32
            } else {
                self.u16_at(ords + i * 2)? as u32
            };
            names_by_index.entry(idx).or_default().push(name);
        }
        ex.entries.reserve(cap_funcs);
        ex.by_ordinal.reserve(cap_funcs);
        ex.by_name.reserve(cap_names);
        for i in 0..n_funcs {
            let iu = i as usize;
            let rva = if let Some(b) = funcs_buf {
                u32::from_le_bytes(b[iu * 4..iu * 4 + 4].try_into().unwrap())
            } else {
                self.u32_at(funcs + i * 4)?
            };
            if rva == 0 {
                continue;
            }
            let target = if rva >= dir.rva && rva < dir.rva + dir.size {
                ExportTarget::Forwarder(self.cstr_at(rva)?)
            } else {
                ExportTarget::Rva(rva)
            };
            let aliases = names_by_index.remove(&i).unwrap_or_default();
            let e = Export {
                ordinal: ex.ordinal_base + i,
                name: aliases.first().cloned(),
                target,
            };
            let idx = ex.entries.len();
            for n in aliases {
                ex.by_name.insert(n, idx);
            }
            ex.by_ordinal.insert(e.ordinal, idx);
            ex.entries.push(e);
        }
        Ok(ex)
    }

    // ---------------------------------------------------------------- TLS

    pub fn tls(&self) -> Result<Option<TlsDirectory>> {
        let dir = self.headers.dir(IMAGE_DIRECTORY_ENTRY_TLS);
        if dir.rva == 0 {
            return Ok(None);
        }
        let d = dir.rva;
        Ok(Some(TlsDirectory {
            start_raw_data_va: self.u64_at(d)?,
            end_raw_data_va: self.u64_at(d + 8)?,
            index_va: self.u64_at(d + 16)?,
            callbacks_va: self.u64_at(d + 24)?,
            size_of_zero_fill: self.u32_at(d + 32)?,
            characteristics: self.u32_at(d + 36)?,
        }))
    }

    /// RVAs of the TLS callbacks as stored in the file (VA - preferred base).
    pub fn tls_callback_rvas(&self) -> Result<Vec<u32>> {
        let Some(tls) = self.tls()? else {
            return Ok(Vec::new());
        };
        if tls.callbacks_va == 0 {
            return Ok(Vec::new());
        }
        let arr = self.va_to_rva(tls.callbacks_va)?;
        let mut out = Vec::new();
        for i in 0.. {
            let cb = self.u64_at(arr + i * 8)?;
            if cb == 0 {
                break;
            }
            out.push(self.va_to_rva(cb)?);
        }
        Ok(out)
    }

    /// Raw TLS template bytes (the initialized part, without zero fill).
    pub fn tls_template(&self) -> Result<Option<&'a [u8]>> {
        let Some(tls) = self.tls()? else {
            return Ok(None);
        };
        if tls.template_size() == 0 {
            return Ok(Some(&[]));
        }
        let rva = self.va_to_rva(tls.start_raw_data_va)?;
        Ok(Some(self.bytes_at(rva, tls.template_size())?))
    }

    // ---------------------------------------------------------------- .pdata

    pub fn runtime_functions(&self) -> Result<Vec<RuntimeFunction>> {
        let dir = self.headers.dir(IMAGE_DIRECTORY_ENTRY_EXCEPTION);
        let mut out = Vec::with_capacity(dir.size as usize / 12);
        for i in 0..dir.size / 12 {
            let o = dir.rva + i * 12;
            out.push(RuntimeFunction {
                begin_rva: self.u32_at(o)?,
                end_rva: self.u32_at(o + 4)?,
                unwind_rva: self.u32_at(o + 8)?,
            });
        }
        Ok(out)
    }

    // ---------------------------------------------------------------- load config

    pub fn load_config(&self) -> Result<Option<LoadConfig>> {
        let dir = self.headers.dir(IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG);
        if dir.rva == 0 {
            return Ok(None);
        }
        let d = dir.rva;
        let size = self.u32_at(d)?;
        let get = |off: u32| -> u64 {
            if off.checked_add(8).is_some_and(|e| e <= size) {
                self.u64_at(d + off).unwrap_or(0)
            } else {
                0
            }
        };
        Ok(Some(LoadConfig {
            size,
            security_cookie_va: get(0x58),
            guard_cf_check_function_pointer_va: get(0x70),
            guard_cf_dispatch_function_pointer_va: get(0x78),
            guard_flags: if 0x90 + 4 <= size {
                self.u32_at(d + 0x90).unwrap_or(0)
            } else {
                0
            },
            volatile_metadata_va: get(0x100),
        }))
    }

    /// Parse `IMAGE_VOLATILE_METADATA` referenced by
    /// `IMAGE_LOAD_CONFIG_DIRECTORY64.VolatileMetadataPointer` (`+0x100`), if present.
    pub fn volatile_metadata(&self) -> Result<Option<VolatileMetadata>> {
        let Some(lc) = self.load_config()? else {
            return Ok(None);
        };
        if lc.volatile_metadata_va == 0 {
            return Ok(None);
        }
        let vm_rva = match self.va_to_rva(lc.volatile_metadata_va) {
            Ok(r) => r,
            Err(_) if self.layout == Layout::Mapped => {
                let mapped_base = self.data.as_ptr() as u64;
                let Some(rel) = lc
                    .volatile_metadata_va
                    .checked_sub(mapped_base)
                    .filter(|&r| (r as usize) < self.data.len())
                else {
                    return Ok(None);
                };
                rel as u32
            }
            Err(_) => return Ok(None),
        };
        let hdr = match self.bytes_at(vm_rva, 24) {
            Ok(b) => b,
            Err(_) => return Ok(None),
        };
        let vm_size = rd_u32(hdr, 0)?;
        if vm_size < 24 {
            return Ok(None);
        }
        let version = rd_u32(hdr, 4)?;
        let access_rva = rd_u32(hdr, 8)?;
        let access_size = rd_u32(hdr, 12)?;
        let range_rva = rd_u32(hdr, 16)?;
        let range_size = rd_u32(hdr, 20)?;

        let mut ranges = Vec::new();
        if range_rva != 0 && range_size >= 8 {
            if range_size % 8 != 0 {
                return Ok(None);
            }
            let Ok(rbytes) = self.bytes_at(range_rva, range_size as usize) else {
                return Ok(None);
            };
            ranges.reserve((range_size / 8) as usize);
            for chunk in rbytes.chunks_exact(8) {
                let start_rva = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
                let len = u32::from_le_bytes(chunk[4..8].try_into().unwrap());
                if len == 0 {
                    continue;
                }
                let end_rva = start_rva.saturating_add(len);
                if end_rva > start_rva {
                    ranges.push(VolatileRange { start_rva, end_rva });
                }
            }
            ranges.sort_unstable_by_key(|r| (r.start_rva, r.end_rva));
            // Coalesce overlapping/adjacent ranges so binary search is strictly monotone.
            let mut merged: Vec<VolatileRange> = Vec::with_capacity(ranges.len());
            for r in ranges {
                if let Some(last) = merged.last_mut() {
                    if r.start_rva <= last.end_rva {
                        last.end_rva = last.end_rva.max(r.end_rva);
                        continue;
                    }
                }
                merged.push(r);
            }
            ranges = merged;
        }

        let mut access_rvas = Vec::new();
        if access_rva != 0 && access_size >= 4 {
            if access_size % 4 != 0 {
                return Ok(None);
            }
            let Ok(abytes) = self.bytes_at(access_rva, access_size as usize) else {
                return Ok(None);
            };
            access_rvas.reserve((access_size / 4) as usize);
            for chunk in abytes.chunks_exact(4) {
                access_rvas.push(u32::from_le_bytes(chunk.try_into().unwrap()));
            }
            access_rvas.sort_unstable();
            access_rvas.dedup();
        }

        Ok(Some(VolatileMetadata {
            version,
            ranges,
            access_rvas,
        }))
    }

    // ---------------------------------------------------------------- CLR / .NET

    /// Parse `IMAGE_COR20_HEADER` (`IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR`, index 14)
    /// if this PE is a `.NET` / CLR / Mono assembly.
    pub fn clr_header(&self) -> Result<Option<ClrHeader>> {
        let dir = self.headers.dir(IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR);
        if dir.rva == 0 || dir.size < 72 {
            return Ok(None);
        }
        let b = self.bytes_at(dir.rva, 72)?;
        ClrHeader::from_bytes(b).map(Some)
    }

    /// Parse the ECMA-335 `BSJB` metadata root pointed to by `IMAGE_COR20_HEADER.MetaData`.
    pub fn clr_metadata(&self) -> Result<Option<ClrMetadata>> {
        let Some(clr) = self.clr_header()? else {
            return Ok(None);
        };
        if clr.metadata.rva == 0 || clr.metadata.size < 16 {
            return Ok(None);
        }
        let len = (clr.metadata.size as usize).min(4096);
        let Some(off) = self.rva_to_offset(clr.metadata.rva) else {
            return Ok(None);
        };
        let avail = self.data.len().saturating_sub(off).min(len);
        ClrMetadata::from_bytes(&self.data[off..off + avail]).map(Some)
    }
}

/// `IMAGE_COR20_HEADER` (72 bytes) from `IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClrHeader {
    pub cb: u32,
    pub major_runtime_version: u16,
    pub minor_runtime_version: u16,
    pub metadata: DataDirectory,
    pub flags: u32,
    pub entry_point_token_or_rva: u32,
    pub resources: DataDirectory,
    pub strong_name_signature: DataDirectory,
    pub code_manager_table: DataDirectory,
    pub vtable_fixups: DataDirectory,
    pub export_address_table_jumps: DataDirectory,
    /// Non-zero for `.NET` ReadyToRun (`R2R`) or NGen images containing precompiled machine code.
    pub managed_native_header: DataDirectory,
}

impl ClrHeader {
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.len() < 72 {
            bail!("IMAGE_COR20_HEADER too short ({} < 72 bytes)", b.len());
        }
        let dd = |off: usize| -> Result<DataDirectory> {
            Ok(DataDirectory {
                rva: rd_u32(b, off)?,
                size: rd_u32(b, off + 4)?,
            })
        };
        Ok(Self {
            cb: rd_u32(b, 0)?,
            major_runtime_version: rd_u16(b, 4)?,
            minor_runtime_version: rd_u16(b, 6)?,
            metadata: dd(8)?,
            flags: rd_u32(b, 16)?,
            entry_point_token_or_rva: rd_u32(b, 20)?,
            resources: dd(24)?,
            strong_name_signature: dd(32)?,
            code_manager_table: dd(40)?,
            vtable_fixups: dd(48)?,
            export_address_table_jumps: dd(56)?,
            managed_native_header: dd(64)?,
        })
    }

    pub fn is_il_only(&self) -> bool {
        self.flags & COMIMAGE_FLAGS_ILONLY != 0
    }

    pub fn is_32bit_required(&self) -> bool {
        (self.flags & COMIMAGE_FLAGS_32BITREQUIRED != 0)
            && (self.flags & COMIMAGE_FLAGS_32BITPREFERRED == 0)
    }

    pub fn is_32bit_preferred(&self) -> bool {
        (self.flags & COMIMAGE_FLAGS_32BITREQUIRED != 0)
            && (self.flags & COMIMAGE_FLAGS_32BITPREFERRED != 0)
    }

    pub fn is_strong_name_signed(&self) -> bool {
        self.flags & COMIMAGE_FLAGS_STRONGNAMESIGNED != 0
    }

    pub fn is_ready_to_run(&self) -> bool {
        self.managed_native_header.rva != 0 && self.managed_native_header.size != 0
    }

    pub fn has_native_vtable_fixups(&self) -> bool {
        self.vtable_fixups.rva != 0 && self.vtable_fixups.size != 0
    }

    /// Classify how this `.NET` / CLR assembly should be executed on Apple Silicon.
    pub fn execution_mode(&self, machine: u16) -> ClrExecutionMode {
        if self.is_ready_to_run() {
            ClrExecutionMode::ReadyToRunHybrid
        } else if !self.is_il_only() || self.has_native_vtable_fixups() {
            ClrExecutionMode::MixedModeX64
        } else if self.is_32bit_required() && machine == IMAGE_FILE_MACHINE_I386 {
            ClrExecutionMode::Il32BitOnly
        } else {
            ClrExecutionMode::PureIlAnyCpu
        }
    }
}

/// ECMA-335 II.24.2.1 CLI Metadata Root (`"BSJB"` header).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClrMetadata {
    pub major_version: u16,
    pub minor_version: u16,
    /// Standard runtime version string, e.g. `"v4.0.30319"` or `"v2.0.50727"`.
    pub version_string: String,
    /// Metadata stream names (`"#~"`, `"#Strings"`, `"#US"`, `"#GUID"`, `"#Blob"`, `"#Pdb"`).
    pub streams: Vec<String>,
}

impl ClrMetadata {
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.len() < 16 {
            bail!("CLR metadata root too short ({} < 16 bytes)", b.len());
        }
        let sig = rd_u32(b, 0)?;
        if sig != CLR_METADATA_SIGNATURE_BSJB {
            bail!("invalid CLR metadata signature 0x{sig:08x} (expected BSJB 0x424a5342)");
        }
        let major_version = rd_u16(b, 4)?;
        let minor_version = rd_u16(b, 6)?;
        let ver_len = rd_u32(b, 12)? as usize;
        if 16 + ver_len > b.len() {
            bail!("CLR metadata version string length {ver_len} exceeds buffer");
        }
        let raw_ver = &b[16..16 + ver_len];
        let end = raw_ver.iter().position(|&c| c == 0).unwrap_or(raw_ver.len());
        let version_string = String::from_utf8_lossy(&raw_ver[..end]).into_owned();

        // Align to 4-byte boundary after version string, then read Flags (u16) + Streams (u16)
        let aligned = (16 + ver_len + 3) & !3;
        let mut streams = Vec::new();
        if aligned + 4 <= b.len() {
            let n_streams = rd_u16(b, aligned + 2)? as usize;
            let mut cur = aligned + 4;
            for _ in 0..n_streams.min(16) {
                if cur + 8 > b.len() {
                    break;
                }
                let _s_off = rd_u32(b, cur)?;
                let _s_size = rd_u32(b, cur + 4)?;
                cur += 8;
                let tail = &b[cur..];
                let Some(nul) = tail.iter().position(|&c| c == 0) else {
                    break;
                };
                let s_name = String::from_utf8_lossy(&tail[..nul]).into_owned();
                streams.push(s_name);
                // Stream name is NUL-terminated and padded to 4-byte boundary
                cur += (nul + 1 + 3) & !3;
            }
        }

        Ok(Self {
            major_version,
            minor_version,
            version_string,
            streams,
        })
    }
}

/// Execution strategy for a `.NET` / CLR / Mono PE assembly on macOS ARM64.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClrExecutionMode {
    /// Pure CIL (`AnyCPU` or `x64` `ILONLY`): can execute directly on native macOS ARM64
    /// CoreCLR (`libcoreclr.dylib`) or Mono (`libmono-2.0.dylib`) with zero x86-64 emulation.
    PureIlAnyCpu,
    /// `.NET` ReadyToRun (`R2R`) composite assembly containing both portable CIL and pre-JITted
    /// x86-64 code (`ManagedNativeHeader`). Stripping `ManagedNativeHeader` allows native ARM64
    /// CoreCLR to JIT the CIL directly, or our x86-64->ARM64 AOT can translate the R2R code.
    ReadyToRunHybrid,
    /// Mixed-mode C++/CLI (`IJW` / `VTableFixups`) containing native x86-64 functions and CIL:
    /// requires running under our x86-64->ARM64 translator alongside the CLR bridge.
    MixedModeX64,
    /// 32-bit x86 `ILONLY` assembly with `COMIMAGE_FLAGS_32BITREQUIRED` (without `32BITPREFERRED`):
    /// clearing the `32BITREQUIRED` flag promotes pure-IL assemblies to 64-bit AnyCPU unless they
    /// P/Invoke 32-bit-only native DLLs.
    Il32BitOnly,
}

impl ClrExecutionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PureIlAnyCpu => "Pure-IL (Native ARM64 CoreCLR/Mono Ready)",
            Self::ReadyToRunHybrid => "ReadyToRun Hybrid (CIL + x86-64 R2R — Strip R2R or AOT)",
            Self::MixedModeX64 => "Mixed-Mode C++/CLI (x86-64 AOT + CLR Bridge)",
            Self::Il32BitOnly => "IL-Only 32-bit Marked (Clear 32BITREQUIRED for 64-bit CLR)",
        }
    }
}

/// Complete `.NET` / CLR inspection result for any PE32 (`0x10b` AnyCPU) or PE32+ (`0x20b` x64) file.
#[derive(Debug, Clone)]
pub struct ClrInspection {
    pub is_pe32_plus: bool,
    pub machine: u16,
    pub is_dll: bool,
    pub clr_dir: DataDirectory,
    pub header: ClrHeader,
    pub metadata: Option<ClrMetadata>,
    pub mode: ClrExecutionMode,
}

/// Inspect a raw PE file (supporting both 32-bit PE32 `0x10b` AnyCPU assemblies and
/// 64-bit PE32+ `0x20b` assemblies) for a `.NET` / CLR `IMAGE_COR20_HEADER`.
pub fn inspect_clr_bytes(data: &[u8]) -> Result<Option<ClrInspection>> {
    let coff = parse_coff(data)?;
    let Some(magic) = coff.opt_magic else {
        return Ok(None);
    };
    let is_pe32_plus = magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    let opt_off = coff.opt_off;
    // Data directories start at +112 in PE32+ and +96 in PE32.
    let dd_base = opt_off + if is_pe32_plus { 112 } else { 96 };
    let nrva = (rd_u32(data, dd_base - 4)? as usize).min(16);
    if nrva <= IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR {
        return Ok(None);
    }
    let clr_dd_off = dd_base + IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR * 8;
    let clr_dir = DataDirectory {
        rva: rd_u32(data, clr_dd_off)?,
        size: rd_u32(data, clr_dd_off + 4)?,
    };
    if clr_dir.rva == 0 || clr_dir.size < 72 {
        return Ok(None);
    }

    let sections = parse_sections(data, &coff)?;
    let size_of_headers = rd_u32(data, opt_off + 60)?;

    let rva_to_off = |rva: u32| -> Option<usize> {
        if rva < size_of_headers {
            return ((rva as usize) < data.len()).then_some(rva as usize);
        }
        let s = sections
            .iter()
            .find(|s| rva >= s.rva && rva < s.rva + s.raw_size.max(s.virtual_size))?;
        let delta = rva - s.rva;
        if delta >= s.raw_size {
            return None;
        }
        Some(s.raw_offset as usize + delta as usize)
    };

    let clr_file_off = rva_to_off(clr_dir.rva)
        .ok_or_else(|| anyhow!("CLR header RVA 0x{:x} not file-backed", clr_dir.rva))?;
    let clr_bytes = data
        .get(clr_file_off..clr_file_off + 72)
        .ok_or_else(|| anyhow!("CLR header at 0x{clr_file_off:x} out of bounds"))?;
    let header = ClrHeader::from_bytes(clr_bytes)?;

    let metadata = if header.metadata.rva != 0 && header.metadata.size >= 16 {
        rva_to_off(header.metadata.rva).and_then(|moff| {
            let len = (header.metadata.size as usize)
                .min(4096)
                .min(data.len().saturating_sub(moff));
            ClrMetadata::from_bytes(&data[moff..moff + len]).ok()
        })
    } else {
        None
    };

    let machine = coff.machine;
    let is_dll = coff.characteristics & IMAGE_FILE_DLL != 0;
    let mode = header.execution_mode(machine);

    Ok(Some(ClrInspection {
        is_pe32_plus,
        machine,
        is_dll,
        clr_dir,
        header,
        metadata,
        mode,
    }))
}

/// Strip the x86-64 ReadyToRun (`ManagedNativeHeader`) directory from a `.NET` assembly in-place
/// so that a native macOS ARM64 CoreCLR (`libcoreclr.dylib`) JITs the portable CIL bytecode
/// instead of rejecting the x86-64 precompiled code. Returns `Ok(true)` if an R2R header was
/// present and stripped.
pub fn strip_ready_to_run_header(data: &mut [u8]) -> Result<bool> {
    let coff = parse_coff(data)?;
    let Some(magic) = coff.opt_magic else {
        return Ok(false);
    };
    let is_pe32_plus = magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    let opt_off = coff.opt_off;
    let dd_base = opt_off + if is_pe32_plus { 112 } else { 96 };
    let nrva = (rd_u32(data, dd_base - 4)? as usize).min(16);
    if nrva <= IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR {
        return Ok(false);
    }
    let clr_dd_off = dd_base + IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR * 8;
    let clr_rva = rd_u32(data, clr_dd_off)?;
    let clr_size = rd_u32(data, clr_dd_off + 4)?;
    if clr_rva == 0 || clr_size < 72 {
        return Ok(false);
    }

    let sections = parse_sections(data, &coff)?;
    let size_of_headers = rd_u32(data, opt_off + 60)?;
    let clr_file_off = if clr_rva < size_of_headers {
        clr_rva as usize
    } else {
        let Some(s) = sections
            .iter()
            .find(|s| clr_rva >= s.rva && clr_rva < s.rva + s.raw_size.max(s.virtual_size))
        else {
            return Ok(false);
        };
        let delta = clr_rva - s.rva;
        if delta >= s.raw_size {
            return Ok(false);
        }
        s.raw_offset as usize + delta as usize
    };
    if clr_file_off + 72 > data.len() {
        return Ok(false);
    }
    let mnh_rva = rd_u32(data, clr_file_off + 64)?;
    let mnh_size = rd_u32(data, clr_file_off + 68)?;
    if mnh_rva == 0 && mnh_size == 0 {
        return Ok(false);
    }
    // Clear COMIMAGE_FLAGS_IL_LIBRARY (0x4) and ensure COMIMAGE_FLAGS_ILONLY (0x1) is set
    let mut flags = rd_u32(data, clr_file_off + 16)?;
    flags &= !COMIMAGE_FLAGS_IL_LIBRARY;
    flags |= COMIMAGE_FLAGS_ILONLY;
    data[clr_file_off + 16..clr_file_off + 20].copy_from_slice(&flags.to_le_bytes());
    // Zero ManagedNativeHeader (offset +64..+72)
    data[clr_file_off + 64..clr_file_off + 72].fill(0);
    Ok(true)
}

/// Find the `RUNTIME_FUNCTION` containing `rva` in a table sorted by begin RVA
/// (the linker guarantees sorting).
pub fn find_runtime_function(table: &[RuntimeFunction], rva: u32) -> Option<&RuntimeFunction> {
    let idx = table.partition_point(|f| f.begin_rva <= rva);
    if idx == 0 {
        return None;
    }
    let f = &table[idx - 1];
    (rva < f.end_rva).then_some(f)
}

/// Apply base relocations to a mapped image in-place.
///
/// `image` must be the full mapped image (offset == RVA); `delta` is
/// `actual_base - preferred_base`.
pub fn apply_relocations(image: &mut [u8], relocs: &[BaseReloc], delta: i64) -> Result<usize> {
    let mut n = 0;
    for r in relocs {
        let o = r.rva as usize;
        match r.kind {
            IMAGE_REL_BASED_ABSOLUTE => continue,
            IMAGE_REL_BASED_HIGH => {
                let end = o
                    .checked_add(2)
                    .ok_or_else(|| anyhow!("HIGH reloc RVA overflow at 0x{o:x}"))?;
                let b = image
                    .get_mut(o..end)
                    .ok_or_else(|| anyhow!("HIGH reloc out of bounds at 0x{o:x}"))?;
                let v = u16::from_le_bytes([b[0], b[1]]).wrapping_add(((delta as u32) >> 16) as u16);
                b.copy_from_slice(&v.to_le_bytes());
            }
            IMAGE_REL_BASED_LOW => {
                let end = o
                    .checked_add(2)
                    .ok_or_else(|| anyhow!("LOW reloc RVA overflow at 0x{o:x}"))?;
                let b = image
                    .get_mut(o..end)
                    .ok_or_else(|| anyhow!("LOW reloc out of bounds at 0x{o:x}"))?;
                let v = u16::from_le_bytes([b[0], b[1]]).wrapping_add(delta as u16);
                b.copy_from_slice(&v.to_le_bytes());
            }
            IMAGE_REL_BASED_HIGHLOW => {
                let end = o
                    .checked_add(4)
                    .ok_or_else(|| anyhow!("HIGHLOW reloc RVA overflow at 0x{o:x}"))?;
                let b = image
                    .get_mut(o..end)
                    .ok_or_else(|| anyhow!("HIGHLOW reloc out of bounds at 0x{o:x}"))?;
                let v = u32::from_le_bytes(b.try_into().unwrap()).wrapping_add(delta as u32);
                b.copy_from_slice(&v.to_le_bytes());
            }
            IMAGE_REL_BASED_HIGHADJ => {
                let end = o
                    .checked_add(2)
                    .ok_or_else(|| anyhow!("HIGHADJ reloc RVA overflow at 0x{o:x}"))?;
                let b = image
                    .get_mut(o..end)
                    .ok_or_else(|| anyhow!("HIGHADJ reloc out of bounds at 0x{o:x}"))?;
                let hi = u16::from_le_bytes([b[0], b[1]]);
                let adjusted = ((hi as u32) << 16)
                    .wrapping_add(r.addend as i32 as u32)
                    .wrapping_add(delta as u32)
                    .wrapping_add(0x8000);
                b.copy_from_slice(&((adjusted >> 16) as u16).to_le_bytes());
            }
            IMAGE_REL_BASED_DIR64 => {
                let end = o
                    .checked_add(8)
                    .ok_or_else(|| anyhow!("DIR64 reloc RVA overflow at 0x{o:x}"))?;
                let b = image
                    .get_mut(o..end)
                    .ok_or_else(|| anyhow!("DIR64 reloc out of bounds at 0x{o:x}"))?;
                let v = u64::from_le_bytes(b.try_into().unwrap()).wrapping_add(delta as u64);
                b.copy_from_slice(&v.to_le_bytes());
            }
            k => bail!("unsupported base relocation type {k} at rva 0x{o:x}"),
        }
        n += 1;
    }
    Ok(n)
}

/// Normalize a DLL name for comparison: lowercase, strip directory, ensure
/// `.dll` extension when none is given (LoadLibrary semantics).
pub fn normalize_dll_name(name: &str) -> String {
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let mut s = base.to_ascii_lowercase();
    if !s.contains('.') {
        s.push_str(".dll");
    } else if s.ends_with('.') {
        s.pop();
    }
    s
}

/// Unwind info header (`UNWIND_INFO`) — used by the exception/unwind code.
#[derive(Debug, Clone, Copy)]
pub struct UnwindInfoHeader {
    pub version: u8,
    pub flags: u8,
    pub size_of_prolog: u8,
    pub count_of_codes: u8,
    pub frame_register: u8,
    pub frame_offset: u8,
}

impl UnwindInfoHeader {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < 4 {
            return None;
        }
        Some(UnwindInfoHeader {
            version: b[0] & 7,
            flags: b[0] >> 3,
            size_of_prolog: b[1],
            count_of_codes: b[2],
            frame_register: b[3] & 0xf,
            frame_offset: b[3] >> 4,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) fn game_dir() -> Option<PathBuf> {
        let p = std::env::var_os("PORT_GAME_DIR")
            .or_else(|| std::env::var_os("AW2_GAME_DIR"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)?;
        p.join("AlanWake2.exe").exists().then_some(p)
    }

    #[test]
    fn normalize() {
        assert_eq!(normalize_dll_name("KERNEL32"), "kernel32.dll");
        assert_eq!(normalize_dll_name("C:\\Windows\\System32\\USER32.dll"), "user32.dll");
        assert_eq!(normalize_dll_name("foo."), "foo");
    }

    #[test]
    fn runtime_function_search() {
        let t = [
            RuntimeFunction { begin_rva: 0x10, end_rva: 0x20, unwind_rva: 1 },
            RuntimeFunction { begin_rva: 0x30, end_rva: 0x40, unwind_rva: 2 },
        ];
        assert_eq!(find_runtime_function(&t, 0x15).unwrap().unwind_rva, 1);
        assert!(find_runtime_function(&t, 0x25).is_none());
        assert_eq!(find_runtime_function(&t, 0x30).unwrap().unwind_rva, 2);
        assert!(find_runtime_function(&t, 0x5).is_none());
    }

    #[test]
    fn parse_game_exe() {
        let Some(dir) = game_dir() else {
            eprintln!("skipping: game dir not found");
            return;
        };
        let data = std::fs::read(dir.join("AlanWake2.exe")).unwrap();
        let pe = Pe::parse(&data).unwrap();
        assert_eq!(pe.headers.image_base, 0x1_4000_0000);
        assert_eq!(pe.headers.entry_rva, 0x0183_5330);
        assert!(!pe.headers.is_dll());
        let imps = pe.imports().unwrap();
        assert_eq!(imps.len(), 48);
        let total: usize = imps.iter().map(|d| d.entries.len()).sum();
        assert_eq!(total, 1088);
        assert!(imps.iter().any(|d| d.dll.eq_ignore_ascii_case("KERNEL32.dll")));
        let ex = pe.exports().unwrap();
        assert_eq!(ex.entries.len(), 447);
        assert!(pe.relocations().unwrap().len() > 1000);
        assert_eq!(pe.runtime_functions().unwrap().len(), 142429);
        let _ = pe.tls().unwrap();
        let _ = pe.delay_imports().unwrap();
    }

    #[test]
    fn parse_all_game_dlls() {
        let Some(dir) = game_dir() else {
            eprintln!("skipping: game dir not found");
            return;
        };
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().map_or(true, |x| !x.eq_ignore_ascii_case("dll")) {
                continue;
            }
            let data = std::fs::read(&p).unwrap();
            let pe = Pe::parse(&data).unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
            pe.imports().unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
            pe.delay_imports().unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
            pe.exports().unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
            pe.relocations().unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
            pe.tls_callback_rvas().unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
        }
    }

    #[test]
    fn clr_header_and_metadata_and_r2r_strip() {
        let mut bsjb = Vec::new();
        bsjb.extend_from_slice(&CLR_METADATA_SIGNATURE_BSJB.to_le_bytes());
        bsjb.extend_from_slice(&1u16.to_le_bytes()); // Major
        bsjb.extend_from_slice(&1u16.to_le_bytes()); // Minor
        bsjb.extend_from_slice(&0u32.to_le_bytes()); // Reserved
        let ver = b"v4.0.30319\0\0"; // 12 bytes (4-byte aligned)
        bsjb.extend_from_slice(&(ver.len() as u32).to_le_bytes());
        bsjb.extend_from_slice(ver);
        bsjb.extend_from_slice(&0u16.to_le_bytes()); // Flags
        bsjb.extend_from_slice(&2u16.to_le_bytes()); // Streams = 2
        // Stream 0: "#~"
        bsjb.extend_from_slice(&0x60u32.to_le_bytes());
        bsjb.extend_from_slice(&0x100u32.to_le_bytes());
        bsjb.extend_from_slice(b"#~\0\0");
        // Stream 1: "#Strings"
        bsjb.extend_from_slice(&0x160u32.to_le_bytes());
        bsjb.extend_from_slice(&0x80u32.to_le_bytes());
        bsjb.extend_from_slice(b"#Strings\0\0\0\0");

        let meta = ClrMetadata::from_bytes(&bsjb).unwrap();
        assert_eq!(meta.version_string, "v4.0.30319");
        assert_eq!(meta.streams, vec!["#~", "#Strings"]);

        let mut cor20 = [0u8; 72];
        cor20[0..4].copy_from_slice(&72u32.to_le_bytes());
        cor20[4..6].copy_from_slice(&2u16.to_le_bytes());
        cor20[6..8].copy_from_slice(&5u16.to_le_bytes());
        cor20[8..12].copy_from_slice(&0x2080u32.to_le_bytes());
        cor20[12..16].copy_from_slice(&(bsjb.len() as u32).to_le_bytes());
        cor20[16..20].copy_from_slice(&(COMIMAGE_FLAGS_ILONLY | COMIMAGE_FLAGS_IL_LIBRARY).to_le_bytes());
        cor20[20..24].copy_from_slice(&0x0600_0001u32.to_le_bytes());
        // ManagedNativeHeader (ReadyToRun) at +64..+72
        cor20[64..68].copy_from_slice(&0x3000u32.to_le_bytes());
        cor20[68..72].copy_from_slice(&0x400u32.to_le_bytes());

        let hdr = ClrHeader::from_bytes(&cor20).unwrap();
        assert!(hdr.is_il_only());
        assert!(hdr.is_ready_to_run());
        assert_eq!(
            hdr.execution_mode(IMAGE_FILE_MACHINE_AMD64),
            ClrExecutionMode::ReadyToRunHybrid
        );
    }

    #[test]
    fn parse_volatile_metadata_synthetic_file_and_mapped() {
        let image_base = 0x1_8000_0000u64;
        let mut img = vec![0u8; 0x3000];
        let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

        // Minimal valid PE32+ with .text @ 0x1000..0x2000 and .rdata @ 0x2000..0x3000.
        w16(&mut img, 0, 0x5A4D);
        w32(&mut img, 0x3C, 0x80);
        w32(&mut img, 0x80, 0x0000_4550);
        w16(&mut img, 0x84, IMAGE_FILE_MACHINE_AMD64);
        w16(&mut img, 0x86, 2); // 2 sections
        w16(&mut img, 0x94, 0xF0); // SizeOfOptionalHeader
        let opt = 0x98;
        w16(&mut img, opt, 0x20B);
        w32(&mut img, opt + 16, 0x1000); // entry
        w64(&mut img, opt + 24, image_base);
        w32(&mut img, opt + 32, 0x1000); // SectionAlignment
        w32(&mut img, opt + 36, 0x200); // FileAlignment
        w32(&mut img, opt + 56, 0x3000); // SizeOfImage
        w32(&mut img, opt + 60, 0x400); // SizeOfHeaders
        w32(&mut img, opt + 108, 16); // NumberOfRvaAndSizes
        // DataDirectory[10] (LoadConfig) @ 0x2000, size 0x140
        w32(&mut img, opt + 112 + 10 * 8, 0x2000);
        w32(&mut img, opt + 112 + 10 * 8 + 4, 0x140);

        let sec0 = opt + 0xF0;
        img[sec0..sec0 + 5].copy_from_slice(b".text");
        w32(&mut img, sec0 + 8, 0x1000);
        w32(&mut img, sec0 + 12, 0x1000);
        w32(&mut img, sec0 + 16, 0x1000);
        w32(&mut img, sec0 + 20, 0x1000);
        w32(&mut img, sec0 + 36, IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_MEM_READ);

        let sec1 = sec0 + 40;
        img[sec1..sec1 + 6].copy_from_slice(b".rdata");
        w32(&mut img, sec1 + 8, 0x1000);
        w32(&mut img, sec1 + 12, 0x2000);
        w32(&mut img, sec1 + 16, 0x1000);
        w32(&mut img, sec1 + 20, 0x2000);
        w32(&mut img, sec1 + 36, IMAGE_SCN_MEM_READ);

        // IMAGE_LOAD_CONFIG_DIRECTORY64 @ 0x2000
        w32(&mut img, 0x2000, 0x140);
        w32(&mut img, 0x2000 + 0x90, 0x0000_0100); // GuardFlags
        w64(&mut img, 0x2000 + 0x100, image_base + 0x2200); // VolatileMetadataPointer

        // IMAGE_VOLATILE_METADATA @ 0x2200
        w32(&mut img, 0x2200, 24);
        w32(&mut img, 0x2204, 0x8002_8002);
        w32(&mut img, 0x2208, 0x2300); // VolatileAccessTable RVA
        w32(&mut img, 0x220C, 12); // 3 u32 entries (unsorted input to verify sorting)
        w32(&mut img, 0x2210, 0x2400); // VolatileInfoRangeTable RVA
        w32(&mut img, 0x2214, 16); // 2 (start, len) entries

        w32(&mut img, 0x2300, 0x1040);
        w32(&mut img, 0x2304, 0x1010);
        w32(&mut img, 0x2308, 0x1040); // duplicate

        w32(&mut img, 0x2400, 0x1000);
        w32(&mut img, 0x2404, 0x80); // [0x1000, 0x1080)
        w32(&mut img, 0x2408, 0x1200);
        w32(&mut img, 0x240C, 0x40); // [0x1200, 0x1240)

        for layout in [Layout::File, Layout::Mapped] {
            let pe = Pe::parse_with_layout(&img, layout).unwrap();
            let lc = pe.load_config().unwrap().unwrap();
            assert_eq!(lc.size, 0x140);
            assert_eq!(lc.guard_flags, 0x0000_0100);
            assert_eq!(lc.volatile_metadata_va, image_base + 0x2200);

            let vm = pe.volatile_metadata().unwrap().unwrap();
            assert_eq!(vm.version, 0x8002_8002);
            assert_eq!(
                vm.ranges,
                vec![
                    VolatileRange { start_rva: 0x1000, end_rva: 0x1080 },
                    VolatileRange { start_rva: 0x1200, end_rva: 0x1240 },
                ]
            );
            assert_eq!(vm.access_rvas, vec![0x1010, 0x1040]);
            assert!(vm.can_elide_tso(0x1000));
            assert!(!vm.can_elide_tso(0x1010));
            assert!(vm.can_elide_tso(0x1014));
            assert!(!vm.can_elide_tso(0x1040));
            assert!(!vm.can_elide_tso(0x1080)); // outside range
            assert!(!vm.can_elide_tso(0x1100)); // uncovered gap
            assert!(vm.can_elide_tso(0x1200));
            assert!(!vm.can_elide_tso(0x1240));
        }

        // Also test relocated mapped VA (VolatileMetadataPointer relocated to buffer address).
        let mapped_base = img.as_ptr() as u64;
        w64(&mut img, 0x2000 + 0x100, mapped_base + 0x2200);
        let pe_reloc = Pe::parse_mapped(&img).unwrap();
        let vm_reloc = pe_reloc.volatile_metadata().unwrap().unwrap();
        assert!(vm_reloc.can_elide_tso(0x1000));
        assert!(!vm_reloc.can_elide_tso(0x1010));
    }

    fn build_minimal_pe(machine: u16, magic: u16, is_dll: bool) -> Vec<u8> {
        let mut img = vec![0u8; 0x400];
        let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

        img[0..2].copy_from_slice(b"MZ");
        let pe = 0x80usize;
        w32(&mut img, 0x3C, pe as u32);
        w32(&mut img, pe, 0x0000_4550);
        w16(&mut img, pe + 4, machine);
        w16(&mut img, pe + 6, 0); // NumberOfSections
        let opt_size: u16 = if magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC { 240 } else { 224 };
        w16(&mut img, pe + 20, opt_size);
        w16(&mut img, pe + 22, if is_dll { 0x2022 } else { 0x0022 });

        let opt = pe + 24;
        w16(&mut img, opt, magic);
        if magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC {
            w64(&mut img, opt + 24, 0x1_8000_0000);
            w32(&mut img, opt + 32, 0x1000);
            w32(&mut img, opt + 36, 0x200);
            w32(&mut img, opt + 56, 0x1000);
            w32(&mut img, opt + 60, 0x200);
            w32(&mut img, opt + 108, 16);
        } else {
            w32(&mut img, opt + 28, 0x1000_0000);
            w32(&mut img, opt + 32, 0x1000);
            w32(&mut img, opt + 36, 0x200);
            w32(&mut img, opt + 56, 0x1000);
            w32(&mut img, opt + 60, 0x200);
            w32(&mut img, opt + 92, 16);
        }
        img
    }

    #[test]
    fn probe_and_parse_wrong_arch_pe32_and_arm64() {
        let pe32 = build_minimal_pe(IMAGE_FILE_MACHINE_I386, IMAGE_NT_OPTIONAL_HDR32_MAGIC, true);
        let arm64 = build_minimal_pe(IMAGE_FILE_MACHINE_ARM64, IMAGE_NT_OPTIONAL_HDR64_MAGIC, true);
        let amd64 = build_minimal_pe(IMAGE_FILE_MACHINE_AMD64, IMAGE_NT_OPTIONAL_HDR64_MAGIC, true);
        let not_pe = b"definitely not a PE image at all".to_vec();

        let expected_pe32 = WrongArchError {
            machine: IMAGE_FILE_MACHINE_I386,
            magic: IMAGE_NT_OPTIONAL_HDR32_MAGIC,
        };
        let expected_arm64 = WrongArchError {
            machine: IMAGE_FILE_MACHINE_ARM64,
            magic: IMAGE_NT_OPTIONAL_HDR64_MAGIC,
        };

        assert_eq!(probe_pe_arch_bytes(&pe32), PeArchProbe::WrongArch(expected_pe32));
        assert_eq!(probe_pe_arch_bytes(&arm64), PeArchProbe::WrongArch(expected_arm64));
        assert_eq!(probe_pe_arch_bytes(&amd64), PeArchProbe::Amd64Pe32Plus);
        assert_eq!(probe_pe_arch_bytes(&not_pe), PeArchProbe::NotPe);
        assert_eq!(probe_pe_arch_bytes(b"MZ"), PeArchProbe::NotPe);

        let err_pe32 = Pe::parse(&pe32).err().expect("PE32 must fail Pe::parse").context("wrapped");
        assert_eq!(wrong_arch_error(&err_pe32), Some(expected_pe32));
        assert!(err_pe32.to_string().contains("wrapped"));
        assert!(format!("{err_pe32:#}").contains("not a PE32+ image"));

        let err_arm64 = Pe::parse(&arm64).err().expect("ARM64 must fail Pe::parse").context("wrapped");
        assert_eq!(wrong_arch_error(&err_arm64), Some(expected_arm64));
        assert!(format!("{err_arm64:#}").contains("unsupported machine"));

        assert!(Pe::parse(&amd64).is_ok());

        let err_not_pe = Pe::parse(&not_pe).err().expect("non-PE must fail Pe::parse");
        assert_eq!(wrong_arch_error(&err_not_pe), None);

        let dir = std::env::temp_dir().join(format!("pe-image-arch-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, bytes, expected) in [
            ("x86.dll", &pe32, PeArchProbe::WrongArch(expected_pe32)),
            ("arm64.dll", &arm64, PeArchProbe::WrongArch(expected_arm64)),
            ("x64.dll", &amd64, PeArchProbe::Amd64Pe32Plus),
            ("text.dll", &not_pe, PeArchProbe::NotPe),
        ] {
            let p = dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            assert_eq!(probe_pe_arch_file(&p).unwrap(), expected, "{name}");
            let mut pinned = std::fs::File::open(&p).unwrap();
            std::fs::remove_file(&p).unwrap();
            std::fs::write(&p, b"replacement").unwrap();
            assert_eq!(probe_pe_arch_open(&mut pinned).unwrap(), expected);
            assert_eq!(probe_pe_arch_open(&mut pinned).unwrap(), expected);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn build_two_section_pe64(
        image_base: u64,
        dir_idx: usize,
        dir_rva: u32,
        dir_size: u32,
    ) -> Vec<u8> {
        let mut img = vec![0u8; 0x3000];
        let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

        w16(&mut img, 0, 0x5A4D);
        w32(&mut img, 0x3C, 0x80);
        w32(&mut img, 0x80, 0x0000_4550);
        w16(&mut img, 0x84, IMAGE_FILE_MACHINE_AMD64);
        w16(&mut img, 0x86, 2);
        w16(&mut img, 0x94, 0xF0);
        w16(&mut img, 0x96, 0x2022);
        let opt = 0x98;
        w16(&mut img, opt, IMAGE_NT_OPTIONAL_HDR64_MAGIC);
        w32(&mut img, opt + 16, 0x1000);
        w64(&mut img, opt + 24, image_base);
        w32(&mut img, opt + 32, 0x1000);
        w32(&mut img, opt + 36, 0x200);
        w32(&mut img, opt + 56, 0x3000);
        w32(&mut img, opt + 60, 0x400);
        w32(&mut img, opt + 108, 16);
        w32(&mut img, opt + 112 + dir_idx * 8, dir_rva);
        w32(&mut img, opt + 112 + dir_idx * 8 + 4, dir_size);

        let sec0 = opt + 0xF0;
        img[sec0..sec0 + 5].copy_from_slice(b".data");
        w32(&mut img, sec0 + 8, 0x1000);
        w32(&mut img, sec0 + 12, 0x1000);
        w32(&mut img, sec0 + 16, 0x1000);
        w32(&mut img, sec0 + 20, 0x1000);
        w32(&mut img, sec0 + 36, IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE);

        let sec1 = sec0 + 40;
        img[sec1..sec1 + 6].copy_from_slice(b".rdata");
        w32(&mut img, sec1 + 8, 0x1000);
        w32(&mut img, sec1 + 12, 0x2000);
        w32(&mut img, sec1 + 16, 0x1000);
        w32(&mut img, sec1 + 20, 0x2000);
        w32(&mut img, sec1 + 36, IMAGE_SCN_MEM_READ);
        img
    }

    #[test]
    fn relocations_high_low_highadj_dir64_and_bounds_clamping() {
        let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

        // Block 0 (24 bytes): HIGH @ +0x00, LOW @ +0x04, HIGHADJ @ +0x08 (addend -0x7000 = 0x9000),
        // DIR64 @ +0x10, HIGHLOW @ +0x18, ABSOLUTE pad, followed by a corrupt trailing block whose
        // SizeOfBlock exceeds remaining dir.size (must stop cleanly without reading past dir.size).
        let block0_size = 8 + 7 * 2; // 22 bytes
        let corrupt_hdr_size = 8;
        let dir_size = block0_size + corrupt_hdr_size;
        let mut img = build_two_section_pe64(
            0x1_0000_0000,
            IMAGE_DIRECTORY_ENTRY_BASERELOC,
            0x2000,
            dir_size,
        );

        // Initial values in `.data` (RVA 0x1000)
        w16(&mut img, 0x1000, 0x1234); // HIGH target
        w16(&mut img, 0x1004, 0x5678); // LOW target
        w16(&mut img, 0x1008, 0x1001); // HIGHADJ target (original addr = (0x1001<<16) + (-0x7000) = 0x1000_9000)
        w64(&mut img, 0x1010, 0x1_0000_2222); // DIR64 target
        w32(&mut img, 0x1018, 0x0001_0000); // HIGHLOW target

        // Block 0 @ RVA 0x2000
        let b0 = 0x2000usize;
        w32(&mut img, b0, 0x1000);
        w32(&mut img, b0 + 4, block0_size);
        w16(&mut img, b0 + 8, ((IMAGE_REL_BASED_HIGH as u16) << 12) | 0x000);
        w16(&mut img, b0 + 10, ((IMAGE_REL_BASED_LOW as u16) << 12) | 0x004);
        w16(&mut img, b0 + 12, ((IMAGE_REL_BASED_HIGHADJ as u16) << 12) | 0x008);
        w16(&mut img, b0 + 14, (-0x7000i16) as u16); // companion slot consumed by HIGHADJ
        w16(&mut img, b0 + 16, ((IMAGE_REL_BASED_DIR64 as u16) << 12) | 0x010);
        w16(&mut img, b0 + 18, ((IMAGE_REL_BASED_HIGHLOW as u16) << 12) | 0x018);
        w16(&mut img, b0 + 20, (IMAGE_REL_BASED_ABSOLUTE as u16) << 12);

        // Trailing block with oversized SizeOfBlock (0x80 > remaining 8 bytes)
        let b1 = b0 + block0_size as usize;
        w32(&mut img, b1, 0x1000);
        w32(&mut img, b1 + 4, 0x80);
        // Put invalid relocation type past dir.size; clamping must prevent reading it.
        w16(&mut img, b1 + 8, (15u16 << 12) | 0x020);

        let pe = Pe::parse_mapped(&img).unwrap();
        let relocs = pe.relocations().unwrap();
        assert_eq!(
            relocs,
            vec![
                BaseReloc { rva: 0x1000, kind: IMAGE_REL_BASED_HIGH, addend: 0 },
                BaseReloc { rva: 0x1004, kind: IMAGE_REL_BASED_LOW, addend: 0 },
                BaseReloc { rva: 0x1008, kind: IMAGE_REL_BASED_HIGHADJ, addend: -0x7000 },
                BaseReloc { rva: 0x1010, kind: IMAGE_REL_BASED_DIR64, addend: 0 },
                BaseReloc { rva: 0x1018, kind: IMAGE_REL_BASED_HIGHLOW, addend: 0 },
            ]
        );

        let delta: i64 = 0x0002_1000;
        let applied = apply_relocations(&mut img, &relocs, delta).unwrap();
        assert_eq!(applied, 5);
        assert_eq!(u16::from_le_bytes(img[0x1000..0x1002].try_into().unwrap()), 0x1236);
        assert_eq!(u16::from_le_bytes(img[0x1004..0x1006].try_into().unwrap()), 0x6678);
        // (0x1000_9000 + 0x2_1000 = 0x1002_A000) -> signed low -0x6000 needs hi = 0x1003
        assert_eq!(u16::from_le_bytes(img[0x1008..0x100A].try_into().unwrap()), 0x1003);
        assert_eq!(u64::from_le_bytes(img[0x1010..0x1018].try_into().unwrap()), 0x1_0002_3222);
        assert_eq!(u32::from_le_bytes(img[0x1018..0x101C].try_into().unwrap()), 0x0003_1000);

        // Truncated HIGHADJ (missing its companion u16 slot) must return an error.
        let mut trunc = build_two_section_pe64(
            0x1_0000_0000,
            IMAGE_DIRECTORY_ENTRY_BASERELOC,
            0x2000,
            10,
        );
        w32(&mut trunc, 0x2000, 0x1000);
        w32(&mut trunc, 0x2004, 10);
        w16(&mut trunc, 0x2008, ((IMAGE_REL_BASED_HIGHADJ as u16) << 12) | 0x008);
        assert!(Pe::parse_mapped(&trunc).unwrap().relocations().is_err());
    }

    #[test]
    fn exports_preserve_multiple_aliased_names_for_same_ordinal() {
        let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());

        let mut img = build_two_section_pe64(
            0x1_8000_0000,
            IMAGE_DIRECTORY_ENTRY_EXPORT,
            0x2000,
            0x100,
        );
        let d = 0x2000usize;
        w32(&mut img, d + 12, 0x2060); // dll name
        w32(&mut img, d + 16, 1); // ordinal base
        w32(&mut img, d + 20, 1); // NumberOfFunctions = 1
        w32(&mut img, d + 24, 2); // NumberOfNames = 2 (two aliases -> ordinal index 0)
        w32(&mut img, d + 28, 0x2030); // AddressOfFunctions
        w32(&mut img, d + 32, 0x2040); // AddressOfNames
        w32(&mut img, d + 36, 0x2050); // AddressOfNameOrdinals

        w32(&mut img, 0x2030, 0x1040);
        w32(&mut img, 0x2040, 0x2070); // "AliasA"
        w32(&mut img, 0x2044, 0x2080); // "AliasB"
        w16(&mut img, 0x2050, 0);
        w16(&mut img, 0x2052, 0);
        img[0x2060..0x2069].copy_from_slice(b"test.dll\0");
        img[0x2070..0x2077].copy_from_slice(b"AliasA\0");
        img[0x2080..0x2087].copy_from_slice(b"AliasB\0");

        let ex = Pe::parse_mapped(&img).unwrap().exports().unwrap();
        assert_eq!(ex.entries.len(), 1);
        let a = ex.by_name("AliasA").expect("first alias must resolve");
        let b = ex.by_name("AliasB").expect("second alias must resolve");
        assert_eq!(a.ordinal, 1);
        assert_eq!(b.ordinal, 1);
        assert_eq!(a.target, ExportTarget::Rva(0x1040));
        assert_eq!(b.target, ExportTarget::Rva(0x1040));
    }

    #[test]
    fn parse_rejects_bad_headers_and_resolves_long_section_name() {
        let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        assert!(Pe::parse(b"MZ").is_err());
        let mut bad_lfanew = vec![0u8; 0x200];
        bad_lfanew[0..2].copy_from_slice(b"MZ");
        w32(&mut bad_lfanew, 0x3c, 0x20);
        assert!(Pe::parse(&bad_lfanew).is_err());

        let mut bad_sig = vec![0u8; 0x200];
        bad_sig[0..2].copy_from_slice(b"MZ");
        w32(&mut bad_sig, 0x3c, 0x80);
        bad_sig[0x80..0x84].copy_from_slice(b"NE\0\0");
        assert!(Pe::parse(&bad_sig).is_err());

        let mut img = vec![0u8; 0x400];
        img[0..2].copy_from_slice(b"MZ");
        w32(&mut img, 0x3c, 0x80);
        img[0x80..0x84].copy_from_slice(b"PE\0\0");
        let coff = 0x84;
        w16(&mut img, coff, IMAGE_FILE_MACHINE_AMD64);
        w16(&mut img, coff + 2, 1);
        w32(&mut img, coff + 8, 0x200); // pointer_to_symbol_table
        w32(&mut img, coff + 12, 1); // number_of_symbols -> strtab at 0x212
        w16(&mut img, coff + 16, 112); // size_of_optional_header (no data dirs)
        let opt = coff + 20;
        w16(&mut img, opt, IMAGE_NT_OPTIONAL_HDR64_MAGIC);
        let sec = opt + 112;
        img[sec..sec + 8].copy_from_slice(b"/4\0\0\0\0\0\0");
        img[0x212 + 4..0x212 + 14].copy_from_slice(b".eh_frame\0");
        let pe = Pe::parse(&img).unwrap();
        assert_eq!(pe.sections[0].name, ".eh_frame");
    }
}
