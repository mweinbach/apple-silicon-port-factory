//! Guest-local `tbs.dll` retail exports verified against Microsoft Windows x64
//! `tbs.dll` 10.0.26100.712:
//! - `Tbsi_ShaHash` (ordinal #16, RVA `0xb840`): SHA-1 / SHA-256 / SHA-384
//!   plain hashing and HMAC via the existing guest `bcrypt.dll` CNG provider.
//! - `Tbsi_FilterLog` (ordinal #8, RVA `0xb550`): TCG PC Client event log
//!   parser and 24-bit PCR mask filter (TPM 1.2 SHA-1 and TPM 2.0 Crypto-Agile
//!   `Spec ID Event02`/`Spec ID Event03`).
//! - `Tbsi_Create_Attestation_From_Log` (ordinal #1, RVA `0xac40`): extracts a
//!   SIPA `0xC0010004` trust-point quote/signature from a guest TCG log,
//!   filters the log with PCR mask `0xF77F`, replays PCRs 0..23 using BCrypt,
//!   and serializes `PCP_PLATFORM_ATTESTATION_BLOB` / `BLOB2`.
//!
//! Hardware/driver/identity exports (`GetDeviceIDWithTimeout`,
//! `Tbsip_Submit_Command_NonBlocking`, `Tbsip_TestInterruptInformation`,
//! `Tbsip_TestMorBit`) depend on a TPM device/driver or AIK provisioning
//! service and remain withheld as stubs.

use crate::kernel32::guest::{wide, writable};
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::misc::bcrypt::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
    BCryptGetProperty, BCryptHashData, BCryptOpenAlgorithmProvider,
};
use crate::types::NTSTATUS;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001u32 as i32;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as i32;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023u32 as i32;

// HRESULT_FROM_WIN32(ERROR_INVALID_DATA / ERROR_NOT_SUPPORTED / ERROR_INVALID_PARAMETER)
// mapped to NTSTATUS with facility 0xC007_0000 by retail tbs.dll (`0xb5e5..0xb602`).
const STATUS_WIN32_INVALID_DATA: NTSTATUS = 0xC007_000Du32 as i32;
const STATUS_WIN32_NOT_SUPPORTED: NTSTATUS = 0xC007_0032u32 as i32;
const STATUS_WIN32_INVALID_PARAMETER: NTSTATUS = 0xC007_0057u32 as i32;

const BCRYPT_ALG_HANDLE_HMAC_FLAG: u32 = 0x0000_0008;

const EV_NO_ACTION: u32 = 0x0000_0003;
const EV_EFI_HCRTM_EVENT: u32 = 0x8000_0010;
const PCR_NO_ACTION_SIPA: u32 = 0xFFFF_FFFF;

const SIPA_EVENT_TRUSTPOINT_AGGREGATION: u32 = 0xC001_0004;
const SIPA_TAG_QUOTE: u32 = 0x8008_0001;
const SIPA_TAG_SIGNATURE: u32 = 0x8008_0002;
const SIPA_TAG_KEY_NAME: u32 = 0x8008_0003;
const SIPA_TAG_KEY_HASH: u32 = 0x8008_0004;

const MAX_KEY_NAME_BYTES: usize = 0x206;
const MAX_KEY_NAME_UNITS: usize = 260;
const KEY_HASH_LEN: usize = 20;

const PCR_COUNT: usize = 24;
const PCR_MASK_ATTESTATION: u32 = 0x0000_F77F;

const PCP_PLATFORM_ATTESTATION_MAGIC: u32 = 0x5344_4150; // "PADS"
const BLOB_HEADER_SIZE_V1: u32 = 0x1C;
const BLOB_HEADER_SIZE_V2: u32 = 0x20;

const TPM12_QUOTE_PREFIX: [u8; 6] = [0x00, 0x36, b'Q', b'U', b'T', b'2'];
const TPM20_QUOTE_PREFIX: [u8; 6] = [0xFF, b'T', b'C', b'G', 0x80, 0x18];

const SPEC_ID_EVENT_03: &[u8; 16] = b"Spec ID Event03\0";
const SPEC_ID_EVENT_02: &[u8; 16] = b"Spec ID Event02\0";
const STARTUP_LOCALITY_SIG: &[u8; 16] = b"StartupLocality\0";

const TPM_ALG_SHA1: u16 = 0x0004;
const TPM_ALG_SHA256: u16 = 0x000B;
const TPM_ALG_SHA384: u16 = 0x000C;
const TPM_ALG_SHA512: u16 = 0x000D;
const TPM_ALG_SM3_256: u16 = 0x0012;
const TPM_ALG_SHA3_256: u16 = 0x0027;
const TPM_ALG_SHA3_384: u16 = 0x0028;
const TPM_ALG_SHA3_512: u16 = 0x0029;

const SHA1_W: &[u16] = &[b'S' as u16, b'H' as u16, b'A' as u16, b'1' as u16, 0];
const SHA256_W: &[u16] = &[
    b'S' as u16,
    b'H' as u16,
    b'A' as u16,
    b'2' as u16,
    b'5' as u16,
    b'6' as u16,
    0,
];
const SHA384_W: &[u16] = &[
    b'S' as u16,
    b'H' as u16,
    b'A' as u16,
    b'3' as u16,
    b'8' as u16,
    b'4' as u16,
    0,
];
const MS_PRIMITIVE_PROVIDER_W: &[u16] = &[
    b'M' as u16,
    b'i' as u16,
    b'c' as u16,
    b'r' as u16,
    b'o' as u16,
    b's' as u16,
    b'o' as u16,
    b'f' as u16,
    b't' as u16,
    b' ' as u16,
    b'P' as u16,
    b'r' as u16,
    b'i' as u16,
    b'm' as u16,
    b'i' as u16,
    b't' as u16,
    b'i' as u16,
    b'v' as u16,
    b'e' as u16,
    b' ' as u16,
    b'P' as u16,
    b'r' as u16,
    b'o' as u16,
    b'v' as u16,
    b'i' as u16,
    b'd' as u16,
    b'e' as u16,
    b'r' as u16,
    0,
];
const HASH_DIGEST_LENGTH_W: &[u16] = &[
    b'H' as u16,
    b'a' as u16,
    b's' as u16,
    b'h' as u16,
    b'D' as u16,
    b'i' as u16,
    b'g' as u16,
    b'e' as u16,
    b's' as u16,
    b't' as u16,
    b'L' as u16,
    b'e' as u16,
    b'n' as u16,
    b'g' as u16,
    b't' as u16,
    b'h' as u16,
    0,
];

struct AlgGuard(*mut c_void);
impl Drop for AlgGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}

struct HashGuard(*mut c_void);
impl Drop for HashGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = BCryptDestroyHash(self.0);
            }
        }
    }
}

unsafe fn read_guest_bytes(src: *const u8, len: usize) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    if len > 64 << 20 || src.is_null() || !guest_io_accessible(src as usize, len, false) {
        return None;
    }
    let mut buf = vec![0u8; len];
    read_guest_io_bytes(src, &mut buf).ok()?;
    Some(buf)
}

unsafe fn write_guest_bytes(dst: *mut u8, data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }
    if dst.is_null() || !writable(dst, data.len()) {
        return false;
    }
    write_guest_io_bytes(dst, data).is_ok()
}

unsafe fn write_guest_u32(dst: *mut u32, value: u32) -> bool {
    write_guest_bytes(dst.cast::<u8>(), &value.to_le_bytes())
}

unsafe fn write_guest_ptr(dst: *mut *const u16, value: *const u16) -> bool {
    write_guest_bytes(dst.cast::<u8>(), &(value as usize).to_le_bytes())
}

