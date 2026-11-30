//! msls31.dll: Microsoft Line Services 3.1 context, line, subline, coordinate
//! transform, and layout entry points.
//!
//! Ported from Wine 11.23 dlls/msls31/ (LGPL-2.1-or-later).

use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

type LsErr = i32;

const LSERR_NONE: LsErr = 0;
const LSERR_NULL_OUTPUT_PARAMETER: LsErr = -2;
const LSERR_INVALID_ARGUMENT: LsErr = -3;
const LSERR_INVALID_CONTEXT: LsErr = -4;
const LSERR_INVALID_LINE: LsErr = -5;
const LSERR_INVALID_DNODE: LsErr = -6;
const LSERR_INVALID_DEVICE_RESOLUTION: LsErr = -7;
const LSERR_NOT_IMPLEMENTED: LsErr = -100;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LsPoint {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LsPointUv {
    pub u: i32,
    pub v: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LsDevRes {
    pub dxp_inch: u32,
    pub dyp_inch: u32,
    pub dxr_inch: u32,
    pub dyr_inch: u32,
}

struct LsContext {
    display: bool,
    dev_res: LsDevRes,
}

struct LsLine {
    ctx: usize,
    cp_first: i32,
    dup: i32,
    dur: i32,
    empty: bool,
    height_asc: i32,
    height_dsc: i32,
}

struct LsSubline {
    ctx: usize,
    dup: i32,
    dur_trail: i32,
    empty: bool,
    done_display: bool,
    done_pres: bool,
}

fn contexts() -> &'static Mutex<HashMap<usize, LsContext>> {
    static C: OnceLock<Mutex<HashMap<usize, LsContext>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lines() -> &'static Mutex<HashMap<usize, LsLine>> {
    static L: OnceLock<Mutex<HashMap<usize, LsLine>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sublines() -> &'static Mutex<HashMap<usize, LsSubline>> {
    static S: OnceLock<Mutex<HashMap<usize, LsSubline>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_LS_HANDLE: AtomicUsize = AtomicUsize::new(0x5300_0001);

fn alloc_handle() -> usize {
    NEXT_LS_HANDLE.fetch_add(1, Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Context & Document Configuration
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn LsCreateContext(
    plsci: *const c_void,
    plsc_out: *mut *mut c_void,
) -> LsErr {
    if plsc_out.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    std::ptr::write_unaligned(plsc_out, std::ptr::null_mut());
    if plsci.is_null() {
        return LSERR_INVALID_ARGUMENT;
    }
    let h = alloc_handle();
    contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            h,
            LsContext {
                display: true,
                dev_res: LsDevRes {
                    dxp_inch: 96,
                    dyp_inch: 96,
                    dxr_inch: 96,
                    dyr_inch: 96,
                },
            },
        );
    std::ptr::write_unaligned(plsc_out, h as *mut c_void);
    LSERR_NONE
}

pub unsafe extern "win64" fn LsDestroyContext(plsc: *mut c_void) -> LsErr {
    if plsc.is_null() {
        return LSERR_INVALID_CONTEXT;
    }
    let key = plsc as usize;
    let existed = contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key)
        .is_some();
    if !existed {
        return LSERR_INVALID_CONTEXT;
    }
    lines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, l| l.ctx != key);
    sublines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, s| s.ctx != key);
    LSERR_NONE
}

pub unsafe extern "win64" fn LsSetDoc(
    plsc: *mut c_void,
    f_display: BOOL,
    f_pres_equal_ref: BOOL,
    plsdevres: *const LsDevRes,
) -> LsErr {
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&(plsc as usize)) else {
        return LSERR_INVALID_CONTEXT;
    };
    ctx.display = f_display != 0;
    if !plsdevres.is_null() {
        let mut r = std::ptr::read_unaligned(plsdevres);
        if r.dxp_inch == 0 || r.dyp_inch == 0 {
            return LSERR_INVALID_DEVICE_RESOLUTION;
        }
        if f_pres_equal_ref != 0 {
            r.dxr_inch = r.dxp_inch;
            r.dyr_inch = r.dyp_inch;
        }
        ctx.dev_res = r;
    }
    LSERR_NONE
}

