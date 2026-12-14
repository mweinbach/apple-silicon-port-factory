//! `MFGetMFTMerit` for `mfplat.dll`.
//!
//! Signature and contract follow Microsoft Media Foundation SDK `mfapi.h`,
//! mingw-w64 `mfapi.h`, and Wine 12.0-rc2 `include/mftransform.idl`
//! (`IMFTransform`, `MFT_CODEC_MERIT_Attribute`).
//!
//! Reads `MFT_CODEC_MERIT_Attribute` from `IMFTransform::GetAttributes` (or
//! directly from `IMFAttributes` such as an `IMFActivate`) when `cb_verifier == 0`.
//! Cryptographic hardware OPM verifier checks (`cb_verifier > 0`) honestly return
//! `E_NOTIMPL`.

use std::ffi::c_void;
use std::ptr::null_mut;

use crate::com::{com_call_qi, com_call_slot, guid, ComPtr, Guid};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_OK};

use super::{E_UNEXPECTED, IID_IMFAttributes};

const IID_IMFTransform: Guid = guid("bf94c121-5b05-4e6f-8000-ba598961414d");
const MFT_CODEC_MERIT_ATTRIBUTE: Guid = guid("88a7cb15-7b07-4a34-9128-e64c6703c4d3");

unsafe fn read_merit_from_attributes(attrs: *mut c_void, merit: *mut u32) -> HRESULT {
    let mut value = 0u32;
    // IMFAttributes::GetUINT32 is slot 7.
    let hr = com_call_slot(
        attrs,
        7,
        (&MFT_CODEC_MERIT_ATTRIBUTE as *const Guid) as u64,
        (&raw mut value) as u64,
        0,
    );
    if hr >= 0 {
        merit.write_unaligned(value);
        S_OK
    } else {
        hr
    }
}

