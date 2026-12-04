// Ported from Wine 11.23 dlls/windows.gaming.input/ (LGPL-2.1-or-later)
//! windows.gaming.input.dll: WinRT `Windows.Gaming.Input` (`Gamepad`,
//! `RawGameController`, `RacingWheel`, `Headset`, `GameControllerFactoryManager`,
//! and `ForceFeedback` effects) backed by live `xinput1_4` / `macos::gamepad` state.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, guid,
    qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid,
    IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::xinput1_4;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Instant;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_BOUNDS: HRESULT = 0x8000_000Bu32 as i32;

const RC_GAMEPAD: &str = "Windows.Gaming.Input.Gamepad";
const RC_RAW_GAME_CONTROLLER: &str = "Windows.Gaming.Input.RawGameController";
const RC_RACING_WHEEL: &str = "Windows.Gaming.Input.RacingWheel";
const RC_HEADSET: &str = "Windows.Gaming.Input.Headset";
const RC_FACTORY_MANAGER: &str = "Windows.Gaming.Input.Custom.GameControllerFactoryManager";
const RC_CONSTANT_FORCE: &str = "Windows.Gaming.Input.ForceFeedback.ConstantForceEffect";
const RC_RAMP_FORCE: &str = "Windows.Gaming.Input.ForceFeedback.RampForceEffect";
const RC_PERIODIC_FORCE: &str = "Windows.Gaming.Input.ForceFeedback.PeriodicForceEffect";
const RC_CONDITION_FORCE: &str = "Windows.Gaming.Input.ForceFeedback.ConditionForceEffect";

// Exact WinRT IIDs from Wine 11.23 include/windows.gaming.input*.idl
const IID_IGameController: Guid = guid("1baf6522-5f64-42c5-8267-b9fe2215bfbd");
const IID_IGameControllerBatteryInfo: Guid = guid("dcecc681-3963-4da6-955d-553f3b6f6161");
const IID_IGamepad: Guid = guid("bc7bb43c-0a69-3903-9e9d-a50f86a45de5");
const IID_IGamepad2: Guid = guid("3c1689bd-5915-4245-b0c0-c89fae0308ff");
const IID_IGamepadStatics: Guid = guid("8bbce529-d49c-39e9-9560-e47dde96b7c8");
const IID_IGamepadStatics2: Guid = guid("42676dc5-0856-47c4-9213-b395504c3a3c");
const IID_IHeadset: Guid = guid("3fd156ef-6925-3fa8-9181-029c5223ae3b");
const IID_IRawGameController: Guid = guid("7cad6d91-a7e1-4f71-9a78-33e9c5dfea62");
const IID_IRawGameController2: Guid = guid("43c0c035-bb73-4756-a787-3ed6bea617bd");
const IID_IRawGameControllerStatics: Guid = guid("eb8d0792-e95a-4b19-afc7-0a59f8bf759e");
const IID_IRacingWheelStatics: Guid = guid("3ac12cd5-581b-4936-9f94-69f1e6514c7d");
const IID_IRacingWheelStatics2: Guid = guid("e666bcaa-edfd-4323-a9f6-3c384048d1ed");
const IID_ICustomGameControllerFactory: Guid = guid("69a0ae5e-758e-4cbe-ace6-62155fe9126f");
const IID_IGameControllerFactoryManagerStatics: Guid =
    guid("36cb66e3-d0a1-4986-a24c-40b137deba9e");
const IID_IGameControllerFactoryManagerStatics2: Guid =
    guid("eace5644-19df-4115-b32a-2793e2aea3bb");
const IID_IForceFeedbackEffect: Guid = guid("a17fba0c-2ae4-48c2-8063-eabd0777cb89");
const IID_IConstantForceEffect: Guid = guid("9bfa0140-f3c7-415c-b068-0f068734bce0");
const IID_IRampForceEffect: Guid = guid("f1f81259-1ca6-4080-b56d-b43f3354d052");
const IID_IPeriodicForceEffect: Guid = guid("5c5138d7-fc75-4d52-9a0a-efe4cab5fe64");
const IID_IPeriodicForceEffectFactory: Guid = guid("6f62eb1a-9851-477b-b318-35ecaa15070f");
const IID_IConditionForceEffect: Guid = guid("32d1ea68-3695-4e69-85c0-cd1944189140");
const IID_IConditionForceEffectFactory: Guid = guid("91a99264-1810-4eb6-a773-bfd3b8cddbab");

// Parameterized WinRT collection IIDs (UUIDv5 over WinRT type signatures)
const IID_IVectorView_Gamepad: Guid = guid("eb97bb69-09c9-5a99-86b2-3e36085284d4");
const IID_IIterable_Gamepad: Guid = guid("47132ba0-6b17-5cd2-a8bd-b5d3443ccb13");
const IID_IIterator_Gamepad: Guid = guid("246737e8-12bc-5c64-af52-06db4b13fa2f");

const IID_IVectorView_RawGameController: Guid = guid("779cc322-40c0-55c1-8dc5-cc6e3afe02cf");
const IID_IIterable_RawGameController: Guid = guid("8f2f08cc-f4f4-5539-9357-1f07334d381f");
const IID_IIterator_RawGameController: Guid = guid("51cc88dc-66fb-55ea-9a1b-aadcd71cc08e");

const IID_IVectorView_RacingWheel: Guid = guid("153993b2-6052-5959-91ec-900c53fef120");
const IID_IIterable_RacingWheel: Guid = guid("9a7c3830-9a87-5287-a1e2-8a2af29cf68c");
const IID_IIterator_RacingWheel: Guid = guid("23d735b8-4d36-5377-a245-69df97c9fcd9");

// IVectorView<ForceFeedbackMotor*> / IIterable / IIterator (RFC 4122 WinRT UUIDv5 PIIDs)
const IID_IVectorView_ForceFeedbackMotor: Guid = guid("5bfc5070-101d-5fbb-8d5f-ce5c23becdd9");
const IID_IIterable_ForceFeedbackMotor: Guid = guid("c14440d1-fea0-5147-aed8-9b85239da882");
const IID_IIterator_ForceFeedbackMotor: Guid = guid("64cf69e0-5464-5b72-bd4b-82f7c3d0386d");

// IVectorView<SimpleHapticsController*> / IIterable / IIterator (RFC 4122 WinRT UUIDv5 PIIDs)
const IID_IVectorView_SimpleHapticsController: Guid = guid("5390f01e-c701-5382-97cc-94eaac4b6cbf");
const IID_IIterable_SimpleHapticsController: Guid = guid("b50da692-4a2b-5c8a-8e14-0439c0b1dba4");
const IID_IIterator_SimpleHapticsController: Guid = guid("3c501ba4-eda4-5238-bdb7-d10ba350cd83");

// ---------------------------------------------------------------------------
// ABI structures (verified against windows.gaming.input.idl)
// ---------------------------------------------------------------------------

pub mod gamepad_buttons {
    pub const NONE: u32 = 0x0;
    pub const MENU: u32 = 0x1;
    pub const VIEW: u32 = 0x2;
    pub const A: u32 = 0x4;
    pub const B: u32 = 0x8;
    pub const X: u32 = 0x10;
    pub const Y: u32 = 0x20;
    pub const DPAD_UP: u32 = 0x40;
    pub const DPAD_DOWN: u32 = 0x80;
    pub const DPAD_LEFT: u32 = 0x100;
    pub const DPAD_RIGHT: u32 = 0x200;
    pub const LEFT_SHOULDER: u32 = 0x400;
    pub const RIGHT_SHOULDER: u32 = 0x800;
    pub const LEFT_THUMBSTICK: u32 = 0x1000;
    pub const RIGHT_THUMBSTICK: u32 = 0x2000;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GamepadReading {
    pub timestamp: u64,
    pub buttons: u32,
    pub _pad: u32,
    pub left_trigger: f64,
    pub right_trigger: f64,
    pub left_thumbstick_x: f64,
    pub left_thumbstick_y: f64,
    pub right_thumbstick_x: f64,
    pub right_thumbstick_y: f64,
}
const _: () = assert!(std::mem::size_of::<GamepadReading>() == 64);
const _: () = assert!(std::mem::offset_of!(GamepadReading, left_trigger) == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GamepadVibration {
    pub left_motor: f64,
    pub right_motor: f64,
    pub left_trigger: f64,
    pub right_trigger: f64,
}
const _: () = assert!(std::mem::size_of::<GamepadVibration>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Vector3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}
const _: () = assert!(std::mem::size_of::<Vector3>() == 12);

static MONOTONIC_EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

fn timestamp_us() -> u64 {
    MONOTONIC_EPOCH.elapsed().as_micros() as u64
}

fn xinput_axis_to_f64(v: i16) -> f64 {
    if v < 0 {
        (v as f64 / 32768.0).clamp(-1.0, 1.0)
    } else {
        (v as f64 / 32767.0).clamp(-1.0, 1.0)
    }
}

fn xinput_pad_to_reading(pad: xinput1_4::Gamepad) -> GamepadReading {
    use xinput1_4::btn;
    let mut b = gamepad_buttons::NONE;
    if (pad.buttons & btn::START) != 0 {
        b |= gamepad_buttons::MENU;
    }
    if (pad.buttons & btn::BACK) != 0 {
        b |= gamepad_buttons::VIEW;
    }
    if (pad.buttons & btn::A) != 0 {
        b |= gamepad_buttons::A;
    }
    if (pad.buttons & btn::B) != 0 {
        b |= gamepad_buttons::B;
    }
    if (pad.buttons & btn::X) != 0 {
        b |= gamepad_buttons::X;
    }
    if (pad.buttons & btn::Y) != 0 {
        b |= gamepad_buttons::Y;
    }
    if (pad.buttons & btn::DPAD_UP) != 0 {
        b |= gamepad_buttons::DPAD_UP;
    }
    if (pad.buttons & btn::DPAD_DOWN) != 0 {
        b |= gamepad_buttons::DPAD_DOWN;
    }
    if (pad.buttons & btn::DPAD_LEFT) != 0 {
        b |= gamepad_buttons::DPAD_LEFT;
    }
    if (pad.buttons & btn::DPAD_RIGHT) != 0 {
        b |= gamepad_buttons::DPAD_RIGHT;
    }
    if (pad.buttons & btn::LEFT_SHOULDER) != 0 {
        b |= gamepad_buttons::LEFT_SHOULDER;
    }
    if (pad.buttons & btn::RIGHT_SHOULDER) != 0 {
        b |= gamepad_buttons::RIGHT_SHOULDER;
    }
    if (pad.buttons & btn::LEFT_THUMB) != 0 {
        b |= gamepad_buttons::LEFT_THUMBSTICK;
    }
    if (pad.buttons & btn::RIGHT_THUMB) != 0 {
        b |= gamepad_buttons::RIGHT_THUMBSTICK;
    }

    GamepadReading {
        timestamp: timestamp_us(),
        buttons: b,
        _pad: 0,
        left_trigger: pad.left_trigger as f64 / 255.0,
        right_trigger: pad.right_trigger as f64 / 255.0,
        left_thumbstick_x: xinput_axis_to_f64(pad.thumb_lx),
        left_thumbstick_y: xinput_axis_to_f64(pad.thumb_ly),
        right_thumbstick_x: xinput_axis_to_f64(pad.thumb_rx),
        right_thumbstick_y: xinput_axis_to_f64(pad.thumb_ry),
    }
}

fn dpad_to_switch_pos(buttons: u16) -> i32 {
    use xinput1_4::btn;
    let u = (buttons & btn::DPAD_UP) != 0;
    let d = (buttons & btn::DPAD_DOWN) != 0;
    let l = (buttons & btn::DPAD_LEFT) != 0;
    let r = (buttons & btn::DPAD_RIGHT) != 0;
    match (u, r, d, l) {
        (true, false, false, false) => 1, // Up
        (true, true, false, false) => 2,  // UpRight
        (false, true, false, false) => 3, // Right
        (false, true, true, false) => 4,  // DownRight
        (false, false, true, false) => 5, // Down
        (false, false, true, true) => 6,  // DownLeft
        (false, false, false, true) => 7, // Left
        (true, false, false, true) => 8,  // UpLeft
        _ => 0,                           // Center
    }
}

fn button_label_for_gamepad(button: u32) -> i32 {
    match button {
        gamepad_buttons::MENU => 3,            // XboxMenu
        gamepad_buttons::VIEW => 4,            // XboxView
        gamepad_buttons::DPAD_UP => 5,         // XboxUp
        gamepad_buttons::DPAD_DOWN => 6,       // XboxDown
        gamepad_buttons::DPAD_LEFT => 7,       // XboxLeft
        gamepad_buttons::DPAD_RIGHT => 8,      // XboxRight
        gamepad_buttons::A => 9,               // XboxA
        gamepad_buttons::B => 10,              // XboxB
        gamepad_buttons::X => 11,              // XboxX
        gamepad_buttons::Y => 12,              // XboxY
        gamepad_buttons::LEFT_SHOULDER => 13,  // XboxLeftBumper
        gamepad_buttons::LEFT_THUMBSTICK => 15, // XboxLeftStickButton
        gamepad_buttons::RIGHT_SHOULDER => 16, // XboxRightBumper
        gamepad_buttons::RIGHT_THUMBSTICK => 18, // XboxRightStickButton
        _ => 0,                                // None
    }
}

// ---------------------------------------------------------------------------
// Thread-safe event handler list (never invokes COM while holding mutex)
// ---------------------------------------------------------------------------

/// Reference-counted ownership guard for a single COM reference held by a container.
///
/// Cloning the surrounding `Arc<RetainedCom>` under a mutex keeps the underlying COM
/// pointer alive after unlocking without calling `AddRef`/`Release` while holding the
/// mutex. Only when the last `Arc` drops (always outside any mutex) is `Release` called.
struct RetainedCom(usize);

impl RetainedCom {
    unsafe fn retain(ptr: *mut c_void) -> Arc<Self> {
        com_call_add_ref(ptr);
        Arc::new(Self(ptr as usize))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for RetainedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

struct EventEntry {
    token: i64,
    handler: Arc<RetainedCom>,
}

static NEXT_EVENT_TOKEN: AtomicI64 = AtomicI64::new(1);

struct EventList {
    entries: Mutex<Vec<EventEntry>>,
}

impl Drop for EventList {
    fn drop(&mut self) {
        let drained: Vec<EventEntry> = {
            let mut g = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *g)
        };
        drop(drained);
    }
}

impl EventList {
    const fn new() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
        }
    }

    unsafe fn add(&self, handler: *mut c_void, token_out: *mut i64) -> HRESULT {
        if token_out.is_null() {
            return E_POINTER;
        }
        if handler.is_null() {
            return E_INVALIDARG;
        }
        let retained = RetainedCom::retain(handler);
        let tok = NEXT_EVENT_TOKEN.fetch_add(1, Ordering::Relaxed);
        {
            let mut g = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            g.push(EventEntry {
                token: tok,
                handler: retained,
            });
        }
        std::ptr::write_unaligned(token_out, tok);
        S_OK
    }

    unsafe fn remove(&self, token: i64) -> HRESULT {
        let removed: Option<Arc<RetainedCom>> = {
            let mut g = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            g.iter()
                .position(|e| e.token == token)
                .map(|idx| g.remove(idx).handler)
        };
        drop(removed);
        S_OK
    }

    /// Notify every registered `EventHandler<T>` (`Invoke(this, sender=NULL, args=item)` at slot 3).
    unsafe fn notify(&self, item: *mut c_void) {
        let handlers: Vec<Arc<RetainedCom>> = {
            let g = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            g.iter().map(|e| Arc::clone(&e.handler)).collect()
        };
        for h in handlers {
            let _ = com_call_slot(h.as_ptr(), 3, 0, item as u64, 0);
            drop(h);
        }
    }
}

static GAMEPAD_ADDED_EVENTS: EventList = EventList::new();
static GAMEPAD_REMOVED_EVENTS: EventList = EventList::new();
static RAW_ADDED_EVENTS: EventList = EventList::new();
static RAW_REMOVED_EVENTS: EventList = EventList::new();
static WHEEL_ADDED_EVENTS: EventList = EventList::new();
static WHEEL_REMOVED_EVENTS: EventList = EventList::new();

// ---------------------------------------------------------------------------
// Generic COM-pointer IVectorView<T> + IIterable<T> + IIterator<T>
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct CollectionIids {
    view: Guid,
    iterable: Guid,
    iterator: Guid,
}

#[repr(C)]
struct ComVectorView {
    vtbl_view: *const usize,
    vtbl_iterable: *const usize,
    refs: AtomicU32,
    iids: CollectionIids,
    items: Vec<usize>,
}

impl Drop for ComVectorView {
    fn drop(&mut self) {
        for &ptr in &self.items {
            if ptr != 0 {
                unsafe { com_call_release(ptr as *mut c_void) };
            }
        }
    }
}

#[repr(C)]
struct ComIterator {
    vtbl: *const usize,
    refs: AtomicU32,
    iterator_iid: Guid,
    view: *mut ComVectorView,
    index: Mutex<usize>,
}

impl Drop for ComIterator {
    fn drop(&mut self) {
        if !self.view.is_null() {
            unsafe { cvv_release(self.view) };
        }
    }
}

static CVV_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static CVV_ITERABLE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static CVV_ITERATOR_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe fn cvv_from_iterable(p: *mut c_void) -> *mut ComVectorView {
    let off = std::mem::offset_of!(ComVectorView, vtbl_iterable);
    (p as *mut u8).sub(off) as *mut ComVectorView
}

unsafe extern "win64" fn cvv_qi(
    this: *mut ComVectorView,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let iids = (*this).iids;
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == iids.view
    {
        cvv_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == iids.iterable {
        cvv_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).vtbl_iterable) as *mut c_void,
        );
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn cvv_add_ref(this: *mut ComVectorView) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn cvv_release(this: *mut ComVectorView) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cvv_get_iids(
    this: *mut ComVectorView,
    count: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if count.is_null() || iids_out.is_null() {
        return E_POINTER;
    }
    let list = [(*this).iids.view, (*this).iids.iterable];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count, list.len() as u32);
    std::ptr::write_unaligned(iids_out, mem);
    S_OK
}

