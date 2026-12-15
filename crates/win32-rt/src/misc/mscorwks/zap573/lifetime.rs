//! Workstation CLR 2.0, AMD64 `mscorwks.dll` (ImageBase `0x6427f330000`)
//! legacy NGen Zapper lifetime surface:
//! - `LegacyNGenCreateZapper` (RVA `0x7693e0`, VA `0x6427fa993e0`)
//! - `LegacyNGenFreeZapper` (RVA `0x79ea40`, VA `0x6427facea40`)
//! - `Zapper::Zapper(_NGenOptions *, bool)` (RVA `0x262030`, VA `0x6427f592030`)
//! - `ZapperOptions::ZapperOptions()` (RVA `0x271ee0`, VA `0x6427f5a1ee0`)
//! - `Zapper::Init(ZapperOptions *, bool)` (RVA `0x271fb4`, VA `0x6427f5a1fb4`)
//!
//! Containment and honesty boundaries:
//! - Zappers live in a private, typed, bounded, monotonic no-reuse handle
//!   table (`MAX_LIVE_ZAPPERS = 1024`) with non-canonical high-byte magic
//!   (`0x5A`). Handles are never inserted into the Win32 handle table and no
//!   guest-writable vtable or raw `Zapper` pointer is ever exposed.
//! - Only default zeroed `_NGenOptions` (`dwSize == 0x38` v2 and `0x10` legacy
//!   v1) are accepted; non-default fields return `E_NOTIMPL` and unsupported
//!   sizes return `E_INVALIDARG`.
//! - Real guest `ZapSet` is read with retail `REGUTIL::GetConfigString`
//!   precedence (`COMPlus_ZapSet` env -> `HKCU` -> `HKLM` under
//!   `Software\Microsoft\.NETFramework`, `REG_SZ` only), discards values longer
//!   than 3 UTF-16 code units (matching RVA `0x271ee0` cold `0x6427f813bb6`),
//!   and validates safe single-component suffixes. Non-default guest overrides
//!   for `RepositoryDir`, `RepositoryFlags`, `DisableIBC`,
//!   `NoProcedureSplitting`, and `UsePcRel32Calls` return `E_NOTIMPL`.
//! - Initializes a private internal `IMetaDataDispenserEx` with
//!   `MetaDataCheckDuplicatesFor |= 0x18000` and calls `InitializeFusion`.
//!   No JIT or native-image compilation is performed here.

use crate::advapi32::{self, RegGetValueW};
use crate::com::{guid, Guid};
use crate::heap::{OutputSpan, OutputWatch};
use crate::kernel32::{guest, memory};
use crate::misc::fusion::InitializeFusion;
use crate::misc::rometadata::{
    CLSID_CorMetaDataDispenser, IID_IMetaDataDispenserEx, MetaDataGetDispenser,
};
use crate::path;
use crate::process;
use crate::strings::to_wide_z;
use crate::types::{
    err, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT,
    INVALID_HANDLE_VALUE, S_OK,
};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex};

const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;

const NGEN_OPTIONS_V1_SIZE: usize = 0x10;
const NGEN_OPTIONS_V2_SIZE: usize = 0x38;

const MAX_LIVE_ZAPPERS: usize = 1024;
const HANDLE_MAGIC_SHIFT: u32 = 56;
const HANDLE_MAGIC: u64 = 0x5A;
const HANDLE_KIND_SHIFT: u32 = 52;
const HANDLE_KIND_MASK: u64 = 0xF;
const HANDLE_KIND_ZAPPER: u64 = 0x1;
const HANDLE_GEN_SHIFT: u32 = 16;
const HANDLE_GEN_MASK: u64 = (1u64 << 36) - 1;
const HANDLE_SLOT_MASK: u64 = 0xFFFF;

const FRAMEWORK_SUBKEY: &str = r"Software\Microsoft\.NETFramework";
const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const REG_SZ: u32 = 1;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const RRF_NOEXPAND: u32 = 0x1000_0000;
const MAX_REG_STRING_UNITS: usize = 260;

// Verified from mscorwks.dll VA 0x6427f35d5f0 and Zapper::Init (RVA 0x271fb4).
const META_DATA_CHECK_DUPLICATES_FOR: Guid = guid("30fe7be8-d7d9-11d2-9f80-00c04f79a0a3");
const MD_DUP_MASK: u32 = 0x0001_8000;
const VT_UI4: u16 = 19;

struct Dispenser {
    raw: *mut c_void,
}

// SAFETY: `raw` is a privately-owned `ComObj<DispenserInner>` created directly
// by `rometadata::MetaDataGetDispenser` and never exposed to guest memory. Its
// inner state is `Mutex<HashMap<Guid, [u8; 24]>>`, refcounting is `AtomicU32`,
// and its vtable lives in an immutable static `OnceLock`.
unsafe impl Send for Dispenser {}
unsafe impl Sync for Dispenser {}

