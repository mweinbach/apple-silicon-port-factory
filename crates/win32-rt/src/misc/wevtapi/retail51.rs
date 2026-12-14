//! Retail Windows x64 `wevtapi.dll` guest-local exports replacing proven
//! in-process Wine 12 stub rows in `db/wine12_exports.tsv`.
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -p`, `-d --no-show-raw-insn --print-imm-hex`,
//! and `-s -j .rdata` against Microsoft x64 `wevtapi.dll`
//! (SHA-256 `0402119eb900ad1cbbf669b50de73962aa5229023c6ac8ed96f9511ca49ced7f`, 46 exports):
//!
//! - `EvtIntSysprepCleanup` (retail ordinal `#1`, RVA `0x2dfd0`, helper `0x2e23c`):
//!   `DWORD WINAPI EvtIntSysprepCleanup(void)`.
//!   Clears guest channels `L"System"` (`0x18004aab8`), then `L"Application"` (`0x18004aac8`),
//!   `L"Security"` (`0x18004aae0`), and `L"Setup"` (`0x18004aaf8`) via `EvtClearLog(NULL, name, NULL, 0)`.
//!   If `System` fails, stops before the other three; otherwise attempts all three and captures
//!   the first non-zero Win32 error (`0x18002e2a8`). Calls `SetLastError(err)` (`0x18002e047`)
//!   and returns `err` (`DWORD`).
//! - `EvtIntCreateBinXMLFromCustomXML` (retail ordinal `#21`, RVA `0x2e2d0` -> `0x34418`):
//!   `DWORD WINAPI EvtIntCreateBinXMLFromCustomXML(DWORD XmlLength, LPCWSTR CustomXml,
//!   DWORD ArgCount, const DWORD *ArgTypes, DWORD BinXmlBufferSize, PVOID BinXmlBuffer,
//!   PDWORD BinXmlBufferUsed, GUID *TemplateId)`.
//!   Zeroes `*BinXmlBufferUsed` (`0x18003446c`), compiles `CustomXml` (`%1..%99` placeholders,
//!   `%%` literal `%`, rejecting array types in attribute substitutions with `ERROR_NOT_SUPPORTED`
//!   at `0x180030f4f`) into an `[MS-EVEN6]` §2.2.1 BinXML template fragment (`0x0f 0x01 0x01 0x00`,
//!   `OpenStartElement` with `DependencyId = 0xFFFF` at `0x180030bda`, inline `Name` hash multiplier
//!   `0x1003F` at `0x180024c0f`, `0x00` EOF), reports required byte length in `*BinXmlBufferUsed`,
//!   returns `ERROR_INSUFFICIENT_BUFFER` (`0x7a`) without writing output/GUID if too small, and on
//!   fit writes BinXML plus a 16-byte GUID derived from `SHA-256("MS-WEVT\0" || CustomXml[0..XmlLength*2]
//!   || ArgTypes[0..ArgCount*4])[0..16]` with `guid[7] = (guid[7] & 0x0F) | 0x50` (`0x180034f8c..0x18003511d`).
//!   Returns `DWORD` directly without calling `SetLastError`.
//! - `EvtIntCreateLocalLogfile` (retail ordinal `#22`, RVA `0x2e320`, ctor `0x2de38`, file init `0x3de4c`/`0x3d820`):
//!   `EVT_HANDLE WINAPI EvtIntCreateLocalLogfile(LPCWSTR FilePath, DWORD Flags)`.
//!   Rejects `FilePath == NULL` or `Flags != 0` with `ERROR_INVALID_PARAMETER`; opens existing
//!   `.evtx` (`ElfFile\0`, size `>= 0x11000`, `Major=3`, `Minor=1`, `0x30001` at `0x18003d87a`,
//!   rejecting corrupt/truncated files with `ERROR_EVENTLOG_FILE_CORRUPT` / `STATUS_EVENTLOG_FILE_CORRUPT`
//!   at `0x18003e015`) or creates a new 69,632-byte (`0x11000`) guest `.evtx` file (4 KiB `ElfFile\0`
//!   header + 64 KiB `ElfChnk\0` chunk + IEEE CRC32 checksums). Calls `SetLastError(err)` and returns
//!   an `EVT_HANDLE` closable via `EvtClose` (or `NULL` on failure).
//! - `EvtIntRenderResourceEventTemplate` (retail ordinal `#24`, RVA `0x2e4c0`):
//!   `DWORD WINAPI EvtIntRenderResourceEventTemplate(const BYTE *BinXmlTemplate, DWORD BinXmlTemplateSize,
//!   const EVT_VARIANT *Values, DWORD ValueCount, DWORD Flags, DWORD BufferSize, LPWSTR Buffer,
//!   PDWORD BufferUsed)`.
//!   Validates `BinXmlTemplate != NULL`, `Flags == 0`, `BufferUsed != NULL`; zeroes `*BufferUsed`
//!   (`0x18002e548`); renders `[MS-EVEN6]` BinXML template fragment with `Values[0..ValueCount]`
//!   into NUL-terminated UTF-16LE XML (single-quoted attributes `='`, text escapes `<>&`, attribute
//!   escapes `<&'` per `.rdata` `0x18004ad10..0x18004ad30`). `BufferSize` is in WCHARs (doubled at
//!   `0x18002e895`); `*BufferUsed` receives required/written **byte** count including NUL (`0x18002e8d0`);
//!   returns `ERROR_INSUFFICIENT_BUFFER` (`0x7a`) if too small or `ERROR_SUCCESS` (`0`) on fit.
//!   Does not call `SetLastError`.
//! - `EvtIntWriteXmlEventToLocalLogfile` (retail ordinal `#28`, RVA `0x2ea90`):
//!   `DWORD WINAPI EvtIntWriteXmlEventToLocalLogfile(EVT_HANDLE LogfileHandle, LPCWSTR EventXml, DWORD Flags)`.
//!   Validates non-NULL `LogfileHandle`, non-NULL `EventXml`, `Flags == 0`, and handle type
//!   (`ERROR_INVALID_HANDLE` on bogus/closed/wrong-kind `EVT_HANDLE`); encodes `EventXml` as
//!   non-template `[MS-EVEN6]` BinXML (`0x18002eb2f`), appends a standard EVTX `**\0\0` event record
//!   into the active 64 KiB `ElfChnk\0` chunk (rolling over to a new chunk when full), updates
//!   chunk & file headers and IEEE CRC32 checksums, and flushes to guest disk. Calls `SetLastError(err)`
//!   and returns `err` (`DWORD`).
//!
//! # Scope and withheld exports
//! - Purely guest-local: file I/O goes strictly through guest Win32 `kernel32::file` APIs;
//!   all guest pointers use checked unaligned memory helpers.
//! - Withheld: `EvtSetObjectArrayProperty` (retail `0x2bb60` unconditionally fails with
//!   `ERROR_CALL_NOT_IMPLEMENTED`, failure-only), `EvtIntAssertConfig`/`EvtIntRetractConfig`
//!   (RPC-only service configuration shims to `wevtsvc`), and `EvtIntReportEventAndSourceAsync`/
//!   `EvtIntReportAuthzEventAndSourceAsync` (forwarded to undocumented `ntdll` exports absent here).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};

use super::{
    to_wide_z, EvtClearLog, EVT_VARIANT, EVT_VARIANT_TYPE_ARRAY, EVT_VARIANT_TYPE_MASK,
    EVT_VAR_TYPE_ANSI_STRING, EVT_VAR_TYPE_BINARY, EVT_VAR_TYPE_BOOLEAN, EVT_VAR_TYPE_BYTE,
    EVT_VAR_TYPE_DOUBLE, EVT_VAR_TYPE_EVT_XML, EVT_VAR_TYPE_FILETIME, EVT_VAR_TYPE_GUID,
    EVT_VAR_TYPE_HEX_INT32, EVT_VAR_TYPE_HEX_INT64, EVT_VAR_TYPE_INT16, EVT_VAR_TYPE_INT32,
    EVT_VAR_TYPE_INT64, EVT_VAR_TYPE_NULL, EVT_VAR_TYPE_SBYTE, EVT_VAR_TYPE_SID,
    EVT_VAR_TYPE_SINGLE, EVT_VAR_TYPE_SIZE_T, EVT_VAR_TYPE_STRING, EVT_VAR_TYPE_SYSTIME,
    EVT_VAR_TYPE_UINT16, EVT_VAR_TYPE_UINT32, EVT_VAR_TYPE_UINT64, NEXT_EVT_HANDLE,
};
use crate::kernel32::file::{
    CreateFileW, FlushFileBuffers, GetFileSizeEx, GetFileType, ReadFile, SetEndOfFile,
    SetFilePointerEx, WriteFile,
};
use crate::kernel32::memory;
use crate::kernel32::threads::CloseHandle;
use crate::teb::{last_error, set_last_error};
use crate::types::err::{
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_SUPPORTED, ERROR_SUCCESS,
};
use crate::types::{
    now_filetime, EPOCH_DIFF_100NS, FALSE, GUID, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, LPVOID,
    LPWSTR, SYSTEMTIME,
};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const ERROR_WRITE_FAULT: u32 = 29;
const ERROR_EVENTLOG_FILE_CORRUPT: u32 = 1500;

const MAX_XML_CHARS: usize = 512 * 1024;
const MAX_BINXML_BYTES: usize = 2 * 1024 * 1024;
const MAX_ARG_COUNT: usize = 4096;
const MAX_XML_DEPTH: usize = 64;

// Win32 file constants
const GENERIC_READ_WRITE: u32 = 0xC000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const OPEN_EXISTING: u32 = 3;
const OPEN_ALWAYS: u32 = 4;
const FILE_BEGIN: u32 = 0;
const FILE_TYPE_DISK: u32 = 1;

// EVTX layout constants (verified against retail 0x18003d820..0x18003e015 and public EVTX spec)
const EVTX_FILE_HEADER_SIZE: usize = 4096;
const EVTX_CHUNK_SIZE: usize = 65536;
const EVTX_INITIAL_FILE_SIZE: i64 = (EVTX_FILE_HEADER_SIZE + EVTX_CHUNK_SIZE) as i64; // 0x11000
const EVTX_CHUNK_HEADER_DATA_OFFSET: usize = 512;
const EVTX_HEADER_META_SIZE: u32 = 128;
const EVTX_MINOR_VERSION: u16 = 1;
const EVTX_MAJOR_VERSION: u16 = 3;
const EVTX_FILE_MAGIC: &[u8; 8] = b"ElfFile\0";
const EVTX_CHUNK_MAGIC: &[u8; 8] = b"ElfChnk\0";
const EVTX_RECORD_MAGIC: [u8; 4] = [0x2a, 0x2a, 0x00, 0x00];

// [MS-EVEN6] §2.2.1 BinXML tokens
const BINXML_EOF: u8 = 0x00;
const BINXML_OPEN_START_ELEM: u8 = 0x01;
const BINXML_CLOSE_START_ELEM: u8 = 0x02;
const BINXML_CLOSE_EMPTY_ELEM: u8 = 0x03;
const BINXML_END_ELEM: u8 = 0x04;
const BINXML_VALUE: u8 = 0x05;
const BINXML_ATTRIBUTE: u8 = 0x06;
const BINXML_CDATA: u8 = 0x07;
const BINXML_CHAR_REF: u8 = 0x08;
const BINXML_ENTITY_REF: u8 = 0x09;
const BINXML_PI_TARGET: u8 = 0x0a;
const BINXML_PI_DATA: u8 = 0x0b;
const BINXML_NORMAL_SUBST: u8 = 0x0d;
const BINXML_OPTIONAL_SUBST: u8 = 0x0e;
const BINXML_FRAGMENT_HEADER: u8 = 0x0f;
const BINXML_MORE_DATA_FLAG: u8 = 0x40;

const BINXML_TYPE_STRING: u8 = 0x01;