unsafe extern "win64" fn cvv_get_rcn(_this: *mut ComVectorView, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    E_NOTIMPL
}

unsafe extern "win64" fn cvv_get_trust(_this: *mut ComVectorView, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn cvv_get_at(
    this: *mut ComVectorView,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(&raw) = (&(*this).items).get(index as usize) else {
        return E_BOUNDS;
    };
    let ptr = raw as *mut c_void;
    if !ptr.is_null() {
        com_call_add_ref(ptr);
    }
    std::ptr::write_unaligned(out, ptr);
    S_OK
}

unsafe extern "win64" fn cvv_get_size(this: *mut ComVectorView, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*this).items.len() as u32);
    S_OK
}

unsafe extern "win64" fn cvv_index_of(
    this: *mut ComVectorView,
    element: *mut c_void,
    index: *mut u32,
    found: *mut u8,
) -> HRESULT {
    if index.is_null() || found.is_null() {
        return E_POINTER;
    }
    if let Some(pos) = (*this).items.iter().position(|&p| p == element as usize) {
        std::ptr::write_unaligned(index, pos as u32);
        std::ptr::write_unaligned(found, 1);
    } else {
        std::ptr::write_unaligned(index, 0);
        std::ptr::write_unaligned(found, 0);
    }
    S_OK
}

unsafe extern "win64" fn cvv_get_many(
    this: *mut ComVectorView,
    start_index: u32,
    capacity: u32,
    items: *mut *mut c_void,
    actual: *mut u32,
) -> HRESULT {
    if actual.is_null() {
        return E_POINTER;
    }
    if capacity > 0 && items.is_null() {
        return E_POINTER;
    }
    for i in 0..capacity as usize {
        std::ptr::write_unaligned(items.add(i), std::ptr::null_mut());
    }
    let start = start_index as usize;
    if start >= (*this).items.len() {
        std::ptr::write_unaligned(actual, 0);
        return S_OK;
    }
    let count = ((&(*this).items).len() - start).min(capacity as usize);
    for i in 0..count {
        let ptr = (&(*this).items)[start + i] as *mut c_void;
        if !ptr.is_null() {
            com_call_add_ref(ptr);
        }
        std::ptr::write_unaligned(items.add(i), ptr);
    }
    std::ptr::write_unaligned(actual, count as u32);
    S_OK
}

unsafe extern "win64" fn iter_qi(
    this: *mut ComIterator,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == (*this).iterator_iid
    {
        iter_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn iter_add_ref(this: *mut ComIterator) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn iter_release(this: *mut ComIterator) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn iter_get_iids(
    this: *mut ComIterator,
    count: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if count.is_null() || iids_out.is_null() {
        return E_POINTER;
    }
    let mem = CoTaskMemAlloc(std::mem::size_of::<Guid>()) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(mem, (*this).iterator_iid);
    std::ptr::write_unaligned(count, 1);
    std::ptr::write_unaligned(iids_out, mem);
    S_OK
}

unsafe extern "win64" fn iter_get_rcn(_this: *mut ComIterator, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    E_NOTIMPL
}

unsafe extern "win64" fn iter_get_trust(_this: *mut ComIterator, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn iter_get_current(
    this: *mut ComIterator,
    out: *mut *mut c_void,
) -> HRESULT {
    let idx = *(*this).index.lock().unwrap_or_else(|e| e.into_inner());
    cvv_get_at((*this).view, idx as u32, out)
}

unsafe extern "win64" fn iter_get_has_current(this: *mut ComIterator, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let idx = *(*this).index.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, (idx < (*(*this).view).items.len()) as u8);
    S_OK
}

unsafe extern "win64" fn iter_move_next(this: *mut ComIterator, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let len = (*(*this).view).items.len();
    let has = {
        let mut idx = (*this).index.lock().unwrap_or_else(|e| e.into_inner());
        if *idx < len {
            *idx += 1;
        }
        *idx < len
    };
    std::ptr::write_unaligned(out, has as u8);
    S_OK
}

unsafe extern "win64" fn iter_get_many(
    this: *mut ComIterator,
    capacity: u32,
    items: *mut *mut c_void,
    actual: *mut u32,
) -> HRESULT {
    let start = *(*this).index.lock().unwrap_or_else(|e| e.into_inner());
    let hr = cvv_get_many((*this).view, start as u32, capacity, items, actual);
    if hr >= 0 && !actual.is_null() {
        let got = std::ptr::read_unaligned(actual) as usize;
        let mut idx = (*this).index.lock().unwrap_or_else(|e| e.into_inner());
        *idx = (*idx + got).min((*(*this).view).items.len());
    }
    hr
}

unsafe extern "win64" fn iterable_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    cvv_qi(cvv_from_iterable(p), riid, ppv)
}

unsafe extern "win64" fn iterable_add_ref(p: *mut c_void) -> u32 {
    cvv_add_ref(cvv_from_iterable(p))
}

unsafe extern "win64" fn iterable_release(p: *mut c_void) -> u32 {
    cvv_release(cvv_from_iterable(p))
}

unsafe extern "win64" fn iterable_get_iids(
    p: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    cvv_get_iids(cvv_from_iterable(p), count, iids)
}

unsafe extern "win64" fn iterable_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    cvv_get_rcn(cvv_from_iterable(p), out)
}

unsafe extern "win64" fn iterable_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    cvv_get_trust(cvv_from_iterable(p), out)
}

unsafe extern "win64" fn iterable_first(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let view = cvv_from_iterable(p);
    cvv_add_ref(view);
    let it = Box::into_raw(Box::new(ComIterator {
        vtbl: cvv_iterator_vtbl(),
        refs: AtomicU32::new(1),
        iterator_iid: (*view).iids.iterator,
        view,
        index: Mutex::new(0),
    }));
    std::ptr::write_unaligned(out, it as *mut c_void);
    S_OK
}

fn cvv_vtbl() -> *const usize {
    register_vtable_once(&CVV_VTBL, || {
        [
            cvv_qi as *const () as usize,
            cvv_add_ref as *const () as usize,
            cvv_release as *const () as usize,
            cvv_get_iids as *const () as usize,
            cvv_get_rcn as *const () as usize,
            cvv_get_trust as *const () as usize,
            cvv_get_at as *const () as usize,
            cvv_get_size as *const () as usize,
            cvv_index_of as *const () as usize,
            cvv_get_many as *const () as usize,
        ]
    })
}

fn cvv_iterable_vtbl() -> *const usize {
    register_vtable_once(&CVV_ITERABLE_VTBL, || {
        [
            iterable_qi as *const () as usize,
            iterable_add_ref as *const () as usize,
            iterable_release as *const () as usize,
            iterable_get_iids as *const () as usize,
            iterable_get_rcn as *const () as usize,
            iterable_get_trust as *const () as usize,
            iterable_first as *const () as usize,
        ]
    })
}

fn cvv_iterator_vtbl() -> *const usize {
    register_vtable_once(&CVV_ITERATOR_VTBL, || {
        [
            iter_qi as *const () as usize,
            iter_add_ref as *const () as usize,
            iter_release as *const () as usize,
            iter_get_iids as *const () as usize,
            iter_get_rcn as *const () as usize,
            iter_get_trust as *const () as usize,
            iter_get_current as *const () as usize,
            iter_get_has_current as *const () as usize,
            iter_move_next as *const () as usize,
            iter_get_many as *const () as usize,
        ]
    })
}

unsafe fn create_com_vector_view(iids: CollectionIids, items: Vec<*mut c_void>) -> *mut c_void {
    let raw_items: Vec<usize> = items.into_iter().map(|p| p as usize).collect();
    let obj = Box::into_raw(Box::new(ComVectorView {
        vtbl_view: cvv_vtbl(),
        vtbl_iterable: cvv_iterable_vtbl(),
        refs: AtomicU32::new(1),
        iids,
        items: raw_items,
    }));
    obj as *mut c_void
}

// ---------------------------------------------------------------------------
// IHeadset
// ---------------------------------------------------------------------------

struct HeadsetInner {
    capture_id: String,
    render_id: String,
}

static HEADSET_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

unsafe extern "win64" fn headset_qi(
    this: *mut ComObj<HeadsetInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IHeadset])
}

unsafe extern "win64" fn headset_get_iids(
    _this: *mut ComObj<HeadsetInner>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if count.is_null() || iids.is_null() {
        return E_POINTER;
    }
    let mem = CoTaskMemAlloc(std::mem::size_of::<Guid>()) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(mem, IID_IHeadset);
    std::ptr::write_unaligned(count, 1);
    std::ptr::write_unaligned(iids, mem);
    S_OK
}

