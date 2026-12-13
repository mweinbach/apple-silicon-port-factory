//! D3DX9 single-interface device children. Keep a counted device reference,
//! validate caller-owned output memory again after callbacks, and route
//! methods on foreign objects through the Win64 dispatcher.

use super::{
    checked_range,
    mesh_object::Interface,
    surface_load::{run, Hr},
};
use crate::com::{qi_helper, ComObj, Guid};
use crate::types::HRESULT;
use std::ffi::c_void;

pub(super) type Object = *mut c_void;
pub(super) type Out = *mut Object;

pub(super) trait Child: Sized {
    const IID: Guid;
    fn device(&self) -> &Interface;
    fn table() -> *const usize;
}

pub(super) unsafe extern "win64" fn query<T: Child>(
    this: *mut ComObj<T>,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    if !iid.is_null() && checked_range(iid, 1, false).is_err()
        || !out.is_null() && checked_range(out, 1, true).is_err()
    {
        return crate::types::E_POINTER;
    }
    qi_helper(this, iid, out, &[T::IID])
}

pub(super) unsafe extern "win64" fn get_device<T: Child>(
    this: *mut ComObj<T>,
    out: Out,
) -> HRESULT {
    run(|| ComObj::inner(this).device().give(out))
}

pub(super) unsafe fn create<T: Child>(
    device: Object,
    out: Out,
    factory: impl FnOnce(Interface) -> Hr<T>,
) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        let child = factory(Interface::retain(device)?)?;
        checked_range(out, 1, true)?;
        out.write_unaligned(ComObj::new(T::table(), child).cast());
        Ok(())
    })
}

/// Take mutable state out for an operation. No lock may span a guest device
/// call, including a Release from Drop. Reentry during the operation fails
/// cleanly instead of mutating a half-created scene.
pub(super) struct Session<T>(std::sync::Mutex<Option<T>>);

impl<T> Session<T> {
    pub(super) fn new(state: T) -> Self {
        Self(std::sync::Mutex::new(Some(state)))
    }

    pub(super) fn edit<R>(&self, f: impl FnOnce(&mut T) -> Hr<R>) -> Hr<R> {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or(super::D3DERR_INVALIDCALL)?;
        let result = f(&mut state);
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
        result
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::misc::d3d9::{Direct3DCreate9, D3DPRESENT_PARAMETERS};
    use std::ptr::{addr_of_mut, null_mut};

    pub(in super::super) unsafe fn device() -> Interface {
        let d3d = Interface::adopt(Direct3DCreate9(32)).unwrap();
        let mut pp = D3DPRESENT_PARAMETERS {
            back_buffer_width: 32,
            back_buffer_height: 24,
            ..Default::default()
        };
        let mut raw = null_mut();
        d3d.request(
            16,
            [
                0,
                1,
                0,
                0x20,
                addr_of_mut!(pp) as u64,
                addr_of_mut!(raw) as u64,
            ],
        )
        .unwrap();
        Interface::adopt(raw).unwrap()
    }

    #[test]
    fn nested_edit_is_rejected_and_the_session_is_restored_after_failure() {
        let state = Session::new(4u32);
        assert_eq!(
            state.edit(|pending| {
                assert_eq!(
                    state.edit(|inner| Ok(*inner)),
                    Err(super::super::D3DERR_INVALIDCALL)
                );
                *pending += 1;
                Err::<(), _>(crate::types::E_FAIL)
            }),
            Err(crate::types::E_FAIL)
        );
        assert_eq!(state.edit(|x| Ok(*x)), Ok(5));
    }
}
