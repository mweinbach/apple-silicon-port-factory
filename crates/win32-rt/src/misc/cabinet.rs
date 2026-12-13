// Ported from Wine 11.23 dlls/cabinet/ (LGPL-2.1-or-later)
//! `cabinet.dll`: Microsoft Cabinet (CAB) archive FDI/FCI engine and Windows Compression API.
//!
//! Implements:
//! - Full FDI (File Decompression Interface): `FDICreate`, `FDIIsCabinet`, `FDICopy`,
//!   `FDIDestroy`, `FDITruncateCabinet` supporting uncompressed (`tcompTYPE_NONE`) and MSZIP
//!   (`tcompTYPE_MSZIP`, `'C','K'` + raw DEFLATE with 32 KiB cross-block sliding dictionary via
//!   system `libz`), header/folder/data reserved sections, `CFDATA` checksum validation, and
//!   multi-cabinet continuation callbacks (`fdintNEXT_CABINET` / `fdintPARTIAL_FILE`).
//! - Full FCI (File Compression Interface): `FCICreate`, `FCIAddFile`, `FCIFlushFolder`,
//!   `FCIFlushCabinet`, `FCIDestroy` producing spec-compliant Microsoft CAB 1.3 archives with
//!   uncompressed or MSZIP compression and verified `CFDATA` checksums.
//! - Legacy `GetDllVersion` (ordinal 1), `DllGetVersion` (ordinal 2) and `Extract` (ordinal 3).
//! - Windows Compression API (`CreateCompressor`, `Compress`, `CloseCompressor`,
//!   `CreateDecompressor`, `Decompress`, `CloseDecompressor`) backed by real MSZIP DEFLATE.

#[path = "cabinet/extract.rs"]
mod extract;

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::misc::zlib1::{
    host_deflate, host_deflateEnd, host_deflateInit2_, host_inflate, host_inflateEnd,
    host_inflateInit2_, host_zlibVersion, MacZStream, Z_DEFAULT_STRATEGY, Z_DEFLATED, Z_FINISH,
    Z_OK, Z_STREAM_END,
};
use crate::strings::from_ansi;
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "GetDllVersion"),
    (2, "DllGetVersion"),
    (3, "Extract"),
    (10, "FCICreate"),
    (11, "FCIAddFile"),
    (12, "FCIFlushFolder"),
    (13, "FCIFlushCabinet"),
    (14, "FCIDestroy"),
    (20, "FDICreate"),
    (21, "FDIIsCabinet"),
    (22, "FDICopy"),
    (23, "FDIDestroy"),
    (24, "FDITruncateCabinet"),
    (30, "CreateCompressor"),
    (33, "Compress"),
    (35, "CloseCompressor"),
    (40, "CreateDecompressor"),
    (43, "Decompress"),
    (45, "CloseDecompressor"),
];

#[link(name = "z")]
extern "C" {
    #[link_name = "inflateSetDictionary"]
    fn host_inflateSetDictionary(strm: *mut MacZStream, dictionary: *const u8, dict_len: u32) -> i32;
}

// ---------------------------------------------------------------------------
// CAB format & FCI/FDI constants and ABI structures (fdi.h / fci.h, Win64)
// ---------------------------------------------------------------------------

pub const CB_MAX_CHUNK: usize = 32768;
pub const CB_MAX_FILENAME: usize = 256;
pub const CB_MAX_CABINET_NAME: usize = 256;
pub const CB_MAX_CAB_PATH: usize = 256;
pub const CB_MAX_DISK_NAME: usize = 256;

const CAB_INPUTMAX: usize = CB_MAX_CHUNK + 6144;

// TCOMP compression types
pub const TCOMP_MASK_TYPE: u16 = 0x000F;
pub const TCOMP_TYPE_NONE: u16 = 0x0000;
pub const TCOMP_TYPE_MSZIP: u16 = 0x0001;
pub const TCOMP_TYPE_QUANTUM: u16 = 0x0002;
pub const TCOMP_TYPE_LZX: u16 = 0x0003;

// CFHEADER flags
const CFHEAD_PREV_CABINET: u16 = 0x0001;
const CFHEAD_NEXT_CABINET: u16 = 0x0002;
const CFHEAD_RESERVE_PRESENT: u16 = 0x0004;

// CFFILE special folder indices & attributes
const CFFILE_CONTINUED_FROM_PREV: u16 = 0xFFFD;
const CFFILE_CONTINUED_TO_NEXT: u16 = 0xFFFE;
const CFFILE_CONTINUED_PREV_AND_NEXT: u16 = 0xFFFF;
const CFFILE_A_EXEC: u16 = 0x0040;

// Structure sizes in CAB stream
const CFHEAD_SIZEOF: usize = 36;
const CFHEADEXT_SIZEOF: usize = 4;
const CFFOLD_SIZEOF: usize = 8;
const CFFILE_SIZEOF: usize = 16;
const CFDATA_SIZEOF: usize = 8;

// MSVC CRT open/stat flags passed to guest PFNOPEN / PFNFCIOPEN callbacks
const MSVC_O_RDONLY: i32 = 0x0000;
const MSVC_O_RDWR: i32 = 0x0002;
const MSVC_O_CREAT: i32 = 0x0100;
const MSVC_O_TRUNC: i32 = 0x0200;
const MSVC_O_BINARY: i32 = 0x8000;
const MSVC_S_IREAD: i32 = 0x0100;
const MSVC_S_IWRITE: i32 = 0x0080;

const SEEK_SET: i32 = 0;
const SEEK_CUR: i32 = 1;

// FDIERROR
pub const FDIERROR_NONE: i32 = 0;
pub const FDIERROR_CABINET_NOT_FOUND: i32 = 1;
pub const FDIERROR_NOT_A_CABINET: i32 = 2;
pub const FDIERROR_UNKNOWN_CABINET_VERSION: i32 = 3;
pub const FDIERROR_CORRUPT_CABINET: i32 = 4;
pub const FDIERROR_ALLOC_FAIL: i32 = 5;
pub const FDIERROR_BAD_COMPR_TYPE: i32 = 6;
pub const FDIERROR_MDI_FAIL: i32 = 7;
pub const FDIERROR_TARGET_FILE: i32 = 8;
pub const FDIERROR_RESERVE_MISMATCH: i32 = 9;
pub const FDIERROR_WRONG_CABINET: i32 = 10;
pub const FDIERROR_USER_ABORT: i32 = 11;

// FDINOTIFICATIONTYPE
pub const FDINT_CABINET_INFO: i32 = 0;
pub const FDINT_PARTIAL_FILE: i32 = 1;
pub const FDINT_COPY_FILE: i32 = 2;
pub const FDINT_CLOSE_FILE_INFO: i32 = 3;
pub const FDINT_NEXT_CABINET: i32 = 4;
pub const FDINT_ENUMERATE: i32 = 5;

// FCIERROR
pub const FCIERR_NONE: i32 = 0;
pub const FCIERR_OPEN_SRC: i32 = 1;
pub const FCIERR_READ_SRC: i32 = 2;
pub const FCIERR_ALLOC_FAIL: i32 = 3;
pub const FCIERR_TEMP_FILE: i32 = 4;
pub const FCIERR_BAD_COMPR_TYPE: i32 = 5;
pub const FCIERR_CAB_FILE: i32 = 6;
pub const FCIERR_USER_ABORT: i32 = 7;
pub const FCIERR_MCI_FAIL: i32 = 8;

// FCI status types
pub const STATUS_FILE: u32 = 0;
pub const STATUS_FOLDER: u32 = 1;
pub const STATUS_CABINET: u32 = 2;

// Extract() flags
pub const EXTRACT_FILLFILELIST: i32 = 0x0000_0001;
pub const EXTRACT_EXTRACTFILES: i32 = 0x0000_0002;

// Windows Compression API algorithms (compressapi.h)
pub const COMPRESS_ALGORITHM_INVALID: u32 = 0;
pub const COMPRESS_ALGORITHM_NULL: u32 = 1;
pub const COMPRESS_ALGORITHM_MSZIP: u32 = 2;
pub const COMPRESS_ALGORITHM_XPRESS: u32 = 3;
pub const COMPRESS_ALGORITHM_XPRESS_HUFF: u32 = 4;
pub const COMPRESS_ALGORITHM_LZMS: u32 = 5;
pub const COMPRESS_RAW: u32 = 1 << 29;