unsafe extern "win64" fn headset_get_rcn(
    _this: *mut ComObj<HeadsetInner>,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_HEADSET) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn headset_get_trust(
    _this: *mut ComObj<HeadsetInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn headset_get_capture_id(
    this: *mut ComObj<HeadsetInner>,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(&ComObj::inner(this).capture_id) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn headset_get_render_id(
    this: *mut ComObj<HeadsetInner>,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(&ComObj::inner(this).render_id) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn headset_vtbl() -> *const usize {
    register_vtable_once(&HEADSET_VTBL, || {
        [
            headset_qi as *const () as usize,
            com_add_ref::<HeadsetInner> as *const () as usize,
            com_release::<HeadsetInner> as *const () as usize,
            headset_get_iids as *const () as usize,
            headset_get_rcn as *const () as usize,
            headset_get_trust as *const () as usize,
            headset_get_capture_id as *const () as usize,
            headset_get_render_id as *const () as usize,
        ]
    })
}

#[allow(dead_code)]
pub(crate) fn create_headset(capture_id: String, render_id: String) -> *mut c_void {
    ComObj::new(headset_vtbl(), HeadsetInner { capture_id, render_id }) as *mut c_void
}

// ---------------------------------------------------------------------------
// Live GamepadObj (IGamepad + IGamepad2 + IGameController + IGameControllerBatteryInfo
//                  + IRawGameController + IRawGameController2)
// ---------------------------------------------------------------------------

#[repr(C)]
struct GamepadObj {
    vtbl_gamepad: *const usize,
    vtbl_gamepad2: *const usize,
    vtbl_controller: *const usize,
    vtbl_battery: *const usize,
    vtbl_raw: *const usize,
    vtbl_raw2: *const usize,
    refs: AtomicU32,
    slot: usize,
    vibration: Mutex<GamepadVibration>,
    headset_connected: EventList,
    headset_disconnected: EventList,
    user_changed: EventList,
}

static GAMEPAD_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static GAMEPAD2_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static GAME_CONTROLLER_VTBL: OnceLock<[usize; 15]> = OnceLock::new();
static BATTERY_INFO_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static RAW_CONTROLLER_VTBL: OnceLock<[usize; 15]> = OnceLock::new();
static RAW_CONTROLLER2_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

unsafe fn gp_from_gamepad2(p: *mut c_void) -> *mut GamepadObj {
    let off = std::mem::offset_of!(GamepadObj, vtbl_gamepad2);
    (p as *mut u8).sub(off) as *mut GamepadObj
}
unsafe fn gp_from_controller(p: *mut c_void) -> *mut GamepadObj {
    let off = std::mem::offset_of!(GamepadObj, vtbl_controller);
    (p as *mut u8).sub(off) as *mut GamepadObj
}
unsafe fn gp_from_battery(p: *mut c_void) -> *mut GamepadObj {
    let off = std::mem::offset_of!(GamepadObj, vtbl_battery);
    (p as *mut u8).sub(off) as *mut GamepadObj
}
unsafe fn gp_from_raw(p: *mut c_void) -> *mut GamepadObj {
    let off = std::mem::offset_of!(GamepadObj, vtbl_raw);
    (p as *mut u8).sub(off) as *mut GamepadObj
}
unsafe fn gp_from_raw2(p: *mut c_void) -> *mut GamepadObj {
    let off = std::mem::offset_of!(GamepadObj, vtbl_raw2);
    (p as *mut u8).sub(off) as *mut GamepadObj
}

unsafe extern "win64" fn gp_qi(
    this: *mut GamepadObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let target = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IGamepad
    {
        this as *mut c_void
    } else if iid == IID_IGamepad2 {
        std::ptr::addr_of_mut!((*this).vtbl_gamepad2) as *mut c_void
    } else if iid == IID_IGameController {
        std::ptr::addr_of_mut!((*this).vtbl_controller) as *mut c_void
    } else if iid == IID_IGameControllerBatteryInfo {
        std::ptr::addr_of_mut!((*this).vtbl_battery) as *mut c_void
    } else if iid == IID_IRawGameController {
        std::ptr::addr_of_mut!((*this).vtbl_raw) as *mut c_void
    } else if iid == IID_IRawGameController2 {
        std::ptr::addr_of_mut!((*this).vtbl_raw2) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    gp_add_ref(this);
    std::ptr::write_unaligned(ppv, target);
    S_OK
}

unsafe extern "win64" fn gp_add_ref(this: *mut GamepadObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn gp_release(this: *mut GamepadObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn gp_get_iids(
    _this: *mut GamepadObj,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if count.is_null() || iids.is_null() {
        return E_POINTER;
    }
    let list = [
        IID_IGamepad,
        IID_IGamepad2,
        IID_IGameController,
        IID_IGameControllerBatteryInfo,
        IID_IRawGameController,
        IID_IRawGameController2,
    ];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count, list.len() as u32);
    std::ptr::write_unaligned(iids, mem);
    S_OK
}

unsafe extern "win64" fn gp_get_rcn(_this: *mut GamepadObj, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_GAMEPAD) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn gp_get_trust(_this: *mut GamepadObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn gp_get_vibration(
    this: *mut GamepadObj,
    out: *mut GamepadVibration,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = *(*this).vibration.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, v);
    S_OK
}

/// Win64 passes 32-byte `GamepadVibration` (>8 bytes) by hidden pointer in `rdx` (`x1` on aarch64).
unsafe extern "win64" fn gp_put_vibration(
    this: *mut GamepadObj,
    value_ptr: *const GamepadVibration,
) -> HRESULT {
    if value_ptr.is_null() {
        return E_POINTER;
    }
    let raw = std::ptr::read_unaligned(value_ptr);
    let clamp01 = |v: f64| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    let v = GamepadVibration {
        left_motor: clamp01(raw.left_motor),
        right_motor: clamp01(raw.right_motor),
        left_trigger: clamp01(raw.left_trigger),
        right_trigger: clamp01(raw.right_trigger),
    };
    *(*this).vibration.lock().unwrap_or_else(|e| e.into_inner()) = v;

    let left_u16 = (v.left_motor.max(v.left_trigger) * 65535.0).round() as u16;
    let right_u16 = (v.right_motor.max(v.right_trigger) * 65535.0).round() as u16;
    let mut xvib = xinput1_4::Vibration {
        left: left_u16,
        right: right_u16,
    };
    let _ = xinput1_4::XInputSetState((*this).slot as u32, &mut xvib);
    S_OK
}

unsafe extern "win64" fn gp_get_current_reading(
    this: *mut GamepadObj,
    out: *mut GamepadReading,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let reading = match xinput1_4::slot_state((*this).slot) {
        Some((pad, _pkt)) => xinput_pad_to_reading(pad),
        None => GamepadReading::default(),
    };
    std::ptr::write_unaligned(out, reading);
    S_OK
}

// IGamepad2
unsafe extern "win64" fn gp2_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    gp_qi(gp_from_gamepad2(p), riid, ppv)
}
unsafe extern "win64" fn gp2_add_ref(p: *mut c_void) -> u32 {
    gp_add_ref(gp_from_gamepad2(p))
}
unsafe extern "win64" fn gp2_release(p: *mut c_void) -> u32 {
    gp_release(gp_from_gamepad2(p))
}
unsafe extern "win64" fn gp2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    gp_get_iids(gp_from_gamepad2(p), c, i)
}
unsafe extern "win64" fn gp2_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    gp_get_rcn(gp_from_gamepad2(p), o)
}
unsafe extern "win64" fn gp2_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    gp_get_trust(gp_from_gamepad2(p), o)
}
unsafe extern "win64" fn gp2_get_button_label(
    _p: *mut c_void,
    button: u32,
    value: *mut i32,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(value, button_label_for_gamepad(button));
    S_OK
}

// IGameController
unsafe extern "win64" fn gc_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    gp_qi(gp_from_controller(p), riid, ppv)
}
unsafe extern "win64" fn gc_add_ref(p: *mut c_void) -> u32 {
    gp_add_ref(gp_from_controller(p))
}
unsafe extern "win64" fn gc_release(p: *mut c_void) -> u32 {
    gp_release(gp_from_controller(p))
}
unsafe extern "win64" fn gc_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    gp_get_iids(gp_from_controller(p), c, i)
}
unsafe extern "win64" fn gc_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    gp_get_rcn(gp_from_controller(p), o)
}
unsafe extern "win64" fn gc_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    gp_get_trust(gp_from_controller(p), o)
}
unsafe extern "win64" fn gc_add_headset_connected(
    p: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*gp_from_controller(p)).headset_connected.add(handler, token)
}
unsafe extern "win64" fn gc_remove_headset_connected(p: *mut c_void, token: i64) -> HRESULT {
    (*gp_from_controller(p)).headset_connected.remove(token)
}
unsafe extern "win64" fn gc_add_headset_disconnected(
    p: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*gp_from_controller(p)).headset_disconnected.add(handler, token)
}
unsafe extern "win64" fn gc_remove_headset_disconnected(p: *mut c_void, token: i64) -> HRESULT {
    (*gp_from_controller(p)).headset_disconnected.remove(token)
}
unsafe extern "win64" fn gc_add_user_changed(
    p: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*gp_from_controller(p)).user_changed.add(handler, token)
}
unsafe extern "win64" fn gc_remove_user_changed(p: *mut c_void, token: i64) -> HRESULT {
    (*gp_from_controller(p)).user_changed.remove(token)
}
unsafe extern "win64" fn gc_get_headset(_p: *mut c_void, value: *mut *mut c_void) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    write_null_out(value);
    S_OK
}
unsafe extern "win64" fn gc_get_is_wireless(p: *mut c_void, value: *mut u8) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let slot = (*gp_from_controller(p)).slot as u32;
    let mut caps = xinput1_4::Capabilities::default();
    let wireless = xinput1_4::XInputGetCapabilities(slot, 0, &mut caps) == 0
        && (caps.flags & 0x0002) != 0; // XINPUT_CAPS_WIRELESS
    std::ptr::write_unaligned(value, wireless as u8);
    S_OK
}
unsafe extern "win64" fn gc_get_user(_p: *mut c_void, value: *mut *mut c_void) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    write_null_out(value);
    S_OK
}

// IGameControllerBatteryInfo
unsafe extern "win64" fn bat_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    gp_qi(gp_from_battery(p), riid, ppv)
}
unsafe extern "win64" fn bat_add_ref(p: *mut c_void) -> u32 {
    gp_add_ref(gp_from_battery(p))
}
unsafe extern "win64" fn bat_release(p: *mut c_void) -> u32 {
    gp_release(gp_from_battery(p))
}
unsafe extern "win64" fn bat_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    gp_get_iids(gp_from_battery(p), c, i)
}
unsafe extern "win64" fn bat_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    gp_get_rcn(gp_from_battery(p), o)
}
unsafe extern "win64" fn bat_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    gp_get_trust(gp_from_battery(p), o)
}
unsafe extern "win64" fn bat_try_get_report(_p: *mut c_void, value: *mut *mut c_void) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    write_null_out(value);
    S_OK
}

// IRawGameController
unsafe extern "win64" fn raw_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    gp_qi(gp_from_raw(p), riid, ppv)
}
unsafe extern "win64" fn raw_add_ref(p: *mut c_void) -> u32 {
    gp_add_ref(gp_from_raw(p))
}
unsafe extern "win64" fn raw_release(p: *mut c_void) -> u32 {
    gp_release(gp_from_raw(p))
}
unsafe extern "win64" fn raw_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    gp_get_iids(gp_from_raw(p), c, i)
}
unsafe extern "win64" fn raw_get_rcn(_p: *mut c_void, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_RAW_GAME_CONTROLLER) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn raw_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    gp_get_trust(gp_from_raw(p), o)
}
unsafe extern "win64" fn raw_get_axis_count(_p: *mut c_void, value: *mut i32) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(value, 6);
    S_OK
}
unsafe extern "win64" fn raw_get_button_count(_p: *mut c_void, value: *mut i32) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(value, 10);
    S_OK
}
unsafe extern "win64" fn raw_get_ffb_motors(_p: *mut c_void, value: *mut *mut c_void) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let view = create_com_vector_view(
        CollectionIids {
            view: IID_IVectorView_ForceFeedbackMotor,
            iterable: IID_IIterable_ForceFeedbackMotor,
            iterator: IID_IIterator_ForceFeedbackMotor,
        },
        Vec::new(),
    );
    std::ptr::write_unaligned(value, view);
    S_OK
}
unsafe extern "win64" fn raw_get_product_id(_p: *mut c_void, value: *mut u16) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(value, 0x028E); // Xbox 360 compatible controller
    S_OK
}
unsafe extern "win64" fn raw_get_vendor_id(_p: *mut c_void, value: *mut u16) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(value, 0x045E); // Microsoft
    S_OK
}
unsafe extern "win64" fn raw_get_switch_count(_p: *mut c_void, value: *mut i32) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(value, 1);
    S_OK
}
unsafe extern "win64" fn raw_get_button_label(
    _p: *mut c_void,
    index: i32,
    value: *mut i32,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let label = match index {
        0 => 9,  // XboxA
        1 => 10, // XboxB
        2 => 11, // XboxX
        3 => 12, // XboxY
        4 => 13, // XboxLeftBumper
        5 => 16, // XboxRightBumper
        6 => 4,  // XboxView
        7 => 3,  // XboxMenu
        8 => 15, // XboxLeftStickButton
        9 => 18, // XboxRightStickButton
        _ => 0,
    };
    std::ptr::write_unaligned(value, label);
    S_OK
}
unsafe extern "win64" fn raw_get_current_reading(
    p: *mut c_void,
    buttons_size: u32,
    buttons: *mut u8,
    switches_size: u32,
    switches: *mut i32,
    axes_size: u32,
    axes: *mut f64,
    timestamp: *mut u64,
) -> HRESULT {
    if timestamp.is_null() {
        return E_POINTER;
    }
    let slot = (*gp_from_raw(p)).slot;
    let pad = xinput1_4::slot_state(slot).map(|(p, _)| p).unwrap_or_default();
    use xinput1_4::btn;
    let btn_vals: [u8; 10] = [
        ((pad.buttons & btn::A) != 0) as u8,
        ((pad.buttons & btn::B) != 0) as u8,
        ((pad.buttons & btn::X) != 0) as u8,
        ((pad.buttons & btn::Y) != 0) as u8,
        ((pad.buttons & btn::LEFT_SHOULDER) != 0) as u8,
        ((pad.buttons & btn::RIGHT_SHOULDER) != 0) as u8,
        ((pad.buttons & btn::BACK) != 0) as u8,
        ((pad.buttons & btn::START) != 0) as u8,
        ((pad.buttons & btn::LEFT_THUMB) != 0) as u8,
        ((pad.buttons & btn::RIGHT_THUMB) != 0) as u8,
    ];
    if !buttons.is_null() {
        for i in 0..buttons_size as usize {
            let v = btn_vals.get(i).copied().unwrap_or(0);
            std::ptr::write_unaligned(buttons.add(i), v);
        }
    }
    if !switches.is_null() {
        let sw0 = dpad_to_switch_pos(pad.buttons);
        for i in 0..switches_size as usize {
            std::ptr::write_unaligned(switches.add(i), if i == 0 { sw0 } else { 0 });
        }
    }
    let axis_vals: [f64; 6] = [
        (xinput_axis_to_f64(pad.thumb_ly) + 1.0) * 0.5,
        (xinput_axis_to_f64(pad.thumb_lx) + 1.0) * 0.5,
        (xinput_axis_to_f64(pad.thumb_ry) + 1.0) * 0.5,
        (xinput_axis_to_f64(pad.thumb_rx) + 1.0) * 0.5,
        pad.left_trigger as f64 / 255.0,
        pad.right_trigger as f64 / 255.0,
    ];
    if !axes.is_null() {
        for i in 0..axes_size as usize {
            let v = axis_vals.get(i).copied().unwrap_or(0.0);
            std::ptr::write_unaligned(axes.add(i), v);
        }
    }
    std::ptr::write_unaligned(timestamp, timestamp_us());
    S_OK
}
unsafe extern "win64" fn raw_get_switch_kind(
    _p: *mut c_void,
    index: i32,
    value: *mut i32,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, 2); // GameControllerSwitchKind::EightWay
    S_OK
}

