// Ported from Wine 11.23 dlls/mtxdm/ (LGPL-2.1-or-later)
//! `mtxdm.dll`: COM+ Resource Dispenser Manager entry point (`GetDispenserManager`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::write_null_out;
use crate::misc::comsvcs::{create_dispenser_manager, IID_IDispenserManager};
use crate::types::*;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub unsafe extern "win64" fn GetDispenserManager(dispenser: *mut *mut c_void) -> HRESULT {
    if dispenser.is_null() {
        return E_POINTER;
    }
    write_null_out(dispenser);
    create_dispenser_manager(&IID_IDispenserManager, dispenser)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};

    #[test]
    fn get_dispenser_manager_returns_valid_com_interface() {
        unsafe {
            assert_eq!(GetDispenserManager(std::ptr::null_mut()), E_POINTER);

            let mut dm: *mut c_void = std::ptr::null_mut();
            assert_eq!(GetDispenserManager(&mut dm), S_OK);
            assert!(!dm.is_null());

            let mut inst_id: usize = 0;
            let mut trans_id: usize = 123;
            assert_eq!(
                com_call_slot(dm, 4, &mut inst_id as *mut _ as u64, &mut trans_id as *mut _ as u64, 0),
                S_OK
            );
            assert_ne!(inst_id, 0);
            assert_eq!(trans_id, 0);
            com_call_release(dm);
        }
    }
}