impl Dispenser {
    unsafe fn new() -> Result<Self, HRESULT> {
        let mut raw: *mut c_void = null_mut();
        let hr = MetaDataGetDispenser(
            &CLSID_CorMetaDataDispenser,
            &IID_IMetaDataDispenserEx,
            &mut raw,
        );
        if hr < 0 {
            return Err(hr);
        }
        if raw.is_null() {
            return Err(E_FAIL);
        }
        let dispenser = Self { raw };
        dispenser.configure_duplicate_checks()?;
        Ok(dispenser)
    }

    unsafe fn slot(&self, index: usize) -> Result<usize, HRESULT> {
        let vtbl = std::ptr::read_unaligned(self.raw as *const *const usize);
        if vtbl.is_null() {
            return Err(E_FAIL);
        }
        let entry = std::ptr::read_unaligned(vtbl.add(index));
        if entry == 0 {
            return Err(E_FAIL);
        }
        Ok(entry)
    }

    // Mirrors Zapper::Init (RVA 0x271fb4): GetOption(slot 7) -> |= 0x18000 -> SetOption(slot 6).
    unsafe fn configure_duplicate_checks(&self) -> Result<(), HRESULT> {
        type GetOptionFn = unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u8) -> HRESULT;
        type SetOptionFn = unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT;

        let get_option: GetOptionFn = std::mem::transmute(self.slot(7)?);
        let set_option: SetOptionFn = std::mem::transmute(self.slot(6)?);

        let mut variant = [0u8; 24];
        let get_hr = get_option(
            self.raw,
            &META_DATA_CHECK_DUPLICATES_FOR,
            variant.as_mut_ptr(),
        );
        if get_hr < 0 {
            variant = [0u8; 24];
        }
        if u16::from_le_bytes([variant[0], variant[1]]) == 0 {
            variant[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
        }
        let current = u32::from_le_bytes([variant[8], variant[9], variant[10], variant[11]]);
        variant[8..12].copy_from_slice(&(current | MD_DUP_MASK).to_le_bytes());

        let set_hr = set_option(self.raw, &META_DATA_CHECK_DUPLICATES_FOR, variant.as_ptr());
        if set_hr < 0 {
            return Err(set_hr);
        }
        Ok(())
    }
}

impl Drop for Dispenser {
    fn drop(&mut self) {
        unsafe {
            if let Ok(entry) = self.slot(2) {
                let release: unsafe extern "win64" fn(*mut c_void) -> u32 =
                    std::mem::transmute(entry);
                let _ = release(self.raw);
            }
        }
    }
}

pub(in crate::misc::mscorwks) struct Zapper {
    pub(super) zap_set: Option<String>,
    _dispenser: Dispenser,
}

struct ZapperSlot {
    generation: u64,
    entry: Option<Arc<Zapper>>,
}

struct ZapperTable {
    capacity: usize,
    slots: Vec<ZapperSlot>,
    free: Vec<usize>,
    next_gen: u64,
}

impl ZapperTable {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.min(HANDLE_SLOT_MASK as usize),
            slots: Vec::new(),
            free: Vec::new(),
            next_gen: 1,
        }
    }

    fn encode(generation: u64, slot: usize) -> HANDLE {
        let raw = (HANDLE_MAGIC << HANDLE_MAGIC_SHIFT)
            | (HANDLE_KIND_ZAPPER << HANDLE_KIND_SHIFT)
            | ((generation & HANDLE_GEN_MASK) << HANDLE_GEN_SHIFT)
            | ((slot as u64) & HANDLE_SLOT_MASK);
        raw as usize as HANDLE
    }

    fn decode(handle: HANDLE) -> Option<(usize, u64)> {
        let raw = handle as usize as u64;
        if (raw >> HANDLE_MAGIC_SHIFT) != HANDLE_MAGIC {
            return None;
        }
        if ((raw >> HANDLE_KIND_SHIFT) & HANDLE_KIND_MASK) != HANDLE_KIND_ZAPPER {
            return None;
        }
        let generation = (raw >> HANDLE_GEN_SHIFT) & HANDLE_GEN_MASK;
        if generation == 0 {
            return None;
        }
        let slot = (raw & HANDLE_SLOT_MASK) as usize;
        Some((slot, generation))
    }

    fn insert(&mut self, entry: Arc<Zapper>) -> Option<HANDLE> {
        let generation = self.next_gen;
        if generation == 0 || generation > HANDLE_GEN_MASK {
            return None;
        }
        let idx = if let Some(idx) = self.free.pop() {
            let slot = &mut self.slots[idx];
            slot.generation = generation;
            slot.entry = Some(entry);
            idx
        } else {
            if self.slots.len() >= self.capacity {
                return None;
            }
            let idx = self.slots.len();
            self.slots.push(ZapperSlot {
                generation,
                entry: Some(entry),
            });
            idx
        };
        self.next_gen = generation + 1;
        Some(Self::encode(generation, idx))
    }

    fn get(&self, handle: HANDLE) -> Option<Arc<Zapper>> {
        let (idx, generation) = Self::decode(handle)?;
        let slot = self.slots.get(idx)?;
        if slot.generation != generation {
            return None;
        }
        slot.entry.as_ref().map(Arc::clone)
    }

    fn remove(&mut self, handle: HANDLE) -> Option<Arc<Zapper>> {
        let (idx, generation) = Self::decode(handle)?;
        let slot = self.slots.get_mut(idx)?;
        if slot.generation != generation {
            return None;
        }
        let removed = slot.entry.take()?;
        slot.generation = 0;
        self.free.push(idx);
        Some(removed)
    }
}

