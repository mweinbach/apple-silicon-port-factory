// Ported from Wine 11.23 dlls/msimtf/ and include/dimm.idl (LGPL-2.1-or-later)
//! `msimtf.dll`: Active Input Method Manager (`CActiveIMM` / `CActiveIMMAppEx` /
//! `CActiveIMMAppEx_Trident` COM classes exposing `IActiveIMMApp` [71 slots] and
//! `IActiveIMMMessagePumpOwner` [8 slots]), delegating IME context operations to
//! `imm32.dll`, plus `MsimtfIsGuidMapEnable` and `MsimtfIsWindowFiltered`.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::imm32;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, FALSE, HRESULT, HWND, S_FALSE,
    S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 dlls/msimtf/msimtf.idl & include/dimm.idl
pub const CLSID_CActiveIMM: Guid = guid("4955dd33-b159-11d0-8fcf-00aa006bcc59");
pub const CLSID_CActiveIMMAppEx: Guid = guid("c1ee01f2-b3b6-4a6a-9ddd-e988c088ec82");
pub const CLSID_CActiveIMMAppEx_Trident: Guid = guid("50d5107a-d278-4871-8989-f4ceaaf59cfc");

pub const IID_IActiveIMMApp: Guid = guid("08c0e040-62d1-11d1-9326-0060b067b86e");
pub const IID_IActiveIMMMessagePumpOwner: Guid = guid("b5cf2cfa-8aeb-11d1-9364-0060b067b86e");
pub const IID_IEnumRegisterWordA: Guid = guid("08c03412-f96b-11d0-a475-00aa006bcc59");
pub const IID_IEnumRegisterWordW: Guid = guid("4955dd31-b159-11d0-8fcf-00aa006bcc59");
pub const IID_IEnumInputContext: Guid = guid("09b5eab0-f997-11d1-93d4-0060b067b86e");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

#[derive(Default)]
struct GlobalActiveImmExtras {
    comp_font_a: HashMap<usize, [u8; 60]>,
    comp_font_w: HashMap<usize, [u8; 92]>,
    status_pos: HashMap<usize, [i32; 2]>,
    filtered_atoms: Vec<u16>,
}

static EXTRAS: LazyLock<Mutex<GlobalActiveImmExtras>> =
    LazyLock::new(|| Mutex::new(GlobalActiveImmExtras::default()));

// ---------------------------------------------------------------------------
// Empty IEnumInputContext (7 slots: IUnknown + Clone, Next, Reset, Skip)
// Note: dimm.idl orders methods alphabetically: Clone, Next, Reset, Skip!
// ---------------------------------------------------------------------------

struct EnumInputContextInner;

impl Drop for EnumInputContextInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PEnumCtx = *mut ComObj<EnumInputContextInner>;

unsafe extern "win64" fn enum_ctx_qi(
    this: PEnumCtx,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumInputContext])
}