fn rd_u16_le(slice: &[u8], off: usize) -> Option<u16> {
    let bytes: [u8; 2] = slice.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn rd_u32_le(slice: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = slice.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn supported_alg_wide(units: &[u16]) -> Option<&'static [u16]> {
    if units == &SHA1_W[..SHA1_W.len() - 1] {
        Some(SHA1_W)
    } else if units == &SHA256_W[..SHA256_W.len() - 1] {
        Some(SHA256_W)
    } else if units == &SHA384_W[..SHA384_W.len() - 1] {
        Some(SHA384_W)
    } else {
        None
    }
}

/// Computes a SHA-1/256/384 digest or HMAC using the guest `bcrypt.dll` CNG provider.
unsafe fn bcrypt_sha_hash(
    alg_w: &[u16],
    secret: Option<&[u8]>,
    input: &[u8],
    out_buf: Option<(&mut [u8], u32)>,
) -> Result<u32, NTSTATUS> {
    let flags = if secret.is_some_and(|s| !s.is_empty()) {
        BCRYPT_ALG_HANDLE_HMAC_FLAG
    } else {
        0
    };
    let mut h_alg: *mut c_void = null_mut();
    let st = BCryptOpenAlgorithmProvider(
        &mut h_alg,
        alg_w.as_ptr(),
        MS_PRIMITIVE_PROVIDER_W.as_ptr(),
        flags,
    );
    if st < 0 {
        return Err(st);
    }
    let _alg_guard = AlgGuard(h_alg);

    let mut digest_len_bytes = [0u8; 4];
    let mut prop_len = 0u32;
    let st = BCryptGetProperty(
        h_alg,
        HASH_DIGEST_LENGTH_W.as_ptr(),
        digest_len_bytes.as_mut_ptr(),
        4,
        &mut prop_len,
        0,
    );
    if st < 0 {
        return Err(st);
    }
    let digest_len = u32::from_le_bytes(digest_len_bytes);

    let Some((dst, requested_out_len)) = out_buf else {
        return Ok(digest_len);
    };
    if requested_out_len < digest_len {
        return Err(STATUS_BUFFER_TOO_SMALL);
    }

    let mut h_hash: *mut c_void = null_mut();
    let (sec_ptr, sec_len) = match secret {
        Some(s) if !s.is_empty() => (s.as_ptr() as *mut u8, s.len() as u32),
        _ => (null_mut(), 0),
    };
    let st = BCryptCreateHash(h_alg, &mut h_hash, null_mut(), 0, sec_ptr, sec_len, 0);
    if st < 0 {
        return Err(st);
    }
    let _hash_guard = HashGuard(h_hash);

    let in_ptr = if input.is_empty() {
        null_mut()
    } else {
        input.as_ptr() as *mut u8
    };
    let st = BCryptHashData(h_hash, in_ptr, input.len() as u32, 0);
    if st < 0 {
        return Err(st);
    }

    // Retail `tbs.dll` passes `cbOutput` directly to `BCryptFinishHash`, which
    // requires an exact match with `HashDigestLength` (`STATUS_INVALID_PARAMETER`
    // if larger). Check before staging into `dst` so oversized callers cannot
    // overflow the local digest buffer.
    if requested_out_len != digest_len || dst.len() < digest_len as usize {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let st = BCryptFinishHash(h_hash, dst.as_mut_ptr(), digest_len, 0);
    if st < 0 {
        return Err(st);
    }
    Ok(digest_len)
}

/// Retail `tbs.dll` `#16` (`Tbsi_ShaHash`, RVA `0xb840`).
///
/// Computes SHA-1, SHA-256, or SHA-384 (plain hash or HMAC when `secret` is
/// non-null and `secret_len != 0`) via the guest `bcrypt.dll` primitive provider.
pub unsafe extern "win64" fn Tbsi_ShaHash(
    alg_id: *const u16,
    secret: *const u8,
    secret_len: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
    result_len: *mut u32,
) -> NTSTATUS {
    let Ok(alg_units) = wide(alg_id, 16) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(alg_w) = supported_alg_wide(&alg_units) else {
        return STATUS_INVALID_PARAMETER;
    };
    if result_len.is_null() || !writable(result_len, size_of::<u32>()) {
        return STATUS_INVALID_PARAMETER;
    }

    let secret_bytes = if !secret.is_null() && secret_len != 0 {
        let Some(bytes) = read_guest_bytes(secret, secret_len as usize) else {
            return STATUS_INVALID_PARAMETER;
        };
        Some(bytes)
    } else {
        None
    };

    // Size query path (`output == NULL || output_len == 0`).
    if output.is_null() || output_len == 0 {
        return match bcrypt_sha_hash(alg_w, secret_bytes.as_deref(), &[], None) {
            Ok(digest_len) => {
                if !write_guest_u32(result_len, digest_len) {
                    return STATUS_INVALID_PARAMETER;
                }
                STATUS_SUCCESS
            }
            Err(st) => st,
        };
    }

    // Query digest length first so buffer-too-small matches retail ordering.
    let digest_len = match bcrypt_sha_hash(alg_w, secret_bytes.as_deref(), &[], None) {
        Ok(len) => len,
        Err(st) => return st,
    };
    if output_len < digest_len {
        if !write_guest_u32(result_len, digest_len) {
            return STATUS_INVALID_PARAMETER;
        }
        return STATUS_BUFFER_TOO_SMALL;
    }

    if output_len != digest_len || !writable(output, output_len as usize) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(input_bytes) = read_guest_bytes(input, input_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };

    let mut digest_buf = [0u8; 48];
    match bcrypt_sha_hash(
        alg_w,
        secret_bytes.as_deref(),
        &input_bytes,
        Some((&mut digest_buf[..digest_len as usize], output_len)),
    ) {
        Ok(written) => {
            if !write_guest_bytes(output, &digest_buf[..written as usize])
                || !write_guest_u32(result_len, written)
            {
                return STATUS_INVALID_PARAMETER;
            }
            STATUS_SUCCESS
        }
        Err(st) => st,
    }
}

// ---------------------------------------------------------------------------
// TCG PC Client WBCL event log parser (matches retail WbclApi* helpers)
// ---------------------------------------------------------------------------

struct WbclEvent<'a> {
    raw: &'a [u8],
    pcr_index: u32,
    event_type: u32,
    digest: Option<&'a [u8]>,
    event_data: &'a [u8],
    event_data_offset: usize,
}

struct ParsedWbclLog<'a> {
    log_format: u16, // 1 = TPM 1.2 SHA-1, 2 = TPM 2.0 Crypto-Agile
    hash_alg: u16,
    digest_size: u16,
    events: Vec<WbclEvent<'a>>,
}

fn alg_support_bit(alg_id: u16) -> u32 {
    match alg_id {
        TPM_ALG_SHA1 => 0x01,
        TPM_ALG_SHA256 => 0x02,
        TPM_ALG_SHA384 => 0x04,
        TPM_ALG_SHA512 => 0x08,
        TPM_ALG_SM3_256 => 0x10,
        TPM_ALG_SHA3_256 => 0x20,
        TPM_ALG_SHA3_384 => 0x40,
        TPM_ALG_SHA3_512 => 0x80,
        _ => 0,
    }
}

fn lookup_digest_size(table: &[(u16, u16)], alg_id: u16) -> usize {
    for &(id, sz) in table {
        if id == alg_id {
            return sz as usize;
        }
    }
    20 // Matches `0x18000bd12` fallback (`0x14`)
}

fn parse_sha1_event<'a>(log: &'a [u8], off: usize) -> Option<(WbclEvent<'a>, usize)> {
    if off.checked_add(32)? > log.len() {
        return None;
    }
    let pcr_index = rd_u32_le(log, off)?;
    let event_type = rd_u32_le(log, off + 4)?;
    let digest = &log[off + 8..off + 28];
    let event_size = rd_u32_le(log, off + 28)? as usize;
    let data_start = off + 32;
    let end = data_start.checked_add(event_size)?;
    if end > log.len() {
        return None;
    }
    Some((
        WbclEvent {
            raw: &log[off..end],
            pcr_index,
            event_type,
            digest: Some(digest),
            event_data: &log[data_start..end],
            event_data_offset: data_start,
        },
        end,
    ))
}

fn parse_agile_event<'a>(
    log: &'a [u8],
    off: usize,
    digest_table: &[(u16, u16)],
    selected_alg: u16,
    selected_digest_size: usize,
) -> Option<(WbclEvent<'a>, usize)> {
    // Retail `WbclApiMoveToNextElement` (`0x18000c052`) requires at least
    // `18 + digest_size` remaining bytes for each `TCG_PCR_EVENT2`.
    let min_len = 18usize.checked_add(selected_digest_size)?;
    if off.checked_add(min_len)? > log.len() {
        return None;
    }
    let pcr_index = rd_u32_le(log, off)?;
    let event_type = rd_u32_le(log, off + 4)?;
    let digest_count = rd_u32_le(log, off + 8)? as usize;
    if digest_count > 5 {
        return None;
    }
    let mut pos = off + 12;
    let mut selected_digest: Option<&'a [u8]> = None;
    for _ in 0..digest_count {
        let alg_id = rd_u16_le(log, pos)?;
        pos = pos.checked_add(2)?;
        let dlen = lookup_digest_size(digest_table, alg_id);
        let next_pos = pos.checked_add(dlen)?;
        if next_pos > log.len() {
            return None;
        }
        if selected_digest.is_none() && alg_id == selected_alg {
            selected_digest = Some(&log[pos..next_pos]);
        }
        pos = next_pos;
    }
    let event_size = rd_u32_le(log, pos)? as usize;
    let data_start = pos.checked_add(4)?;
    let end = data_start.checked_add(event_size)?;
    if end > log.len() {
        return None;
    }
    Some((
        WbclEvent {
            raw: &log[off..end],
            pcr_index,
            event_type,
            digest: selected_digest,
            event_data: &log[data_start..end],
            event_data_offset: data_start,
        },
        end,
    ))
}