pub unsafe extern "win64" fn LsSetBreaking(
    plsc: *mut c_void,
    _c_styles: u32,
    _rg_brk: *const c_void,
    _c_units: u32,
    _rg_map: *const u8,
) -> LsErr {
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    LSERR_NONE
}

pub unsafe extern "win64" fn LsSetCompression(
    plsc: *mut c_void,
    _c_priorities: u32,
    _c_units: u32,
    _rg_comp: *const c_void,
    _c_pairs: u32,
    _rg_pairs: *const c_void,
) -> LsErr {
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    LSERR_NONE
}

pub unsafe extern "win64" fn LsSetExpansion(
    plsc: *mut c_void,
    _c_units: u32,
    _rg_exp: *const c_void,
    _c_pairs: u32,
    _rg_pairs: *const c_void,
) -> LsErr {
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    LSERR_NONE
}

pub unsafe extern "win64" fn LsSetModWidthPairs(
    plsc: *mut c_void,
    _c_units: u32,
    _rg_mod: *const c_void,
    _c_pairs: u32,
    _rg_pairs: *const c_void,
) -> LsErr {
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    LSERR_NONE
}

// ---------------------------------------------------------------------------
// Line Lifecycle & Queries
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn LsCreateLine(
    plsc: *mut c_void,
    cp_first: i32,
    _dua_column: i32,
    _p_break_rec_in: *const c_void,
    _c_break_rec_in: u32,
    _c_break_rec_out: u32,
    _p_break_rec_out: *mut c_void,
    _pc_break_rec_out: *mut u32,
    _plslinfo: *mut c_void,
    plsline_out: *mut *mut c_void,
) -> LsErr {
    if plsline_out.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    std::ptr::write_unaligned(plsline_out, std::ptr::null_mut());
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    let h = alloc_handle();
    lines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            h,
            LsLine {
                ctx: plsc as usize,
                cp_first,
                dup: 0,
                dur: 0,
                empty: true,
                height_asc: 12,
                height_dsc: 4,
            },
        );
    std::ptr::write_unaligned(plsline_out, h as *mut c_void);
    LSERR_NONE
}

pub unsafe extern "win64" fn LsDestroyLine(plsc: *mut c_void, plsline: *mut c_void) -> LsErr {
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    let removed = lines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(plsline as usize))
        .is_some();
    if removed { LSERR_NONE } else { LSERR_INVALID_LINE }
}

pub unsafe extern "win64" fn LsDisplayLine(
    plsline: *mut c_void,
    _ppt_start: *const LsPoint,
    _display_mode: u32,
    _prc_clip: *const c_void,
) -> LsErr {
    if lines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsline as usize))
    {
        LSERR_NONE
    } else {
        LSERR_INVALID_LINE
    }
}

pub unsafe extern "win64" fn LsEnumLine(
    plsline: *mut c_void,
    _f_reverse: BOOL,
    _f_geometry: BOOL,
    _ppt_start: *const LsPoint,
) -> LsErr {
    if lines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsline as usize))
    {
        LSERR_NONE
    } else {
        LSERR_INVALID_LINE
    }
}

pub unsafe extern "win64" fn LsQueryLineDup(
    plsline: *mut c_void,
    pdup_pen: *mut i32,
    pdup_offset: *mut i32,
    pdup_lim: *mut i32,
    pdup_lim_trail: *mut i32,
    pdup_min_start_trail: *mut i32,
) -> LsErr {
    let map = lines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(line) = map.get(&(plsline as usize)) else {
        return LSERR_INVALID_LINE;
    };
    for p in [pdup_pen, pdup_offset, pdup_lim, pdup_lim_trail, pdup_min_start_trail] {
        if !p.is_null() {
            std::ptr::write_unaligned(p, line.dup);
        }
    }
    LSERR_NONE
}