pub unsafe extern "win64" fn MFGetMFTMerit(
    p_mft: *mut c_void,
    cb_verifier: u32,
    verifier: *const u8,
    merit: *mut u32,
) -> HRESULT {
    if merit.is_null() {
        return E_POINTER;
    }
    merit.write_unaligned(0);
    if p_mft.is_null() {
        return E_POINTER;
    }
    if cb_verifier > 0 {
        if verifier.is_null() {
            return E_INVALIDARG;
        }
        return E_NOTIMPL;
    }

    let mut mft_raw: *mut c_void = null_mut();
    if com_call_qi(p_mft, &IID_IMFTransform, &mut mft_raw) >= 0 {
        let Some(mft) = ComPtr::from_raw(mft_raw) else {
            return E_UNEXPECTED;
        };
        let mut attrs_raw: *mut c_void = null_mut();
        // IMFTransform::GetAttributes is slot 8 (IUnknown 0..2 + 5 stream methods 3..7).
        let hr = com_call_slot(mft.as_ptr(), 8, (&raw mut attrs_raw) as u64, 0, 0);
        if hr >= 0 {
            let Some(attrs) = ComPtr::from_raw(attrs_raw) else {
                return E_UNEXPECTED;
            };
            return read_merit_from_attributes(attrs.as_ptr(), merit);
        }
        if hr != E_NOTIMPL {
            return hr;
        }
    }

    let mut attrs_raw: *mut c_void = null_mut();
    if com_call_qi(p_mft, &IID_IMFAttributes, &mut attrs_raw) >= 0 {
        let Some(attrs) = ComPtr::from_raw(attrs_raw) else {
            return E_UNEXPECTED;
        };
        return read_merit_from_attributes(attrs.as_ptr(), merit);
    }

    E_NOINTERFACE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_add_ref, com_call_release, com_release, qi_helper,
        register_vtable_once, ComObj,
    };
    use crate::misc::mfplat::{MFCreateAttributes, MF_E_ATTRIBUTENOTFOUND};
    use std::ptr::null;
    use std::sync::OnceLock;

    struct FakeMft {
        attrs: ComPtr,
    }

    unsafe extern "win64" fn fake_mft_qi(
        this: *mut ComObj<FakeMft>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IMFTransform])
    }

    unsafe extern "win64" fn fake_mft_notimpl(_this: *mut ComObj<FakeMft>) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn fake_mft_get_attributes(
        this: *mut ComObj<FakeMft>,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let ptr = ComObj::inner(this).attrs.as_ptr();
        com_call_add_ref(ptr);
        out.write_unaligned(ptr);
        S_OK
    }

    fn fake_mft_vtable() -> *const usize {
        static VTABLE: OnceLock<[usize; 9]> = OnceLock::new();
        register_vtable_once(&VTABLE, || {
            [
                fake_mft_qi as *const () as usize,
                com_add_ref::<FakeMft> as *const () as usize,
                com_release::<FakeMft> as *const () as usize,
                fake_mft_notimpl as *const () as usize,
                fake_mft_notimpl as *const () as usize,
                fake_mft_notimpl as *const () as usize,
                fake_mft_notimpl as *const () as usize,
                fake_mft_notimpl as *const () as usize,
                fake_mft_get_attributes as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn plain_unk_qi(
        this: *mut ComObj<()>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    fn plain_unk_vtable() -> *const usize {
        static VTABLE: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTABLE, || {
            [
                plain_unk_qi as *const () as usize,
                com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize,
            ]
        })
    }

    #[test]
    fn get_mft_merit_reads_attributes_and_validates_verifier() {
        unsafe {
            assert_eq!(MFGetMFTMerit(null_mut(), 0, null(), null_mut()), E_POINTER);
            let mut merit = 0xDEAD_BEEFu32;
            assert_eq!(MFGetMFTMerit(null_mut(), 0, null(), &mut merit), E_POINTER);
            assert_eq!(merit, 0);

            let mut attrs_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateAttributes(&mut attrs_raw, 1), S_OK);
            let attrs = ComPtr::from_raw(attrs_raw).unwrap();

            // Missing MFT_CODEC_MERIT_Attribute returns MF_E_ATTRIBUTENOTFOUND.
            assert_eq!(
                MFGetMFTMerit(attrs.as_ptr(), 0, null(), &mut merit),
                MF_E_ATTRIBUTENOTFOUND
            );

            // Set MFT_CODEC_MERIT_Attribute via IMFAttributes::SetUINT32 (slot 21).
            assert_eq!(
                com_call_slot(
                    attrs.as_ptr(),
                    21,
                    (&MFT_CODEC_MERIT_ATTRIBUTE as *const Guid) as u64,
                    0x0042_0007u64,
                    0,
                ),
                S_OK
            );

            // Verifier validation errors and honest E_NOTIMPL for non-empty verifier.
            let dummy = [1u8; 4];
            assert_eq!(MFGetMFTMerit(attrs.as_ptr(), 4, null(), &mut merit), E_INVALIDARG);
            assert_eq!(
                MFGetMFTMerit(attrs.as_ptr(), 4, dummy.as_ptr(), &mut merit),
                E_NOTIMPL
            );

            // Direct IMFAttributes query with unaligned merit output pointer.
            let mut raw_out = [0x99u8; 6];
            let unaligned_merit = raw_out.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(MFGetMFTMerit(attrs.as_ptr(), 0, null(), unaligned_merit), S_OK);
            assert_eq!(unaligned_merit.read_unaligned(), 0x0042_0007);
            assert_eq!((raw_out[0], raw_out[5]), (0x99, 0x99));

            // IMFTransform::GetAttributes (slot 8) path.
            let mft = ComObj::new(
                fake_mft_vtable(),
                FakeMft {
                    attrs: ComPtr::retain(attrs.as_ptr()).unwrap(),
                },
            )
            .cast::<c_void>();
            merit = 0;
            assert_eq!(MFGetMFTMerit(mft, 0, null(), &mut merit), S_OK);
            assert_eq!(merit, 0x0042_0007);
            assert_eq!(com_call_release(mft), 0);

            // Plain IUnknown object returns E_NOINTERFACE.
            let unk = ComObj::new(plain_unk_vtable(), ()).cast::<c_void>();
            assert_eq!(MFGetMFTMerit(unk, 0, null(), &mut merit), E_NOINTERFACE);
            assert_eq!(com_call_release(unk), 0);
        }
    }
}