unsafe extern "win64" fn enum_ctx_clone(_this: PEnumCtx, pp_enum: *mut *mut c_void) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(enum_ctx_vtbl(), EnumInputContextInner);
    std::ptr::write_unaligned(pp_enum, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn enum_ctx_next(
    _this: PEnumCtx,
    ul_count: u32,
    _rg_input_context: *mut usize,
    pc_fetched: *mut u32,
) -> HRESULT {
    if !pc_fetched.is_null() {
        std::ptr::write_unaligned(pc_fetched, 0);
    }
    if ul_count == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_ctx_reset(_this: PEnumCtx) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn enum_ctx_skip(_this: PEnumCtx, ul_count: u32) -> HRESULT {
    if ul_count == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

fn enum_ctx_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            enum_ctx_qi as *const () as usize,
            com_add_ref::<EnumInputContextInner> as *const () as usize,
            com_release::<EnumInputContextInner> as *const () as usize,
            enum_ctx_clone as *const () as usize,
            enum_ctx_next as *const () as usize,
            enum_ctx_reset as *const () as usize,
            enum_ctx_skip as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Multi-interface ActiveImmAppObj:
//   offset 0: IActiveIMMApp (71 slots) / canonical IUnknown
//   offset 8: IActiveIMMMessagePumpOwner (8 slots)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ActiveImmState {
    active: bool,
    pump_started: bool,
    next_pause_cookie: u32,
    active_pause_cookies: Vec<u32>,
}

#[repr(C)]
struct ActiveImmAppObj {
    app_vtbl: *const usize,
    pump_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<ActiveImmState>,
}

impl ActiveImmAppObj {
    fn new() -> *mut Self {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        Box::into_raw(Box::new(Self {
            app_vtbl: active_imm_app_vtbl(),
            pump_vtbl: message_pump_owner_vtbl(),
            refs: AtomicU32::new(1),
            state: Mutex::new(ActiveImmState::default()),
        }))
    }

    unsafe fn from_pump_iface(iface: *mut c_void) -> *mut Self {
        (iface as *mut u8).sub(std::mem::offset_of!(Self, pump_vtbl)) as *mut Self
    }

    unsafe fn add_ref(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
            0
        } else {
            prev - 1
        }
    }

    unsafe fn qi(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if this.is_null() {
            return E_INVALIDARG;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IActiveIMMApp {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IActiveIMMMessagePumpOwner {
            Self::add_ref(this);
            let pump_ptr = (&raw mut (*this).pump_vtbl) as *mut c_void;
            std::ptr::write_unaligned(ppv, pump_ptr);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
}

type PApp = *mut ActiveImmAppObj;

// ---- IActiveIMMApp methods (71 slots) ----

unsafe extern "win64" fn app_qi(this: PApp, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ActiveImmAppObj::qi(this, riid, ppv)
}

unsafe extern "win64" fn app_add_ref(this: PApp) -> u32 {
    ActiveImmAppObj::add_ref(this)
}

unsafe extern "win64" fn app_release(this: PApp) -> u32 {
    ActiveImmAppObj::release(this)
}

unsafe extern "win64" fn app_associate_context(
    _this: PApp,
    hwnd: HWND,
    hime: usize,
    ph_prev: *mut usize,
) -> HRESULT {
    if ph_prev.is_null() {
        return E_POINTER;
    }
    let prev = imm32::ImmAssociateContext(hwnd, hime);
    std::ptr::write_unaligned(ph_prev, prev);
    S_OK
}

unsafe extern "win64" fn app_configure_ime_a(
    _this: PApp,
    _hkl: usize,
    _hwnd: HWND,
    _mode: u32,
    _data: *mut c_void,
) -> HRESULT {
    E_FAIL
}

unsafe extern "win64" fn app_configure_ime_w(
    _this: PApp,
    _hkl: usize,
    _hwnd: HWND,
    _mode: u32,
    _data: *mut c_void,
) -> HRESULT {
    E_FAIL
}

unsafe extern "win64" fn app_create_context(_this: PApp, ph_imc: *mut usize) -> HRESULT {
    if ph_imc.is_null() {
        return E_POINTER;
    }
    let himc = imm32::ImmCreateContext();
    std::ptr::write_unaligned(ph_imc, himc);
    if himc != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_destroy_context(_this: PApp, himc: usize) -> HRESULT {
    let ok = imm32::ImmDestroyContext(himc) != 0;
    if ok {
        let mut ex = EXTRAS.lock().unwrap_or_else(|e| e.into_inner());
        ex.comp_font_a.remove(&himc);
        ex.comp_font_w.remove(&himc);
        ex.status_pos.remove(&himc);
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_enum_register_word_a(
    _this: PApp,
    _hkl: usize,
    _reading: *mut u8,
    _style: u32,
    _register: *mut u8,
    _data: *mut c_void,
    p_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(p_enum);
    E_NOTIMPL
}

unsafe extern "win64" fn app_enum_register_word_w(
    _this: PApp,
    _hkl: usize,
    _reading: *mut u16,
    _style: u32,
    _register: *mut u16,
    _data: *mut c_void,
    p_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(p_enum);
    E_NOTIMPL
}

unsafe extern "win64" fn app_escape_a(
    _this: PApp,
    _hkl: usize,
    _himc: usize,
    _escape: u32,
    _data: *mut c_void,
    pl_result: *mut isize,
) -> HRESULT {
    if pl_result.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pl_result, 0);
    S_OK
}

unsafe extern "win64" fn app_escape_w(
    _this: PApp,
    _hkl: usize,
    _himc: usize,
    _escape: u32,
    _data: *mut c_void,
    pl_result: *mut isize,
) -> HRESULT {
    if pl_result.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pl_result, 0);
    S_OK
}

unsafe extern "win64" fn app_get_candidate_list_a(
    _this: PApp,
    himc: usize,
    index: u32,
    buf_len: u32,
    cand_list: *mut u8,
    pu_copied: *mut u32,
) -> HRESULT {
    if pu_copied.is_null() {
        return E_POINTER;
    }
    let copied = imm32::ImmGetCandidateListA(himc, index, cand_list, buf_len);
    std::ptr::write_unaligned(pu_copied, copied);
    S_OK
}

unsafe extern "win64" fn app_get_candidate_list_w(
    _this: PApp,
    himc: usize,
    index: u32,
    buf_len: u32,
    cand_list: *mut u8,
    pu_copied: *mut u32,
) -> HRESULT {
    if pu_copied.is_null() {
        return E_POINTER;
    }
    let copied = imm32::ImmGetCandidateListW(himc, index, cand_list, buf_len);
    std::ptr::write_unaligned(pu_copied, copied);
    S_OK
}

unsafe extern "win64" fn app_get_candidate_list_count_a(
    _this: PApp,
    himc: usize,
    pdw_list_size: *mut u32,
    pdw_buf_len: *mut u32,
) -> HRESULT {
    if pdw_buf_len.is_null() {
        return E_POINTER;
    }
    let buf_len = imm32::ImmGetCandidateListCountA(himc, pdw_list_size);
    std::ptr::write_unaligned(pdw_buf_len, buf_len);
    S_OK
}

unsafe extern "win64" fn app_get_candidate_list_count_w(
    _this: PApp,
    himc: usize,
    pdw_list_size: *mut u32,
    pdw_buf_len: *mut u32,
) -> HRESULT {
    if pdw_buf_len.is_null() {
        return E_POINTER;
    }
    let buf_len = imm32::ImmGetCandidateListCountW(himc, pdw_list_size);
    std::ptr::write_unaligned(pdw_buf_len, buf_len);
    S_OK
}

unsafe extern "win64" fn app_get_candidate_window(
    _this: PApp,
    himc: usize,
    index: u32,
    candidate: *mut u8,
) -> HRESULT {
    if imm32::ImmGetCandidateWindow(himc, index, candidate) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_get_composition_font_a(
    _this: PApp,
    himc: usize,
    plf: *mut u8,
) -> HRESULT {
    if himc == 0 || plf.is_null() {
        return E_FAIL;
    }
    let ex = EXTRAS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(bytes) = ex.comp_font_a.get(&himc) else {
        return E_FAIL;
    };
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), plf, 60);
    S_OK
}

unsafe extern "win64" fn app_get_composition_font_w(
    _this: PApp,
    himc: usize,
    plf: *mut u8,
) -> HRESULT {
    if himc == 0 || plf.is_null() {
        return E_FAIL;
    }
    let ex = EXTRAS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(bytes) = ex.comp_font_w.get(&himc) else {
        return E_FAIL;
    };
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), plf, 92);
    S_OK
}

unsafe extern "win64" fn app_get_composition_string_a(
    _this: PApp,
    himc: usize,
    index: u32,
    buf_len: u32,
    pl_copied: *mut i32,
    p_buf: *mut u8,
) -> HRESULT {
    if pl_copied.is_null() {
        return E_POINTER;
    }
    let copied = imm32::ImmGetCompositionStringA(himc, index, p_buf, buf_len);
    std::ptr::write_unaligned(pl_copied, copied);
    S_OK
}

unsafe extern "win64" fn app_get_composition_string_w(
    _this: PApp,
    himc: usize,
    index: u32,
    buf_len: u32,
    pl_copied: *mut i32,
    p_buf: *mut u8,
) -> HRESULT {
    if pl_copied.is_null() {
        return E_POINTER;
    }
    let copied = imm32::ImmGetCompositionStringW(himc, index, p_buf, buf_len);
    std::ptr::write_unaligned(pl_copied, copied);
    S_OK
}

unsafe extern "win64" fn app_get_composition_window(
    _this: PApp,
    himc: usize,
    comp_form: *mut u8,
) -> HRESULT {
    if imm32::ImmGetCompositionWindow(himc, comp_form) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_get_context(_this: PApp, hwnd: HWND, ph_imc: *mut usize) -> HRESULT {
    if ph_imc.is_null() {
        return E_POINTER;
    }
    let himc = imm32::ImmGetContext(hwnd);
    std::ptr::write_unaligned(ph_imc, himc);
    S_OK
}

unsafe extern "win64" fn app_get_conversion_list_a(
    _this: PApp,
    _hkl: usize,
    _himc: usize,
    _src: *mut u8,
    _buf_len: u32,
    _flag: u32,
    _dst: *mut u8,
    pu_copied: *mut u32,
) -> HRESULT {
    if pu_copied.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pu_copied, 0);
    S_OK
}

unsafe extern "win64" fn app_get_conversion_list_w(
    _this: PApp,
    _hkl: usize,
    _himc: usize,
    _src: *mut u16,
    _buf_len: u32,
    _flag: u32,
    _dst: *mut u8,
    pu_copied: *mut u32,
) -> HRESULT {
    if pu_copied.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pu_copied, 0);
    S_OK
}

unsafe extern "win64" fn app_get_conversion_status(
    _this: PApp,
    himc: usize,
    p_conv: *mut u32,
    p_sent: *mut u32,
) -> HRESULT {
    if imm32::ImmGetConversionStatus(himc, p_conv, p_sent) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_get_default_ime_wnd(
    _this: PApp,
    hwnd: HWND,
    ph_def_wnd: *mut HWND,
) -> HRESULT {
    if ph_def_wnd.is_null() {
        return E_POINTER;
    }
    let wnd = imm32::ImmGetDefaultIMEWnd(hwnd);
    std::ptr::write_unaligned(ph_def_wnd, wnd);
    S_OK
}

unsafe extern "win64" fn app_get_description_a(
    _this: PApp,
    hkl: usize,
    buf_len: u32,
    desc: *mut u8,
    pu_copied: *mut u32,
) -> HRESULT {
    if pu_copied.is_null() {
        return E_POINTER;
    }
    let copied = imm32::ImmGetDescriptionA(hkl, desc, buf_len);
    std::ptr::write_unaligned(pu_copied, copied);
    S_OK
}

unsafe extern "win64" fn app_get_description_w(
    _this: PApp,
    hkl: usize,
    buf_len: u32,
    desc: *mut u16,
    pu_copied: *mut u32,
) -> HRESULT {
    if pu_copied.is_null() {
        return E_POINTER;
    }
    let copied = imm32::ImmGetDescriptionW(hkl, desc, buf_len);
    std::ptr::write_unaligned(pu_copied, copied);
    S_OK
}

unsafe extern "win64" fn app_get_guide_line_a(
    _this: PApp,
    _himc: usize,
    _index: u32,
    _buf_len: u32,
    _buf: *mut u8,
    pdw_result: *mut u32,
) -> HRESULT {
    if pdw_result.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_result, 0);
    S_OK
}

unsafe extern "win64" fn app_get_guide_line_w(
    _this: PApp,
    _himc: usize,
    _index: u32,
    _buf_len: u32,
    _buf: *mut u16,
    pdw_result: *mut u32,
) -> HRESULT {
    if pdw_result.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_result, 0);
    S_OK
}

unsafe extern "win64" fn app_get_ime_file_name_a(
    _this: PApp,
    hkl: usize,
    buf_len: u32,
    file_name: *mut u8,
    pu_copied: *mut u32,
) -> HRESULT {
    if pu_copied.is_null() {
        return E_POINTER;
    }
    let copied = imm32::ImmGetIMEFileNameA(hkl, file_name, buf_len);
    std::ptr::write_unaligned(pu_copied, copied);
    S_OK
}

unsafe extern "win64" fn app_get_ime_file_name_w(
    _this: PApp,
    hkl: usize,
    buf_len: u32,
    file_name: *mut u16,
    pu_copied: *mut u32,
) -> HRESULT {
    if pu_copied.is_null() {
        return E_POINTER;
    }
    let copied = imm32::ImmGetIMEFileNameW(hkl, file_name, buf_len);
    std::ptr::write_unaligned(pu_copied, copied);
    S_OK
}

unsafe extern "win64" fn app_get_open_status(_this: PApp, himc: usize) -> HRESULT {
    if imm32::ImmGetOpenStatus(himc) != 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn app_get_property(
    _this: PApp,
    hkl: usize,
    index: u32,
    pdw_property: *mut u32,
) -> HRESULT {
    if pdw_property.is_null() {
        return E_POINTER;
    }
    let prop = imm32::ImmGetProperty(hkl, index);
    std::ptr::write_unaligned(pdw_property, prop);
    S_OK
}

unsafe extern "win64" fn app_get_register_word_style_a(
    _this: PApp,
    _hkl: usize,
    _n_item: u32,
    _style_buf: *mut u8,
    pu_copied: *mut u32,
) -> HRESULT {
    if pu_copied.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pu_copied, 0);
    S_OK
}

unsafe extern "win64" fn app_get_register_word_style_w(
    _this: PApp,
    _hkl: usize,
    _n_item: u32,
    _style_buf: *mut u8,
    pu_copied: *mut u32,
) -> HRESULT {
    if pu_copied.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pu_copied, 0);
    S_OK
}