pub unsafe extern "win64" fn LsQueryFLineEmpty(plsline: *mut c_void, pf_empty: *mut BOOL) -> LsErr {
    if pf_empty.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    let map = lines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(line) = map.get(&(plsline as usize)) else {
        return LSERR_INVALID_LINE;
    };
    std::ptr::write_unaligned(pf_empty, if line.empty { TRUE } else { FALSE });
    LSERR_NONE
}

pub unsafe extern "win64" fn LsGetLineDur(
    plsc: *mut c_void,
    plsline: *mut c_void,
    pdur_incl_trail: *mut i32,
    pdur_excl_trail: *mut i32,
) -> LsErr {
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    let map = lines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(line) = map.get(&(plsline as usize)) else {
        return LSERR_INVALID_LINE;
    };
    if !pdur_incl_trail.is_null() {
        std::ptr::write_unaligned(pdur_incl_trail, line.dur);
    }
    if !pdur_excl_trail.is_null() {
        std::ptr::write_unaligned(pdur_excl_trail, line.dur);
    }
    LSERR_NONE
}

pub unsafe extern "win64" fn LsModifyLineHeight(
    plsc: *mut c_void,
    plsline: *mut c_void,
    dvp_asc: i32,
    dvp_dsc: i32,
) -> LsErr {
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    let mut map = lines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(line) = map.get_mut(&(plsline as usize)) else {
        return LSERR_INVALID_LINE;
    };
    line.height_asc = dvp_asc;
    line.height_dsc = dvp_dsc;
    LSERR_NONE
}

pub unsafe extern "win64" fn LsQueryLineCpPpoint(
    plsline: *mut c_void,
    _cp: i32,
    _c_depth_max: u32,
    _rg_qout: *mut c_void,
    pc_depth: *mut u32,
    _p_text_cell: *mut c_void,
) -> LsErr {
    if !lines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsline as usize))
    {
        return LSERR_INVALID_LINE;
    }
    if !pc_depth.is_null() {
        std::ptr::write_unaligned(pc_depth, 0);
    }
    LSERR_NONE
}

pub unsafe extern "win64" fn LsQueryLinePointPcp(
    plsline: *mut c_void,
    _ppt: *const LsPointUv,
    _c_depth_max: u32,
    _rg_qout: *mut c_void,
    pc_depth: *mut u32,
    _p_text_cell: *mut c_void,
) -> LsErr {
    let map = lines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(line) = map.get(&(plsline as usize)) else {
        return LSERR_INVALID_LINE;
    };
    let _ = line.cp_first;
    if !pc_depth.is_null() {
        std::ptr::write_unaligned(pc_depth, 0);
    }
    LSERR_NONE
}

pub unsafe extern "win64" fn LsGetMinDurBreaks(
    plsc: *mut c_void,
    plsline: *mut c_void,
    pdur_min: *mut i32,
    pdur_max: *mut i32,
) -> LsErr {
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    let map = lines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(line) = map.get(&(plsline as usize)) else {
        return LSERR_INVALID_LINE;
    };
    if !pdur_min.is_null() {
        std::ptr::write_unaligned(pdur_min, line.dur);
    }
    if !pdur_max.is_null() {
        std::ptr::write_unaligned(pdur_max, line.dur);
    }
    LSERR_NONE
}

// ---------------------------------------------------------------------------
// Math & Coordinate Transform Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn LsLwMultDivR(a: i32, b: i32, c: i32) -> i32 {
    if c == 0 {
        return 0;
    }
    let num = (a as i64) * (b as i64);
    let den = c as i64;
    let half = den.abs() / 2;
    let adjusted = if (num >= 0) == (den >= 0) {
        num + half
    } else {
        num - half
    };
    (adjusted / den).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