const ERROR_FUNCTION_FAILED: u32 = 1627;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct ERF {
    pub erfOper: i32,
    pub erfType: i32,
    pub fError: BOOL,
}
const _: () = assert!(std::mem::size_of::<ERF>() == 12);

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct FDICABINETINFO {
    pub cbCabinet: i32,
    pub cFolders: u16,
    pub cFiles: u16,
    pub setID: u16,
    pub iCabinet: u16,
    pub fReserve: BOOL,
    pub hasprev: BOOL,
    pub hasnext: BOOL,
}
const _: () = assert!(std::mem::size_of::<FDICABINETINFO>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FDINOTIFICATION {
    pub cb: i32,
    pub psz1: *mut u8,
    pub psz2: *mut u8,
    pub psz3: *mut u8,
    pub pv: *mut c_void,
    pub hf: isize,
    pub date: u16,
    pub time: u16,
    pub attribs: u16,
    pub setID: u16,
    pub iCabinet: u16,
    pub iFolder: u16,
    pub fdie: i32,
}
const _: () = assert!(std::mem::size_of::<FDINOTIFICATION>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CCAB {
    pub cb: u32,
    pub cbFolderThresh: u32,
    pub cbReserveCFHeader: u32,
    pub cbReserveCFFolder: u32,
    pub cbReserveCFData: u32,
    pub iCab: i32,
    pub iDisk: i32,
    pub fFailOnIncompressible: i32,
    pub setID: u16,
    pub szDisk: [u8; CB_MAX_DISK_NAME],
    pub szCab: [u8; CB_MAX_CABINET_NAME],
    pub szCabPath: [u8; CB_MAX_CAB_PATH],
}
const _: () = assert!(std::mem::size_of::<CCAB>() == 804);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CABINETDLLVERSIONINFO {
    pub cbStruct: u32,
    pub dwReserved1: u32,
    pub dwReserved2: u32,
    pub dwFileVersionMS: u32,
    pub dwFileVersionLS: u32,
}
const _: () = assert!(std::mem::size_of::<CABINETDLLVERSIONINFO>() == 20);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FILELIST {
    pub FileName: LPSTR,
    pub next: *mut FILELIST,
    pub DoExtract: BOOL,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SESSION {
    pub FileSize: i32,
    pub Error: ERF,
    pub FileList: *mut FILELIST,
    pub FileCount: i32,
    pub Operation: i32,
    pub Destination: [u8; 260],
    pub CurrentFile: [u8; 260],
    pub Reserved: [u8; 260],
    pub FilterList: *mut FILELIST,
}

// ---------------------------------------------------------------------------
// CAB checksum & MSZIP (CK + raw DEFLATE via system libz)
// ---------------------------------------------------------------------------

/// Microsoft CAB `CFDATA` checksum: 32-bit little-endian XOR over 4-byte chunks,
/// followed by big-endian XOR for any remaining 1..=3 tail bytes.
pub(crate) fn cab_checksum(data: &[u8], mut csum: u32) -> u32 {
    let mut chunks = data.chunks_exact(4);
    for c in &mut chunks {
        csum ^= u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
    }
    let rem = chunks.remainder();
    let tail = match rem.len() {
        3 => ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8) | (rem[2] as u32),
        2 => ((rem[0] as u32) << 8) | (rem[1] as u32),
        1 => rem[0] as u32,
        _ => 0,
    };
    csum ^ tail
}

/// Decompress one MSZIP `CFDATA` payload (`'C','K'` + raw DEFLATE), optionally seeding the
/// 32 KiB sliding history dictionary from the preceding uncompressed block in the same folder.
pub(crate) fn mszip_decompress_block(
    compressed: &[u8],
    expected_uncomp: usize,
    prev_history: &[u8],
) -> Result<Vec<u8>, i32> {
    inflate_mszip_block(compressed, expected_uncomp, prev_history, false)
}

/// Decode one length-delimited MSZIP record. The DEFLATE stream must terminate
/// exactly at the record boundary, even for a record with zero output bytes.
pub(crate) fn mszip_decompress_block_exact(
    compressed: &[u8],
    expected_uncomp: usize,
    prev_history: &[u8],
) -> Result<Vec<u8>, i32> {
    inflate_mszip_block(compressed, expected_uncomp, prev_history, true)
}

fn inflate_mszip_block(
    compressed: &[u8],
    expected_uncomp: usize,
    prev_history: &[u8],
    exact: bool,
) -> Result<Vec<u8>, i32> {
    if expected_uncomp > CB_MAX_CHUNK || compressed.len().saturating_sub(2) > u32::MAX as usize {
        return Err(FDIERROR_CORRUPT_CABINET);
    }
    if compressed.len() < 2 || compressed[0] != b'C' || compressed[1] != b'K' {
        return Err(FDIERROR_CORRUPT_CABINET);
    }
    if expected_uncomp == 0 && !exact {
        return Ok(Vec::new());
    }

    unsafe {
        let mut strm: MacZStream = std::mem::zeroed();
        let rc = host_inflateInit2_(
            &mut strm,
            -15, // raw DEFLATE (no zlib/gzip header)
            host_zlibVersion(),
            std::mem::size_of::<MacZStream>() as i32,
        );
        if rc != Z_OK {
            return Err(FDIERROR_ALLOC_FAIL);
        }

        if !prev_history.is_empty() {
            let dict = if prev_history.len() > CB_MAX_CHUNK {
                &prev_history[prev_history.len() - CB_MAX_CHUNK..]
            } else {
                prev_history
            };
            let drc = host_inflateSetDictionary(&mut strm, dict.as_ptr(), dict.len() as u32);
            if drc != Z_OK {
                host_inflateEnd(&mut strm);
                return Err(FDIERROR_CORRUPT_CABINET);
            }
        }

        let payload = &compressed[2..];
        // Leave space for inflate to consume the end marker even when the
        // caller expects no output. Any extra decoded byte still fails below.
        let mut out = vec![0u8; expected_uncomp + usize::from(exact)];
        strm.next_in = payload.as_ptr();
        strm.avail_in = payload.len() as u32;
        strm.next_out = out.as_mut_ptr();
        strm.avail_out = out.len() as u32;

        let irc = host_inflate(&mut strm, Z_FINISH);
        let produced = strm.total_out;
        let accepted = if exact {
            irc == Z_STREAM_END && strm.avail_in == 0
        } else {
            irc == Z_STREAM_END || irc == Z_OK
        };
        host_inflateEnd(&mut strm);

        if accepted && produced == expected_uncomp {
            out.truncate(produced);
            Ok(out)
        } else {
            Err(FDIERROR_CORRUPT_CABINET)
        }
    }
}

/// Compress one block (<= 32 KiB) into MSZIP format (`'C','K'` + raw DEFLATE).
pub(crate) fn mszip_compress_block(uncompressed: &[u8]) -> Result<Vec<u8>, ()> {
    if uncompressed.len() > CB_MAX_CHUNK {
        return Err(());
    }
    unsafe {
        let mut strm: MacZStream = std::mem::zeroed();
        let rc = host_deflateInit2_(
            &mut strm,
            -1, // Z_DEFAULT_COMPRESSION
            Z_DEFLATED,
            -15, // raw DEFLATE
            8,
            Z_DEFAULT_STRATEGY,
            host_zlibVersion(),
            std::mem::size_of::<MacZStream>() as i32,
        );
        if rc != Z_OK {
            return Err(());
        }

        let mut out = vec![0u8; uncompressed.len() + 128 + 2];
        out[0] = b'C';
        out[1] = b'K';
        strm.next_in = uncompressed.as_ptr();
        strm.avail_in = uncompressed.len() as u32;
        strm.next_out = out.as_mut_ptr().add(2);
        strm.avail_out = (out.len() - 2) as u32;

        let drc = host_deflate(&mut strm, Z_FINISH);
        let written = strm.total_out;
        host_deflateEnd(&mut strm);

        if drc != Z_STREAM_END {
            return Err(());
        }
        out.truncate(2 + written);
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Guest callback helpers (all invoked via `crate::call_guest8`, never under locks)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct FdiCallbacks {
    alloc: usize,
    free: usize,
    open: usize,
    read: usize,
    write: usize,
    close: usize,
    seek: usize,
    perf: usize,
}

impl FdiCallbacks {
    unsafe fn call_alloc(&self, cb: u32) -> *mut c_void {
        crate::call_guest8(self.alloc, cb as u64, 0, 0, 0, 0, 0, 0, 0) as usize as *mut c_void
    }

    unsafe fn call_free(&self, pv: *mut c_void) {
        crate::call_guest8(self.free, pv as usize as u64, 0, 0, 0, 0, 0, 0, 0);
    }

    unsafe fn call_open(&self, path_z: &mut [u8], oflag: i32, pmode: i32) -> isize {
        if self.open == 0 {
            return -1;
        }
        crate::call_guest8(
            self.open,
            path_z.as_mut_ptr() as usize as u64,
            oflag as u32 as u64,
            pmode as u32 as u64,
            0,
            0,
            0,
            0,
            0,
        ) as isize
    }

    unsafe fn call_read(&self, hf: isize, buf: &mut [u8]) -> u32 {
        if self.read == 0 {
            return u32::MAX;
        }
        crate::call_guest8(
            self.read,
            hf as u64,
            buf.as_mut_ptr() as usize as u64,
            buf.len() as u64,
            0,
            0,
            0,
            0,
            0,
        ) as u32
    }

    unsafe fn call_write(&self, hf: isize, buf: &[u8]) -> u32 {
        if self.write == 0 {
            return u32::MAX;
        }
        crate::call_guest8(
            self.write,
            hf as u64,
            buf.as_ptr() as usize as u64,
            buf.len() as u64,
            0,
            0,
            0,
            0,
            0,
        ) as u32
    }

    unsafe fn call_close(&self, hf: isize) -> i32 {
        if self.close == 0 {
            return -1;
        }
        crate::call_guest8(self.close, hf as u64, 0, 0, 0, 0, 0, 0, 0) as i32
    }

    unsafe fn call_seek(&self, hf: isize, dist: i32, seektype: i32) -> i32 {
        if self.seek == 0 {
            return -1;
        }
        crate::call_guest8(
            self.seek,
            hf as u64,
            dist as i64 as u64,
            seektype as u32 as u64,
            0,
            0,
            0,
            0,
            0,
        ) as i32
    }

    unsafe fn set_error(&self, oper: i32, err_type: i32) {
        write_erf(self.perf, oper, err_type);
    }
}

unsafe fn write_erf(perf: usize, oper: i32, err_type: i32) {
    if perf != 0 {
        std::ptr::write_unaligned(
            perf as *mut ERF,
            ERF {
                erfOper: oper,
                erfType: err_type,
                fError: TRUE,
            },
        );
    }
    if err_type != 0 {
        set_last_error(err_type as u32);
    }
}

/// Abstracts FDI I/O so guest `FDICreate`/`FDICopy` calls go through `call_guest8` while
/// internal `Extract()` dispatches directly to host-native Win32 file helpers (which never
/// depend on `GUEST_DISPATCHER` accepting host function pointers).
enum FdiIo {
    Guest(FdiCallbacks),
    HostNative { perf: usize },
}

impl FdiIo {
    unsafe fn call_open(&self, path_z: &mut [u8], oflag: i32, pmode: i32) -> isize {
        match self {
            FdiIo::Guest(cb) => cb.call_open(path_z, oflag, pmode),
            FdiIo::HostNative { .. } => extract_fdi_open(path_z.as_mut_ptr(), oflag, pmode),
        }
    }

    unsafe fn call_read(&self, hf: isize, buf: &mut [u8]) -> u32 {
        match self {
            FdiIo::Guest(cb) => cb.call_read(hf, buf),
            FdiIo::HostNative { .. } => {
                extract_fdi_read(hf, buf.as_mut_ptr() as *mut c_void, buf.len() as u32)
            }
        }
    }

    unsafe fn call_write(&self, hf: isize, buf: &[u8]) -> u32 {
        match self {
            FdiIo::Guest(cb) => cb.call_write(hf, buf),
            FdiIo::HostNative { .. } => {
                extract_fdi_write(hf, buf.as_ptr() as *mut c_void, buf.len() as u32)
            }
        }
    }

    unsafe fn call_close(&self, hf: isize) -> i32 {
        match self {
            FdiIo::Guest(cb) => cb.call_close(hf),
            FdiIo::HostNative { .. } => extract_fdi_close(hf),
        }
    }

    unsafe fn call_seek(&self, hf: isize, dist: i32, seektype: i32) -> i32 {
        match self {
            FdiIo::Guest(cb) => cb.call_seek(hf, dist, seektype),
            FdiIo::HostNative { .. } => extract_fdi_seek(hf, dist, seektype),
        }
    }

    unsafe fn set_error(&self, oper: i32, err_type: i32) {
        match self {
            FdiIo::Guest(cb) => cb.set_error(oper, err_type),
            FdiIo::HostNative { perf } => {
                // Extract has no user callback. A native copy/close abort is a
                // destination error, including failures to flush the output.
                if oper == FDIERROR_USER_ABORT || oper == FDIERROR_TARGET_FILE {
                    let error = if err_type != 0 { err_type as u32 } else { crate::teb::last_error() };
                    let error = if error == ERROR_SUCCESS { ERROR_GEN_FAILURE } else { error };
                    let failure = if error == ERROR_NOT_ENOUGH_MEMORY {
                        FDIERROR_ALLOC_FAIL
                    } else {
                        FDIERROR_TARGET_FILE
                    };
                    write_erf(*perf, failure, error as i32);
                } else {
                    write_erf(*perf, oper, err_type);
                }
            }
        }
    }
}

enum FdiNotify {
    Guest(usize),
    ExtractSession(extract::Destination),
}

impl FdiNotify {
    unsafe fn call(&self, fdint: i32, fdin: &mut FDINOTIFICATION) -> isize {
        match self {
            FdiNotify::Guest(pfnfdin) => call_fdi_notify(*pfnfdin, fdint, fdin),
            FdiNotify::ExtractSession(dest) => match extract_fdi_notify(dest, fdint, fdin) {
                Ok(result) => result,
                Err(err) => {
                    set_last_error(err);
                    -1
                }
            },
        }
    }
}

fn fdi_table() -> &'static Mutex<HashMap<usize, FdiCallbacks>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, FdiCallbacks>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_fdi(hfdi: *mut c_void) -> Option<FdiCallbacks> {
    if hfdi.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return None;
    }
    let cb = fdi_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(hfdi as usize))
        .copied();
    if cb.is_none() {
        set_last_error(ERROR_INVALID_HANDLE);
    }
    cb
}

// ---------------------------------------------------------------------------
// CAB header / folder / file parsing helpers for FDI
// ---------------------------------------------------------------------------

struct ParsedCabHeader {
    info: FDICABINETINFO,
    coff_files: u32,
    folder_resv: u8,
    block_resv: u8,
    prev_cab: Option<Vec<u8>>,
    prev_disk: Option<Vec<u8>>,
    next_cab: Option<Vec<u8>>,
    next_disk: Option<Vec<u8>>,
    folders_offset: i32,
}

#[derive(Clone)]
struct ParsedFolder {
    coff_cab_start: u32,
    c_cfdata: u16,
    type_compress: u16,
}

#[derive(Clone)]
struct ParsedFile {
    cb_file: u32,
    uoff_folder_start: u32,
    i_folder: u16,
    date: u16,
    time: u16,
    attribs: u16,
    name_z: Vec<u8>,
}

unsafe fn fdi_read_cstr(cb: &FdiIo, hf: isize, max_end: i32) -> Option<Vec<u8>> {
    let base = cb.call_seek(hf, 0, SEEK_CUR);
    if base < 0 || base >= max_end {
        return None;
    }
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    let limit = (max_end - base).min(4096) as usize;
    for _ in 0..limit {
        if cb.call_read(hf, &mut b) != 1 {
            return None;
        }
        out.push(b[0]);
        if b[0] == 0 {
            return Some(out);
        }
    }
    None
}

unsafe fn fdi_parse_header(
    cb: &FdiIo,
    hf: isize,
    record_err: bool,
) -> Option<ParsedCabHeader> {
    let mut hdr = [0u8; CFHEAD_SIZEOF];
    if cb.call_read(hf, &mut hdr) != CFHEAD_SIZEOF as u32 {
        if record_err {
            cb.set_error(FDIERROR_NOT_A_CABINET, 0);
        }
        return None;
    }
    if &hdr[0..4] != b"MSCF" {
        if record_err {
            cb.set_error(FDIERROR_NOT_A_CABINET, 0);
        }
        return None;
    }

    let cb_cabinet = u32::from_le_bytes(hdr[0x08..0x0C].try_into().unwrap()) as i32;
    let coff_files = u32::from_le_bytes(hdr[0x10..0x14].try_into().unwrap());
    let ver_minor = hdr[0x18];
    let ver_major = hdr[0x19];
    let c_folders = u16::from_le_bytes(hdr[0x1A..0x1C].try_into().unwrap());
    let c_files = u16::from_le_bytes(hdr[0x1C..0x1E].try_into().unwrap());
    let flags = u16::from_le_bytes(hdr[0x1E..0x20].try_into().unwrap());
    let set_id = u16::from_le_bytes(hdr[0x20..0x22].try_into().unwrap());
    let i_cabinet = u16::from_le_bytes(hdr[0x22..0x24].try_into().unwrap());

    if ver_major > 1 || (ver_major == 1 && ver_minor > 3) {
        if record_err {
            cb.set_error(FDIERROR_UNKNOWN_CABINET_VERSION, 0);
        }
        return None;
    }

    let mut folder_resv = 0u8;
    let mut block_resv = 0u8;

    if (flags & CFHEAD_RESERVE_PRESENT) != 0 {
        let mut ext = [0u8; CFHEADEXT_SIZEOF];
        if cb.call_read(hf, &mut ext) != CFHEADEXT_SIZEOF as u32 {
            if record_err {
                cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
            }
            return None;
        }
        let header_resv = u16::from_le_bytes(ext[0..2].try_into().unwrap());
        folder_resv = ext[2];
        block_resv = ext[3];
        if header_resv > 0 && cb.call_seek(hf, header_resv as i32, SEEK_CUR) < 0 {
            if record_err {
                cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
            }
            return None;
        }
    }

    let (prev_cab, prev_disk) = if (flags & CFHEAD_PREV_CABINET) != 0 {
        let pc = fdi_read_cstr(cb, hf, cb_cabinet);
        let pd = pc.as_ref().and_then(|_| fdi_read_cstr(cb, hf, cb_cabinet));
        if pc.is_none() || pd.is_none() {
            if record_err {
                cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
            }
            return None;
        }
        (pc, pd)
    } else {
        (None, None)
    };

    let (next_cab, next_disk) = if (flags & CFHEAD_NEXT_CABINET) != 0 {
        let nc = fdi_read_cstr(cb, hf, cb_cabinet);
        let nd = nc.as_ref().and_then(|_| fdi_read_cstr(cb, hf, cb_cabinet));
        if nc.is_none() || nd.is_none() {
            if record_err {
                cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
            }
            return None;
        }
        (nc, nd)
    } else {
        (None, None)
    };

    let folders_offset = cb.call_seek(hf, 0, SEEK_CUR);
    let info = FDICABINETINFO {
        cbCabinet: cb_cabinet,
        cFolders: c_folders,
        cFiles: c_files,
        setID: set_id,
        iCabinet: i_cabinet,
        fReserve: if (flags & CFHEAD_RESERVE_PRESENT) != 0 { TRUE } else { FALSE },
        hasprev: if (flags & CFHEAD_PREV_CABINET) != 0 { TRUE } else { FALSE },
        hasnext: if (flags & CFHEAD_NEXT_CABINET) != 0 { TRUE } else { FALSE },
    };

    Some(ParsedCabHeader {
        info,
        coff_files,
        folder_resv,
        block_resv,
        prev_cab,
        prev_disk,
        next_cab,
        next_disk,
        folders_offset,
    })
}

unsafe fn fdi_read_folders_and_files(
    cb: &FdiIo,
    hf: isize,
    hdr: &ParsedCabHeader,
) -> Result<(Vec<ParsedFolder>, Vec<ParsedFile>), i32> {
    if hdr.folders_offset >= 0 && cb.call_seek(hf, hdr.folders_offset, SEEK_SET) < 0 {
        return Err(FDIERROR_CORRUPT_CABINET);
    }

    let mut folders = Vec::with_capacity(hdr.info.cFolders as usize);
    let mut fbuf = [0u8; CFFOLD_SIZEOF];
    for _ in 0..hdr.info.cFolders {
        if cb.call_read(hf, &mut fbuf) != CFFOLD_SIZEOF as u32 {
            return Err(FDIERROR_CORRUPT_CABINET);
        }
        if hdr.folder_resv > 0 && cb.call_seek(hf, hdr.folder_resv as i32, SEEK_CUR) < 0 {
            return Err(FDIERROR_CORRUPT_CABINET);
        }
        folders.push(ParsedFolder {
            coff_cab_start: u32::from_le_bytes(fbuf[0..4].try_into().unwrap()),
            c_cfdata: u16::from_le_bytes(fbuf[4..6].try_into().unwrap()),
            type_compress: u16::from_le_bytes(fbuf[6..8].try_into().unwrap()),
        });
    }

    if hdr.coff_files > 0 && cb.call_seek(hf, hdr.coff_files as i32, SEEK_SET) < 0 {
        return Err(FDIERROR_CORRUPT_CABINET);
    }

    let mut files = Vec::with_capacity(hdr.info.cFiles as usize);
    let mut ebuf = [0u8; CFFILE_SIZEOF];
    for _ in 0..hdr.info.cFiles {
        if cb.call_read(hf, &mut ebuf) != CFFILE_SIZEOF as u32 {
            return Err(FDIERROR_CORRUPT_CABINET);
        }
        let Some(name_z) = fdi_read_cstr(cb, hf, hdr.info.cbCabinet) else {
            return Err(FDIERROR_CORRUPT_CABINET);
        };
        files.push(ParsedFile {
            cb_file: u32::from_le_bytes(ebuf[0..4].try_into().unwrap()),
            uoff_folder_start: u32::from_le_bytes(ebuf[4..8].try_into().unwrap()),
            i_folder: u16::from_le_bytes(ebuf[8..10].try_into().unwrap()),
            date: u16::from_le_bytes(ebuf[10..12].try_into().unwrap()),
            time: u16::from_le_bytes(ebuf[12..14].try_into().unwrap()),
            attribs: u16::from_le_bytes(ebuf[14..16].try_into().unwrap()),
            name_z,
        });
    }

    Ok((folders, files))
}

// Layout and parsing rules from Wine 12.0-rc2 dlls/cabinet/fdi.c.
// Copyright 2000-2002 Stuart Caie, 2002 Patrik Stridvall, 2003 Greg Turner.
// SPDX-License-Identifier: LGPL-2.1-or-later
// A snapshot for SetupAPI's file-size queries and skip-only cabinet callbacks.
// The caller owns a seekable guest file handle opened for reading. No output
// files, decoder, guest callbacks or external cabinet names enter this path.
pub(super) struct CabinetEntry {
    pub(super) name: Vec<u8>,
    pub(super) size: u32,
    pub(super) date: u16,
    pub(super) time: u16,
    pub(super) attributes: u16,
}

pub(super) unsafe fn read_cabinet_directory(
    handle: HANDLE,
    size: u32,
) -> Result<(FDICABINETINFO, Vec<CabinetEntry>), u32> {
    let io = FdiIo::HostNative { perf: 0 };
    let file = handle as isize;
    if io.call_seek(file, 0, SEEK_SET) != 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let hdr = fdi_parse_header(&io, file, false).ok_or(ERROR_INVALID_DATA)?;
    let info = hdr.info;
    if info.hasprev != FALSE || info.hasnext != FALSE {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let end = info.cbCabinet as u64;
    let table = u64::from(hdr.coff_files);
    if info.cbCabinet < CFHEAD_SIZEOF as i32
        || end > u64::from(size)
        || hdr.folders_offset < CFHEAD_SIZEOF as i32
        || (hdr.folders_offset as u64)
            + u64::from(info.cFolders) * (CFFOLD_SIZEOF as u64 + u64::from(hdr.folder_resv))
            > table
        || table + u64::from(info.cFiles) * (CFFILE_SIZEOF as u64 + 2) > end
    {
        return Err(ERROR_INVALID_DATA);
    }
    let (folders, files) =
        fdi_read_folders_and_files(&io, file, &hdr).map_err(|_| ERROR_INVALID_DATA)?;
    let after_table = io.call_seek(file, 0, SEEK_CUR);
    if after_table < 0 || after_table > info.cbCabinet {
        return Err(ERROR_INVALID_DATA);
    }
    // Read only the block headers. Bound each region by the declared
    // cabinet length and prevent overlap between nonempty folders.
    let mut order: Vec<_> = folders.iter().enumerate().filter(|(_, f)| f.c_cfdata != 0).collect();
    order.sort_unstable_by_key(|(_, f)| f.coff_cab_start);
    let mut previous_end = after_table as u64;
    let mut unpacked = vec![0u64; folders.len()];
    for (index, folder) in order {
        let mut start = u64::from(folder.coff_cab_start);
        let header = CFDATA_SIZEOF as u64 + u64::from(hdr.block_resv);
        if start < previous_end || start + header * u64::from(folder.c_cfdata) > end {
            return Err(ERROR_INVALID_DATA);
        }
        for _ in 0..folder.c_cfdata {
            let mut bytes = [0u8; CFDATA_SIZEOF];
            if start + header > end
                || io.call_seek(file, start as i32, SEEK_SET) != start as i32
                || io.call_read(file, &mut bytes) != CFDATA_SIZEOF as u32
            {
                return Err(ERROR_INVALID_DATA);
            }
            let stored = u16::from_le_bytes([bytes[4], bytes[5]]);
            let expanded = u16::from_le_bytes([bytes[6], bytes[7]]);
            start += header + u64::from(stored);
            if start > end
                || stored as usize > CAB_INPUTMAX
                || expanded as usize > CB_MAX_CHUNK
                || (folder.type_compress == TCOMP_TYPE_NONE && stored != expanded)
            {
                return Err(ERROR_INVALID_DATA);
            }
            unpacked[index] += u64::from(expanded);
        }
        previous_end = start;
    }
    let mut entries = Vec::with_capacity(files.len());
    for mut member in files {
        let folder_size = unpacked
            .get(member.i_folder as usize)
            .ok_or(ERROR_INVALID_DATA)?;
        let unpacked_end = u64::from(member.uoff_folder_start) + u64::from(member.cb_file);
        if unpacked_end > *folder_size
            || member.name_z.pop() != Some(0)
            || member.name_z.is_empty()
        {
            return Err(ERROR_INVALID_DATA);
        }
        entries.push(CabinetEntry {
            name: member.name_z,
            size: member.cb_file,
            date: member.date,
            time: member.time,
            attributes: member.attribs,
        });
    }
    Ok((info, entries))
}

unsafe fn call_fdi_notify(pfnfdin: usize, fdint: i32, fdin: &mut FDINOTIFICATION) -> isize {
    crate::call_guest8(
        pfnfdin,
        fdint as u32 as u64,
        (fdin as *mut FDINOTIFICATION) as usize as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as isize
}

fn cstr_bytes_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn join_cab_path(dir: &str, name: &str) -> Vec<u8> {
    let mut full = String::with_capacity(dir.len() + name.len() + 2);
    full.push_str(dir);
    if !dir.is_empty() && !dir.ends_with('\\') && !dir.ends_with('/') && !name.is_empty() {
        full.push('\\');
    }
    full.push_str(name);
    let mut out = full.into_bytes();
    out.push(0);
    out
}

struct ActiveCabStream {
    hf: isize,
    hdr: ParsedCabHeader,
    folders: Vec<ParsedFolder>,
}

struct FolderDecompState {
    folder_idx: Option<usize>,
    comp_type: u16,
    uncomp_offset: u32,
    outbuf: Vec<u8>,
    outpos: usize,
    prev_history: Vec<u8>,
    /// Active cabinet index in `cab_chain` currently being read for CFDATA blocks.
    active_cab: usize,
}

impl FolderDecompState {
    fn new() -> Self {
        Self {
            folder_idx: None,
            comp_type: TCOMP_TYPE_NONE,
            uncomp_offset: 0,
            outbuf: Vec::new(),
            outpos: 0,
            prev_history: Vec::new(),
            active_cab: 0,
        }
    }

    fn reset(&mut self, folder_idx: usize, comp_type: u16) {
        self.folder_idx = Some(folder_idx);
        self.comp_type = comp_type;
        self.uncomp_offset = 0;
        self.outbuf.clear();
        self.outpos = 0;
        self.prev_history.clear();
        self.active_cab = 0;
    }

    unsafe fn pump_bytes(
        &mut self,
        cb: &FdiIo,
        cabs: &mut Vec<ActiveCabStream>,
        mut remaining: u32,
        dest_hf: Option<isize>,
        cab_path_str: &str,
        notify: &FdiNotify,
        pv_user: *mut c_void,
    ) -> Result<(), i32> {
        while remaining > 0 {
            let avail = self.outbuf.len().saturating_sub(self.outpos);
            if avail > 0 {
                let take = avail.min(remaining as usize);
                if let Some(fh) = dest_hf {
                    let slice = &self.outbuf[self.outpos..self.outpos + take];
                    if cb.call_write(fh, slice) != take as u32 {
                        return Err(FDIERROR_TARGET_FILE);
                    }
                }
                self.outpos += take;
                self.uncomp_offset = self.uncomp_offset.wrapping_add(take as u32);
                remaining -= take as u32;
                continue;
            }

            // Read next CFDATA block (reassembling across split cabinets when cbUncomp == 0).
            let mut compressed = Vec::new();
            let mut uncomp_len = 0u16;
            while uncomp_len == 0 {
                let cur = &cabs[self.active_cab];
                let block_resv = cur.hdr.block_resv as usize;
                let mut hdr_and_resv = vec![0u8; CFDATA_SIZEOF + block_resv];
                if cb.call_read(cur.hf, &mut hdr_and_resv) != hdr_and_resv.len() as u32 {
                    return Err(FDIERROR_CORRUPT_CABINET);
                }
                let stored_csum = u32::from_le_bytes(hdr_and_resv[0..4].try_into().unwrap());
                let cb_data = u16::from_le_bytes(hdr_and_resv[4..6].try_into().unwrap()) as usize;
                let cb_uncomp = u16::from_le_bytes(hdr_and_resv[6..8].try_into().unwrap());

                if compressed.len() + cb_data > CAB_INPUTMAX {
                    return Err(FDIERROR_CORRUPT_CABINET);
                }
                let start = compressed.len();
                compressed.resize(start + cb_data, 0);
                if cb_data > 0 && cb.call_read(cur.hf, &mut compressed[start..]) != cb_data as u32 {
                    return Err(FDIERROR_CORRUPT_CABINET);
                }

                if stored_csum != 0 {
                    let data_csum = cab_checksum(&compressed[start..], 0);
                    let total_csum = cab_checksum(&hdr_and_resv[4..], data_csum);
                    if total_csum != stored_csum {
                        return Err(FDIERROR_CORRUPT_CABINET);
                    }
                }

                uncomp_len = cb_uncomp;
                if uncomp_len == 0 {
                    // Split CFDATA block continued in the next cabinet.
                    if self.active_cab + 1 >= cabs.len() {
                        let prev_set_id = cur.hdr.info.setID;
                        let prev_icab = cur.hdr.info.iCabinet;
                        let mut next_name = cur
                            .hdr
                            .next_cab
                            .clone()
                            .ok_or(FDIERROR_CORRUPT_CABINET)?;
                        if matches!(cb, FdiIo::HostNative { .. }) {
                            // Native Extract has no path-selection callback. A continuation
                            // must name a sibling, with no truncation of the source directory.
                            let name = &next_name[..next_name.len() - 1];
                            if cab_path_str.len() >= CB_MAX_CAB_PATH || !extract::valid_member(name)
                                || name.contains(&b'/') || name.contains(&b'\\')
                            {
                                return Err(FDIERROR_CORRUPT_CABINET);
                            }
                        }
                        let mut next_disk = cur.hdr.next_disk.clone().unwrap_or_else(|| vec![0]);
                        let mut user_path = [0u8; CB_MAX_CAB_PATH];
                        let copy_len = cab_path_str.len().min(CB_MAX_CAB_PATH - 1);
                        user_path[..copy_len].copy_from_slice(&cab_path_str.as_bytes()[..copy_len]);

                        let mut fdin = FDINOTIFICATION {
                            cb: 0,
                            psz1: next_name.as_mut_ptr(),
                            psz2: next_disk.as_mut_ptr(),
                            psz3: user_path.as_mut_ptr(),
                            pv: pv_user,
                            hf: 0,
                            date: 0,
                            time: 0,
                            attribs: 0,
                            setID: prev_set_id,
                            iCabinet: prev_icab.wrapping_add(1),
                            iFolder: 0,
                            fdie: FDIERROR_NONE,
                        };
                        if notify.call(FDINT_NEXT_CABINET, &mut fdin) == -1 {
                            return Err(FDIERROR_USER_ABORT);
                        }

                        loop {
                            let dir_now = cstr_bytes_to_string(&user_path);
                            let name_now = cstr_bytes_to_string(&next_name);
                            let mut full = join_cab_path(&dir_now, &name_now);
                            let next_hf = cb.call_open(
                                &mut full,
                                MSVC_O_RDONLY | MSVC_O_BINARY,
                                MSVC_S_IREAD | MSVC_S_IWRITE,
                            );
                            if next_hf == -1 {
                                if matches!(cb, FdiIo::HostNative { .. }) {
                                    return Err(FDIERROR_CABINET_NOT_FOUND);
                                }
                                fdin.fdie = FDIERROR_CABINET_NOT_FOUND;
                                if notify.call(FDINT_NEXT_CABINET, &mut fdin) == -1 {
                                    return Err(FDIERROR_USER_ABORT);
                                }
                                continue;
                            }
                            let Some(next_hdr) = fdi_parse_header(cb, next_hf, false) else {
                                cb.call_close(next_hf);
                                if matches!(cb, FdiIo::HostNative { .. }) {
                                    return Err(FDIERROR_NOT_A_CABINET);
                                }
                                fdin.fdie = FDIERROR_NOT_A_CABINET;
                                if notify.call(FDINT_NEXT_CABINET, &mut fdin) == -1 {
                                    return Err(FDIERROR_USER_ABORT);
                                }
                                continue;
                            };
                            if next_hdr.info.setID != prev_set_id
                                || next_hdr.info.iCabinet != prev_icab.wrapping_add(1)
                            {
                                cb.call_close(next_hf);
                                if matches!(cb, FdiIo::HostNative { .. }) {
                                    return Err(FDIERROR_WRONG_CABINET);
                                }
                                fdin.fdie = FDIERROR_WRONG_CABINET;
                                if notify.call(FDINT_NEXT_CABINET, &mut fdin) == -1 {
                                    return Err(FDIERROR_USER_ABORT);
                                }
                                continue;
                            }
                            let Ok((next_folders, _)) = fdi_read_folders_and_files(cb, next_hf, &next_hdr) else {
                                cb.call_close(next_hf);
                                return Err(FDIERROR_CORRUPT_CABINET);
                            };
                            if next_folders.is_empty()
                                || cb.call_seek(next_hf, next_folders[0].coff_cab_start as i32, SEEK_SET) < 0
                            {
                                cb.call_close(next_hf);
                                return Err(FDIERROR_CORRUPT_CABINET);
                            }
                            cabs.push(ActiveCabStream {
                                hf: next_hf,
                                hdr: next_hdr,
                                folders: next_folders,
                            });
                            break;
                        }
                    } else {
                        let next_c = &cabs[self.active_cab + 1];
                        if next_c.folders.is_empty()
                            || cb.call_seek(next_c.hf, next_c.folders[0].coff_cab_start as i32, SEEK_SET) < 0
                        {
                            return Err(FDIERROR_CORRUPT_CABINET);
                        }
                    }
                    self.active_cab += 1;
                }
            }

            // Decompress assembled block into `outbuf`.
            let decoded = match self.comp_type & TCOMP_MASK_TYPE {
                TCOMP_TYPE_NONE => {
                    if compressed.len() != uncomp_len as usize {
                        return Err(FDIERROR_CORRUPT_CABINET);
                    }
                    compressed
                }
                TCOMP_TYPE_MSZIP => {
                    let d = mszip_decompress_block(&compressed, uncomp_len as usize, &self.prev_history)?;
                    self.prev_history = d.clone();
                    d
                }
                _ => return Err(FDIERROR_BAD_COMPR_TYPE),
            };
            self.outbuf = decoded;
            self.outpos = 0;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// FDI Exported Win64 APIs (CABINET.20 .. CABINET.24)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FDICreate(
    pfnalloc: LPVOID,
    pfnfree: LPVOID,
    pfnopen: LPVOID,
    pfnread: LPVOID,
    pfnwrite: LPVOID,
    pfnclose: LPVOID,
    pfnseek: LPVOID,
    _cpuType: i32,
    perf: *mut ERF,
) -> *mut c_void {
    if pfnalloc.is_null() || pfnfree.is_null() {
        if !perf.is_null() {
            std::ptr::write_unaligned(
                perf,
                ERF {
                    erfOper: FDIERROR_NONE,
                    erfType: ERROR_BAD_ARGUMENTS as i32,
                    fError: TRUE,
                },
            );
        }
        set_last_error(ERROR_BAD_ARGUMENTS);
        return std::ptr::null_mut();
    }
    if perf.is_null() {
        return std::ptr::null_mut();
    }

    let cbs = FdiCallbacks {
        alloc: pfnalloc as usize,
        free: pfnfree as usize,
        open: pfnopen as usize,
        read: pfnread as usize,
        write: pfnwrite as usize,
        close: pfnclose as usize,
        seek: pfnseek as usize,
        perf: perf as usize,
    };

    let token = cbs.call_alloc(64);
    if token.is_null() {
        std::ptr::write_unaligned(
            perf,
            ERF {
                erfOper: FDIERROR_ALLOC_FAIL,
                erfType: 0,
                fError: TRUE,
            },
        );
        return std::ptr::null_mut();
    }

    fdi_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(token as usize, cbs);
    token
}

pub unsafe extern "win64" fn FDIIsCabinet(
    hfdi: *mut c_void,
    hf: isize,
    pfdici: *mut FDICABINETINFO,
) -> BOOL {
    let Some(cb) = get_fdi(hfdi) else {
        return FALSE;
    };
    if pfdici.is_null() {
        set_last_error(ERROR_BAD_ARGUMENTS);
        return FALSE;
    }
    let io = FdiIo::Guest(cb);
    let Some(parsed) = fdi_parse_header(&io, hf, false) else {
        return FALSE;
    };
    std::ptr::write_unaligned(pfdici, parsed.info);
    TRUE
}

unsafe fn fdi_copy_impl(
    cb: &FdiIo,
    cab_name: &str,
    cab_path: &str,
    notify: &FdiNotify,
    pv_user: LPVOID,
) -> BOOL {
    let mut full = Vec::with_capacity(cab_path.len() + cab_name.len() + 1);
    full.extend_from_slice(cab_path.as_bytes());
    full.extend_from_slice(cab_name.as_bytes());
    full.push(0);

    let cab_hf = cb.call_open(
        &mut full,
        MSVC_O_RDONLY | MSVC_O_BINARY,
        MSVC_S_IREAD | MSVC_S_IWRITE,
    );
    if cab_hf == -1 {
        cb.set_error(FDIERROR_CABINET_NOT_FOUND, 0);
        if matches!(cb, FdiIo::Guest(_)) || crate::teb::last_error() == ERROR_SUCCESS {
            set_last_error(ERROR_FILE_NOT_FOUND);
        }
        return FALSE;
    }

    let Some(hdr) = fdi_parse_header(cb, cab_hf, true) else {
        cb.call_close(cab_hf);
        return FALSE;
    };

    let (folders, mut files) = match fdi_read_folders_and_files(cb, cab_hf, &hdr) {
        Ok(v) => v,
        Err(e) => {
            cb.call_close(cab_hf);
            cb.set_error(e, 0);
            return FALSE;
        }
    };

    // Validate the entire native extraction plan before opening any output.
    // Guest FDICopy leaves name selection and handling to its caller.
    if let FdiNotify::ExtractSession(target) = notify {
        if let Err((operation, error)) = target.prepare(&mut files, &folders) {
            cb.call_close(cab_hf);
            cb.set_error(operation, error as i32);
            return FALSE;
        }
    }

    // Initial fdintCABINET_INFO notification
    let mut empty = [0u8; 1];
    let mut next_cab_buf = hdr.next_cab.clone().unwrap_or_else(|| vec![0]);
    let mut next_disk_buf = hdr.next_disk.clone().unwrap_or_else(|| vec![0]);
    let mut path_buf = cab_path.as_bytes().to_vec();
    path_buf.push(0);
    let mut fdin = FDINOTIFICATION {
        cb: 0,
        psz1: next_cab_buf.as_mut_ptr(),
        psz2: next_disk_buf.as_mut_ptr(),
        psz3: path_buf.as_mut_ptr(),
        pv: pv_user,
        hf: 0,
        date: 0,
        time: 0,
        attribs: 0,
        setID: hdr.info.setID,
        iCabinet: hdr.info.iCabinet,
        iFolder: 0,
        fdie: FDIERROR_NONE,
    };
    if notify.call(FDINT_CABINET_INFO, &mut fdin) == -1 {
        cb.call_close(cab_hf);
        cb.set_error(FDIERROR_USER_ABORT, 0);
        return FALSE;
    }

    let prev_cab_buf_orig = hdr.prev_cab.clone();
    let prev_disk_buf_orig = hdr.prev_disk.clone();
    let mut cabs = vec![ActiveCabStream { hf: cab_hf, hdr, folders }];
    let mut decomp = FolderDecompState::new();
    let mut result = TRUE;

    for mut file in files {
        // Files continued from a previous cabinet notify fdintPARTIAL_FILE and are not extracted here.
        if file.i_folder == CFFILE_CONTINUED_FROM_PREV || file.i_folder == CFFILE_CONTINUED_PREV_AND_NEXT {
            let mut pc = prev_cab_buf_orig.clone().unwrap_or_else(|| vec![0]);
            let mut pd = prev_disk_buf_orig.clone().unwrap_or_else(|| vec![0]);
            let mut pfdin = FDINOTIFICATION {
                cb: 0,
                psz1: file.name_z.as_mut_ptr(),
                psz2: pc.as_mut_ptr(),
                psz3: pd.as_mut_ptr(),
                pv: pv_user,
                hf: 0,
                date: 0,
                time: 0,
                attribs: 0,
                setID: 0,
                iCabinet: 0,
                iFolder: file.i_folder,
                fdie: FDIERROR_NONE,
            };
            if notify.call(FDINT_PARTIAL_FILE, &mut pfdin) == -1 {
                cb.set_error(FDIERROR_USER_ABORT, 0);
                result = FALSE;
                break;
            }
            continue;
        }

        let mut cfdin = FDINOTIFICATION {
            cb: file.cb_file as i32,
            psz1: file.name_z.as_mut_ptr(),
            psz2: empty.as_mut_ptr(),
            psz3: empty.as_mut_ptr(),
            pv: pv_user,
            hf: 0,
            date: file.date,
            time: file.time,
            attribs: file.attribs,
            setID: 0,
            iCabinet: 0,
            iFolder: file.i_folder,
            fdie: FDIERROR_NONE,
        };
        let file_hf = notify.call(FDINT_COPY_FILE, &mut cfdin);
        if file_hf == -1 {
            cb.set_error(FDIERROR_USER_ABORT, 0);
            result = FALSE;
            break;
        }
        if file_hf == 0 {
            continue;
        }

        let fol_idx = if file.i_folder == CFFILE_CONTINUED_TO_NEXT {
            if cabs[0].folders.is_empty() {
                cb.call_close(file_hf);
                cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
                result = FALSE;
                break;
            }
            cabs[0].folders.len() - 1
        } else {
            file.i_folder as usize
        };
        if fol_idx >= cabs[0].folders.len() {
            cb.call_close(file_hf);
            cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
            result = FALSE;
            break;
        }

        let fol = cabs[0].folders[fol_idx].clone();
        let comp_kind = fol.type_compress & TCOMP_MASK_TYPE;
        if comp_kind != TCOMP_TYPE_NONE && comp_kind != TCOMP_TYPE_MSZIP {
            log::warn!(
                "cabinet!FDICopy: unsupported CAB compression type {:#x} (only NONE and MSZIP are supported)",
                fol.type_compress
            );
            cb.call_close(file_hf);
            cb.set_error(FDIERROR_BAD_COMPR_TYPE, 0);
            result = FALSE;
            break;
        }

        let need_reset = decomp.folder_idx != Some(fol_idx) || file.uoff_folder_start < decomp.uncomp_offset;
        if need_reset {
            if cb.call_seek(cabs[0].hf, fol.coff_cab_start as i32, SEEK_SET) < 0 {
                cb.call_close(file_hf);
                cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
                result = FALSE;
                break;
            }
            decomp.reset(fol_idx, fol.type_compress);
        }

        let mut decomp_err = Ok(());
        if file.uoff_folder_start > decomp.uncomp_offset {
            let skip = file.uoff_folder_start - decomp.uncomp_offset;
            decomp_err = decomp.pump_bytes(cb, &mut cabs, skip, None, cab_path, notify, pv_user);
        }
        if decomp_err.is_ok() {
            decomp_err = decomp.pump_bytes(
                cb,
                &mut cabs,
                file.cb_file,
                Some(file_hf),
                cab_path,
                notify,
                pv_user,
            );
        }

        if let Err(err_code) = decomp_err {
            cb.call_close(file_hf);
            cb.set_error(err_code, 0);
            result = FALSE;
            break;
        }

        let mut close_fdin = FDINOTIFICATION {
            cb: if (file.attribs & CFFILE_A_EXEC) != 0 { 1 } else { 0 },
            psz1: file.name_z.as_mut_ptr(),
            psz2: empty.as_mut_ptr(),
            psz3: empty.as_mut_ptr(),
            pv: pv_user,
            hf: file_hf,
            date: file.date,
            time: file.time,
            attribs: file.attribs,
            setID: 0,
            iCabinet: 0,
            iFolder: file.i_folder,
            fdie: FDIERROR_NONE,
        };
        let close_ret = notify.call(FDINT_CLOSE_FILE_INFO, &mut close_fdin);
        if close_ret == -1 || close_ret == 0 {
            cb.set_error(FDIERROR_USER_ABORT, 0);
            result = FALSE;
            break;
        }
        if let FdiNotify::ExtractSession(target) = notify {
            if let Err(error) = target.finish(&cabs) {
                cb.set_error(FDIERROR_TARGET_FILE, error as i32);
                result = FALSE;
                break;
            }
        }
    }

    for c in cabs {
        cb.call_close(c.hf);
    }
    result
}

pub unsafe extern "win64" fn FDICopy(
    hfdi: *mut c_void,
    pszCabinet: LPSTR,
    pszCabPath: LPSTR,
    _flags: i32,
    pfnfdin: LPVOID,
    _pfnfdid: LPVOID,
    pvUser: LPVOID,
) -> BOOL {
    let Some(cb) = get_fdi(hfdi) else {
        return FALSE;
    };
    if pfnfdin.is_null() {
        cb.set_error(FDIERROR_NONE, ERROR_BAD_ARGUMENTS as i32);
        return FALSE;
    }
    let cab_name = if pszCabinet.is_null() { String::new() } else { from_ansi(pszCabinet) };
    let cab_path = if pszCabPath.is_null() { String::new() } else { from_ansi(pszCabPath) };
    let io = FdiIo::Guest(cb);
    let notify = FdiNotify::Guest(pfnfdin as usize);
    fdi_copy_impl(&io, &cab_name, &cab_path, &notify, pvUser)
}

pub unsafe extern "win64" fn FDIDestroy(hfdi: *mut c_void) -> BOOL {
    if hfdi.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let removed = fdi_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hfdi as usize));
    let Some(cb) = removed else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    cb.call_free(hfdi);
    TRUE
}

pub unsafe extern "win64" fn FDITruncateCabinet(
    hfdi: *mut c_void,
    pszCabinetName: LPSTR,
    iFolderToDelete: u16,
) -> BOOL {
    let Some(cb) = get_fdi(hfdi) else {
        return FALSE;
    };
    if pszCabinetName.is_null() {
        cb.set_error(FDIERROR_NONE, ERROR_BAD_ARGUMENTS as i32);
        return FALSE;
    }
    let mut name_z = from_ansi(pszCabinetName).into_bytes();
    name_z.push(0);
    let hf = cb.call_open(
        &mut name_z,
        MSVC_O_RDWR | MSVC_O_BINARY,
        MSVC_S_IREAD | MSVC_S_IWRITE,
    );
    if hf == -1 {
        cb.set_error(FDIERROR_CABINET_NOT_FOUND, 0);
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    }

    let io = FdiIo::Guest(cb);
    let Some(hdr) = fdi_parse_header(&io, hf, true) else {
        io.call_close(hf);
        return FALSE;
    };
    if iFolderToDelete >= hdr.info.cFolders {
        io.call_close(hf);
        return TRUE;
    }

    let Ok((folders, files)) = fdi_read_folders_and_files(&io, hf, &hdr) else {
        io.call_close(hf);
        io.set_error(FDIERROR_CORRUPT_CABINET, 0);
        return FALSE;
    };

    let keep_folders = iFolderToDelete as usize;
    let kept_files: Vec<ParsedFile> = files
        .into_iter()
        .filter(|f| (f.i_folder as usize) < keep_folders)
        .collect();

    // Read raw CFDATA blocks for kept folders so we can rewrite a compact valid cabinet.
    let mut folder_raw_blocks: Vec<Vec<u8>> = Vec::with_capacity(keep_folders);
    for fol in &folders[..keep_folders] {
        if cb.call_seek(hf, fol.coff_cab_start as i32, SEEK_SET) < 0 {
            cb.call_close(hf);
            cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
            return FALSE;
        }
        let mut raw = Vec::new();
        for _ in 0..fol.c_cfdata {
            let mut dh = vec![0u8; CFDATA_SIZEOF + hdr.block_resv as usize];
            if cb.call_read(hf, &mut dh) != dh.len() as u32 {
                cb.call_close(hf);
                cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
                return FALSE;
            }
            let cb_data = u16::from_le_bytes(dh[4..6].try_into().unwrap()) as usize;
            let mut payload = vec![0u8; cb_data];
            if cb_data > 0 && cb.call_read(hf, &mut payload) != cb_data as u32 {
                cb.call_close(hf);
                cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
                return FALSE;
            }
            raw.extend_from_slice(&dh);
            raw.extend_from_slice(&payload);
        }
        folder_raw_blocks.push(raw);
    }

    // Read existing header bytes up to `folders_offset` so reserves/prev/next strings stay intact.
    if hdr.folders_offset < CFHEAD_SIZEOF as i32 || cb.call_seek(hf, 0, SEEK_SET) < 0 {
        cb.call_close(hf);
        cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
        return FALSE;
    }
    let mut header_bytes = vec![0u8; hdr.folders_offset as usize];
    if cb.call_read(hf, &mut header_bytes) != header_bytes.len() as u32 {
        cb.call_close(hf);
        cb.set_error(FDIERROR_CORRUPT_CABINET, 0);
        return FALSE;
    }

    let folder_stride = CFFOLD_SIZEOF + hdr.folder_resv as usize;
    let new_coff_files = header_bytes.len() + keep_folders * folder_stride;
    let files_bytes_len: usize = kept_files.iter().map(|f| CFFILE_SIZEOF + f.name_z.len()).sum();
    let data_start_base = new_coff_files + files_bytes_len;
    let total_data_len: usize = folder_raw_blocks.iter().map(Vec::len).sum();
    let new_total_size = data_start_base + total_data_len;

    header_bytes[0x08..0x0C].copy_from_slice(&(new_total_size as u32).to_le_bytes());
    header_bytes[0x10..0x14].copy_from_slice(&(new_coff_files as u32).to_le_bytes());
    header_bytes[0x1A..0x1C].copy_from_slice(&(keep_folders as u16).to_le_bytes());
    header_bytes[0x1C..0x1E].copy_from_slice(&(kept_files.len() as u16).to_le_bytes());

    let mut out = header_bytes;
    let mut cur_data_off = data_start_base;
    for (fol, raw) in folders[..keep_folders].iter().zip(folder_raw_blocks.iter()) {
        out.extend_from_slice(&(cur_data_off as u32).to_le_bytes());
        out.extend_from_slice(&fol.c_cfdata.to_le_bytes());
        out.extend_from_slice(&fol.type_compress.to_le_bytes());
        out.resize(out.len() + hdr.folder_resv as usize, 0);
        cur_data_off += raw.len();
    }
    for f in &kept_files {
        out.extend_from_slice(&f.cb_file.to_le_bytes());
        out.extend_from_slice(&f.uoff_folder_start.to_le_bytes());
        out.extend_from_slice(&f.i_folder.to_le_bytes());
        out.extend_from_slice(&f.date.to_le_bytes());
        out.extend_from_slice(&f.time.to_le_bytes());
        out.extend_from_slice(&f.attribs.to_le_bytes());
        out.extend_from_slice(&f.name_z);
    }
    for raw in &folder_raw_blocks {
        out.extend_from_slice(raw);
    }

    let ok = cb.call_seek(hf, 0, SEEK_SET) == 0
        && cb.call_write(hf, &out) == out.len() as u32
        && cb.call_write(hf, &[]) == 0;
    cb.call_close(hf);
    if !ok {
        cb.set_error(FDIERROR_TARGET_FILE, 0);
        return FALSE;
    }
    TRUE
}

// ---------------------------------------------------------------------------
// FCI Engine & Exported Win64 APIs (CABINET.10 .. CABINET.14)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct FciDataBlock {
    compressed: Vec<u8>,
    uncompressed_len: u16,
}

#[derive(Clone)]
struct FciFileEntry {
    name: String,
    size: u32,
    offset_in_folder: u32,
    folder_idx: u16,
    date: u16,
    time: u16,
    attribs: u16,
}

struct FciCompletedFolder {
    comp_type: u16,
    files: Vec<FciFileEntry>,
    blocks: Vec<FciDataBlock>,
}

struct FciContext {
    perf: usize,
    fileplaced: usize,
    free: usize,
    open: usize,
    read: usize,
    write: usize,
    close: usize,
    seek: usize,
    delete: usize,
    _gettemp: usize,
    ccab: CCAB,
    pccab: usize,
    pv: usize,
    comp_type: u16,
    uncomp_buf: Vec<u8>,
    folder_uncomp_bytes: u32,
    folder_comp_bytes: u32,
    pending_blocks: Vec<FciDataBlock>,
    pending_files: Vec<FciFileEntry>,
    completed_folders: Vec<FciCompletedFolder>,
    prev_cab: Option<String>,
    prev_disk: Option<String>,
}

impl FciContext {
    unsafe fn set_error(&self, oper: i32, err_type: i32) {
        if self.perf != 0 {
            std::ptr::write_unaligned(
                self.perf as *mut ERF,
                ERF {
                    erfOper: oper,
                    erfType: err_type,
                    fError: TRUE,
                },
            );
        }
        if err_type != 0 {
            set_last_error(err_type as u32);
        }
    }

    unsafe fn call_open(&self, path_z: &mut [u8], oflag: i32, pmode: i32, err: &mut i32) -> isize {
        crate::call_guest8(
            self.open,
            path_z.as_mut_ptr() as usize as u64,
            oflag as u32 as u64,
            pmode as u32 as u64,
            (err as *mut i32) as usize as u64,
            self.pv as u64,
            0,
            0,
            0,
        ) as isize
    }

    unsafe fn call_read(&self, hf: isize, buf: &mut [u8], err: &mut i32) -> u32 {
        crate::call_guest8(
            self.read,
            hf as u64,
            buf.as_mut_ptr() as usize as u64,
            buf.len() as u64,
            (err as *mut i32) as usize as u64,
            self.pv as u64,
            0,
            0,
            0,
        ) as u32
    }

    unsafe fn call_write(&self, hf: isize, buf: &[u8], err: &mut i32) -> u32 {
        crate::call_guest8(
            self.write,
            hf as u64,
            buf.as_ptr() as usize as u64,
            buf.len() as u64,
            (err as *mut i32) as usize as u64,
            self.pv as u64,
            0,
            0,
            0,
        ) as u32
    }

    unsafe fn call_close(&self, hf: isize, err: &mut i32) -> i32 {
        crate::call_guest8(
            self.close,
            hf as u64,
            (err as *mut i32) as usize as u64,
            self.pv as u64,
            0,
            0,
            0,
            0,
            0,
        ) as i32
    }

    unsafe fn call_seek(&self, hf: isize, dist: i32, seektype: i32, err: &mut i32) -> i32 {
        crate::call_guest8(
            self.seek,
            hf as u64,
            dist as i64 as u64,
            seektype as u32 as u64,
            (err as *mut i32) as usize as u64,
            self.pv as u64,
            0,
            0,
            0,
        ) as i32
    }

    unsafe fn call_delete(&self, path_z: &mut [u8], err: &mut i32) -> i32 {
        crate::call_guest8(
            self.delete,
            path_z.as_mut_ptr() as usize as u64,
            (err as *mut i32) as usize as u64,
            self.pv as u64,
            0,
            0,
            0,
            0,
            0,
        ) as i32
    }

    unsafe fn call_status(&self, status_fn: usize, ty: u32, cb1: u32, cb2: u32) -> i32 {
        if status_fn == 0 {
            return 0;
        }
        crate::call_guest8(
            status_fn,
            ty as u64,
            cb1 as u64,
            cb2 as u64,
            self.pv as u64,
            0,
            0,
            0,
            0,
        ) as i32
    }

    unsafe fn call_file_placed(&mut self, name: &str, size: u32, cont: BOOL) -> i32 {
        if self.fileplaced == 0 {
            return 0;
        }
        let mut name_z = name.as_bytes().to_vec();
        name_z.push(0);
        crate::call_guest8(
            self.fileplaced,
            (&mut self.ccab as *mut CCAB) as usize as u64,
            name_z.as_mut_ptr() as usize as u64,
            size as u64,
            cont as u32 as u64,
            self.pv as u64,
            0,
            0,
            0,
        ) as i32
    }

    unsafe fn flush_uncomp_chunk(&mut self, status_fn: usize) -> bool {
        if self.uncomp_buf.is_empty() {
            return true;
        }
        let uncomp_len = self.uncomp_buf.len() as u16;
        let compressed = match self.comp_type & TCOMP_MASK_TYPE {
            TCOMP_TYPE_NONE => std::mem::take(&mut self.uncomp_buf),
            TCOMP_TYPE_MSZIP => {
                let raw = std::mem::take(&mut self.uncomp_buf);
                match mszip_compress_block(&raw) {
                    Ok(c) => c,
                    Err(()) => {
                        self.set_error(FCIERR_MCI_FAIL, 0);
                        return false;
                    }
                }
            }
            _ => {
                self.set_error(FCIERR_BAD_COMPR_TYPE, 0);
                return false;
            }
        };
        let comp_len = compressed.len() as u32;
        self.folder_comp_bytes = self.folder_comp_bytes.wrapping_add(comp_len);
        self.pending_blocks.push(FciDataBlock {
            compressed,
            uncompressed_len: uncomp_len,
        });
        if self.call_status(status_fn, STATUS_FILE, comp_len, uncomp_len as u32) == -1 {
            self.set_error(FCIERR_USER_ABORT, 0);
            return false;
        }
        true
    }

    unsafe fn flush_folder(&mut self, status_fn: usize) -> bool {
        if self.pending_files.is_empty() && self.uncomp_buf.is_empty() && self.pending_blocks.is_empty() {
            return true;
        }
        if !self.flush_uncomp_chunk(status_fn) {
            return false;
        }
        let folder_idx = self.completed_folders.len() as u16;
        let mut files = std::mem::take(&mut self.pending_files);
        let blocks = std::mem::take(&mut self.pending_blocks);
        for f in &mut files {
            f.folder_idx = folder_idx;
            self.call_file_placed(&f.name, f.size, FALSE);
        }
        let total_comp: u32 = blocks.iter().map(|b| b.compressed.len() as u32).sum();
        if self.call_status(status_fn, STATUS_FOLDER, total_comp, total_comp) == -1 {
            self.set_error(FCIERR_USER_ABORT, 0);
            return false;
        }
        self.completed_folders.push(FciCompletedFolder {
            comp_type: self.comp_type,
            files,
            blocks,
        });
        self.folder_uncomp_bytes = 0;
        self.folder_comp_bytes = 0;
        true
    }

    unsafe fn write_cabinet(
        &mut self,
        f_get_next_cab: bool,
        gnc_fn: usize,
        status_fn: usize,
    ) -> bool {
        if !self.flush_folder(status_fn) {
            return false;
        }

        let mut next_cab_info: Option<(String, String)> = None;
        if f_get_next_cab && gnc_fn != 0 && self.pccab != 0 {
            let mut next_ccab = std::ptr::read_unaligned(self.pccab as *const CCAB);
            next_ccab.iCab += 1;
            std::ptr::write_unaligned(self.pccab as *mut CCAB, next_ccab);
            let est: u32 = self
                .completed_folders
                .iter()
                .flat_map(|f| f.blocks.iter())
                .map(|b| b.compressed.len() as u32 + CFDATA_SIZEOF as u32)
                .sum();
            let ok = crate::call_guest8(
                gnc_fn,
                self.pccab as u64,
                est as u64,
                self.pv as u64,
                0,
                0,
                0,
                0,
                0,
            ) as i32;
            if ok == FALSE {
                self.set_error(FCIERR_NONE, ERROR_FUNCTION_FAILED as i32);
                return false;
            }
            let updated = std::ptr::read_unaligned(self.pccab as *const CCAB);
            next_cab_info = Some((
                cstr_bytes_to_string(&updated.szCab),
                cstr_bytes_to_string(&updated.szDisk),
            ));
        }

        let resv_hdr = self.ccab.cbReserveCFHeader as usize;
        let resv_fol = self.ccab.cbReserveCFFolder as usize;
        let resv_dat = self.ccab.cbReserveCFData as usize;
        let has_resv = resv_hdr > 0 || resv_fol > 0 || resv_dat > 0;

        let mut flags = 0u16;
        if self.prev_cab.is_some() {
            flags |= CFHEAD_PREV_CABINET;
        }
        if next_cab_info.is_some() {
            flags |= CFHEAD_NEXT_CABINET;
        }
        if has_resv {
            flags |= CFHEAD_RESERVE_PRESENT;
        }

        let mut header_ext = Vec::new();
        if has_resv {
            header_ext.extend_from_slice(&(resv_hdr as u16).to_le_bytes());
            header_ext.push(resv_fol as u8);
            header_ext.push(resv_dat as u8);
            header_ext.resize(header_ext.len() + resv_hdr, 0);
        }
        if let (Some(pc), Some(pd)) = (&self.prev_cab, &self.prev_disk) {
            header_ext.extend_from_slice(pc.as_bytes());
            header_ext.push(0);
            header_ext.extend_from_slice(pd.as_bytes());
            header_ext.push(0);
        }
        if let Some((nc, nd)) = &next_cab_info {
            header_ext.extend_from_slice(nc.as_bytes());
            header_ext.push(0);
            header_ext.extend_from_slice(nd.as_bytes());
            header_ext.push(0);
        }

        let header_size = CFHEAD_SIZEOF + header_ext.len();
        let c_folders = self.completed_folders.len();
        let folders_size = c_folders * (CFFOLD_SIZEOF + resv_fol);
        let coff_files = header_size + folders_size;

        let mut c_files = 0usize;
        let mut files_size = 0usize;
        for fol in &self.completed_folders {
            c_files += fol.files.len();
            for f in &fol.files {
                files_size += CFFILE_SIZEOF + f.name.len() + 1;
            }
        }

        let data_base = coff_files + files_size;
        let mut folder_offsets = Vec::with_capacity(c_folders);
        let mut cur_data_off = data_base;
        for fol in &self.completed_folders {
            folder_offsets.push(cur_data_off);
            for blk in &fol.blocks {
                cur_data_off += CFDATA_SIZEOF + resv_dat + blk.compressed.len();
            }
        }
        let total_size = cur_data_off;

        let mut cab_bytes = Vec::with_capacity(total_size);
        // Header with temporary "!CAB" signature while writing (finalized to "MSCF" after flush).
        cab_bytes.extend_from_slice(b"!CAB");
        cab_bytes.extend_from_slice(&0u32.to_le_bytes()); // reserved1
        cab_bytes.extend_from_slice(&(total_size as u32).to_le_bytes());
        cab_bytes.extend_from_slice(&0u32.to_le_bytes()); // reserved2
        cab_bytes.extend_from_slice(&(coff_files as u32).to_le_bytes());
        cab_bytes.extend_from_slice(&0u32.to_le_bytes()); // reserved3
        cab_bytes.push(3); // versionMinor
        cab_bytes.push(1); // versionMajor
        cab_bytes.extend_from_slice(&(c_folders as u16).to_le_bytes());
        cab_bytes.extend_from_slice(&(c_files as u16).to_le_bytes());
        cab_bytes.extend_from_slice(&flags.to_le_bytes());
        cab_bytes.extend_from_slice(&self.ccab.setID.to_le_bytes());
        cab_bytes.extend_from_slice(&(self.ccab.iCab as u16).to_le_bytes());
        cab_bytes.extend_from_slice(&header_ext);

        // CFFOLDER entries
        for (fol, &data_off) in self.completed_folders.iter().zip(folder_offsets.iter()) {
            cab_bytes.extend_from_slice(&(data_off as u32).to_le_bytes());
            cab_bytes.extend_from_slice(&(fol.blocks.len() as u16).to_le_bytes());
            cab_bytes.extend_from_slice(&fol.comp_type.to_le_bytes());
            cab_bytes.resize(cab_bytes.len() + resv_fol, 0);
        }

        // CFFILE entries
        for fol in &self.completed_folders {
            for f in &fol.files {
                cab_bytes.extend_from_slice(&f.size.to_le_bytes());
                cab_bytes.extend_from_slice(&f.offset_in_folder.to_le_bytes());
                cab_bytes.extend_from_slice(&f.folder_idx.to_le_bytes());
                cab_bytes.extend_from_slice(&f.date.to_le_bytes());
                cab_bytes.extend_from_slice(&f.time.to_le_bytes());
                cab_bytes.extend_from_slice(&f.attribs.to_le_bytes());
                cab_bytes.extend_from_slice(f.name.as_bytes());
                cab_bytes.push(0);
            }
        }

        // CFDATA entries with verified checksums
        for fol in &self.completed_folders {
            for blk in &fol.blocks {
                let mut meta = Vec::with_capacity(4 + resv_dat);
                meta.extend_from_slice(&(blk.compressed.len() as u16).to_le_bytes());
                meta.extend_from_slice(&blk.uncompressed_len.to_le_bytes());
                meta.resize(4 + resv_dat, 0);
                let csum = cab_checksum(&meta, cab_checksum(&blk.compressed, 0));
                cab_bytes.extend_from_slice(&csum.to_le_bytes());
                cab_bytes.extend_from_slice(&meta);
                cab_bytes.extend_from_slice(&blk.compressed);
            }
        }
        debug_assert_eq!(cab_bytes.len(), total_size);

        let cab_dir = cstr_bytes_to_string(&self.ccab.szCabPath);
        let cab_file = cstr_bytes_to_string(&self.ccab.szCab);
        let mut out_path = Vec::with_capacity(cab_dir.len() + cab_file.len() + 1);
        out_path.extend_from_slice(cab_dir.as_bytes());
        out_path.extend_from_slice(cab_file.as_bytes());
        out_path.push(0);

        let mut err = 0i32;
        let hf = self.call_open(
            &mut out_path,
            MSVC_O_RDWR | MSVC_O_CREAT | MSVC_O_TRUNC | MSVC_O_BINARY,
            MSVC_S_IREAD | MSVC_S_IWRITE,
            &mut err,
        );
        if hf == -1 {
            self.set_error(FCIERR_CAB_FILE, err);
            return false;
        }

        let written = self.call_write(hf, &cab_bytes, &mut err);
        if written as usize != cab_bytes.len() {
            self.call_close(hf, &mut err);
            self.call_delete(&mut out_path, &mut err);
            self.set_error(FCIERR_CAB_FILE, err);
            return false;
        }

        // Finalize header signature from "!CAB" to "MSCF".
        if self.call_seek(hf, 0, SEEK_SET, &mut err) != 0 || self.call_write(hf, b"MSCF", &mut err) != 4 {
            self.call_close(hf, &mut err);
            self.call_delete(&mut out_path, &mut err);
            self.set_error(FCIERR_CAB_FILE, err);
            return false;
        }
        self.call_close(hf, &mut err);

        self.completed_folders.clear();
        self.call_status(status_fn, STATUS_CABINET, total_size as u32, total_size as u32);

        if next_cab_info.is_some() && self.pccab != 0 {
            self.prev_cab = Some(cab_file);
            self.prev_disk = Some(cstr_bytes_to_string(&self.ccab.szDisk));
            self.ccab = std::ptr::read_unaligned(self.pccab as *const CCAB);
        }
        true
    }
}

fn fci_table() -> &'static Mutex<HashMap<usize, FciContext>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, FciContext>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn take_fci(hfci: *mut c_void) -> Option<FciContext> {
    if hfci.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return None;
    }
    let ctx = fci_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hfci as usize));
    if ctx.is_none() {
        set_last_error(ERROR_INVALID_HANDLE);
    }
    ctx
}