// ---------------------------------------------------------------------------
// Self-contained FIPS 180-4 SHA-256 and IEEE 802.3 CRC32
// ---------------------------------------------------------------------------

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(Self::K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64) * 8);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            Self::compress(&mut self.state, &block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            Self::compress(&mut self.state, &block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&self.total_bits.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.state, &block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc
}

fn ieee_crc32(data: &[u8]) -> u32 {
    !crc32_update(0xFFFF_FFFF, data)
}

fn evtx_chunk_header_crc32(chunk: &[u8]) -> u32 {
    let c1 = crc32_update(0xFFFF_FFFF, &chunk[0..120]);
    let c2 = crc32_update(c1, &chunk[128..512]);
    !c2
}

/// Retail `wevtapi.dll` BinXML name hash (`0x180024c0f`: `h = h * 0x1003F + unit`).
fn binxml_name_hash(name: &str) -> u16 {
    let mut h = 0u32;
    for unit in name.encode_utf16() {
        h = h.wrapping_mul(0x0001_003F).wrapping_add(unit as u32);
    }
    h as u16
}

// ---------------------------------------------------------------------------
// Checked unaligned guest memory helpers
// ---------------------------------------------------------------------------

unsafe fn read_guest_u32_slice(ptr: *const u32, count: usize) -> Result<(Vec<u32>, Vec<u8>), u32> {
    if count == 0 {
        return Ok((Vec::new(), Vec::new()));
    }
    if ptr.is_null() || count > MAX_ARG_COUNT {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let byte_len = count.checked_mul(4).ok_or(ERROR_INVALID_PARAMETER)?;
    let mut raw = vec![0u8; byte_len];
    memory::read_guest_io_bytes(ptr.cast(), &mut raw).map_err(|_| ERROR_NOACCESS)?;
    let vals = raw
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    Ok((vals, raw))
}

unsafe fn read_guest_wide_z(ptr: LPCWSTR, max_chars: usize) -> Result<String, u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let raw = match memory::read_terminated_bytes::<2>(ptr as usize, max_chars) {
        Ok(bytes) => bytes,
        Err(ERROR_INSUFFICIENT_BUFFER) => return Err(ERROR_INVALID_PARAMETER),
        Err(e) => return Err(e),
    };
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).map_err(|_| ERROR_INVALID_DATA)
}

unsafe fn read_guest_ansi_z(ptr: *const u8, max_bytes: usize) -> Result<String, u32> {
    if ptr.is_null() {
        return Ok(String::new());
    }
    let raw = match memory::read_terminated_bytes::<1>(ptr as usize, max_bytes) {
        Ok(bytes) => bytes,
        Err(ERROR_INSUFFICIENT_BUFFER) => return Err(ERROR_INVALID_DATA),
        Err(e) => return Err(e),
    };
    Ok(raw.into_iter().map(|b| b as char).collect())
}

// ---------------------------------------------------------------------------
// Strict guest XML parser + [MS-EVEN6] §2.2.1 BinXML encoder
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct XmlAttr {
    name: String,
    value: String,
}

#[derive(Clone, Debug)]
enum XmlNode {
    Element(XmlElem),
    Text(String),
    CData(String),
}

#[derive(Clone, Debug)]
struct XmlElem {
    name: String,
    attrs: Vec<XmlAttr>,
    children: Vec<XmlNode>,
}