pub unsafe extern "win64" fn LsPointXYFromPointUV(
    ppt_origin: *const LsPoint,
    lstflow: u32,
    ppt_uv: *const LsPointUv,
    ppt_xy_out: *mut LsPoint,
) -> LsErr {
    if ppt_origin.is_null() || ppt_uv.is_null() || ppt_xy_out.is_null() {
        return LSERR_INVALID_ARGUMENT;
    }
    let orig = std::ptr::read_unaligned(ppt_origin);
    let uv = std::ptr::read_unaligned(ppt_uv);
    // LSTFLOW bits: 0 = E/W/N/S flow directions
    let (dx, dy) = match lstflow & 0x7 {
        0 => (uv.u, -uv.v),  // lstflowES (default LTR horizontal)
        1 => (uv.u, uv.v),   // lstflowEN
        2 => (-uv.v, -uv.u), // lstflowSE
        3 => (uv.v, -uv.u),  // lstflowSW
        4 => (-uv.u, -uv.v), // lstflowWS (RTL horizontal)
        5 => (-uv.u, uv.v),  // lstflowWN
        6 => (-uv.v, uv.u),  // lstflowNE
        _ => (uv.v, uv.u),   // lstflowNW
    };
    std::ptr::write_unaligned(
        ppt_xy_out,
        LsPoint {
            x: orig.x.saturating_add(dx),
            y: orig.y.saturating_add(dy),
        },
    );
    LSERR_NONE
}

pub unsafe extern "win64" fn LsPointUV2FromPointUV1(
    lstflow1: u32,
    ppt_uv1_origin: *const LsPointUv,
    ppt_uv1: *const LsPointUv,
    lstflow2: u32,
    ppt_uv2_out: *mut LsPointUv,
) -> LsErr {
    if ppt_uv1_origin.is_null() || ppt_uv1.is_null() || ppt_uv2_out.is_null() {
        return LSERR_INVALID_ARGUMENT;
    }
    let o = std::ptr::read_unaligned(ppt_uv1_origin);
    let p = std::ptr::read_unaligned(ppt_uv1);
    let du = p.u.saturating_sub(o.u);
    let dv = p.v.saturating_sub(o.v);
    let out = if lstflow1 == lstflow2 {
        LsPointUv { u: du, v: dv }
    } else {
        LsPointUv { u: -du, v: dv }
    };
    std::ptr::write_unaligned(ppt_uv2_out, out);
    LSERR_NONE
}

// ---------------------------------------------------------------------------
// Subline Lifecycle & Queries
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn LsCreateSubline(
    plsc: *mut c_void,
    _cp_first: i32,
    _ur_col_max: i32,
    _lstflow: u32,
    _f_cont_auto_decimal: BOOL,
) -> LsErr {
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    LSERR_NONE
}

pub unsafe extern "win64" fn LsFinishCurrentSubline(
    plsc: *mut c_void,
    plssubl_out: *mut *mut c_void,
) -> LsErr {
    if plssubl_out.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    std::ptr::write_unaligned(plssubl_out, std::ptr::null_mut());
    if !contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plsc as usize))
    {
        return LSERR_INVALID_CONTEXT;
    }
    let h = alloc_handle();
    sublines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            h,
            LsSubline {
                ctx: plsc as usize,
                dup: 0,
                dur_trail: 0,
                empty: true,
                done_display: false,
                done_pres: false,
            },
        );
    std::ptr::write_unaligned(plssubl_out, h as *mut c_void);
    LSERR_NONE
}

pub unsafe extern "win64" fn LsDestroySubline(plssubl: *mut c_void) -> LsErr {
    let removed = sublines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(plssubl as usize))
        .is_some();
    if removed { LSERR_NONE } else { LSERR_INVALID_LINE }
}