// IRawGameController2
unsafe extern "win64" fn raw2_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    gp_qi(gp_from_raw2(p), riid, ppv)
}
unsafe extern "win64" fn raw2_add_ref(p: *mut c_void) -> u32 {
    gp_add_ref(gp_from_raw2(p))
}
unsafe extern "win64" fn raw2_release(p: *mut c_void) -> u32 {
    gp_release(gp_from_raw2(p))
}
unsafe extern "win64" fn raw2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    gp_get_iids(gp_from_raw2(p), c, i)
}
unsafe extern "win64" fn raw2_get_rcn(_p: *mut c_void, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_RAW_GAME_CONTROLLER) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn raw2_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    gp_get_trust(gp_from_raw2(p), o)
}
unsafe extern "win64" fn raw2_get_haptics(_p: *mut c_void, value: *mut *mut c_void) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let view = create_com_vector_view(
        CollectionIids {
            view: IID_IVectorView_SimpleHapticsController,
            iterable: IID_IIterable_SimpleHapticsController,
            iterator: IID_IIterator_SimpleHapticsController,
        },
        Vec::new(),
    );
    std::ptr::write_unaligned(value, view);
    S_OK
}
unsafe extern "win64" fn raw2_get_non_roamable_id(p: *mut c_void, value: *mut usize) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let slot = (*gp_from_raw2(p)).slot;
    match rust_to_hstring(&format!("WGI-CONTROLLER-{slot}")) {
        Ok(h) => {
            std::ptr::write_unaligned(value, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn raw2_get_display_name(p: *mut c_void, value: *mut usize) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let slot = (*gp_from_raw2(p)).slot;
    match rust_to_hstring(&format!("Controller {slot}")) {
        Ok(h) => {
            std::ptr::write_unaligned(value, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn gamepad_vtbl() -> *const usize {
    register_vtable_once(&GAMEPAD_VTBL, || {
        [
            gp_qi as *const () as usize,
            gp_add_ref as *const () as usize,
            gp_release as *const () as usize,
            gp_get_iids as *const () as usize,
            gp_get_rcn as *const () as usize,
            gp_get_trust as *const () as usize,
            gp_get_vibration as *const () as usize,
            gp_put_vibration as *const () as usize,
            gp_get_current_reading as *const () as usize,
        ]
    })
}

fn gamepad2_vtbl() -> *const usize {
    register_vtable_once(&GAMEPAD2_VTBL, || {
        [
            gp2_qi as *const () as usize,
            gp2_add_ref as *const () as usize,
            gp2_release as *const () as usize,
            gp2_get_iids as *const () as usize,
            gp2_get_rcn as *const () as usize,
            gp2_get_trust as *const () as usize,
            gp2_get_button_label as *const () as usize,
        ]
    })
}

fn game_controller_vtbl() -> *const usize {
    register_vtable_once(&GAME_CONTROLLER_VTBL, || {
        [
            gc_qi as *const () as usize,
            gc_add_ref as *const () as usize,
            gc_release as *const () as usize,
            gc_get_iids as *const () as usize,
            gc_get_rcn as *const () as usize,
            gc_get_trust as *const () as usize,
            gc_add_headset_connected as *const () as usize,
            gc_remove_headset_connected as *const () as usize,
            gc_add_headset_disconnected as *const () as usize,
            gc_remove_headset_disconnected as *const () as usize,
            gc_add_user_changed as *const () as usize,
            gc_remove_user_changed as *const () as usize,
            gc_get_headset as *const () as usize,
            gc_get_is_wireless as *const () as usize,
            gc_get_user as *const () as usize,
        ]
    })
}

fn battery_info_vtbl() -> *const usize {
    register_vtable_once(&BATTERY_INFO_VTBL, || {
        [
            bat_qi as *const () as usize,
            bat_add_ref as *const () as usize,
            bat_release as *const () as usize,
            bat_get_iids as *const () as usize,
            bat_get_rcn as *const () as usize,
            bat_get_trust as *const () as usize,
            bat_try_get_report as *const () as usize,
        ]
    })
}

fn raw_controller_vtbl() -> *const usize {
    register_vtable_once(&RAW_CONTROLLER_VTBL, || {
        [
            raw_qi as *const () as usize,
            raw_add_ref as *const () as usize,
            raw_release as *const () as usize,
            raw_get_iids as *const () as usize,
            raw_get_rcn as *const () as usize,
            raw_get_trust as *const () as usize,
            raw_get_axis_count as *const () as usize,
            raw_get_button_count as *const () as usize,
            raw_get_ffb_motors as *const () as usize,
            raw_get_product_id as *const () as usize,
            raw_get_vendor_id as *const () as usize,
            raw_get_switch_count as *const () as usize,
            raw_get_button_label as *const () as usize,
            raw_get_current_reading as *const () as usize,
            raw_get_switch_kind as *const () as usize,
        ]
    })
}

fn raw_controller2_vtbl() -> *const usize {
    register_vtable_once(&RAW_CONTROLLER2_VTBL, || {
        [
            raw2_qi as *const () as usize,
            raw2_add_ref as *const () as usize,
            raw2_release as *const () as usize,
            raw2_get_iids as *const () as usize,
            raw2_get_rcn as *const () as usize,
            raw2_get_trust as *const () as usize,
            raw2_get_haptics as *const () as usize,
            raw2_get_non_roamable_id as *const () as usize,
            raw2_get_display_name as *const () as usize,
        ]
    })
}

fn create_gamepad_obj(slot: usize) -> *mut GamepadObj {
    Box::into_raw(Box::new(GamepadObj {
        vtbl_gamepad: gamepad_vtbl(),
        vtbl_gamepad2: gamepad2_vtbl(),
        vtbl_controller: game_controller_vtbl(),
        vtbl_battery: battery_info_vtbl(),
        vtbl_raw: raw_controller_vtbl(),
        vtbl_raw2: raw_controller2_vtbl(),
        refs: AtomicU32::new(1),
        slot,
        vibration: Mutex::new(GamepadVibration::default()),
        headset_connected: EventList::new(),
        headset_disconnected: EventList::new(),
        user_changed: EventList::new(),
    }))
}

fn collect_connected_gamepads() -> Vec<*mut c_void> {
    crate::macos::gamepad::start();
    let mut out = Vec::new();
    for slot in 0..xinput1_4::XUSER_MAX_COUNT {
        if xinput1_4::slot_state(slot).is_some() {
            out.push(create_gamepad_obj(slot) as *mut c_void);
        }
    }
    out
}

unsafe fn collect_connected_raw_controllers() -> Vec<*mut c_void> {
    crate::macos::gamepad::start();
    let mut out = Vec::new();
    for slot in 0..xinput1_4::XUSER_MAX_COUNT {
        if xinput1_4::slot_state(slot).is_some() {
            let obj = create_gamepad_obj(slot);
            out.push(std::ptr::addr_of_mut!((*obj).vtbl_raw) as *mut c_void);
        }
    }
    out
}

/// Optional notification hook for gamepad arrival/removal (can be called by backend or tests).
#[allow(dead_code)]
pub unsafe fn notify_gamepad_added(slot: usize) {
    let gp = create_gamepad_obj(slot);
    GAMEPAD_ADDED_EVENTS.notify(gp as *mut c_void);
    let raw = std::ptr::addr_of_mut!((*gp).vtbl_raw) as *mut c_void;
    RAW_ADDED_EVENTS.notify(raw);
    gp_release(gp);
}

#[allow(dead_code)]
pub unsafe fn notify_gamepad_removed(slot: usize) {
    let gp = create_gamepad_obj(slot);
    GAMEPAD_REMOVED_EVENTS.notify(gp as *mut c_void);
    let raw = std::ptr::addr_of_mut!((*gp).vtbl_raw) as *mut c_void;
    RAW_REMOVED_EVENTS.notify(raw);
    gp_release(gp);
}

// ---------------------------------------------------------------------------
// Gamepad Activation Factory (IGamepadStatics + IGamepadStatics2 + ICustomGameControllerFactory)
// ---------------------------------------------------------------------------

// Gamepad and RawGameController publish process-wide static events. Give each
// class one stable activation factory for the lifetime of its event lists,
// as in WinRT static_lifetime. The runtime owns the first reference. Clients
// can release their interfaces in any order, including during COM teardown.
fn release_pinned_factory(refs: &AtomicU32) -> u32 {
    match refs.fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
        (count > 1).then(|| count - 1)
    }) {
        Ok(previous) => previous - 1,
        Err(count) => {
            log::debug!("Windows.Gaming.Input factory Release with no outstanding client references");
            count
        }
    }
}

// Each vtable slot holds the address of an immutable, registered static table.
// Only the reference count changes after publication through OnceLock.
#[repr(C)]
struct GamepadFactoryObj {
    vtbl_factory: usize,
    vtbl_statics: usize,
    vtbl_statics2: usize,
    vtbl_custom: usize,
    refs: AtomicU32,
}

static GP_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static GP_STATICS_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
static GP_STATICS2_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static GP_CUSTOM_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

unsafe fn gpf_from_statics(p: *mut c_void) -> *mut GamepadFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(GamepadFactoryObj, vtbl_statics))
        as *mut GamepadFactoryObj
}
unsafe fn gpf_from_statics2(p: *mut c_void) -> *mut GamepadFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(GamepadFactoryObj, vtbl_statics2))
        as *mut GamepadFactoryObj
}
unsafe fn gpf_from_custom(p: *mut c_void) -> *mut GamepadFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(GamepadFactoryObj, vtbl_custom))
        as *mut GamepadFactoryObj
}

unsafe extern "win64" fn gpf_qi(
    this: *mut GamepadFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let target = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        this as *mut c_void
    } else if iid == IID_IGamepadStatics {
        std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void
    } else if iid == IID_IGamepadStatics2 {
        std::ptr::addr_of_mut!((*this).vtbl_statics2) as *mut c_void
    } else if iid == IID_ICustomGameControllerFactory {
        std::ptr::addr_of_mut!((*this).vtbl_custom) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    gpf_add_ref(this);
    std::ptr::write_unaligned(ppv, target);
    S_OK
}
unsafe extern "win64" fn gpf_add_ref(this: *mut GamepadFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn gpf_release(this: *mut GamepadFactoryObj) -> u32 {
    release_pinned_factory(&(*this).refs)
}
unsafe extern "win64" fn gpf_get_iids(
    _this: *mut GamepadFactoryObj,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if count.is_null() || iids.is_null() {
        return E_POINTER;
    }
    let list = [
        IID_IActivationFactory,
        IID_IGamepadStatics,
        IID_IGamepadStatics2,
        IID_ICustomGameControllerFactory,
    ];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count, list.len() as u32);
    std::ptr::write_unaligned(iids, mem);
    S_OK
}
unsafe extern "win64" fn gpf_get_rcn(_this: *mut GamepadFactoryObj, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_GAMEPAD) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn gpf_get_trust(_this: *mut GamepadFactoryObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn gpf_activate(
    _this: *mut GamepadFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

// IGamepadStatics
unsafe extern "win64" fn gps_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    gpf_qi(gpf_from_statics(p), r, o)
}
unsafe extern "win64" fn gps_add_ref(p: *mut c_void) -> u32 {
    gpf_add_ref(gpf_from_statics(p))
}
unsafe extern "win64" fn gps_release(p: *mut c_void) -> u32 {
    gpf_release(gpf_from_statics(p))
}
unsafe extern "win64" fn gps_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    gpf_get_iids(gpf_from_statics(p), c, i)
}
unsafe extern "win64" fn gps_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    gpf_get_rcn(gpf_from_statics(p), o)
}
unsafe extern "win64" fn gps_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    gpf_get_trust(gpf_from_statics(p), o)
}
unsafe extern "win64" fn gps_add_added(
    _p: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    GAMEPAD_ADDED_EVENTS.add(handler, token)
}
unsafe extern "win64" fn gps_remove_added(_p: *mut c_void, token: i64) -> HRESULT {
    GAMEPAD_ADDED_EVENTS.remove(token)
}
unsafe extern "win64" fn gps_add_removed(
    _p: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    GAMEPAD_REMOVED_EVENTS.add(handler, token)
}
unsafe extern "win64" fn gps_remove_removed(_p: *mut c_void, token: i64) -> HRESULT {
    GAMEPAD_REMOVED_EVENTS.remove(token)
}
unsafe extern "win64" fn gps_get_gamepads(_p: *mut c_void, value: *mut *mut c_void) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let pads = collect_connected_gamepads();
    let view = create_com_vector_view(
        CollectionIids {
            view: IID_IVectorView_Gamepad,
            iterable: IID_IIterable_Gamepad,
            iterator: IID_IIterator_Gamepad,
        },
        pads,
    );
    std::ptr::write_unaligned(value, view);
    S_OK
}

// IGamepadStatics2
unsafe extern "win64" fn gps2_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    gpf_qi(gpf_from_statics2(p), r, o)
}
unsafe extern "win64" fn gps2_add_ref(p: *mut c_void) -> u32 {
    gpf_add_ref(gpf_from_statics2(p))
}
unsafe extern "win64" fn gps2_release(p: *mut c_void) -> u32 {
    gpf_release(gpf_from_statics2(p))
}
unsafe extern "win64" fn gps2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    gpf_get_iids(gpf_from_statics2(p), c, i)
}
unsafe extern "win64" fn gps2_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    gpf_get_rcn(gpf_from_statics2(p), o)
}
unsafe extern "win64" fn gps2_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    gpf_get_trust(gpf_from_statics2(p), o)
}
unsafe extern "win64" fn gps2_from_game_controller(
    _p: *mut c_void,
    controller: *mut c_void,
    value: *mut *mut c_void,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    write_null_out(value);
    if controller.is_null() {
        return S_OK;
    }
    let hr = com_call_qi(controller, &IID_IGamepad, value);
    if hr < 0 {
        write_null_out(value);
    }
    S_OK
}

// ICustomGameControllerFactory
unsafe extern "win64" fn gpc_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    gpf_qi(gpf_from_custom(p), r, o)
}
unsafe extern "win64" fn gpc_add_ref(p: *mut c_void) -> u32 {
    gpf_add_ref(gpf_from_custom(p))
}
unsafe extern "win64" fn gpc_release(p: *mut c_void) -> u32 {
    gpf_release(gpf_from_custom(p))
}
unsafe extern "win64" fn gpc_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    gpf_get_iids(gpf_from_custom(p), c, i)
}
unsafe extern "win64" fn gpc_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    gpf_get_rcn(gpf_from_custom(p), o)
}
unsafe extern "win64" fn gpc_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    gpf_get_trust(gpf_from_custom(p), o)
}
unsafe extern "win64" fn gpc_create(
    _p: *mut c_void,
    _provider: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let gp = create_gamepad_obj(0);
    std::ptr::write_unaligned(out, gp as *mut c_void);
    S_OK
}
unsafe extern "win64" fn gpc_on_added(_p: *mut c_void, controller: *mut c_void) -> HRESULT {
    if !controller.is_null() {
        let mut gp: *mut c_void = std::ptr::null_mut();
        if com_call_qi(controller, &IID_IGamepad, &mut gp) >= 0 && !gp.is_null() {
            GAMEPAD_ADDED_EVENTS.notify(gp);
            com_call_release(gp);
        }
    }
    S_OK
}
unsafe extern "win64" fn gpc_on_removed(_p: *mut c_void, controller: *mut c_void) -> HRESULT {
    if !controller.is_null() {
        let mut gp: *mut c_void = std::ptr::null_mut();
        if com_call_qi(controller, &IID_IGamepad, &mut gp) >= 0 && !gp.is_null() {
            GAMEPAD_REMOVED_EVENTS.notify(gp);
            com_call_release(gp);
        }
    }
    S_OK
}

