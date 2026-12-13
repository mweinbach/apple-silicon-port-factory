// Adapted from Wine 12.0-rc2 dlls/quartz/{quartz_strmif.idl,main.c,Makefile.in},
// include/rpcproxy.h and dlls/rpcrt4/cpsf.c. Copyright 2002 Lionel Ulmer,
// 2009 Alexandre Julliard, 2001 Ove Kaaven and TransGaming Technologies.
// SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::UnsafeCell;
use std::ffi::c_void;

use crate::com::{guid, Guid};
use crate::types::HRESULT;

/// `coclass PSFactoryBuffer` from Wine `dlls/quartz/quartz_strmif.idl` (`IAMCopyCaptureFileProgress`).
pub(super) static CLSID: Guid = guid("670d1d20-a068-11d0-b3f0-00aa003761c5");

// NULL-terminated ProxyFileInfo* list installed on quartz's IPSFactoryBuffer.
// DirectShow objects in this runtime execute in-process; no generated NDR
// marshaling proxy/stub tables are installed.
static FILES: [usize; 1] = [0];

// CStdPSFactoryBuffer on Win64 has four pointer-sized fields including padding.
// rpcrt4 serializes initialization and uses atomic AddRef/Release thereafter.
struct FactoryStorage(UnsafeCell<[usize; 4]>);
unsafe impl Sync for FactoryStorage {}
static FACTORY: FactoryStorage = FactoryStorage(UnsafeCell::new([0; 4]));

pub unsafe extern "win64" fn GetProxyDllInfo(
    files: *mut *const *const u8,
    clsid: *mut *const Guid,
) {
    if !files.is_null() {
        files.write_unaligned(FILES.as_ptr().cast());
    }
    if !clsid.is_null() {
        clsid.write_unaligned(&CLSID);
    }
}

pub(super) unsafe fn class_object(
    clsid: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    crate::misc::rpcrt4::NdrDllGetClassObject(
        clsid,
        iid,
        out.cast(),
        FILES.as_ptr().cast(),
        (&raw const CLSID).cast(),
        FACTORY.0.get().cast(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot, com_call_slot_raw};
    use crate::misc::quartz::DllGetClassObject;
    use crate::types::{E_NOINTERFACE, S_OK};
    use std::ptr::null_mut;

    #[test]
    fn quartz_proxy_dll_info_and_factory_share_proxy_file_list() {
        unsafe {
            let entry: unsafe extern "win64" fn(*mut *const *const u8, *mut *const Guid) =
                GetProxyDllInfo;
            assert_eq!(
                crate::lookup("quartz.dll", "GetProxyDllInfo"),
                Some(entry as *const ())
            );

            // Null outputs are ignored without faulting.
            entry(null_mut(), null_mut());

            // Unaligned output pointers receive the exact table and CLSID.
            let mut raw = [0xAAu8; 18];
            let files_out = raw.as_mut_ptr().add(1).cast::<*const *const u8>();
            let clsid_out = raw.as_mut_ptr().add(9).cast::<*const Guid>();
            entry(files_out, clsid_out);
            assert_eq!((raw[0], raw[17]), (0xAA, 0xAA));

            let files = files_out.read_unaligned();
            let clsid = clsid_out.read_unaligned();
            assert!(!files.is_null() && !clsid.is_null());
            assert_eq!(clsid.read_unaligned(), CLSID);
            assert!(files.read_unaligned().is_null());

            // DllGetClassObject serves IPSFactoryBuffer for the published CLSID.
            let factory_iid = guid("d5f569d0-593b-101a-b569-08002b2dbf7a").to_bytes();
            let mut factory: *mut c_void = null_mut();
            assert_eq!(
                DllGetClassObject(clsid.cast(), factory_iid.as_ptr(), &mut factory),
                S_OK
            );
            assert!(!factory.is_null());
            assert_eq!(
                factory
                    .cast::<u8>()
                    .add(16)
                    .cast::<*const *const u8>()
                    .read_unaligned(),
                files
            );

            // CreateProxy (slot 3) and CreateStub (slot 4) honestly reject unmarshaled IIDs.
            let unsupported = guid("56a868a9-0ad4-11ce-b03a-0020af0ba770").to_bytes();
            let mut proxy = factory;
            let mut iface = factory;
            let hr = com_call_slot_raw(
                factory,
                3,
                &[
                    0,
                    unsupported.as_ptr() as u64,
                    (&raw mut proxy) as u64,
                    (&raw mut iface) as u64,
                ],
            );
            assert_eq!(hr.map(|h| h as HRESULT), Some(E_NOINTERFACE));
            assert!(proxy.is_null() && iface.is_null());

            proxy = factory;
            assert_eq!(
                com_call_slot(
                    factory,
                    4,
                    unsupported.as_ptr() as u64,
                    0,
                    (&raw mut proxy) as u64,
                ),
                E_NOINTERFACE
            );
            assert!(proxy.is_null());
            com_call_release(factory);

            assert_eq!(
                DllGetClassObject(clsid.cast(), unsupported.as_ptr(), &mut factory),
                E_NOINTERFACE
            );
            assert!(factory.is_null());
        }
    }
}