fn put_fci(hfci: *mut c_void, ctx: FciContext) {
    fci_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(hfci as usize, ctx);
}

pub unsafe extern "win64" fn FCICreate(
    perf: *mut ERF,
    pfnfiledest: LPVOID,
    pfnalloc: LPVOID,
    pfnfree: LPVOID,
    pfnopen: LPVOID,
    pfnread: LPVOID,
    pfnwrite: LPVOID,
    pfnclose: LPVOID,
    pfnseek: LPVOID,
    pfndelete: LPVOID,
    pfnfcigtf: LPVOID,
    pccab: *mut CCAB,
    pv: LPVOID,
) -> *mut c_void {
    if perf.is_null() {
        set_last_error(ERROR_BAD_ARGUMENTS);
        return std::ptr::null_mut();
    }
    if pfnalloc.is_null()
        || pfnfree.is_null()
        || pfnopen.is_null()
        || pfnread.is_null()
        || pfnwrite.is_null()
        || pfnclose.is_null()
        || pfnseek.is_null()
        || pfndelete.is_null()
        || pfnfcigtf.is_null()
        || pccab.is_null()
    {
        std::ptr::write_unaligned(
            perf,
            ERF {
                erfOper: FCIERR_NONE,
                erfType: ERROR_BAD_ARGUMENTS as i32,
                fError: TRUE,
            },
        );
        set_last_error(ERROR_BAD_ARGUMENTS);
        return std::ptr::null_mut();
    }

    let token = crate::call_guest8(pfnalloc as usize, 64, 0, 0, 0, 0, 0, 0, 0) as usize as *mut c_void;
    if token.is_null() {
        std::ptr::write_unaligned(
            perf,
            ERF {
                erfOper: FCIERR_ALLOC_FAIL,
                erfType: ERROR_NOT_ENOUGH_MEMORY as i32,
                fError: TRUE,
            },
        );
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    }

    let ccab = std::ptr::read_unaligned(pccab);
    let ctx = FciContext {
        perf: perf as usize,
        fileplaced: pfnfiledest as usize,
        free: pfnfree as usize,
        open: pfnopen as usize,
        read: pfnread as usize,
        write: pfnwrite as usize,
        close: pfnclose as usize,
        seek: pfnseek as usize,
        delete: pfndelete as usize,
        _gettemp: pfnfcigtf as usize,
        ccab,
        pccab: pccab as usize,
        pv: pv as usize,
        comp_type: TCOMP_TYPE_NONE,
        uncomp_buf: Vec::new(),
        folder_uncomp_bytes: 0,
        folder_comp_bytes: 0,
        pending_blocks: Vec::new(),
        pending_files: Vec::new(),
        completed_folders: Vec::new(),
        prev_cab: None,
        prev_disk: None,
    };
    put_fci(token, ctx);
    token
}