unsafe extern "win64" fn app_get_status_window_pos(
    _this: PApp,
    himc: usize,
    ppt_pos: *mut [i32; 2],
) -> HRESULT {
    if himc == 0 || ppt_pos.is_null() {
        return E_FAIL;
    }
    let ex = EXTRAS.lock().unwrap_or_else(|e| e.into_inner());
    let pos = ex.status_pos.get(&himc).copied().unwrap_or([0, 0]);
    std::ptr::write_unaligned(ppt_pos, pos);
    S_OK
}

unsafe extern "win64" fn app_get_virtual_key(
    _this: PApp,
    hwnd: HWND,
    pu_vk: *mut u32,
) -> HRESULT {
    if pu_vk.is_null() {
        return E_POINTER;
    }
    let vk = imm32::ImmGetVirtualKey(hwnd);
    std::ptr::write_unaligned(pu_vk, vk);
    S_OK
}

unsafe extern "win64" fn app_install_ime_a(
    _this: PApp,
    _file_name: *mut u8,
    _layout_text: *mut u8,
    ph_kl: *mut usize,
) -> HRESULT {
    if ph_kl.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ph_kl, 0);
    S_OK
}

unsafe extern "win64" fn app_install_ime_w(
    _this: PApp,
    _file_name: *mut u16,
    _layout_text: *mut u16,
    ph_kl: *mut usize,
) -> HRESULT {
    if ph_kl.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ph_kl, 0);
    S_OK
}