static ZAPPERS: LazyLock<Mutex<ZapperTable>> =
    LazyLock::new(|| Mutex::new(ZapperTable::with_capacity(MAX_LIVE_ZAPPERS)));

pub(super) fn acquire(h: HANDLE) -> Option<Arc<Zapper>> {
    if crate::shadow::heap_on() || h.is_null() || h == INVALID_HANDLE_VALUE {
        return None;
    }
    let table = LazyLock::get(&ZAPPERS)?;
    let guard = crate::thread::defer_lock(table);
    guard.get(h)
}

enum WatchedHandle {
    Span {
        ptr: *mut HANDLE,
        span: OutputSpan,
    },
    Staged {
        ptr: *mut HANDLE,
        watch: OutputWatch,
        generation: u64,
    },
}

impl WatchedHandle {
    unsafe fn capture(ptr: *mut HANDLE) -> Option<Self> {
        const LEN: usize = size_of::<HANDLE>();
        let addr = ptr as usize;
        if ptr.is_null() || addr.checked_add(LEN)? > isize::MAX as usize {
            return None;
        }
        if memory::needs_io_write_staging(addr, LEN) || memory::write_watch_allocation(addr) {
            let watch = OutputWatch::new(addr, LEN)?;
            let generation = memory::allocation_generation(addr)?;
            return memory::guest_io_accessible(addr, LEN, true).then_some(Self::Staged {
                ptr,
                watch,
                generation,
            });
        }
        let span = OutputSpan::capture(addr, LEN, |a, n| memory::inaccessible(a, n, true).is_none())?;
        Some(Self::Span { ptr, span })
    }

    unsafe fn write(&self, value: HANDLE) -> bool {
        match self {
            Self::Span { ptr, span } => span.publish(None, || ptr.write_unaligned(value)),
            Self::Staged {
                ptr,
                watch,
                generation,
            } => watch
                .with_live(|| {
                    memory::write_guest_io_generation(
                        ptr.cast(),
                        &(value as usize).to_le_bytes(),
                        *generation,
                    )
                    .is_ok()
                })
                .unwrap_or(false),
        }
    }
}

unsafe fn validate_options(options: *const u8) -> Result<(), HRESULT> {
    if options.is_null() {
        return Err(E_POINTER);
    }
    let input = guest::RecordInput::new(options as usize, 4).ok_or(E_POINTER)?;
    let mut header = [0u8; 4];
    if !input.copy(options, &mut header) {
        return Err(E_POINTER);
    }
    let dw_size = u32::from_le_bytes(header) as usize;
    if dw_size != NGEN_OPTIONS_V1_SIZE && dw_size != NGEN_OPTIONS_V2_SIZE {
        return Err(E_INVALIDARG);
    }
    let mut raw = [0u8; NGEN_OPTIONS_V2_SIZE];
    if !input.copy(options, &mut raw[..dw_size]) {
        return Err(E_POINTER);
    }
    if raw[..4] != header {
        return Err(E_INVALIDARG);
    }
    if raw[4..dw_size].iter().any(|&b| b != 0) {
        return Err(E_NOTIMPL);
    }
    Ok(())
}

enum RegString {
    Value(String),
    TooLong,
}

unsafe fn read_reg_sz(root: HANDLE, field: &str) -> Option<RegString> {
    let sub_w = to_wide_z(FRAMEWORK_SUBKEY);
    let name_w = to_wide_z(field);
    let mut ty = 0u32;
    let mut buf = [0u16; MAX_REG_STRING_UNITS];
    let mut cb = (buf.len() * 2) as u32;
    let rc = RegGetValueW(
        root,
        sub_w.as_ptr(),
        name_w.as_ptr(),
        RRF_RT_REG_SZ | RRF_NOEXPAND,
        &mut ty,
        buf.as_mut_ptr().cast(),
        &mut cb,
    );
    if rc == err::ERROR_MORE_DATA && ty == REG_SZ {
        return Some(RegString::TooLong);
    }
    if rc != err::ERROR_SUCCESS || ty != REG_SZ {
        return None;
    }
    let units = (cb as usize / 2).min(buf.len());
    let len = buf[..units].iter().position(|&u| u == 0).unwrap_or(units);
    Some(RegString::Value(String::from_utf16_lossy(&buf[..len])))
}