fn gp_factory_vtbl() -> *const usize {
    register_vtable_once(&GP_FACTORY_VTBL, || {
        [
            gpf_qi as *const () as usize,
            gpf_add_ref as *const () as usize,
            gpf_release as *const () as usize,
            gpf_get_iids as *const () as usize,
            gpf_get_rcn as *const () as usize,
            gpf_get_trust as *const () as usize,
            gpf_activate as *const () as usize,
        ]
    })
}
fn gp_statics_vtbl() -> *const usize {
    register_vtable_once(&GP_STATICS_VTBL, || {
        [
            gps_qi as *const () as usize,
            gps_add_ref as *const () as usize,
            gps_release as *const () as usize,
            gps_get_iids as *const () as usize,
            gps_get_rcn as *const () as usize,
            gps_get_trust as *const () as usize,
            gps_add_added as *const () as usize,
            gps_remove_added as *const () as usize,
            gps_add_removed as *const () as usize,
            gps_remove_removed as *const () as usize,
            gps_get_gamepads as *const () as usize,
        ]
    })
}
fn gp_statics2_vtbl() -> *const usize {
    register_vtable_once(&GP_STATICS2_VTBL, || {
        [
            gps2_qi as *const () as usize,
            gps2_add_ref as *const () as usize,
            gps2_release as *const () as usize,
            gps2_get_iids as *const () as usize,
            gps2_get_rcn as *const () as usize,
            gps2_get_trust as *const () as usize,
            gps2_from_game_controller as *const () as usize,
        ]
    })
}
fn gp_custom_vtbl() -> *const usize {
    register_vtable_once(&GP_CUSTOM_VTBL, || {
        [
            gpc_qi as *const () as usize,
            gpc_add_ref as *const () as usize,
            gpc_release as *const () as usize,
            gpc_get_iids as *const () as usize,
            gpc_get_rcn as *const () as usize,
            gpc_get_trust as *const () as usize,
            gpc_create as *const () as usize,
            gpc_on_added as *const () as usize,
            gpc_on_removed as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// RawGameController Activation Factory (IRawGameControllerStatics)
// ---------------------------------------------------------------------------

#[repr(C)]
struct RawFactoryObj {
    vtbl_factory: usize,
    vtbl_statics: usize,
    refs: AtomicU32,
}

static RAW_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static RAW_STATICS_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

unsafe fn rawf_from_statics(p: *mut c_void) -> *mut RawFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(RawFactoryObj, vtbl_statics)) as *mut RawFactoryObj
}

unsafe extern "win64" fn rawf_qi(
    this: *mut RawFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        rawf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IRawGameControllerStatics {
        rawf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn rawf_add_ref(this: *mut RawFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn rawf_release(this: *mut RawFactoryObj) -> u32 {
    release_pinned_factory(&(*this).refs)
}
unsafe extern "win64" fn rawf_get_iids(
    _this: *mut RawFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let list = [IID_IActivationFactory, IID_IRawGameControllerStatics];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn rawf_get_rcn(_this: *mut RawFactoryObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_RAW_GAME_CONTROLLER) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn rawf_get_trust(_this: *mut RawFactoryObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn rawf_activate(_this: *mut RawFactoryObj, o: *mut *mut c_void) -> HRESULT {
    write_null_out(o);
    E_NOTIMPL
}

unsafe extern "win64" fn raws_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    rawf_qi(rawf_from_statics(p), r, o)
}
unsafe extern "win64" fn raws_add_ref(p: *mut c_void) -> u32 {
    rawf_add_ref(rawf_from_statics(p))
}
unsafe extern "win64" fn raws_release(p: *mut c_void) -> u32 {
    rawf_release(rawf_from_statics(p))
}
unsafe extern "win64" fn raws_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    rawf_get_iids(rawf_from_statics(p), c, i)
}
unsafe extern "win64" fn raws_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    rawf_get_rcn(rawf_from_statics(p), o)
}
unsafe extern "win64" fn raws_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    rawf_get_trust(rawf_from_statics(p), o)
}
unsafe extern "win64" fn raws_add_added(
    _p: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    RAW_ADDED_EVENTS.add(handler, token)
}
unsafe extern "win64" fn raws_remove_added(_p: *mut c_void, token: i64) -> HRESULT {
    RAW_ADDED_EVENTS.remove(token)
}
unsafe extern "win64" fn raws_add_removed(
    _p: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    RAW_REMOVED_EVENTS.add(handler, token)
}
unsafe extern "win64" fn raws_remove_removed(_p: *mut c_void, token: i64) -> HRESULT {
    RAW_REMOVED_EVENTS.remove(token)
}
unsafe extern "win64" fn raws_get_controllers(
    _p: *mut c_void,
    value: *mut *mut c_void,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let items = collect_connected_raw_controllers();
    let view = create_com_vector_view(
        CollectionIids {
            view: IID_IVectorView_RawGameController,
            iterable: IID_IIterable_RawGameController,
            iterator: IID_IIterator_RawGameController,
        },
        items,
    );
    std::ptr::write_unaligned(value, view);
    S_OK
}
unsafe extern "win64" fn raws_from_game_controller(
    _p: *mut c_void,
    controller: *mut c_void,
    value: *mut *mut c_void,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    write_null_out(value);
    if controller.is_null() {
        return S_OK;
    }
    let hr = com_call_qi(controller, &IID_IRawGameController, value);
    if hr < 0 {
        write_null_out(value);
    }
    S_OK
}

fn raw_factory_vtbl() -> *const usize {
    register_vtable_once(&RAW_FACTORY_VTBL, || {
        [
            rawf_qi as *const () as usize,
            rawf_add_ref as *const () as usize,
            rawf_release as *const () as usize,
            rawf_get_iids as *const () as usize,
            rawf_get_rcn as *const () as usize,
            rawf_get_trust as *const () as usize,
            rawf_activate as *const () as usize,
        ]
    })
}
fn raw_statics_vtbl() -> *const usize {
    register_vtable_once(&RAW_STATICS_VTBL, || {
        [
            raws_qi as *const () as usize,
            raws_add_ref as *const () as usize,
            raws_release as *const () as usize,
            raws_get_iids as *const () as usize,
            raws_get_rcn as *const () as usize,
            raws_get_trust as *const () as usize,
            raws_add_added as *const () as usize,
            raws_remove_added as *const () as usize,
            raws_add_removed as *const () as usize,
            raws_remove_removed as *const () as usize,
            raws_get_controllers as *const () as usize,
            raws_from_game_controller as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// RacingWheel Activation Factory (empty list, honest FromGameController -> NULL)
// ---------------------------------------------------------------------------

#[repr(C)]
struct WheelFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    vtbl_statics2: *const usize,
    refs: AtomicU32,
}

static WHEEL_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static WHEEL_STATICS_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
static WHEEL_STATICS2_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe fn wf_from_s(p: *mut c_void) -> *mut WheelFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(WheelFactoryObj, vtbl_statics)) as *mut WheelFactoryObj
}
unsafe fn wf_from_s2(p: *mut c_void) -> *mut WheelFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(WheelFactoryObj, vtbl_statics2))
        as *mut WheelFactoryObj
}

unsafe extern "win64" fn wf_qi(
    this: *mut WheelFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let target = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        this as *mut c_void
    } else if iid == IID_IRacingWheelStatics {
        std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void
    } else if iid == IID_IRacingWheelStatics2 {
        std::ptr::addr_of_mut!((*this).vtbl_statics2) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    wf_add_ref(this);
    std::ptr::write_unaligned(ppv, target);
    S_OK
}
unsafe extern "win64" fn wf_add_ref(this: *mut WheelFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn wf_release(this: *mut WheelFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn wf_get_iids(
    _this: *mut WheelFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let list = [IID_IActivationFactory, IID_IRacingWheelStatics, IID_IRacingWheelStatics2];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn wf_get_rcn(_this: *mut WheelFactoryObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_RACING_WHEEL) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn wf_get_trust(_this: *mut WheelFactoryObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn wf_activate(_this: *mut WheelFactoryObj, o: *mut *mut c_void) -> HRESULT {
    write_null_out(o);
    E_NOTIMPL
}

unsafe extern "win64" fn ws_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    wf_qi(wf_from_s(p), r, o)
}
unsafe extern "win64" fn ws_add_ref(p: *mut c_void) -> u32 {
    wf_add_ref(wf_from_s(p))
}
unsafe extern "win64" fn ws_release(p: *mut c_void) -> u32 {
    wf_release(wf_from_s(p))
}
unsafe extern "win64" fn ws_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    wf_get_iids(wf_from_s(p), c, i)
}
unsafe extern "win64" fn ws_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    wf_get_rcn(wf_from_s(p), o)
}
unsafe extern "win64" fn ws_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    wf_get_trust(wf_from_s(p), o)
}
unsafe extern "win64" fn ws_add_added(_p: *mut c_void, h: *mut c_void, t: *mut i64) -> HRESULT {
    WHEEL_ADDED_EVENTS.add(h, t)
}
unsafe extern "win64" fn ws_remove_added(_p: *mut c_void, t: i64) -> HRESULT {
    WHEEL_ADDED_EVENTS.remove(t)
}
unsafe extern "win64" fn ws_add_removed(_p: *mut c_void, h: *mut c_void, t: *mut i64) -> HRESULT {
    WHEEL_REMOVED_EVENTS.add(h, t)
}
unsafe extern "win64" fn ws_remove_removed(_p: *mut c_void, t: i64) -> HRESULT {
    WHEEL_REMOVED_EVENTS.remove(t)
}
unsafe extern "win64" fn ws_get_wheels(_p: *mut c_void, value: *mut *mut c_void) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let view = create_com_vector_view(
        CollectionIids {
            view: IID_IVectorView_RacingWheel,
            iterable: IID_IIterable_RacingWheel,
            iterator: IID_IIterator_RacingWheel,
        },
        Vec::new(),
    );
    std::ptr::write_unaligned(value, view);
    S_OK
}

unsafe extern "win64" fn ws2_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    wf_qi(wf_from_s2(p), r, o)
}
unsafe extern "win64" fn ws2_add_ref(p: *mut c_void) -> u32 {
    wf_add_ref(wf_from_s2(p))
}
unsafe extern "win64" fn ws2_release(p: *mut c_void) -> u32 {
    wf_release(wf_from_s2(p))
}
unsafe extern "win64" fn ws2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    wf_get_iids(wf_from_s2(p), c, i)
}
unsafe extern "win64" fn ws2_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    wf_get_rcn(wf_from_s2(p), o)
}
unsafe extern "win64" fn ws2_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    wf_get_trust(wf_from_s2(p), o)
}
unsafe extern "win64" fn ws2_from_gc(
    _p: *mut c_void,
    _controller: *mut c_void,
    value: *mut *mut c_void,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    write_null_out(value);
    S_OK
}

fn wheel_factory_vtbl() -> *const usize {
    register_vtable_once(&WHEEL_FACTORY_VTBL, || {
        [
            wf_qi as *const () as usize,
            wf_add_ref as *const () as usize,
            wf_release as *const () as usize,
            wf_get_iids as *const () as usize,
            wf_get_rcn as *const () as usize,
            wf_get_trust as *const () as usize,
            wf_activate as *const () as usize,
        ]
    })
}
fn wheel_statics_vtbl() -> *const usize {
    register_vtable_once(&WHEEL_STATICS_VTBL, || {
        [
            ws_qi as *const () as usize,
            ws_add_ref as *const () as usize,
            ws_release as *const () as usize,
            ws_get_iids as *const () as usize,
            ws_get_rcn as *const () as usize,
            ws_get_trust as *const () as usize,
            ws_add_added as *const () as usize,
            ws_remove_added as *const () as usize,
            ws_add_removed as *const () as usize,
            ws_remove_removed as *const () as usize,
            ws_get_wheels as *const () as usize,
        ]
    })
}
fn wheel_statics2_vtbl() -> *const usize {
    register_vtable_once(&WHEEL_STATICS2_VTBL, || {
        [
            ws2_qi as *const () as usize,
            ws2_add_ref as *const () as usize,
            ws2_release as *const () as usize,
            ws2_get_iids as *const () as usize,
            ws2_get_rcn as *const () as usize,
            ws2_get_trust as *const () as usize,
            ws2_from_gc as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// GameControllerFactoryManager & ForceFeedback effects (with win64_bridge! for f64)
// ---------------------------------------------------------------------------

#[repr(C)]
struct ManagerFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    vtbl_statics2: *const usize,
    refs: AtomicU32,
}

static MGR_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static MGR_STATICS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static MGR_STATICS2_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe fn mgr_from_s(p: *mut c_void) -> *mut ManagerFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(ManagerFactoryObj, vtbl_statics))
        as *mut ManagerFactoryObj
}
unsafe fn mgr_from_s2(p: *mut c_void) -> *mut ManagerFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(ManagerFactoryObj, vtbl_statics2))
        as *mut ManagerFactoryObj
}

unsafe extern "win64" fn mgr_qi(
    this: *mut ManagerFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let target = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        this as *mut c_void
    } else if iid == IID_IGameControllerFactoryManagerStatics {
        std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void
    } else if iid == IID_IGameControllerFactoryManagerStatics2 {
        std::ptr::addr_of_mut!((*this).vtbl_statics2) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    mgr_add_ref(this);
    std::ptr::write_unaligned(ppv, target);
    S_OK
}
unsafe extern "win64" fn mgr_add_ref(this: *mut ManagerFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn mgr_release(this: *mut ManagerFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn mgr_get_iids(
    _this: *mut ManagerFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let list = [
        IID_IActivationFactory,
        IID_IGameControllerFactoryManagerStatics,
        IID_IGameControllerFactoryManagerStatics2,
    ];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn mgr_get_rcn(_this: *mut ManagerFactoryObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_FACTORY_MANAGER) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn mgr_get_trust(_this: *mut ManagerFactoryObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn mgr_activate(
    _this: *mut ManagerFactoryObj,
    o: *mut *mut c_void,
) -> HRESULT {
    write_null_out(o);
    E_NOTIMPL
}
unsafe extern "win64" fn mgrs_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    mgr_qi(mgr_from_s(p), r, o)
}
unsafe extern "win64" fn mgrs_add_ref(p: *mut c_void) -> u32 {
    mgr_add_ref(mgr_from_s(p))
}
unsafe extern "win64" fn mgrs_release(p: *mut c_void) -> u32 {
    mgr_release(mgr_from_s(p))
}
unsafe extern "win64" fn mgrs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    mgr_get_iids(mgr_from_s(p), c, i)
}
unsafe extern "win64" fn mgrs_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    mgr_get_rcn(mgr_from_s(p), o)
}
unsafe extern "win64" fn mgrs_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    mgr_get_trust(mgr_from_s(p), o)
}
unsafe extern "win64" fn mgrs_reg_gip(
    _p: *mut c_void,
    factory: *mut c_void,
    _guid_ptr: *const Guid,
) -> HRESULT {
    if factory.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn mgrs_reg_hw(
    _p: *mut c_void,
    factory: *mut c_void,
    _vid: u16,
    _pid: u16,
) -> HRESULT {
    if factory.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn mgrs_reg_xusb(
    _p: *mut c_void,
    factory: *mut c_void,
    _ty: i32,
    _sub: i32,
) -> HRESULT {
    if factory.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn mgrs2_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    mgr_qi(mgr_from_s2(p), r, o)
}
unsafe extern "win64" fn mgrs2_add_ref(p: *mut c_void) -> u32 {
    mgr_add_ref(mgr_from_s2(p))
}
unsafe extern "win64" fn mgrs2_release(p: *mut c_void) -> u32 {
    mgr_release(mgr_from_s2(p))
}
unsafe extern "win64" fn mgrs2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    mgr_get_iids(mgr_from_s2(p), c, i)
}
unsafe extern "win64" fn mgrs2_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    mgr_get_rcn(mgr_from_s2(p), o)
}
unsafe extern "win64" fn mgrs2_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    mgr_get_trust(mgr_from_s2(p), o)
}
unsafe extern "win64" fn mgrs2_try_get(
    _p: *mut c_void,
    _factory: *mut c_void,
    controller: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if controller.is_null() {
        return S_OK;
    }
    let hr = com_call_qi(controller, &IID_IGameController, out);
    if hr < 0 {
        write_null_out(out);
    }
    S_OK
}