pub unsafe extern "win64" fn FCIAddFile(
    hfci: *mut c_void,
    pszSourceFile: LPSTR,
    pszFileName: LPSTR,
    fExecute: BOOL,
    pfnfcignc: LPVOID,
    pfnfcis: LPVOID,
    pfnfcigoi: LPVOID,
    typeCompress: u16,
) -> BOOL {
    let Some(mut ctx) = take_fci(hfci) else {
        return FALSE;
    };
    let status_fn = pfnfcis as usize;
    let goi_fn = pfnfcigoi as usize;

    if pszSourceFile.is_null()
        || pszFileName.is_null()
        || pfnfcignc.is_null()
        || pfnfcis.is_null()
        || pfnfcigoi.is_null()
    {
        ctx.set_error(FCIERR_NONE, ERROR_BAD_ARGUMENTS as i32);
        put_fci(hfci, ctx);
        return FALSE;
    }

    let dest_name = from_ansi(pszFileName);
    if dest_name.len() >= CB_MAX_FILENAME {
        ctx.set_error(FCIERR_NONE, ERROR_BAD_ARGUMENTS as i32);
        put_fci(hfci, ctx);
        return FALSE;
    }

    let comp_kind = typeCompress & TCOMP_MASK_TYPE;
    if comp_kind != TCOMP_TYPE_NONE && comp_kind != TCOMP_TYPE_MSZIP {
        ctx.set_error(FCIERR_BAD_COMPR_TYPE, 0);
        put_fci(hfci, ctx);
        return FALSE;
    }

    if comp_kind != ctx.comp_type {
        if !ctx.pending_files.is_empty() && !ctx.flush_folder(status_fn) {
            put_fci(hfci, ctx);
            return FALSE;
        }
        ctx.comp_type = comp_kind;
    }

    let mut date = 0u16;
    let mut time = 0u16;
    let mut attribs = 0u16;
    let mut err = 0i32;
    let src_hf = crate::call_guest8(
        goi_fn,
        pszSourceFile as usize as u64,
        (&mut date as *mut u16) as usize as u64,
        (&mut time as *mut u16) as usize as u64,
        (&mut attribs as *mut u16) as usize as u64,
        (&mut err as *mut i32) as usize as u64,
        ctx.pv as u64,
        0,
        0,
    ) as isize;
    if src_hf == -1 {
        ctx.set_error(FCIERR_OPEN_SRC, err);
        put_fci(hfci, ctx);
        return FALSE;
    }
    if fExecute != FALSE {
        attribs |= CFFILE_A_EXEC;
    }

    let offset_in_folder = ctx.folder_uncomp_bytes;
    let mut file_size = 0u32;
    let mut read_buf = vec![0u8; CB_MAX_CHUNK];
    let mut ok = true;

    loop {
        let space = CB_MAX_CHUNK - ctx.uncomp_buf.len();
        let n = ctx.call_read(src_hf, &mut read_buf[..space], &mut err);
        if n == 0 {
            break;
        }
        if n == u32::MAX || (n as usize) > space {
            ctx.set_error(FCIERR_READ_SRC, err);
            ok = false;
            break;
        }
        ctx.uncomp_buf.extend_from_slice(&read_buf[..n as usize]);
        file_size = file_size.wrapping_add(n);
        ctx.folder_uncomp_bytes = ctx.folder_uncomp_bytes.wrapping_add(n);

        if ctx.uncomp_buf.len() == CB_MAX_CHUNK && !ctx.flush_uncomp_chunk(status_fn) {
            ok = false;
            break;
        }
    }

    let mut close_err = 0i32;
    ctx.call_close(src_hf, &mut close_err);

    if ok {
        ctx.pending_files.push(FciFileEntry {
            name: dest_name,
            size: file_size,
            offset_in_folder,
            folder_idx: ctx.completed_folders.len() as u16,
            date,
            time,
            attribs,
        });
        if ctx.ccab.cbFolderThresh > 0 && ctx.folder_comp_bytes >= ctx.ccab.cbFolderThresh {
            ok = ctx.flush_folder(status_fn);
        }
    }

    put_fci(hfci, ctx);
    if ok { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn FCIFlushFolder(
    hfci: *mut c_void,
    pfnfcignc: LPVOID,
    pfnfcis: LPVOID,
) -> BOOL {
    let Some(mut ctx) = take_fci(hfci) else {
        return FALSE;
    };
    if pfnfcignc.is_null() || pfnfcis.is_null() {
        ctx.set_error(FCIERR_NONE, ERROR_BAD_ARGUMENTS as i32);
        put_fci(hfci, ctx);
        return FALSE;
    }
    let ok = ctx.flush_folder(pfnfcis as usize);
    put_fci(hfci, ctx);
    if ok { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn FCIFlushCabinet(
    hfci: *mut c_void,
    fGetNextCab: BOOL,
    pfnfcignc: LPVOID,
    pfnfcis: LPVOID,
) -> BOOL {
    let Some(mut ctx) = take_fci(hfci) else {
        return FALSE;
    };
    if pfnfcignc.is_null() || pfnfcis.is_null() {
        ctx.set_error(FCIERR_NONE, ERROR_BAD_ARGUMENTS as i32);
        put_fci(hfci, ctx);
        return FALSE;
    }
    let ok = ctx.write_cabinet(fGetNextCab != FALSE, pfnfcignc as usize, pfnfcis as usize);
    put_fci(hfci, ctx);
    if ok { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn FCIDestroy(hfci: *mut c_void) -> BOOL {
    let Some(ctx) = take_fci(hfci) else {
        return FALSE;
    };
    crate::call_guest8(ctx.free, hfci as usize as u64, 0, 0, 0, 0, 0, 0, 0);
    TRUE
}

// ---------------------------------------------------------------------------
// GetDllVersion (CABINET.1), DllGetVersion (CABINET.2) & Extract (CABINET.3)
// ---------------------------------------------------------------------------

// Both legacy entry points describe this built-in's existing Windows 10
// compatibility version. The Wine 12.0-rc2 cabinet.spec lists the first
// ordinal without its ABI. Microsoft documents a distinct no-argument
// LPCSTR return at learn.microsoft.com/windows/win32/devnotes/getdllversion.
const CABINET_FILE_VERSION: (u32, u32) = (10 << 16, (19041 << 16) | 1);

pub unsafe extern "win64" fn GetDllVersion() -> LPCSTR {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            let (ms, ls) = CABINET_FILE_VERSION;
            format!("{}.{}.{}.{}\0", ms >> 16, ms & 0xffff, ls >> 16, ls & 0xffff)
        })
        .as_ptr()
}

pub unsafe extern "win64" fn DllGetVersion(info: *mut CABINETDLLVERSIONINFO) {
    if info.is_null() {
        return;
    }
    let cb = std::ptr::read_unaligned(std::ptr::addr_of!((*info).cbStruct));
    if (cb as usize) < std::mem::size_of::<CABINETDLLVERSIONINFO>() {
        return;
    }
    let (ms, ls) = CABINET_FILE_VERSION;
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*info).dwFileVersionMS), ms);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*info).dwFileVersionLS), ls);
}