// Mirrors REGUTIL::GetConfigString (VA 0x6427f438ed8): COMPlus_<name> -> HKCU -> HKLM (REG_SZ).
unsafe fn read_config_string(field: &str) -> Option<RegString> {
    let env_name = format!("COMPlus_{field}");
    if let Some(raw) = process::get_env(&env_name) {
        let trimmed = raw.split('\0').next().unwrap_or("");
        return Some(RegString::Value(trimmed.to_owned()));
    }
    if let Some(value) = read_reg_sz(HKEY_CURRENT_USER, field) {
        return Some(value);
    }
    read_reg_sz(HKEY_LOCAL_MACHINE, field)
}

// Mirrors MSVCR80!wcstoul(str, &end, 16) used by REGUTIL::GetConfigDWORD (VA 0x6427f7913d0).
fn parse_config_dword_env(raw: &str) -> Option<u32> {
    let s = raw
        .split('\0')
        .next()
        .unwrap_or("")
        .trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (neg, rest) = if let Some(after) = s.strip_prefix('-') {
        (true, after)
    } else if let Some(after) = s.strip_prefix('+') {
        (false, after)
    } else {
        (false, s)
    };
    let digits_src = match rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        Some(after) if after.as_bytes().first().is_some_and(u8::is_ascii_hexdigit) => after,
        _ => rest,
    };
    let count = digits_src
        .bytes()
        .take_while(u8::is_ascii_hexdigit)
        .count();
    if count == 0 {
        return None;
    }
    let mut acc = 0u32;
    for b in &digits_src.as_bytes()[..count] {
        let digit = match *b {
            b'0'..=b'9' => (b - b'0') as u32,
            b'a'..=b'f' => (b - b'a' + 10) as u32,
            b'A'..=b'F' => (b - b'A' + 10) as u32,
            _ => unreachable!(),
        };
        acc = acc.saturating_mul(16).saturating_add(digit);
    }
    Some(if neg { acc.wrapping_neg() } else { acc })
}

// Mirrors REGUTIL::GetConfigDWORD (VA 0x6427f501080): COMPlus_<name> (hex) -> HKCU -> HKLM.
fn read_config_dword(field: &str, default: u32) -> u32 {
    let env_name = format!("COMPlus_{field}");
    if let Some(raw) = process::get_env(&env_name) {
        if let Some(val) = parse_config_dword_env(&raw) {
            return val;
        }
    }
    if let Ok(Some(val)) = advapi32::registry_dword(false, FRAMEWORK_SUBKEY, field) {
        return val;
    }
    if let Ok(Some(val)) = advapi32::registry_dword(true, FRAMEWORK_SUBKEY, field) {
        return val;
    }
    default
}

fn valid_zap_set(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 3
        && !value.starts_with(['.', ' '])
        && !value.ends_with(['.', ' '])
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && path::device_name(value).is_none()
}

unsafe fn read_guest_config() -> Result<Option<String>, HRESULT> {
    // Reject non-default repository and codegen overrides checked by Zapper::Zapper (0x262030)
    // and ZapperOptions::ZapperOptions (0x271ee0).
    match read_config_string("RepositoryDir") {
        Some(RegString::TooLong) => return Err(E_NOTIMPL),
        Some(RegString::Value(s)) if !s.is_empty() => return Err(E_NOTIMPL),
        _ => {}
    }
    if read_config_dword("RepositoryFlags", 0) != 0
        || read_config_dword("DisableIBC", 0) != 0
        || read_config_dword("NoProcedureSplitting", 0) != 0
        || (read_config_dword("UsePcRel32Calls", 1) & 1) == 0
    {
        return Err(E_NOTIMPL);
    }

    // ZapperOptions::ZapperOptions (0x271ee0, cold 0x6427f813bb6): ZapSet values longer
    // than 3 UTF-16 code units are discarded as NULL.
    match read_config_string("ZapSet") {
        None | Some(RegString::TooLong) => Ok(None),
        Some(RegString::Value(s)) => {
            let units = s.encode_utf16().count();
            if units == 0 || units > 3 {
                return Ok(None);
            }
            if !valid_zap_set(&s) {
                return Err(E_INVALIDARG);
            }
            Ok(Some(s))
        }
    }
}