struct XmlParser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> XmlParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            src: s.as_bytes(),
            pos: 0,
        }
    }

    fn rest(&self) -> &'a str {
        // Every advance stops on UTF-8 char boundaries.
        std::str::from_utf8(&self.src[self.pos..]).unwrap_or("")
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn starts_with(&self, pat: &str) -> bool {
        self.rest().starts_with(pat)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_prolog_misc(&mut self) -> Result<(), u32> {
        loop {
            self.skip_ws();
            if self.starts_with("<?") {
                let Some(end) = self.rest().find("?>") else {
                    return Err(ERROR_INVALID_DATA);
                };
                self.pos += end + 2;
            } else if self.starts_with("<!--") {
                let Some(end) = self.rest().find("-->") else {
                    return Err(ERROR_INVALID_DATA);
                };
                self.pos += end + 3;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn is_name_start(c: char) -> bool {
        c.is_alphabetic() || c == '_' || c == ':'
    }

    fn is_name_char(c: char) -> bool {
        Self::is_name_start(c) || c.is_ascii_digit() || c == '-' || c == '.'
    }

    fn parse_name(&mut self) -> Result<String, u32> {
        let rest = self.rest();
        let mut chars = rest.char_indices();
        let Some((_, first)) = chars.next() else {
            return Err(ERROR_INVALID_DATA);
        };
        if !Self::is_name_start(first) {
            return Err(ERROR_INVALID_DATA);
        }
        let mut end = first.len_utf8();
        for (idx, ch) in chars {
            if Self::is_name_char(ch) {
                end = idx + ch.len_utf8();
            } else {
                break;
            }
        }
        let name = rest[..end].to_string();
        self.pos += end;
        Ok(name)
    }

    fn decode_entity(&mut self) -> Result<char, u32> {
        // Current byte is '&'.
        self.pos += 1;
        let rest = self.rest();
        let Some(semi) = rest.find(';') else {
            return Err(ERROR_INVALID_DATA);
        };
        let ent = &rest[..semi];
        self.pos += semi + 1;
        match ent {
            "lt" => Ok('<'),
            "gt" => Ok('>'),
            "amp" => Ok('&'),
            "apos" => Ok('\''),
            "quot" => Ok('"'),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                let code = u32::from_str_radix(&ent[2..], 16).map_err(|_| ERROR_INVALID_DATA)?;
                char::from_u32(code).ok_or(ERROR_INVALID_DATA)
            }
            _ if ent.starts_with('#') => {
                let code = ent[1..].parse::<u32>().map_err(|_| ERROR_INVALID_DATA)?;
                char::from_u32(code).ok_or(ERROR_INVALID_DATA)
            }
            _ => Err(ERROR_INVALID_DATA),
        }
    }

    fn parse_attr_value(&mut self) -> Result<String, u32> {
        let Some(quote) = self.peek() else {
            return Err(ERROR_INVALID_DATA);
        };
        if quote != b'"' && quote != b'\'' {
            return Err(ERROR_INVALID_DATA);
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b == quote {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'<' {
                return Err(ERROR_INVALID_DATA);
            }
            if b == b'&' {
                out.push(self.decode_entity()?);
            } else {
                let ch = self.rest().chars().next().ok_or(ERROR_INVALID_DATA)?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(ERROR_INVALID_DATA)
    }

    fn parse_text(&mut self) -> Result<String, u32> {
        let mut out = String::new();
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b == b'<' {
                break;
            }
            if b == b'&' {
                out.push(self.decode_entity()?);
            } else {
                let ch = self.rest().chars().next().ok_or(ERROR_INVALID_DATA)?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Ok(out)
    }

    fn parse_element(&mut self, depth: usize) -> Result<XmlElem, u32> {
        if depth > MAX_XML_DEPTH {
            return Err(ERROR_INVALID_DATA);
        }
        if self.peek() != Some(b'<') {
            return Err(ERROR_INVALID_DATA);
        }
        self.pos += 1;
        let name = self.parse_name()?;
        let mut attrs = Vec::new();
        loop {
            self.skip_ws();
            if self.starts_with("/>") {
                self.pos += 2;
                return Ok(XmlElem {
                    name,
                    attrs,
                    children: Vec::new(),
                });
            }
            if self.peek() == Some(b'>') {
                self.pos += 1;
                break;
            }
            let attr_name = self.parse_name()?;
            self.skip_ws();
            if self.peek() != Some(b'=') {
                return Err(ERROR_INVALID_DATA);
            }
            self.pos += 1;
            self.skip_ws();
            let attr_val = self.parse_attr_value()?;
            attrs.push(XmlAttr {
                name: attr_name,
                value: attr_val,
            });
        }

        let mut children = Vec::new();
        while self.pos < self.src.len() {
            if self.starts_with("</") {
                self.pos += 2;
                let close_name = self.parse_name()?;
                self.skip_ws();
                if self.peek() != Some(b'>') || close_name != name {
                    return Err(ERROR_INVALID_DATA);
                }
                self.pos += 1;
                return Ok(XmlElem {
                    name,
                    attrs,
                    children,
                });
            } else if self.starts_with("<!--") {
                let Some(end) = self.rest().find("-->") else {
                    return Err(ERROR_INVALID_DATA);
                };
                self.pos += end + 3;
            } else if self.starts_with("<![CDATA[") {
                self.pos += 9;
                let Some(end) = self.rest().find("]]>") else {
                    return Err(ERROR_INVALID_DATA);
                };
                children.push(XmlNode::CData(self.rest()[..end].to_string()));
                self.pos += end + 3;
            } else if self.peek() == Some(b'<') {
                children.push(XmlNode::Element(self.parse_element(depth + 1)?));
            } else {
                let text = self.parse_text()?;
                if !text.is_empty() {
                    children.push(XmlNode::Text(text));
                }
            }
        }
        Err(ERROR_INVALID_DATA)
    }

    fn parse_document(mut self) -> Result<XmlElem, u32> {
        self.skip_prolog_misc()?;
        let root = self.parse_element(0)?;
        self.skip_prolog_misc()?;
        if self.pos != self.src.len() {
            return Err(ERROR_INVALID_DATA);
        }
        Ok(root)
    }
}

#[derive(Clone, Debug)]
enum TextRun {
    Literal(String),
    Subst { index: u16, val_type: u8 },
}

/// Split a template text or attribute string into literal runs and `%1..%99`
/// substitution markers (`%%` becomes a literal `%`), matching retail `0x180030d50`.
fn parse_template_runs(
    s: &str,
    arg_types: Option<&[u32]>,
    in_attribute: bool,
) -> Result<Vec<TextRun>, u32> {
    let mut runs = Vec::new();
    let mut lit = String::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'%' {
                lit.push('%');
                i += 2;
                continue;
            }
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let digit_count = end - start;
            if digit_count == 0 || digit_count > 2 {
                return Err(ERROR_INVALID_DATA);
            }
            let n: u32 = s[start..end].parse().map_err(|_| ERROR_INVALID_DATA)?;
            if n == 0 {
                return Err(ERROR_INVALID_DATA);
            }
            let sub_idx = (n - 1) as usize;
            let val_type = match arg_types {
                Some(types) => {
                    let Some(&ty) = types.get(sub_idx) else {
                        return Err(ERROR_INVALID_DATA);
                    };
                    if in_attribute && ((ty as u8) & 0x80) != 0 {
                        // Retail 0x180030ecc..0x180030f4f: array substitution in attribute -> ERROR_NOT_SUPPORTED.
                        return Err(ERROR_NOT_SUPPORTED);
                    }
                    ty as u8
                }
                None => BINXML_TYPE_STRING,
            };
            if !lit.is_empty() {
                runs.push(TextRun::Literal(std::mem::take(&mut lit)));
            }
            runs.push(TextRun::Subst {
                index: sub_idx as u16,
                val_type,
            });
            i = end;
        } else {
            let ch = s[i..].chars().next().ok_or(ERROR_INVALID_DATA)?;
            lit.push(ch);
            i += ch.len_utf8();
        }
    }
    if !lit.is_empty() {
        runs.push(TextRun::Literal(lit));
    }
    Ok(runs)
}

fn write_binxml_name(out: &mut Vec<u8>, name: &str) -> Result<(), u32> {
    let units: Vec<u16> = name.encode_utf16().collect();
    let num_chars = u16::try_from(units.len()).map_err(|_| ERROR_INVALID_DATA)?;
    let hash = binxml_name_hash(name);
    out.extend_from_slice(&hash.to_le_bytes());
    out.extend_from_slice(&num_chars.to_le_bytes());
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(())
}

fn write_binxml_string_value(out: &mut Vec<u8>, text: &str, more_data: bool) -> Result<(), u32> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let num_chars = u16::try_from(units.len()).map_err(|_| ERROR_INVALID_DATA)?;
    let tok = BINXML_VALUE | if more_data { BINXML_MORE_DATA_FLAG } else { 0 };
    out.push(tok);
    out.push(BINXML_TYPE_STRING);
    out.extend_from_slice(&num_chars.to_le_bytes());
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    Ok(())
}

fn write_binxml_cdata(out: &mut Vec<u8>, text: &str) -> Result<(), u32> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let num_chars = u16::try_from(units.len()).map_err(|_| ERROR_INVALID_DATA)?;
    out.push(BINXML_CDATA);
    out.extend_from_slice(&num_chars.to_le_bytes());
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    Ok(())
}

fn write_binxml_element(
    out: &mut Vec<u8>,
    elem: &XmlElem,
    is_template: bool,
    arg_types: Option<&[u32]>,
) -> Result<(), u32> {
    let has_attrs = !elem.attrs.is_empty();
    out.push(BINXML_OPEN_START_ELEM | if has_attrs { BINXML_MORE_DATA_FLAG } else { 0 });
    if is_template {
        // Retail 0x180030bda: template mode writes 16-bit DependencyId = 0xFFFF.
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    }
    let size_pos = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());
    let body_start = out.len();

    write_binxml_name(out, &elem.name)?;

    if has_attrs {
        let attr_size_pos = out.len();
        out.extend_from_slice(&0u32.to_le_bytes());
        let attr_start = out.len();
        for (idx, attr) in elem.attrs.iter().enumerate() {
            let has_more_attrs = idx + 1 < elem.attrs.len();
            out.push(
                BINXML_ATTRIBUTE
                    | if has_more_attrs {
                        BINXML_MORE_DATA_FLAG
                    } else {
                        0
                    },
            );
            write_binxml_name(out, &attr.name)?;
            if is_template {
                let runs = parse_template_runs(&attr.value, arg_types, true)?;
                if runs.is_empty() {
                    write_binxml_string_value(out, "", false)?;
                } else {
                    for (ri, run) in runs.iter().enumerate() {
                        let more = ri + 1 < runs.len();
                        match run {
                            TextRun::Literal(s) => write_binxml_string_value(out, s, more)?,
                            TextRun::Subst { index, val_type } => {
                                out.push(BINXML_NORMAL_SUBST);
                                out.extend_from_slice(&index.to_le_bytes());
                                out.push(*val_type);
                            }
                        }
                    }
                }
            } else {
                write_binxml_string_value(out, &attr.value, false)?;
            }
        }
        let attr_bytes = u32::try_from(out.len() - attr_start).map_err(|_| ERROR_INVALID_DATA)?;
        out[attr_size_pos..attr_size_pos + 4].copy_from_slice(&attr_bytes.to_le_bytes());
    }

    // Filter formatting-only whitespace between sibling elements (matching retail 0x180030a80).
    let has_child_elements = elem
        .children
        .iter()
        .any(|c| matches!(c, XmlNode::Element(_)));
    let filtered: Vec<&XmlNode> = elem
        .children
        .iter()
        .filter(|node| match node {
            XmlNode::Text(t) if has_child_elements && t.chars().all(char::is_whitespace) => false,
            _ => true,
        })
        .collect();

    if filtered.is_empty() {
        out.push(BINXML_CLOSE_EMPTY_ELEM);
    } else {
        out.push(BINXML_CLOSE_START_ELEM);
        for child in filtered {
            match child {
                XmlNode::Element(sub) => {
                    write_binxml_element(out, sub, is_template, arg_types)?;
                }
                XmlNode::CData(cd) => {
                    write_binxml_cdata(out, cd)?;
                }
                XmlNode::Text(t) => {
                    if is_template {
                        let runs = parse_template_runs(t, arg_types, false)?;
                        for run in runs {
                            match run {
                                TextRun::Literal(s) => write_binxml_string_value(out, &s, false)?,
                                TextRun::Subst { index, val_type } => {
                                    out.push(BINXML_NORMAL_SUBST);
                                    out.extend_from_slice(&index.to_le_bytes());
                                    out.push(val_type);
                                }
                            }
                        }
                    } else {
                        write_binxml_string_value(out, t, false)?;
                    }
                }
            }
        }
        out.push(BINXML_END_ELEM);
    }

    let elem_data_size = u32::try_from(out.len() - body_start).map_err(|_| ERROR_INVALID_DATA)?;
    out[size_pos..size_pos + 4].copy_from_slice(&elem_data_size.to_le_bytes());
    Ok(())
}

fn encode_xml_to_binxml(
    xml: &str,
    is_template: bool,
    arg_types: Option<&[u32]>,
) -> Result<Vec<u8>, u32> {
    let root = XmlParser::new(xml).parse_document()?;
    let mut out = Vec::with_capacity(xml.len() * 2 + 32);
    // [MS-EVEN6] §2.2.1.1 FragmentHeader: token=0x0f, Major=1, Minor=1, Flags=0
    out.extend_from_slice(&[BINXML_FRAGMENT_HEADER, 0x01, 0x01, 0x00]);
    write_binxml_element(&mut out, &root, is_template, arg_types)?;
    out.push(BINXML_EOF);
    Ok(out)
}

// ---------------------------------------------------------------------------
// EVT_VARIANT decoding (checked guest memory) + [MS-EVEN6] BinXML renderer
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum RenderedValue {
    Null,
    Text(String),
    RawXml(String),
}

fn format_filetime_utc(ft: u64) -> String {
    if ft < EPOCH_DIFF_100NS {
        return ft.to_string();
    }
    let ticks = ft - EPOCH_DIFF_100NS;
    let total_secs = ticks / 10_000_000;
    let frac = ticks % 10_000_000;
    let days = (total_secs / 86_400) as i64;
    let rem = total_secs % 86_400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{frac:07}Z")
}

fn format_guid_bytes(b: &[u8; 16]) -> String {
    let g = GUID {
        data1: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        data2: u16::from_le_bytes([b[4], b[5]]),
        data3: u16::from_le_bytes([b[6], b[7]]),
        data4: [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
    };
    format!("{g:?}")
}

fn format_systime_bytes(b: &[u8; 16]) -> String {
    let st = SYSTEMTIME {
        wYear: u16::from_le_bytes([b[0], b[1]]),
        wMonth: u16::from_le_bytes([b[2], b[3]]),
        wDayOfWeek: u16::from_le_bytes([b[4], b[5]]),
        wDay: u16::from_le_bytes([b[6], b[7]]),
        wHour: u16::from_le_bytes([b[8], b[9]]),
        wMinute: u16::from_le_bytes([b[10], b[11]]),
        wSecond: u16::from_le_bytes([b[12], b[13]]),
        wMilliseconds: u16::from_le_bytes([b[14], b[15]]),
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

unsafe fn format_sid_guest(ptr: *const u8) -> Result<String, u32> {
    if ptr.is_null() {
        return Ok(String::new());
    }
    let mut hdr = [0u8; 8];
    memory::read_guest_io_bytes(ptr, &mut hdr).map_err(|_| ERROR_NOACCESS)?;
    let rev = hdr[0];
    let sub_count = hdr[1] as usize;
    if rev != 1 || sub_count > 15 {
        return Err(ERROR_INVALID_DATA);
    }
    let mut auth = 0u64;
    for &byte in &hdr[2..8] {
        auth = (auth << 8) | byte as u64;
    }
    let mut out = format!("S-{rev}-{auth}");
    if sub_count > 0 {
        let mut subs = vec![0u8; sub_count * 4];
        memory::read_guest_io_bytes(ptr.add(8), &mut subs).map_err(|_| ERROR_NOACCESS)?;
        for chunk in subs.chunks_exact(4) {
            let sub = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            out.push('-');
            out.push_str(&sub.to_string());
        }
    }
    Ok(out)
}

unsafe fn decode_evt_variant(var: EVT_VARIANT) -> Result<RenderedValue, u32> {
    let is_array = (var.Type & EVT_VARIANT_TYPE_ARRAY) != 0;
    let base_ty = var.Type & EVT_VARIANT_TYPE_MASK;

    if is_array {
        let count = var.Count as usize;
        if count == 0 {
            return Ok(RenderedValue::Text(String::new()));
        }
        if count > MAX_ARG_COUNT || var.val == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut parts = Vec::with_capacity(count);
        let base_ptr = var.val as *const u8;
        match base_ty {
            EVT_VAR_TYPE_STRING => {
                let mut ptr_bytes = vec![0u8; count * 8];
                memory::read_guest_io_bytes(base_ptr, &mut ptr_bytes)
                    .map_err(|_| ERROR_NOACCESS)?;
                for chunk in ptr_bytes.chunks_exact(8) {
                    let p = u64::from_le_bytes(chunk.try_into().unwrap()) as LPCWSTR;
                    if p.is_null() {
                        parts.push(String::new());
                    } else {
                        parts.push(read_guest_wide_z(p, MAX_XML_CHARS)?);
                    }
                }
            }
            EVT_VAR_TYPE_ANSI_STRING => {
                let mut ptr_bytes = vec![0u8; count * 8];
                memory::read_guest_io_bytes(base_ptr, &mut ptr_bytes)
                    .map_err(|_| ERROR_NOACCESS)?;
                for chunk in ptr_bytes.chunks_exact(8) {
                    let p = u64::from_le_bytes(chunk.try_into().unwrap()) as *const u8;
                    parts.push(read_guest_ansi_z(p, MAX_XML_CHARS)?);
                }
            }
            EVT_VAR_TYPE_SBYTE => {
                let mut buf = vec![0u8; count];
                memory::read_guest_io_bytes(base_ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
                for b in buf {
                    parts.push((b as i8).to_string());
                }
            }
            EVT_VAR_TYPE_BYTE => {
                let mut buf = vec![0u8; count];
                memory::read_guest_io_bytes(base_ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
                for b in buf {
                    parts.push(b.to_string());
                }
            }
            EVT_VAR_TYPE_INT16 => {
                let mut buf = vec![0u8; count * 2];
                memory::read_guest_io_bytes(base_ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
                for c in buf.chunks_exact(2) {
                    parts.push(i16::from_le_bytes([c[0], c[1]]).to_string());
                }
            }
            EVT_VAR_TYPE_UINT16 => {
                let mut buf = vec![0u8; count * 2];
                memory::read_guest_io_bytes(base_ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
                for c in buf.chunks_exact(2) {
                    parts.push(u16::from_le_bytes([c[0], c[1]]).to_string());
                }
            }
            EVT_VAR_TYPE_INT32 => {
                let mut buf = vec![0u8; count * 4];
                memory::read_guest_io_bytes(base_ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
                for c in buf.chunks_exact(4) {
                    parts.push(i32::from_le_bytes([c[0], c[1], c[2], c[3]]).to_string());
                }
            }
            EVT_VAR_TYPE_UINT32 | EVT_VAR_TYPE_HEX_INT32 => {
                let mut buf = vec![0u8; count * 4];
                memory::read_guest_io_bytes(base_ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
                for c in buf.chunks_exact(4) {
                    let v = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                    if base_ty == EVT_VAR_TYPE_HEX_INT32 {
                        parts.push(format!("0x{v:x}"));
                    } else {
                        parts.push(v.to_string());
                    }
                }
            }
            EVT_VAR_TYPE_INT64 => {
                let mut buf = vec![0u8; count * 8];
                memory::read_guest_io_bytes(base_ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
                for c in buf.chunks_exact(8) {
                    parts.push(i64::from_le_bytes(c.try_into().unwrap()).to_string());
                }
            }
            EVT_VAR_TYPE_UINT64 | EVT_VAR_TYPE_HEX_INT64 => {
                let mut buf = vec![0u8; count * 8];
                memory::read_guest_io_bytes(base_ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
                for c in buf.chunks_exact(8) {
                    let v = u64::from_le_bytes(c.try_into().unwrap());
                    if base_ty == EVT_VAR_TYPE_HEX_INT64 {
                        parts.push(format!("0x{v:x}"));
                    } else {
                        parts.push(v.to_string());
                    }
                }
            }
            EVT_VAR_TYPE_BOOLEAN => {
                let mut buf = vec![0u8; count * 4];
                memory::read_guest_io_bytes(base_ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
                for c in buf.chunks_exact(4) {
                    let v = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                    parts.push(if v != 0 { "true" } else { "false" }.to_string());
                }
            }
            EVT_VAR_TYPE_GUID => {
                let mut buf = vec![0u8; count * 16];
                memory::read_guest_io_bytes(base_ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
                for c in buf.chunks_exact(16) {
                    let g: [u8; 16] = c.try_into().unwrap();
                    parts.push(format_guid_bytes(&g));
                }
            }
            _ => return Err(ERROR_INVALID_DATA),
        }
        return Ok(RenderedValue::Text(parts.join(" ")));
    }

    match base_ty {
        EVT_VAR_TYPE_NULL => Ok(RenderedValue::Null),
        EVT_VAR_TYPE_STRING => {
            if var.val == 0 {
                Ok(RenderedValue::Text(String::new()))
            } else {
                Ok(RenderedValue::Text(read_guest_wide_z(
                    var.val as LPCWSTR,
                    MAX_XML_CHARS,
                )?))
            }
        }
        EVT_VAR_TYPE_EVT_XML => {
            if var.val == 0 {
                Ok(RenderedValue::RawXml(String::new()))
            } else {
                Ok(RenderedValue::RawXml(read_guest_wide_z(
                    var.val as LPCWSTR,
                    MAX_XML_CHARS,
                )?))
            }
        }
        EVT_VAR_TYPE_ANSI_STRING => Ok(RenderedValue::Text(read_guest_ansi_z(
            var.val as *const u8,
            MAX_XML_CHARS,
        )?)),
        EVT_VAR_TYPE_SBYTE => Ok(RenderedValue::Text((var.val as i8).to_string())),
        EVT_VAR_TYPE_BYTE => Ok(RenderedValue::Text((var.val as u8).to_string())),
        EVT_VAR_TYPE_INT16 => Ok(RenderedValue::Text((var.val as i16).to_string())),
        EVT_VAR_TYPE_UINT16 => Ok(RenderedValue::Text((var.val as u16).to_string())),
        EVT_VAR_TYPE_INT32 => Ok(RenderedValue::Text((var.val as i32).to_string())),
        EVT_VAR_TYPE_UINT32 => Ok(RenderedValue::Text((var.val as u32).to_string())),
        EVT_VAR_TYPE_INT64 => Ok(RenderedValue::Text((var.val as i64).to_string())),
        EVT_VAR_TYPE_UINT64 => Ok(RenderedValue::Text(var.val.to_string())),
        EVT_VAR_TYPE_SINGLE => Ok(RenderedValue::Text(
            f32::from_bits(var.val as u32).to_string(),
        )),
        EVT_VAR_TYPE_DOUBLE => Ok(RenderedValue::Text(f64::from_bits(var.val).to_string())),
        EVT_VAR_TYPE_BOOLEAN => Ok(RenderedValue::Text(
            if (var.val as u32) != 0 {
                "true"
            } else {
                "false"
            }
            .to_string(),
        )),
        EVT_VAR_TYPE_BINARY => {
            let len = var.Count as usize;
            if len == 0 {
                return Ok(RenderedValue::Text(String::new()));
            }
            if len > MAX_BINXML_BYTES || var.val == 0 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let mut raw = vec![0u8; len];
            memory::read_guest_io_bytes(var.val as *const u8, &mut raw)
                .map_err(|_| ERROR_NOACCESS)?;
            let mut hex = String::with_capacity(len * 2);
            for b in raw {
                use std::fmt::Write;
                let _ = write!(&mut hex, "{b:02X}");
            }
            Ok(RenderedValue::Text(hex))
        }
        EVT_VAR_TYPE_GUID => {
            if var.val == 0 {
                return Err(ERROR_INVALID_DATA);
            }
            let mut raw = [0u8; 16];
            memory::read_guest_io_bytes(var.val as *const u8, &mut raw)
                .map_err(|_| ERROR_NOACCESS)?;
            Ok(RenderedValue::Text(format_guid_bytes(&raw)))
        }
        EVT_VAR_TYPE_SIZE_T => Ok(RenderedValue::Text(format!("0x{:x}", var.val))),
        EVT_VAR_TYPE_FILETIME => Ok(RenderedValue::Text(format_filetime_utc(var.val))),
        EVT_VAR_TYPE_SYSTIME => {
            if var.val == 0 {
                return Err(ERROR_INVALID_DATA);
            }
            let mut raw = [0u8; 16];
            memory::read_guest_io_bytes(var.val as *const u8, &mut raw)
                .map_err(|_| ERROR_NOACCESS)?;
            Ok(RenderedValue::Text(format_systime_bytes(&raw)))
        }
        EVT_VAR_TYPE_SID => Ok(RenderedValue::Text(format_sid_guest(var.val as *const u8)?)),
        EVT_VAR_TYPE_HEX_INT32 => Ok(RenderedValue::Text(format!("0x{:x}", var.val as u32))),
        EVT_VAR_TYPE_HEX_INT64 => Ok(RenderedValue::Text(format!("0x{:x}", var.val))),
        _ => Err(ERROR_INVALID_DATA),
    }
}

fn escape_xml_text(s: &str, out: &mut String) {
    // Retail .rdata 0x18004ad10: text escapes '<', '>', '&'.
    for ch in s.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            _ => out.push(ch),
        }
    }
}

fn escape_xml_attr(s: &str, out: &mut String) {
    // Retail .rdata 0x18004ad18: attribute escapes '<', '&', '\'' (single-quoted attributes).
    for ch in s.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
}

struct BinXmlReader<'a> {
    data: &'a [u8],
    pos: usize,
    has_dep_id: bool,
}

impl<'a> BinXmlReader<'a> {
    fn new(data: &'a [u8], has_dep_id: bool) -> Self {
        Self {
            data,
            pos: 0,
            has_dep_id,
        }
    }

    fn read_u8(&mut self) -> Result<u8, u32> {
        let b = *self.data.get(self.pos).ok_or(ERROR_INVALID_DATA)?;
        self.pos += 1;
        Ok(b)
    }

    fn read_u16(&mut self) -> Result<u16, u32> {
        let end = self.pos.checked_add(2).ok_or(ERROR_INVALID_DATA)?;
        let slice = self.data.get(self.pos..end).ok_or(ERROR_INVALID_DATA)?;
        self.pos = end;
        Ok(u16::from_le_bytes([slice[0], slice[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, u32> {
        let end = self.pos.checked_add(4).ok_or(ERROR_INVALID_DATA)?;
        let slice = self.data.get(self.pos..end).ok_or(ERROR_INVALID_DATA)?;
        self.pos = end;
        Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, u32> {
        let end = self.pos.checked_add(8).ok_or(ERROR_INVALID_DATA)?;
        let slice = self.data.get(self.pos..end).ok_or(ERROR_INVALID_DATA)?;
        self.pos = end;
        Ok(u64::from_le_bytes(slice.try_into().unwrap()))
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], u32> {
        let end = self.pos.checked_add(n).ok_or(ERROR_INVALID_DATA)?;
        let slice = self.data.get(self.pos..end).ok_or(ERROR_INVALID_DATA)?;
        self.pos = end;
        Ok(slice)
    }

    fn read_utf16(&mut self, num_chars: usize) -> Result<String, u32> {
        let byte_len = num_chars.checked_mul(2).ok_or(ERROR_INVALID_DATA)?;
        let raw = self.read_bytes(byte_len)?;
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).map_err(|_| ERROR_INVALID_DATA)
    }

    fn read_name(&mut self) -> Result<String, u32> {
        let _hash = self.read_u16()?;
        let num_chars = self.read_u16()? as usize;
        let s = self.read_utf16(num_chars)?;
        let nul = self.read_u16()?;
        if nul != 0 {
            return Err(ERROR_INVALID_DATA);
        }
        Ok(s)
    }

    fn read_typed_value(&mut self) -> Result<RenderedValue, u32> {
        let ty = self.read_u8()?;
        match ty as u32 {
            EVT_VAR_TYPE_NULL => Ok(RenderedValue::Null),
            EVT_VAR_TYPE_STRING => {
                let chars = self.read_u16()? as usize;
                Ok(RenderedValue::Text(self.read_utf16(chars)?))
            }
            EVT_VAR_TYPE_EVT_XML => {
                let chars = self.read_u16()? as usize;
                Ok(RenderedValue::RawXml(self.read_utf16(chars)?))
            }
            EVT_VAR_TYPE_ANSI_STRING => {
                let len = self.read_u16()? as usize;
                let raw = self.read_bytes(len)?;
                Ok(RenderedValue::Text(
                    raw.iter().map(|&b| b as char).collect(),
                ))
            }
            EVT_VAR_TYPE_SBYTE => Ok(RenderedValue::Text((self.read_u8()? as i8).to_string())),
            EVT_VAR_TYPE_BYTE => Ok(RenderedValue::Text(self.read_u8()?.to_string())),
            EVT_VAR_TYPE_INT16 => Ok(RenderedValue::Text((self.read_u16()? as i16).to_string())),
            EVT_VAR_TYPE_UINT16 => Ok(RenderedValue::Text(self.read_u16()?.to_string())),
            EVT_VAR_TYPE_INT32 => Ok(RenderedValue::Text((self.read_u32()? as i32).to_string())),
            EVT_VAR_TYPE_UINT32 => Ok(RenderedValue::Text(self.read_u32()?.to_string())),
            EVT_VAR_TYPE_INT64 => Ok(RenderedValue::Text((self.read_u64()? as i64).to_string())),
            EVT_VAR_TYPE_UINT64 => Ok(RenderedValue::Text(self.read_u64()?.to_string())),
            EVT_VAR_TYPE_SINGLE => Ok(RenderedValue::Text(
                f32::from_bits(self.read_u32()?).to_string(),
            )),
            EVT_VAR_TYPE_DOUBLE => Ok(RenderedValue::Text(
                f64::from_bits(self.read_u64()?).to_string(),
            )),
            EVT_VAR_TYPE_BOOLEAN => Ok(RenderedValue::Text(
                if self.read_u32()? != 0 {
                    "true"
                } else {
                    "false"
                }
                .to_string(),
            )),
            EVT_VAR_TYPE_GUID => {
                let raw: [u8; 16] = self.read_bytes(16)?.try_into().unwrap();
                Ok(RenderedValue::Text(format_guid_bytes(&raw)))
            }
            EVT_VAR_TYPE_FILETIME => Ok(RenderedValue::Text(format_filetime_utc(self.read_u64()?))),
            EVT_VAR_TYPE_SYSTIME => {
                let raw: [u8; 16] = self.read_bytes(16)?.try_into().unwrap();
                Ok(RenderedValue::Text(format_systime_bytes(&raw)))
            }
            EVT_VAR_TYPE_HEX_INT32 => Ok(RenderedValue::Text(format!("0x{:x}", self.read_u32()?))),
            EVT_VAR_TYPE_HEX_INT64 => Ok(RenderedValue::Text(format!("0x{:x}", self.read_u64()?))),
            _ => Err(ERROR_INVALID_DATA),
        }
    }

    fn render_attr_value(
        &mut self,
        values: &[RenderedValue],
        attr_end: usize,
    ) -> Result<Option<String>, u32> {
        let mut buf = String::new();
        let mut omitted = false;
        loop {
            let tok = self.read_u8()?;
            let base = tok & !BINXML_MORE_DATA_FLAG;
            let mut more = (tok & BINXML_MORE_DATA_FLAG) != 0;
            match base {
                BINXML_VALUE => match self.read_typed_value()? {
                    RenderedValue::Null => {}
                    RenderedValue::Text(s) | RenderedValue::RawXml(s) => {
                        escape_xml_attr(&s, &mut buf);
                    }
                },
                BINXML_CHAR_REF => {
                    let cp = self.read_u16()? as u32;
                    let ch = char::from_u32(cp).ok_or(ERROR_INVALID_DATA)?;
                    let mut tmp = [0u8; 4];
                    escape_xml_attr(ch.encode_utf8(&mut tmp), &mut buf);
                }
                BINXML_ENTITY_REF => {
                    let ent = self.read_name()?;
                    buf.push('&');
                    buf.push_str(&ent);
                    buf.push(';');
                }
                BINXML_NORMAL_SUBST => {
                    let sub_id = self.read_u16()? as usize;
                    let _val_type = self.read_u8()?;
                    let val = values.get(sub_id).ok_or(ERROR_INVALID_DATA)?;
                    match val {
                        RenderedValue::Null => {}
                        RenderedValue::Text(s) | RenderedValue::RawXml(s) => {
                            escape_xml_attr(s, &mut buf);
                        }
                    }
                    more = self.pos < attr_end
                        && self.data.get(self.pos).is_some_and(|&next| {
                            matches!(
                                next & !BINXML_MORE_DATA_FLAG,
                                BINXML_VALUE
                                    | BINXML_CHAR_REF
                                    | BINXML_ENTITY_REF
                                    | BINXML_NORMAL_SUBST
                                    | BINXML_OPTIONAL_SUBST
                            )
                        });
                }
                BINXML_OPTIONAL_SUBST => {
                    let sub_id = self.read_u16()? as usize;
                    let _val_type = self.read_u8()?;
                    match values.get(sub_id) {
                        None | Some(RenderedValue::Null) => {
                            omitted = true;
                        }
                        Some(RenderedValue::Text(s) | RenderedValue::RawXml(s)) => {
                            escape_xml_attr(s, &mut buf);
                        }
                    }
                    more = self.pos < attr_end
                        && self.data.get(self.pos).is_some_and(|&next| {
                            matches!(
                                next & !BINXML_MORE_DATA_FLAG,
                                BINXML_VALUE
                                    | BINXML_CHAR_REF
                                    | BINXML_ENTITY_REF
                                    | BINXML_NORMAL_SUBST
                                    | BINXML_OPTIONAL_SUBST
                            )
                        });
                }
                _ => return Err(ERROR_INVALID_DATA),
            }
            if !more {
                break;
            }
        }
        if omitted {
            Ok(None)
        } else {
            Ok(Some(buf))
        }
    }

    fn render_element(
        &mut self,
        first_tok: u8,
        values: &[RenderedValue],
        out: &mut String,
        depth: usize,
    ) -> Result<(), u32> {
        if depth > MAX_XML_DEPTH {
            return Err(ERROR_INVALID_DATA);
        }
        let has_attrs = (first_tok & BINXML_MORE_DATA_FLAG) != 0;
        if self.has_dep_id {
            let _dep_id = self.read_u16()?;
        }
        let data_size = self.read_u32()? as usize;
        let end_pos = self.pos.checked_add(data_size).ok_or(ERROR_INVALID_DATA)?;
        if end_pos > self.data.len() {
            return Err(ERROR_INVALID_DATA);
        }

        let elem_name = self.read_name()?;
        out.push('<');
        out.push_str(&elem_name);

        if has_attrs {
            let attr_list_size = self.read_u32()? as usize;
            let attr_end = self
                .pos
                .checked_add(attr_list_size)
                .ok_or(ERROR_INVALID_DATA)?;
            if attr_end > end_pos {
                return Err(ERROR_INVALID_DATA);
            }
            loop {
                let atok = self.read_u8()?;
                if (atok & !BINXML_MORE_DATA_FLAG) != BINXML_ATTRIBUTE {
                    return Err(ERROR_INVALID_DATA);
                }
                let more_attrs = (atok & BINXML_MORE_DATA_FLAG) != 0;
                let attr_name = self.read_name()?;
                if let Some(rendered) = self.render_attr_value(values, attr_end)? {
                    out.push(' ');
                    out.push_str(&attr_name);
                    out.push_str("='");
                    out.push_str(&rendered);
                    out.push('\'');
                }
                if !more_attrs {
                    break;
                }
            }
            if self.pos != attr_end {
                return Err(ERROR_INVALID_DATA);
            }
        }

        let close_tok = self.read_u8()?;
        match close_tok {
            BINXML_CLOSE_EMPTY_ELEM => {
                out.push_str("/>");
                if self.pos != end_pos {
                    return Err(ERROR_INVALID_DATA);
                }
                Ok(())
            }
            BINXML_CLOSE_START_ELEM => {
                out.push('>');
                loop {
                    let tok = self.read_u8()?;
                    let base = tok & !BINXML_MORE_DATA_FLAG;
                    match base {
                        BINXML_END_ELEM => {
                            out.push_str("</");
                            out.push_str(&elem_name);
                            out.push('>');
                            if self.pos != end_pos {
                                return Err(ERROR_INVALID_DATA);
                            }
                            return Ok(());
                        }
                        BINXML_OPEN_START_ELEM => {
                            self.render_element(tok, values, out, depth + 1)?;
                        }
                        BINXML_VALUE => match self.read_typed_value()? {
                            RenderedValue::Null => {}
                            RenderedValue::Text(s) => escape_xml_text(&s, out),
                            RenderedValue::RawXml(s) => out.push_str(&s),
                        },
                        BINXML_CDATA => {
                            let chars = self.read_u16()? as usize;
                            let text = self.read_utf16(chars)?;
                            out.push_str("<![CDATA[");
                            out.push_str(&text);
                            out.push_str("]]>");
                        }
                        BINXML_CHAR_REF => {
                            let cp = self.read_u16()? as u32;
                            let ch = char::from_u32(cp).ok_or(ERROR_INVALID_DATA)?;
                            let mut tmp = [0u8; 4];
                            escape_xml_text(ch.encode_utf8(&mut tmp), out);
                        }
                        BINXML_ENTITY_REF => {
                            let ent = self.read_name()?;
                            out.push('&');
                            out.push_str(&ent);
                            out.push(';');
                        }
                        BINXML_PI_TARGET => {
                            let target = self.read_name()?;
                            out.push_str("<?");
                            out.push_str(&target);
                            let next = self.read_u8()?;
                            if next == BINXML_PI_DATA {
                                let chars = self.read_u16()? as usize;
                                let data = self.read_utf16(chars)?;
                                if !data.is_empty() {
                                    out.push(' ');
                                    out.push_str(&data);
                                }
                            } else {
                                return Err(ERROR_INVALID_DATA);
                            }
                            out.push_str("?>");
                        }
                        BINXML_NORMAL_SUBST => {
                            let sub_id = self.read_u16()? as usize;
                            let _val_type = self.read_u8()?;
                            let val = values.get(sub_id).ok_or(ERROR_INVALID_DATA)?;
                            match val {
                                RenderedValue::Null => {}
                                RenderedValue::Text(s) => escape_xml_text(s, out),
                                RenderedValue::RawXml(s) => out.push_str(s),
                            }
                        }
                        BINXML_OPTIONAL_SUBST => {
                            let sub_id = self.read_u16()? as usize;
                            let _val_type = self.read_u8()?;
                            match values.get(sub_id) {
                                None | Some(RenderedValue::Null) => {}
                                Some(RenderedValue::Text(s)) => escape_xml_text(s, out),
                                Some(RenderedValue::RawXml(s)) => out.push_str(s),
                            }
                        }
                        _ => return Err(ERROR_INVALID_DATA),
                    }
                }
            }
            _ => Err(ERROR_INVALID_DATA),
        }
    }

    fn render_fragment(mut self, values: &[RenderedValue]) -> Result<String, u32> {
        let hdr_tok = self.read_u8()?;
        if hdr_tok != BINXML_FRAGMENT_HEADER {
            return Err(ERROR_INVALID_DATA);
        }
        let major = self.read_u8()?;
        let _minor = self.read_u8()?;
        let _flags = self.read_u8()?;
        if major != 1 {
            return Err(ERROR_INVALID_DATA);
        }

        let mut out = String::new();
        let mut saw_root = false;
        loop {
            let tok = self.read_u8()?;
            let base = tok & !BINXML_MORE_DATA_FLAG;
            match base {
                BINXML_EOF => break,
                BINXML_OPEN_START_ELEM => {
                    self.render_element(tok, values, &mut out, 0)?;
                    saw_root = true;
                }
                _ => return Err(ERROR_INVALID_DATA),
            }
        }
        if !saw_root {
            return Err(ERROR_INVALID_DATA);
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Guest-local EVTX logfile engine (EvtIntCreateLocalLogfile / WriteXmlEvent)
// ---------------------------------------------------------------------------

struct LocalLogfile {
    file_handle: usize,
    file_header: [u8; EVTX_FILE_HEADER_SIZE],
    active_chunk_index: u64,
    active_chunk: Box<[u8; EVTX_CHUNK_SIZE]>,
    next_record_id: u64,
    chunk_count: u16,
    free_space_offset: usize,
}

fn local_logfiles() -> &'static Mutex<HashMap<usize, LocalLogfile>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, LocalLogfile>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Parent `wevtapi::EvtClose` hook for handles allocated by `EvtIntCreateLocalLogfile`.
pub(super) fn close_local_logfile(handle: usize) -> bool {
    let removed = {
        let mut map = local_logfiles().lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&handle)
    };
    if let Some(log) = removed {
        unsafe {
            let h = log.file_handle as HANDLE;
            let _ = FlushFileBuffers(h);
            let _ = CloseHandle(h);
        }
        true
    } else {
        false
    }
}

/// Parent `wevtapi::EvtCancel` hook for handles allocated by `EvtIntCreateLocalLogfile`.
pub(super) fn is_local_logfile(handle: usize) -> bool {
    local_logfiles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&handle)
}

unsafe fn write_at(handle: HANDLE, offset: i64, data: &[u8]) -> Result<(), u32> {
    if SetFilePointerEx(handle, offset, null_mut(), FILE_BEGIN) == FALSE {
        return Err(last_error());
    }
    let mut written = 0u32;
    if WriteFile(
        handle,
        data.as_ptr().cast(),
        data.len() as u32,
        &mut written,
        null_mut(),
    ) == FALSE
    {
        return Err(last_error());
    }
    if written as usize != data.len() {
        return Err(ERROR_WRITE_FAULT);
    }
    Ok(())
}

unsafe fn read_at(handle: HANDLE, offset: i64, buf: &mut [u8]) -> Result<(), u32> {
    if SetFilePointerEx(handle, offset, null_mut(), FILE_BEGIN) == FALSE {
        return Err(last_error());
    }
    let mut read = 0u32;
    if ReadFile(
        handle,
        buf.as_mut_ptr().cast(),
        buf.len() as u32,
        &mut read,
        null_mut(),
    ) == FALSE
    {
        return Err(last_error());
    }
    if read as usize != buf.len() {
        return Err(ERROR_EVENTLOG_FILE_CORRUPT);
    }
    Ok(())
}

fn init_empty_file_header(
    first_chunk: u64,
    last_chunk: u64,
    next_record_id: u64,
    chunk_count: u16,
) -> [u8; EVTX_FILE_HEADER_SIZE] {
    let mut hdr = [0u8; EVTX_FILE_HEADER_SIZE];
    hdr[0..8].copy_from_slice(EVTX_FILE_MAGIC);
    hdr[8..16].copy_from_slice(&first_chunk.to_le_bytes());
    hdr[16..24].copy_from_slice(&last_chunk.to_le_bytes());
    hdr[24..32].copy_from_slice(&next_record_id.to_le_bytes());
    hdr[32..36].copy_from_slice(&EVTX_HEADER_META_SIZE.to_le_bytes());
    hdr[36..38].copy_from_slice(&EVTX_MINOR_VERSION.to_le_bytes());
    hdr[38..40].copy_from_slice(&EVTX_MAJOR_VERSION.to_le_bytes());
    hdr[40..42].copy_from_slice(&(EVTX_FILE_HEADER_SIZE as u16).to_le_bytes());
    hdr[42..44].copy_from_slice(&chunk_count.to_le_bytes());
    hdr[120..124].copy_from_slice(&0u32.to_le_bytes());
    let crc = ieee_crc32(&hdr[0..120]);
    hdr[124..128].copy_from_slice(&crc.to_le_bytes());
    hdr
}

fn init_empty_chunk() -> Box<[u8; EVTX_CHUNK_SIZE]> {
    let mut chunk = Box::new([0u8; EVTX_CHUNK_SIZE]);
    chunk[0..8].copy_from_slice(EVTX_CHUNK_MAGIC);
    chunk[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
    chunk[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
    chunk[24..32].copy_from_slice(&u64::MAX.to_le_bytes());
    chunk[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
    chunk[40..44].copy_from_slice(&EVTX_HEADER_META_SIZE.to_le_bytes());
    chunk[44..48].copy_from_slice(&0u32.to_le_bytes());
    chunk[48..52].copy_from_slice(&(EVTX_CHUNK_HEADER_DATA_OFFSET as u32).to_le_bytes());
    chunk[52..56].copy_from_slice(&0u32.to_le_bytes());
    let hcrc = evtx_chunk_header_crc32(chunk.as_slice());
    chunk[124..128].copy_from_slice(&hcrc.to_le_bytes());
    chunk
}

fn validate_guest_evtx_path(path: &str) -> Result<(), u32> {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with("\\\\")
        || crate::path::device_name(path).is_some()
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn open_or_create_evtx(path: &str) -> Result<LocalLogfile, u32> {
    validate_guest_evtx_path(path)?;
    let wide = to_wide_z(path);

    // Match retail 0x18003dfa8..0x18003dfca: try OPEN_EXISTING first.
    let existing = CreateFileW(
        wide.as_ptr(),
        GENERIC_READ_WRITE,
        FILE_SHARE_READ,
        null_mut(),
        OPEN_EXISTING,
        0,
        null_mut(),
    );
    if existing != INVALID_HANDLE_VALUE {
        let res = (|| -> Result<LocalLogfile, u32> {
            if GetFileType(existing) != FILE_TYPE_DISK {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let mut size = 0i64;
            if GetFileSizeEx(existing, &mut size) == FALSE {
                return Err(last_error());
            }
            if size < EVTX_INITIAL_FILE_SIZE
                || ((size - EVTX_FILE_HEADER_SIZE as i64) % EVTX_CHUNK_SIZE as i64) != 0
            {
                return Err(ERROR_EVENTLOG_FILE_CORRUPT);
            }
            let mut hdr = [0u8; EVTX_FILE_HEADER_SIZE];
            read_at(existing, 0, &mut hdr)?;
            if &hdr[0..8] != EVTX_FILE_MAGIC {
                return Err(ERROR_EVENTLOG_FILE_CORRUPT);
            }
            let hdr_size = u32::from_le_bytes(hdr[32..36].try_into().unwrap());
            let minor = u16::from_le_bytes(hdr[36..38].try_into().unwrap());
            let major = u16::from_le_bytes(hdr[38..40].try_into().unwrap());
            let block_size = u16::from_le_bytes(hdr[40..42].try_into().unwrap());
            let chunk_count = u16::from_le_bytes(hdr[42..44].try_into().unwrap());
            let stored_crc = u32::from_le_bytes(hdr[124..128].try_into().unwrap());
            if hdr_size != EVTX_HEADER_META_SIZE
                || major != EVTX_MAJOR_VERSION
                || minor != EVTX_MINOR_VERSION
                || block_size as usize != EVTX_FILE_HEADER_SIZE
                || chunk_count == 0
                || stored_crc != ieee_crc32(&hdr[0..120])
            {
                return Err(ERROR_EVENTLOG_FILE_CORRUPT);
            }
            let last_chunk = u64::from_le_bytes(hdr[16..24].try_into().unwrap());
            let next_record_id = u64::from_le_bytes(hdr[24..32].try_into().unwrap());
            let expected_chunks =
                ((size - EVTX_FILE_HEADER_SIZE as i64) / EVTX_CHUNK_SIZE as i64) as u64;
            if last_chunk >= expected_chunks
                || last_chunk + 1 != expected_chunks
                || u64::from(chunk_count) != expected_chunks
                || next_record_id == 0
            {
                return Err(ERROR_EVENTLOG_FILE_CORRUPT);
            }
            let chunk_off =
                EVTX_FILE_HEADER_SIZE as i64 + (last_chunk as i64) * (EVTX_CHUNK_SIZE as i64);
            let mut chunk = Box::new([0u8; EVTX_CHUNK_SIZE]);
            read_at(existing, chunk_off, chunk.as_mut_slice())?;
            if &chunk[0..8] != EVTX_CHUNK_MAGIC {
                return Err(ERROR_EVENTLOG_FILE_CORRUPT);
            }
            let ch_hdr_size = u32::from_le_bytes(chunk[40..44].try_into().unwrap());
            let free_off = u32::from_le_bytes(chunk[48..52].try_into().unwrap()) as usize;
            let ch_crc = u32::from_le_bytes(chunk[124..128].try_into().unwrap());
            if ch_hdr_size != EVTX_HEADER_META_SIZE
                || !(EVTX_CHUNK_HEADER_DATA_OFFSET..=EVTX_CHUNK_SIZE).contains(&free_off)
                || ch_crc != evtx_chunk_header_crc32(chunk.as_slice())
            {
                return Err(ERROR_EVENTLOG_FILE_CORRUPT);
            }
            Ok(LocalLogfile {
                file_handle: existing as usize,
                file_header: hdr,
                active_chunk_index: last_chunk,
                active_chunk: chunk,
                next_record_id,
                chunk_count,
                free_space_offset: free_off,
            })
        })();
        if res.is_err() {
            let _ = CloseHandle(existing);
        }
        return res;
    }

    let open_err = last_error();
    if open_err != ERROR_FILE_NOT_FOUND {
        return Err(open_err);
    }

    // Match retail 0x18003e461..0x18003e540: create new 0x11000-byte EVTX file via OPEN_ALWAYS.
    let created = CreateFileW(
        wide.as_ptr(),
        GENERIC_READ_WRITE,
        FILE_SHARE_READ,
        null_mut(),
        OPEN_ALWAYS,
        0,
        null_mut(),
    );
    if created == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    let res = (|| -> Result<LocalLogfile, u32> {
        let hdr = init_empty_file_header(0, 0, 1, 1);
        let chunk = init_empty_chunk();
        write_at(created, 0, &hdr)?;
        write_at(created, EVTX_FILE_HEADER_SIZE as i64, chunk.as_slice())?;
        if SetEndOfFile(created) == FALSE {
            return Err(last_error());
        }
        let _ = FlushFileBuffers(created);
        Ok(LocalLogfile {
            file_handle: created as usize,
            file_header: hdr,
            active_chunk_index: 0,
            active_chunk: chunk,
            next_record_id: 1,
            chunk_count: 1,
            free_space_offset: EVTX_CHUNK_HEADER_DATA_OFFSET,
        })
    })();
    if res.is_err() {
        let _ = CloseHandle(created);
    }
    res
}

unsafe fn append_binxml_record(log: &mut LocalLogfile, binxml: &[u8]) -> Result<(), u32> {
    let rec_size = 24usize
        .checked_add(binxml.len())
        .and_then(|n| n.checked_add(4))
        .ok_or(ERROR_INVALID_DATA)?;
    if rec_size > EVTX_CHUNK_SIZE - EVTX_CHUNK_HEADER_DATA_OFFSET || log.next_record_id == u64::MAX
    {
        return Err(ERROR_INVALID_DATA);
    }

    if log.free_space_offset + rec_size > EVTX_CHUNK_SIZE {
        let next_chunk_count = log.chunk_count.checked_add(1).ok_or(ERROR_WRITE_FAULT)?;
        log.active_chunk_index += 1;
        log.chunk_count = next_chunk_count;
        log.active_chunk = init_empty_chunk();
        log.free_space_offset = EVTX_CHUNK_HEADER_DATA_OFFSET;
    }

    let rec_offset = log.free_space_offset;
    let rec_id = log.next_record_id;
    let timestamp = now_filetime();
    let rec_size_u32 = rec_size as u32;

    let dst = &mut log.active_chunk[rec_offset..rec_offset + rec_size];
    dst[0..4].copy_from_slice(&EVTX_RECORD_MAGIC);
    dst[4..8].copy_from_slice(&rec_size_u32.to_le_bytes());
    dst[8..16].copy_from_slice(&rec_id.to_le_bytes());
    dst[16..24].copy_from_slice(&timestamp.to_le_bytes());
    dst[24..24 + binxml.len()].copy_from_slice(binxml);
    dst[24 + binxml.len()..rec_size].copy_from_slice(&rec_size_u32.to_le_bytes());

    let new_free = rec_offset + rec_size;
    if rec_offset == EVTX_CHUNK_HEADER_DATA_OFFSET {
        log.active_chunk[8..16].copy_from_slice(&rec_id.to_le_bytes());
        log.active_chunk[24..32].copy_from_slice(&rec_id.to_le_bytes());
    }
    log.active_chunk[16..24].copy_from_slice(&rec_id.to_le_bytes());
    log.active_chunk[32..40].copy_from_slice(&rec_id.to_le_bytes());
    log.active_chunk[44..48].copy_from_slice(&(rec_offset as u32).to_le_bytes());
    log.active_chunk[48..52].copy_from_slice(&(new_free as u32).to_le_bytes());
    let data_crc = ieee_crc32(&log.active_chunk[EVTX_CHUNK_HEADER_DATA_OFFSET..new_free]);
    log.active_chunk[52..56].copy_from_slice(&data_crc.to_le_bytes());
    let header_crc = evtx_chunk_header_crc32(log.active_chunk.as_slice());
    log.active_chunk[124..128].copy_from_slice(&header_crc.to_le_bytes());

    log.free_space_offset = new_free;
    log.next_record_id = rec_id.wrapping_add(1);
    log.file_header = init_empty_file_header(
        0,
        log.active_chunk_index,
        log.next_record_id,
        log.chunk_count,
    );

    let handle = log.file_handle as HANDLE;
    let chunk_off =
        EVTX_FILE_HEADER_SIZE as i64 + (log.active_chunk_index as i64) * (EVTX_CHUNK_SIZE as i64);
    write_at(handle, chunk_off, log.active_chunk.as_slice())?;
    write_at(handle, 0, &log.file_header)?;
    if FlushFileBuffers(handle) == FALSE {
        return Err(last_error());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

/// `wevtapi.dll!EvtIntSysprepCleanup` (retail ordinal `#1`, RVA `0x2dfd0`).
pub unsafe extern "win64" fn EvtIntSysprepCleanup() -> u32 {
    let sys_w = to_wide_z("System");
    if EvtClearLog(null_mut(), sys_w.as_ptr(), null(), 0) == FALSE {
        let err = last_error();
        set_last_error(err);
        return err;
    }

    let mut first_err = ERROR_SUCCESS;
    for ch in ["Application", "Security", "Setup"] {
        let ch_w = to_wide_z(ch);
        if EvtClearLog(null_mut(), ch_w.as_ptr(), null(), 0) == FALSE && first_err == ERROR_SUCCESS
        {
            first_err = last_error();
        }
    }
    set_last_error(first_err);
    first_err
}

/// `wevtapi.dll!EvtIntCreateBinXMLFromCustomXML` (retail ordinal `#21`, RVA `0x2e2d0`).
pub unsafe extern "win64" fn EvtIntCreateBinXMLFromCustomXML(
    XmlLength: u32,
    CustomXml: LPCWSTR,
    ArgCount: u32,
    ArgTypes: *const u32,
    BinXmlBufferSize: u32,
    BinXmlBuffer: LPVOID,
    BinXmlBufferUsed: *mut u32,
    TemplateId: *mut u8,
) -> u32 {
    if BinXmlBufferUsed.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(BinXmlBufferUsed as usize, 4, true) {
        return ERROR_NOACCESS;
    }
    if memory::write_guest_io_bytes(BinXmlBufferUsed.cast(), &0u32.to_le_bytes()).is_err() {
        return ERROR_NOACCESS;
    }

    if CustomXml.is_null()
        || XmlLength == 0
        || (XmlLength as usize) > MAX_XML_CHARS
        || (ArgCount > 0 && ArgTypes.is_null())
        || (BinXmlBufferSize > 0 && BinXmlBuffer.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }

    let xml_byte_len = match (XmlLength as usize).checked_mul(2) {
        Some(n) => n,
        None => return ERROR_INVALID_PARAMETER,
    };
    let mut xml_raw = vec![0u8; xml_byte_len];
    if memory::read_guest_io_bytes(CustomXml.cast(), &mut xml_raw).is_err() {
        return ERROR_NOACCESS;
    }
    let mut units: Vec<u16> = xml_raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    if units.is_empty() || units.contains(&0) {
        return ERROR_INVALID_DATA;
    }
    let Ok(xml_str) = String::from_utf16(&units) else {
        return ERROR_INVALID_DATA;
    };

    let (arg_vals, arg_raw) = match read_guest_u32_slice(ArgTypes, ArgCount as usize) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let arg_slice = if ArgTypes.is_null() {
        None
    } else {
        Some(arg_vals.as_slice())
    };

    let encoded = match encode_xml_to_binxml(&xml_str, true, arg_slice) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let Ok(needed) = u32::try_from(encoded.len()) else {
        return ERROR_INVALID_DATA;
    };
    if memory::write_guest_io_bytes(BinXmlBufferUsed.cast(), &needed.to_le_bytes()).is_err() {
        return ERROR_NOACCESS;
    }
    if BinXmlBuffer.is_null() || (BinXmlBufferSize as usize) < encoded.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if TemplateId.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(BinXmlBuffer as usize, encoded.len(), true)
        || !memory::guest_io_accessible(TemplateId as usize, 16, true)
    {
        return ERROR_NOACCESS;
    }

    // Retail 0x180034f8c..0x18003511d:
    // SHA-256("MS-WEVT\0" || CustomXml[0..XmlLength*2] || ArgTypes[0..ArgCount*4]),
    // first 16 bytes with guid[7] = (guid[7] & 0x0F) | 0x50.
    let mut hasher = Sha256::new();
    hasher.update(b"MS-WEVT\0");
    hasher.update(&xml_raw);
    hasher.update(&arg_raw);
    let digest = hasher.finalize();
    let mut guid = [0u8; 16];
    guid.copy_from_slice(&digest[..16]);
    guid[7] = (guid[7] & 0x0F) | 0x50;

    if memory::write_guest_io_bytes(BinXmlBuffer.cast(), &encoded).is_err() {
        return ERROR_NOACCESS;
    }
    if memory::write_guest_io_bytes(TemplateId, &guid).is_err() {
        return ERROR_NOACCESS;
    }
    ERROR_SUCCESS
}

/// `wevtapi.dll!EvtIntRenderResourceEventTemplate` (retail ordinal `#24`, RVA `0x2e4c0`).
pub unsafe extern "win64" fn EvtIntRenderResourceEventTemplate(
    BinXmlTemplate: *const u8,
    BinXmlTemplateSize: u32,
    Values: *const EVT_VARIANT,
    ValueCount: u32,
    Flags: u32,
    BufferSize: u32,
    Buffer: LPWSTR,
    BufferUsed: *mut u32,
) -> u32 {
    if BinXmlTemplate.is_null()
        || Flags != 0
        || BufferUsed.is_null()
        || (ValueCount > 0 && Values.is_null())
        || (BufferSize > 0 && Buffer.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(BufferUsed as usize, 4, true) {
        return ERROR_NOACCESS;
    }
    if memory::write_guest_io_bytes(BufferUsed.cast(), &0u32.to_le_bytes()).is_err() {
        return ERROR_NOACCESS;
    }
    if BinXmlTemplateSize == 0
        || (BinXmlTemplateSize as usize) > MAX_BINXML_BYTES
        || (ValueCount as usize) > MAX_ARG_COUNT
    {
        return ERROR_INVALID_DATA;
    }

    let mut tpl_bytes = vec![0u8; BinXmlTemplateSize as usize];
    if memory::read_guest_io_bytes(BinXmlTemplate, &mut tpl_bytes).is_err() {
        return ERROR_NOACCESS;
    }

    let mut decoded_vals = Vec::with_capacity(ValueCount as usize);
    if ValueCount > 0 {
        let Some(var_bytes_len) =
            (ValueCount as usize).checked_mul(std::mem::size_of::<EVT_VARIANT>())
        else {
            return ERROR_INVALID_PARAMETER;
        };
        let mut raw_vars = vec![0u8; var_bytes_len];
        if memory::read_guest_io_bytes(Values.cast(), &mut raw_vars).is_err() {
            return ERROR_NOACCESS;
        }
        for chunk in raw_vars.chunks_exact(16) {
            let var = EVT_VARIANT {
                val: u64::from_le_bytes(chunk[0..8].try_into().unwrap()),
                Count: u32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                Type: u32::from_le_bytes(chunk[12..16].try_into().unwrap()),
            };
            match decode_evt_variant(var) {
                Ok(rv) => decoded_vals.push(rv),
                Err(e) => return e,
            }
        }
    }

    let rendered = match BinXmlReader::new(&tpl_bytes, true).render_fragment(&decoded_vals) {
        Ok(s) => s,
        Err(e) => return e,
    };

    let wide = to_wide_z(&rendered);
    let Ok(needed_bytes) = u32::try_from(wide.len().saturating_mul(2)) else {
        return ERROR_INVALID_DATA;
    };
    // Retail 0x18002e8d0..0x18002e8d4: *BufferUsed is written in BYTES (including NUL).
    if memory::write_guest_io_bytes(BufferUsed.cast(), &needed_bytes.to_le_bytes()).is_err() {
        return ERROR_NOACCESS;
    }
    // Retail 0x18002e895: BufferSize is in WCHARs (doubled to bytes).
    let cap_bytes = (BufferSize as usize).saturating_mul(2);
    if Buffer.is_null() || cap_bytes < needed_bytes as usize {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if !memory::guest_io_accessible(Buffer as usize, needed_bytes as usize, true) {
        return ERROR_NOACCESS;
    }
    let mut out_bytes = Vec::with_capacity(needed_bytes as usize);
    for u in wide {
        out_bytes.extend_from_slice(&u.to_le_bytes());
    }
    if memory::write_guest_io_bytes(Buffer.cast(), &out_bytes).is_err() {
        return ERROR_NOACCESS;
    }
    ERROR_SUCCESS
}

/// `wevtapi.dll!EvtIntCreateLocalLogfile` (retail ordinal `#22`, RVA `0x2e320`).
pub unsafe extern "win64" fn EvtIntCreateLocalLogfile(FilePath: LPCWSTR, Flags: u32) -> HANDLE {
    if FilePath.is_null() || Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let path = match read_guest_wide_z(FilePath, 32768) {
        Ok(s) => s,
        Err(e) => {
            set_last_error(e);
            return null_mut();
        }
    };
    let log = match open_or_create_evtx(&path) {
        Ok(l) => l,
        Err(e) => {
            set_last_error(e);
            return null_mut();
        }
    };
    let id = NEXT_EVT_HANDLE.fetch_add(4, Ordering::Relaxed);
    local_logfiles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, log);
    set_last_error(ERROR_SUCCESS);
    id as HANDLE
}

/// `wevtapi.dll!EvtIntWriteXmlEventToLocalLogfile` (retail ordinal `#28`, RVA `0x2ea90`).
pub unsafe extern "win64" fn EvtIntWriteXmlEventToLocalLogfile(
    LogfileHandle: HANDLE,
    EventXml: LPCWSTR,
    Flags: u32,
) -> u32 {
    if LogfileHandle.is_null() || EventXml.is_null() || Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ERROR_INVALID_PARAMETER;
    }
    let xml = match read_guest_wide_z(EventXml, MAX_XML_CHARS) {
        Ok(s) => s,
        Err(e) => {
            set_last_error(e);
            return e;
        }
    };
    if xml.is_empty() {
        set_last_error(ERROR_INVALID_DATA);
        return ERROR_INVALID_DATA;
    }

    // Validate handle before encoding to match retail check order (0x18002eaf0).
    let mut map = local_logfiles().lock().unwrap_or_else(|e| e.into_inner());
    let Some(log) = map.get_mut(&(LogfileHandle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return ERROR_INVALID_HANDLE;
    };

    let binxml = match encode_xml_to_binxml(&xml, false, None) {
        Ok(b) => b,
        Err(e) => {
            set_last_error(e);
            return e;
        }
    };
    match append_binxml_record(log, &binxml) {
        Ok(()) => {
            set_last_error(ERROR_SUCCESS);
            ERROR_SUCCESS
        }
        Err(e) => {
            set_last_error(e);
            e
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::wevtapi::{
        evt_state, ChannelConfig, EvtClose, EvtGetLogInfo, EvtNext, EvtOpenLog, EvtOpenSession,
        EvtQuery, EvtRecord, EVT_LOG_NUMBER_OF_LOG_RECORDS, EVT_QUERY_CHANNEL_PATH, EVT_RPC_LOGIN,
    };
    use crate::path::tests::scoped_mount_for_test;
    use crate::types::err::{ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND};
    use crate::types::TRUE;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "wevtapi-retail51-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn odd_wide_bytes(s: &str) -> Vec<u8> {
        let mut raw = vec![0x5Au8];
        for u in to_wide_z(s) {
            raw.extend_from_slice(&u.to_le_bytes());
        }
        raw
    }

    fn decode_wide_le(bytes: &[u8]) -> String {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        String::from_utf16(&units[..end]).unwrap()
    }

    #[test]
    fn sha256_and_crc32_match_standard_vectors() {
        let mut h = Sha256::new();
        h.update(b"abc");
        let digest = h.finalize();
        assert_eq!(
            digest,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]
        );
        assert_eq!(ieee_crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn binxml_custom_xml_and_render_template_roundtrip_unaligned() {
        unsafe {
            let xml =
                "<EventData><Data Name='User' Tag='%1'>Val=%2 100%%</Data><Empty/></EventData>";
            let xml_units: Vec<u16> = xml.encode_utf16().collect();
            let xml_len = xml_units.len() as u32;
            let mut xml_raw = vec![0xA5u8];
            for u in &xml_units {
                xml_raw.extend_from_slice(&u.to_le_bytes());
            }
            xml_raw.extend_from_slice(&0u16.to_le_bytes());
            let odd_xml_ptr = xml_raw.as_ptr().add(1) as LPCWSTR;

            let types = [EVT_VAR_TYPE_STRING, EVT_VAR_TYPE_UINT32];
            let mut types_raw = vec![0x33u8];
            for t in types {
                types_raw.extend_from_slice(&t.to_le_bytes());
            }
            let odd_types_ptr = types_raw.as_ptr().add(1) as *const u32;

            // Size probe into odd-aligned BufferUsed; does not touch LastError.
            set_last_error(ERROR_INVALID_DATA);
            let mut used_raw = [0xCCu8; 6];
            let odd_used = used_raw.as_mut_ptr().add(1) as *mut u32;
            assert_eq!(
                EvtIntCreateBinXMLFromCustomXML(
                    xml_len,
                    odd_xml_ptr,
                    types.len() as u32,
                    odd_types_ptr,
                    0,
                    null_mut(),
                    odd_used,
                    null_mut(),
                ),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert_eq!(used_raw[0], 0xCC);
            assert_eq!(used_raw[5], 0xCC);
            let needed = u32::from_le_bytes(used_raw[1..5].try_into().unwrap());
            assert!(needed > 16);

            // Odd-aligned output buffer and GUID with guard bytes.
            let mut bin_raw = vec![0x77u8; needed as usize + 2];
            let mut guid_raw = [0x99u8; 18];
            assert_eq!(
                EvtIntCreateBinXMLFromCustomXML(
                    xml_len,
                    odd_xml_ptr,
                    types.len() as u32,
                    odd_types_ptr,
                    needed,
                    bin_raw.as_mut_ptr().add(1).cast(),
                    odd_used,
                    guid_raw.as_mut_ptr().add(1),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(bin_raw[0], 0x77);
            assert_eq!(bin_raw[needed as usize + 1], 0x77);
            assert_eq!(guid_raw[0], 0x99);
            assert_eq!(guid_raw[17], 0x99);
            let binxml = &bin_raw[1..1 + needed as usize];
            assert_eq!(&binxml[0..4], &[0x0f, 0x01, 0x01, 0x00]);
            assert_eq!(*binxml.last().unwrap(), 0x00);

            // Independently verify SHA-256 TemplateId ("MS-WEVT\0" || xml_bytes || types_bytes).
            let mut expected_hash = Sha256::new();
            expected_hash.update(b"MS-WEVT\0");
            expected_hash.update(&xml_raw[1..1 + xml_units.len() * 2]);
            expected_hash.update(&types_raw[1..1 + types.len() * 4]);
            let d = expected_hash.finalize();
            let mut expected_guid = [0u8; 16];
            expected_guid.copy_from_slice(&d[..16]);
            expected_guid[7] = (expected_guid[7] & 0x0F) | 0x50;
            assert_eq!(&guid_raw[1..17], &expected_guid);

            // Render back using odd-aligned EVT_VARIANT array and odd-aligned output buffer.
            let user_raw = odd_wide_bytes("O'Brien <ops>");
            let user_ptr = user_raw.as_ptr().add(1) as u64;
            let vars = [
                EVT_VARIANT {
                    val: user_ptr,
                    Count: 0,
                    Type: EVT_VAR_TYPE_STRING,
                },
                EVT_VARIANT {
                    val: 4242,
                    Count: 0,
                    Type: EVT_VAR_TYPE_UINT32,
                },
            ];
            let mut vars_raw = vec![0x22u8; std::mem::size_of_val(&vars) + 2];
            for (i, v) in vars.iter().enumerate() {
                let off = 1 + i * 16;
                vars_raw[off..off + 8].copy_from_slice(&v.val.to_le_bytes());
                vars_raw[off + 8..off + 12].copy_from_slice(&v.Count.to_le_bytes());
                vars_raw[off + 12..off + 16].copy_from_slice(&v.Type.to_le_bytes());
            }
            let odd_vars = vars_raw.as_ptr().add(1) as *const EVT_VARIANT;

            // Size probe: BufferUsed is in BYTES (including UTF-16 NUL), BufferSize is in WCHARs.
            let mut rused_raw = [0xEEu8; 6];
            let odd_rused = rused_raw.as_mut_ptr().add(1) as *mut u32;
            assert_eq!(
                EvtIntRenderResourceEventTemplate(
                    binxml.as_ptr(),
                    binxml.len() as u32,
                    odd_vars,
                    2,
                    0,
                    0,
                    null_mut(),
                    odd_rused,
                ),
                ERROR_INSUFFICIENT_BUFFER
            );
            let rbytes = u32::from_le_bytes(rused_raw[1..5].try_into().unwrap()) as usize;
            assert_eq!(rbytes % 2, 0);
            let rwchars = (rbytes / 2) as u32;

            // One WCHAR short must fail without modifying guard bytes.
            let mut short_out = vec![0x44u8; rbytes + 2];
            assert_eq!(
                EvtIntRenderResourceEventTemplate(
                    binxml.as_ptr(),
                    binxml.len() as u32,
                    odd_vars,
                    2,
                    0,
                    rwchars - 1,
                    short_out.as_mut_ptr().add(1).cast(),
                    odd_rused,
                ),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert!(short_out.iter().all(|&b| b == 0x44));

            // Exact WCHAR capacity succeeds and matches expected XML.
            let mut out_raw = vec![0x88u8; rbytes + 2];
            assert_eq!(
                EvtIntRenderResourceEventTemplate(
                    binxml.as_ptr(),
                    binxml.len() as u32,
                    odd_vars,
                    2,
                    0,
                    rwchars,
                    out_raw.as_mut_ptr().add(1).cast(),
                    odd_rused,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(out_raw[0], 0x88);
            assert_eq!(out_raw[rbytes + 1], 0x88);
            let rendered = decode_wide_le(&out_raw[1..1 + rbytes]);
            assert_eq!(
                rendered,
                "<EventData><Data Name='User' Tag='O&apos;Brien &lt;ops>'>Val=4242 100%</Data><Empty/></EventData>"
            );

            // Negative checks: array type in attribute -> ERROR_NOT_SUPPORTED, invalid flags -> ERROR_INVALID_PARAMETER.
            let arr_types = [
                EVT_VAR_TYPE_STRING | EVT_VARIANT_TYPE_ARRAY,
                EVT_VAR_TYPE_UINT32,
            ];
            let mut u = 0u32;
            let mut g = [0u8; 16];
            assert_eq!(
                EvtIntCreateBinXMLFromCustomXML(
                    xml_len,
                    odd_xml_ptr,
                    2,
                    arr_types.as_ptr(),
                    4096,
                    [0u8; 4096].as_mut_ptr().cast(),
                    &mut u,
                    g.as_mut_ptr(),
                ),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                EvtIntRenderResourceEventTemplate(
                    binxml.as_ptr(),
                    binxml.len() as u32,
                    odd_vars,
                    2,
                    1,
                    rwchars,
                    out_raw.as_mut_ptr().cast(),
                    &mut u,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                EvtIntRenderResourceEventTemplate(
                    b"\x0f\x01\x01\x00\xff".as_ptr(),
                    5,
                    null(),
                    0,
                    0,
                    64,
                    out_raw.as_mut_ptr().cast(),
                    &mut u,
                ),
                ERROR_INVALID_DATA
            );

            // Compound attribute substitution (`pre-%1-post`) round-trip.
            let comp_xml = "<Item Key='pre-%1-post'>%2</Item>";
            let comp_units: Vec<u16> = comp_xml.encode_utf16().collect();
            let comp_types = [EVT_VAR_TYPE_STRING, EVT_VAR_TYPE_HEX_INT32];
            let mut comp_bin = [0u8; 512];
            let mut comp_used = 0u32;
            let mut comp_guid = [0u8; 16];
            assert_eq!(
                EvtIntCreateBinXMLFromCustomXML(
                    comp_units.len() as u32,
                    comp_units.as_ptr(),
                    2,
                    comp_types.as_ptr(),
                    comp_bin.len() as u32,
                    comp_bin.as_mut_ptr().cast(),
                    &mut comp_used,
                    comp_guid.as_mut_ptr(),
                ),
                ERROR_SUCCESS
            );
            let k_w = to_wide_z("A&B");
            let comp_vars = [
                EVT_VARIANT {
                    val: k_w.as_ptr() as u64,
                    Count: 0,
                    Type: EVT_VAR_TYPE_STRING,
                },
                EVT_VARIANT {
                    val: 0x2a,
                    Count: 0,
                    Type: EVT_VAR_TYPE_HEX_INT32,
                },
            ];
            let mut comp_out = [0u16; 256];
            let mut comp_rbytes = 0u32;
            assert_eq!(
                EvtIntRenderResourceEventTemplate(
                    comp_bin.as_ptr(),
                    comp_used,
                    comp_vars.as_ptr(),
                    2,
                    0,
                    comp_out.len() as u32,
                    comp_out.as_mut_ptr(),
                    &mut comp_rbytes,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                String::from_utf16_lossy(&comp_out[..(comp_rbytes as usize / 2) - 1]),
                "<Item Key='pre-A&amp;B-post'>0x2a</Item>"
            );
        }
    }

    #[test]
    fn local_logfile_create_write_reopen_and_corrupt_rejection() {
        unsafe {
            let tmp = TempDir::new("evtx");
            let _mount = scoped_mount_for_test("Q:\\Wevt51", &tmp.0);

            // Negative validation checks.
            assert!(EvtIntCreateLocalLogfile(null(), 0).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            let ok_path_raw = odd_wide_bytes("Q:\\Wevt51\\local.evtx");
            let ok_path_ptr = ok_path_raw.as_ptr().add(1) as LPCWSTR;
            assert!(EvtIntCreateLocalLogfile(ok_path_ptr, 1).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let unix_path = to_wide_z("/tmp/should_reject.evtx");
            assert!(EvtIntCreateLocalLogfile(unix_path.as_ptr(), 0).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let missing_dir = to_wide_z("Q:\\Wevt51\\no_such_dir\\a.evtx");
            assert!(EvtIntCreateLocalLogfile(missing_dir.as_ptr(), 0).is_null());
            assert_eq!(last_error(), ERROR_PATH_NOT_FOUND);

            // Create new guest EVTX logfile.
            let h = EvtIntCreateLocalLogfile(ok_path_ptr, 0);
            assert!(!h.is_null());
            assert_eq!(last_error(), ERROR_SUCCESS);

            // Verify initial 0x11000-byte EVTX file on isolated guest mount.
            let host_file = tmp.0.join("local.evtx");
            let bytes0 = std::fs::read(&host_file).unwrap();
            assert_eq!(bytes0.len(), EVTX_INITIAL_FILE_SIZE as usize);
            assert_eq!(&bytes0[0..8], EVTX_FILE_MAGIC);
            assert_eq!(
                &bytes0[EVTX_FILE_HEADER_SIZE..EVTX_FILE_HEADER_SIZE + 8],
                EVTX_CHUNK_MAGIC
            );
            assert_eq!(
                u32::from_le_bytes(bytes0[124..128].try_into().unwrap()),
                ieee_crc32(&bytes0[0..120])
            );

            // Write two XML events (odd-aligned XML pointer).
            let ev1_raw = odd_wide_bytes(
                "<Event><System><EventID>101</EventID></System><EventData><Data>alpha</Data></EventData></Event>",
            );
            let ev2_raw = odd_wide_bytes(
                "<Event><System><EventID>102</EventID></System><EventData><Data>beta &amp; gamma</Data></EventData></Event>",
            );
            assert_eq!(
                EvtIntWriteXmlEventToLocalLogfile(h, ev1_raw.as_ptr().add(1) as LPCWSTR, 0),
                ERROR_SUCCESS
            );
            assert_eq!(last_error(), ERROR_SUCCESS);
            assert_eq!(
                EvtIntWriteXmlEventToLocalLogfile(h, ev2_raw.as_ptr().add(1) as LPCWSTR, 0),
                ERROR_SUCCESS
            );

            // Malformed XML and bad flags fail cleanly without corrupting the file.
            let bad_xml = to_wide_z("<Event><Broken></Event>");
            assert_eq!(
                EvtIntWriteXmlEventToLocalLogfile(h, bad_xml.as_ptr(), 0),
                ERROR_INVALID_DATA
            );
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert_eq!(
                EvtIntWriteXmlEventToLocalLogfile(h, ev1_raw.as_ptr().add(1) as LPCWSTR, 1),
                ERROR_INVALID_PARAMETER
            );

            // Wrong EVT handle class (Session) fails with ERROR_INVALID_HANDLE.
            let sess = EvtOpenSession(EVT_RPC_LOGIN, null_mut(), 0, 0);
            assert!(!sess.is_null());
            assert_eq!(
                EvtIntWriteXmlEventToLocalLogfile(sess, ev1_raw.as_ptr().add(1) as LPCWSTR, 0),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(EvtClose(sess), TRUE);

            // Close via EvtClose (wired to close_local_logfile) and verify post-close rejection.
            assert_eq!(EvtClose(h), TRUE);
            assert_eq!(EvtClose(h), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                EvtIntWriteXmlEventToLocalLogfile(h, ev1_raw.as_ptr().add(1) as LPCWSTR, 0),
                ERROR_INVALID_HANDLE
            );

            // Verify on-disk EVTX structure, record IDs 1 and 2, and CRC32 checksums.
            let bytes = std::fs::read(&host_file).unwrap();
            assert_eq!(u64::from_le_bytes(bytes[24..32].try_into().unwrap()), 3); // NextRecordId
            let chunk = &bytes[EVTX_FILE_HEADER_SIZE..EVTX_FILE_HEADER_SIZE + EVTX_CHUNK_SIZE];
            assert_eq!(u64::from_le_bytes(chunk[8..16].try_into().unwrap()), 1); // FirstEventRecordNumber
            assert_eq!(u64::from_le_bytes(chunk[16..24].try_into().unwrap()), 2); // LastEventRecordNumber
            let free_off = u32::from_le_bytes(chunk[48..52].try_into().unwrap()) as usize;
            assert!(free_off > EVTX_CHUNK_HEADER_DATA_OFFSET + 64);
            assert_eq!(
                u32::from_le_bytes(chunk[52..56].try_into().unwrap()),
                ieee_crc32(&chunk[EVTX_CHUNK_HEADER_DATA_OFFSET..free_off])
            );
            assert_eq!(
                u32::from_le_bytes(chunk[124..128].try_into().unwrap()),
                evtx_chunk_header_crc32(chunk)
            );
            assert_eq!(&chunk[512..516], &EVTX_RECORD_MAGIC);
            let r1_sz = u32::from_le_bytes(chunk[516..520].try_into().unwrap()) as usize;
            assert_eq!(u64::from_le_bytes(chunk[520..528].try_into().unwrap()), 1);
            assert_eq!(
                u32::from_le_bytes(chunk[512 + r1_sz - 4..512 + r1_sz].try_into().unwrap())
                    as usize,
                r1_sz
            );
            let r2_off = 512 + r1_sz;
            assert_eq!(&chunk[r2_off..r2_off + 4], &EVTX_RECORD_MAGIC);
            assert_eq!(
                u64::from_le_bytes(chunk[r2_off + 8..r2_off + 16].try_into().unwrap()),
                2
            );

            // Reopen existing EVTX and append record #3.
            let h2 = EvtIntCreateLocalLogfile(ok_path_ptr, 0);
            assert!(!h2.is_null());
            assert_eq!(
                EvtIntWriteXmlEventToLocalLogfile(h2, ev1_raw.as_ptr().add(1) as LPCWSTR, 0),
                ERROR_SUCCESS
            );
            assert_eq!(EvtClose(h2), TRUE);
            let bytes2 = std::fs::read(&host_file).unwrap();
            assert_eq!(u64::from_le_bytes(bytes2[24..32].try_into().unwrap()), 4);

            // Truncated/corrupt existing file fails with ERROR_EVENTLOG_FILE_CORRUPT (1500).
            std::fs::write(tmp.0.join("corrupt.evtx"), b"not an evtx file").unwrap();
            let corrupt_path = to_wide_z("Q:\\Wevt51\\corrupt.evtx");
            assert!(EvtIntCreateLocalLogfile(corrupt_path.as_ptr(), 0).is_null());
            assert_eq!(last_error(), ERROR_EVENTLOG_FILE_CORRUPT);
        }
    }

    #[test]
    fn sysprep_cleanup_clears_four_core_channels_and_preserves_others() {
        unsafe {
            let custom_ch = "Wevt51CustomPreservedChannel";
            let saved = {
                let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
                let saved = (st.channels.clone(), st.events.clone());
                for ch in ["System", "Application", "Security", "Setup", custom_ch] {
                    let key = ch.to_ascii_lowercase();
                    st.channels
                        .entry(key.clone())
                        .or_insert_with(|| ChannelConfig::default_for(ch, false, 0));
                    st.events.entry(key).or_default().push(EvtRecord::new(
                        ch,
                        "Retail51Prov",
                        9001,
                        4,
                        "sysprep test",
                    ));
                }
                saved
            };

            assert_eq!(EvtIntSysprepCleanup(), ERROR_SUCCESS);
            assert_eq!(last_error(), ERROR_SUCCESS);

            // All four core channels must now have 0 records.
            for ch in ["System", "Application", "Security", "Setup"] {
                let ch_w = to_wide_z(ch);
                let log_h = EvtOpenLog(null_mut(), ch_w.as_ptr(), 1);
                assert!(!log_h.is_null());
                let mut v = EVT_VARIANT {
                    val: 99,
                    Count: 0,
                    Type: 0,
                };
                let mut used = 0u32;
                assert_eq!(
                    EvtGetLogInfo(log_h, EVT_LOG_NUMBER_OF_LOG_RECORDS, 16, &mut v, &mut used),
                    TRUE
                );
                assert_eq!(v.val, 0);
                assert_eq!(EvtClose(log_h), TRUE);

                let q = EvtQuery(null_mut(), ch_w.as_ptr(), null(), EVT_QUERY_CHANNEL_PATH);
                assert!(!q.is_null());
                let mut ev = null_mut();
                let mut ret = 0u32;
                assert_eq!(EvtNext(q, 1, &mut ev, 0, 0, &mut ret), FALSE);
                assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
                assert_eq!(EvtClose(q), TRUE);
            }

            // Custom channel must remain intact.
            let custom_w = to_wide_z(custom_ch);
            let q = EvtQuery(
                null_mut(),
                custom_w.as_ptr(),
                null(),
                EVT_QUERY_CHANNEL_PATH,
            );
            assert!(!q.is_null());
            let mut ev = null_mut();
            let mut ret = 0u32;
            assert_eq!(EvtNext(q, 1, &mut ev, 0, 0, &mut ret), TRUE);
            assert_eq!(ret, 1);
            assert_eq!(EvtClose(ev), TRUE);
            assert_eq!(EvtClose(q), TRUE);
            let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
            (st.channels, st.events) = saved;
        }
    }
}