unsafe fn extract_fdi_open(psz_file: *mut u8, oflag: i32, _pmode: i32) -> isize {
    let acc = oflag & 0x3;
    let (access, share) = match acc {
        0 => (0x8000_0000u32, 1 | 4),           // GENERIC_READ
        1 => (0x4000_0000u32, 1 | 2 | 4),       // GENERIC_WRITE
        _ => (0xC000_0000u32, 1 | 2 | 4),       // GENERIC_READ | GENERIC_WRITE
    };
    let disp = if (oflag & MSVC_O_CREAT) != 0 {
        if (oflag & MSVC_O_TRUNC) != 0 { 2 } else { 4 } // CREATE_ALWAYS / OPEN_ALWAYS
    } else if (oflag & MSVC_O_TRUNC) != 0 {
        5 // TRUNCATE_EXISTING
    } else {
        3 // OPEN_EXISTING
    };
    let h = crate::kernel32::file::CreateFileA(
        psz_file,
        access,
        share,
        std::ptr::null_mut(),
        disp,
        0,
        std::ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE { -1 } else { h as isize }
}

unsafe fn extract_fdi_read(hf: isize, pv: *mut c_void, cb: u32) -> u32 {
    let mut got = 0u32;
    if crate::kernel32::file::ReadFile(hf as HANDLE, pv, cb, &mut got, std::ptr::null_mut()) != FALSE {
        got
    } else {
        u32::MAX
    }
}

unsafe fn extract_fdi_write(hf: isize, pv: *mut c_void, cb: u32) -> u32 {
    let mut written = 0u32;
    if crate::kernel32::file::WriteFile(hf as HANDLE, pv as *const c_void, cb, &mut written, std::ptr::null_mut()) != FALSE {
        if written != cb {
            set_last_error(ERROR_GEN_FAILURE);
        }
        written
    } else {
        u32::MAX
    }
}

unsafe fn extract_fdi_close(hf: isize) -> i32 {
    if crate::handles::close(hf as HANDLE) { 0 } else { -1 }
}

unsafe fn extract_fdi_seek(hf: isize, dist: i32, seektype: i32) -> i32 {
    crate::kernel32::file::SetFilePointer(hf as HANDLE, dist, std::ptr::null_mut(), seektype as u32) as i32
}

// Based on Wine 12.0-rc2 dlls/cabinet/cabinet_main.c fdi_notify_extract.
// Copyright 2002 Patrik Stridvall. SPDX-License-Identifier: LGPL-2.1-or-later
// Use a directory anchored to the guest mount and report all output failures.
unsafe fn extract_fdi_notify(target: &extract::Destination, fdint: i32, fdin: &FDINOTIFICATION) -> Result<isize, u32> {
    let sess = fdin.pv as *mut SESSION;
    if sess.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    match fdint {
        FDINT_COPY_FILE => {
            let rel_name = from_ansi(fdin.psz1);
            let prev_sz = std::ptr::read_unaligned(std::ptr::addr_of!((*sess).FileSize));
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*sess).FileSize), prev_sz.wrapping_add(fdin.cb));

            let op = std::ptr::read_unaligned(std::ptr::addr_of!((*sess).Operation));
            let mut node = target.node(&rel_name);
            if (op & EXTRACT_FILLFILELIST) != 0 {
                let dest = target.display.trim_end_matches(['\\', '/']);
                let full_win = format!("{dest}\\{rel_name}");
                let mut current = [0u8; 260];
                if full_win.len() >= current.len() {
                    return Err(ERROR_INVALID_NAME);
                }
                current[..full_win.len()].copy_from_slice(full_win.as_bytes());
                let count = std::ptr::addr_of_mut!((*sess).FileCount);
                let next_count = count.read_unaligned().checked_add(1).ok_or(ERROR_INVALID_DATA)?;
                node = crate::heap::alloc(std::mem::size_of::<FILELIST>(), true) as *mut FILELIST;
                if node.is_null() {
                    return Err(ERROR_NOT_ENOUGH_MEMORY);
                }
                let name_buf = crate::heap::alloc(rel_name.len() + 1, true) as *mut u8;
                if name_buf.is_null() {
                    crate::heap::free(node.cast());
                    return Err(ERROR_NOT_ENOUGH_MEMORY);
                }
                std::ptr::copy_nonoverlapping(rel_name.as_ptr(), name_buf, rel_name.len());
                let head = std::ptr::addr_of_mut!((*sess).FileList);
                node.write_unaligned(FILELIST {
                    FileName: name_buf,
                    next: head.read_unaligned(),
                    DoExtract: TRUE,
                });
                head.write_unaligned(node);
                count.write_unaligned(next_count);
                std::ptr::addr_of_mut!((*sess).CurrentFile).write_unaligned(current);
            }
            let Some(handle) = target.create(&rel_name)? else {
                return Ok(0);
            };
            if !node.is_null() {
                std::ptr::addr_of_mut!((*node).DoExtract).write_unaligned(FALSE);
            }
            Ok(handle as isize)
        }
        FDINT_CLOSE_FILE_INFO => {
            let handle = fdin.hf as HANDLE;
            let flushed = crate::kernel32::file::get_file(handle)
                .ok_or(ERROR_INVALID_HANDLE)
                .and_then(|file| file.file().sync_data().map_err(extract::io_error));
            let closed = crate::handles::close(handle);
            flushed?;
            if !closed {
                return Err(ERROR_INVALID_HANDLE);
            }
            Ok(TRUE as isize)
        }
        _ => Ok(0),
    }
}