pub(in crate::misc::mscorwks) unsafe fn default_zapper() -> Result<Arc<Zapper>, HRESULT> {
    if crate::shadow::heap_on() {
        return Err(E_NOTIMPL);
    }
    let zap_set = read_guest_config()?;
    super::require_default_store()?;
    let dispenser = Dispenser::new()?;
    let fusion_hr = InitializeFusion();
    if fusion_hr < 0 {
        return Err(fusion_hr);
    }

    Ok(Arc::new(Zapper {
        zap_set,
        _dispenser: dispenser,
    }))
}

unsafe fn create_zapper_with(
    watched: &WatchedHandle,
    options: *const u8,
) -> Result<HANDLE, HRESULT> {
    validate_options(options)?;
    let zapper = default_zapper()?;
    let handle = {
        let mut table = crate::thread::defer_lock(&ZAPPERS);
        table.insert(zapper).ok_or(E_OUTOFMEMORY)?
    };

    if !watched.write(handle) {
        let removed = {
            let mut table = crate::thread::defer_lock(&ZAPPERS);
            table.remove(handle)
        };
        drop(removed);
        return Err(E_POINTER);
    }
    Ok(handle)
}

pub unsafe extern "win64" fn LegacyNGenCreateZapper(
    out: *mut HANDLE,
    options: *const u8,
) -> i32 {
    if crate::shadow::heap_on() {
        return E_NOTIMPL;
    }
    let Some(watched) = WatchedHandle::capture(out) else {
        return E_POINTER;
    };
    match create_zapper_with(&watched, options) {
        Ok(_) => S_OK,
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn LegacyNGenFreeZapper(h: HANDLE) -> i32 {
    if crate::shadow::heap_on() {
        return E_NOTIMPL;
    }
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return E_HANDLE;
    }
    let removed = {
        let mut table = crate::thread::defer_lock(&ZAPPERS);
        table.remove(h)
    };
    match removed {
        Some(zapper) => {
            drop(zapper);
            S_OK
        }
        None => E_HANDLE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        MEM_WRITE_WATCH, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use std::ptr::null;

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_EXPAND_SZ: u32 = 2;
    const REG_DWORD: u32 = 4;

    static TEST_CONFIG_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        name: &'static str,
        prev: Option<String>,
    }

    impl EnvGuard {
        fn set(name: &'static str, value: Option<&str>) -> Self {
            let prev = process::get_env(name);
            process::set_env(name, value);
            Self { name, prev }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            process::set_env(self.name, self.prev.as_deref());
        }
    }

    struct RegValueGuard {
        root: HANDLE,
        field: &'static str,
    }

    impl RegValueGuard {
        unsafe fn set_raw(root: HANDLE, field: &'static str, ty: u32, data: &[u8]) -> Self {
            let sub_w = to_wide_z(FRAMEWORK_SUBKEY);
            let field_w = to_wide_z(field);
            let mut hkey: HANDLE = null_mut();
            let rc = RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hkey,
                null_mut(),
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
            let rc = RegSetValueExW(
                hkey,
                field_w.as_ptr(),
                0,
                ty,
                data.as_ptr(),
                data.len() as u32,
            );
            let _ = RegCloseKey(hkey);
            assert_eq!(rc, err::ERROR_SUCCESS);
            Self { root, field }
        }

        unsafe fn set_sz(root: HANDLE, field: &'static str, value: &str) -> Self {
            let wide = to_wide_z(value);
            let bytes: Vec<u8> = wide.into_iter().flat_map(u16::to_le_bytes).collect();
            Self::set_raw(root, field, REG_SZ, &bytes)
        }

        unsafe fn set_dword(root: HANDLE, field: &'static str, value: u32) -> Self {
            Self::set_raw(root, field, REG_DWORD, &value.to_le_bytes())
        }
    }

    impl Drop for RegValueGuard {
        fn drop(&mut self) {
            unsafe {
                let sub_w = to_wide_z(FRAMEWORK_SUBKEY);
                let field_w = to_wide_z(self.field);
                let mut hkey: HANDLE = null_mut();
                if RegCreateKeyExW(
                    self.root,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ) == err::ERROR_SUCCESS
                {
                    let _ = RegDeleteValueW(hkey, field_w.as_ptr());
                    let _ = RegCloseKey(hkey);
                }
            }
        }
    }

    fn default_v2_options() -> [u8; NGEN_OPTIONS_V2_SIZE] {
        let mut buf = [0u8; NGEN_OPTIONS_V2_SIZE];
        buf[0..4].copy_from_slice(&(NGEN_OPTIONS_V2_SIZE as u32).to_le_bytes());
        buf
    }

    fn default_v1_options() -> [u8; NGEN_OPTIONS_V1_SIZE] {
        let mut buf = [0u8; NGEN_OPTIONS_V1_SIZE];
        buf[0..4].copy_from_slice(&(NGEN_OPTIONS_V1_SIZE as u32).to_le_bytes());
        buf
    }

    unsafe fn dispenser_dup_option(zapper: &Zapper) -> (u16, u32) {
        type GetOptionFn = unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u8) -> HRESULT;
        let get_option: GetOptionFn = std::mem::transmute(zapper._dispenser.slot(7).unwrap());
        let mut var = [0u8; 24];
        assert_eq!(
            get_option(
                zapper._dispenser.raw,
                &META_DATA_CHECK_DUPLICATES_FOR,
                var.as_mut_ptr()
            ),
            S_OK
        );
        let vt = u16::from_le_bytes([var[0], var[1]]);
        let val = u32::from_le_bytes([var[8], var[9], var[10], var[11]]);
        (vt, val)
    }

    #[test]
    fn create_and_free_default_v2_and_v1_options_with_dispenser_configured() {
        let _lock = TEST_CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _clear = EnvGuard::set("COMPlus_ZapSet", None);

        unsafe {
            let v2 = default_v2_options();
            let mut h1: HANDLE = null_mut();
            assert_eq!(LegacyNGenCreateZapper(&mut h1, v2.as_ptr()), S_OK);
            assert!(!h1.is_null());
            assert_eq!((h1 as usize as u64) >> HANDLE_MAGIC_SHIFT, HANDLE_MAGIC);

            let acquired = acquire(h1).expect("live zapper handle must resolve");
            assert_eq!(acquired.zap_set, None);
            assert_eq!(dispenser_dup_option(&acquired), (VT_UI4, MD_DUP_MASK));

            // Freeing removes the handle immediately while an in-flight Arc stays valid.
            assert_eq!(LegacyNGenFreeZapper(h1), S_OK);
            assert!(acquire(h1).is_none());
            assert_eq!(LegacyNGenFreeZapper(h1), E_HANDLE);
            assert_eq!(dispenser_dup_option(&acquired), (VT_UI4, MD_DUP_MASK));
            drop(acquired);

            let v1 = default_v1_options();
            let mut h2: HANDLE = null_mut();
            assert_eq!(LegacyNGenCreateZapper(&mut h2, v1.as_ptr()), S_OK);
            assert_ne!(h1, h2, "monotonic table must never reuse a freed handle");
            assert!(acquire(h2).is_some());
            assert_eq!(LegacyNGenFreeZapper(h2), S_OK);
            assert_eq!(LegacyNGenFreeZapper(h2), E_HANDLE);
        }
    }

    #[test]
    fn rejects_null_invalid_and_nondefault_options_and_invalid_handles() {
        let _lock = TEST_CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        unsafe {
            let v2 = default_v2_options();
            assert_eq!(LegacyNGenCreateZapper(null_mut(), v2.as_ptr()), E_POINTER);

            let sentinel = 0x1234usize as HANDLE;
            let mut out = sentinel;
            assert_eq!(LegacyNGenCreateZapper(&mut out, null()), E_POINTER);
            assert_eq!(out, sentinel);

            for bad_size in [0u32, 4, 0x0f, 0x14, 0x37, 0x3c] {
                let mut raw = [0u8; 0x40];
                raw[0..4].copy_from_slice(&bad_size.to_le_bytes());
                assert_eq!(LegacyNGenCreateZapper(&mut out, raw.as_ptr()), E_INVALIDARG);
                assert_eq!(out, sentinel);
            }

            for offset in [4usize, 6, 7, 8, 0x10, 0x18, 0x20, 0x33, 0x34] {
                let mut raw = default_v2_options();
                raw[offset] = 1;
                assert_eq!(LegacyNGenCreateZapper(&mut out, raw.as_ptr()), E_NOTIMPL);
                assert_eq!(out, sentinel);
            }

            for offset in [4usize, 7, 8, 15] {
                let mut raw = default_v1_options();
                raw[offset] = 1;
                assert_eq!(LegacyNGenCreateZapper(&mut out, raw.as_ptr()), E_NOTIMPL);
                assert_eq!(out, sentinel);
            }

            for bad_handle in [
                null_mut(),
                INVALID_HANDLE_VALUE,
                0x100usize as HANDLE,
                ((0xEEu64 << HANDLE_MAGIC_SHIFT) | (1u64 << HANDLE_GEN_SHIFT)) as usize as HANDLE,
                ((HANDLE_MAGIC << HANDLE_MAGIC_SHIFT)
                    | (0x2u64 << HANDLE_KIND_SHIFT)
                    | (1u64 << HANDLE_GEN_SHIFT)) as usize as HANDLE,
                ((HANDLE_MAGIC << HANDLE_MAGIC_SHIFT) | (HANDLE_KIND_ZAPPER << HANDLE_KIND_SHIFT))
                    as usize as HANDLE,
                ZapperTable::encode(1, MAX_LIVE_ZAPPERS + 5),
            ] {
                assert!(acquire(bad_handle).is_none());
                assert_eq!(LegacyNGenFreeZapper(bad_handle), E_HANDLE);
            }
        }
    }

    #[test]
    fn reads_guest_zap_set_with_env_hkcu_hklm_precedence_and_validates_paths() {
        let _lock = TEST_CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let opts = default_v2_options();

        unsafe {
            let _env_clear = EnvGuard::set("COMPlus_ZapSet", None);
            let _hklm = RegValueGuard::set_sz(HKEY_LOCAL_MACHINE, "ZapSet", "lm1");

            let mut h: HANDLE = null_mut();
            assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), S_OK);
            assert_eq!(acquire(h).unwrap().zap_set.as_deref(), Some("lm1"));
            assert_eq!(LegacyNGenFreeZapper(h), S_OK);

            {
                let _hkcu_wrong_type = RegValueGuard::set_dword(HKEY_CURRENT_USER, "ZapSet", 7);
                assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), S_OK);
                assert_eq!(acquire(h).unwrap().zap_set.as_deref(), Some("lm1"));
                assert_eq!(LegacyNGenFreeZapper(h), S_OK);
            }

            {
                let expand_bytes: Vec<u8> = to_wide_z("exp")
                    .into_iter()
                    .flat_map(u16::to_le_bytes)
                    .collect();
                let _hkcu_expand = RegValueGuard::set_raw(
                    HKEY_CURRENT_USER,
                    "ZapSet",
                    REG_EXPAND_SZ,
                    &expand_bytes,
                );
                assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), S_OK);
                assert_eq!(acquire(h).unwrap().zap_set.as_deref(), Some("lm1"));
                assert_eq!(LegacyNGenFreeZapper(h), S_OK);
            }

            let _hkcu = RegValueGuard::set_sz(HKEY_CURRENT_USER, "ZapSet", "cu2");
            assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), S_OK);
            assert_eq!(acquire(h).unwrap().zap_set.as_deref(), Some("cu2"));
            assert_eq!(LegacyNGenFreeZapper(h), S_OK);

            {
                let _env = EnvGuard::set("COMPlus_ZapSet", Some("ev3"));
                assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), S_OK);
                assert_eq!(acquire(h).unwrap().zap_set.as_deref(), Some("ev3"));
                assert_eq!(LegacyNGenFreeZapper(h), S_OK);
            }

            {
                let _env_long = EnvGuard::set("COMPlus_ZapSet", Some("abcd"));
                assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), S_OK);
                assert_eq!(acquire(h).unwrap().zap_set, None);
                assert_eq!(LegacyNGenFreeZapper(h), S_OK);
            }

            {
                let _env_empty = EnvGuard::set("COMPlus_ZapSet", Some(""));
                assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), S_OK);
                assert_eq!(acquire(h).unwrap().zap_set, None);
                assert_eq!(LegacyNGenFreeZapper(h), S_OK);
            }

            for bad in ["..", ".", r"a\b", "a/b", "a:b", "a#b", "NUL", "a "] {
                let _env_bad = EnvGuard::set("COMPlus_ZapSet", Some(bad));
                assert_eq!(
                    LegacyNGenCreateZapper(&mut h, opts.as_ptr()),
                    E_INVALIDARG,
                    "unsafe ZapSet {bad:?} must be rejected"
                );
            }
        }
    }

    #[test]
    fn rejects_unsupported_registry_and_env_overrides() {
        let _lock = TEST_CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let opts = default_v2_options();

        unsafe {
            let mut h: HANDLE = null_mut();
            {
                let _g = EnvGuard::set("COMPlus_RepositoryDir", Some(r"C:\custom"));
                assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), E_NOTIMPL);
            }
            {
                let _g = RegValueGuard::set_sz(HKEY_CURRENT_USER, "RepositoryDir", r"C:\repo");
                assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), E_NOTIMPL);
            }
            for (name, val) in [
                ("COMPlus_RepositoryFlags", "1"),
                ("COMPlus_DisableIBC", "0x1"),
                ("COMPlus_NoProcedureSplitting", "1"),
                ("COMPlus_UsePcRel32Calls", "0"),
            ] {
                let _g = EnvGuard::set(name, Some(val));
                assert_eq!(
                    LegacyNGenCreateZapper(&mut h, opts.as_ptr()),
                    E_NOTIMPL,
                    "{name}={val}"
                );
            }
            {
                let _g = EnvGuard::set("COMPlus_UsePcRel32Calls", Some("1"));
                assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), S_OK);
                assert_eq!(LegacyNGenFreeZapper(h), S_OK);
            }
            {
                let _g = RegValueGuard::set_dword(HKEY_CURRENT_USER, "DisableIBC", 1);
                assert_eq!(LegacyNGenCreateZapper(&mut h, opts.as_ptr()), E_NOTIMPL);
            }
        }
    }

    #[test]
    fn watched_unaligned_output_write_watch_and_generation_safe_rollback() {
        let _lock = TEST_CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        unsafe {
            // Unaligned out (+1) and unaligned options (+3).
            let mut out_buf = [0xAAu8; 16];
            let mut opt_buf = [0u8; NGEN_OPTIONS_V2_SIZE + 8];
            opt_buf[3..3 + NGEN_OPTIONS_V2_SIZE].copy_from_slice(&default_v2_options());
            let unaligned_out = out_buf.as_mut_ptr().add(1).cast::<HANDLE>();
            let unaligned_opt = opt_buf.as_ptr().add(3);
            assert_eq!(LegacyNGenCreateZapper(unaligned_out, unaligned_opt), S_OK);
            let h = unaligned_out.read_unaligned();
            assert!(acquire(h).is_some());
            assert_eq!(LegacyNGenFreeZapper(h), S_OK);

            // Read-only and no-access output pages return E_POINTER.
            let opts = default_v2_options();
            let ro = VirtualAlloc(null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!ro.is_null());
            let mut old_prot = 0u32;
            assert_ne!(VirtualProtect(ro, 0x10000, PAGE_READONLY, &mut old_prot), 0);
            assert_eq!(LegacyNGenCreateZapper(ro.cast(), opts.as_ptr()), E_POINTER);
            assert_ne!(VirtualProtect(ro, 0x10000, PAGE_NOACCESS, &mut old_prot), 0);
            assert_eq!(LegacyNGenCreateZapper(ro.cast(), opts.as_ptr()), E_POINTER);
            assert_ne!(VirtualFree(ro, 0, MEM_RELEASE), 0);

            // MEM_WRITE_WATCH unaligned output succeeds via staged generation write.
            let ww = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            );
            assert!(!ww.is_null());
            let ww_out = ww.cast::<u8>().add(5).cast::<HANDLE>();
            assert_eq!(LegacyNGenCreateZapper(ww_out, opts.as_ptr()), S_OK);
            let ww_h = ww_out.read_unaligned();
            assert!(acquire(ww_h).is_some());
            assert_eq!(LegacyNGenFreeZapper(ww_h), S_OK);
            assert_ne!(VirtualFree(ww, 0, MEM_RELEASE), 0);

            // Generation-safe rollback when VM output is freed and reallocated at the same VA.
            let base = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let ptr = base.cast::<u8>().add(5).cast::<HANDLE>();
            let watched = WatchedHandle::capture(ptr).expect("initial writable capture");
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
            let reallocated =
                VirtualAlloc(base, 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert_eq!(reallocated, base);
            ptr.write_unaligned(0xDEADusize as HANDLE);

            let (before_live, before_gen) = {
                let table = crate::thread::defer_lock(&ZAPPERS);
                let live = table.slots.iter().filter(|s| s.entry.is_some()).count();
                (live, table.next_gen)
            };
            assert_eq!(create_zapper_with(&watched, opts.as_ptr()), Err(E_POINTER));
            assert_eq!(ptr.read_unaligned(), 0xDEADusize as HANDLE);
            let (after_live, after_gen) = {
                let table = crate::thread::defer_lock(&ZAPPERS);
                let live = table.slots.iter().filter(|s| s.entry.is_some()).count();
                (live, table.next_gen)
            };
            assert_eq!(after_live, before_live);
            assert_eq!(after_gen, before_gen + 1);
            assert_ne!(VirtualFree(reallocated, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn bounded_table_enforces_capacity_and_monotonic_no_reuse() {
        unsafe {
            let mut table = ZapperTable::with_capacity(2);
            let make = || {
                Arc::new(Zapper {
                    zap_set: None,
                    _dispenser: Dispenser::new().unwrap(),
                })
            };

            let h1 = table.insert(make()).unwrap();
            let h2 = table.insert(make()).unwrap();
            assert!(table.insert(make()).is_none());

            assert!(table.remove(h1).is_some());
            assert!(table.get(h1).is_none());
            assert!(table.remove(h1).is_none());

            let h3 = table.insert(make()).unwrap();
            assert_ne!(h3, h1);
            assert_ne!(h3, h2);
            assert!(table.get(h1).is_none());
            assert!(table.get(h3).is_some());

            // Exhausting the 36-bit generation space stops issuing handles instead of wrapping.
            assert!(table.remove(h2).is_some());
            table.next_gen = HANDLE_GEN_MASK + 1;
            assert!(table.insert(make()).is_none());
            assert!(table.remove(h3).is_some());
        }
    }
}
