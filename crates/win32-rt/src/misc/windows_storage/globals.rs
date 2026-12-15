//! Process-wide Shell storage shared with guest DLLs. In windows.storage.dll
//! x64 (SHA-256 51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e)
//! these are zero-argument functions returning addresses, not PE data exports.
//! The comments give the referenced data RVAs. Keep guest-writable pointer
//! slots separate from the runtime's private ownership and window tables.

use crate::sync::{CriticalSection, InitializeCriticalSection};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::LazyLock;

macro_rules! cell {
    ($fn:ident, $name:ident, $ty:ty, $atomic:ty, $init:expr) => {
        static $name: $atomic = <$atomic>::new($init);
        pub unsafe extern "win64" fn $fn() -> *mut $ty {
            $name.as_ptr()
        }
    };
}

// 7a8278..7a8294: DWORD TLS indices, link preference, display depth,
// initializing thread and maximum icon count, in image initializer order.
pub unsafe extern "win64" fn Global_WindowsStorage_tlsThreadFlags() -> *mut u32 {
    super::storage_path::THREAD_FLAGS_TLS.as_ptr()
}
cell!(
    Global_WindowsStorage_tlsIconCache,
    ICON_TLS,
    u32,
    AtomicU32,
    u32::MAX
);
cell!(
    Global_WindowsStorage_dwThreadBindCtx,
    BIND_TLS,
    u32,
    AtomicU32,
    u32::MAX
);
cell!(
    Global_WindowsStorage_tlsChangeClientProxy,
    CHANGE_TLS,
    u32,
    AtomicU32,
    u32::MAX
);
cell!(
    Global_WindowsStorage_iUseLinkPrefix,
    LINK_PREFIX,
    u32,
    AtomicU32,
    u32::MAX
);
cell!(
    Global_WindowsStorage_iLastSystemColorDepth,
    DEPTH,
    u32,
    AtomicU32,
    32
);
cell!(
    Global_WindowsStorage_dwThreadInitializing,
    INIT_TID,
    u32,
    AtomicU32,
    u32::MAX
);
cell!(
    Global_WindowsStorage_MaxIcons,
    MAX_ICONS,
    u32,
    AtomicU32,
    500
);

// 7ab1b0..7ab1f4. File-class cache pointers are guest-owned, not Rust maps.
cell!(
    Global_WindowsStorage_nImageManagerVersion,
    IMAGE_VERSION,
    u32,
    AtomicU32,
    0
);
cell!(
    Global_WindowsStorage_Untyped_pFileClassCacheTable,
    CLASS_TABLE,
    usize,
    AtomicUsize,
    0
);
cell!(
    Global_WindowsStorage_lProcessClassCount,
    CLASS_COUNT,
    u32,
    AtomicU32,
    0
);
cell!(
    Global_WindowsStorage_Untyped_FileClassSRWLock,
    CLASS_LOCK,
    usize,
    AtomicUsize,
    0
);
cell!(
    Global_WindowsStorage_Untyped_pFileHanderMap,
    HANDLER_MAP,
    usize,
    AtomicUsize,
    0
);
cell!(Global_WindowsStorage_ulNextID, CHANGE_ID, u32, AtomicU32, 0);
cell!(
    Global_WindowsStorage_esServerMode,
    SERVER_MODE,
    u32,
    AtomicU32,
    0
);
pub(super) fn explorer_server_mode() -> bool {
    SERVER_MODE.load(Ordering::Acquire) == 3
}
cell!(
    Global_WindowsStorage_iLastSysIcon,
    LAST_SYS_ICON,
    u32,
    AtomicU32,
    0
);
cell!(
    Global_WindowsStorage_hwndSCN,
    NOTIFY_HWND,
    usize,
    AtomicUsize,
    0
);
cell!(
    Global_WindowsStorage_fNeedsInitBroadcast,
    NEEDS_BROADCAST,
    u32,
    AtomicU32,
    0
);
cell!(
    Global_WindowsStorage_fEndInitialized,
    INITIALIZED,
    u32,
    AtomicU32,
    0
);