unsafe extern "win64" fn app_is_ime(_this: PApp, hkl: usize) -> HRESULT {
    if imm32::ImmIsIME(hkl) != 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn app_is_ui_message_a(
    _this: PApp,
    _hwnd_ime: HWND,
    _msg: u32,
    _wparam: usize,
    _lparam: isize,
) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn app_is_ui_message_w(
    _this: PApp,
    _hwnd_ime: HWND,
    _msg: u32,
    _wparam: usize,
    _lparam: isize,
) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn app_notify_ime(
    _this: PApp,
    himc: usize,
    action: u32,
    index: u32,
    value: u32,
) -> HRESULT {
    if imm32::ImmNotifyIME(himc, action, index, value) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_register_word_a(
    _this: PApp,
    _hkl: usize,
    _reading: *mut u8,
    _style: u32,
    _register: *mut u8,
) -> HRESULT {
    E_FAIL
}

unsafe extern "win64" fn app_register_word_w(
    _this: PApp,
    _hkl: usize,
    _reading: *mut u16,
    _style: u32,
    _register: *mut u16,
) -> HRESULT {
    E_FAIL
}

unsafe extern "win64" fn app_release_context(_this: PApp, hwnd: HWND, himc: usize) -> HRESULT {
    if imm32::ImmReleaseContext(hwnd, himc) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_set_candidate_window(
    _this: PApp,
    himc: usize,
    candidate: *const u8,
) -> HRESULT {
    if imm32::ImmSetCandidateWindow(himc, candidate) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_set_composition_font_a(
    _this: PApp,
    himc: usize,
    plf: *const u8,
) -> HRESULT {
    if imm32::ImmSetCompositionFontA(himc, plf) != 0 {
        let mut bytes = [0u8; 60];
        std::ptr::copy_nonoverlapping(plf, bytes.as_mut_ptr(), 60);
        EXTRAS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .comp_font_a
            .insert(himc, bytes);
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_set_composition_font_w(
    _this: PApp,
    himc: usize,
    plf: *const u8,
) -> HRESULT {
    if imm32::ImmSetCompositionFontW(himc, plf) != 0 {
        let mut bytes = [0u8; 92];
        std::ptr::copy_nonoverlapping(plf, bytes.as_mut_ptr(), 92);
        EXTRAS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .comp_font_w
            .insert(himc, bytes);
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_set_composition_string_a(
    _this: PApp,
    himc: usize,
    index: u32,
    comp: *const u8,
    comp_len: u32,
    read: *const u8,
    read_len: u32,
) -> HRESULT {
    if imm32::ImmSetCompositionStringA(himc, index, comp, comp_len, read, read_len) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_set_composition_string_w(
    _this: PApp,
    himc: usize,
    index: u32,
    comp: *const u8,
    comp_len: u32,
    read: *const u8,
    read_len: u32,
) -> HRESULT {
    if imm32::ImmSetCompositionStringW(himc, index, comp, comp_len, read, read_len) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_set_composition_window(
    _this: PApp,
    himc: usize,
    comp_form: *const u8,
) -> HRESULT {
    if imm32::ImmSetCompositionWindow(himc, comp_form) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_set_conversion_status(
    _this: PApp,
    himc: usize,
    conv: u32,
    sent: u32,
) -> HRESULT {
    if imm32::ImmSetConversionStatus(himc, conv, sent) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_set_open_status(_this: PApp, himc: usize, open: BOOL) -> HRESULT {
    if imm32::ImmSetOpenStatus(himc, open) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_set_status_window_pos(
    _this: PApp,
    himc: usize,
    ppt_pos: *const [i32; 2],
) -> HRESULT {
    if himc == 0 || ppt_pos.is_null() {
        return E_FAIL;
    }
    let pos = std::ptr::read_unaligned(ppt_pos);
    EXTRAS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status_pos
        .insert(himc, pos);
    S_OK
}

unsafe extern "win64" fn app_simulate_hot_key(
    _this: PApp,
    _hwnd: HWND,
    _hot_key_id: u32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn app_unregister_word_a(
    _this: PApp,
    _hkl: usize,
    _reading: *mut u8,
    _style: u32,
    _unregister: *mut u8,
) -> HRESULT {
    E_FAIL
}

unsafe extern "win64" fn app_unregister_word_w(
    _this: PApp,
    _hkl: usize,
    _reading: *mut u16,
    _style: u32,
    _unregister: *mut u16,
) -> HRESULT {
    E_FAIL
}

unsafe extern "win64" fn app_activate(this: PApp, _restore_layout: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).active = true;
    S_OK
}

unsafe extern "win64" fn app_deactivate(this: PApp) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).active = false;
    S_OK
}

unsafe extern "win64" fn app_on_def_window_proc(
    _this: PApp,
    _hwnd: HWND,
    _msg: u32,
    _wparam: usize,
    _lparam: isize,
    pl_result: *mut isize,
) -> HRESULT {
    if !pl_result.is_null() {
        std::ptr::write_unaligned(pl_result, 0);
    }
    // S_FALSE tells caller the message was not consumed by ActiveIMM.
    S_FALSE
}

unsafe extern "win64" fn app_filter_client_windows(
    _this: PApp,
    aa_class_list: *const u16,
    u_size: u32,
) -> HRESULT {
    if u_size > 0 && aa_class_list.is_null() {
        return E_INVALIDARG;
    }
    let mut atoms = Vec::with_capacity((u_size as usize).min(1024));
    for i in 0..u_size as usize {
        atoms.push(std::ptr::read_unaligned(aa_class_list.add(i)));
    }
    EXTRAS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filtered_atoms = atoms;
    S_OK
}

unsafe extern "win64" fn app_get_code_page_a(
    _this: PApp,
    hkl: usize,
    u_code_page: *mut u32,
) -> HRESULT {
    if u_code_page.is_null() {
        return E_POINTER;
    }
    let lang_id = if hkl == 0 {
        0x0409u16
    } else {
        (hkl & 0xFFFF) as u16
    };
    let cp = match lang_id {
        0x0411 => 932, // Japanese Shift-JIS
        0x0412 => 949, // Korean
        0x0804 => 936, // Simplified Chinese GBK
        0x0404 => 950, // Traditional Chinese Big5
        _ => 1252,
    };
    std::ptr::write_unaligned(u_code_page, cp);
    S_OK
}

unsafe extern "win64" fn app_get_lang_id(_this: PApp, hkl: usize, plid: *mut u16) -> HRESULT {
    if plid.is_null() {
        return E_POINTER;
    }
    let lang_id = if hkl == 0 {
        0x0409u16
    } else {
        (hkl & 0xFFFF) as u16
    };
    std::ptr::write_unaligned(plid, lang_id);
    S_OK
}

unsafe extern "win64" fn app_associate_context_ex(
    _this: PApp,
    hwnd: HWND,
    himc: usize,
    flags: u32,
) -> HRESULT {
    if imm32::ImmAssociateContextEx(hwnd, himc, flags) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_disable_ime(_this: PApp, id_thread: u32) -> HRESULT {
    if imm32::ImmDisableIME(id_thread) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn app_get_ime_menu_items_a(
    _this: PApp,
    _himc: usize,
    _flags: u32,
    _type_: u32,
    _parent: *mut c_void,
    _menu: *mut c_void,
    _size: u32,
    pdw_result: *mut u32,
) -> HRESULT {
    if pdw_result.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_result, 0);
    S_OK
}

unsafe extern "win64" fn app_get_ime_menu_items_w(
    _this: PApp,
    _himc: usize,
    _flags: u32,
    _type_: u32,
    _parent: *mut c_void,
    _menu: *mut c_void,
    _size: u32,
    pdw_result: *mut u32,
) -> HRESULT {
    if pdw_result.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_result, 0);
    S_OK
}

unsafe extern "win64" fn app_enum_input_context(
    _this: PApp,
    _id_thread: u32,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(enum_ctx_vtbl(), EnumInputContextInner);
    std::ptr::write_unaligned(pp_enum, obj as *mut c_void);
    S_OK
}

fn active_imm_app_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 71]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            app_qi as *const () as usize,
            app_add_ref as *const () as usize,
            app_release as *const () as usize,
            app_associate_context as *const () as usize,
            app_configure_ime_a as *const () as usize,
            app_configure_ime_w as *const () as usize,
            app_create_context as *const () as usize,
            app_destroy_context as *const () as usize,
            app_enum_register_word_a as *const () as usize,
            app_enum_register_word_w as *const () as usize,
            app_escape_a as *const () as usize,
            app_escape_w as *const () as usize,
            app_get_candidate_list_a as *const () as usize,
            app_get_candidate_list_w as *const () as usize,
            app_get_candidate_list_count_a as *const () as usize,
            app_get_candidate_list_count_w as *const () as usize,
            app_get_candidate_window as *const () as usize,
            app_get_composition_font_a as *const () as usize,
            app_get_composition_font_w as *const () as usize,
            app_get_composition_string_a as *const () as usize,
            app_get_composition_string_w as *const () as usize,
            app_get_composition_window as *const () as usize,
            app_get_context as *const () as usize,
            app_get_conversion_list_a as *const () as usize,
            app_get_conversion_list_w as *const () as usize,
            app_get_conversion_status as *const () as usize,
            app_get_default_ime_wnd as *const () as usize,
            app_get_description_a as *const () as usize,
            app_get_description_w as *const () as usize,
            app_get_guide_line_a as *const () as usize,
            app_get_guide_line_w as *const () as usize,
            app_get_ime_file_name_a as *const () as usize,
            app_get_ime_file_name_w as *const () as usize,
            app_get_open_status as *const () as usize,
            app_get_property as *const () as usize,
            app_get_register_word_style_a as *const () as usize,
            app_get_register_word_style_w as *const () as usize,
            app_get_status_window_pos as *const () as usize,
            app_get_virtual_key as *const () as usize,
            app_install_ime_a as *const () as usize,
            app_install_ime_w as *const () as usize,
            app_is_ime as *const () as usize,
            app_is_ui_message_a as *const () as usize,
            app_is_ui_message_w as *const () as usize,
            app_notify_ime as *const () as usize,
            app_register_word_a as *const () as usize,
            app_register_word_w as *const () as usize,
            app_release_context as *const () as usize,
            app_set_candidate_window as *const () as usize,
            app_set_composition_font_a as *const () as usize,
            app_set_composition_font_w as *const () as usize,
            app_set_composition_string_a as *const () as usize,
            app_set_composition_string_w as *const () as usize,
            app_set_composition_window as *const () as usize,
            app_set_conversion_status as *const () as usize,
            app_set_open_status as *const () as usize,
            app_set_status_window_pos as *const () as usize,
            app_simulate_hot_key as *const () as usize,
            app_unregister_word_a as *const () as usize,
            app_unregister_word_w as *const () as usize,
            app_activate as *const () as usize,
            app_deactivate as *const () as usize,
            app_on_def_window_proc as *const () as usize,
            app_filter_client_windows as *const () as usize,
            app_get_code_page_a as *const () as usize,
            app_get_lang_id as *const () as usize,
            app_associate_context_ex as *const () as usize,
            app_disable_ime as *const () as usize,
            app_get_ime_menu_items_a as *const () as usize,
            app_get_ime_menu_items_w as *const () as usize,
            app_enum_input_context as *const () as usize,
        ]
    })
}

// ---- IActiveIMMMessagePumpOwner methods (8 slots) ----

unsafe extern "win64" fn pump_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = ActiveImmAppObj::from_pump_iface(iface);
    ActiveImmAppObj::qi(this, riid, ppv)
}

unsafe extern "win64" fn pump_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    let this = ActiveImmAppObj::from_pump_iface(iface);
    ActiveImmAppObj::add_ref(this)
}

unsafe extern "win64" fn pump_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    let this = ActiveImmAppObj::from_pump_iface(iface);
    ActiveImmAppObj::release(this)
}

unsafe extern "win64" fn pump_start(iface: *mut c_void) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = ActiveImmAppObj::from_pump_iface(iface);
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pump_started = true;
    S_OK
}

unsafe extern "win64" fn pump_end(iface: *mut c_void) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = ActiveImmAppObj::from_pump_iface(iface);
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pump_started = false;
    S_OK
}

unsafe extern "win64" fn pump_on_translate_message(_iface: *mut c_void, msg: *const u8) -> HRESULT {
    if msg.is_null() {
        return E_INVALIDARG;
    }
    S_FALSE
}

unsafe extern "win64" fn pump_pause(iface: *mut c_void, cookie: *mut u32) -> HRESULT {
    if cookie.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = ActiveImmAppObj::from_pump_iface(iface);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.next_pause_cookie = st.next_pause_cookie.wrapping_add(1).max(1);
    let c = st.next_pause_cookie;
    st.active_pause_cookies.push(c);
    std::ptr::write_unaligned(cookie, c);
    S_OK
}

unsafe extern "win64" fn pump_resume(iface: *mut c_void, cookie: u32) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = ActiveImmAppObj::from_pump_iface(iface);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = st.active_pause_cookies.iter().position(|&c| c == cookie) {
        st.active_pause_cookies.swap_remove(pos);
        S_OK
    } else {
        E_INVALIDARG
    }
}