fn mgr_factory_vtbl() -> *const usize {
    register_vtable_once(&MGR_FACTORY_VTBL, || {
        [
            mgr_qi as *const () as usize,
            mgr_add_ref as *const () as usize,
            mgr_release as *const () as usize,
            mgr_get_iids as *const () as usize,
            mgr_get_rcn as *const () as usize,
            mgr_get_trust as *const () as usize,
            mgr_activate as *const () as usize,
        ]
    })
}
fn mgr_statics_vtbl() -> *const usize {
    register_vtable_once(&MGR_STATICS_VTBL, || {
        [
            mgrs_qi as *const () as usize,
            mgrs_add_ref as *const () as usize,
            mgrs_release as *const () as usize,
            mgrs_get_iids as *const () as usize,
            mgrs_get_rcn as *const () as usize,
            mgrs_get_trust as *const () as usize,
            mgrs_reg_gip as *const () as usize,
            mgrs_reg_hw as *const () as usize,
            mgrs_reg_xusb as *const () as usize,
        ]
    })
}
fn mgr_statics2_vtbl() -> *const usize {
    register_vtable_once(&MGR_STATICS2_VTBL, || {
        [
            mgrs2_qi as *const () as usize,
            mgrs2_add_ref as *const () as usize,
            mgrs2_release as *const () as usize,
            mgrs2_get_iids as *const () as usize,
            mgrs2_get_rcn as *const () as usize,
            mgrs2_get_trust as *const () as usize,
            mgrs2_try_get as *const () as usize,
        ]
    })
}

// ForceFeedback effect object (`IForceFeedbackEffect` + distinct specific-effect sub-vtable)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FfbEffectKind {
    Constant,
    Ramp,
    Periodic,
    Condition,
}

impl FfbEffectKind {
    fn class_name(self) -> &'static str {
        match self {
            Self::Constant => RC_CONSTANT_FORCE,
            Self::Ramp => RC_RAMP_FORCE,
            Self::Periodic => RC_PERIODIC_FORCE,
            Self::Condition => RC_CONDITION_FORCE,
        }
    }

    fn specific_iid(self) -> Guid {
        match self {
            Self::Constant => IID_IConstantForceEffect,
            Self::Ramp => IID_IRampForceEffect,
            Self::Periodic => IID_IPeriodicForceEffect,
            Self::Condition => IID_IConditionForceEffect,
        }
    }

    fn factory_iid(self) -> Option<Guid> {
        match self {
            Self::Periodic => Some(IID_IPeriodicForceEffectFactory),
            Self::Condition => Some(IID_IConditionForceEffectFactory),
            Self::Constant | Self::Ramp => None,
        }
    }

    fn specific_vtbl(self) -> *const usize {
        match self {
            Self::Constant => ffb_constant_vtbl(),
            Self::Ramp => ffb_ramp_vtbl(),
            Self::Periodic => ffb_periodic_vtbl(),
            Self::Condition => ffb_condition_vtbl(),
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
struct FfbEnvelope {
    attack_gain: f32,
    sustain_gain: f32,
    release_gain: f32,
    start_delay: i64,
    attack_duration: i64,
    sustain_duration: i64,
    release_duration: i64,
    repeat_count: u32,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
struct FfbParams {
    vector: Vector3,
    end_vector: Vector3,
    duration: i64,
    frequency: f32,
    phase: f32,
    bias: f32,
    positive_coeff: f32,
    negative_coeff: f32,
    max_positive_magnitude: f32,
    max_negative_magnitude: f32,
    deadzone: f32,
    envelope: Option<FfbEnvelope>,
}

#[repr(C)]
struct FfbEffectObj {
    vtbl_effect: *const usize,
    vtbl_specific: *const usize,
    refs: AtomicU32,
    kind: FfbEffectKind,
    sub_kind: i32,
    gain: Mutex<f64>,
    state: AtomicU32, // 0=Stopped, 1=Running, 2=Paused, 3=Faulted
    params: Mutex<FfbParams>,
}

static FFB_EFFECT_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
static FFB_CONSTANT_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static FFB_RAMP_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static FFB_PERIODIC_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static FFB_CONDITION_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static FFB_EFFECT_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static FFB_EFFECT_SPEC_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

fn vec3_finite(v: Vector3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

unsafe fn ffb_from_specific(p: *mut c_void) -> *mut FfbEffectObj {
    let off = std::mem::offset_of!(FfbEffectObj, vtbl_specific);
    (p as *mut u8).sub(off) as *mut FfbEffectObj
}

unsafe extern "win64" fn ffb_qi(
    this: *mut FfbEffectObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let target = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IForceFeedbackEffect
    {
        this as *mut c_void
    } else if iid == (*this).kind.specific_iid() {
        std::ptr::addr_of_mut!((*this).vtbl_specific) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    ffb_add_ref(this);
    std::ptr::write_unaligned(ppv, target);
    S_OK
}
unsafe extern "win64" fn ffb_add_ref(this: *mut FfbEffectObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ffb_release(this: *mut FfbEffectObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn ffb_get_iids(
    this: *mut FfbEffectObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let list = [IID_IForceFeedbackEffect, (*this).kind.specific_iid()];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn ffb_get_rcn(this: *mut FfbEffectObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring((*this).kind.class_name()) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn ffb_get_trust(_this: *mut FfbEffectObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn ffb_get_gain(this: *mut FfbEffectObj, out: *mut f64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let g = *(*this).gain.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, g);
    S_OK
}
unsafe extern "win64" fn ffb_put_gain(this: *mut FfbEffectObj, gain: f64) -> HRESULT {
    if !gain.is_finite() || !(0.0..=1.0).contains(&gain) {
        return E_INVALIDARG;
    }
    *(*this).gain.lock().unwrap_or_else(|e| e.into_inner()) = gain;
    S_OK
}
crate::win64_bridge!(fn ffb_put_gain(*mut FfbEffectObj, f64) -> HRESULT);

unsafe extern "win64" fn ffb_get_state(this: *mut FfbEffectObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*this).state.load(Ordering::Acquire) as i32);
    S_OK
}
unsafe extern "win64" fn ffb_start(this: *mut FfbEffectObj) -> HRESULT {
    (*this).state.store(1, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn ffb_stop(this: *mut FfbEffectObj) -> HRESULT {
    (*this).state.store(0, Ordering::Release);
    S_OK
}

// Specific-effect sub-vtable IInspectable thunks
unsafe extern "win64" fn ffbs_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    ffb_qi(ffb_from_specific(p), r, o)
}
unsafe extern "win64" fn ffbs_add_ref(p: *mut c_void) -> u32 {
    ffb_add_ref(ffb_from_specific(p))
}
unsafe extern "win64" fn ffbs_release(p: *mut c_void) -> u32 {
    ffb_release(ffb_from_specific(p))
}
unsafe extern "win64" fn ffbs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    ffb_get_iids(ffb_from_specific(p), c, i)
}
unsafe extern "win64" fn ffbs_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    ffb_get_rcn(ffb_from_specific(p), o)
}
unsafe extern "win64" fn ffbs_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    ffb_get_trust(ffb_from_specific(p), o)
}

// IConstantForceEffect methods (slots 6..7)
unsafe extern "win64" fn ffb_const_set_params(
    p: *mut c_void,
    vector: *const Vector3,
    duration: i64,
) -> HRESULT {
    if vector.is_null() {
        return E_POINTER;
    }
    let v = std::ptr::read_unaligned(vector);
    if !vec3_finite(v) || duration < 0 {
        return E_INVALIDARG;
    }
    let obj = ffb_from_specific(p);
    let mut prm = (*obj).params.lock().unwrap_or_else(|e| e.into_inner());
    prm.vector = v;
    prm.duration = duration;
    prm.envelope = None;
    S_OK
}
#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn ffb_const_set_params_env(
    p: *mut c_void,
    vector: *const Vector3,
    attack_gain: f32,
    sustain_gain: f32,
    release_gain: f32,
    start_delay: i64,
    attack_duration: i64,
    sustain_duration: i64,
    release_duration: i64,
    repeat_count: u32,
) -> HRESULT {
    if vector.is_null() {
        return E_POINTER;
    }
    let v = std::ptr::read_unaligned(vector);
    if !vec3_finite(v)
        || !attack_gain.is_finite()
        || !sustain_gain.is_finite()
        || !release_gain.is_finite()
        || start_delay < 0
        || attack_duration < 0
        || sustain_duration < 0
        || release_duration < 0
    {
        return E_INVALIDARG;
    }
    let obj = ffb_from_specific(p);
    let mut prm = (*obj).params.lock().unwrap_or_else(|e| e.into_inner());
    prm.vector = v;
    prm.duration = attack_duration
        .saturating_add(sustain_duration)
        .saturating_add(release_duration);
    prm.envelope = Some(FfbEnvelope {
        attack_gain,
        sustain_gain,
        release_gain,
        start_delay,
        attack_duration,
        sustain_duration,
        release_duration,
        repeat_count,
    });
    S_OK
}
crate::win64_bridge!(
    fn ffb_const_set_params_env(
        *mut c_void,
        *const Vector3,
        f32,
        f32,
        f32,
        i64,
        i64,
        i64,
        i64,
        u32,
    ) -> HRESULT
);

// IRampForceEffect methods (slots 6..7)
unsafe extern "win64" fn ffb_ramp_set_params(
    p: *mut c_void,
    start_vector: *const Vector3,
    end_vector: *const Vector3,
    duration: i64,
) -> HRESULT {
    if start_vector.is_null() || end_vector.is_null() {
        return E_POINTER;
    }
    let sv = std::ptr::read_unaligned(start_vector);
    let ev = std::ptr::read_unaligned(end_vector);
    if !vec3_finite(sv) || !vec3_finite(ev) || duration < 0 {
        return E_INVALIDARG;
    }
    let obj = ffb_from_specific(p);
    let mut prm = (*obj).params.lock().unwrap_or_else(|e| e.into_inner());
    prm.vector = sv;
    prm.end_vector = ev;
    prm.duration = duration;
    prm.envelope = None;
    S_OK
}
#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn ffb_ramp_set_params_env(
    p: *mut c_void,
    start_vector: *const Vector3,
    end_vector: *const Vector3,
    attack_gain: f32,
    sustain_gain: f32,
    release_gain: f32,
    start_delay: i64,
    attack_duration: i64,
    sustain_duration: i64,
    release_duration: i64,
    repeat_count: u32,
) -> HRESULT {
    if start_vector.is_null() || end_vector.is_null() {
        return E_POINTER;
    }
    let sv = std::ptr::read_unaligned(start_vector);
    let ev = std::ptr::read_unaligned(end_vector);
    if !vec3_finite(sv)
        || !vec3_finite(ev)
        || !attack_gain.is_finite()
        || !sustain_gain.is_finite()
        || !release_gain.is_finite()
        || start_delay < 0
        || attack_duration < 0
        || sustain_duration < 0
        || release_duration < 0
    {
        return E_INVALIDARG;
    }
    let obj = ffb_from_specific(p);
    let mut prm = (*obj).params.lock().unwrap_or_else(|e| e.into_inner());
    prm.vector = sv;
    prm.end_vector = ev;
    prm.duration = attack_duration
        .saturating_add(sustain_duration)
        .saturating_add(release_duration);
    prm.envelope = Some(FfbEnvelope {
        attack_gain,
        sustain_gain,
        release_gain,
        start_delay,
        attack_duration,
        sustain_duration,
        release_duration,
        repeat_count,
    });
    S_OK
}
crate::win64_bridge!(
    fn ffb_ramp_set_params_env(
        *mut c_void,
        *const Vector3,
        *const Vector3,
        f32,
        f32,
        f32,
        i64,
        i64,
        i64,
        i64,
        u32,
    ) -> HRESULT
);

// IPeriodicForceEffect methods (slots 6..8)
unsafe extern "win64" fn ffb_periodic_get_kind(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*ffb_from_specific(p)).sub_kind);
    S_OK
}
unsafe extern "win64" fn ffb_periodic_set_params(
    p: *mut c_void,
    vector: *const Vector3,
    frequency: f32,
    phase: f32,
    bias: f32,
    duration: i64,
) -> HRESULT {
    if vector.is_null() {
        return E_POINTER;
    }
    let v = std::ptr::read_unaligned(vector);
    if !vec3_finite(v)
        || !frequency.is_finite()
        || !phase.is_finite()
        || !bias.is_finite()
        || duration < 0
    {
        return E_INVALIDARG;
    }
    let obj = ffb_from_specific(p);
    let mut prm = (*obj).params.lock().unwrap_or_else(|e| e.into_inner());
    prm.vector = v;
    prm.frequency = frequency;
    prm.phase = phase;
    prm.bias = bias;
    prm.duration = duration;
    prm.envelope = None;
    S_OK
}
crate::win64_bridge!(
    fn ffb_periodic_set_params(*mut c_void, *const Vector3, f32, f32, f32, i64) -> HRESULT
);

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn ffb_periodic_set_params_env(
    p: *mut c_void,
    vector: *const Vector3,
    frequency: f32,
    phase: f32,
    bias: f32,
    attack_gain: f32,
    sustain_gain: f32,
    release_gain: f32,
    start_delay: i64,
    attack_duration: i64,
    sustain_duration: i64,
    release_duration: i64,
    repeat_count: u32,
) -> HRESULT {
    if vector.is_null() {
        return E_POINTER;
    }
    let v = std::ptr::read_unaligned(vector);
    if !vec3_finite(v)
        || !frequency.is_finite()
        || !phase.is_finite()
        || !bias.is_finite()
        || !attack_gain.is_finite()
        || !sustain_gain.is_finite()
        || !release_gain.is_finite()
        || start_delay < 0
        || attack_duration < 0
        || sustain_duration < 0
        || release_duration < 0
    {
        return E_INVALIDARG;
    }
    let obj = ffb_from_specific(p);
    let mut prm = (*obj).params.lock().unwrap_or_else(|e| e.into_inner());
    prm.vector = v;
    prm.frequency = frequency;
    prm.phase = phase;
    prm.bias = bias;
    prm.duration = attack_duration
        .saturating_add(sustain_duration)
        .saturating_add(release_duration);
    prm.envelope = Some(FfbEnvelope {
        attack_gain,
        sustain_gain,
        release_gain,
        start_delay,
        attack_duration,
        sustain_duration,
        release_duration,
        repeat_count,
    });
    S_OK
}
crate::win64_bridge!(
    fn ffb_periodic_set_params_env(
        *mut c_void,
        *const Vector3,
        f32,
        f32,
        f32,
        f32,
        f32,
        f32,
        i64,
        i64,
        i64,
        i64,
        u32,
    ) -> HRESULT
);

// IConditionForceEffect methods (slots 6..7)
unsafe extern "win64" fn ffb_cond_get_kind(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*ffb_from_specific(p)).sub_kind);
    S_OK
}
#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn ffb_cond_set_params(
    p: *mut c_void,
    direction: *const Vector3,
    positive_coeff: f32,
    negative_coeff: f32,
    max_positive_magnitude: f32,
    max_negative_magnitude: f32,
    deadzone: f32,
    bias: f32,
) -> HRESULT {
    if direction.is_null() {
        return E_POINTER;
    }
    let v = std::ptr::read_unaligned(direction);
    if !vec3_finite(v)
        || !positive_coeff.is_finite()
        || !negative_coeff.is_finite()
        || !max_positive_magnitude.is_finite()
        || !max_negative_magnitude.is_finite()
        || !deadzone.is_finite()
        || !bias.is_finite()
    {
        return E_INVALIDARG;
    }
    let obj = ffb_from_specific(p);
    let mut prm = (*obj).params.lock().unwrap_or_else(|e| e.into_inner());
    prm.vector = v;
    prm.positive_coeff = positive_coeff;
    prm.negative_coeff = negative_coeff;
    prm.max_positive_magnitude = max_positive_magnitude;
    prm.max_negative_magnitude = max_negative_magnitude;
    prm.deadzone = deadzone;
    prm.bias = bias;
    S_OK
}
crate::win64_bridge!(
    fn ffb_cond_set_params(*mut c_void, *const Vector3, f32, f32, f32, f32, f32, f32) -> HRESULT
);