fn parse_wbcl_log<'a>(log: &'a [u8]) -> Result<ParsedWbclLog<'a>, NTSTATUS> {
    if log.len() < 32 {
        return Err(STATUS_WIN32_INVALID_PARAMETER);
    }
    let (first, after_first) = parse_sha1_event(log, 0).ok_or(STATUS_WIN32_INVALID_DATA)?;

    // Check for TPM 2.0 Crypto-Agile Spec ID header (`Spec ID Event03` or `Spec ID Event02`).
    let is_spec_id = first.pcr_index == 0
        && first.event_type == EV_NO_ACTION
        && first.event_data.len() >= 33
        && (&first.event_data[..16] == SPEC_ID_EVENT_03
            || &first.event_data[..16] == SPEC_ID_EVENT_02);

    if !is_spec_id {
        let mut events = vec![first];
        let mut off = after_first;
        while off < log.len() {
            if events.len() >= 65536 {
                return Err(STATUS_WIN32_NOT_SUPPORTED);
            }
            let (ev, next) = parse_sha1_event(log, off).ok_or(STATUS_WIN32_INVALID_DATA)?;
            events.push(ev);
            off = next;
        }
        return Ok(ParsedWbclLog {
            log_format: 1,
            hash_alg: TPM_ALG_SHA1,
            digest_size: 20,
            events,
        });
    }

    let hdr = first.event_data;
    let spec_minor = hdr[0x14];
    let spec_major = hdr[0x15];
    if spec_major < 1 || (spec_major == 1 && spec_minor < 2) {
        return Err(STATUS_WIN32_NOT_SUPPORTED);
    }
    let num_algs = rd_u32_le(hdr, 0x18).ok_or(STATUS_WIN32_INVALID_DATA)? as usize;
    if num_algs > 5 {
        return Err(STATUS_WIN32_NOT_SUPPORTED);
    }
    let table_end = 0x1Cusize
        .checked_add(num_algs.checked_mul(4).ok_or(STATUS_WIN32_INVALID_DATA)?)
        .ok_or(STATUS_WIN32_INVALID_DATA)?;
    if hdr.len() < table_end {
        return Err(STATUS_WIN32_INVALID_DATA);
    }

    let mut digest_table = Vec::with_capacity(num_algs);
    let mut supported_mask = 0u32;
    for i in 0..num_algs {
        let base = 0x1C + i * 4;
        let alg_id = rd_u16_le(hdr, base).ok_or(STATUS_WIN32_INVALID_DATA)?;
        let dsize = rd_u16_le(hdr, base + 2).ok_or(STATUS_WIN32_INVALID_DATA)?;
        if dsize == 0 || digest_table.iter().any(|&(id, _)| id == alg_id) {
            return Err(STATUS_WIN32_INVALID_DATA);
        }
        supported_mask |= alg_support_bit(alg_id);
        digest_table.push((alg_id, dsize));
    }

    let (hash_alg, digest_size) = if (supported_mask & 0x02) != 0 {
        (TPM_ALG_SHA256, 32u16)
    } else if (supported_mask & 0x01) != 0 {
        (TPM_ALG_SHA1, 20u16)
    } else if (supported_mask & 0x04) != 0 {
        (TPM_ALG_SHA384, 48u16)
    } else if (supported_mask & 0x08) != 0 {
        (TPM_ALG_SHA512, 64u16)
    } else {
        return Err(STATUS_WIN32_NOT_SUPPORTED);
    };

    // Retail `WbclApiInitIterator` (`0x18000bfce`) advances past the Spec ID
    // header immediately and requires at least one valid `TCG_PCR_EVENT2`.
    let (first_agile, mut off) = parse_agile_event(
        log,
        after_first,
        &digest_table,
        hash_alg,
        digest_size as usize,
    )
    .ok_or(STATUS_WIN32_INVALID_DATA)?;
    let mut events = vec![first_agile];
    while off < log.len() {
        if events.len() >= 65536 {
            return Err(STATUS_WIN32_NOT_SUPPORTED);
        }
        let (ev, next) = parse_agile_event(log, off, &digest_table, hash_alg, digest_size as usize)
            .ok_or(STATUS_WIN32_INVALID_DATA)?;
        events.push(ev);
        off = next;
    }

    Ok(ParsedWbclLog {
        log_format: 2,
        hash_alg,
        digest_size,
        events,
    })
}

/// Retail `tbs.dll` `#8` (`Tbsi_FilterLog`, RVA `0xb550`).
///
/// Filters a TCG PC Client event log to events whose PCR index (`0..23`) has
/// its bit set in `pcr_mask`, writing concatenated raw events to `output_log`.
pub unsafe extern "win64" fn Tbsi_FilterLog(
    input_log: *const u8,
    input_log_len: u32,
    pcr_mask: u32,
    output_log: *mut u8,
    output_log_len: u32,
    result_len: *mut u32,
) -> NTSTATUS {
    if input_log.is_null()
        || input_log_len == 0
        || pcr_mask == 0
        || result_len.is_null()
        || !writable(result_len, size_of::<u32>())
    {
        return STATUS_INVALID_PARAMETER;
    }
    if !write_guest_u32(result_len, 0) {
        return STATUS_INVALID_PARAMETER;
    }

    let Some(log_bytes) = read_guest_bytes(input_log, input_log_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let parsed = match parse_wbcl_log(&log_bytes) {
        Ok(p) => p,
        Err(st) => return st,
    };

    let mut needed = 0u32;
    for ev in &parsed.events {
        if ev.pcr_index < PCR_COUNT as u32 && ((pcr_mask >> ev.pcr_index) & 1) != 0 {
            let Some(next) = needed.checked_add(ev.raw.len() as u32) else {
                return STATUS_INVALID_PARAMETER;
            };
            needed = next;
        }
    }

    if output_log.is_null() || output_log_len == 0 {
        if !write_guest_u32(result_len, needed) {
            return STATUS_INVALID_PARAMETER;
        }
        return STATUS_SUCCESS;
    }
    if output_log_len < needed {
        if !write_guest_u32(result_len, needed) {
            return STATUS_INVALID_PARAMETER;
        }
        return STATUS_BUFFER_TOO_SMALL;
    }
    if !writable(output_log, output_log_len as usize) {
        return STATUS_INVALID_PARAMETER;
    }

    let mut filtered = Vec::with_capacity(needed as usize);
    for ev in &parsed.events {
        if ev.pcr_index < PCR_COUNT as u32 && ((pcr_mask >> ev.pcr_index) & 1) != 0 {
            filtered.extend_from_slice(ev.raw);
        }
    }

    if !write_guest_bytes(output_log, &filtered) || !write_guest_u32(result_len, needed) {
        return STATUS_INVALID_PARAMETER;
    }
    STATUS_SUCCESS
}

// ---------------------------------------------------------------------------
// SIPA trust-point extraction + PCR replay (`Tbsi_Create_Attestation_From_Log`)
// ---------------------------------------------------------------------------

struct MatchedTrustPoint<'a> {
    key_name_offset: usize,
    key_hash: Option<&'a [u8]>,
    quote: &'a [u8],
    signature: &'a [u8],
}

fn decode_zero_padded_utf16(raw: &[u8]) -> Vec<u16> {
    let mut padded = [0u8; MAX_KEY_NAME_BYTES + 2];
    padded[..raw.len()].copy_from_slice(raw);
    let mut units = Vec::new();
    for pair in padded.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    units
}