pub unsafe extern "win64" fn LsDisplaySubline(
    plssubl: *mut c_void,
    _ppt: *const LsPoint,
    _mode: u32,
    _prc: *const c_void,
) -> LsErr {
    let mut map = sublines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = map.get_mut(&(plssubl as usize)) else {
        return LSERR_INVALID_LINE;
    };
    s.done_display = true;
    LSERR_NONE
}

pub unsafe extern "win64" fn LsEnumSubline(
    plssubl: *mut c_void,
    _f_rev: BOOL,
    _f_geom: BOOL,
    _ppt: *const LsPoint,
) -> LsErr {
    if sublines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plssubl as usize))
    {
        LSERR_NONE
    } else {
        LSERR_INVALID_LINE
    }
}

pub unsafe extern "win64" fn LssbFDoneDisplay(plssubl: *mut c_void, pf: *mut BOOL) -> LsErr {
    if pf.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    let map = sublines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = map.get(&(plssubl as usize)) else {
        return LSERR_INVALID_LINE;
    };
    std::ptr::write_unaligned(pf, if s.done_display { TRUE } else { FALSE });
    LSERR_NONE
}

pub unsafe extern "win64" fn LssbFDonePresSubline(plssubl: *mut c_void, pf: *mut BOOL) -> LsErr {
    if pf.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    let map = sublines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = map.get(&(plssubl as usize)) else {
        return LSERR_INVALID_LINE;
    };
    std::ptr::write_unaligned(pf, if s.done_pres { TRUE } else { FALSE });
    LSERR_NONE
}

pub unsafe extern "win64" fn LssbFIsSublineEmpty(plssubl: *mut c_void, pf: *mut BOOL) -> LsErr {
    if pf.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    let map = sublines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = map.get(&(plssubl as usize)) else {
        return LSERR_INVALID_LINE;
    };
    std::ptr::write_unaligned(pf, if s.empty { TRUE } else { FALSE });
    LSERR_NONE
}

pub unsafe extern "win64" fn LssbGetDupSubline(plssubl: *mut c_void, pdup: *mut i32) -> LsErr {
    if pdup.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    let map = sublines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = map.get(&(plssubl as usize)) else {
        return LSERR_INVALID_LINE;
    };
    std::ptr::write_unaligned(pdup, s.dup);
    LSERR_NONE
}

pub unsafe extern "win64" fn LssbGetDurTrailInSubline(
    plssubl: *mut c_void,
    pdur: *mut i32,
) -> LsErr {
    if pdur.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    let map = sublines().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = map.get(&(plssubl as usize)) else {
        return LSERR_INVALID_LINE;
    };
    std::ptr::write_unaligned(pdur, s.dur_trail);
    LSERR_NONE
}

pub unsafe extern "win64" fn LssbGetDurTrailWithPensInSubline(
    plssubl: *mut c_void,
    pdur: *mut i32,
) -> LsErr {
    LssbGetDurTrailInSubline(plssubl, pdur)
}

pub unsafe extern "win64" fn LssbGetNumberDnodesInSubline(
    plssubl: *mut c_void,
    pc: *mut u32,
) -> LsErr {
    if pc.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    if !sublines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plssubl as usize))
    {
        return LSERR_INVALID_LINE;
    }
    std::ptr::write_unaligned(pc, 0);
    LSERR_NONE
}

pub unsafe extern "win64" fn LssbGetVisibleDcpInSubline(
    plssubl: *mut c_void,
    pdcp: *mut i32,
) -> LsErr {
    if pdcp.is_null() {
        return LSERR_NULL_OUTPUT_PARAMETER;
    }
    if !sublines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(plssubl as usize))
    {
        return LSERR_INVALID_LINE;
    }
    std::ptr::write_unaligned(pdcp, 0);
    LSERR_NONE
}

