//! Verified retail x64 `propsys.dll` ordinal `#417`
//! (`PSCreateItemStoresFromDelegate`, RVA `0x2d4f0`), direct provider branch.
//!
//! # Primary binary evidence (static read-only PE inspection)
//! - Retail x64 `propsys.dll` (`7.0.26100.712`, SHA-256
//!   `082a5485522a4cfa9189edd7683b27b7325810242c04673c74c1dcbc90609c29`,
//!   `ImageBase 0x180000000`, ordinal-only `#417` at RVA `0x2d4f0`, `#400` at
//!   RVA `0x2e6a0`):
//!   - Win64 ABI (8 arguments):
//!     `HRESULT PSCreateItemStoresFromDelegate(IUnknown *punkDelegate, DWORD gpsFlags, DWORD dwFlags, IShellFolder *psfDesktop, IShellFolder2 *psfParent, PCUITEMID_CHILD pidlChild, REFIID riid, void **ppv)`.
//!   - At `0x18002d564`–`0x18002d57f`: zeroes `*ppv`, then tests
//!     `(gpsFlags & 0x1507) != 0 && (gpsFlags & 0x4000_0000) == 0`
//!     (`test r13d, 0x1507; setne r9b; bt r13d, 0x1e; setae al; test al, r9b; jne 0x18002de00`).
//!   - Direct provider branch (`0x18002de00`–`0x18002de16`, `0x18002e0e4`):
//!     - If `punkDelegate == NULL`, returns `E_UNEXPECTED` (`0x8000FFFF`) without
//!       reading `riid` or touching `dwFlags`, `psfDesktop`, `psfParent`, or `pidlChild`.
//!     - Otherwise calls `#400` `PSCreatePropertyProvider(punkDelegate, riid, ppv)`
//!       (`0x18002e6a0`), which initializes `CPropertyProvider` via
//!       `IInitializeWithDelegate::Initialize(punkDelegate)`
//!       (`punkDelegate->QueryInterface(IID_IPropertyStore, &m_pStore)` at `0x180054190`)
//!       and queries `riid` against QITAB `0x1800a7900` plus aggregated FTM `IMarshal`
//!       (`0x18004e532`).
//! - Retail x64 `windows.storage.dll` (SHA-256
//!   `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`, caller
//!   at RVA `0x12dad1`):
//!   - Mirrors the exact `(gpsFlags & 0x1507) && !(gpsFlags & 0x4000_0000)` test at
//!     RVA `0x12da40` (skipping `psfParent` acquisition in the direct branch), passes
//!     all 8 Win64 arguments in exact order, and checks `E_UNEXPECTED` (`0x8000FFFF`)
//!     at RVA `0x12db0d`.
//! - Wine 12 `third_party/wine-12/dlls/propsys/propsys.spec`: `417 stub @`.
//!
//! # Intentionally withheld fallback paths
//! - When `(gpsFlags & 0x1507) == 0 || (gpsFlags & 0x4000_0000) != 0`, retail
//!   `propsys.dll` constructs `CItemFallbackPropertyStore` (calculated properties)
//!   and/or `CPropertyStoreOverFolder` (`IShellFolder2::GetDetailsEx` /
//!   `GetDetailsOf` / PIDL cloning) composed through `CAggregatePropertyProvider`
//!   or `PSCreateMultiplexPropertyStore`. Those fallback paths remain withheld and
//!   return `E_NOTIMPL` with `*ppv = NULL`.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::mem::size_of;

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;

/// `GPS_HANDLERPROPERTIESONLY (0x1) | GPS_READWRITE (0x2) | GPS_TEMPORARY (0x4) |
/// GPS_PREFERQUERYPROPERTIES (0x100) | GPS_EXTRINSICPROPERTIESONLY (0x400) |
/// GPS_VOLATILEPROPERTIESONLY (0x1000)` (`propsys.dll` `0x18002d566`).
const DIRECT_PROVIDER_MASK: DWORD = 0x0000_1507;

