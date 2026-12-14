//! ESE page/header checksum engine, log header inspection/removal, ESE0 page
//! slicing & offline incremental reseed/patching, and `JetDBUtilities` dispatch.
//!
//! All binary checksums, header layouts, and API contracts follow Microsoft's
//! open-source ESE (`jethdr.w`, `jetapi.cxx`, `checksum.cxx`, `checksum_amd64.cxx`,
//! `checksumu.cxx`, `io.cxx`, `log.hxx`, `log.cxx`, `daedef.hxx`, `dbutil.cxx`).

use super::*;

const JET_ERR_LOG_FILE_CORRUPT: i32 = -501;
const JET_ERR_READ_VERIFY_FAILURE: i32 = -1018;
const JET_ERR_DATABASE_IN_USE: i32 = -1202;
const JET_ERR_DATABASE_INVALID_INCREMENTAL_RESEED: i32 = -1227;
const JET_ERR_DATABASE_400_FORMAT: i32 = -515;
const JET_ERR_DATABASE_500_FORMAT: i32 = -516;

const JET_PAGE_INFO: u32 = 0;
const JET_PAGE_INFO2: u32 = 1;
const JET_BIT_PAGE_INFO_NO_STRUCTURE_CHECKSUM: u32 = 1;

const JET_LOG_INFO_MISC: u32 = 0;
const JET_LOG_INFO_MISC2: u32 = 1;
const JET_LOG_INFO_MISC3: u32 = 2;

const JET_BIT_BEGIN_INC_RESEED_PATCH_RBS: u32 = 1;
const JET_BIT_END_INC_RESEED_CANCEL: u32 = 1;
const JET_BIT_TEST_UNINIT_SHRUNK_PAGE: u32 = 1;
const JET_BIT_PATCHING_CORRUPT_PAGE: u32 = 2;

const DBTIME_INVALID: u64 = 0xffff_ffff_ffff_fffe;
const PAGE_FLAG_NEW_CHECKSUM_FORMAT: u32 = 0x2000;
const NEW_CHECKSUM_FLAG_BIT_OFFSET: usize = (9 * 32) + 13;
const PGNO_SYS_MAX: u32 = 0x7fff_0000;
const MAX_PATCH_BYTES: usize = 64 << 20;

const OP_DBUTIL_CONSISTENCY: u32 = 0;
const OP_DBUTIL_DB_DEFRAGMENT: u32 = 18;
const OP_DBUTIL_CHECKSUM_LOG_FROM_MEMORY: u32 = 23;
const OP_DBUTIL_DUMP_SPACE_CATEGORY: u32 = 27;
const OP_DBUTIL_MAX: u32 = 32;

const SPCATF_STRICTLY_LEAF: u32 = 0x01;
const SPCATF_ROOT: u32 = 0x04;
const SPCATF_AVAILABLE: u32 = 0x80;