fn message_pump_owner_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pump_qi as *const () as usize,
            pump_add_ref as *const () as usize,
            pump_release as *const () as usize,
            pump_start as *const () as usize,
            pump_end as *const () as usize,
            pump_on_translate_message as *const () as usize,
            pump_pause as *const () as usize,
            pump_resume as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory (5 slots)
// ---------------------------------------------------------------------------

struct ActiveImmClassFactory;

impl Drop for ActiveImmClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFac = *mut ComObj<ActiveImmClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: PClassFac,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PClassFac,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let obj = ActiveImmAppObj::new();
    let hr = ActiveImmAppObj::qi(obj, riid, ppv);
    ActiveImmAppObj::release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PClassFac, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn class_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ActiveImmClassFactory> as *const () as usize,
            com_release::<ActiveImmClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (Wine 11.23 msimtf.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsimtfIsGuidMapEnable(
    _himc: usize,
    pb_guid_map_enable: *mut BOOL,
) -> BOOL {
    if !pb_guid_map_enable.is_null() {
        std::ptr::write_unaligned(pb_guid_map_enable, FALSE);
    }
    FALSE
}

pub unsafe extern "win64" fn MsimtfIsWindowFiltered(_hwnd: HWND) -> BOOL {
    let _ex = EXTRAS.lock().unwrap_or_else(|e| e.into_inner());
    FALSE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_CActiveIMM
        && clsid != CLSID_CActiveIMMAppEx
        && clsid != CLSID_CActiveIMMAppEx_Trident
    {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if riid.is_null() {
        return E_INVALIDARG;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(class_factory_vtbl(), ActiveImmClassFactory);
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw};
    use crate::types::TRUE;

    #[test]
    fn exports_present_in_msimtf_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "msimtf.dll")
            .expect("msimtf.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "MsimtfIsGuidMapEnable",
            "MsimtfIsWindowFiltered",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == sym),
                "missing export {sym}"
            );
        }
    }

    #[test]
    fn active_imm_multi_interface_and_imm32_delegation() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CActiveIMM, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut app: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[
                        0,
                        &IID_IActiveIMMApp as *const Guid as u64,
                        &mut app as *mut _ as u64,
                    ]
                ),
                Some(S_OK as u32 as u64)
            );
            assert!(!app.is_null());

            // QI to IActiveIMMMessagePumpOwner and back to canonical IUnknown.
            let mut pump: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(app, &IID_IActiveIMMMessagePumpOwner, &mut pump),
                S_OK
            );
            assert!(!pump.is_null());
            assert_ne!(pump, app);

            let mut unk_from_pump: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(pump, &IID_IUnknown, &mut unk_from_pump), S_OK);
            assert_eq!(unk_from_pump, app);
            com_call_release(unk_from_pump);

            // MessagePumpOwner Start/Pause/Resume/End lifecycle.
            assert_eq!(com_call_slot_raw(pump, 3, &[]), Some(S_OK as u32 as u64));
            let mut cookie: u32 = 0;
            assert_eq!(
                com_call_slot_raw(pump, 6, &[&mut cookie as *mut u32 as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_ne!(cookie, 0);
            assert_eq!(
                com_call_slot_raw(pump, 7, &[cookie as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(
                com_call_slot_raw(pump, 7, &[cookie as u64]),
                Some(E_INVALIDARG as u32 as u64)
            );
            assert_eq!(com_call_slot_raw(pump, 4, &[]), Some(S_OK as u32 as u64));
            com_call_release(pump);

            // CreateContext (slot 6), SetOpenStatus (slot 55), GetOpenStatus (slot 33).
            let mut himc: usize = 0;
            assert_eq!(
                com_call_slot_raw(app, 6, &[&mut himc as *mut usize as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_ne!(himc, 0);
            assert_eq!(
                com_call_slot_raw(app, 33, &[himc as u64]),
                Some(S_FALSE as u32 as u64)
            );
            assert_eq!(
                com_call_slot_raw(app, 55, &[himc as u64, TRUE as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(
                com_call_slot_raw(app, 33, &[himc as u64]),
                Some(S_OK as u32 as u64)
            );

            // SetStatusWindowPos (slot 56) & GetStatusWindowPos (slot 37) unaligned.
            let pos_in = [42i32, 99i32];
            assert_eq!(
                com_call_slot_raw(app, 56, &[himc as u64, pos_in.as_ptr() as u64]),
                Some(S_OK as u32 as u64)
            );
            let mut pos_raw = [0u8; 16];
            let pos_unaligned = pos_raw.as_mut_ptr().add(1) as *mut [i32; 2];
            assert_eq!(
                com_call_slot_raw(app, 37, &[himc as u64, pos_unaligned as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(std::ptr::read_unaligned(pos_unaligned), pos_in);

            // SetCompositionFontW (slot 50) & GetCompositionFontW (slot 18).
            let font_in = [0x5Au8; 92];
            assert_eq!(
                com_call_slot_raw(app, 50, &[himc as u64, font_in.as_ptr() as u64]),
                Some(S_OK as u32 as u64)
            );
            let mut font_out = [0u8; 92];
            assert_eq!(
                com_call_slot_raw(app, 18, &[himc as u64, font_out.as_mut_ptr() as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(font_out, font_in);

            // GetCodePageA (slot 64) & GetLangId (slot 65).
            let mut cp: u32 = 0;
            let mut lid: u16 = 0;
            assert_eq!(
                com_call_slot_raw(app, 64, &[0x0411, &mut cp as *mut u32 as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(cp, 932);
            assert_eq!(
                com_call_slot_raw(app, 65, &[0x0411, &mut lid as *mut u16 as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(lid, 0x0411);

            // EnumInputContext (slot 70) -> IEnumInputContext (Clone, Next, Reset, Skip).
            let mut en: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(app, 70, &[0, &mut en as *mut _ as u64]),
                Some(S_OK as u32 as u64)
            );
            assert!(!en.is_null());
            let mut fetched: u32 = 9;
            assert_eq!(
                com_call_slot_raw(en, 4, &[1, 0, &mut fetched as *mut u32 as u64]),
                Some(S_FALSE as u32 as u64)
            );
            assert_eq!(fetched, 0);
            com_call_release(en);

            // DestroyContext (slot 7).
            assert_eq!(
                com_call_slot_raw(app, 7, &[himc as u64]),
                Some(S_OK as u32 as u64)
            );

            // Helper exports.
            let mut guid_map: BOOL = TRUE;
            assert_eq!(MsimtfIsGuidMapEnable(0, &mut guid_map), FALSE);
            assert_eq!(guid_map, FALSE);
            assert_eq!(MsimtfIsWindowFiltered(std::ptr::null_mut()), FALSE);

            com_call_release(app);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn ex_and_trident_clsids_available() {
        unsafe {
            for clsid in [CLSID_CActiveIMMAppEx, CLSID_CActiveIMMAppEx_Trident] {
                let mut cf: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    DllGetClassObject(&clsid, &IID_IClassFactory, &mut cf),
                    S_OK
                );
                assert!(!cf.is_null());
                com_call_release(cf);
            }
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
