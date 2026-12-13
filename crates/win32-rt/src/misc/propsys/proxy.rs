// Wine 12.0-rc2 dlls/propsys/{propsys_store.idl,Makefile.in},
// include/rpcproxy.h and dlls/rpcrt4/cpsf.c. Copyright 2026 Alistair
// Leslie-Hughes, 2001 Ove Kaaven and TransGaming Technologies.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::cell::UnsafeCell;

pub(super) static CLSID: Guid = guid("f562a2c8-e850-4f05-8e7a-e7192e4e6c23");

// This is the actual table installed on the runtime's IPSFactoryBuffer.
// Native property stores run in-process. No generated NDR proxies are
// installed, so this terminated list does not advertise any marshaled IIDs.
static FILES: [usize; 1] = [0];

// CStdPSFactoryBuffer on Win64 has four pointer-sized fields including
// padding. rpcrt4 serializes installation, then uses atomic AddRef/Release.
// No Rust reference to the mutable contents is published or retained.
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
    use std::ptr::null_mut;

    #[test]
    fn ordinal_and_native_factory_expose_the_same_proxy_file_list() {
        unsafe {
            let entry: unsafe extern "win64" fn(*mut *const *const u8, *mut *const Guid) =
                GetProxyDllInfo;
            let address = Some(entry as *const ());
            assert_eq!(crate::lookup("propsys.dll", "GetProxyDllInfo"), address);
            assert_eq!(crate::lookup_ordinal("propsys.dll", 3), address);
            let mut slots = [0u8; 17];
            let files_out = slots.as_mut_ptr().add(1).cast::<*const *const u8>();
            let clsid_out = slots.as_mut_ptr().add(9).cast::<*const Guid>();
            entry(files_out, clsid_out);
            let files = files_out.read_unaligned();
            let clsid = clsid_out.read_unaligned();
            assert!(!files.is_null() && !clsid.is_null());
            assert_eq!(clsid.read_unaligned(), CLSID);
            assert!(files.read_unaligned().is_null());
            let factory_iid = guid("d5f569d0-593b-101a-b569-08002b2dbf7a").to_bytes();
            let mut factory = null_mut::<c_void>();
            assert_eq!(
                crate::misc::ole32::CoGetClassObject(
                    clsid.cast(),
                    1,
                    null_mut(),
                    factory_iid.as_ptr(),
                    &mut factory,
                ),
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
            let unsupported = IID_IPropertyStore.to_bytes();
            let mut buffer = factory;
            let mut iface = factory;
            let hr = com_call_slot_raw(
                factory,
                3,
                &[
                    0,
                    unsupported.as_ptr() as u64,
                    (&raw mut buffer) as u64,
                    (&raw mut iface) as u64,
                ],
            );
            assert_eq!(hr.map(|h| h as HRESULT), Some(E_NOINTERFACE));
            assert!(buffer.is_null() && iface.is_null());
            buffer = factory;
            assert_eq!(
                com_call_slot(
                    factory,
                    4,
                    unsupported.as_ptr() as u64,
                    0,
                    (&raw mut buffer) as u64,
                ),
                E_NOINTERFACE
            );
            assert!(buffer.is_null());
            com_call_release(factory);
            assert_eq!(
                DllGetClassObject(clsid.cast(), unsupported.as_ptr(), &mut factory),
                E_NOINTERFACE
            );
            assert!(factory.is_null());
        }
    }
}