fn ffb_effect_vtbl() -> *const usize {
    register_vtable_once(&FFB_EFFECT_VTBL, || {
        [
            ffb_qi as *const () as usize,
            ffb_add_ref as *const () as usize,
            ffb_release as *const () as usize,
            ffb_get_iids as *const () as usize,
            ffb_get_rcn as *const () as usize,
            ffb_get_trust as *const () as usize,
            ffb_get_gain as *const () as usize,
            crate::bridge_entry!(ffb_put_gain) as usize,
            ffb_get_state as *const () as usize,
            ffb_start as *const () as usize,
            ffb_stop as *const () as usize,
        ]
    })
}
fn ffb_constant_vtbl() -> *const usize {
    register_vtable_once(&FFB_CONSTANT_VTBL, || {
        [
            ffbs_qi as *const () as usize,
            ffbs_add_ref as *const () as usize,
            ffbs_release as *const () as usize,
            ffbs_get_iids as *const () as usize,
            ffbs_get_rcn as *const () as usize,
            ffbs_get_trust as *const () as usize,
            ffb_const_set_params as *const () as usize,
            crate::bridge_entry!(ffb_const_set_params_env) as usize,
        ]
    })
}
fn ffb_ramp_vtbl() -> *const usize {
    register_vtable_once(&FFB_RAMP_VTBL, || {
        [
            ffbs_qi as *const () as usize,
            ffbs_add_ref as *const () as usize,
            ffbs_release as *const () as usize,
            ffbs_get_iids as *const () as usize,
            ffbs_get_rcn as *const () as usize,
            ffbs_get_trust as *const () as usize,
            ffb_ramp_set_params as *const () as usize,
            crate::bridge_entry!(ffb_ramp_set_params_env) as usize,
        ]
    })
}
fn ffb_periodic_vtbl() -> *const usize {
    register_vtable_once(&FFB_PERIODIC_VTBL, || {
        [
            ffbs_qi as *const () as usize,
            ffbs_add_ref as *const () as usize,
            ffbs_release as *const () as usize,
            ffbs_get_iids as *const () as usize,
            ffbs_get_rcn as *const () as usize,
            ffbs_get_trust as *const () as usize,
            ffb_periodic_get_kind as *const () as usize,
            crate::bridge_entry!(ffb_periodic_set_params) as usize,
            crate::bridge_entry!(ffb_periodic_set_params_env) as usize,
        ]
    })
}
fn ffb_condition_vtbl() -> *const usize {
    register_vtable_once(&FFB_CONDITION_VTBL, || {
        [
            ffbs_qi as *const () as usize,
            ffbs_add_ref as *const () as usize,
            ffbs_release as *const () as usize,
            ffbs_get_iids as *const () as usize,
            ffbs_get_rcn as *const () as usize,
            ffbs_get_trust as *const () as usize,
            ffb_cond_get_kind as *const () as usize,
            crate::bridge_entry!(ffb_cond_set_params) as usize,
        ]
    })
}

fn create_ffb_effect(kind: FfbEffectKind, sub_kind: i32) -> *mut c_void {
    Box::into_raw(Box::new(FfbEffectObj {
        vtbl_effect: ffb_effect_vtbl(),
        vtbl_specific: kind.specific_vtbl(),
        refs: AtomicU32::new(1),
        kind,
        sub_kind,
        gain: Mutex::new(1.0),
        state: AtomicU32::new(0),
        params: Mutex::new(FfbParams::default()),
    })) as *mut c_void
}

#[repr(C)]
struct FfbFactoryObj {
    vtbl_activation: *const usize,
    vtbl_specific_factory: *const usize,
    refs: AtomicU32,
    kind: FfbEffectKind,
}

unsafe fn ffbf_from_specific(p: *mut c_void) -> *mut FfbFactoryObj {
    let off = std::mem::offset_of!(FfbFactoryObj, vtbl_specific_factory);
    (p as *mut u8).sub(off) as *mut FfbFactoryObj
}

