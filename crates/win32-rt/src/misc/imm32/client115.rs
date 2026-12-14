//! Legacy IMM32 client input-context and IME DPI lock/unlock exports.
//!
//! ABI and behavioral contracts verified directly from retail Windows 10 x64
//! `imm32.dll` (SHA-256 `676b997f913bef15fef33edf7dc93ca45649552d2b11df177a6ac5becc72d788`,
//! matched `imm32.pdb` `25CADF3461984B627EDDA4DCD483EFFA1`) and 10.0.10240.16384
//! (`cc7ae51d7d116d2867fc9398ae962e8faf4d7684d28e88094c11144e150712a4`):
//! - `ImmLockClientImc` (ord #106, RVA `0x46d0`) / `ImmUnlockClientImc` (ord #132, RVA `0x49c0`)
//! - `ImmLockImeDpi` (ord #109, RVA `0x5a30`) / `ImmUnlockImeDpi` (ord #135, RVA `0x5b00`)
//!
//! `ImmSendMessageToActiveDefImeWndW` is absent from retail Win10 x64 `imm32.dll`
//! (10240 and later), MinGW-w64 `lib32`/`lib-common/imm32.def`, and ReactOS
//! `win32ss/user/imm32/imm32.spec`, and remains an unverified legacy stub.

use super::*;
use crate::kernel32::memory::LocalView;
use crate::ntdll::{RtlDeleteCriticalSection, RtlInitializeCriticalSection};
use crate::sync::CriticalSection;
use std::sync::atomic::AtomicI32;
use std::sync::Arc;

const INPUTCONTEXTDX_SIZE: usize = 0x190; // 400 bytes on Win64 (InternalImmLockIMC 0x3301)

const CLIENTIMC_WIDE: u32 = 0x0001;
const CLIENTIMC_DESTROY: u32 = 0x0040;
const CLIENTIMC_LOCKED: u32 = 0x0100;

const IMEDPI_FLAG_UNLOADED: u32 = 0x0001;
const IMEDPI_FLAG_LOCKED: u32 = 0x0002;
const IME_PROP_END_UNLOAD: u32 = 0x0001;

// LocalLock and ImmLockIMC must see the same stable bytes. Keep the view
// and allocation alive independently of any guest-writable handle field.
struct InputBacking {
    view: LocalView,
}

// The context table serializes owner-side mutation. The final reader may
// release the backing on another thread, but never interprets its bytes.
unsafe impl Sync for InputBacking {}
pub(super) struct InputStorage(Arc<InputBacking>);

impl InputStorage {
    pub(super) fn new(init: InputContext) -> Option<Self> {
        let view = LocalView::new(INPUTCONTEXTDX_SIZE)?;
        unsafe { view.data().cast::<InputContext>().write(init) };
        Some(Self(Arc::new(InputBacking { view })))
    }

    pub(super) fn get(&self) -> *mut InputContext { self.0.view.data().cast() }
    pub(super) fn get_mut(&mut self) -> &mut InputContext { unsafe { &mut *self.get() } }
    fn local_handle(&self) -> usize { self.0.view.handle() as usize }
}

/// Retail Win64 `CLIENTIMC` layout (88 bytes = `0x58`), verified from
/// `imm32.dll` (`ImmLockClientImc` `0x46d0`, `ImmUnlockClientImc` `0x49c0`,
/// `SelectInputContext` `0x1728`, `CreateInputContext` `0x8880`, `0x513e`).
#[repr(C)]
struct ClientImc {
    h_input_context: usize, // 0x00: HANDLE (LHND handle backing INPUTCONTEXTDX)
    c_lock_obj: AtomicI32,  // 0x08: LONG (base ref + active ImmLockClientImc locks)
    dw_flags: u32,          // 0x0C: DWORD (CLIENTIMC_*)
    dw_compat_flags: u32,   // 0x10: DWORD
    _pad0: u32,             // 0x14
    cs: CriticalSection,    // 0x18..0x40: RTL_CRITICAL_SECTION (40 bytes)
    u_code_page: u32,       // 0x40: UINT
    _pad1: u32,             // 0x44
    hkl: usize,             // 0x48: HKL
    f_ctf_ime: BOOL,        // 0x50: BOOL
    _pad2: u32,             // 0x54
}

const _: () = {
    assert!(std::mem::size_of::<ClientImc>() == 0x58);
    assert!(std::mem::offset_of!(ClientImc, h_input_context) == 0x00);
    assert!(std::mem::offset_of!(ClientImc, c_lock_obj) == 0x08);
    assert!(std::mem::offset_of!(ClientImc, dw_flags) == 0x0C);
    assert!(std::mem::offset_of!(ClientImc, dw_compat_flags) == 0x10);
    assert!(std::mem::offset_of!(ClientImc, cs) == 0x18);
    assert!(std::mem::offset_of!(ClientImc, u_code_page) == 0x40);
    assert!(std::mem::offset_of!(ClientImc, hkl) == 0x48);
    assert!(std::mem::offset_of!(ClientImc, f_ctf_ime) == 0x50);
};