pub unsafe extern "win64" fn Extract(dest: *mut SESSION, szCabName: LPCSTR) -> HRESULT {
    if dest.is_null() || szCabName.is_null() {
        return E_INVALIDARG;
    }
    extract_session(dest, &from_ansi(szCabName), None)
}

// Advpack's requested names are matched against this same open cabinet before
// writing. No second parse, host-side staging tree or unchecked final copy.
pub(super) fn extract_files(cab: &str, directory: &str, requested: Vec<String>) -> HRESULT {
    let mut session: SESSION = unsafe { std::mem::zeroed() };
    if directory.len() >= session.Destination.len() {
        return E_FAIL;
    }
    session.Destination[..directory.len()].copy_from_slice(directory.as_bytes());
    session.Operation = EXTRACT_EXTRACTFILES;
    unsafe { extract_session(&mut session, cab, Some(requested)) }
}

unsafe fn extract_session(dest: *mut SESSION, cab: &str, advpack: Option<Vec<String>>) -> HRESULT {
    let (dir, file) = match cab.rfind(['\\', '/']) {
        Some(pos) => (&cab[..=pos], &cab[pos + 1..]),
        None => ("", cab),
    };
    let perf = std::ptr::addr_of_mut!((*dest).Error);
    perf.write_unaligned(ERF::default());
    std::ptr::addr_of_mut!((*dest).FileSize).write_unaligned(0);
    let target = match extract::Destination::from_session(dest, advpack) {
        Ok(target) => target,
        Err(error) => {
            write_erf(perf as usize, FDIERROR_TARGET_FILE, error as i32);
            return E_FAIL;
        }
    };
    let io = FdiIo::HostNative { perf: perf as usize };
    let ok = fdi_copy_impl(&io, file, dir, &FdiNotify::ExtractSession(target), dest as LPVOID);
    if ok != FALSE {
        return S_OK;
    }
    // Wine reports the original CreateFile error for a missing cabinet.
    if perf.read_unaligned().erfOper == FDIERROR_CABINET_NOT_FOUND {
        let error = crate::teb::last_error();
        if error != ERROR_SUCCESS {
            return (0x8007_0000 | (error & 0xffff)) as HRESULT;
        }
    }
    E_FAIL
}

// ---------------------------------------------------------------------------
// Windows Compression API (CABINET.30/33/35/40/43/45)
// ---------------------------------------------------------------------------

struct CompressObj {
    algorithm: u32,
    raw: bool,
}

static NEXT_COMP_HANDLE: AtomicUsize = AtomicUsize::new(0x434D_0001);

fn compressor_table() -> &'static Mutex<HashMap<usize, CompressObj>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, CompressObj>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn decompressor_table() -> &'static Mutex<HashMap<usize, CompressObj>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, CompressObj>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Framed buffered MSZIP compression (`[u32 orig_len][u16 comp_len][u16 uncomp_len][CK+deflate]...`).
fn mszip_compress_stream(input: &[u8], raw: bool) -> Result<Vec<u8>, u32> {
    if raw {
        if input.len() > CB_MAX_CHUNK {
            return Err(ERROR_INVALID_PARAMETER);
        }
        return mszip_compress_block(input).map_err(|()| ERROR_GEN_FAILURE);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"MSZP");
    out.extend_from_slice(&(input.len() as u32).to_le_bytes());
    for chunk in input.chunks(CB_MAX_CHUNK) {
        let comp = mszip_compress_block(chunk).map_err(|()| ERROR_GEN_FAILURE)?;
        out.extend_from_slice(&(comp.len() as u16).to_le_bytes());
        out.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        out.extend_from_slice(&comp);
    }
    Ok(out)
}