fn parse_trustpoint_record<'a>(
    record_payload: &'a [u8],
    record_payload_offset: usize,
    wanted_key_name: Option<&[u16]>,
) -> Result<Option<MatchedTrustPoint<'a>>, NTSTATUS> {
    let mut off = 0usize;
    let mut key_name_offset: Option<usize> = None;
    let mut key_name_units: Vec<u16> = Vec::new();
    let mut key_hash: Option<&'a [u8]> = None;
    let mut quote: Option<&'a [u8]> = None;
    let mut signature: Option<&'a [u8]> = None;

    while off < record_payload.len() {
        let Some(hdr_end) = off.checked_add(8) else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        if hdr_end > record_payload.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let tag = rd_u32_le(record_payload, off).ok_or(STATUS_INVALID_PARAMETER)?;
        let len = rd_u32_le(record_payload, off + 4).ok_or(STATUS_INVALID_PARAMETER)? as usize;
        let val_start = off + 8;
        let val_end = val_start.checked_add(len).ok_or(STATUS_INVALID_PARAMETER)?;
        if val_end > record_payload.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let val = &record_payload[val_start..val_end];
        match tag {
            SIPA_TAG_KEY_NAME => {
                if len > MAX_KEY_NAME_BYTES || len % 2 != 0 || !val.ends_with(&[0, 0]) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                key_name_units = decode_zero_padded_utf16(val);
                key_name_offset = Some(record_payload_offset + val_start);
            }
            SIPA_TAG_KEY_HASH if len == KEY_HASH_LEN => {
                key_hash = Some(val);
            }
            SIPA_TAG_QUOTE => {
                quote = Some(val);
            }
            SIPA_TAG_SIGNATURE => {
                signature = Some(val);
            }
            _ => {}
        }
        off = val_end;
    }

    let Some(kn_off) = key_name_offset else {
        return Ok(None);
    };
    if let Some(wanted) = wanted_key_name {
        if key_name_units.as_slice() != wanted {
            return Ok(None);
        }
    }
    let (Some(q), Some(s)) = (quote, signature) else {
        return Ok(None);
    };
    Ok(Some(MatchedTrustPoint {
        key_name_offset: kn_off,
        key_hash,
        quote: q,
        signature: s,
    }))
}