/// Retail Win64 `IMEDPI` layout (224 bytes = `0xE0`), verified from
/// `imm32.dll` (`LoadImeDpi` `0x75d0`, `LoadIME` `0x7c28`, `InquireIme` `0x79d4`,
/// `ImmLockImeDpi` `0x5a30`, `ImmUnlockImeDpi` `0x5b00`, `UnloadIME` `0xa104`).
#[repr(C)]
struct ImeDpi {
    p_next: *mut ImeDpi,                // 0x00
    h_inst: usize,                      // 0x08: HINSTANCE (loaded guest IME PE)
    hkl: usize,                         // 0x10: HKL
    ime_info: [u32; 7],                 // 0x18..0x34: IMEINFO (7 DWORDs)
    u_code_page: u32,                   // 0x34: UINT
    sz_ui_class: [u16; 16],             // 0x38..0x58: WCHAR[16]
    c_lock_obj: u32,                    // 0x58: DWORD
    dw_flags: u32,                      // 0x5C: DWORD (IMEDPI_FLAG_*)
    ime_inquire: usize,                 // 0x60
    ime_conversion_list: usize,         // 0x68
    ime_register_word: usize,           // 0x70
    ime_unregister_word: usize,         // 0x78
    ime_get_register_word_style: usize, // 0x80
    ime_enum_register_word: usize,      // 0x88
    ime_configure: usize,               // 0x90
    ime_destroy: usize,                 // 0x98
    ime_escape: usize,                  // 0xA0
    ime_process_key: usize,             // 0xA8
    ime_select: usize,                  // 0xB0
    ime_set_active_context: usize,      // 0xB8
    ime_to_ascii_ex: usize,             // 0xC0
    notify_ime: usize,                  // 0xC8
    ime_set_composition_string: usize,  // 0xD0
    ime_get_ime_menu_items: usize,      // 0xD8
}

const _: () = {
    assert!(std::mem::size_of::<ImeDpi>() == 0xE0);
    assert!(std::mem::offset_of!(ImeDpi, p_next) == 0x00);
    assert!(std::mem::offset_of!(ImeDpi, h_inst) == 0x08);
    assert!(std::mem::offset_of!(ImeDpi, hkl) == 0x10);
    assert!(std::mem::offset_of!(ImeDpi, ime_info) == 0x18);
    assert!(std::mem::offset_of!(ImeDpi, u_code_page) == 0x34);
    assert!(std::mem::offset_of!(ImeDpi, sz_ui_class) == 0x38);
    assert!(std::mem::offset_of!(ImeDpi, c_lock_obj) == 0x58);
    assert!(std::mem::offset_of!(ImeDpi, dw_flags) == 0x5C);
    assert!(std::mem::offset_of!(ImeDpi, ime_inquire) == 0x60);
    assert!(std::mem::offset_of!(ImeDpi, ime_destroy) == 0x98);
    assert!(std::mem::offset_of!(ImeDpi, ime_escape) == 0xA0);
    assert!(std::mem::offset_of!(ImeDpi, ime_select) == 0xB0);
    assert!(std::mem::offset_of!(ImeDpi, ime_get_ime_menu_items) == 0xD8);
};

struct ClientImcSlot {
    ptr: usize,
    caller_locks: u32,
    base_owned: bool,
    input: Option<Arc<InputBacking>>,
}

#[derive(Default)]
struct ClientImcTable {
    by_himc: HashMap<usize, usize>,
    by_ptr: HashMap<usize, ClientImcSlot>,
}

fn client_imc_table() -> &'static Mutex<ClientImcTable> {
    static TABLE: OnceLock<Mutex<ClientImcTable>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

unsafe fn free_client_imc(raw: *mut ClientImc, input: Option<Arc<InputBacking>>) {
    let saved = crate::teb::last_error();
    let _ = RtlDeleteCriticalSection(ptr::addr_of_mut!((*raw).cs));
    drop(Box::from_raw(raw));
    drop(input);
    crate::teb::set_last_error(saved);
}