// ---------------------------------------------------------------------------
// Remaining Line Services entry points returning honest LSERR_NOT_IMPLEMENTED
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn LsAppendRunToCurrentSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsCompressSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsExpandSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsFetchAppendToCurrentSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsFetchAppendToCurrentSublineResume() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsFindNextBreakSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsFindPrevBreakSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsForceBreakSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsGetHihLsimethods() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsGetReverseLsimethods() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsGetRubyLsimethods() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsGetSpecialEffectsSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsGetTatenakayokoLsimethods() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsGetWarichuLsimethods() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsMatchPresSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsQueryCpPpointSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsQueryPointPcpSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsQueryTextCellDetails() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsResetRMInCurrentSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsSetBreakSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsSqueezeSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsTruncateSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LsdnDistribute() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnFinishByOneChar() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnFinishByPen() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnFinishBySubline() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnFinishDelete() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnFinishDeleteAll() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnFinishRegular() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnFinishRegularAddAdvancePen() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnGetCurTabInfo() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnGetDup() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnGetFormatDepth() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnModifyParaEnding() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnQueryObjDimRange() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnQueryPenNode() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnResetObjDim() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnResetPenNode() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnResolvePrevTab() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnSetAbsBaseLine() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnSetRigidDup() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnSkipCurTab() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LsdnSubmitSublines() -> LsErr { LSERR_INVALID_DNODE }
pub unsafe extern "win64" fn LssbGetObjDimSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn LssbGetPlsrunsFromSubline() -> LsErr { LSERR_NOT_IMPLEMENTED }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msls31_context_line_subline_and_math() {
        unsafe {
            let mut ctx: *mut c_void = std::ptr::null_mut();
            let dummy_init = [0u8; 64];
            assert_eq!(LsCreateContext(std::ptr::null(), &mut ctx), LSERR_INVALID_ARGUMENT);
            assert_eq!(LsCreateContext(dummy_init.as_ptr() as *const c_void, std::ptr::null_mut()), LSERR_NULL_OUTPUT_PARAMETER);
            assert_eq!(LsCreateContext(dummy_init.as_ptr() as *const c_void, &mut ctx), LSERR_NONE);
            assert!(!ctx.is_null());

            let res = LsDevRes { dxp_inch: 96, dyp_inch: 96, dxr_inch: 0, dyr_inch: 0 };
            assert_eq!(LsSetDoc(ctx, TRUE, TRUE, &res), LSERR_NONE);

            let mut line: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                LsCreateLine(
                    ctx,
                    0,
                    1000,
                    std::ptr::null(),
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut line
                ),
                LSERR_NONE
            );
            assert!(!line.is_null());
            let mut empty = FALSE;
            assert_eq!(LsQueryFLineEmpty(line, &mut empty), LSERR_NONE);
            assert_eq!(empty, TRUE);
            assert_eq!(LsDestroyLine(ctx, line), LSERR_NONE);

            let mut sub: *mut c_void = std::ptr::null_mut();
            assert_eq!(LsFinishCurrentSubline(ctx, &mut sub), LSERR_NONE);
            assert_eq!(LsDisplaySubline(sub, std::ptr::null(), 0, std::ptr::null()), LSERR_NONE);
            let mut done = FALSE;
            assert_eq!(LssbFDoneDisplay(sub, &mut done), LSERR_NONE);
            assert_eq!(done, TRUE);
            assert_eq!(LsDestroySubline(sub), LSERR_NONE);

            assert_eq!(LsDestroyContext(ctx), LSERR_NONE);
            assert_eq!(LsDestroyContext(ctx), LSERR_INVALID_CONTEXT);

            assert_eq!(LsLwMultDivR(5, 3, 2), 8);
            assert_eq!(LsLwMultDivR(-5, 3, 2), -8);
            assert_eq!(LsLwMultDivR(5, 3, 0), 0);

            let orig = LsPoint { x: 10, y: 20 };
            let uv = LsPointUv { u: 5, v: 3 };
            let mut xy = LsPoint::default();
            assert_eq!(LsPointXYFromPointUV(&orig, 0, &uv, &mut xy), LSERR_NONE);
            assert_eq!((xy.x, xy.y), (15, 17));
        }
    }
}