fn mszip_decompress_stream(input: &[u8], raw: bool) -> Result<Vec<u8>, u32> {
    if raw {
        if input.len() < 2 || input[0] != b'C' || input[1] != b'K' {
            return Err(ERROR_INVALID_DATA);
        }
        unsafe {
            let mut strm: MacZStream = std::mem::zeroed();
            if host_inflateInit2_(
                &mut strm,
                -15,
                host_zlibVersion(),
                std::mem::size_of::<MacZStream>() as i32,
            ) != Z_OK
            {
                return Err(ERROR_OUTOFMEMORY);
            }
            let payload = &input[2..];
            let mut out = vec![0u8; CB_MAX_CHUNK];
            strm.next_in = payload.as_ptr();
            strm.avail_in = payload.len() as u32;
            strm.next_out = out.as_mut_ptr();
            strm.avail_out = out.len() as u32;
            let rc = host_inflate(&mut strm, Z_FINISH);
            let produced = strm.total_out;
            host_inflateEnd(&mut strm);
            if rc != Z_STREAM_END && rc != Z_OK {
                return Err(ERROR_INVALID_DATA);
            }
            out.truncate(produced);
            return Ok(out);
        }
    }
    if input.len() < 8 || &input[0..4] != b"MSZP" {
        return Err(ERROR_INVALID_DATA);
    }
    let expected = u32::from_le_bytes(input[4..8].try_into().unwrap()) as usize;
    let mut out = Vec::with_capacity(expected.min(input.len().saturating_mul(8)).min(1 << 20));
    let mut pos = 8usize;
    let mut prev: Vec<u8> = Vec::new();
    while pos < input.len() {
        if pos + 4 > input.len() {
            return Err(ERROR_INVALID_DATA);
        }
        let clen = u16::from_le_bytes(input[pos..pos + 2].try_into().unwrap()) as usize;
        let ulen = u16::from_le_bytes(input[pos + 2..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        if pos + clen > input.len() {
            return Err(ERROR_INVALID_DATA);
        }
        let dec = mszip_decompress_block(&input[pos..pos + clen], ulen, &prev)
            .map_err(|_| ERROR_INVALID_DATA)?;
        if out.len().saturating_add(dec.len()) > expected {
            return Err(ERROR_INVALID_DATA);
        }
        out.extend_from_slice(&dec);
        prev = dec;
        pos += clen;
    }
    if out.len() != expected {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(out)
}

pub unsafe extern "win64" fn CreateCompressor(
    Algorithm: u32,
    _AllocationRoutines: LPVOID,
    CompressorHandle: *mut HANDLE,
) -> BOOL {
    if CompressorHandle.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let raw = (Algorithm & COMPRESS_RAW) != 0;
    let algo = Algorithm & !COMPRESS_RAW;
    if algo != COMPRESS_ALGORITHM_MSZIP {
        std::ptr::write_unaligned(CompressorHandle, std::ptr::null_mut());
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let id = NEXT_COMP_HANDLE.fetch_add(4, Ordering::Relaxed);
    compressor_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, CompressObj { algorithm: algo, raw });
    std::ptr::write_unaligned(CompressorHandle, id as HANDLE);
    TRUE
}

pub unsafe extern "win64" fn Compress(
    CompressorHandle: HANDLE,
    UncompressedData: LPCVOID,
    UncompressedDataSize: usize,
    CompressedBuffer: LPVOID,
    CompressedBufferSize: usize,
    CompressedDataSize: *mut usize,
) -> BOOL {
    if CompressedDataSize.is_null() || (UncompressedDataSize > 0 && UncompressedData.is_null()) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let raw = {
        let tbl = compressor_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(obj) = tbl.get(&(CompressorHandle as usize)) else {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        debug_assert_eq!(obj.algorithm, COMPRESS_ALGORITHM_MSZIP);
        obj.raw
    };

    let src = if UncompressedDataSize == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(UncompressedData as *const u8, UncompressedDataSize)
    };
    let compressed = match mszip_compress_stream(src, raw) {
        Ok(c) => c,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    std::ptr::write_unaligned(CompressedDataSize, compressed.len());
    if CompressedBuffer.is_null() || CompressedBufferSize < compressed.len() {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(compressed.as_ptr(), CompressedBuffer as *mut u8, compressed.len());
    TRUE
}

pub unsafe extern "win64" fn CloseCompressor(CompressorHandle: HANDLE) -> BOOL {
    if compressor_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(CompressorHandle as usize))
        .is_some()
    {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn CreateDecompressor(
    Algorithm: u32,
    _AllocationRoutines: LPVOID,
    DecompressorHandle: *mut HANDLE,
) -> BOOL {
    if DecompressorHandle.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let raw = (Algorithm & COMPRESS_RAW) != 0;
    let algo = Algorithm & !COMPRESS_RAW;
    if algo != COMPRESS_ALGORITHM_MSZIP {
        std::ptr::write_unaligned(DecompressorHandle, std::ptr::null_mut());
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let id = NEXT_COMP_HANDLE.fetch_add(4, Ordering::Relaxed);
    decompressor_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, CompressObj { algorithm: algo, raw });
    std::ptr::write_unaligned(DecompressorHandle, id as HANDLE);
    TRUE
}

pub unsafe extern "win64" fn Decompress(
    DecompressorHandle: HANDLE,
    CompressedData: LPCVOID,
    CompressedDataSize: usize,
    UncompressedBuffer: LPVOID,
    UncompressedBufferSize: usize,
    UncompressedDataSize: *mut usize,
) -> BOOL {
    if UncompressedDataSize.is_null() || CompressedData.is_null() || CompressedDataSize == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let raw = {
        let tbl = decompressor_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(obj) = tbl.get(&(DecompressorHandle as usize)) else {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        debug_assert_eq!(obj.algorithm, COMPRESS_ALGORITHM_MSZIP);
        obj.raw
    };

    let src = std::slice::from_raw_parts(CompressedData as *const u8, CompressedDataSize);
    let decompressed = match mszip_decompress_stream(src, raw) {
        Ok(d) => d,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    std::ptr::write_unaligned(UncompressedDataSize, decompressed.len());
    if UncompressedBuffer.is_null() || UncompressedBufferSize < decompressed.len() {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !decompressed.is_empty() {
        std::ptr::copy_nonoverlapping(decompressed.as_ptr(), UncompressedBuffer as *mut u8, decompressed.len());
    }
    TRUE
}

pub unsafe extern "win64" fn CloseDecompressor(DecompressorHandle: HANDLE) -> BOOL {
    if decompressor_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(DecompressorHandle as usize))
        .is_some()
    {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use super::extract::tests::cabinet as test_cabinet;
    use super::*;
    use crate::teb::last_error;

    // -----------------------------------------------------------------------
    // In-memory virtual filesystem for deterministic FCI + FDI round-trip tests
    // -----------------------------------------------------------------------
    #[derive(Default)]
    struct MemFs {
        files: HashMap<String, Vec<u8>>,
        open_handles: HashMap<isize, (String, usize)>,
        next_hf: isize,
        extracted: HashMap<String, Vec<u8>>,
    }

    fn test_memfs() -> &'static Mutex<MemFs> {
        static FS: OnceLock<Mutex<MemFs>> = OnceLock::new();
        FS.get_or_init(|| {
            Mutex::new(MemFs {
                next_hf: 10,
                ..Default::default()
            })
        })
    }

    unsafe extern "C" fn test_alloc(cb: u32) -> *mut c_void {
        crate::heap::alloc(cb as usize, true)
    }

    unsafe extern "C" fn test_alloc_fail(_cb: u32) -> *mut c_void {
        std::ptr::null_mut()
    }

    unsafe extern "C" fn test_free(pv: *mut c_void) {
        crate::heap::free(pv);
    }

    unsafe extern "C" fn mem_fci_open(
        psz_file: *mut u8,
        oflag: i32,
        _pmode: i32,
        _err: *mut i32,
        _pv: *mut c_void,
    ) -> isize {
        let name = from_ansi(psz_file);
        let mut fs = test_memfs().lock().unwrap();
        if (oflag & MSVC_O_TRUNC) != 0 || ((oflag & MSVC_O_CREAT) != 0 && !fs.files.contains_key(&name)) {
            fs.files.insert(name.clone(), Vec::new());
        }
        if !fs.files.contains_key(&name) {
            return -1;
        }
        let hf = fs.next_hf;
        fs.next_hf += 1;
        fs.open_handles.insert(hf, (name, 0));
        hf
    }

    unsafe extern "C" fn mem_fci_read(
        hf: isize,
        buf: *mut c_void,
        cb: u32,
        _err: *mut i32,
        _pv: *mut c_void,
    ) -> u32 {
        let mut fs = test_memfs().lock().unwrap();
        let Some((name, pos)) = fs.open_handles.get(&hf).cloned() else {
            return u32::MAX;
        };
        let Some(data) = fs.files.get(&name) else {
            return u32::MAX;
        };
        let avail = data.len().saturating_sub(pos);
        let take = avail.min(cb as usize);
        if take > 0 {
            std::ptr::copy_nonoverlapping(data.as_ptr().add(pos), buf as *mut u8, take);
            fs.open_handles.get_mut(&hf).unwrap().1 += take;
        }
        take as u32
    }

    unsafe extern "C" fn mem_fci_write(
        hf: isize,
        buf: *mut c_void,
        cb: u32,
        _err: *mut i32,
        _pv: *mut c_void,
    ) -> u32 {
        let mut fs = test_memfs().lock().unwrap();
        let Some((name, pos)) = fs.open_handles.get(&hf).cloned() else {
            return u32::MAX;
        };
        let data = fs.files.entry(name).or_default();
        if cb == 0 {
            data.truncate(pos);
            return 0;
        }
        let src = std::slice::from_raw_parts(buf as *const u8, cb as usize);
        let end = pos + src.len();
        if end > data.len() {
            data.resize(end, 0);
        }
        data[pos..end].copy_from_slice(src);
        fs.open_handles.get_mut(&hf).unwrap().1 = end;
        cb
    }

    unsafe extern "C" fn mem_fci_close(hf: isize, _err: *mut i32, _pv: *mut c_void) -> i32 {
        let mut fs = test_memfs().lock().unwrap();
        if fs.open_handles.remove(&hf).is_some() { 0 } else { -1 }
    }

    unsafe extern "C" fn mem_fci_seek(
        hf: isize,
        dist: i32,
        seektype: i32,
        _err: *mut i32,
        _pv: *mut c_void,
    ) -> i32 {
        let mut fs = test_memfs().lock().unwrap();
        let Some((name, pos)) = fs.open_handles.get(&hf).cloned() else {
            return -1;
        };
        let len = fs.files.get(&name).map_or(0, Vec::len) as i64;
        let new_pos = match seektype {
            0 => dist as i64,
            1 => pos as i64 + dist as i64,
            2 => len + dist as i64,
            _ => return -1,
        };
        if new_pos < 0 {
            return -1;
        }
        fs.open_handles.get_mut(&hf).unwrap().1 = new_pos as usize;
        new_pos as i32
    }

    unsafe extern "C" fn mem_fci_delete(psz_file: *mut u8, _err: *mut i32, _pv: *mut c_void) -> i32 {
        let name = from_ansi(psz_file);
        test_memfs().lock().unwrap().files.remove(&name);
        0
    }

    unsafe extern "C" fn mem_fci_gettemp(buf: *mut u8, cb: i32, _pv: *mut c_void) -> BOOL {
        let s = b"mem_temp.tmp\0";
        if (cb as usize) < s.len() {
            return FALSE;
        }
        std::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        TRUE
    }

    unsafe extern "C" fn mem_fci_fileplaced(
        _pccab: *mut CCAB,
        _psz_file: *mut u8,
        _cb_file: i32,
        _cont: BOOL,
        _pv: *mut c_void,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn mem_fci_gnc(_pccab: *mut CCAB, _cb: u32, _pv: *mut c_void) -> BOOL {
        TRUE
    }

    unsafe extern "C" fn mem_fci_status(_ty: u32, _cb1: u32, _cb2: u32, _pv: *mut c_void) -> i32 {
        0
    }

    unsafe extern "C" fn mem_fci_goi(
        psz_name: *mut u8,
        pdate: *mut u16,
        ptime: *mut u16,
        pattribs: *mut u16,
        err: *mut i32,
        pv: *mut c_void,
    ) -> isize {
        std::ptr::write_unaligned(pdate, 0x5241);
        std::ptr::write_unaligned(ptime, 0x6000);
        std::ptr::write_unaligned(pattribs, 0x20);
        mem_fci_open(psz_name, MSVC_O_RDONLY | MSVC_O_BINARY, MSVC_S_IREAD, err, pv)
    }

    unsafe extern "C" fn mem_fdi_open(psz_file: *mut u8, oflag: i32, pmode: i32) -> isize {
        let mut err = 0i32;
        mem_fci_open(psz_file, oflag, pmode, &mut err, std::ptr::null_mut())
    }

    unsafe extern "C" fn mem_fdi_read(hf: isize, pv: *mut c_void, cb: u32) -> u32 {
        let mut err = 0i32;
        mem_fci_read(hf, pv, cb, &mut err, std::ptr::null_mut())
    }

    unsafe extern "C" fn mem_fdi_write(hf: isize, pv: *mut c_void, cb: u32) -> u32 {
        let mut err = 0i32;
        mem_fci_write(hf, pv, cb, &mut err, std::ptr::null_mut())
    }

    unsafe extern "C" fn mem_fdi_close(hf: isize) -> i32 {
        let mut err = 0i32;
        mem_fci_close(hf, &mut err, std::ptr::null_mut())
    }

    unsafe extern "C" fn mem_fdi_seek(hf: isize, dist: i32, seektype: i32) -> i32 {
        let mut err = 0i32;
        mem_fci_seek(hf, dist, seektype, &mut err, std::ptr::null_mut())
    }

    unsafe extern "C" fn mem_fdi_notify(fdint: i32, pfdin: *mut FDINOTIFICATION) -> isize {
        let fdin = std::ptr::read_unaligned(pfdin);
        match fdint {
            FDINT_COPY_FILE => {
                let name = format!("out::{}", from_ansi(fdin.psz1));
                let mut name_z = name.into_bytes();
                name_z.push(0);
                mem_fdi_open(
                    name_z.as_mut_ptr(),
                    MSVC_O_RDWR | MSVC_O_CREAT | MSVC_O_TRUNC | MSVC_O_BINARY,
                    MSVC_S_IREAD | MSVC_S_IWRITE,
                )
            }
            FDINT_CLOSE_FILE_INFO => {
                let key = from_ansi(fdin.psz1);
                let out_name = format!("out::{key}");
                mem_fdi_close(fdin.hf);
                let mut fs = test_memfs().lock().unwrap();
                if let Some(bytes) = fs.files.get(&out_name).cloned() {
                    fs.extracted.insert(key, bytes);
                }
                TRUE as isize
            }
            _ => 0,
        }
    }

    #[test]
    fn exports_and_ordinals_present_in_cabinet_table() {
        for sym in [
            "GetDllVersion",
            "DllGetVersion",
            "Extract",
            "FCICreate",
            "FCIAddFile",
            "FCIFlushFolder",
            "FCIFlushCabinet",
            "FCIDestroy",
            "FDICreate",
            "FDIIsCabinet",
            "FDICopy",
            "FDIDestroy",
            "FDITruncateCabinet",
            "CreateCompressor",
            "Compress",
            "CloseCompressor",
            "CreateDecompressor",
            "Decompress",
            "CloseDecompressor",
        ] {
            assert!(crate::lookup("cabinet.dll", sym).is_some(), "missing cabinet.dll!{sym}");
        }
        assert!(ORDINALS.iter().any(|&(ord, nm)| ord == 10 && nm == "FCICreate"));
        assert!(ORDINALS.iter().any(|&(ord, nm)| ord == 20 && nm == "FDICreate"));
        assert!(ORDINALS.iter().any(|&(ord, nm)| ord == 22 && nm == "FDICopy"));
    }

    #[test]
    fn cabinet_version_ordinals_have_distinct_abis_and_share_the_same_version() {
        type Text = unsafe extern "win64" fn() -> LPCSTR;
        type Info = unsafe extern "win64" fn(*mut CABINETDLLVERSIONINFO);
        let text: Text = GetDllVersion;
        let info: Info = DllGetVersion;
        let entry = crate::lookup_ordinal("cabinet.dll", 1).unwrap();
        assert_eq!(entry, text as *const ());
        assert_eq!(crate::lookup("cabinet.dll", "GetDllVersion"), Some(entry));
        assert_eq!(crate::lookup_ordinal("cabinet.dll", 2), Some(info as *const ()));
        unsafe {
            let get: Text = std::mem::transmute(entry);
            let version = get();
            assert_eq!(version, get());
            assert_eq!(std::ffi::CStr::from_ptr(version.cast()), c"10.0.19041.1");
            let mut storage = [0xa5u8; 22];
            let p = storage.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(19);
            let before = storage;
            info(p.cast());
            assert_eq!(storage, before);
            p.cast::<u32>().write_unaligned(20);
            info(p.cast());
            let ms = p.add(12).cast::<u32>().read_unaligned();
            let ls = p.add(16).cast::<u32>().read_unaligned();
            assert_eq!((ms, ls), (10 << 16, (19041 << 16) | 1));
            assert_eq!(&storage[5..13], &[0xa5; 8]);
            assert_eq!((storage[0], storage[21]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn fci_create_and_fdi_extract_uncompressed_and_mszip_multiblock() {
        unsafe {
            let mut fs = test_memfs().lock().unwrap();
            fs.files.clear();
            fs.open_handles.clear();
            fs.extracted.clear();

            // Multi-block (>64 KiB) compressible payload + small uncompressed payload
            let mut big_payload = Vec::with_capacity(70_000);
            for i in 0..70_000usize {
                big_payload.push(((i / 17) ^ (i & 0x3F)) as u8);
            }
            let small_payload = b"Hello Microsoft Cabinet World! 0123456789".to_vec();
            fs.files.insert("src_small.txt".to_string(), small_payload.clone());
            fs.files.insert("src_big.bin".to_string(), big_payload.clone());
            drop(fs);

            // Create CAB containing folder 0 (NONE) and folder 1 (MSZIP, 3 CFDATA blocks)
            let mut ccab: CCAB = std::mem::zeroed();
            ccab.cb = 10_000_000;
            ccab.cbFolderThresh = 10_000_000;
            ccab.setID = 0xBEEF;
            ccab.iCab = 0;
            ccab.szCab[..9].copy_from_slice(b"combo.cab");
            ccab.szCabPath[..4].copy_from_slice(b"mem\\");

            let mut fci_erf = ERF::default();
            let hfci = FCICreate(
                &mut fci_erf,
                mem_fci_fileplaced as *const () as LPVOID,
                test_alloc as *const () as LPVOID,
                test_free as *const () as LPVOID,
                mem_fci_open as *const () as LPVOID,
                mem_fci_read as *const () as LPVOID,
                mem_fci_write as *const () as LPVOID,
                mem_fci_close as *const () as LPVOID,
                mem_fci_seek as *const () as LPVOID,
                mem_fci_delete as *const () as LPVOID,
                mem_fci_gettemp as *const () as LPVOID,
                &mut ccab,
                std::ptr::null_mut(),
            );
            assert!(!hfci.is_null());

            let mut s1 = b"src_small.txt\0".to_vec();
            let mut d1 = b"dir\\small.txt\0".to_vec();
            assert_eq!(
                FCIAddFile(
                    hfci,
                    s1.as_mut_ptr(),
                    d1.as_mut_ptr(),
                    FALSE,
                    mem_fci_gnc as *const () as LPVOID,
                    mem_fci_status as *const () as LPVOID,
                    mem_fci_goi as *const () as LPVOID,
                    TCOMP_TYPE_NONE,
                ),
                TRUE
            );
            assert_eq!(
                FCIFlushFolder(
                    hfci,
                    mem_fci_gnc as *const () as LPVOID,
                    mem_fci_status as *const () as LPVOID,
                ),
                TRUE
            );

            let mut s2 = b"src_big.bin\0".to_vec();
            let mut d2 = b"big.bin\0".to_vec();
            assert_eq!(
                FCIAddFile(
                    hfci,
                    s2.as_mut_ptr(),
                    d2.as_mut_ptr(),
                    TRUE,
                    mem_fci_gnc as *const () as LPVOID,
                    mem_fci_status as *const () as LPVOID,
                    mem_fci_goi as *const () as LPVOID,
                    TCOMP_TYPE_MSZIP,
                ),
                TRUE
            );
            assert_eq!(
                FCIFlushCabinet(
                    hfci,
                    FALSE,
                    mem_fci_gnc as *const () as LPVOID,
                    mem_fci_status as *const () as LPVOID,
                ),
                TRUE
            );
            assert_eq!(FCIDestroy(hfci), TRUE);

            // Verify CAB magic & compression savings
            let cab_len = {
                let fs = test_memfs().lock().unwrap();
                let cab = fs.files.get("mem\\combo.cab").expect("cabinet not written");
                assert_eq!(&cab[0..4], b"MSCF");
                assert!(cab.len() < big_payload.len(), "MSZIP should compress repetitive 70KB payload");
                cab.len()
            };

            // Inspect with FDIIsCabinet
            let mut fdi_erf = ERF::default();
            let hfdi = FDICreate(
                test_alloc as *const () as LPVOID,
                test_free as *const () as LPVOID,
                mem_fdi_open as *const () as LPVOID,
                mem_fdi_read as *const () as LPVOID,
                mem_fdi_write as *const () as LPVOID,
                mem_fdi_close as *const () as LPVOID,
                mem_fdi_seek as *const () as LPVOID,
                -1,
                &mut fdi_erf,
            );
            assert!(!hfdi.is_null());

            let mut cab_full = b"mem\\combo.cab\0".to_vec();
            let check_hf = mem_fdi_open(cab_full.as_mut_ptr(), MSVC_O_RDONLY | MSVC_O_BINARY, MSVC_S_IREAD);
            let mut info = FDICABINETINFO::default();
            assert_eq!(FDIIsCabinet(hfdi, check_hf, &mut info), TRUE);
            assert_eq!(info.cbCabinet as usize, cab_len);
            assert_eq!(info.cFolders, 2);
            assert_eq!(info.cFiles, 2);
            assert_eq!(info.setID, 0xBEEF);
            mem_fdi_close(check_hf);

            // Extract with FDICopy and verify byte-for-byte identity
            let mut cname = b"combo.cab\0".to_vec();
            let mut cpath = b"mem\\\0".to_vec();
            assert_eq!(
                FDICopy(
                    hfdi,
                    cname.as_mut_ptr(),
                    cpath.as_mut_ptr(),
                    0,
                    mem_fdi_notify as *const () as LPVOID,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            {
                let fs = test_memfs().lock().unwrap();
                assert_eq!(fs.extracted.get("dir\\small.txt").map(Vec::as_slice), Some(small_payload.as_slice()));
                assert_eq!(fs.extracted.get("big.bin").map(Vec::as_slice), Some(big_payload.as_slice()));
            }

            // Truncate folder 1 (keep only folder 0 / small.txt)
            assert_eq!(FDITruncateCabinet(hfdi, cab_full.as_mut_ptr(), 1), TRUE);
            let check_hf2 = mem_fdi_open(cab_full.as_mut_ptr(), MSVC_O_RDONLY | MSVC_O_BINARY, MSVC_S_IREAD);
            let mut info2 = FDICABINETINFO::default();
            assert_eq!(FDIIsCabinet(hfdi, check_hf2, &mut info2), TRUE);
            assert_eq!(info2.cFolders, 1);
            assert_eq!(info2.cFiles, 1);
            mem_fdi_close(check_hf2);

            assert_eq!(FDIDestroy(hfdi), TRUE);
            assert_eq!(FDIDestroy(hfdi), FALSE);
        }
    }

    #[test]
    fn fdi_error_handling_checksum_and_compression_api() {
        unsafe {
            // Allocator failure -> FDIERROR_ALLOC_FAIL
            let mut erf = ERF::default();
            let bad = FDICreate(
                test_alloc_fail as *const () as LPVOID,
                test_free as *const () as LPVOID,
                mem_fdi_open as *const () as LPVOID,
                mem_fdi_read as *const () as LPVOID,
                mem_fdi_write as *const () as LPVOID,
                mem_fdi_close as *const () as LPVOID,
                mem_fdi_seek as *const () as LPVOID,
                -1,
                &mut erf,
            );
            assert!(bad.is_null());
            assert_eq!(erf.erfOper, FDIERROR_ALLOC_FAIL);
            assert_eq!(erf.fError, TRUE);

            // CAB checksum big-endian tail verification
            assert_eq!(cab_checksum(&[0x01, 0x02, 0x03, 0x04, 0xAA, 0xBB, 0xCC], 0), 0x0403_0201 ^ 0x00AA_BBCC);

            // DllGetVersion
            let mut ver: CABINETDLLVERSIONINFO = std::mem::zeroed();
            ver.cbStruct = std::mem::size_of::<CABINETDLLVERSIONINFO>() as u32;
            DllGetVersion(&mut ver);
            assert_eq!(ver.dwFileVersionMS, 10 << 16);

            // Windows Compression API (MSZIP buffered + raw round-trip)
            let mut ch: HANDLE = std::ptr::null_mut();
            assert_eq!(CreateCompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null_mut(), &mut ch), FALSE);
            assert_eq!(last_error(), ERROR_NOT_SUPPORTED);

            assert_eq!(CreateCompressor(COMPRESS_ALGORITHM_MSZIP, std::ptr::null_mut(), &mut ch), TRUE);
            let sample = b"The quick brown fox jumps over the lazy dog. ".repeat(100);
            let mut comp_sz = 0usize;
            assert_eq!(
                Compress(ch, sample.as_ptr() as LPCVOID, sample.len(), std::ptr::null_mut(), 0, &mut comp_sz),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert!(comp_sz > 0 && comp_sz < sample.len());

            let mut comp_buf = vec![0u8; comp_sz];
            assert_eq!(
                Compress(ch, sample.as_ptr() as LPCVOID, sample.len(), comp_buf.as_mut_ptr() as LPVOID, comp_buf.len(), &mut comp_sz),
                TRUE
            );
            assert_eq!(CloseCompressor(ch), TRUE);

            let mut dh: HANDLE = std::ptr::null_mut();
            assert_eq!(CreateDecompressor(COMPRESS_ALGORITHM_MSZIP, std::ptr::null_mut(), &mut dh), TRUE);
            let mut decomp_sz = 0usize;
            let mut decomp_buf = vec![0u8; sample.len()];
            assert_eq!(
                Decompress(
                    dh,
                    comp_buf.as_ptr() as LPCVOID,
                    comp_sz,
                    decomp_buf.as_mut_ptr() as LPVOID,
                    decomp_buf.len(),
                    &mut decomp_sz
                ),
                TRUE
            );
            assert_eq!(decomp_sz, sample.len());
            assert_eq!(decomp_buf, sample);
            assert_eq!(CloseDecompressor(dh), TRUE);
        }
    }

    #[test]
    fn mszip_exact_requires_one_complete_stream() {
        for raw in [Vec::new(), b"record".to_vec(), vec![0xa5; CB_MAX_CHUNK]] {
            let mut input = mszip_compress_block(&raw).unwrap();
            let exact = |bytes: &[u8]| mszip_decompress_block_exact(bytes, raw.len(), &[]);
            assert_eq!(exact(&input), Ok(raw.clone()));
            assert!(exact(&input[..input.len() - 1]).is_err());
            assert!(mszip_decompress_block_exact(&input, raw.len() + 1, &[]).is_err());
            if !raw.is_empty() {
                assert!(mszip_decompress_block_exact(&input, raw.len() - 1, &[]).is_err());
            }
            input.extend_from_within(..);
            assert!(exact(&input).is_err());
            assert_eq!(mszip_decompress_block(&input, raw.len(), &[]), Ok(raw));
        }
    }

    #[test]
    fn mszip_cross_block_history_dict_reserves_corrupt_checksum_and_user_abort() {
        #[link(name = "z")]
        extern "C" {
            #[link_name = "deflateSetDictionary"]
            fn host_deflateSetDictionary(strm: *mut MacZStream, dict: *const u8, len: u32) -> i32;
        }

        unsafe {
            // 1. Verify MSZIP 32 KiB cross-block history dictionary decompression (real makecab.exe format)
            let block0 = b"DictionaryPhrase-Alpha-Beta-Gamma-0123456789-".repeat(20);
            let block1 = b"DictionaryPhrase-Alpha-Beta-Gamma-0123456789-SUFFIX!".to_vec();

            let mut strm: MacZStream = std::mem::zeroed();
            assert_eq!(
                host_deflateInit2_(
                    &mut strm,
                    9,
                    Z_DEFLATED,
                    -15,
                    8,
                    Z_DEFAULT_STRATEGY,
                    host_zlibVersion(),
                    std::mem::size_of::<MacZStream>() as i32
                ),
                Z_OK
            );
            assert_eq!(host_deflateSetDictionary(&mut strm, block0.as_ptr(), block0.len() as u32), Z_OK);
            let mut comp1 = vec![0u8; 256];
            comp1[0] = b'C';
            comp1[1] = b'K';
            strm.next_in = block1.as_ptr();
            strm.avail_in = block1.len() as u32;
            strm.next_out = comp1.as_mut_ptr().add(2);
            strm.avail_out = (comp1.len() - 2) as u32;
            assert_eq!(host_deflate(&mut strm, Z_FINISH), Z_STREAM_END);
            let written = strm.total_out;
            host_deflateEnd(&mut strm);
            comp1.truncate(2 + written);

            // Must fail without history dictionary, and succeed byte-for-byte WITH block0 as dictionary!
            assert!(mszip_decompress_block(&comp1, block1.len(), &[]).is_err());
            let decoded = mszip_decompress_block(&comp1, block1.len(), &block0).expect("MSZIP dict inflate");
            assert_eq!(decoded, block1);
            assert_eq!(mszip_decompress_block_exact(&comp1, block1.len(), &block0).unwrap(), block1);

            // 2. FCI cabinet with non-zero reserved header/folder/data areas + checksum corruption test
            {
                let mut fs = test_memfs().lock().unwrap();
                fs.files.clear();
                fs.open_handles.clear();
                fs.extracted.clear();
                fs.files.insert("resv_src.txt".to_string(), b"Reserved-Area-Payload!".to_vec());
            }

            let mut ccab: CCAB = std::mem::zeroed();
            ccab.cb = 1_000_000;
            ccab.cbFolderThresh = 1_000_000;
            ccab.cbReserveCFHeader = 12;
            ccab.cbReserveCFFolder = 4;
            ccab.cbReserveCFData = 6;
            ccab.setID = 0x4242;
            ccab.szCab[..8].copy_from_slice(b"resv.cab");
            ccab.szCabPath[..4].copy_from_slice(b"mem\\");

            let mut fci_erf = ERF::default();
            let hfci = FCICreate(
                &mut fci_erf,
                mem_fci_fileplaced as *const () as LPVOID,
                test_alloc as *const () as LPVOID,
                test_free as *const () as LPVOID,
                mem_fci_open as *const () as LPVOID,
                mem_fci_read as *const () as LPVOID,
                mem_fci_write as *const () as LPVOID,
                mem_fci_close as *const () as LPVOID,
                mem_fci_seek as *const () as LPVOID,
                mem_fci_delete as *const () as LPVOID,
                mem_fci_gettemp as *const () as LPVOID,
                &mut ccab,
                std::ptr::null_mut(),
            );
            assert!(!hfci.is_null());
            let mut src = b"resv_src.txt\0".to_vec();
            let mut dst = b"resv.txt\0".to_vec();
            assert_eq!(
                FCIAddFile(
                    hfci,
                    src.as_mut_ptr(),
                    dst.as_mut_ptr(),
                    FALSE,
                    mem_fci_gnc as *const () as LPVOID,
                    mem_fci_status as *const () as LPVOID,
                    mem_fci_goi as *const () as LPVOID,
                    TCOMP_TYPE_MSZIP,
                ),
                TRUE
            );
            assert_eq!(
                FCIFlushCabinet(
                    hfci,
                    FALSE,
                    mem_fci_gnc as *const () as LPVOID,
                    mem_fci_status as *const () as LPVOID,
                ),
                TRUE
            );
            assert_eq!(FCIDestroy(hfci), TRUE);

            let mut fdi_erf = ERF::default();
            let hfdi = FDICreate(
                test_alloc as *const () as LPVOID,
                test_free as *const () as LPVOID,
                mem_fdi_open as *const () as LPVOID,
                mem_fdi_read as *const () as LPVOID,
                mem_fdi_write as *const () as LPVOID,
                mem_fdi_close as *const () as LPVOID,
                mem_fdi_seek as *const () as LPVOID,
                -1,
                &mut fdi_erf,
            );
            let mut cname = b"resv.cab\0".to_vec();
            let mut cpath = b"mem\\\0".to_vec();
            assert_eq!(
                FDICopy(
                    hfdi,
                    cname.as_mut_ptr(),
                    cpath.as_mut_ptr(),
                    0,
                    mem_fdi_notify as *const () as LPVOID,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(
                test_memfs().lock().unwrap().extracted.get("resv.txt").map(Vec::as_slice),
                Some(&b"Reserved-Area-Payload!"[..])
            );

            // Corrupt last byte of CFDATA payload -> checksum mismatch -> FDIERROR_CORRUPT_CABINET
            {
                let mut fs = test_memfs().lock().unwrap();
                let cab = fs.files.get_mut("mem\\resv.cab").unwrap();
                let last = cab.len() - 1;
                cab[last] ^= 0xFF;
            }
            fdi_erf = ERF::default();
            assert_eq!(
                FDICopy(
                    hfdi,
                    cname.as_mut_ptr(),
                    cpath.as_mut_ptr(),
                    0,
                    mem_fdi_notify as *const () as LPVOID,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(fdi_erf.fError, TRUE);
            assert_eq!(fdi_erf.erfOper, FDIERROR_CORRUPT_CABINET);

            // User abort callback -> FDIERROR_USER_ABORT
            unsafe extern "C" fn abort_notify(fdint: i32, _pfdin: *mut FDINOTIFICATION) -> isize {
                if fdint == FDINT_COPY_FILE { -1 } else { 0 }
            }
            fdi_erf = ERF::default();
            assert_eq!(
                FDICopy(
                    hfdi,
                    cname.as_mut_ptr(),
                    cpath.as_mut_ptr(),
                    0,
                    abort_notify as *const () as LPVOID,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(fdi_erf.erfOper, FDIERROR_USER_ABORT);

            assert_eq!(FDIDestroy(hfdi), TRUE);
        }
    }

    #[test]
    fn fdi_copy_corrupt_cab_skips_close_file_info_and_closes_handle() {
        use std::sync::atomic::AtomicUsize as TestAtomicUsize;

        static CLOSE_NOTIFY_COUNT: TestAtomicUsize = TestAtomicUsize::new(0);
        static TARGET_CLOSED_COUNT: TestAtomicUsize = TestAtomicUsize::new(0);
        const TARGET_FAKE_HF: isize = 0x5555;

        unsafe extern "C" fn track_close(hf: isize) -> i32 {
            if hf == TARGET_FAKE_HF {
                TARGET_CLOSED_COUNT.fetch_add(1, Ordering::SeqCst);
                return 0;
            }
            mem_fdi_close(hf)
        }

        unsafe extern "C" fn track_write(hf: isize, pv: *mut c_void, cb: u32) -> u32 {
            if hf == TARGET_FAKE_HF {
                return cb;
            }
            mem_fdi_write(hf, pv, cb)
        }

        unsafe extern "C" fn track_notify(fdint: i32, _pfdin: *mut FDINOTIFICATION) -> isize {
            match fdint {
                FDINT_COPY_FILE => TARGET_FAKE_HF,
                FDINT_CLOSE_FILE_INFO => {
                    CLOSE_NOTIFY_COUNT.fetch_add(1, Ordering::SeqCst);
                    TRUE as isize
                }
                _ => 0,
            }
        }

        unsafe {
            {
                let mut fs = test_memfs().lock().unwrap();
                fs.files.clear();
                fs.open_handles.clear();
                fs.extracted.clear();
                fs.files.insert("src_bad.bin".into(), b"payload-to-corrupt-checksum".to_vec());
            }

            let mut ccab: CCAB = std::mem::zeroed();
            ccab.cb = 0x0010_0000;
            ccab.cbFolderThresh = 0x0010_0000;
            ccab.setID = 0x5678;
            ccab.szCab[..7].copy_from_slice(b"bad.cab");
            ccab.szCabPath[..4].copy_from_slice(b"mem\\");

            let mut fci_erf = ERF::default();
            let hfci = FCICreate(
                &mut fci_erf,
                mem_fci_fileplaced as *const () as LPVOID,
                test_alloc as *const () as LPVOID,
                test_free as *const () as LPVOID,
                mem_fci_open as *const () as LPVOID,
                mem_fci_read as *const () as LPVOID,
                mem_fci_write as *const () as LPVOID,
                mem_fci_close as *const () as LPVOID,
                mem_fci_seek as *const () as LPVOID,
                mem_fci_delete as *const () as LPVOID,
                mem_fci_gettemp as *const () as LPVOID,
                &mut ccab,
                std::ptr::null_mut(),
            );
            assert!(!hfci.is_null());
            let mut src = b"src_bad.bin\0".to_vec();
            let mut dst = b"bad.bin\0".to_vec();
            assert_eq!(
                FCIAddFile(
                    hfci,
                    src.as_mut_ptr(),
                    dst.as_mut_ptr(),
                    FALSE,
                    mem_fci_gnc as *const () as LPVOID,
                    mem_fci_status as *const () as LPVOID,
                    mem_fci_goi as *const () as LPVOID,
                    TCOMP_TYPE_MSZIP,
                ),
                TRUE
            );
            assert_eq!(
                FCIFlushCabinet(
                    hfci,
                    FALSE,
                    mem_fci_gnc as *const () as LPVOID,
                    mem_fci_status as *const () as LPVOID,
                ),
                TRUE
            );
            assert_eq!(FCIDestroy(hfci), TRUE);

            // Flip last byte to corrupt CFDATA checksum.
            {
                let mut fs = test_memfs().lock().unwrap();
                let cab = fs.files.get_mut("mem\\bad.cab").unwrap();
                let last = cab.len() - 1;
                cab[last] ^= 0xFF;
            }

            CLOSE_NOTIFY_COUNT.store(0, Ordering::SeqCst);
            TARGET_CLOSED_COUNT.store(0, Ordering::SeqCst);

            let mut fdi_erf = ERF::default();
            let hfdi = FDICreate(
                test_alloc as *const () as LPVOID,
                test_free as *const () as LPVOID,
                mem_fdi_open as *const () as LPVOID,
                mem_fdi_read as *const () as LPVOID,
                track_write as *const () as LPVOID,
                track_close as *const () as LPVOID,
                mem_fdi_seek as *const () as LPVOID,
                -1,
                &mut fdi_erf,
            );
            let mut cname = b"bad.cab\0".to_vec();
            let mut cpath = b"mem\\\0".to_vec();
            assert_eq!(
                FDICopy(
                    hfdi,
                    cname.as_mut_ptr(),
                    cpath.as_mut_ptr(),
                    0,
                    track_notify as *const () as LPVOID,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(fdi_erf.fError, TRUE);
            assert_eq!(fdi_erf.erfOper, FDIERROR_CORRUPT_CABINET);
            assert_eq!(
                CLOSE_NOTIFY_COUNT.load(Ordering::SeqCst),
                0,
                "FDINT_CLOSE_FILE_INFO must not be sent when decompression fails"
            );
            assert_eq!(
                TARGET_CLOSED_COUNT.load(Ordering::SeqCst),
                1,
                "open destination file handle must still be closed via pfnclose on error"
            );
            assert_eq!(FDIDestroy(hfdi), TRUE);
        }
    }

    #[test]
    fn extract_uses_host_native_backend_without_guest_dispatcher() {
        unsafe fn forbid_guest_dispatch(
            va: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            panic!("Extract() must not invoke call_guest8 (attempted VA {va:#x})");
        }

        unsafe {
            let payload = b"Extracted via host-native FDI backend with MSZIP!".repeat(8);
            // Build a valid MSZIP CAB in memory first.
            let cab_bytes = {
                {
                    let mut fs = test_memfs().lock().unwrap();
                    fs.files.clear();
                    fs.open_handles.clear();
                    fs.extracted.clear();
                    fs.files.insert("ext_src.txt".into(), payload.clone());
                }
                let mut ccab: CCAB = std::mem::zeroed();
                ccab.cb = 0x0010_0000;
                ccab.cbFolderThresh = 0x0010_0000;
                ccab.setID = 0x9999;
                ccab.szCab[..7].copy_from_slice(b"ext.cab");
                ccab.szCabPath[..4].copy_from_slice(b"mem\\");

                let mut fci_erf = ERF::default();
                let hfci = FCICreate(
                    &mut fci_erf,
                    mem_fci_fileplaced as *const () as LPVOID,
                    test_alloc as *const () as LPVOID,
                    test_free as *const () as LPVOID,
                    mem_fci_open as *const () as LPVOID,
                    mem_fci_read as *const () as LPVOID,
                    mem_fci_write as *const () as LPVOID,
                    mem_fci_close as *const () as LPVOID,
                    mem_fci_seek as *const () as LPVOID,
                    mem_fci_delete as *const () as LPVOID,
                    mem_fci_gettemp as *const () as LPVOID,
                    &mut ccab,
                    std::ptr::null_mut(),
                );
                assert!(!hfci.is_null());
                let mut src = b"ext_src.txt\0".to_vec();
                let mut dst = b"sub\\hello.txt\0".to_vec();
                assert_eq!(
                    FCIAddFile(
                        hfci,
                        src.as_mut_ptr(),
                        dst.as_mut_ptr(),
                        FALSE,
                        mem_fci_gnc as *const () as LPVOID,
                        mem_fci_status as *const () as LPVOID,
                        mem_fci_goi as *const () as LPVOID,
                        TCOMP_TYPE_MSZIP,
                    ),
                    TRUE
                );
                assert_eq!(
                    FCIFlushCabinet(
                        hfci,
                        FALSE,
                        mem_fci_gnc as *const () as LPVOID,
                        mem_fci_status as *const () as LPVOID,
                    ),
                    TRUE
                );
                assert_eq!(FCIDestroy(hfci), TRUE);
                test_memfs().lock().unwrap().files.get("mem\\ext.cab").unwrap().clone()
            };

            let tmp_root = std::env::temp_dir().join(format!(
                "port_factory_cab_extract_{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&tmp_root);
            std::fs::create_dir_all(&tmp_root).unwrap();
            let cab_host = tmp_root.join("ext.cab");
            std::fs::write(&cab_host, &cab_bytes).unwrap();
            let out_host = tmp_root.join("out");
            std::fs::create_dir_all(&out_host).unwrap();

            crate::path::add_mount("X:\\CabExtractTest", &tmp_root);

            // Install a panicking GUEST_DISPATCHER (simulating port-runner refusing host text VAs).
            let _guard = crate::tests::install_test_guest_dispatcher(Some(forbid_guest_dispatch));

            // Place SESSION at an odd-aligned address to verify unaligned guest access too.
            let mut raw_sess = vec![0u8; std::mem::size_of::<SESSION>() + 1];
            let sess_ptr = raw_sess.as_mut_ptr().add(1) as *mut SESSION;
            assert_eq!((sess_ptr as usize) & 1, 1);

            let mut init_sess: SESSION = std::mem::zeroed();
            init_sess.FileSize = 12345; // verify Extract resets FileSize via write_unaligned
            init_sess.Operation = EXTRACT_FILLFILELIST | EXTRACT_EXTRACTFILES;
            let dest_win = b"X:\\CabExtractTest\\out";
            init_sess.Destination[..dest_win.len()].copy_from_slice(dest_win);
            std::ptr::write_unaligned(sess_ptr, init_sess);

            let cab_win = b"X:\\CabExtractTest\\ext.cab\0";
            assert_eq!(Extract(sess_ptr, cab_win.as_ptr()), S_OK);

            let done_sess = std::ptr::read_unaligned(sess_ptr);
            assert_eq!(done_sess.FileCount, 1);
            assert_eq!(done_sess.FileSize, payload.len() as i32);
            assert!(!done_sess.FileList.is_null());
            let node = std::ptr::read_unaligned(done_sess.FileList);
            assert_eq!(from_ansi(node.FileName), "sub\\hello.txt");
            assert_eq!(node.DoExtract, FALSE);
            crate::heap::free(node.FileName as LPVOID);
            crate::heap::free(done_sess.FileList as LPVOID);

            let extracted = std::fs::read(out_host.join("sub").join("hello.txt")).unwrap();
            assert_eq!(extracted, payload);

            let _ = std::fs::remove_dir_all(&tmp_root);
        }
    }

    #[test]
    fn mszip_decompress_rejects_huge_expected_len_without_oom() {
        unsafe {
            let mut dh: HANDLE = std::ptr::null_mut();
            assert_eq!(
                CreateDecompressor(COMPRESS_ALGORITHM_MSZIP, std::ptr::null_mut(), &mut dh),
                TRUE
            );
            let malformed = [b'M', b'S', b'Z', b'P', 0xFF, 0xFF, 0xFF, 0xFF];
            let mut out = [0u8; 64];
            let mut out_len = 0usize;
            assert_eq!(
                Decompress(
                    dh,
                    malformed.as_ptr() as LPCVOID,
                    malformed.len(),
                    out.as_mut_ptr() as LPVOID,
                    out.len(),
                    &mut out_len,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert_eq!(CloseDecompressor(dh), TRUE);
        }
    }
}