fn find_trustpoint_in_log<'a>(
    events: &[WbclEvent<'a>],
    wanted_key_name: Option<&[u16]>,
) -> Result<Option<MatchedTrustPoint<'a>>, NTSTATUS> {
    for ev in events {
        if ev.pcr_index != PCR_NO_ACTION_SIPA || ev.event_type != EV_NO_ACTION {
            continue;
        }
        let data = ev.event_data;
        if data.len() < 8 {
            continue;
        }
        let outer_tag = rd_u32_le(data, 0).unwrap_or(0);
        if outer_tag != SIPA_EVENT_TRUSTPOINT_AGGREGATION {
            continue;
        }
        let outer_size = rd_u32_le(data, 4).unwrap_or(0) as usize;
        if outer_size < 8 {
            continue;
        }
        let outer_end = match 8usize.checked_add(outer_size) {
            Some(end) if end <= data.len() => end,
            _ => return Err(STATUS_INVALID_PARAMETER),
        };
        let outer_body = &data[8..outer_end];
        let outer_body_offset = ev.event_data_offset + 8;

        // Single trust-point record vs aggregated sequence of nested `0xC0010004` records.
        let first_inner_tag = rd_u32_le(outer_body, 0).ok_or(STATUS_INVALID_PARAMETER)?;
        if first_inner_tag != SIPA_EVENT_TRUSTPOINT_AGGREGATION {
            if let Some(found) =
                parse_trustpoint_record(outer_body, outer_body_offset, wanted_key_name)?
            {
                return Ok(Some(found));
            }
        } else {
            // Validate aggregated container structure first (`0x18000ae9f..0x18000aed4`).
            let mut sub_ranges = Vec::new();
            let mut pos = 0usize;
            while pos < outer_body.len() {
                let Some(sub_hdr_end) = pos.checked_add(8) else {
                    return Err(STATUS_INVALID_PARAMETER);
                };
                if sub_hdr_end > outer_body.len() {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let sub_tag = rd_u32_le(outer_body, pos).ok_or(STATUS_INVALID_PARAMETER)?;
                if sub_tag != SIPA_EVENT_TRUSTPOINT_AGGREGATION {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let sub_size =
                    rd_u32_le(outer_body, pos + 4).ok_or(STATUS_INVALID_PARAMETER)? as usize;
                let sub_start = pos + 8;
                let sub_end = sub_start
                    .checked_add(sub_size)
                    .ok_or(STATUS_INVALID_PARAMETER)?;
                if sub_end > outer_body.len() {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                sub_ranges.push((sub_start, sub_end));
                pos = sub_end;
            }
            if sub_ranges.is_empty() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            for (sub_start, sub_end) in sub_ranges {
                if let Some(found) = parse_trustpoint_record(
                    &outer_body[sub_start..sub_end],
                    outer_body_offset + sub_start,
                    wanted_key_name,
                )? {
                    return Ok(Some(found));
                }
            }
        }
    }
    Ok(None)
}

unsafe fn replay_pcrs(
    filtered_events: &[&WbclEvent<'_>],
    hash_alg: u16,
) -> Result<Vec<u8>, NTSTATUS> {
    let (alg_w, digest_size) = match hash_alg {
        TPM_ALG_SHA1 => (SHA1_W, 20usize),
        TPM_ALG_SHA256 => (SHA256_W, 32usize),
        _ => return Err(STATUS_INVALID_PARAMETER),
    };
    let mut pcrs = vec![0u8; PCR_COUNT * digest_size];
    // Per TCG PC Client spec (`0x18000a970..0x18000a982`), DRTM PCRs 17..=22
    // initialize to 0xFF while PCRs 0..=16 and PCR 23 initialize to 0x00.
    pcrs[17 * digest_size..23 * digest_size].fill(0xFF);

    let mut concat = vec![0u8; digest_size * 2];
    let mut next_digest = [0u8; 32];

    for ev in filtered_events {
        if ev.pcr_index >= PCR_COUNT as u32 {
            continue;
        }
        let pcr = ev.pcr_index as usize;
        if ev.event_type == EV_NO_ACTION {
            if pcr == 0 && ev.event_data.len() == 17 && &ev.event_data[..16] == STARTUP_LOCALITY_SIG
            {
                if pcrs[..digest_size].iter().any(|&b| b != 0) {
                    return Err(STATUS_UNSUCCESSFUL);
                }
                let locality = ev.event_data[16];
                // Valid StartupLocality values in retail `tbs.dll` (`0x18000ab2e`): 0, 3, 8.
                if locality > 8 || ((0x109u32 >> locality) & 1) == 0 {
                    return Err(STATUS_UNSUCCESSFUL);
                }
                pcrs[digest_size - 1] = locality;
            }
            continue;
        }
        if ev.event_type == EV_EFI_HCRTM_EVENT && pcr == 0 {
            if pcrs[..digest_size].iter().any(|&b| b != 0) {
                return Err(STATUS_UNSUCCESSFUL);
            }
            pcrs[digest_size - 1] = 4;
        }

        let Some(ev_digest) = ev.digest else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        if ev_digest.len() != digest_size {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let pcr_off = pcr * digest_size;
        concat[..digest_size].copy_from_slice(&pcrs[pcr_off..pcr_off + digest_size]);
        concat[digest_size..].copy_from_slice(ev_digest);
        bcrypt_sha_hash(
            alg_w,
            None,
            &concat,
            Some((&mut next_digest[..digest_size], digest_size as u32)),
        )?;
        pcrs[pcr_off..pcr_off + digest_size].copy_from_slice(&next_digest[..digest_size]);
    }
    Ok(pcrs)
}

/// Retail `tbs.dll` `#1` (`Tbsi_Create_Attestation_From_Log`, RVA `0xac40`).
///
/// Parses a guest-supplied TCG event log for a SIPA `0xC0010004` trust-point
/// quote matching optional `key_name`, filters the log with PCR mask `0xF77F`,
/// replays PCRs 0..23 via BCrypt, and outputs `PCP_PLATFORM_ATTESTATION_BLOB`
/// (or `BLOB2` for TPM 2.0 Crypto-Agile logs).
pub unsafe extern "win64" fn Tbsi_Create_Attestation_From_Log(
    input_log: *const u8,
    input_log_len: u32,
    key_name: *const u16,
    out_key_name: *mut *const u16,
    out_key_hash: *mut u8,
    output_blob: *mut u8,
    output_blob_len: u32,
    result_len: *mut u32,
    flags: u32,
) -> NTSTATUS {
    if input_log.is_null()
        || input_log_len == 0
        || result_len.is_null()
        || !writable(result_len, size_of::<u32>())
        || (flags & !1) != 0
    {
        return STATUS_INVALID_PARAMETER;
    }

    let wanted_key_name = if !key_name.is_null() {
        let Ok(units) = wide(key_name, MAX_KEY_NAME_UNITS) else {
            return STATUS_INVALID_PARAMETER;
        };
        Some(units)
    } else {
        None
    };

    let Some(log_bytes) = read_guest_bytes(input_log, input_log_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let parsed = match parse_wbcl_log(&log_bytes) {
        Ok(p) => p,
        Err(st) => return st,
    };
    if parsed.hash_alg != TPM_ALG_SHA1 && parsed.hash_alg != TPM_ALG_SHA256 {
        return STATUS_INVALID_PARAMETER;
    }

    let matched = match find_trustpoint_in_log(&parsed.events, wanted_key_name.as_deref()) {
        Ok(Some(m)) => m,
        Ok(None) => return STATUS_INVALID_PARAMETER,
        Err(st) => return st,
    };

    let platform: u32 = if matched.quote.len() >= 6 && matched.quote[..6] == TPM12_QUOTE_PREFIX {
        1
    } else if matched.quote.len() >= 6 && matched.quote[..6] == TPM20_QUOTE_PREFIX {
        2
    } else {
        return STATUS_INVALID_PARAMETER;
    };

    let mut filtered_events = Vec::new();
    let mut filtered_log_len = 0u32;
    for ev in &parsed.events {
        if ev.pcr_index < PCR_COUNT as u32 && ((PCR_MASK_ATTESTATION >> ev.pcr_index) & 1) != 0 {
            let Some(next) = filtered_log_len.checked_add(ev.raw.len() as u32) else {
                return STATUS_INVALID_PARAMETER;
            };
            filtered_log_len = next;
            filtered_events.push(ev);
        }
    }

    let is_blob2 = platform == 2 && parsed.log_format == 2;
    let header_size = if is_blob2 {
        BLOB_HEADER_SIZE_V2
    } else {
        BLOB_HEADER_SIZE_V1
    };
    let cb_pcrs = (PCR_COUNT as u32) * (parsed.digest_size as u32);
    let cb_quote = matched.quote.len() as u32;
    let cb_sig = matched.signature.len() as u32;
    let total_size = match header_size
        .checked_add(cb_pcrs)
        .and_then(|v| v.checked_add(cb_quote))
        .and_then(|v| v.checked_add(cb_sig))
        .and_then(|v| v.checked_add(filtered_log_len))
    {
        Some(v) => v,
        None => return STATUS_INVALID_PARAMETER,
    };

    if output_blob.is_null() || output_blob_len == 0 {
        if !write_guest_u32(result_len, total_size) {
            return STATUS_INVALID_PARAMETER;
        }
        return STATUS_SUCCESS;
    }
    if output_blob_len < total_size {
        if !write_guest_u32(result_len, total_size) {
            return STATUS_INVALID_PARAMETER;
        }
        return STATUS_BUFFER_TOO_SMALL;
    }

    // The returned key name borrows storage from the original event log.
    if !out_key_name.is_null()
        && (output_blob as usize) < (input_log as usize).saturating_add(input_log_len as usize)
        && (input_log as usize) < (output_blob as usize).saturating_add(total_size as usize)
    {
        return STATUS_INVALID_PARAMETER;
    }
    if !writable(output_blob, total_size as usize) {
        return STATUS_INVALID_PARAMETER;
    }
    if !out_key_name.is_null() && !writable(out_key_name, size_of::<*const u16>()) {
        return STATUS_INVALID_PARAMETER;
    }
    if !out_key_hash.is_null()
        && matched.key_hash.is_some()
        && !writable(out_key_hash, KEY_HASH_LEN)
    {
        return STATUS_INVALID_PARAMETER;
    }

    let pcrs = match replay_pcrs(&filtered_events, parsed.hash_alg) {
        Ok(p) => p,
        Err(st) => return st,
    };

    let mut blob = Vec::with_capacity(total_size as usize);
    blob.extend_from_slice(&PCP_PLATFORM_ATTESTATION_MAGIC.to_le_bytes());
    blob.extend_from_slice(&platform.to_le_bytes());
    blob.extend_from_slice(&header_size.to_le_bytes());
    blob.extend_from_slice(&cb_pcrs.to_le_bytes());
    blob.extend_from_slice(&cb_quote.to_le_bytes());
    blob.extend_from_slice(&cb_sig.to_le_bytes());
    blob.extend_from_slice(&filtered_log_len.to_le_bytes());
    if is_blob2 {
        blob.extend_from_slice(&(parsed.hash_alg as u32).to_le_bytes());
    }
    blob.extend_from_slice(&pcrs);
    blob.extend_from_slice(matched.quote);
    blob.extend_from_slice(matched.signature);
    for ev in &filtered_events {
        blob.extend_from_slice(ev.raw);
    }

    if !write_guest_bytes(output_blob, &blob) || !write_guest_u32(result_len, total_size) {
        return STATUS_INVALID_PARAMETER;
    }
    if !out_key_name.is_null() {
        let guest_key_ptr = input_log
            .wrapping_add(matched.key_name_offset)
            .cast::<u16>();
        if !write_guest_ptr(out_key_name, guest_key_ptr) {
            return STATUS_INVALID_PARAMETER;
        }
    }
    if !out_key_hash.is_null() {
        if let Some(kh) = matched.key_hash {
            if !write_guest_bytes(out_key_hash, kh) {
                return STATUS_INVALID_PARAMETER;
            }
        }
    }

    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn push_sha1_event(buf: &mut Vec<u8>, pcr: u32, ev_type: u32, digest: &[u8; 20], data: &[u8]) {
        buf.extend_from_slice(&pcr.to_le_bytes());
        buf.extend_from_slice(&ev_type.to_le_bytes());
        buf.extend_from_slice(digest);
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(data);
    }

    fn push_spec_id_header(buf: &mut Vec<u8>, sig: &[u8; 16], algs: &[(u16, u16)]) {
        let mut data = Vec::new();
        data.extend_from_slice(sig);
        data.extend_from_slice(&0u32.to_le_bytes()); // platformClass
        data.push(0); // specVersionMinor
        data.push(2); // specVersionMajor (2.0)
        data.push(0); // specErrata
        data.push(2); // uintnSize (64-bit)
        data.extend_from_slice(&(algs.len() as u32).to_le_bytes());
        for &(alg_id, dsize) in algs {
            data.extend_from_slice(&alg_id.to_le_bytes());
            data.extend_from_slice(&dsize.to_le_bytes());
        }
        data.push(0); // vendorInfoSize
        push_sha1_event(buf, 0, EV_NO_ACTION, &[0u8; 20], &data);
    }

    fn push_agile_event(
        buf: &mut Vec<u8>,
        pcr: u32,
        ev_type: u32,
        digests: &[(u16, &[u8])],
        data: &[u8],
    ) {
        buf.extend_from_slice(&pcr.to_le_bytes());
        buf.extend_from_slice(&ev_type.to_le_bytes());
        buf.extend_from_slice(&(digests.len() as u32).to_le_bytes());
        for &(alg_id, digest) in digests {
            buf.extend_from_slice(&alg_id.to_le_bytes());
            buf.extend_from_slice(digest);
        }
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(data);
    }

    fn push_tlv(buf: &mut Vec<u8>, tag: u32, payload: &[u8]) {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(payload);
    }

    fn build_trustpoint_body(
        name: &str,
        hash: Option<&[u8; 20]>,
        quote: &[u8],
        sig: &[u8],
    ) -> Vec<u8> {
        let mut body = Vec::new();
        let name_bytes: Vec<u8> = wide_z(name)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        push_tlv(&mut body, SIPA_TAG_KEY_NAME, &name_bytes);
        if let Some(h) = hash {
            push_tlv(&mut body, SIPA_TAG_KEY_HASH, h);
        }
        push_tlv(&mut body, SIPA_TAG_QUOTE, quote);
        push_tlv(&mut body, SIPA_TAG_SIGNATURE, sig);
        body
    }

    #[test]
    fn retail_tbs_exports_registered_and_withheld_stay_stubs() {
        for (name, expected) in [
            ("Tbsi_ShaHash", Tbsi_ShaHash as *const ()),
            ("Tbsi_FilterLog", Tbsi_FilterLog as *const ()),
            (
                "Tbsi_Create_Attestation_From_Log",
                Tbsi_Create_Attestation_From_Log as *const (),
            ),
        ] {
            let ptr = crate::lookup("tbs.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be a wine stub");
        }

        for withheld in [
            "GetDeviceIDWithTimeout",
            "Tbsip_Submit_Command_NonBlocking",
            "Tbsip_TestInterruptInformation",
            "Tbsip_TestMorBit",
        ] {
            let ptr = crate::lookup("tbs.dll", withheld).expect(withheld);
            assert!(crate::is_wine_stub(ptr), "{withheld} must stay a wine stub");
        }
    }

    #[test]
    fn sha_hash_plain_hmac_sizing_and_unaligned_buffers() {
        unsafe {
            let sha1_abc: [u8; 20] = [
                0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78, 0x50,
                0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d,
            ];
            let sha256_abc: [u8; 32] = [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ];
            let sha384_abc: [u8; 48] = [
                0xcb, 0x00, 0x75, 0x3f, 0x45, 0xa3, 0x5e, 0x8b, 0xb5, 0xa0, 0x3d, 0x69, 0x9a, 0xc6,
                0x50, 0x07, 0x27, 0x2c, 0x32, 0xab, 0x0e, 0xde, 0xd1, 0x63, 0x1a, 0x8b, 0x60, 0x5a,
                0x43, 0xff, 0x5b, 0xed, 0x80, 0x86, 0x07, 0x2b, 0xa1, 0xe7, 0xcc, 0x23, 0x58, 0xba,
                0xec, 0xa1, 0x34, 0xc8, 0x25, 0xa7,
            ];
            let sha256_empty: [u8; 32] = [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55,
            ];
            let hmac_sha256_rfc4231: [u8; 32] = [
                0x5b, 0xdc, 0xc1, 0x46, 0xbf, 0x60, 0x75, 0x4e, 0x6a, 0x04, 0x24, 0x26, 0x08, 0x95,
                0x75, 0xc7, 0x5a, 0x00, 0x3f, 0x08, 0x9d, 0x27, 0x39, 0x83, 0x9d, 0xec, 0x58, 0xb9,
                0x64, 0xec, 0x38, 0x43,
            ];
            let hmac_sha1_rfc2202: [u8; 20] = [
                0xef, 0xfc, 0xdf, 0x6a, 0xe5, 0xeb, 0x2f, 0xa2, 0xd2, 0x74, 0x16, 0xd5, 0xf1, 0x84,
                0xdf, 0x9c, 0x25, 0x9a, 0x7c, 0x79,
            ];

            // Negative algorithm / pointer checks.
            let mut res = 0xDEAD_BEEFu32;
            assert_eq!(
                Tbsi_ShaHash(null(), null(), 0, null(), 0, null_mut(), 0, &mut res),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                Tbsi_ShaHash(
                    wide_z("SHA512").as_ptr(),
                    null(),
                    0,
                    null(),
                    0,
                    null_mut(),
                    0,
                    &mut res
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                Tbsi_ShaHash(
                    wide_z("sha256").as_ptr(),
                    null(),
                    0,
                    null(),
                    0,
                    null_mut(),
                    0,
                    &mut res
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                Tbsi_ShaHash(
                    SHA256_W.as_ptr(),
                    null(),
                    0,
                    null(),
                    0,
                    null_mut(),
                    0,
                    null_mut()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                Tbsi_ShaHash(
                    SHA256_W.as_ptr(),
                    null(),
                    0,
                    null(),
                    0,
                    null_mut(),
                    0,
                    0x1234usize as *mut u32
                ),
                STATUS_INVALID_PARAMETER
            );

            // Unaligned odd-offset alg_id + result_len size queries.
            let mut raw_alg = [0xAAu8; 20];
            let alg_bytes: Vec<u8> = SHA256_W.iter().flat_map(|u| u.to_le_bytes()).collect();
            raw_alg[1..1 + alg_bytes.len()].copy_from_slice(&alg_bytes);
            let mut raw_res = [0x5Au8; 6];
            let res_ptr = raw_res.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                Tbsi_ShaHash(
                    raw_alg.as_ptr().add(1).cast::<u16>(),
                    null(),
                    0,
                    null(),
                    0,
                    null_mut(),
                    0,
                    res_ptr
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res_ptr.read_unaligned(), 32);
            assert_eq!((raw_res[0], raw_res[5]), (0x5A, 0x5A));

            // Buffer too small preserves output bytes and reports digest length.
            let mut small = [0xCCu8; 16];
            assert_eq!(
                Tbsi_ShaHash(
                    SHA256_W.as_ptr(),
                    null(),
                    0,
                    b"abc".as_ptr(),
                    3,
                    small.as_mut_ptr(),
                    16,
                    &mut res
                ),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(res, 32);
            assert_eq!(small, [0xCC; 16]);

            // Oversized output_len fails BCryptFinishHash with STATUS_INVALID_PARAMETER.
            let mut big = [0xDDu8; 64];
            assert_eq!(
                Tbsi_ShaHash(
                    SHA256_W.as_ptr(),
                    null(),
                    0,
                    b"abc".as_ptr(),
                    3,
                    big.as_mut_ptr(),
                    64,
                    &mut res
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(big, [0xDD; 64]);

            // Plain SHA-1, SHA-256, SHA-384, and empty SHA-256.
            let mut out1 = [0u8; 20];
            assert_eq!(
                Tbsi_ShaHash(
                    SHA1_W.as_ptr(),
                    null(),
                    0,
                    b"abc".as_ptr(),
                    3,
                    out1.as_mut_ptr(),
                    20,
                    &mut res
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res, 20);
            assert_eq!(out1, sha1_abc);

            let mut out256 = [0u8; 32];
            assert_eq!(
                Tbsi_ShaHash(
                    SHA256_W.as_ptr(),
                    null(),
                    0,
                    b"abc".as_ptr(),
                    3,
                    out256.as_mut_ptr(),
                    32,
                    &mut res
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res, 32);
            assert_eq!(out256, sha256_abc);

            assert_eq!(
                Tbsi_ShaHash(
                    SHA256_W.as_ptr(),
                    null(),
                    0,
                    null(),
                    0,
                    out256.as_mut_ptr(),
                    32,
                    &mut res
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res, 32);
            assert_eq!(out256, sha256_empty);

            let mut out384 = [0u8; 48];
            assert_eq!(
                Tbsi_ShaHash(
                    SHA384_W.as_ptr(),
                    null(),
                    0,
                    b"abc".as_ptr(),
                    3,
                    out384.as_mut_ptr(),
                    48,
                    &mut res
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res, 48);
            assert_eq!(out384, sha384_abc);

            // Unaligned odd-offset HMAC-SHA256 and HMAC-SHA1.
            let msg = b"what do ya want for nothing?";
            let mut raw_out = [0xA5u8; 34];
            assert_eq!(
                Tbsi_ShaHash(
                    SHA256_W.as_ptr(),
                    b"Jefe".as_ptr(),
                    4,
                    msg.as_ptr(),
                    msg.len() as u32,
                    raw_out.as_mut_ptr().add(1),
                    32,
                    res_ptr
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res_ptr.read_unaligned(), 32);
            assert_eq!(&raw_out[1..33], &hmac_sha256_rfc4231);
            assert_eq!((raw_out[0], raw_out[33]), (0xA5, 0xA5));

            assert_eq!(
                Tbsi_ShaHash(
                    SHA1_W.as_ptr(),
                    b"Jefe".as_ptr(),
                    4,
                    msg.as_ptr(),
                    msg.len() as u32,
                    out1.as_mut_ptr(),
                    20,
                    &mut res
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res, 20);
            assert_eq!(out1, hmac_sha1_rfc2202);
        }
    }

    #[test]
    fn filter_log_sha1_and_crypto_agile_with_negative_and_overlap_checks() {
        unsafe {
            let mut res = 99u32;
            // Bad args.
            assert_eq!(
                Tbsi_FilterLog(null(), 32, 1, null_mut(), 0, &mut res),
                STATUS_INVALID_PARAMETER
            );
            let tiny = [0u8; 16];
            assert_eq!(
                Tbsi_FilterLog(tiny.as_ptr(), 16, 1, null_mut(), 0, &mut res),
                STATUS_WIN32_INVALID_PARAMETER
            );
            assert_eq!(res, 0);

            // Build a SHA-1 log with PCR 0, PCR 7, PCR 12, and PCR 0xFFFFFFFF.
            let mut sha1_log = Vec::new();
            let ev0_start = sha1_log.len();
            push_sha1_event(&mut sha1_log, 0, 1, &[0x11; 20], b"pcr0");
            let ev0_end = sha1_log.len();
            push_sha1_event(&mut sha1_log, 7, 1, &[0x22; 20], b"pcr7");
            let ev2_start = sha1_log.len();
            push_sha1_event(&mut sha1_log, 12, 2, &[0x33; 20], b"pcr12!");
            let ev2_end = sha1_log.len();
            push_sha1_event(
                &mut sha1_log,
                PCR_NO_ACTION_SIPA,
                EV_NO_ACTION,
                &[0; 20],
                b"meta",
            );

            let mask = (1u32 << 0) | (1u32 << 12);
            let mut expected = Vec::new();
            expected.extend_from_slice(&sha1_log[ev0_start..ev0_end]);
            expected.extend_from_slice(&sha1_log[ev2_start..ev2_end]);

            // Size query.
            assert_eq!(
                Tbsi_FilterLog(
                    sha1_log.as_ptr(),
                    sha1_log.len() as u32,
                    mask,
                    null_mut(),
                    0,
                    &mut res
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res as usize, expected.len());

            // Buffer too small.
            let mut short = vec![0xEEu8; expected.len() - 1];
            assert_eq!(
                Tbsi_FilterLog(
                    sha1_log.as_ptr(),
                    sha1_log.len() as u32,
                    mask,
                    short.as_mut_ptr(),
                    short.len() as u32,
                    &mut res
                ),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(res as usize, expected.len());
            assert!(short.iter().all(|&b| b == 0xEE));

            // Exact fill into unaligned odd-offset buffer.
            let mut raw_out = vec![0x5Au8; expected.len() + 2];
            assert_eq!(
                Tbsi_FilterLog(
                    sha1_log.as_ptr(),
                    sha1_log.len() as u32,
                    mask,
                    raw_out.as_mut_ptr().add(1),
                    expected.len() as u32,
                    &mut res
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res as usize, expected.len());
            assert_eq!(&raw_out[1..1 + expected.len()], expected.as_slice());
            assert_eq!((raw_out[0], raw_out[1 + expected.len()]), (0x5A, 0x5A));

            // Overlapping in-place filtering (`output == input`).
            let mut inplace = sha1_log.clone();
            assert_eq!(
                Tbsi_FilterLog(
                    inplace.as_ptr(),
                    inplace.len() as u32,
                    mask,
                    inplace.as_mut_ptr(),
                    inplace.len() as u32,
                    &mut res
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res as usize, expected.len());
            assert_eq!(&inplace[..expected.len()], expected.as_slice());

            // Crypto-Agile (`Spec ID Event03`) log filtering skips Spec ID header.
            let mut agile_log = Vec::new();
            push_spec_id_header(
                &mut agile_log,
                SPEC_ID_EVENT_03,
                &[(TPM_ALG_SHA1, 20), (TPM_ALG_SHA256, 32)],
            );
            let a0_start = agile_log.len();
            push_agile_event(
                &mut agile_log,
                0,
                1,
                &[(TPM_ALG_SHA1, &[0x10; 20]), (TPM_ALG_SHA256, &[0x20; 32])],
                b"ag0",
            );
            let a0_end = agile_log.len();
            push_agile_event(
                &mut agile_log,
                7,
                1,
                &[(TPM_ALG_SHA1, &[0x30; 20]), (TPM_ALG_SHA256, &[0x40; 32])],
                b"ag7",
            );

            let mut agile_out = vec![0u8; agile_log.len()];
            assert_eq!(
                Tbsi_FilterLog(
                    agile_log.as_ptr(),
                    agile_log.len() as u32,
                    1u32 << 0,
                    agile_out.as_mut_ptr(),
                    agile_out.len() as u32,
                    &mut res
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res as usize, a0_end - a0_start);
            assert_eq!(&agile_out[..res as usize], &agile_log[a0_start..a0_end]);

            // Spec-ID-only agile log with no following event fails with INVALID_DATA.
            let mut spec_only = Vec::new();
            push_spec_id_header(&mut spec_only, SPEC_ID_EVENT_03, &[(TPM_ALG_SHA256, 32)]);
            assert_eq!(
                Tbsi_FilterLog(
                    spec_only.as_ptr(),
                    spec_only.len() as u32,
                    1,
                    null_mut(),
                    0,
                    &mut res
                ),
                STATUS_WIN32_INVALID_DATA
            );
        }
    }

    #[test]
    fn create_attestation_from_log_sha1_tpm12_and_agile_tpm20() {
        unsafe {
            // 1. Build a TPM 1.2 SHA-1 log with StartupLocality(3), PCR 0, PCR 7 (excluded),
            //    PCR 12, and aggregated SIPA 0xC0010004 containing two keys.
            let mut log = Vec::new();
            let mut loc_data = Vec::from(&STARTUP_LOCALITY_SIG[..]);
            loc_data.push(3);
            push_sha1_event(&mut log, 0, EV_NO_ACTION, &[0u8; 20], &loc_data);
            let d0 = [0x11u8; 20];
            push_sha1_event(&mut log, 0, 1, &d0, b"ev0");
            push_sha1_event(&mut log, 7, 1, &[0x77u8; 20], b"ev7-excluded");
            let d12 = [0x22u8; 20];
            push_sha1_event(&mut log, 12, 0x8000_0001, &d12, b"ev12");

            let mut quote1 = Vec::from(&TPM12_QUOTE_PREFIX[..]);
            quote1.extend_from_slice(b"QUOTE1-PAYLOAD");
            let sig1 = b"SIG1-BYTES";
            let hash1 = [0xA1u8; 20];

            let mut quote2 = Vec::from(&TPM12_QUOTE_PREFIX[..]);
            quote2.extend_from_slice(b"QUOTE2-PAYLOAD-LONGER");
            let sig2 = b"SIG2-BYTES-EXT";
            let hash2 = [0xB2u8; 20];

            let mut agg_inner = Vec::new();
            let tp1 = build_trustpoint_body("FirstKey", Some(&hash1), &quote1, sig1);
            let tp2 = build_trustpoint_body("SecondKey", Some(&hash2), &quote2, sig2);
            push_tlv(&mut agg_inner, SIPA_EVENT_TRUSTPOINT_AGGREGATION, &tp1);
            push_tlv(&mut agg_inner, SIPA_EVENT_TRUSTPOINT_AGGREGATION, &tp2);
            let mut sipa_event = Vec::new();
            push_tlv(
                &mut sipa_event,
                SIPA_EVENT_TRUSTPOINT_AGGREGATION,
                &agg_inner,
            );
            push_sha1_event(
                &mut log,
                PCR_NO_ACTION_SIPA,
                EV_NO_ACTION,
                &[0u8; 20],
                &sipa_event,
            );

            // Invalid flags rejected.
            let mut res = 0u32;
            assert_eq!(
                Tbsi_Create_Attestation_From_Log(
                    log.as_ptr(),
                    log.len() as u32,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0,
                    &mut res,
                    2
                ),
                STATUS_INVALID_PARAMETER
            );

            // Size query selecting "SecondKey".
            let key2_w = wide_z("SecondKey");
            assert_eq!(
                Tbsi_Create_Attestation_From_Log(
                    log.as_ptr(),
                    log.len() as u32,
                    key2_w.as_ptr(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0,
                    &mut res,
                    1
                ),
                STATUS_SUCCESS
            );
            let needed = res as usize;
            assert!(needed > 0x1C + 480 + quote2.len() + sig2.len());

            // Full fill into unaligned odd-offset output buffers.
            let mut raw_blob = vec![0x5Au8; needed + 2];
            let mut raw_kn = [0xA5u8; size_of::<*const u16>() + 2];
            let mut raw_kh = [0xCCu8; KEY_HASH_LEN + 2];
            let kn_ptr = raw_kn.as_mut_ptr().add(1).cast::<*const u16>();
            let kh_ptr = raw_kh.as_mut_ptr().add(1);
            assert_eq!(
                Tbsi_Create_Attestation_From_Log(
                    log.as_ptr(),
                    log.len() as u32,
                    key2_w.as_ptr(),
                    kn_ptr,
                    kh_ptr,
                    raw_blob.as_mut_ptr().add(1),
                    needed as u32,
                    &mut res,
                    0
                ),
                STATUS_SUCCESS
            );
            assert_eq!(res as usize, needed);
            assert_eq!((raw_blob[0], raw_blob[1 + needed]), (0x5A, 0x5A));
            assert_eq!(&raw_kh[1..1 + KEY_HASH_LEN], &hash2);
            assert_eq!((raw_kh[0], raw_kh[1 + KEY_HASH_LEN]), (0xCC, 0xCC));

            // out_key_name points into `log` at "SecondKey\0".
            let returned_kn = kn_ptr.read_unaligned();
            assert!((returned_kn as usize) >= (log.as_ptr() as usize));
            assert!((returned_kn as usize) < (log.as_ptr() as usize + log.len()));
            assert_eq!(wide(returned_kn, 32).unwrap(), key2_w[..key2_w.len() - 1]);

            let blob = &raw_blob[1..1 + needed];
            assert_eq!(rd_u32_le(blob, 0), Some(PCP_PLATFORM_ATTESTATION_MAGIC));
            assert_eq!(rd_u32_le(blob, 4), Some(1)); // TPM 1.2
            assert_eq!(rd_u32_le(blob, 8), Some(BLOB_HEADER_SIZE_V1));
            assert_eq!(rd_u32_le(blob, 12), Some(480));
            assert_eq!(rd_u32_le(blob, 16), Some(quote2.len() as u32));
            assert_eq!(rd_u32_le(blob, 20), Some(sig2.len() as u32));

            // Verify replayed PCR 0 (StartupLocality 3 + d0), PCR 7 (0), PCR 12 (d12), PCR 17..22 (0xFF), PCR 23 (0).
            let pcrs = &blob[0x1C..0x1C + 480];
            let mut c0 = [0u8; 40];
            c0[19] = 3;
            c0[20..40].copy_from_slice(&d0);
            let mut exp_pcr0 = [0u8; 20];
            let mut hlen = 0u32;
            assert_eq!(
                Tbsi_ShaHash(
                    SHA1_W.as_ptr(),
                    null(),
                    0,
                    c0.as_ptr(),
                    40,
                    exp_pcr0.as_mut_ptr(),
                    20,
                    &mut hlen
                ),
                STATUS_SUCCESS
            );
            assert_eq!(&pcrs[0..20], &exp_pcr0);
            assert_eq!(&pcrs[7 * 20..8 * 20], &[0u8; 20]);

            let mut c12 = [0u8; 40];
            c12[20..40].copy_from_slice(&d12);
            let mut exp_pcr12 = [0u8; 20];
            assert_eq!(
                Tbsi_ShaHash(
                    SHA1_W.as_ptr(),
                    null(),
                    0,
                    c12.as_ptr(),
                    40,
                    exp_pcr12.as_mut_ptr(),
                    20,
                    &mut hlen
                ),
                STATUS_SUCCESS
            );
            assert_eq!(&pcrs[12 * 20..13 * 20], &exp_pcr12);
            assert!(pcrs[17 * 20..23 * 20].iter().all(|&b| b == 0xFF));
            assert_eq!(&pcrs[23 * 20..24 * 20], &[0u8; 20]);

            // Verify quote, signature, and filtered log payload inside the blob.
            let q_off = 0x1C + 480;
            let s_off = q_off + quote2.len();
            let l_off = s_off + sig2.len();
            assert_eq!(&blob[q_off..s_off], quote2.as_slice());
            assert_eq!(&blob[s_off..l_off], sig2);

            let mut filt_len = 0u32;
            assert_eq!(
                Tbsi_FilterLog(
                    log.as_ptr(),
                    log.len() as u32,
                    PCR_MASK_ATTESTATION,
                    null_mut(),
                    0,
                    &mut filt_len
                ),
                STATUS_SUCCESS
            );
            let mut filt_buf = vec![0u8; filt_len as usize];
            assert_eq!(
                Tbsi_FilterLog(
                    log.as_ptr(),
                    log.len() as u32,
                    PCR_MASK_ATTESTATION,
                    filt_buf.as_mut_ptr(),
                    filt_len,
                    &mut filt_len
                ),
                STATUS_SUCCESS
            );
            assert_eq!(&blob[l_off..], filt_buf.as_slice());

            // 2. TPM 2.0 Crypto-Agile SHA-256 log -> PCP_PLATFORM_ATTESTATION_BLOB2.
            let mut agile = Vec::new();
            push_spec_id_header(
                &mut agile,
                SPEC_ID_EVENT_03,
                &[(TPM_ALG_SHA1, 20), (TPM_ALG_SHA256, 32)],
            );
            let d0_256 = [0x44u8; 32];
            push_agile_event(
                &mut agile,
                0,
                EV_EFI_HCRTM_EVENT,
                &[(TPM_ALG_SHA1, &[0x11; 20]), (TPM_ALG_SHA256, &d0_256)],
                b"hcrtm",
            );
            let mut quote20 = Vec::from(&TPM20_QUOTE_PREFIX[..]);
            quote20.extend_from_slice(b"TPM20-ATTEST");
            let sig20 = b"TPM20-SIG";
            let tp20 = build_trustpoint_body("Tpm2Key", None, &quote20, sig20);
            let mut sipa20 = Vec::new();
            push_tlv(&mut sipa20, SIPA_EVENT_TRUSTPOINT_AGGREGATION, &tp20);
            push_agile_event(
                &mut agile,
                PCR_NO_ACTION_SIPA,
                EV_NO_ACTION,
                &[(TPM_ALG_SHA1, &[0; 20]), (TPM_ALG_SHA256, &[0; 32])],
                &sipa20,
            );

            assert_eq!(
                Tbsi_Create_Attestation_From_Log(
                    agile.as_ptr(),
                    agile.len() as u32,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0,
                    &mut res,
                    0
                ),
                STATUS_SUCCESS
            );
            let mut blob2 = vec![0u8; res as usize];
            assert_eq!(
                Tbsi_Create_Attestation_From_Log(
                    agile.as_ptr(),
                    agile.len() as u32,
                    null(),
                    null_mut(),
                    null_mut(),
                    blob2.as_mut_ptr(),
                    blob2.len() as u32,
                    &mut res,
                    0
                ),
                STATUS_SUCCESS
            );
            assert_eq!(rd_u32_le(&blob2, 0), Some(PCP_PLATFORM_ATTESTATION_MAGIC));
            assert_eq!(rd_u32_le(&blob2, 4), Some(2)); // TPM 2.0
            assert_eq!(rd_u32_le(&blob2, 8), Some(BLOB_HEADER_SIZE_V2));
            assert_eq!(rd_u32_le(&blob2, 12), Some(768)); // 24 * 32
            assert_eq!(rd_u32_le(&blob2, 28), Some(TPM_ALG_SHA256 as u32));

            let mut c_hcrtm = [0u8; 64];
            c_hcrtm[31] = 4; // H-CRTM startup locality 4
            c_hcrtm[32..64].copy_from_slice(&d0_256);
            let mut exp_pcr0_256 = [0u8; 32];
            assert_eq!(
                Tbsi_ShaHash(
                    SHA256_W.as_ptr(),
                    null(),
                    0,
                    c_hcrtm.as_ptr(),
                    64,
                    exp_pcr0_256.as_mut_ptr(),
                    32,
                    &mut hlen
                ),
                STATUS_SUCCESS
            );
            assert_eq!(&blob2[0x20..0x20 + 32], &exp_pcr0_256);
            assert!(blob2[0x20 + 17 * 32..0x20 + 23 * 32]
                .iter()
                .all(|&b| b == 0xFF));
            assert_eq!(&blob2[0x20 + 23 * 32..0x20 + 24 * 32], &[0u8; 32]);

            // 3. Invalid StartupLocality (2 is not in {0, 3, 8}) fails PCR replay with STATUS_UNSUCCESSFUL.
            let mut bad_loc_log = Vec::new();
            let mut bad_loc = Vec::from(&STARTUP_LOCALITY_SIG[..]);
            bad_loc.push(2);
            push_sha1_event(&mut bad_loc_log, 0, EV_NO_ACTION, &[0u8; 20], &bad_loc);
            let mut bad_sipa = Vec::new();
            let bad_tp = build_trustpoint_body("BadLocKey", None, &quote1, sig1);
            push_tlv(&mut bad_sipa, SIPA_EVENT_TRUSTPOINT_AGGREGATION, &bad_tp);
            push_sha1_event(
                &mut bad_loc_log,
                PCR_NO_ACTION_SIPA,
                EV_NO_ACTION,
                &[0u8; 20],
                &bad_sipa,
            );
            assert_eq!(
                Tbsi_Create_Attestation_From_Log(
                    bad_loc_log.as_ptr(),
                    bad_loc_log.len() as u32,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0,
                    &mut res,
                    0
                ),
                STATUS_SUCCESS
            );
            let mut bad_blob = vec![0u8; res as usize];
            assert_eq!(
                Tbsi_Create_Attestation_From_Log(
                    bad_loc_log.as_ptr(),
                    bad_loc_log.len() as u32,
                    null(),
                    null_mut(),
                    null_mut(),
                    bad_blob.as_mut_ptr(),
                    bad_blob.len() as u32,
                    &mut res,
                    0
                ),
                STATUS_UNSUCCESSFUL
            );
        }
    }
}