/// Synchronizes `CLIENTIMC` lifecycle when an `ImeContext` is destroyed
/// (explicit `ImmDestroyContext` or owner-thread teardown in `ContextOwner::drop`).
///
/// Lock order: caller already holds `STATE`, this acquires `CLIENT_IMC_TABLE`.
pub(super) fn on_context_destroy(himc: usize, input: &InputStorage) {
    let to_free = {
        let mut table = crate::thread::defer_lock(client_imc_table());
        let Some(ptr) = table.by_himc.remove(&himc) else {
            return;
        };
        let Some(slot) = table.by_ptr.get_mut(&ptr) else {
            return;
        };
        slot.base_owned = false;
        let raw = ptr as *mut ClientImc;
        unsafe {
            (*raw).dw_flags |= CLIENTIMC_DESTROY;
        }
        if slot.caller_locks > 0 {
            // Retain the backing HLOCAL handle until the final ImmUnlockClientImc.
            slot.input = Some(Arc::clone(&input.0));
            unsafe {
                (*raw)
                    .c_lock_obj
                    .store(slot.caller_locks as i32, Ordering::Release);
            }
            None
        } else {
            unsafe {
                (*raw).c_lock_obj.store(0, Ordering::Release);
            }
            table.by_ptr.remove(&ptr);
            Some((raw, None))
        }
    };
    if let Some((raw, owned_handle)) = to_free {
        unsafe { free_client_imc(raw, owned_handle) };
    }
}

/// Locks and returns the Win64 `CLIENTIMC` structure associated with a live
/// guest `HIMC` (`imm32.dll` ord `#106`, RVA `0x46d0`).
pub unsafe extern "win64" fn ImmLockClientImc(himc: usize) -> *mut u8 {
    if himc == 0 {
        return ptr::null_mut();
    }
    // Step 1: validate HIMC and read metadata without holding STATE across locale/TSF queries.
    let (h_input, hkl, owner) = {
        let st = crate::thread::defer_lock(state());
        let Some(ctx) = lookup(&st, himc, false) else {
            return ptr::null_mut();
        };
        (
            ctx.input.local_handle(),
            ctx.selection.layout(),
            ctx.owner,
        )
    };

    let saved = crate::teb::last_error();
    let code_page = legacy::GetKeyboardLayoutCP((hkl & 0xffff) as u16);
    let current_tid = crate::teb::thread_id();
    let ctf_started = (owner == current_tid && legacy::CtfImmIsCiceroStartedInThread() != FALSE) as BOOL;
    crate::teb::set_last_error(saved);

    // Step 2: re-validate under STATE -> CLIENT_IMC_TABLE lock order.
    let st = crate::thread::defer_lock(state());
    let Some(ctx) = lookup(&st, himc, false) else {
        return ptr::null_mut();
    };
    let live_input = ctx.input.local_handle();
    if live_input == 0 || live_input != h_input {
        return ptr::null_mut();
    }
    let live_hkl = ctx.selection.layout();
    let live_wide = ctx.selection.is_wide();

    let mut table = crate::thread::defer_lock(client_imc_table());
    if let Some(&existing_ptr) = table.by_himc.get(&himc) {
        let Some(slot) = table.by_ptr.get_mut(&existing_ptr) else {
            return ptr::null_mut();
        };
        if !slot.base_owned {
            return ptr::null_mut();
        }
        let Some(next_locks) = slot.caller_locks.checked_add(1) else {
            return ptr::null_mut();
        };
        let raw = existing_ptr as *mut ClientImc;
        if ((*raw).dw_flags & CLIENTIMC_DESTROY) != 0 {
            return ptr::null_mut();
        }
        slot.caller_locks = next_locks;
        (*raw).h_input_context = live_input;
        (*raw).hkl = live_hkl;
        if live_wide {
            (*raw).dw_flags |= CLIENTIMC_WIDE;
            (*raw).u_code_page = 0;
        } else {
            (*raw).dw_flags &= !CLIENTIMC_WIDE;
            (*raw).u_code_page = code_page;
        }
        if owner == current_tid {
            (*raw).f_ctf_ime = ctf_started;
        }
        (*raw)
            .c_lock_obj
            .store(1i32.saturating_add(next_locks as i32), Ordering::Release);
        return raw.cast();
    }

    let err_before_alloc = crate::teb::last_error();
    let raw = Box::into_raw(Box::new(std::mem::zeroed::<ClientImc>()));
    let _ = RtlInitializeCriticalSection(ptr::addr_of_mut!((*raw).cs));
    (*raw).h_input_context = live_input;
    (*raw).c_lock_obj = AtomicI32::new(2); // 1 base HIMC ref + 1 caller lock
    (*raw).dw_flags = CLIENTIMC_LOCKED | if live_wide { CLIENTIMC_WIDE } else { 0 };
    (*raw).dw_compat_flags = 0;
    (*raw).u_code_page = if live_wide { 0 } else { code_page };
    (*raw).hkl = live_hkl;
    (*raw).f_ctf_ime = ctf_started;
    crate::teb::set_last_error(err_before_alloc);

    let addr = raw as usize;
    table.by_himc.insert(himc, addr);
    table.by_ptr.insert(
        addr,
        ClientImcSlot {
            ptr: addr,
            caller_locks: 1,
            base_owned: true,
            input: None,
        },
    );
    raw.cast()
}