// ---------------------------------------------------------------------------
// Win64 ABI structs (verified against jethdr.w with x86_64-windows-gnu)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct JetPageInfo {
    pgno: u32,
    flags_bits: u32, // bit 0 = fPageIsInitialized, bit 1 = fCorrectableError
    checksum_actual: u64,
    checksum_expected: u64,
    dbtime: u64,
    structure_checksum: u64,
    flags: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetPageInfo2 {
    page_info: JetPageInfo,
    rg_checksum_actual: [u64; 3],
    rg_checksum_expected: [u64; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetLogInfoMisc {
    ul_generation: u32,
    sign_log: [u8; 28],
    logtime_create: [u8; 8],
    logtime_prev_gen: [u8; 8],
    ul_flags: u32,
    ul_version_major: u32,
    ul_version_minor: u32,
    ul_version_update: u32,
    cb_sector_size: u32,
    cb_header: u32,
    cb_file: u32,
    cb_database_page_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetLogInfoMisc2 {
    base: JetLogInfoMisc,
    lgpos_checkpoint: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetLogInfoMisc3 {
    ul_generation: u32,
    sign_log: [u8; 28],
    logtime_create: [u8; 8],
    logtime_prev_gen: [u8; 8],
    ul_flags: u32,
    ul_version_major: u32,
    ul_version_update_major: u32,
    ul_version_update_minor: u32,
    cb_sector_size: u32,
    cb_header: u32,
    cb_file: u32,
    cb_database_page_size: u32,
    lgpos_checkpoint: [u8; 8],
    ul_version_minor_deprecated: u32,
    _pad: u32,
    checksum_prev_log_all_segments: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDbUtilHeader {
    cb_struct: u32,
    _pad0: u32,
    sesid: usize,
    dbid: u32,
    _pad1: u32,
    tableid: usize,
    op: u32,
    edbdump: u32,
    grbit_options: u32,
    _pad2: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDbUtilLegacy {
    sz_database: usize,
    sz_slv: usize,
    sz_backup: usize,
    sz_table: usize,
    sz_index: usize,
    sz_integ_prefix: usize,
    pgno: i32,
    iline: i32,
    l_generation: i32,
    isec: i32,
    ib: i32,
    c_retry: i32,
    pfn_callback: usize,
    pv_callback: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDbUtilChecksumLog {
    sz_log: usize,
    sz_base: usize,
    pv_buffer: usize,
    cb_buffer: i32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDbUtilSpaceCat {
    sz_database: usize,
    pgno_first: u32,
    pgno_last: u32,
    pfn_space_cat_callback: usize,
    pv_context: usize,
}

const JET_DBUTIL_SIZE: usize = 136;

const _: () = {
    assert!(size_of::<JetPageInfo>() == 48);
    assert!(size_of::<JetPageInfo2>() == 96);
    assert!(size_of::<JetLogInfoMisc>() == 80);
    assert!(size_of::<JetLogInfoMisc2>() == 88);
    assert!(size_of::<JetLogInfoMisc3>() == 104);
    assert!(size_of::<JetDbUtilHeader>() == 48);
    assert!(size_of::<JetDbUtilLegacy>() == 88);
    assert!(size_of::<JetDbUtilHeader>() + size_of::<JetDbUtilLegacy>() == JET_DBUTIL_SIZE);
    assert!(size_of::<JetDbUtilChecksumLog>() <= size_of::<JetDbUtilLegacy>());
    assert!(size_of::<JetDbUtilSpaceCat>() <= size_of::<JetDbUtilLegacy>());
};

// ---------------------------------------------------------------------------
// Microsoft ESE checksum & ECC routines (checksum.cxx / checksum_amd64.cxx)
// ---------------------------------------------------------------------------

fn rd_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(buf[off..off + 2].try_into().unwrap())
}

fn rd_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

fn rd_i32_le(buf: &[u8], off: usize) -> i32 {
    i32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

fn rd_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

pub(super) fn checksum_old_format(data: &[u8]) -> u32 {
    let mut cs: u32 = 0x89ab_cdef;
    for chunk in data[4..].chunks_exact(4) {
        cs ^= u32::from_le_bytes(chunk.try_into().unwrap());
    }
    cs
}

pub(super) fn checksum_new_format(block: &[u8], pgno: u32, is_header_block: bool) -> u64 {
    let c_row = (block.len() / 4) as u32;
    let mut col_parity: u32 = 0;
    let mut p: u32 = 0;
    let mut q: u32 = 0;
    let start = if is_header_block { 2 } else { 0 };
    for i_row in start..c_row {
        let off = (i_row as usize) * 4;
        let dw_row = rd_u32_le(block, off);
        col_parity ^= dw_row;
        let mask_row = if dw_row.count_ones() & 1 != 0 {
            u32::MAX
        } else {
            0
        };
        p ^= mask_row & i_row;
        q ^= mask_row & !i_row;
    }
    let mut r: u32 = 0;
    let mut s: u32 = 0;
    for i_col in 0..32u32 {
        let mask_col = if (col_parity & (1u32 << i_col)) != 0 {
            u32::MAX
        } else {
            0
        };
        r ^= mask_col & i_col;
        s ^= mask_col & !i_col;
    }
    let row_mask = c_row - 1;
    let ul_ecc =
        ((q & row_mask) << 21) | ((s & 31) << 16) | ((p & row_mask) << 5) | (r & 31);
    let low = (col_parity ^ pgno) as u64;
    ((ul_ecc as u64) << 32) | low
}

fn is_small_page(cb: usize) -> bool {
    cb <= 8192
}

fn block_size_for_page(cb: usize) -> usize {
    if is_small_page(cb) {
        cb
    } else if cb <= 16384 {
        4096
    } else {
        8192
    }
}

fn ecc_correctable_bit(cb_block: usize, expected: u64, actual: u64) -> Option<usize> {
    if expected == actual {
        return None;
    }
    let dw_ecc = ((actual >> 32) as u32) ^ ((expected >> 32) as u32);
    let ul_mask = ((cb_block << 3) - 1) as u32;
    let ul_x = ((dw_ecc >> 16) ^ dw_ecc) & ul_mask;
    if ul_x != ul_mask {
        return None;
    }
    let dw_xor = (actual as u32) ^ (expected as u32);
    if dw_xor.count_ones() != 1 {
        return None;
    }
    let ibit = (dw_ecc & 0xffff) as usize;
    (ibit < cb_block * 8).then_some(ibit)
}

fn stored_page_checksums(page: &[u8], is_header: bool) -> [u64; 4] {
    if is_header {
        [rd_u32_le(page, 0) as u64, 0, 0, 0]
    } else if is_small_page(page.len()) {
        [rd_u64_le(page, 0), 0, 0, 0]
    } else {
        [
            rd_u64_le(page, 0),
            rd_u64_le(page, 40),
            rd_u64_le(page, 48),
            rd_u64_le(page, 56),
        ]
    }
}

fn compute_page_checksums(page: &[u8], is_header: bool, pgno: u32) -> [u64; 4] {
    if is_header {
        return [checksum_old_format(page) as u64, 0, 0, 0];
    }
    let has_new = (rd_u32_le(page, 36) & PAGE_FLAG_NEW_CHECKSUM_FORMAT) != 0;
    if !has_new {
        let short = checksum_old_format(page);
        return [((pgno as u64) << 32) | (short as u64), 0, 0, 0];
    }
    let mut out = [0u64; 4];
    let cb = page.len();
    let cb_blk = block_size_for_page(cb);
    out[0] = checksum_new_format(&page[..cb_blk], pgno, true);
    if !is_small_page(cb) {
        let mut off = cb_blk;
        let mut idx = 1usize;
        while off < cb && idx < 4 {
            let len = (cb - off).min(cb_blk);
            out[idx] = checksum_new_format(&page[off..off + len], pgno, false);
            off += len;
            idx += 1;
        }
    }
    out
}

fn try_ecc_correct_page(
    page: &[u8],
    expected: [u64; 4],
    actual: [u64; 4],
) -> Option<Vec<usize>> {
    let cb = page.len();
    let cb_blk = block_size_for_page(cb);
    let mut flips = Vec::new();
    let mut off = 0usize;
    let mut blk = 0usize;
    while off < cb && blk < 4 {
        let len = (cb - off).min(cb_blk);
        if expected[blk] != actual[blk] {
            let ibit = ecc_correctable_bit(len, expected[blk], actual[blk])?;
            if blk == 0 && ibit == NEW_CHECKSUM_FLAG_BIT_OFFSET {
                return None;
            }
            flips.push(off * 8 + ibit);
        }
        off += len;
        blk += 1;
    }
    (!flips.is_empty()).then_some(flips)
}

fn global_page_size() -> usize {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let sz = st.global_params_num.get(&64).copied().unwrap_or(4096);
    if matches!(sz, 2048 | 4096 | 8192 | 16384 | 32768) {
        sz
    } else {
        4096
    }
}

// ---------------------------------------------------------------------------
// JetGetPageInfo / JetGetPageInfo2
// ---------------------------------------------------------------------------

unsafe fn get_page_info_inner(
    pv_pages: *mut c_void,
    cb_data: u32,
    rg_page_info: *mut c_void,
    cb_page_info: u32,
    grbit: JET_GRBIT,
    ul_info_level: u32,
) -> JET_ERR {
    let cb_struct = match ul_info_level {
        JET_PAGE_INFO => size_of::<JetPageInfo>(),
        JET_PAGE_INFO2 => size_of::<JetPageInfo2>(),
        _ => return JET_errInvalidParameter,
    };
    if pv_pages.is_null() || cb_data == 0 || rg_page_info.is_null() || cb_page_info == 0 {
        return JET_errInvalidParameter;
    }
    if grbit & !JET_BIT_PAGE_INFO_NO_STRUCTURE_CHECKSUM != 0 {
        return JET_errInvalidGrbit;
    }
    let page_size = global_page_size();
    let cb_data_u = cb_data as usize;
    let cb_info_u = cb_page_info as usize;
    if cb_data_u % page_size != 0 || cb_info_u % cb_struct != 0 {
        return JET_errInvalidParameter;
    }
    let count = cb_info_u / cb_struct;
    if cb_data_u / page_size != count || (pv_pages as usize) % page_size != 0 {
        return JET_errInvalidParameter;
    }
    if !valid_bytes(pv_pages, cb_data_u, false) || !valid_bytes(rg_page_info, cb_info_u, true) {
        return JET_errInvalidParameter;
    }

    let can_fix_in_place = valid_bytes(pv_pages, cb_data_u, true);
    let compute_struct_csum = (grbit & JET_BIT_PAGE_INFO_NO_STRUCTURE_CHECKSUM) == 0;
    let pages_writable = pv_pages.cast::<u8>();
    let info_base = rg_page_info.cast::<u8>();
    let mut err = JET_errSuccess;

    for i in 0..count {
        let info_ptr = info_base.add(i * cb_struct);
        let mut base = info_ptr.cast::<JetPageInfo>().read_unaligned();
        let pgno_in = base.pgno;
        base.flags_bits = 0;
        base.checksum_actual = 0;
        base.checksum_expected = 0;
        base.dbtime = DBTIME_INVALID;
        base.structure_checksum = 0;
        base.flags = 0;
        let mut ext_actual = [0u64; 3];
        let mut ext_expected = [0u64; 3];

        let page_ptr = pages_writable.add(i * page_size);
        let page = std::slice::from_raw_parts(page_ptr, page_size);
        let initialized = page.iter().any(|&b| b != 0);

        if initialized {
            base.flags_bits |= 1; // fPageIsInitialized
            let dw1 = rd_u32_le(page, 4);
            let dw2 = rd_u32_le(page, 8);
            let dw3 = rd_u32_le(page, 12);
            let dw6 = rd_u32_le(page, 24);
            let is_header = (dw1 == 0 && dw2 == 0 && dw3 == 0 && dw6 == 0)
                || pgno_in == 0
                || pgno_in == u32::MAX;
            let eff_pgno = if is_header { 0 } else { pgno_in };

            let expected = stored_page_checksums(page, is_header);
            let actual = compute_page_checksums(page, is_header, eff_pgno);
            base.checksum_expected = expected[0];
            base.checksum_actual = actual[0];
            ext_expected.copy_from_slice(&expected[1..4]);
            ext_actual.copy_from_slice(&actual[1..4]);

            if expected != actual {
                if !is_header && (rd_u32_le(page, 36) & PAGE_FLAG_NEW_CHECKSUM_FORMAT) != 0 {
                    if let Some(flips) = try_ecc_correct_page(page, expected, actual) {
                        base.flags_bits |= 2; // fCorrectableError
                        if can_fix_in_place {
                            let page_mut = std::slice::from_raw_parts_mut(page_ptr, page_size);
                            for ibit in flips {
                                page_mut[ibit / 8] ^= 1u8 << (ibit % 8);
                            }
                        }
                    }
                }
                err = JET_ERR_READ_VERIFY_FAILURE;
            } else if is_header {
                base.dbtime = rd_u64_le(page, 16);
                if compute_struct_csum {
                    base.structure_checksum = base.checksum_actual;
                }
            } else {
                base.dbtime = rd_u64_le(page, 8);
                if compute_struct_csum {
                    base.structure_checksum = base.checksum_actual;
                }
            }
        }

        if ul_info_level == JET_PAGE_INFO2 {
            info_ptr.cast::<JetPageInfo2>().write_unaligned(JetPageInfo2 {
                page_info: base,
                rg_checksum_actual: ext_actual,
                rg_checksum_expected: ext_expected,
            });
        } else {
            info_ptr.cast::<JetPageInfo>().write_unaligned(base);
        }
    }

    err
}

pub unsafe extern "win64" fn JetGetPageInfo(
    pv_pages: *mut c_void,
    cb_data: u32,
    rg_page_info: *mut c_void,
    cb_page_info: u32,
    grbit: JET_GRBIT,
    ul_info_level: u32,
) -> JET_ERR {
    if ul_info_level != JET_PAGE_INFO {
        return JET_errInvalidParameter;
    }
    get_page_info_inner(
        pv_pages,
        cb_data,
        rg_page_info,
        cb_page_info,
        grbit,
        JET_PAGE_INFO,
    )
}

pub unsafe extern "win64" fn JetGetPageInfo2(
    pv_pages: *mut c_void,
    cb_data: u32,
    rg_page_info: *mut c_void,
    cb_page_info: u32,
    grbit: JET_GRBIT,
    ul_info_level: u32,
) -> JET_ERR {
    get_page_info_inner(
        pv_pages,
        cb_data,
        rg_page_info,
        cb_page_info,
        grbit,
        ul_info_level,
    )
}

// ---------------------------------------------------------------------------
// JetGetLogFileInfo{,A,W} (parses 4 KiB ESE LGFILEHDR per log.hxx / jetapi.cxx)
// ---------------------------------------------------------------------------

fn validate_lgfilehdr(buf: &[u8]) -> Result<(), i32> {
    if buf.len() < 4096 {
        return Err(JET_ERR_LOG_FILE_CORRUPT);
    }
    let hdr = &buf[..4096];
    let expected = rd_u32_le(hdr, 0);
    let actual = checksum_old_format(hdr);
    if expected != actual {
        return Err(JET_ERR_LOG_FILE_CORRUPT);
    }
    if rd_i32_le(hdr, 24) == 4
        && matches!(rd_i32_le(hdr, 28), 909 | 995)
        && rd_i32_le(hdr, 32) == 0
    {
        return Err(JET_ERR_DATABASE_500_FORMAT);
    }
    if rd_i32_le(hdr, 20) == 443 && rd_i32_le(hdr, 24) == 0 && rd_i32_le(hdr, 28) == 0 {
        return Err(JET_ERR_DATABASE_400_FORMAT);
    }
    Ok(())
}

unsafe fn fill_log_info_from_hdr(
    hdr: &[u8],
    pv_result: *mut c_void,
    cb_max: u32,
    info_level: u32,
) -> JET_ERR {
    let mut sign_log = [0u8; 28];
    sign_log.copy_from_slice(&hdr[44..72]);
    let mut tm_create = [0u8; 8];
    tm_create.copy_from_slice(&hdr[16..24]);
    let mut tm_prev = [0u8; 8];
    tm_prev.copy_from_slice(&hdr[24..32]);
    let mut lgpos_ckpt = [0u8; 8];
    lgpos_ckpt.copy_from_slice(&hdr[640..648]);

    let ul_generation = rd_u32_le(hdr, 4);
    let cb_sector_size = rd_u16_le(hdr, 8) as u32;
    let cb_header = rd_u16_le(hdr, 10) as u32;
    let cb_file = rd_u16_le(hdr, 12) as u32;
    let cb_database_page_size = rd_u16_le(hdr, 14) as u32;
    let ul_version_major = rd_u32_le(hdr, 32);
    let ul_version_minor = rd_u32_le(hdr, 36);
    let ul_version_update_major = rd_u32_le(hdr, 40);
    let ul_flags = hdr[639] as u32;
    let ul_version_update_minor = rd_u32_le(hdr, 648);
    let checksum_prev_all = rd_u64_le(hdr, 653);

    match info_level {
        JET_LOG_INFO_MISC => {
            if cb_max as usize != size_of::<JetLogInfoMisc>() {
                return JET_errInvalidBufferSize;
            }
            if !valid_bytes(pv_result, size_of::<JetLogInfoMisc>(), true) {
                return JET_errInvalidParameter;
            }
            pv_result
                .cast::<JetLogInfoMisc>()
                .write_unaligned(JetLogInfoMisc {
                    ul_generation,
                    sign_log,
                    logtime_create: tm_create,
                    logtime_prev_gen: tm_prev,
                    ul_flags,
                    ul_version_major,
                    ul_version_minor,
                    ul_version_update: ul_version_update_major,
                    cb_sector_size,
                    cb_header,
                    cb_file,
                    cb_database_page_size,
                });
            JET_errSuccess
        }
        JET_LOG_INFO_MISC2 => {
            if cb_max as usize != size_of::<JetLogInfoMisc2>() {
                return JET_errInvalidBufferSize;
            }
            if !valid_bytes(pv_result, size_of::<JetLogInfoMisc2>(), true) {
                return JET_errInvalidParameter;
            }
            pv_result
                .cast::<JetLogInfoMisc2>()
                .write_unaligned(JetLogInfoMisc2 {
                    base: JetLogInfoMisc {
                        ul_generation,
                        sign_log,
                        logtime_create: tm_create,
                        logtime_prev_gen: tm_prev,
                        ul_flags,
                        ul_version_major,
                        ul_version_minor,
                        ul_version_update: ul_version_update_major,
                        cb_sector_size,
                        cb_header,
                        cb_file,
                        cb_database_page_size,
                    },
                    lgpos_checkpoint: lgpos_ckpt,
                });
            JET_errSuccess
        }
        JET_LOG_INFO_MISC3 => {
            if cb_max as usize != size_of::<JetLogInfoMisc3>() {
                return JET_errInvalidBufferSize;
            }
            if !valid_bytes(pv_result, size_of::<JetLogInfoMisc3>(), true) {
                return JET_errInvalidParameter;
            }
            pv_result
                .cast::<JetLogInfoMisc3>()
                .write_unaligned(JetLogInfoMisc3 {
                    ul_generation,
                    sign_log,
                    logtime_create: tm_create,
                    logtime_prev_gen: tm_prev,
                    ul_flags,
                    ul_version_major,
                    ul_version_update_major,
                    ul_version_update_minor,
                    cb_sector_size,
                    cb_header,
                    cb_file,
                    cb_database_page_size,
                    lgpos_checkpoint: lgpos_ckpt,
                    ul_version_minor_deprecated: ul_version_minor,
                    _pad: 0,
                    checksum_prev_log_all_segments: checksum_prev_all,
                });
            JET_errSuccess
        }
        _ => JET_errInvalidParameter,
    }
}

unsafe fn get_log_file_info_inner(
    sz_log: *const u8,
    pv_result: *mut c_void,
    cb_max: u32,
    info_level: u32,
    wide: bool,
) -> JET_ERR {
    if !matches!(
        info_level,
        JET_LOG_INFO_MISC | JET_LOG_INFO_MISC2 | JET_LOG_INFO_MISC3
    ) {
        return JET_errInvalidParameter;
    }
    if pv_result.is_null() {
        return JET_errInvalidParameter;
    }
    let log_win = jet_try!(database::filename(sz_log, wide));
    let log_host = jet_try!(storage::resolve_guest_path(&log_win));
    let bytes = jet_try!(storage::read_guest_file(&log_host));
    jet_try!(validate_lgfilehdr(&bytes));
    fill_log_info_from_hdr(&bytes[..4096], pv_result, cb_max, info_level)
}

pub unsafe extern "win64" fn JetGetLogFileInfoA(
    sz_log: LPCSTR,
    pv_result: *mut c_void,
    cb_max: u32,
    info_level: u32,
) -> JET_ERR {
    get_log_file_info_inner(sz_log, pv_result, cb_max, info_level, false)
}

pub unsafe extern "win64" fn JetGetLogFileInfoW(
    wsz_log: LPCWSTR,
    pv_result: *mut c_void,
    cb_max: u32,
    info_level: u32,
) -> JET_ERR {
    get_log_file_info_inner(wsz_log.cast(), pv_result, cb_max, info_level, true)
}

pub use self::JetGetLogFileInfoA as JetGetLogFileInfo;

// ---------------------------------------------------------------------------
// JetRemoveLogfile{A,W} (io.cxx:6432-6612)
// ---------------------------------------------------------------------------

fn possibly_zero_bkinfo(hdr: &mut [u8], bk_off: usize, type_off: usize, l_gen: i32) {
    // BKINFO.le_lgposMark.le_lGeneration is at +4 within the 24-byte BKINFO.
    if rd_i32_le(hdr, bk_off + 4) == l_gen {
        hdr[bk_off..bk_off + 24].fill(0);
        hdr[type_off..type_off + 4].fill(0);
    }
}

unsafe fn remove_logfile_inner(
    sz_database: *const u8,
    sz_logfile: *const u8,
    grbit: JET_GRBIT,
    wide: bool,
) -> JET_ERR {
    if grbit != 0 {
        return JET_errInvalidParameter;
    }
    let Ok(db_win) = database::filename(sz_database, wide) else {
        return JET_errInvalidParameter;
    };
    let Ok(log_win) = database::filename(sz_logfile, wide) else {
        return JET_errInvalidParameter;
    };
    let db_host = jet_try!(storage::resolve_guest_path(&db_win));
    let log_host = jet_try!(storage::resolve_guest_path(&log_win));

    let mut db_bytes = jet_try!(storage::read_guest_file(&db_host));
    let log_bytes = jet_try!(storage::read_guest_file(&log_host));
    jet_try!(validate_lgfilehdr(&log_bytes));

    if db_bytes.len() < 4096 {
        return JET_ERR_READ_VERIFY_FAILURE;
    }
    let page_size_field = rd_u32_le(&db_bytes, 236) as usize;
    let page_size = match page_size_field {
        0 => 4096,
        2048 | 4096 | 8192 | 16384 | 32768 => page_size_field,
        _ => return JET_ERR_READ_VERIFY_FAILURE,
    };
    if db_bytes.len() < page_size {
        return JET_ERR_READ_VERIFY_FAILURE;
    }

    // Read primary header; fall back to shadow header at offset page_size if needed.
    let mut hdr = db_bytes[..page_size].to_vec();
    if rd_u32_le(&hdr, 0) != checksum_old_format(&hdr) {
        if db_bytes.len() >= 2 * page_size {
            let shadow = &db_bytes[page_size..2 * page_size];
            if rd_u32_le(shadow, 0) == checksum_old_format(shadow) {
                hdr.copy_from_slice(shadow);
            } else {
                return JET_ERR_READ_VERIFY_FAILURE;
            }
        } else {
            return JET_ERR_READ_VERIFY_FAILURE;
        }
    }

    // Must be JET_dbstateDirtyShutdown (2) and share the 28-byte signLog.
    if rd_u32_le(&hdr, 52) != 2 || hdr[108..136] != log_bytes[44..72] {
        return JET_errInvalidParameter;
    }

    let l_gen = rd_i32_le(&log_bytes, 4);
    let gen_max_committed = rd_i32_le(&hdr, 416);
    let gen_max_required = rd_i32_le(&hdr, 300);

    if l_gen > gen_max_committed {
        return JET_errSuccess;
    }
    if l_gen < gen_max_committed || l_gen <= gen_max_required {
        return JET_errInvalidParameter;
    }

    // Clear any backup marks referencing the removed generation.
    possibly_zero_bkinfo(&mut hdr, 136, 356, l_gen); // bkinfoFullPrev
    possibly_zero_bkinfo(&mut hdr, 160, 360, l_gen); // bkinfoIncPrev
    possibly_zero_bkinfo(&mut hdr, 420, 468, l_gen); // bkinfoCopyPrev
    possibly_zero_bkinfo(&mut hdr, 444, 472, l_gen); // bkinfoDiffPrev

    // Decrement le_lGenMaxCommitted, clear le_lGenRecovering and logtimeGenMaxCreate.
    hdr[416..420].copy_from_slice(&(gen_max_committed - 1).to_le_bytes());
    hdr[536..540].fill(0);
    hdr[348..356].fill(0);

    let new_csum = checksum_old_format(&hdr);
    hdr[0..4].copy_from_slice(&new_csum.to_le_bytes());

    db_bytes[..page_size].copy_from_slice(&hdr);
    if db_bytes.len() >= 2 * page_size {
        db_bytes[page_size..2 * page_size].copy_from_slice(&hdr);
    }
    jet_try!(storage::write_guest_file(&db_host, &db_bytes));
    JET_errSuccess
}

pub unsafe extern "win64" fn JetRemoveLogfileA(
    sz_database: LPCSTR,
    sz_logfile: LPCSTR,
    grbit: JET_GRBIT,
) -> JET_ERR {
    remove_logfile_inner(sz_database, sz_logfile, grbit, false)
}

pub unsafe extern "win64" fn JetRemoveLogfileW(
    wsz_database: LPCWSTR,
    wsz_logfile: LPCWSTR,
    grbit: JET_GRBIT,
) -> JET_ERR {
    remove_logfile_inner(wsz_database.cast(), wsz_logfile.cast(), grbit, true)
}

// ---------------------------------------------------------------------------
// JetGetDatabasePages (1-based slices of the page-aligned ESE0 image)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn JetGetDatabasePages(
    sesid: JET_SESID,
    dbid: JET_DBID,
    pgno_start: u32,
    cpg: u32,
    pv: *mut c_void,
    cb: u32,
    pcb_actual: *mut u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if grbit != 0 {
        return JET_errInvalidGrbit;
    }
    if pgno_start < 1
        || (cpg as i32) < 0
        || pgno_start.checked_add(cpg).is_none_or(|end| end > PGNO_SYS_MAX)
        || !valid_array(pcb_actual, 1, true)
        || (cb != 0 && pv.is_null())
        || (pv as usize) % 4096 != 0
    {
        return JET_errInvalidParameter;
    }

    let (page_size, encoded) = {
        let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let db = jet_try!(st.database(sesid, dbid));
        (db.space.page_size.max(4096) as usize, storage::encode_database(db))
    };

    let Some(needed) = (cpg as usize).checked_mul(page_size) else {
        return JET_errInvalidParameter;
    };
    if (cb as usize) < needed {
        return JET_errBufferTooSmall;
    }
    if needed > 0 && !valid_bytes(pv, needed, true) {
        return JET_errInvalidParameter;
    }

    let start_off = (pgno_start as usize - 1).saturating_mul(page_size);
    let avail = encoded.len().saturating_sub(start_off);
    let copy_pages = (avail / page_size).min(cpg as usize);
    let copy_bytes = copy_pages * page_size;
    if copy_bytes > 0 {
        std::ptr::copy_nonoverlapping(
            encoded.as_ptr().add(start_off),
            pv.cast::<u8>(),
            copy_bytes,
        );
        maintenance::record_read(copy_pages as u32);
    }
    pcb_actual.write_unaligned(copy_bytes as u32);
    JET_errSuccess
}

// ---------------------------------------------------------------------------
// Offline Incremental Reseed & Page Patching on ESE0 images
// (JetBeginDatabaseIncrementalReseed*, JetPatchDatabasePages*, JetEndDatabaseIncrementalReseed*)
// ---------------------------------------------------------------------------

pub(super) struct ReseedSession {
    win_path: String,
    page_size: usize,
    data: Vec<u8>,
    #[allow(dead_code)]
    gen_first_diverged: u32,
}

unsafe fn begin_inc_reseed_inner(
    instance: JET_INSTANCE,
    sz_database: *const u8,
    gen_first_diverged: u32,
    grbit: JET_GRBIT,
    wide: bool,
) -> JET_ERR {
    if grbit & !JET_BIT_BEGIN_INC_RESEED_PATCH_RBS != 0 {
        return JET_errInvalidGrbit;
    }
    let win_path = jet_try!(database::filename(sz_database, wide));
    let db_key = win_path.to_ascii_uppercase();

    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst_id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    if st.instances[&inst_id].reseed_sessions.contains_key(&db_key) {
        return JET_errSuccess;
    }
    if st.in_use(inst_id, &db_key)
        || st.instances[&inst_id]
            .databases
            .get(&db_key)
            .is_some_and(|db| db.attached)
    {
        return JET_ERR_DATABASE_IN_USE;
    }

    let (page_size, data) = if let Some(host) = crate::path::to_host(&win_path) {
        if host.is_file() {
            let bytes = jet_try!(storage::read_guest_file(&host));
            let mut tmp_id = 1usize;
            let db = jet_try!(storage::decode_database(&bytes, win_path.clone(), &mut tmp_id));
            (db.space.page_size.max(4096) as usize, bytes)
        } else if let Some(db) = st.instances[&inst_id].databases.get(&db_key) {
            (db.space.page_size.max(4096) as usize, storage::encode_database(db))
        } else {
            return JET_errFileNotFound;
        }
    } else if let Some(db) = st.instances[&inst_id].databases.get(&db_key) {
        (db.space.page_size.max(4096) as usize, storage::encode_database(db))
    } else {
        return JET_errFileNotFound;
    };

    st.instances.get_mut(&inst_id).unwrap().reseed_sessions.insert(
        db_key,
        ReseedSession {
            win_path,
            page_size,
            data,
            gen_first_diverged,
        },
    );
    JET_errSuccess
}

pub unsafe extern "win64" fn JetBeginDatabaseIncrementalReseedA(
    instance: JET_INSTANCE,
    sz_database: LPCSTR,
    gen_first_diverged: u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    begin_inc_reseed_inner(instance, sz_database, gen_first_diverged, grbit, false)
}

pub unsafe extern "win64" fn JetBeginDatabaseIncrementalReseedW(
    instance: JET_INSTANCE,
    wsz_database: LPCWSTR,
    gen_first_diverged: u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    begin_inc_reseed_inner(instance, wsz_database.cast(), gen_first_diverged, grbit, true)
}

pub use self::JetBeginDatabaseIncrementalReseedA as JetBeginDatabaseIncrementalReseed;

#[allow(clippy::too_many_arguments)]
unsafe fn patch_database_pages_inner(
    instance: JET_INSTANCE,
    sz_database: *const u8,
    pgno_start: u32,
    cpg: u32,
    pv: *const c_void,
    cb: u32,
    grbit: JET_GRBIT,
    wide: bool,
) -> JET_ERR {
    if grbit & !(JET_BIT_TEST_UNINIT_SHRUNK_PAGE | JET_BIT_PATCHING_CORRUPT_PAGE) != 0 {
        return JET_errInvalidGrbit;
    }
    if pgno_start < 1
        || (cpg as i32) < 0
        || pgno_start.checked_add(cpg).is_none_or(|end| end > PGNO_SYS_MAX)
        || (cb != 0 && pv.is_null())
    {
        return JET_errInvalidParameter;
    }
    let win_path = jet_try!(database::filename(sz_database, wide));
    let db_key = win_path.to_ascii_uppercase();

    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst_id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let Some(session) = st
        .instances
        .get_mut(&inst_id)
        .unwrap()
        .reseed_sessions
        .get_mut(&db_key)
    else {
        return JET_ERR_DATABASE_INVALID_INCREMENTAL_RESEED;
    };

    let page_size = session.page_size;
    let Some(needed) = (cpg as usize).checked_mul(page_size) else {
        return JET_errInvalidParameter;
    };
    if (grbit & JET_BIT_TEST_UNINIT_SHRUNK_PAGE) == 0 && (cb as usize) < needed {
        return JET_errInvalidParameter;
    }
    if needed == 0 {
        return JET_errSuccess;
    }
    if !valid_bytes(pv, needed, false) {
        return JET_errInvalidParameter;
    }
    let Some(start_off) = (pgno_start as usize - 1).checked_mul(page_size) else {
        return JET_errInvalidParameter;
    };
    let Some(end_off) = start_off.checked_add(needed) else {
        return JET_errInvalidParameter;
    };
    if end_off > MAX_PATCH_BYTES {
        return JET_errOutOfMemory;
    }
    if session.data.len() < end_off {
        session.data.resize(end_off, 0);
    }
    let src = std::slice::from_raw_parts(pv.cast::<u8>(), needed);
    session.data[start_off..end_off].copy_from_slice(src);
    JET_errSuccess
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn JetPatchDatabasePagesA(
    instance: JET_INSTANCE,
    sz_database: LPCSTR,
    pgno_start: u32,
    cpg: u32,
    pv: *const c_void,
    cb: u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    patch_database_pages_inner(instance, sz_database, pgno_start, cpg, pv, cb, grbit, false)
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn JetPatchDatabasePagesW(
    instance: JET_INSTANCE,
    wsz_database: LPCWSTR,
    pgno_start: u32,
    cpg: u32,
    pv: *const c_void,
    cb: u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    patch_database_pages_inner(
        instance,
        wsz_database.cast(),
        pgno_start,
        cpg,
        pv,
        cb,
        grbit,
        true,
    )
}

pub use self::JetPatchDatabasePagesA as JetPatchDatabasePages;

unsafe fn end_inc_reseed_inner(
    instance: JET_INSTANCE,
    sz_database: *const u8,
    gen_min_required: u32,
    gen_first_diverged: u32,
    gen_max_required: u32,
    grbit: JET_GRBIT,
    wide: bool,
) -> JET_ERR {
    if grbit & !JET_BIT_END_INC_RESEED_CANCEL != 0 {
        return JET_errInvalidGrbit;
    }
    let win_path = jet_try!(database::filename(sz_database, wide));
    let db_key = win_path.to_ascii_uppercase();

    if grbit == JET_BIT_END_INC_RESEED_CANCEL {
        if gen_min_required != 0 || gen_first_diverged != 0 || gen_max_required != 0 {
            return JET_errInvalidParameter;
        }
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(inst_id) = st.resolve_instance(instance) else {
            return JET_errInvalidInstance;
        };
        if st
            .instances
            .get_mut(&inst_id)
            .unwrap()
            .reseed_sessions
            .remove(&db_key)
            .is_none()
        {
            return JET_ERR_DATABASE_INVALID_INCREMENTAL_RESEED;
        }
        return JET_errSuccess;
    }

    if gen_min_required < 1
        || gen_max_required < gen_min_required
        || gen_first_diverged < gen_min_required
    {
        return JET_errInvalidParameter;
    }

    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst_id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let Some(session) = st
        .instances
        .get(&inst_id)
        .unwrap()
        .reseed_sessions
        .get(&db_key)
    else {
        return JET_ERR_DATABASE_INVALID_INCREMENTAL_RESEED;
    };

    let mut next_id = st.next_tableid;
    let decoded = jet_try!(storage::decode_database(
        &session.data,
        session.win_path.clone(),
        &mut next_id,
    ));
    let out_bytes = session.data.clone();
    let out_path = session.win_path.clone();

    if let Some(host) = crate::path::to_host(&out_path) {
        jet_try!(storage::write_guest_file(&host, &out_bytes));
    }

    st.next_tableid = next_id;
    let inst = st.instances.get_mut(&inst_id).unwrap();
    inst.reseed_sessions.remove(&db_key);
    let catalog = Arc::make_mut(&mut inst.databases);
    if catalog.contains_key(&db_key) {
        catalog.insert(db_key, decoded);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetEndDatabaseIncrementalReseedA(
    instance: JET_INSTANCE,
    sz_database: LPCSTR,
    gen_min_required: u32,
    gen_first_diverged: u32,
    gen_max_required: u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    end_inc_reseed_inner(
        instance,
        sz_database,
        gen_min_required,
        gen_first_diverged,
        gen_max_required,
        grbit,
        false,
    )
}

pub unsafe extern "win64" fn JetEndDatabaseIncrementalReseedW(
    instance: JET_INSTANCE,
    wsz_database: LPCWSTR,
    gen_min_required: u32,
    gen_first_diverged: u32,
    gen_max_required: u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    end_inc_reseed_inner(
        instance,
        wsz_database.cast(),
        gen_min_required,
        gen_first_diverged,
        gen_max_required,
        grbit,
        true,
    )
}

pub use self::JetEndDatabaseIncrementalReseedA as JetEndDatabaseIncrementalReseed;

// ---------------------------------------------------------------------------
// JetDBUtilities{,A,W} (esentutl dispatcher, jethdr.w:262-459, dbutil.cxx)
// ---------------------------------------------------------------------------

fn verify_ese0_db(db: &JetDatabase) -> Result<(), i32> {
    for tbl in db.tables.values() {
        for idx in &tbl.indexes {
            for part in &idx.parts {
                tbl.column(part.id)?;
            }
        }
    }
    Ok(())
}

fn load_db_for_util(sesid: JET_SESID, win_path: &str) -> Result<JetDatabase, i32> {
    let key = win_path.to_ascii_uppercase();
    {
        let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        if sesid != 0 && sesid != JET_sesidNil {
            if let Ok(cat) = st.catalog(sesid) {
                if let Some(db) = cat.get(&key) {
                    return Ok(db.clone());
                }
            }
        }
    }
    let host = storage::resolve_guest_path(win_path)?;
    let bytes = storage::read_guest_file(&host)?;
    let mut next_id = 1usize;
    storage::decode_database(&bytes, win_path.to_string(), &mut next_id)
}

unsafe fn dbutilities_inner(pdbutil: *mut c_void, wide: bool) -> JET_ERR {
    if !valid_bytes(pdbutil, JET_DBUTIL_SIZE, false) {
        return JET_errInvalidParameter;
    }
    let hdr = pdbutil.cast::<JetDbUtilHeader>().read_unaligned();
    if hdr.cb_struct as usize != JET_DBUTIL_SIZE || hdr.op > OP_DBUTIL_MAX {
        return JET_errInvalidParameter;
    }
    let union_ptr = pdbutil.cast::<u8>().add(size_of::<JetDbUtilHeader>());

    match hdr.op {
        OP_DBUTIL_CONSISTENCY => {
            let legacy = union_ptr.cast::<JetDbUtilLegacy>().read_unaligned();
            let win_path = jet_try!(database::filename(legacy.sz_database as *const u8, wide));
            let db = jet_try!(load_db_for_util(hdr.sesid, &win_path));
            jet_try!(verify_ese0_db(&db));
            JET_errSuccess
        }
        OP_DBUTIL_DB_DEFRAGMENT => {
            let legacy = union_ptr.cast::<JetDbUtilLegacy>().read_unaligned();
            let src_win = jet_try!(database::filename(legacy.sz_database as *const u8, wide));
            let dst_win = if legacy.sz_backup == 0 {
                src_win.clone()
            } else {
                jet_try!(database::filename(legacy.sz_backup as *const u8, wide))
            };
            let mut db = jet_try!(load_db_for_util(hdr.sesid, &src_win));
            let payload = db.payload_size();
            db.path = dst_win.clone();
            db.attached = false;
            db.read_only = false;
            db.space.compact(payload);
            let encoded = storage::encode_database(&db);
            if let Some(host) = crate::path::to_host(&dst_win) {
                jet_try!(storage::write_guest_file(&host, &encoded));
            }
            if hdr.sesid != 0 && hdr.sesid != JET_sesidNil {
                let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
                if let Ok(cat) = st.catalog_mut(hdr.sesid) {
                    let dst_key = dst_win.to_ascii_uppercase();
                    if let Some(existing) = cat.get_mut(&dst_key) {
                        existing.space = db.space;
                    }
                }
            }
            JET_errSuccess
        }
        OP_DBUTIL_CHECKSUM_LOG_FROM_MEMORY => {
            let arg = union_ptr.cast::<JetDbUtilChecksumLog>().read_unaligned();
            if arg.pv_buffer == 0 || arg.cb_buffer < 4096 {
                return JET_errInvalidParameter;
            }
            let cb = arg.cb_buffer as usize;
            if !valid_bytes(arg.pv_buffer as *const c_void, cb, false) {
                return JET_errInvalidParameter;
            }
            let buf = std::slice::from_raw_parts(arg.pv_buffer as *const u8, cb);
            jet_try!(validate_lgfilehdr(buf));
            JET_errSuccess
        }
        OP_DBUTIL_DUMP_SPACE_CATEGORY => {
            let opt = union_ptr.cast::<JetDbUtilSpaceCat>().read_unaligned();
            let win_path = jet_try!(database::filename(opt.sz_database as *const u8, wide));
            if opt.pgno_first == 0 || opt.pgno_first > opt.pgno_last {
                return JET_errInvalidParameter;
            }
            if !callbacks::valid_callback(opt.pfn_space_cat_callback) {
                return JET_errInvalidParameter;
            }
            let db = jet_try!(load_db_for_util(hdr.sesid, &win_path));
            let total_pages = db.space.reserved().max(1);
            let used_pages = db.space.used_pages(db.payload_size()).max(1);
            let last = opt.pgno_last.min(total_pages);
            for pgno in opt.pgno_first..=last {
                let flags = if pgno == 1 {
                    SPCATF_ROOT
                } else if pgno <= used_pages {
                    SPCATF_STRICTLY_LEAF
                } else {
                    SPCATF_AVAILABLE
                };
                let _ = crate::call_guest8(
                    opt.pfn_space_cat_callback,
                    pgno as u64,
                    1, // objid
                    flags as u64,
                    opt.pv_context as u64,
                    0,
                    0,
                    0,
                    0,
                );
            }
            JET_errSuccess
        }
        _ => JET_errFeatureNotAvailable,
    }
}

pub unsafe extern "win64" fn JetDBUtilitiesA(pdbutil: *mut c_void) -> JET_ERR {
    dbutilities_inner(pdbutil, false)
}

pub unsafe extern "win64" fn JetDBUtilitiesW(pdbutil: *mut c_void) -> JET_ERR {
    dbutilities_inner(pdbutil, true)
}

pub use self::JetDBUtilitiesA as JetDBUtilities;

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};

    fn make_test_lgfilehdr(l_gen: i32, sig_seed: u32) -> Vec<u8> {
        let mut hdr = vec![0u8; 4096];
        hdr[4..8].copy_from_slice(&l_gen.to_le_bytes());
        hdr[8..10].copy_from_slice(&512u16.to_le_bytes()); // cbSec
        hdr[10..12].copy_from_slice(&2u16.to_le_bytes()); // csecHeader
        hdr[12..14].copy_from_slice(&2048u16.to_le_bytes()); // csecLGFile
        hdr[14..16].copy_from_slice(&4096u16.to_le_bytes()); // cbPageSize
        hdr[16..24].copy_from_slice(&[1, 2, 3, 4, 5, 126, 0, 0]);
        hdr[24..32].copy_from_slice(&[9, 8, 7, 6, 5, 125, 0, 0]);
        hdr[32..36].copy_from_slice(&6u32.to_le_bytes()); // ulMajor
        hdr[36..40].copy_from_slice(&3704u32.to_le_bytes()); // ulMinor
        hdr[40..44].copy_from_slice(&20u32.to_le_bytes()); // ulUpdateMajor
        hdr[44..48].copy_from_slice(&sig_seed.to_le_bytes());
        hdr[56..60].copy_from_slice(b"HOST");
        hdr[639] = 0x02; // fLGFlags
        hdr[640..648].copy_from_slice(&[0x10, 0, 0x20, 0, 5, 0, 0, 0]); // lgposCheckpoint
        hdr[648..652].copy_from_slice(&7u32.to_le_bytes()); // ulUpdateMinor
        hdr[653..661].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
        hdr[667..671].copy_from_slice(&3u32.to_le_bytes()); // JET_filetypeLog
        let cs = checksum_old_format(&hdr);
        hdr[0..4].copy_from_slice(&cs.to_le_bytes());
        hdr
    }

    #[test]
    fn page_info_validates_old_and_new_ecc_checksums_and_single_bit_correction() {
        unsafe {
            // Allocate page-aligned buffer for 2 pages (8192 bytes)
            let layout = std::alloc::Layout::from_size_align(8192, 4096).unwrap();
            let raw = std::alloc::alloc_zeroed(layout);
            assert!(!raw.is_null());

            // Page 0: zeroed uninitialized page
            // Page 1: new-format ECC database page (pgno = 7)
            let p1 = std::slice::from_raw_parts_mut(raw.add(4096), 4096);
            p1[8..16].copy_from_slice(&0x1234_5678u64.to_le_bytes()); // dbtimeDirtied
            p1[36..40].copy_from_slice(&PAGE_FLAG_NEW_CHECKSUM_FORMAT.to_le_bytes());
            p1[100..108].copy_from_slice(b"ESEPAGE!");
            let ecc_cs = checksum_new_format(p1, 7, true);
            p1[0..8].copy_from_slice(&ecc_cs.to_le_bytes());

            let mut infos = [
                JetPageInfo {
                    pgno: 1,
                    flags_bits: 0,
                    checksum_actual: 0,
                    checksum_expected: 0,
                    dbtime: 0,
                    structure_checksum: 0,
                    flags: 0,
                },
                JetPageInfo {
                    pgno: 7,
                    flags_bits: 0,
                    checksum_actual: 0,
                    checksum_expected: 0,
                    dbtime: 0,
                    structure_checksum: 0,
                    flags: 0,
                },
            ];
            assert_eq!(
                JetGetPageInfo(
                    raw.cast(),
                    8192,
                    infos.as_mut_ptr().cast(),
                    (2 * size_of::<JetPageInfo>()) as u32,
                    0,
                    JET_PAGE_INFO,
                ),
                0
            );
            assert_eq!(infos[0].flags_bits, 0);
            assert_eq!(infos[0].dbtime, DBTIME_INVALID);
            assert_eq!(infos[1].flags_bits, 1);
            assert_eq!(infos[1].checksum_actual, ecc_cs);
            assert_eq!(infos[1].checksum_expected, ecc_cs);
            assert_eq!(infos[1].dbtime, 0x1234_5678);

            // Flip 1 bit -> JET_errReadVerifyFailure with fCorrectableError = 1
            p1[100] ^= 0x04;
            let mut info2: [JetPageInfo2; 2] = std::mem::zeroed();
            info2[0].page_info.pgno = 1;
            info2[1].page_info.pgno = 7;
            assert_eq!(
                JetGetPageInfo2(
                    raw.cast(),
                    8192,
                    info2.as_mut_ptr().cast(),
                    (2 * size_of::<JetPageInfo2>()) as u32,
                    JET_BIT_PAGE_INFO_NO_STRUCTURE_CHECKSUM,
                    JET_PAGE_INFO2,
                ),
                JET_ERR_READ_VERIFY_FAILURE
            );
            assert_eq!(info2[1].page_info.flags_bits, 3); // initialized | correctable
            // In-place ECC correction restored the flipped bit
            assert_eq!(p1[100], b'E');

            // Negative checks: misaligned pvPages, unsupported info level on JetGetPageInfo
            assert_eq!(
                JetGetPageInfo(
                    raw.add(16).cast(),
                    4096,
                    infos.as_mut_ptr().cast(),
                    size_of::<JetPageInfo>() as u32,
                    0,
                    JET_PAGE_INFO,
                ),
                JET_errInvalidParameter
            );
            assert_eq!(
                JetGetPageInfo(
                    raw.cast(),
                    4096,
                    infos.as_mut_ptr().cast(),
                    size_of::<JetPageInfo>() as u32,
                    0,
                    JET_PAGE_INFO2,
                ),
                JET_errInvalidParameter
            );

            std::alloc::dealloc(raw, layout);
        }
    }

    #[test]
    fn log_file_info_and_remove_logfile_validate_and_update_binary_headers() {
        let tmp = std::env::temp_dir().join(format!(
            "esent_log_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        crate::path::add_mount("E:\\EsentLog", &tmp);

        let log_hdr = make_test_lgfilehdr(5, 0xCAFE_BABE);
        std::fs::write(tmp.join("edb00005.log"), &log_hdr).unwrap();

        // Build a minimal 2-page dirty-shutdown binary DBFILEHDR matching signLog
        let mut db_file = vec![0u8; 8192];
        db_file[52..56].copy_from_slice(&2u32.to_le_bytes()); // JET_dbstateDirtyShutdown
        db_file[108..136].copy_from_slice(&log_hdr[44..72]); // signLog
        db_file[140..144].copy_from_slice(&5i32.to_le_bytes()); // bkinfoFullPrev gen=5
        db_file[236..240].copy_from_slice(&4096u32.to_le_bytes()); // cbPageSize
        db_file[300..304].copy_from_slice(&3i32.to_le_bytes()); // lGenMaxRequired
        db_file[348..356].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]); // logtimeGenMaxCreate
        db_file[416..420].copy_from_slice(&5i32.to_le_bytes()); // lGenMaxCommitted
        db_file[536..540].copy_from_slice(&5i32.to_le_bytes()); // lGenRecovering
        let db_cs = checksum_old_format(&db_file[..4096]);
        db_file[0..4].copy_from_slice(&db_cs.to_le_bytes());
        let first_page = db_file[..4096].to_vec();
        db_file[4096..8192].copy_from_slice(&first_page);
        std::fs::write(tmp.join("dirty.edb"), &db_file).unwrap();

        unsafe {
            let mut m3: JetLogInfoMisc3 = std::mem::zeroed();
            assert_eq!(
                JetGetLogFileInfoA(
                    b"E:\\EsentLog\\edb00005.log\0".as_ptr(),
                    (&mut m3 as *mut JetLogInfoMisc3).cast(),
                    size_of::<JetLogInfoMisc3>() as u32,
                    JET_LOG_INFO_MISC3,
                ),
                0
            );
            assert_eq!(m3.ul_generation, 5);
            assert_eq!(m3.ul_version_major, 6);
            assert_eq!(m3.ul_version_update_major, 20);
            assert_eq!(m3.ul_version_update_minor, 7);
            assert_eq!(m3.ul_version_minor_deprecated, 3704);
            assert_eq!(m3.checksum_prev_log_all_segments, 0x1122_3344_5566_7788);

            // Wrong buffer size -> JET_errInvalidBufferSize
            assert_eq!(
                JetGetLogFileInfoA(
                    b"E:\\EsentLog\\edb00005.log\0".as_ptr(),
                    (&mut m3 as *mut JetLogInfoMisc3).cast(),
                    16,
                    JET_LOG_INFO_MISC,
                ),
                JET_errInvalidBufferSize
            );

            // Remove logfile 5 from dirty.edb -> decrements lGenMaxCommitted to 4
            assert_eq!(
                JetRemoveLogfileA(
                    b"E:\\EsentLog\\dirty.edb\0".as_ptr(),
                    b"E:\\EsentLog\\edb00005.log\0".as_ptr(),
                    0,
                ),
                0
            );
            let updated = std::fs::read(tmp.join("dirty.edb")).unwrap();
            assert_eq!(rd_i32_le(&updated, 416), 4);
            assert_eq!(rd_i32_le(&updated, 536), 0);
            assert_eq!(rd_i32_le(&updated, 140), 0);
            assert_eq!(rd_u32_le(&updated, 0), checksum_old_format(&updated[..4096]));
            assert_eq!(&updated[..4096], &updated[4096..8192]);

            // Removing gen 5 again (> max committed 4) is a benign success per io.cxx:6546
            let w_db = to_wide_z("E:\\EsentLog\\dirty.edb");
            let w_log = to_wide_z("E:\\EsentLog\\edb00005.log");
            assert_eq!(JetRemoveLogfileW(w_db.as_ptr(), w_log.as_ptr(), 0), 0);
            // Non-zero grbit rejected
            assert_eq!(
                JetRemoveLogfileW(w_db.as_ptr(), w_log.as_ptr(), 1),
                JET_errInvalidParameter
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    static SPCAT_PAGES: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn spcat_cb(
        pgno: u32,
        _objid: u32,
        flags: u32,
        ctx: *mut c_void,
    ) {
        if pgno >= 1 && flags != 0 && ctx as usize == 0xCAFE {
            SPCAT_PAGES.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn get_pages_incremental_reseed_patch_and_dbutilities_round_trip() {
        let tmp = std::env::temp_dir().join(format!(
            "esent_reseed_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        crate::path::add_mount("E:\\EsentReseed", &tmp);

        unsafe {
            let mut inst = JET_instanceNil;
            assert_eq!(JetCreateInstanceA(&mut inst, b"ReseedInst\0".as_ptr()), 0);
            assert_eq!(JetInit(&mut inst), 0);
            let mut sid = JET_sesidNil;
            assert_eq!(JetBeginSessionA(inst, &mut sid, null(), null()), 0);

            // Create DB1 with value 111 and DB2 with value 222
            let p1 = b"E:\\EsentReseed\\db1.edb\0";
            let p2 = b"E:\\EsentReseed\\db2.edb\0";
            let mut db1 = 0u32;
            let mut db2 = 0u32;
            assert_eq!(JetCreateDatabaseA(sid, p1.as_ptr(), null(), &mut db1, 0), 0);
            assert_eq!(JetCreateDatabaseA(sid, p2.as_ptr(), null(), &mut db2, 0), 0);

            let def = JET_COLUMNDEF {
                cbStruct: 28,
                columnid: 0,
                coltyp: 4,
                wCountry: 0,
                langid: 0,
                cp: 0,
                wCollate: 0,
                cbMax: 4,
                grbit: COLUMN_FIXED,
            };
            for &(db, val) in &[(db1, 111u32), (db2, 222u32)] {
                let mut tid = 0usize;
                let mut cid = 0u32;
                assert_eq!(JetCreateTableA(sid, db, b"T\0".as_ptr(), 0, 80, &mut tid), 0);
                assert_eq!(JetAddColumnA(sid, tid, b"V\0".as_ptr(), &def, null(), 0, &mut cid), 0);
                assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), 0);
                assert_eq!(JetSetColumn(sid, tid, cid, (&val as *const u32).cast(), 4, 0, null()), 0);
                assert_eq!(JetUpdate(sid, tid, null_mut(), 0, null_mut()), 0);
                assert_eq!(JetCloseTable(sid, tid), 0);
            }

            // Read DB2 pages via JetGetDatabasePages
            let layout = std::alloc::Layout::from_size_align(16384, 4096).unwrap();
            let page_buf = std::alloc::alloc_zeroed(layout);
            let mut actual = 0u32;
            assert_eq!(
                JetGetDatabasePages(sid, db2, 1, 4, page_buf.cast(), 16384, &mut actual, 0),
                0
            );
            assert!(actual >= 4096 && actual % 4096 == 0);
            let n_pages = actual / 4096;

            // Close & detach DB1 so incremental reseed can patch it
            assert_eq!(JetCloseDatabase(sid, db1, 0), 0);
            assert_eq!(JetDetachDatabaseA(sid, p1.as_ptr()), 0);

            // Patch without begin fails with -1227
            assert_eq!(
                JetPatchDatabasePagesA(inst, p1.as_ptr(), 1, n_pages, page_buf.cast(), actual, 0),
                JET_ERR_DATABASE_INVALID_INCREMENTAL_RESEED
            );

            // Begin -> Patch -> Cancel leaves DB1 untouched
            assert_eq!(JetBeginDatabaseIncrementalReseedA(inst, p1.as_ptr(), 1, 0), 0);
            assert_eq!(
                JetPatchDatabasePagesA(inst, p1.as_ptr(), 1, n_pages, page_buf.cast(), actual, 0),
                0
            );
            assert_eq!(
                JetEndDatabaseIncrementalReseedA(inst, p1.as_ptr(), 1, 0, 0, JET_BIT_END_INC_RESEED_CANCEL),
                JET_errInvalidParameter
            );
            assert_eq!(
                JetEndDatabaseIncrementalReseedA(inst, p1.as_ptr(), 0, 0, 0, JET_BIT_END_INC_RESEED_CANCEL),
                0
            );

            // Begin -> Patch -> Complete replaces DB1 contents with DB2's pages
            assert_eq!(JetBeginDatabaseIncrementalReseedA(inst, p1.as_ptr(), 1, 0), 0);
            assert_eq!(
                JetPatchDatabasePagesA(inst, p1.as_ptr(), 1, n_pages, page_buf.cast(), actual, 0),
                0
            );
            assert_eq!(
                JetEndDatabaseIncrementalReseedA(inst, p1.as_ptr(), 1, 1, 2, 0),
                0
            );

            // Re-attach DB1 and verify value 222!
            assert_eq!(JetAttachDatabaseA(sid, p1.as_ptr(), 0), 0);
            assert_eq!(JetOpenDatabaseA(sid, p1.as_ptr(), null(), &mut db1, 0), 0);
            let mut tid = 0usize;
            assert_eq!(JetOpenTableA(sid, db1, b"T\0".as_ptr(), null(), 0, 0, &mut tid), 0);
            assert_eq!(JetMove(sid, tid, JET_MoveFirst, 0), 0);
            let mut out_val = 0u32;
            let mut out_cb = 0u32;
            assert_eq!(
                JetRetrieveColumn(sid, tid, 1, (&mut out_val as *mut u32).cast(), 4, &mut out_cb, 0, null_mut()),
                0
            );
            assert_eq!(out_val, 222);
            assert_eq!(JetCloseTable(sid, tid), 0);

            // JetDBUtilitiesA: Consistency + SpaceCategory + ChecksumLogFromMemory
            let mut util_raw = [0u8; JET_DBUTIL_SIZE];
            let hdr = JetDbUtilHeader {
                cb_struct: JET_DBUTIL_SIZE as u32,
                _pad0: 0,
                sesid: sid,
                dbid: 0,
                _pad1: 0,
                tableid: 0,
                op: OP_DBUTIL_CONSISTENCY,
                edbdump: 0,
                grbit_options: 0,
                _pad2: 0,
            };
            util_raw.as_mut_ptr().cast::<JetDbUtilHeader>().write_unaligned(hdr);
            let mut legacy: JetDbUtilLegacy = std::mem::zeroed();
            legacy.sz_database = p1.as_ptr() as usize;
            util_raw.as_mut_ptr().add(48).cast::<JetDbUtilLegacy>().write_unaligned(legacy);
            assert_eq!(JetDBUtilitiesA(util_raw.as_mut_ptr().cast()), 0);

            // SpaceCategory callback test
            let cb_addr = spcat_cb as *const () as usize;
            crate::register_native_va(cb_addr as u64, cb_addr);
            SPCAT_PAGES.store(0, Ordering::SeqCst);
            let mut hdr_sp = hdr;
            hdr_sp.op = OP_DBUTIL_DUMP_SPACE_CATEGORY;
            util_raw.as_mut_ptr().cast::<JetDbUtilHeader>().write_unaligned(hdr_sp);
            let opt = JetDbUtilSpaceCat {
                sz_database: p1.as_ptr() as usize,
                pgno_first: 1,
                pgno_last: 5,
                pfn_space_cat_callback: cb_addr,
                pv_context: 0xCAFE,
            };
            util_raw.as_mut_ptr().add(48).cast::<JetDbUtilSpaceCat>().write_unaligned(opt);
            assert_eq!(JetDBUtilitiesA(util_raw.as_mut_ptr().cast()), 0);
            assert_eq!(SPCAT_PAGES.load(Ordering::SeqCst), 5);

            // ChecksumLogFromMemory test (valid & corrupt)
            let mut log_buf = make_test_lgfilehdr(9, 0x1234);
            let mut hdr_lg = hdr;
            hdr_lg.op = OP_DBUTIL_CHECKSUM_LOG_FROM_MEMORY;
            util_raw.as_mut_ptr().cast::<JetDbUtilHeader>().write_unaligned(hdr_lg);
            let lg_opt = JetDbUtilChecksumLog {
                sz_log: 0,
                sz_base: 0,
                pv_buffer: log_buf.as_ptr() as usize,
                cb_buffer: 4096,
                _pad: 0,
            };
            util_raw.as_mut_ptr().add(48).cast::<JetDbUtilChecksumLog>().write_unaligned(lg_opt);
            assert_eq!(JetDBUtilitiesA(util_raw.as_mut_ptr().cast()), 0);
            log_buf[100] ^= 0xFF;
            assert_eq!(
                JetDBUtilitiesA(util_raw.as_mut_ptr().cast()),
                JET_ERR_LOG_FILE_CORRUPT
            );

            std::alloc::dealloc(page_buf, layout);
            assert_eq!(JetCloseDatabase(sid, db1, 0), 0);
            assert_eq!(JetCloseDatabase(sid, db2, 0), 0);
            assert_eq!(JetEndSession(sid, 0), 0);
            assert_eq!(JetTerm(inst), 0);
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