/// Internal exclusion bit checked via `bt r13d, 0x1e` (`propsys.dll` `0x18002d574`).
const DIRECT_PROVIDER_EXCLUDE: DWORD = 0x4000_0000;

#[inline]
fn is_direct_provider_branch(gps_flags: DWORD) -> bool {
    (gps_flags & DIRECT_PROVIDER_MASK) != 0 && (gps_flags & DIRECT_PROVIDER_EXCLUDE) == 0
}

/// `#417`: `HRESULT PSCreateItemStoresFromDelegate(
///     IUnknown *punkDelegate,
///     DWORD gpsFlags,
///     DWORD dwFlags,
///     IShellFolder *psfDesktop,
///     IShellFolder2 *psfParent,
///     PCUITEMID_CHILD pidlChild,
///     REFIID riid,
///     void **ppv)`
pub(super) unsafe extern "win64" fn PropsysOrdinal417(
    punk_delegate: *mut c_void,
    gps_flags: DWORD,
    _dw_flags: DWORD,
    _psf_desktop: *mut c_void,
    _psf_parent: *mut c_void,
    _pidl_child: *const c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !props163::writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);

    if !is_direct_provider_branch(gps_flags) {
        return E_NOTIMPL;
    }
    if punk_delegate.is_null() {
        return E_UNEXPECTED;
    }

    // #400 snapshots the IID and revalidates ppv after the delegate's QI.
    props163::PropsysOrdinal400(punk_delegate, riid, ppv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot, ComPtr, IID_IMarshal};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use super::props163::safe_release_raw;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::AtomicI32;

    const PAGE_STRIDE: usize = 0x4000;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

    const IID_IPROPERTY_PROVIDER: Guid = guid("44140b42-9155-4d7a-b952-55779d778b7b");
    const IID_IPROPERTY_STORE_INIT: Guid = guid("f06a4b42-ca85-47fd-a35c-cc3c458938db");
    const IID_IOBJECT_PROVIDER: Guid = guid("a6087428-3be3-4d73-b308-7c04a540bf1a");
    const IID_IPROPERTY_STORE_WITH_DIAGNOSTIC: Guid =
        guid("cd0188d2-aec9-4c3b-8b58-b79ce800d0b6");
    const IID_IOBJECT_WITH_CLASS_IDENTITY: Guid = guid("37941ab6-dadc-47a5-8f42-3f9ee5966224");
    const IID_IINITIALIZE_WITH_DELEGATE: Guid = guid("465a756d-45ad-4305-85fd-d3321650f3b7");
    const IID_ISET_FILE_CHANGE_SOURCE_INFO: Guid = guid("82ded34b-5e4c-48c8-8f58-c58064db7f41");
    const IID_BOGUS: Guid = guid("99887766-5544-3322-1100-aabbccddeeff");

    struct GuardPair {
        base: *mut u8,
    }

    impl GuardPair {
        unsafe fn new() -> Self {
            let base = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!base.is_null());
            let mut old = 0u32;
            assert_ne!(
                VirtualProtect(base.add(PAGE_STRIDE).cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                0
            );
            Self { base }
        }

        unsafe fn rw(&self) -> *mut u8 {
            self.base
        }

        unsafe fn guard(&self) -> *mut u8 {
            self.base.add(PAGE_STRIDE)
        }
    }

    impl Drop for GuardPair {
        fn drop(&mut self) {
            unsafe {
                let _ = VirtualFree(self.base.cast(), 0, MEM_RELEASE);
            }
        }
    }

    unsafe fn make_mem_store() -> ComPtr {
        let mut raw = null_mut();
        let iid = IID_IPropertyStore.to_bytes();
        assert_eq!(PSCreateMemoryPropertyStore(iid.as_ptr(), &mut raw), S_OK);
        ComPtr::from_raw(raw).expect("mem store")
    }

    unsafe fn read_cotask_wide_and_free(ptr: *mut u16) -> String {
        assert!(!ptr.is_null());
        let mut units = Vec::new();
        for i in 0..256 {
            let ch = ptr.add(i).read_unaligned();
            if ch == 0 {
                break;
            }
            units.push(ch);
        }
        CoTaskMemFree(ptr.cast());
        String::from_utf16_lossy(&units)
    }

    #[repr(C)]
    struct TrackingDelegate {
        vtbl: *const usize,
        refs: AtomicI32,
        qi_calls: AtomicU32,
        fail_qi_hr: HRESULT,
        return_null_store: bool,
        return_bad_vtbl: bool,
        protect_addr: usize,
        protect_prot: u32,
        reenter_depth: AtomicU32,
        reenter_last_hr: AtomicI32,
        value: u64,
    }

    static TRACKING_DELEGATE_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

    unsafe extern "win64" fn td_qi(
        this: *mut TrackingDelegate,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        (*this).qi_calls.fetch_add(1, Ordering::AcqRel);

        if (*this).protect_addr != 0 {
            let mut old = 0u32;
            let ok = VirtualProtect(
                (*this).protect_addr as *mut c_void,
                PAGE_STRIDE,
                (*this).protect_prot,
                &mut old,
            );
            assert_ne!(ok, 0);
        }

        if (*this).reenter_depth.load(Ordering::Acquire) > 0 {
            let iid_pp = IID_IPROPERTY_PROVIDER.to_bytes();
            let mut nested = null_mut();
            let nhr = PropsysOrdinal417(
                this.cast(),
                0x0001,
                0,
                null_mut(),
                null_mut(),
                null(),
                iid_pp.as_ptr(),
                &mut nested,
            );
            (*this).reenter_last_hr.store(nhr, Ordering::Release);
            if !nested.is_null() {
                safe_release_raw(nested);
            }
            return nhr;
        }

        if (*this).fail_qi_hr < 0 {
            return (*this).fail_qi_hr;
        }

        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IPropertyStore {
            if (*this).return_null_store {
                return S_OK;
            }
            if (*this).return_bad_vtbl {
                ppv.write_unaligned(0x1234usize as *mut c_void);
                return S_OK;
            }
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn td_add_ref(this: *mut TrackingDelegate) -> u32 {
        ((*this).refs.fetch_add(1, Ordering::AcqRel) + 1) as u32
    }

    unsafe extern "win64" fn td_release(this: *mut TrackingDelegate) -> u32 {
        ((*this).refs.fetch_sub(1, Ordering::AcqRel) - 1) as u32
    }

    unsafe extern "win64" fn td_get_count(_this: *mut TrackingDelegate, pc: *mut u32) -> HRESULT {
        if pc.is_null() {
            return E_POINTER;
        }
        pc.write_unaligned(1);
        S_OK
    }

    unsafe extern "win64" fn td_get_at(
        _this: *mut TrackingDelegate,
        index: u32,
        pkey: *mut u8,
    ) -> HRESULT {
        if index != 0 {
            return E_INVALIDARG;
        }
        let pk = PropertyKey {
            fmtid: FMTID_STORAGE,
            pid: 12,
        };
        pkey.cast::<PropertyKey>().write_unaligned(pk);
        S_OK
    }

    unsafe extern "win64" fn td_get_value(
        this: *mut TrackingDelegate,
        _pk: *const u8,
        pv: *mut u8,
    ) -> HRESULT {
        InitPropVariantFromUInt64((*this).value, pv)
    }

    unsafe extern "win64" fn td_set_value(
        this: *mut TrackingDelegate,
        _pk: *const u8,
        pv: *const u8,
    ) -> HRESULT {
        if pv_vt(pv) != VT_UI8 {
            return E_INVALIDARG;
        }
        (*this).value = pv.add(8).cast::<u64>().read_unaligned();
        S_OK
    }

    unsafe extern "win64" fn td_commit(_this: *mut TrackingDelegate) -> HRESULT {
        S_OK
    }

    fn tracking_delegate_vtbl() -> *const usize {
        register_vtable_once(&TRACKING_DELEGATE_VTBL, || {
            [
                td_qi as *const () as usize,
                td_add_ref as *const () as usize,
                td_release as *const () as usize,
                td_get_count as *const () as usize,
                td_get_at as *const () as usize,
                td_get_value as *const () as usize,
                td_set_value as *const () as usize,
                td_commit as *const () as usize,
            ]
        })
    }

    fn make_tracking_delegate(value: u64) -> Box<TrackingDelegate> {
        Box::new(TrackingDelegate {
            vtbl: tracking_delegate_vtbl(),
            refs: AtomicI32::new(1),
            qi_calls: AtomicU32::new(0),
            fail_qi_hr: S_OK,
            return_null_store: false,
            return_bad_vtbl: false,
            protect_addr: 0,
            protect_prot: PAGE_READONLY,
            reenter_depth: AtomicU32::new(0),
            reenter_last_hr: AtomicI32::new(S_OK),
            value,
        })
    }

    #[test]
    fn direct_branch_flags_iids_vtables_and_refcounts() {
        unsafe {
            let pair = GuardPair::new();
            let guard_ptr = pair.guard().cast::<c_void>();
            let mut del = make_tracking_delegate(4242);
            let del_ptr = (&raw mut *del).cast::<c_void>();
            let iid_pp = IID_IPROPERTY_PROVIDER.to_bytes();

            // Every single bit in 0x1507 plus valid combinations with non-0x40000000 bits
            // must enter the direct provider branch and ignore dwFlags/psfDesktop/psfParent/pidlChild.
            let direct_flags: &[DWORD] = &[
                0x0000_0001,
                0x0000_0002,
                0x0000_0004,
                0x0000_0100,
                0x0000_0400,
                0x0000_1000,
                0x0000_1507,
                0x0000_0009,
                0x8000_0001,
                0xBFFF_FFFF,
            ];
            for &flags in direct_flags {
                let mut raw = 0xDEADusize as *mut c_void;
                let hr = PropsysOrdinal417(
                    del_ptr,
                    flags,
                    0xCAFE_BABE,
                    guard_ptr,
                    guard_ptr,
                    guard_ptr.cast_const(),
                    iid_pp.as_ptr(),
                    &mut raw,
                );
                assert_eq!(hr, S_OK, "direct flags {flags:#x}");
                assert!(!raw.is_null());
                assert_eq!(del.refs.load(Ordering::Acquire), 2);
                let prov = ComPtr::from_raw(raw).expect("provider");
                drop(prov);
                assert_eq!(del.refs.load(Ordering::Acquire), 1);
            }

            // All 11 supported CPropertyProvider interfaces + FTM IMarshal.
            let supported_iids: &[Guid] = &[
                IID_IUnknown,
                IID_IPropertyStore,
                IID_IPROPERTY_PROVIDER,
                IID_INamedPropertyStore,
                IID_IPROPERTY_STORE_INIT,
                IID_IOBJECT_PROVIDER,
                IID_IPropertyStoreCapabilities,
                IID_IPROPERTY_STORE_WITH_DIAGNOSTIC,
                IID_IOBJECT_WITH_CLASS_IDENTITY,
                IID_IINITIALIZE_WITH_DELEGATE,
                IID_ISET_FILE_CHANGE_SOURCE_INFO,
                IID_IMarshal,
            ];
            for &iid in supported_iids {
                let iid_bytes = iid.to_bytes();
                let mut raw = null_mut();
                assert_eq!(
                    PropsysOrdinal417(
                        del_ptr,
                        0x0001,
                        0,
                        null_mut(),
                        null_mut(),
                        null(),
                        iid_bytes.as_ptr(),
                        &mut raw,
                    ),
                    S_OK
                );
                assert_eq!(del.refs.load(Ordering::Acquire), 2);
                let obj = ComPtr::from_raw(raw).expect("supported iface");
                let u1 = obj.query_interface(&IID_IUnknown).expect("QI IUnknown");
                let cid = obj
                    .query_interface(&IID_IOBJECT_WITH_CLASS_IDENTITY)
                    .expect("QI ClassIdentity");
                let u2 = cid.query_interface(&IID_IUnknown).expect("QI IUnknown 2");
                assert_eq!(u1.as_ptr(), u2.as_ptr());

                let mut id_str: *mut u16 = null_mut();
                assert_eq!(
                    com_call_slot(cid.as_ptr(), 3, (&raw mut id_str) as u64, 0, 0),
                    S_OK
                );
                assert_eq!(read_cotask_wide_and_free(id_str), "PropertyProvider");
                drop(u2);
                drop(cid);
                drop(u1);
                drop(obj);
                assert_eq!(del.refs.load(Ordering::Acquire), 1);
            }

            // Functional round-trip through delegate (SetValue coercion + GetValue + GetCount).
            let store = make_mem_store();
            let mut raw = null_mut();
            assert_eq!(
                PropsysOrdinal417(
                    store.as_ptr(),
                    0x0002,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    iid_pp.as_ptr(),
                    &mut raw,
                ),
                S_OK
            );
            let prov = ComPtr::from_raw(raw).expect("provider over mem store");
            let size_key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 12,
            };
            let w_num = strings::to_wide_z("8192");
            let mut pv_in = [0u8; 24];
            assert_eq!(
                InitPropVariantFromString(w_num.as_ptr(), pv_in.as_mut_ptr()),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    prov.as_ptr(),
                    6,
                    (&raw const size_key) as u64,
                    pv_in.as_ptr() as u64,
                    0,
                ),
                S_OK
            );
            let _ = PropVariantClear(pv_in.as_mut_ptr());

            let mut pv_out = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    prov.as_ptr(),
                    5,
                    (&raw const size_key) as u64,
                    pv_out.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(pv_vt(pv_out.as_ptr()), VT_UI8);
            assert_eq!(pv_out.as_ptr().add(8).cast::<u64>().read_unaligned(), 8192);
            let _ = PropVariantClear(pv_out.as_mut_ptr());

            let mut count = 0u32;
            assert_eq!(
                com_call_slot(prov.as_ptr(), 3, (&raw mut count) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 1);
        }
    }

    #[test]
    fn withheld_fallbacks_null_delegate_and_negative_paths() {
        unsafe {
            let pair = GuardPair::new();
            let guard_ptr = pair.guard().cast::<c_void>();
            let mut del = make_tracking_delegate(7);
            let del_ptr = (&raw mut *del).cast::<c_void>();
            let iid_pp = IID_IPROPERTY_PROVIDER.to_bytes();
            let iid_bogus = IID_BOGUS.to_bytes();

            // Withheld fallback flags -> E_NOTIMPL, *ppv zeroed, delegate never touched.
            let withheld_flags: &[DWORD] = &[
                0x0000_0000,
                0x0000_0008,
                0x0000_0010,
                0x0000_0020,
                0x0000_0040,
                0x0000_0080,
                0x0000_0200,
                0x0000_0800,
                0x0000_2000,
                0x8000_0000,
                0x4000_0000,
                0x4000_0001,
                0x4000_0002,
                0x4000_0004,
                0x4000_0100,
                0x4000_0400,
                0x4000_1000,
                0x4000_1507,
                0xFFFF_FFFF,
            ];
            for &flags in withheld_flags {
                let mut raw = 0xBEEFusize as *mut c_void;
                let hr = PropsysOrdinal417(
                    del_ptr,
                    flags,
                    0,
                    guard_ptr,
                    guard_ptr,
                    guard_ptr.cast_const(),
                    guard_ptr.cast::<u8>().cast_const(),
                    &mut raw,
                );
                assert_eq!(hr, E_NOTIMPL, "withheld flags {flags:#x}");
                assert!(raw.is_null());
            }
            assert_eq!(del.qi_calls.load(Ordering::Acquire), 0);

            // Null delegate in direct branch -> E_UNEXPECTED even if riid is NULL or PAGE_NOACCESS.
            for &riid_bad in &[null(), guard_ptr.cast::<u8>().cast_const(), iid_pp.as_ptr()] {
                let mut raw = 0x1111usize as *mut c_void;
                assert_eq!(
                    PropsysOrdinal417(
                        null_mut(),
                        0x0001,
                        0,
                        null_mut(),
                        null_mut(),
                        null(),
                        riid_bad,
                        &mut raw,
                    ),
                    E_UNEXPECTED
                );
                assert!(raw.is_null());
            }

            // Unsupported requested IID -> E_NOINTERFACE, delegate refcount strictly balanced.
            let mut raw = 0x2222usize as *mut c_void;
            assert_eq!(
                PropsysOrdinal417(
                    del_ptr,
                    0x0001,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    iid_bogus.as_ptr(),
                    &mut raw,
                ),
                E_NOINTERFACE
            );
            assert!(raw.is_null());
            assert_eq!(del.refs.load(Ordering::Acquire), 1);

            // Delegate QI failure propagates exact HRESULT without leaking refs.
            del.fail_qi_hr = E_ACCESSDENIED;
            assert_eq!(
                PropsysOrdinal417(
                    del_ptr,
                    0x0004,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    iid_pp.as_ptr(),
                    &mut raw,
                ),
                E_ACCESSDENIED
            );
            assert!(raw.is_null());
            assert_eq!(del.refs.load(Ordering::Acquire), 1);
            del.fail_qi_hr = S_OK;

            // Delegate QI returning S_OK with NULL or bogus vtable -> E_NOINTERFACE.
            del.return_null_store = true;
            assert_eq!(
                PropsysOrdinal417(
                    del_ptr,
                    0x0100,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    iid_pp.as_ptr(),
                    &mut raw,
                ),
                E_NOINTERFACE
            );
            assert!(raw.is_null());
            del.return_null_store = false;

            del.return_bad_vtbl = true;
            assert_eq!(
                PropsysOrdinal417(
                    del_ptr,
                    0x0400,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    iid_pp.as_ptr(),
                    &mut raw,
                ),
                E_NOINTERFACE
            );
            assert!(raw.is_null());
            del.return_bad_vtbl = false;

            // Invalid non-null punkDelegate -> E_INVALIDARG.
            for &bad_del in &[0x1234usize as *mut c_void, guard_ptr] {
                assert_eq!(
                    PropsysOrdinal417(
                        bad_del,
                        0x1000,
                        0,
                        null_mut(),
                        null_mut(),
                        null(),
                        iid_pp.as_ptr(),
                        &mut raw,
                    ),
                    E_INVALIDARG
                );
                assert!(raw.is_null());
            }
        }
    }

    #[test]
    fn guard_pages_unaligned_pointers_callback_revalidation_and_reentrancy() {
        unsafe {
            let pair = GuardPair::new();
            let rw = pair.rw();
            let guard = pair.guard();
            let mut del = make_tracking_delegate(99);
            let del_ptr = (&raw mut *del).cast::<c_void>();
            let iid_pp = IID_IPROPERTY_PROVIDER.to_bytes();

            // Unwritable / straddling ppv -> E_POINTER before touching delegate.
            let ro_page = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old = 0u32;
            assert_ne!(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &mut old), 0);

            for &bad_ppv in &[
                null_mut(),
                0x100usize as *mut *mut c_void,
                guard.cast::<*mut c_void>(),
                guard.sub(7).cast::<*mut c_void>(),
                guard.sub(1).cast::<*mut c_void>(),
                ro_page.cast::<*mut c_void>(),
            ] {
                assert_eq!(
                    PropsysOrdinal417(
                        del_ptr,
                        0x0001,
                        0,
                        null_mut(),
                        null_mut(),
                        null(),
                        iid_pp.as_ptr(),
                        bad_ppv,
                    ),
                    E_POINTER
                );
            }
            assert_eq!(del.qi_calls.load(Ordering::Acquire), 0);
            let _ = VirtualFree(ro_page, 0, MEM_RELEASE);

            // Unreadable / straddling riid -> E_INVALIDARG before touching delegate.
            for &bad_riid in &[
                null(),
                guard.cast_const(),
                guard.sub(15).cast_const(),
                guard.sub(1).cast_const(),
            ] {
                let mut raw = 0x3333usize as *mut c_void;
                assert_eq!(
                    PropsysOrdinal417(
                        del_ptr,
                        0x0001,
                        0,
                        null_mut(),
                        null_mut(),
                        null(),
                        bad_riid,
                        &mut raw,
                    ),
                    E_INVALIDARG
                );
                assert!(raw.is_null());
            }
            assert_eq!(del.qi_calls.load(Ordering::Acquire), 0);

            // Exact-fit riid at guard - 16 and exact-fit ppv at guard - 8 (separate pages).
            let out_pair = GuardPair::new();
            let exact_riid = guard.sub(16);
            std::ptr::copy_nonoverlapping(iid_pp.as_ptr(), exact_riid, 16);
            let exact_ppv = out_pair.guard().sub(8).cast::<*mut c_void>();
            assert_eq!(
                PropsysOrdinal417(
                    del_ptr,
                    0x0001,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    exact_riid.cast_const(),
                    exact_ppv,
                ),
                S_OK
            );
            let got = exact_ppv.read_unaligned();
            let prov = ComPtr::from_raw(got).expect("exact-fit provider");
            assert_eq!(del.refs.load(Ordering::Acquire), 2);
            drop(prov);
            assert_eq!(del.refs.load(Ordering::Acquire), 1);

            // Unaligned riid (+1) and unaligned ppv (+3).
            let unaligned_riid = rw.add(1);
            std::ptr::copy_nonoverlapping(iid_pp.as_ptr(), unaligned_riid, 16);
            let unaligned_ppv = rw.add(35).cast::<*mut c_void>();
            assert_eq!(
                PropsysOrdinal417(
                    del_ptr,
                    0x1507,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    unaligned_riid.cast_const(),
                    unaligned_ppv,
                ),
                S_OK
            );
            let got_u = unaligned_ppv.read_unaligned();
            let prov_u = ComPtr::from_raw(got_u).expect("unaligned provider");
            assert_eq!(del.refs.load(Ordering::Acquire), 2);
            drop(prov_u);
            assert_eq!(del.refs.load(Ordering::Acquire), 1);

            // Hostile delegate protects ppv page during QI -> E_POINTER + delegate ref released.
            for &prot in &[PAGE_READONLY, PAGE_NOACCESS] {
                let cb_page =
                    VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
                assert!(!cb_page.is_null());
                del.protect_addr = cb_page as usize;
                del.protect_prot = prot;
                let hr = PropsysOrdinal417(
                    del_ptr,
                    0x0001,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    iid_pp.as_ptr(),
                    cb_page.cast(),
                );
                del.protect_addr = 0;
                assert_eq!(hr, E_POINTER);
                assert_eq!(del.refs.load(Ordering::Acquire), 1);
                assert_ne!(VirtualProtect(cb_page, PAGE_STRIDE, PAGE_READWRITE, &mut old), 0);
                let _ = VirtualFree(cb_page, 0, MEM_RELEASE);
            }

            // Re-entrant delegate recursively calling #417 terminates at callback depth bound.
            del.reenter_depth.store(1, Ordering::Release);
            let mut raw = 0x4444usize as *mut c_void;
            assert_eq!(
                PropsysOrdinal417(
                    del_ptr,
                    0x0001,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    iid_pp.as_ptr(),
                    &mut raw,
                ),
                E_FAIL
            );
            assert!(raw.is_null());
            assert_eq!(del.reenter_last_hr.load(Ordering::Acquire), E_FAIL);
            assert_eq!(del.refs.load(Ordering::Acquire), 1);
            del.reenter_depth.store(0, Ordering::Release);
        }
    }
}