/// Releases one lock acquired by `ImmLockClientImc` (`imm32.dll` ord `#132`,
/// RVA `0x49c0`). Tears down a destroyed `CLIENTIMC` and its deferred
/// `hInputContext` handle when the lock count reaches zero.
pub unsafe extern "win64" fn ImmUnlockClientImc(client_imc: *mut u8) {
    if client_imc.is_null() {
        return;
    }
    let addr = client_imc as usize;
    let to_free = {
        let mut table = crate::thread::defer_lock(client_imc_table());
        let Some(slot) = table.by_ptr.get_mut(&addr) else {
            return;
        };
        if slot.caller_locks == 0 {
            return;
        }
        slot.caller_locks -= 1;
        let raw = slot.ptr as *mut ClientImc;
        let new_count = (slot.base_owned as i32) + (slot.caller_locks as i32);
        (*raw).c_lock_obj.store(new_count, Ordering::Release);
        if new_count == 0 && !slot.base_owned {
            let owned = slot.input.take();
            table.by_ptr.remove(&addr);
            Some((raw, owned))
        } else {
            None
        }
    };
    if let Some((raw, owned_handle)) = to_free {
        free_client_imc(raw, owned_handle);
    }
}

// ---------------------------------------------------------------------------
// IMEDPI cache & lock/unlock (ImmLockImeDpi / ImmUnlockImeDpi)
// ---------------------------------------------------------------------------

struct ImeDpiSlot {
    ptr: usize,
    hkl: usize,
    module: usize,
    lock_count: u32,
    unloaded: bool,
    flags: u32,
    end_unload: bool,
    pinned: Option<Arc<driver::Provider>>,
}

#[derive(Default)]
struct ImeDpiTable {
    by_hkl: HashMap<usize, usize>,
    by_ptr: HashMap<usize, ImeDpiSlot>,
    /// Authoritative linked-list order (head at index 0) mirroring `gpImeDpi`.
    order: Vec<usize>,
}

impl ImeDpiTable {
    unsafe fn relink_chain(&self) {
        for (idx, &node_addr) in self.order.iter().enumerate() {
            let next = self
                .order
                .get(idx + 1)
                .map_or(ptr::null_mut(), |&a| a as *mut ImeDpi);
            (*(node_addr as *mut ImeDpi)).p_next = next;
        }
    }

    unsafe fn unlink_ptr(&mut self, addr: usize) -> Option<ImeDpiSlot> {
        let slot = self.by_ptr.remove(&addr)?;
        if self.by_hkl.get(&slot.hkl) == Some(&addr) {
            self.by_hkl.remove(&slot.hkl);
        }
        if let Some(pos) = self.order.iter().position(|&a| a == addr) {
            self.order.remove(pos);
        }
        (*(addr as *mut ImeDpi)).p_next = ptr::null_mut();
        self.relink_chain();
        Some(slot)
    }
}

fn ime_dpi_table() -> &'static Mutex<ImeDpiTable> {
    static TABLE: OnceLock<Mutex<ImeDpiTable>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

unsafe fn free_ime_dpi(raw: *mut ImeDpi) {
    let saved = crate::teb::last_error();
    drop(Box::from_raw(raw));
    crate::teb::set_last_error(saved);
}