// 7ab200: SHGetImageList copies six pointers at d95b6. The guest
// implements five SHIL sizes. Leave the private sixth entry null.
#[repr(align(16))]
struct ImageLists([AtomicUsize; 6]);
static LISTS: ImageLists = ImageLists([const { AtomicUsize::new(0) }; 6]);
pub unsafe extern "win64" fn Global_WindowsStorage_Untyped_rgshil() -> *mut usize {
    LISTS.0.as_ptr().cast_mut().cast()
}
cell!(
    Global_WindowsStorage_fIconCacheHasBeenSuccessfullyCreated,
    CREATED,
    u32,
    AtomicU32,
    0
);
cell!(
    Global_WindowsStorage_fIconCacheIsValid,
    VALID,
    u32,
    AtomicU32,
    0
);

// 7ab270: cleared as 0x2d4 bytes at d99a9, ending at ccIcon (7ab544).
static NOT_REDIRECTED: [AtomicU32; 181] = [const { AtomicU32::new(0) }; 181];
pub unsafe extern "win64" fn Global_WindowsStorage_afNotRedirected() -> *mut u32 {
    NOT_REDIRECTED.as_ptr().cast_mut().cast()
}
cell!(Global_WindowsStorage_ccIcon, ICON_FLAGS, u32, AtomicU32, 0);
cell!(Global_WindowsStorage_lrFlags, LOAD_FLAGS, u32, AtomicU32, 0);

// 7a9b70 and 7a9b98 are separate x64 RTL_CRITICAL_SECTIONs. Allocate
// at their final addresses before registering with the guest lock API.
fn critical_section() -> usize {
    let cs = Box::into_raw(Box::<CriticalSection>::new_uninit()).cast::<CriticalSection>();
    unsafe { InitializeCriticalSection(cs) };
    cs as usize
}
pub unsafe extern "win64" fn Global_WindowsStorage_csSCN() -> *mut CriticalSection {
    static CS: LazyLock<usize> = LazyLock::new(critical_section);
    *CS as *mut CriticalSection
}
pub unsafe extern "win64" fn Global_WindowsStorage_csIconCache() -> *mut CriticalSection {
    static CS: LazyLock<usize> = LazyLock::new(critical_section);
    *CS as *mut CriticalSection
}

pub(crate) fn next_change_id() -> u32 {
    // SHChangeNotifyRegister at 135213 uses the incremented value.
    CHANGE_ID.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
}

pub(crate) fn publish_notify_window(hwnd: usize) {
    NOTIFY_HWND.store(hwnd, Ordering::Release);
}

pub(crate) fn publish_images(handles: &[usize; 5], count: usize) {
    INIT_TID.store(crate::teb::thread_id(), Ordering::Release);
    VALID.store(0, Ordering::Release);
    INITIALIZED.store(0, Ordering::Release);
    for (cell, &handle) in LISTS.0.iter().zip(handles) {
        cell.store(handle, Ordering::Release);
    }
    for flag in &NOT_REDIRECTED {
        flag.store(0, Ordering::Relaxed);
    }
    DEPTH.store(32, Ordering::Relaxed);
    ICON_FLAGS.store(0x21, Ordering::Relaxed); // ILC_COLOR32 | ILC_MASK
    LAST_SYS_ICON.store(count.saturating_sub(1) as u32, Ordering::Relaxed);
    IMAGE_VERSION.fetch_add(1, Ordering::Release);
    CREATED.store(1, Ordering::Release);
    INITIALIZED.store(1, Ordering::Release);
    INIT_TID.store(u32::MAX, Ordering::Release);
    VALID.store(1, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guest_locks_are_recursive_and_process_local() {
        unsafe {
            let cs = Global_WindowsStorage_csSCN();
            assert_ne!(cs, Global_WindowsStorage_csIconCache());
            assert_eq!(crate::sync::TryEnterCriticalSection(cs), 1);
            let other = std::thread::spawn(|| {
                let same = Global_WindowsStorage_csSCN();
                (same as usize, crate::sync::TryEnterCriticalSection(same))
            })
            .join()
            .unwrap();
            crate::sync::LeaveCriticalSection(cs);
            assert_eq!(other, (cs as usize, 0));
        }
    }
}