unsafe extern "win64" fn ffbf_qi(
    this: *mut FfbFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let target = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        this as *mut c_void
    } else if (*this).kind.factory_iid() == Some(iid) {
        std::ptr::addr_of_mut!((*this).vtbl_specific_factory) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    ffbf_add_ref(this);
    std::ptr::write_unaligned(ppv, target);
    S_OK
}
unsafe extern "win64" fn ffbf_add_ref(this: *mut FfbFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ffbf_release(this: *mut FfbFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn ffbf_get_iids(
    this: *mut FfbFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let mut list = vec![IID_IActivationFactory];
    if let Some(fiid) = (*this).kind.factory_iid() {
        list.push(fiid);
    }
    let bytes = list.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(bytes) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn ffbf_get_rcn(this: *mut FfbFactoryObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring((*this).kind.class_name()) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn ffbf_get_trust(_this: *mut FfbFactoryObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn ffbf_activate(this: *mut FfbFactoryObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match (*this).kind {
        FfbEffectKind::Constant | FfbEffectKind::Ramp => {
            let obj = create_ffb_effect((*this).kind, 0);
            std::ptr::write_unaligned(out, obj);
            S_OK
        }
        // PeriodicForceEffect / ConditionForceEffect require CreateInstance(kind) on their typed factory.
        FfbEffectKind::Periodic | FfbEffectKind::Condition => E_NOTIMPL,
    }
}

// IPeriodicForceEffectFactory / IConditionForceEffectFactory thunks (slot 6: CreateInstance(kind, out))
unsafe extern "win64" fn ffbfs_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    ffbf_qi(ffbf_from_specific(p), r, o)
}
unsafe extern "win64" fn ffbfs_add_ref(p: *mut c_void) -> u32 {
    ffbf_add_ref(ffbf_from_specific(p))
}
unsafe extern "win64" fn ffbfs_release(p: *mut c_void) -> u32 {
    ffbf_release(ffbf_from_specific(p))
}
unsafe extern "win64" fn ffbfs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    ffbf_get_iids(ffbf_from_specific(p), c, i)
}
unsafe extern "win64" fn ffbfs_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    ffbf_get_rcn(ffbf_from_specific(p), o)
}
unsafe extern "win64" fn ffbfs_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    ffbf_get_trust(ffbf_from_specific(p), o)
}
unsafe extern "win64" fn ffbfs_create_instance(
    p: *mut c_void,
    sub_kind: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let fac = ffbf_from_specific(p);
    let valid = match (*fac).kind {
        FfbEffectKind::Periodic => (0..=4).contains(&sub_kind),
        FfbEffectKind::Condition => (0..=3).contains(&sub_kind),
        _ => false,
    };
    if !valid {
        return E_INVALIDARG;
    }
    let obj = create_ffb_effect((*fac).kind, sub_kind);
    std::ptr::write_unaligned(out, obj);
    S_OK
}

fn ffb_factory_vtbl() -> *const usize {
    register_vtable_once(&FFB_EFFECT_FACTORY_VTBL, || {
        [
            ffbf_qi as *const () as usize,
            ffbf_add_ref as *const () as usize,
            ffbf_release as *const () as usize,
            ffbf_get_iids as *const () as usize,
            ffbf_get_rcn as *const () as usize,
            ffbf_get_trust as *const () as usize,
            ffbf_activate as *const () as usize,
        ]
    })
}
fn ffb_spec_factory_vtbl() -> *const usize {
    register_vtable_once(&FFB_EFFECT_SPEC_FACTORY_VTBL, || {
        [
            ffbfs_qi as *const () as usize,
            ffbfs_add_ref as *const () as usize,
            ffbfs_release as *const () as usize,
            ffbfs_get_iids as *const () as usize,
            ffbfs_get_rcn as *const () as usize,
            ffbfs_get_trust as *const () as usize,
            ffbfs_create_instance as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Activation dispatch & DLL exports
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    match class_name {
        RC_GAMEPAD => {
            static FACTORY: OnceLock<GamepadFactoryObj> = OnceLock::new();
            let obj = FACTORY.get_or_init(|| GamepadFactoryObj {
                vtbl_factory: gp_factory_vtbl() as usize,
                vtbl_statics: gp_statics_vtbl() as usize,
                vtbl_statics2: gp_statics2_vtbl() as usize,
                vtbl_custom: gp_custom_vtbl() as usize,
                refs: AtomicU32::new(1),
            });
            Some(gpf_qi(std::ptr::from_ref(obj).cast_mut(), iid, out))
        }
        RC_RAW_GAME_CONTROLLER => {
            static FACTORY: OnceLock<RawFactoryObj> = OnceLock::new();
            let obj = FACTORY.get_or_init(|| RawFactoryObj {
                vtbl_factory: raw_factory_vtbl() as usize,
                vtbl_statics: raw_statics_vtbl() as usize,
                refs: AtomicU32::new(1),
            });
            Some(rawf_qi(std::ptr::from_ref(obj).cast_mut(), iid, out))
        }
        RC_RACING_WHEEL => {
            let obj = Box::into_raw(Box::new(WheelFactoryObj {
                vtbl_factory: wheel_factory_vtbl(),
                vtbl_statics: wheel_statics_vtbl(),
                vtbl_statics2: wheel_statics2_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = wf_qi(obj, iid, out);
            wf_release(obj);
            Some(hr)
        }
        RC_FACTORY_MANAGER => {
            let obj = Box::into_raw(Box::new(ManagerFactoryObj {
                vtbl_factory: mgr_factory_vtbl(),
                vtbl_statics: mgr_statics_vtbl(),
                vtbl_statics2: mgr_statics2_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = mgr_qi(obj, iid, out);
            mgr_release(obj);
            Some(hr)
        }
        RC_CONSTANT_FORCE | RC_RAMP_FORCE | RC_PERIODIC_FORCE | RC_CONDITION_FORCE => {
            let kind = match class_name {
                RC_CONSTANT_FORCE => FfbEffectKind::Constant,
                RC_RAMP_FORCE => FfbEffectKind::Ramp,
                RC_PERIODIC_FORCE => FfbEffectKind::Periodic,
                _ => FfbEffectKind::Condition,
            };
            let obj = Box::into_raw(Box::new(FfbFactoryObj {
                vtbl_activation: ffb_factory_vtbl(),
                vtbl_specific_factory: ffb_spec_factory_vtbl(),
                refs: AtomicU32::new(1),
                kind,
            }));
            let hr = ffbf_qi(obj, iid, out);
            ffbf_release(obj);
            Some(hr)
        }
        _ => None,
    }
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    try_get_activation_factory(&name, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot_raw;
    use crate::misc::combase::WindowsDeleteString;

    #[test]
    fn controller_static_events_keep_one_factory_identity_through_teardown() {
        unsafe {
            for (class, iid) in [
                (RC_GAMEPAD, IID_IGamepadStatics),
                (RC_RAW_GAME_CONTROLLER, IID_IRawGameControllerStatics),
            ] {
                let mut statics = std::ptr::null_mut();
                let mut other = std::ptr::null_mut();
                assert_eq!(try_get_activation_factory(class, &iid, &mut statics), Some(S_OK));
                assert_eq!(try_get_activation_factory(class, &iid, &mut other), Some(S_OK));
                assert_eq!(statics, other);
                let mut identity = std::ptr::null_mut();
                assert_eq!(com_call_qi(statics, &IID_IUnknown, &mut identity), S_OK);
                assert_eq!(com_call_release(identity), 3);
                assert_eq!(com_call_release(other), 2);
                assert_eq!(com_call_release(statics), 1);
                // Some clients release the statics interface again while
                // clearing a cached smart pointer on the message thread.
                assert_eq!(com_call_release(statics), 1);
                assert_eq!(try_get_activation_factory(class, &iid, &mut other), Some(S_OK));
                assert_eq!(other, statics);
                assert_eq!(com_call_release(other), 1);
            }
        }
    }

    #[test]
    fn gamepad_live_reading_vibration_and_raw_controller() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // Connect a live gamepad on XInput slot 2 (away from slot 0 virtual pad)
            xinput1_4::backend_connect(
                2,
                xinput1_4::DeviceInfo {
                    name: "Test Xbox Pad".into(),
                    wireless: true,
                    rumble: true,
                    battery: Some(0.9),
                },
            );
            xinput1_4::backend_update(
                2,
                xinput1_4::Gamepad {
                    buttons: xinput1_4::btn::A | xinput1_4::btn::DPAD_UP | xinput1_4::btn::START,
                    left_trigger: 255,
                    right_trigger: 128,
                    thumb_lx: 32767,
                    thumb_ly: -32768,
                    thumb_rx: 0,
                    thumb_ry: 16384,
                },
            );

            let cls = rust_to_hstring(RC_GAMEPAD).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            let _ = WindowsDeleteString(cls);

            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IGamepadStatics, &mut statics), S_OK);

            let mut view: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(statics, 10, &mut view as *mut *mut c_void as u64, 0, 0), S_OK);
            assert!(!view.is_null());

            let mut count: u32 = 0;
            assert_eq!(com_call_slot(view, 7, &mut count as *mut u32 as u64, 0, 0), S_OK);
            assert!(count >= 1);

            let mut gp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(view, 6, (count - 1) as u64, &mut gp as *mut *mut c_void as u64, 0),
                S_OK
            );
            assert!(!gp.is_null());

            // Read live GamepadReading
            let mut reading = GamepadReading::default();
            assert_eq!(
                com_call_slot(gp, 8, &mut reading as *mut GamepadReading as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                reading.buttons,
                gamepad_buttons::A | gamepad_buttons::DPAD_UP | gamepad_buttons::MENU
            );
            assert!((reading.left_trigger - 1.0).abs() < 1e-6);
            assert!((reading.left_thumbstick_x - 1.0).abs() < 1e-6);
            assert!((reading.left_thumbstick_y + 1.0).abs() < 1e-6);

            // Put and get vibration (32-byte struct passed by hidden pointer on Win64)
            let vib = GamepadVibration {
                left_motor: 0.5,
                right_motor: 0.75,
                left_trigger: 0.25,
                right_trigger: 0.0,
            };
            assert_eq!(
                com_call_slot(gp, 7, &vib as *const GamepadVibration as u64, 0, 0),
                S_OK
            );
            let mut vib_out = GamepadVibration::default();
            assert_eq!(
                com_call_slot(gp, 6, &mut vib_out as *mut GamepadVibration as u64, 0, 0),
                S_OK
            );
            assert_eq!(vib_out, vib);

            // IGamepadStatics2::FromGameController round-trip
            let mut gc: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(gp, &IID_IGameController, &mut gc), S_OK);
            let mut statics2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IGamepadStatics2, &mut statics2), S_OK);
            let mut gp_from_gc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(statics2, 6, gc as u64, &mut gp_from_gc as *mut *mut c_void as u64, 0),
                S_OK
            );
            assert_eq!(gp_from_gc, gp);

            // IRawGameController live reading
            let raw_cls = rust_to_hstring(RC_RAW_GAME_CONTROLLER).unwrap();
            let mut raw_f: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(raw_cls, &mut raw_f), S_OK);
            let _ = WindowsDeleteString(raw_cls);
            let mut raw_s: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(raw_f, &IID_IRawGameControllerStatics, &mut raw_s), S_OK);
            let mut raw_view: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(raw_s, 10, &mut raw_view as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            let mut raw_cnt: u32 = 0;
            assert_eq!(com_call_slot(raw_view, 7, &mut raw_cnt as *mut u32 as u64, 0, 0), S_OK);
            assert!(raw_cnt >= 1);
            let mut raw_ctrl: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    raw_view,
                    6,
                    (raw_cnt - 1) as u64,
                    &mut raw_ctrl as *mut *mut c_void as u64,
                    0
                ),
                S_OK
            );
            let mut btns = [0u8; 10];
            let mut sws = [0i32; 1];
            let mut axs = [0f64; 6];
            let mut ts = 0u64;
            let raw_hr = com_call_slot_raw(
                raw_ctrl,
                13,
                &[
                    10,
                    btns.as_mut_ptr() as u64,
                    1,
                    sws.as_mut_ptr() as u64,
                    6,
                    axs.as_mut_ptr() as u64,
                    &mut ts as *mut u64 as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(raw_hr, S_OK);
            assert_eq!(btns[0], 1); // A
            assert_eq!(btns[7], 1); // Start/Menu
            assert_eq!(sws[0], 1); // DPadUp

            // IHeadset sanity
            let hs = create_headset("cap0".into(), "ren0".into());
            let mut cap_h: usize = 0;
            assert_eq!(com_call_slot(hs, 6, &mut cap_h as *mut usize as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(cap_h), "cap0");
            let _ = WindowsDeleteString(cap_h);
            com_call_release(hs);

            com_call_release(raw_ctrl);
            com_call_release(raw_view);
            com_call_release(raw_s);
            com_call_release(raw_f);
            com_call_release(gp_from_gc);
            com_call_release(statics2);
            com_call_release(gc);
            com_call_release(gp);
            com_call_release(view);
            com_call_release(statics);
            com_call_release(factory);

            xinput1_4::backend_disconnect(2);
        }
    }

    #[test]
    fn ffb_effects_have_distinct_specific_vtables_and_factories() {
        unsafe {
            // 1. ConstantForceEffect: ActivateInstance -> IForceFeedbackEffect, QI -> distinct IConstantForceEffect
            let cls = rust_to_hstring(RC_CONSTANT_FORCE).unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            let _ = WindowsDeleteString(cls);

            let mut eff: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(fac, 6, &mut eff as *mut _ as u64, 0, 0), S_OK);
            assert!(!eff.is_null());

            let mut spec: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(eff, &IID_IConstantForceEffect, &mut spec), S_OK);
            assert_ne!(spec, eff, "IConstantForceEffect must not alias IForceFeedbackEffect");

            // Wrong specific interface must fail with E_NOINTERFACE
            let mut wrong: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(eff, &IID_IRampForceEffect, &mut wrong), E_NOINTERFACE);
            assert!(wrong.is_null());

            // COM identity: QI(IUnknown) from specific returns same canonical pointer as eff
            let mut unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(spec, &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(unk, eff);
            com_call_release(unk);

            // Slot 6 on IConstantForceEffect is SetParameters(Vector3*, TimeSpan), NOT get_Gain(*mut f64)
            let dir = Vector3 { x: 0.5, y: 0.0, z: 0.0 };
            assert_eq!(
                com_call_slot(spec, 6, &dir as *const Vector3 as u64, 1_000_000, 0),
                S_OK
            );
            // Slot 7 is bridge_entry!(ffb_const_set_params_env)
            let vtbl = *(spec as *const *const usize);
            assert_eq!(*vtbl.add(7), crate::bridge_entry!(ffb_const_set_params_env) as usize);
            assert_eq!(
                ffb_const_set_params_env(spec, &dir, 0.2, 0.8, 0.1, 0, 10, 20, 30, 1),
                S_OK
            );

            // IForceFeedbackEffect::get_Gain (slot 6 on eff) still works cleanly
            let mut gain = 0.0f64;
            assert_eq!(com_call_slot(eff, 6, &mut gain as *mut f64 as u64, 0, 0), S_OK);
            assert!((gain - 1.0).abs() < 1e-9);
            assert_eq!(ffb_put_gain(eff as *mut FfbEffectObj, 0.5), S_OK);
            assert_eq!(com_call_slot(eff, 6, &mut gain as *mut f64 as u64, 0, 0), S_OK);
            assert!((gain - 0.5).abs() < 1e-9);

            com_call_release(spec);
            com_call_release(eff);
            com_call_release(fac);

            // 2. RampForceEffect
            let cls = rust_to_hstring(RC_RAMP_FORCE).unwrap();
            let mut rfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut rfac), S_OK);
            let _ = WindowsDeleteString(cls);
            let mut reff: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(rfac, 6, &mut reff as *mut _ as u64, 0, 0), S_OK);
            let mut rspec: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(reff, &IID_IRampForceEffect, &mut rspec), S_OK);
            assert_ne!(rspec, reff);
            let start_v = Vector3 { x: 0.1, y: 0.0, z: 0.0 };
            let end_v = Vector3 { x: 1.0, y: 0.0, z: 0.0 };
            assert_eq!(
                com_call_slot(
                    rspec,
                    6,
                    &start_v as *const Vector3 as u64,
                    &end_v as *const Vector3 as u64,
                    500_000,
                ),
                S_OK
            );
            assert_eq!(
                ffb_ramp_set_params_env(rspec, &start_v, &end_v, 0.2, 0.7, 0.1, 0, 10, 20, 30, 2),
                S_OK
            );
            com_call_release(rspec);
            com_call_release(reff);
            com_call_release(rfac);

            // 3. PeriodicForceEffect: created via IPeriodicForceEffectFactory::CreateInstance(SineWave=1)
            let cls = rust_to_hstring(RC_PERIODIC_FORCE).unwrap();
            let mut pfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut pfac), S_OK);
            let _ = WindowsDeleteString(cls);
            let mut p_typed: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(pfac, &IID_IPeriodicForceEffectFactory, &mut p_typed), S_OK);
            let mut peff: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(p_typed, 6, 1, &mut peff as *mut _ as u64, 0), S_OK);
            let mut pspec: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(peff, &IID_IPeriodicForceEffect, &mut pspec), S_OK);
            assert_ne!(pspec, peff);
            let mut pkind = -1i32;
            assert_eq!(com_call_slot(pspec, 6, &mut pkind as *mut i32 as u64, 0, 0), S_OK);
            assert_eq!(pkind, 1); // SineWave
            assert_eq!(ffb_periodic_set_params(pspec, &dir, 10.0, 0.0, 0.0, 500_000), S_OK);
            assert_eq!(
                ffb_periodic_set_params_env(
                    pspec, &dir, 10.0, 0.0, 0.0, 0.2, 0.8, 0.1, 0, 10, 20, 30, 1
                ),
                S_OK
            );
            com_call_release(pspec);
            com_call_release(peff);
            com_call_release(p_typed);
            com_call_release(pfac);

            // 4. ConditionForceEffect: created via IConditionForceEffectFactory::CreateInstance(Inertia=2)
            let cls = rust_to_hstring(RC_CONDITION_FORCE).unwrap();
            let mut cfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut cfac), S_OK);
            let _ = WindowsDeleteString(cls);
            let mut c_typed: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(cfac, &IID_IConditionForceEffectFactory, &mut c_typed), S_OK);
            let mut ceff: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(c_typed, 6, 2, &mut ceff as *mut _ as u64, 0), S_OK);
            let mut cspec: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ceff, &IID_IConditionForceEffect, &mut cspec), S_OK);
            assert_ne!(cspec, ceff);
            let mut ckind = -1i32;
            assert_eq!(com_call_slot(cspec, 6, &mut ckind as *mut i32 as u64, 0, 0), S_OK);
            assert_eq!(ckind, 2); // Inertia
            assert_eq!(ffb_cond_set_params(cspec, &dir, 0.5, 0.5, 1.0, 1.0, 0.05, 0.0), S_OK);
            com_call_release(cspec);
            com_call_release(ceff);
            com_call_release(c_typed);
            com_call_release(cfac);
        }
    }

    #[test]
    fn ffb_and_haptics_collection_piids_match_rfc4122() {
        unsafe {
            let gp = create_gamepad_obj(0) as *mut c_void;
            let mut raw: *mut c_void = std::ptr::null_mut();
            let mut raw2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(gp, &IID_IRawGameController, &mut raw), S_OK);
            assert_eq!(com_call_qi(gp, &IID_IRawGameController2, &mut raw2), S_OK);

            // ForceFeedbackMotors collection PIIDs
            let mut ffb_view: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(raw, 8, &mut ffb_view as *mut _ as u64, 0, 0), S_OK);
            let mut qv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(ffb_view, &guid("5bfc5070-101d-5fbb-8d5f-ce5c23becdd9"), &mut qv),
                S_OK
            );
            let mut qit: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(ffb_view, &guid("c14440d1-fea0-5147-aed8-9b85239da882"), &mut qit),
                S_OK
            );
            let mut iter: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(qit, 6, &mut iter as *mut _ as u64, 0, 0), S_OK);
            let mut qiter: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(iter, &guid("64cf69e0-5464-5b72-bd4b-82f7c3d0386d"), &mut qiter),
                S_OK
            );
            com_call_release(qiter);
            com_call_release(iter);
            com_call_release(qit);
            com_call_release(qv);
            com_call_release(ffb_view);

            // SimpleHapticsControllers collection PIIDs
            let mut hap_view: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(raw2, 6, &mut hap_view as *mut _ as u64, 0, 0), S_OK);
            let mut hv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(hap_view, &guid("5390f01e-c701-5382-97cc-94eaac4b6cbf"), &mut hv),
                S_OK
            );
            let mut hit: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(hap_view, &guid("b50da692-4a2b-5c8a-8e14-0439c0b1dba4"), &mut hit),
                S_OK
            );
            let mut hiter: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(hit, 6, &mut hiter as *mut _ as u64, 0, 0), S_OK);
            let mut hqiter: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(hiter, &guid("3c501ba4-eda4-5238-bdb7-d10ba350cd83"), &mut hqiter),
                S_OK
            );
            com_call_release(hqiter);
            com_call_release(hiter);
            com_call_release(hit);
            com_call_release(hv);
            com_call_release(hap_view);

            com_call_release(raw2);
            com_call_release(raw);
            com_call_release(gp);
        }
    }

    #[test]
    fn event_list_drops_handlers_and_is_safe_under_concurrent_notify_remove() {
        struct MockHandler {
            invokes: Arc<AtomicU32>,
            drops: Arc<AtomicU32>,
        }
        impl Drop for MockHandler {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        static MOCK_EVT_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        unsafe extern "win64" fn mock_qi(
            this: *mut ComObj<MockHandler>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, riid, ppv, &[IID_IAgileObject])
        }
        unsafe extern "win64" fn mock_invoke(
            this: *mut ComObj<MockHandler>,
            _sender: *mut c_void,
            _args: *mut c_void,
        ) -> HRESULT {
            ComObj::inner(this).invokes.fetch_add(1, Ordering::SeqCst);
            S_OK
        }
        let vtbl = register_vtable_once(&MOCK_EVT_VTBL, || {
            [
                mock_qi as *const () as usize,
                com_add_ref::<MockHandler> as *const () as usize,
                com_release::<MockHandler> as *const () as usize,
                mock_invoke as *const () as usize,
            ]
        });

        unsafe {
            // 1. Verify GamepadObj Drop releases all EventList handlers (no leak)
            let drops = Arc::new(AtomicU32::new(0));
            let invokes = Arc::new(AtomicU32::new(0));
            let h1 = ComObj::new(
                vtbl,
                MockHandler { invokes: Arc::clone(&invokes), drops: Arc::clone(&drops) },
            ) as *mut c_void;
            let h2 = ComObj::new(
                vtbl,
                MockHandler { invokes: Arc::clone(&invokes), drops: Arc::clone(&drops) },
            ) as *mut c_void;

            let gp = create_gamepad_obj(0) as *mut c_void;
            let mut gc: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(gp, &IID_IGameController, &mut gc), S_OK);
            let mut tok1: i64 = 0;
            let mut tok2: i64 = 0;
            assert_eq!(
                com_call_slot(gc, 6, h1 as u64, &mut tok1 as *mut i64 as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(gc, 10, h2 as u64, &mut tok2 as *mut i64 as u64, 0),
                S_OK
            );
            // Release caller's own refs — GamepadObj's EventLists now hold the sole refs.
            com_call_release(h1);
            com_call_release(h2);
            assert_eq!(drops.load(Ordering::SeqCst), 0);

            com_call_release(gc);
            com_call_release(gp);
            assert_eq!(
                drops.load(Ordering::SeqCst),
                2,
                "GamepadObj drop must release all EventList handlers"
            );

            // 2. Concurrent notify + remove stress test (zero UAF, zero leaks)
            let list = Arc::new(EventList::new());
            let stress_drops = Arc::new(AtomicU32::new(0));
            let stress_invokes = Arc::new(AtomicU32::new(0));
            let mut tokens = Vec::new();
            const COUNT: u32 = 64;
            for _ in 0..COUNT {
                let h = ComObj::new(
                    vtbl,
                    MockHandler {
                        invokes: Arc::clone(&stress_invokes),
                        drops: Arc::clone(&stress_drops),
                    },
                ) as *mut c_void;
                let mut tok = 0i64;
                assert_eq!(list.add(h, &mut tok), S_OK);
                com_call_release(h);
                tokens.push(tok);
            }

            let list_n = Arc::clone(&list);
            let notifier = std::thread::spawn(move || {
                for _ in 0..40 {
                    list_n.notify(std::ptr::null_mut());
                }
            });
            let list_r = Arc::clone(&list);
            let remover = std::thread::spawn(move || {
                for tok in tokens {
                    assert_eq!(list_r.remove(tok), S_OK);
                }
            });
            notifier.join().unwrap();
            remover.join().unwrap();
            drop(list);
            assert_eq!(stress_drops.load(Ordering::SeqCst), COUNT);
        }
    }

    #[test]
    fn exports_present_in_windows_gaming_input_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_gaming_input.dll")
            .expect("windows_gaming_input.dll missing");
        for sym in ["DllCanUnloadNow", "DllGetActivationFactory", "DllGetClassObject"] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