unsafe fn lock_dpi_for_provider(hkl: usize, provider: Arc<driver::Provider>) -> *mut u8 {
    let saved = crate::teb::last_error();
    let code_page = legacy::GetKeyboardLayoutCP((hkl & 0xffff) as u16);
    crate::teb::set_last_error(saved);

    let module = provider.module();
    let info = provider.info();
    let ui_class = provider.ui_class();
    let entries = provider.dpi_entries();
    let end_unload = (info[1] & IME_PROP_END_UNLOAD) != 0;

    let mut replaced_node: Option<*mut ImeDpi> = None;
    let out = {
        let mut table = crate::thread::defer_lock(ime_dpi_table());
        if let Some(&existing_addr) = table.by_hkl.get(&hkl) {
            let same_module = table
                .by_ptr
                .get(&existing_addr)
                .is_some_and(|s| s.module == module);
            if same_module {
                let slot = table.by_ptr.get_mut(&existing_addr).unwrap();
                let raw = existing_addr as *mut ImeDpi;
                if slot.unloaded || ((*raw).dw_flags & IMEDPI_FLAG_UNLOADED) != 0 {
                    return ptr::null_mut();
                }
                let Some(next) = slot.lock_count.checked_add(1) else {
                    return ptr::null_mut();
                };
                slot.lock_count = next;
                slot.pinned = Some(provider);
                (*raw).c_lock_obj = next;
                return raw.cast();
            }
            // Stale entry from a previous module at the same HKL.
            let can_replace = table
                .by_ptr
                .get(&existing_addr)
                .is_some_and(|s| s.lock_count == 0);
            if !can_replace {
                return ptr::null_mut();
            }
            if let Some(old) = table.unlink_ptr(existing_addr) {
                replaced_node = Some(old.ptr as *mut ImeDpi);
            }
        }

        {
                let raw = Box::into_raw(Box::new(std::mem::zeroed::<ImeDpi>()));
                (*raw).p_next = ptr::null_mut();
                (*raw).h_inst = module;
                (*raw).hkl = hkl;
                (*raw).ime_info = info;
                (*raw).u_code_page = code_page;
                (*raw).sz_ui_class = ui_class;
                (*raw).c_lock_obj = 1;
                (*raw).dw_flags = 0;
                (*raw).ime_inquire = entries[0];
                (*raw).ime_conversion_list = entries[1];
                (*raw).ime_register_word = entries[2];
                (*raw).ime_unregister_word = entries[3];
                (*raw).ime_get_register_word_style = entries[4];
                (*raw).ime_enum_register_word = entries[5];
                (*raw).ime_configure = entries[6];
                (*raw).ime_destroy = entries[7];
                (*raw).ime_escape = entries[8];
                (*raw).ime_process_key = entries[9];
                (*raw).ime_select = entries[10];
                (*raw).ime_set_active_context = entries[11];
                (*raw).ime_to_ascii_ex = entries[12];
                (*raw).notify_ime = entries[13];
                (*raw).ime_set_composition_string = entries[14];
                (*raw).ime_get_ime_menu_items = entries[15];

                let addr = raw as usize;
                table.by_hkl.insert(hkl, addr);
                table.by_ptr.insert(
                    addr,
                    ImeDpiSlot {
                        ptr: addr,
                        hkl,
                        module,
                        lock_count: 1,
                        unloaded: false,
                        flags: 0,
                        end_unload,
                        pinned: Some(provider),
                    },
                );
                table.order.insert(0, addr);
                table.relink_chain();
                raw.cast()
        }
    };
    if let Some(old) = replaced_node {
        free_ime_dpi(old);
    }
    out
}

/// Called by `driver::ImmFreeLayout` after unloading a guest IME PE so the
/// corresponding `IMEDPI` descriptor is retired.
pub(super) fn on_layout_unloaded(hkl: usize) {
    let to_free = {
        let mut table = crate::thread::defer_lock(ime_dpi_table());
        let Some(&addr) = table.by_hkl.get(&hkl) else {
            return;
        };
        let locked = table
            .by_ptr
            .get(&addr)
            .is_some_and(|s| s.lock_count > 0);
        if locked {
            if let Some(slot) = table.by_ptr.get_mut(&addr) {
                slot.unloaded = true;
                slot.flags |= IMEDPI_FLAG_UNLOADED;
                unsafe {
                    (*(addr as *mut ImeDpi)).dw_flags |= IMEDPI_FLAG_UNLOADED;
                }
            }
            table.by_hkl.remove(&hkl);
            None
        } else {
            unsafe { table.unlink_ptr(addr) }.map(|s| s.ptr as *mut ImeDpi)
        }
    };
    if let Some(raw) = to_free {
        unsafe { free_ime_dpi(raw) };
    }
}

/// Locks and returns the loaded Win64 `IMEDPI` descriptor for `hkl`
/// (`imm32.dll` ord `#109`, RVA `0x5a30`). Does not load an unloaded IME and
/// never fabricates a descriptor for layouts without a loaded guest IME PE.
pub unsafe extern "win64" fn ImmLockImeDpi(hkl: usize) -> *mut u8 {
    if hkl == 0 || legacy::legacy_disabled() {
        return ptr::null_mut();
    }
    let Some((normalized, provider)) = driver::loaded_provider(hkl) else {
        return ptr::null_mut();
    };
    lock_dpi_for_provider(normalized, provider)
}

/// Releases one lock acquired by `ImmLockImeDpi` (`imm32.dll` ord `#135`,
/// RVA `0x5b00`). When the lock count reaches zero, releases the `Provider`
/// pin and completes any deferred unload outside internal locks.
pub unsafe extern "win64" fn ImmUnlockImeDpi(ime_dpi: *mut u8) {
    if ime_dpi.is_null() {
        return;
    }
    let addr = ime_dpi as usize;
    let (dropped_provider, deferred_free): (Option<Arc<driver::Provider>>, Option<(usize, *mut ImeDpi, bool)>) = {
        let mut table = crate::thread::defer_lock(ime_dpi_table());
        let Some(slot) = table.by_ptr.get_mut(&addr) else {
            return;
        };
        if slot.lock_count == 0 {
            return;
        }
        slot.lock_count -= 1;
        let raw = slot.ptr as *mut ImeDpi;
        (*raw).c_lock_obj = slot.lock_count;
        if slot.lock_count == 0 {
            let pinned = slot.pinned.take();
            let live_flags = slot.flags | (*raw).dw_flags;
            let should_unload = slot.unloaded
                || (live_flags & IMEDPI_FLAG_UNLOADED) != 0
                || ((live_flags & IMEDPI_FLAG_LOCKED) != 0 && slot.end_unload);
            if should_unload {
                let hkl = slot.hkl;
                let already_unloaded = slot.unloaded;
                let _ = table.unlink_ptr(addr);
                (pinned, Some((hkl, raw, !already_unloaded)))
            } else {
                (pinned, None)
            }
        } else {
            (None, None)
        }
    };
    drop(dropped_provider);
    if let Some((hkl, raw, call_free_layout)) = deferred_free {
        if call_free_layout {
            let saved = crate::teb::last_error();
            let _ = driver::ImmFreeLayout(hkl);
            crate::teb::set_last_error(saved);
        }
        free_ime_dpi(raw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{LocalLock, LocalUnlock, LocalFlags, LocalFree, LocalReAlloc, LocalSize, VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::sync::{EnterCriticalSection, LeaveCriticalSection};

    #[test]
    fn client115_exports_bind_and_unverified_legacy_stays_stub() {
        for (name, expected) in [
            ("ImmLockClientImc", ImmLockClientImc as *const ()),
            ("ImmUnlockClientImc", ImmUnlockClientImc as *const ()),
            ("ImmLockImeDpi", ImmLockImeDpi as *const ()),
            ("ImmUnlockImeDpi", ImmUnlockImeDpi as *const ()),
        ] {
            let ptr = crate::lookup("imm32.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }
        let withheld = crate::lookup("imm32.dll", "ImmSendMessageToActiveDefImeWndW")
            .expect("ImmSendMessageToActiveDefImeWndW");
        assert!(
            crate::is_wine_stub(withheld),
            "ImmSendMessageToActiveDefImeWndW must remain unresolved wine stub"
        );
    }

    #[test]
    fn client_imc_shares_live_input_context_critical_section_and_deferred_destroy() {
        unsafe {
            // Null handle leaves last error untouched; invalid non-zero handle sets ERROR_INVALID_HANDLE.
            crate::teb::set_last_error(0x1150);
            assert!(ImmLockClientImc(0).is_null());
            assert_eq!(crate::teb::last_error(), 0x1150);

            assert!(ImmLockClientImc(0xDEAD_BEEF).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Create genuine HIMC and lock CLIENTIMC.
            let himc = ImmCreateContext();
            assert_ne!(himc, 0);
            crate::teb::set_last_error(0x2260);
            let p1 = ImmLockClientImc(himc).cast::<ClientImc>();
            assert!(!p1.is_null());
            assert_eq!(crate::teb::last_error(), 0x2260);

            assert_eq!((*p1).c_lock_obj.load(Ordering::Acquire), 2);
            assert_eq!((*p1).dw_flags, CLIENTIMC_LOCKED | CLIENTIMC_WIDE);
            assert_eq!((*p1).hkl, 0x0409_0409);
            assert_eq!((*p1).u_code_page, 0);
            let h_input = (*p1).h_input_context as HANDLE;
            assert!(!h_input.is_null());
            assert_eq!(LocalSize(h_input), INPUTCONTEXTDX_SIZE);
            assert_eq!(LocalFlags(h_input) & 0xff, 0);
            assert_eq!(LocalFree(h_input), h_input);
            assert!(LocalReAlloc(h_input, 1024, 2).is_null());
            assert_eq!(LocalSize(h_input), INPUTCONTEXTDX_SIZE);

            // Genuine integration: LocalLock(pClientImc->hInputContext) == ImmLockIMC(himc).
            let locked_local = LocalLock(h_input);
            let locked_imc = ImmLockIMC(himc);
            assert!(!locked_local.is_null());
            assert_eq!(locked_local.cast::<u8>(), locked_imc);
            assert_eq!(ImmSetOpenStatus(himc, TRUE), TRUE);
            assert_eq!(ImmSetConversionStatus(himc, 0x09, 0x04), TRUE);
            let ic = locked_local.cast::<InputContext>().read_unaligned();
            assert_eq!(ic.open, TRUE);
            assert_eq!(ic.conversion, 0x09);
            assert_eq!(ic.sentence, 0x04);
            assert_eq!(ImmUnlockIMC(himc), TRUE);
            assert_eq!(LocalUnlock(h_input), FALSE);
            assert_eq!(crate::teb::last_error(), 0);

            // Embedded RTL_CRITICAL_SECTION is live and reentrant.
            EnterCriticalSection(ptr::addr_of_mut!((*p1).cs));
            EnterCriticalSection(ptr::addr_of_mut!((*p1).cs));
            LeaveCriticalSection(ptr::addr_of_mut!((*p1).cs));
            LeaveCriticalSection(ptr::addr_of_mut!((*p1).cs));

            // Nested lock returns identical pointer and bumps cLockObj.
            let p2 = ImmLockClientImc(himc).cast::<ClientImc>();
            assert_eq!(p2, p1);
            assert_eq!((*p1).c_lock_obj.load(Ordering::Acquire), 3);
            ImmUnlockClientImc(p2.cast());
            assert_eq!((*p1).c_lock_obj.load(Ordering::Acquire), 2);

            // Cross-thread same-process lock/unlock succeeds.
            let raw_addr = p1 as usize;
            std::thread::spawn(move || {
                let pt = ImmLockClientImc(himc).cast::<ClientImc>();
                assert_eq!(pt as usize, raw_addr);
                assert_eq!((*pt).c_lock_obj.load(Ordering::Acquire), 3);
                ImmUnlockClientImc(pt.cast());
                assert_eq!((*pt).c_lock_obj.load(Ordering::Acquire), 2);
            })
            .join()
            .unwrap();

            // Destroy while locked: marks CLIENTIMC_DESTROY, decrements base ref to 1,
            // keeps hInputContext alive until final ImmUnlockClientImc.
            assert_eq!(ImmDestroyContext(himc), TRUE);
            assert_eq!((*p1).dw_flags & CLIENTIMC_DESTROY, CLIENTIMC_DESTROY);
            assert_eq!((*p1).c_lock_obj.load(Ordering::Acquire), 1);
            assert!(ImmLockClientImc(himc).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(LocalSize(h_input), INPUTCONTEXTDX_SIZE);

            // LocalLock owns a separate pin beyond the final ClientImc unlock.
            let borrowed = LocalLock(h_input);
            assert_eq!(borrowed, locked_local);
            ImmUnlockClientImc(p1.cast());
            assert_eq!(LocalSize(h_input), INPUTCONTEXTDX_SIZE);
            assert_eq!(borrowed.cast::<InputContext>().read_unaligned().conversion, 0x09);
            assert_eq!(LocalFree(h_input), h_input);
            assert_eq!(LocalUnlock(h_input), FALSE);
            assert_eq!(crate::teb::last_error(), 0);
            assert_eq!(LocalSize(h_input), 0);
            // Stale / double unlock and forged / unaligned / RO pointers are safe no-ops.
            ImmUnlockClientImc(p1.cast());
            ImmUnlockClientImc(ptr::null_mut());
            let mut stack_buf = [0xAAu8; 128];
            ImmUnlockClientImc(stack_buf.as_mut_ptr().add(1));
            assert!(stack_buf.iter().all(|&b| b == 0xAA));

            let ro = VirtualAlloc(ptr::null_mut(), 4096, 0x3000, 0x04);
            assert!(!ro.is_null());
            let mut old = 0u32;
            assert_eq!(VirtualProtect(ro, 4096, 0x02, &mut old), TRUE);
            ImmUnlockClientImc(ro.cast());
            ImmUnlockImeDpi(ro.cast());
            assert_eq!(VirtualFree(ro, 0, 0x8000), TRUE);
        }
    }

    #[test]
    fn client_imc_survives_owner_thread_exit_until_final_unlock() {
        unsafe {
            let (tx, rx) = std::sync::mpsc::channel::<(usize, usize, usize)>();
            let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
            let handle = std::thread::spawn(move || {
                let himc = ImmCreateContext();
                assert_ne!(himc, 0);
                let pci = ImmLockClientImc(himc).cast::<ClientImc>();
                assert!(!pci.is_null());
                let h_input = (*pci).h_input_context;
                tx.send((himc, pci as usize, h_input)).unwrap();
                done_rx.recv().unwrap();
                // Exit thread WITHOUT calling ImmDestroyContext or ImmUnlockClientImc:
                // ContextOwner::drop must mark CLIENTIMC_DESTROY and transfer hInputContext.
            });
            let (himc, pci_addr, h_input) = rx.recv().unwrap();
            done_tx.send(()).unwrap();
            handle.join().unwrap();

            let pci = pci_addr as *mut ClientImc;
            assert_eq!((*pci).dw_flags & CLIENTIMC_DESTROY, CLIENTIMC_DESTROY);
            assert_eq!((*pci).c_lock_obj.load(Ordering::Acquire), 1);
            assert!(ImmLockClientImc(himc).is_null());
            assert_eq!(LocalSize(h_input as HANDLE), INPUTCONTEXTDX_SIZE);
            ImmUnlockClientImc(pci.cast());
            assert_eq!(LocalSize(h_input as HANDLE), 0);
        }
    }

    #[test]
    fn ime_dpi_rejects_unloaded_layouts_and_tracks_real_provider_pinning_and_chain() {
        unsafe {
            // No fake descriptors for null, default US layout, or unloaded IME HKL.
            assert!(ImmLockImeDpi(0).is_null());
            assert!(ImmLockImeDpi(0x0409_0409).is_null());
            assert!(ImmLockImeDpi(0xE115_0411).is_null());
            ImmUnlockImeDpi(ptr::null_mut());
            let mut junk = [0x55u8; 256];
            ImmUnlockImeDpi(junk.as_mut_ptr().add(1));
            assert!(junk.iter().all(|&b| b == 0x55));

            // Exercise IMEDPI slot allocation, 16-entry layout, pNext chain, Arc pinning,
            // and on_layout_unloaded teardown using two synthetic Provider instances.
            let mut class_a = [0u16; 16];
            for (i, ch) in "TestImeA".encode_utf16().enumerate() {
                class_a[i] = ch;
            }
            let mut class_b = [0u16; 16];
            for (i, ch) in "TestImeB".encode_utf16().enumerate() {
                class_b[i] = ch;
            }
            let entries_a: [usize; 16] = std::array::from_fn(|i| 0x1000_0000 + i * 0x10);
            let entries_b: [usize; 16] = std::array::from_fn(|i| 0x2000_0000 + i * 0x10);
            let prov_a = Arc::new(driver::Provider::for_test(
                0x1000_0000,
                entries_a,
                [32, 0x0009_0000, 0x1d, 2, 0, 1, 1],
                class_a,
            ));
            let prov_b = Arc::new(driver::Provider::for_test(
                0x2000_0000,
                entries_b,
                [48, 0x0009_0000, 0x0f, 1, 0, 1, 1],
                class_b,
            ));

            let hkl_a: usize = 0xE715_0411;
            let hkl_b: usize = 0xE716_0409;
            let dpi_a = lock_dpi_for_provider(hkl_a, prov_a.clone()).cast::<ImeDpi>();
            assert!(!dpi_a.is_null());
            assert_eq!((*dpi_a).h_inst, 0x1000_0000);
            assert_eq!((*dpi_a).hkl, hkl_a);
            assert_eq!((*dpi_a).u_code_page, 932);
            assert_eq!((*dpi_a).sz_ui_class, class_a);
            assert_eq!((*dpi_a).c_lock_obj, 1);
            assert_eq!((*dpi_a).ime_inquire, prov_a.dpi_entries()[0]);
            assert_eq!((*dpi_a).ime_destroy, prov_a.dpi_entries()[7]);
            assert_eq!((*dpi_a).ime_escape, prov_a.dpi_entries()[8]);
            assert_eq!((*dpi_a).ime_select, prov_a.dpi_entries()[10]);
            assert_eq!((*dpi_a).ime_get_ime_menu_items, prov_a.dpi_entries()[15]);
            // Locked IMEDPI pins Arc<Provider> (strong_count == 2).
            assert_eq!(Arc::strong_count(&prov_a), 2);

            // Second HKL chains ahead of the first via pNext.
            let dpi_b = lock_dpi_for_provider(hkl_b, prov_b.clone()).cast::<ImeDpi>();
            assert!(!dpi_b.is_null());
            assert_eq!((*dpi_b).p_next, dpi_a);
            assert_eq!((*dpi_b).u_code_page, 1252);

            // Nested lock on hkl_a bumps cLockObj without allocating a duplicate node.
            let dpi_a2 = lock_dpi_for_provider(hkl_a, prov_a.clone()).cast::<ImeDpi>();
            assert_eq!(dpi_a2, dpi_a);
            assert_eq!((*dpi_a).c_lock_obj, 2);

            // Unload notification while locked marks IMEDPI_FLAG_UNLOADED and defers free.
            on_layout_unloaded(hkl_a);
            assert_eq!((*dpi_a).dw_flags & IMEDPI_FLAG_UNLOADED, IMEDPI_FLAG_UNLOADED);
            ImmUnlockImeDpi(dpi_a2.cast());
            assert_eq!((*dpi_a).c_lock_obj, 1);
            assert_eq!(Arc::strong_count(&prov_a), 2);
            ImmUnlockImeDpi(dpi_a.cast());
            // Final unlock releases Provider pin and frees dpi_a, unlinking from dpi_b.p_next.
            assert_eq!(Arc::strong_count(&prov_a), 1);
            assert!((*dpi_b).p_next.is_null());

            // Unlock hkl_b -> unpins Provider, then on_layout_unloaded retires dpi_b.
            ImmUnlockImeDpi(dpi_b.cast());
            assert_eq!(Arc::strong_count(&prov_b), 1);
            // Excess unlock is safe no-op.
            ImmUnlockImeDpi(dpi_b.cast());
            on_layout_unloaded(hkl_b);
            ImmUnlockImeDpi(dpi_b.cast());
        }
    }
}
