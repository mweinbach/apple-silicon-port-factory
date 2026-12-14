//! IAssocHandlerInvoker selection and COM DelegateExecute activation.
//! Wine 12.0-rc2 include/shobjidl.idl and the Windows SDK's IExecuteCommand,
//! IObjectWithSelection and verb-selection model define the interface shape.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{com_call_slot, ComPtr, IID_IShellItem};
use crate::misc::{ole32::CoTaskMemFree, shell32};

const IID_INVOKER: Guid = guid("92218cab-ecaa-4335-8133-807fd234c2ee");
const IID_ARRAY: Guid = guid("b63ea76d-1f85-456f-a19c-48159efa858b");
const IID_EXECUTE: Guid = guid("7f9185b0-cb92-43c5-80a9-92277a4f7b54");
const IID_SELECTION: Guid = guid("1c9cd5bb-98e9-4491-a60f-31aacc72b83c");
const DOGIF_ONLY_IF_ONE: u32 = 8;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

#[derive(Clone)]
struct Invocation {
    handler: Arc<Handler>,
    selection: ComPtr,
}

type Invoker = *mut ComObj<Invocation>;

// SHCreateShellItemArrayFromDataObject validates every CIDA offset and takes
// a private copy. A drag source offering only CF_HDROP can supply a single
// item. Never discard the rest of a multiple selection in that fallback.
unsafe fn selection(object: LPVOID) -> Result<ComPtr, HRESULT> {
    let address = object.cast::<*const usize>();
    if !accessible(address, 1, false) || !accessible(address.read_unaligned(), 4, false) {
        return Err(E_INVALIDARG);
    }
    let object = ComPtr::retain(object).ok_or(E_INVALIDARG)?;
    let mut result = null_mut();
    let iid = IID_ARRAY.to_bytes();
    let hr =
        shell32::SHCreateShellItemArrayFromDataObject(object.as_ptr(), iid.as_ptr(), &mut result);
    if hr < 0 {
        let mut item = null_mut();
        let fallback = shell32::SHGetItemFromDataObject(
            object.as_ptr(),
            DOGIF_ONLY_IF_ONE,
            IID_IShellItem.to_bytes().as_ptr(),
            &mut item,
        );
        if fallback < 0 {
            return Err(hr);
        }
        let item = ComPtr::from_raw(item).ok_or(E_FAIL)?;
        let hr =
            shell32::SHCreateShellItemArrayFromShellItem(item.as_ptr(), iid.as_ptr(), &mut result);
        if hr < 0 {
            return Err(hr);
        }
    }
    ComPtr::from_raw(result).ok_or(E_FAIL)
}

unsafe fn extension(items: LPVOID, index: u32) -> Option<String> {
    let mut item: LPVOID = null_mut();
    if com_call_slot(items, 8, index as u64, &mut item as *mut _ as u64, 0) < 0 {
        return None;
    }
    let item = ComPtr::from_raw(item)?;
    let mut path: LPWSTR = null_mut();
    if com_call_slot(
        item.as_ptr(),
        5,
        SIGDN_FILESYSPATH as u64,
        &mut path as *mut _ as u64,
        0,
    ) < 0
    {
        return None;
    }
    let text = input(path.cast(), true);
    CoTaskMemFree(path.cast());
    let text = text.ok()??;
    let leaf = application_name(&text);
    let dot = leaf.rfind('.')?;
    (dot + 1 < leaf.len()).then(|| leaf[dot..].to_lowercase())
}

impl Invocation {
    unsafe fn prepare(this: Item, object: LPVOID) -> Result<Self, HRESULT> {
        Ok(Self {
            handler: ITEMS.pin(this).ok_or(E_INVALIDARG)?,
            selection: selection(object)?,
        })
    }

    unsafe fn supports(&self) -> bool {
        let handler = &self.handler;
        let items = self.selection.as_ptr();
        let mut count = 0u32;
        if handler.protocol
            || com_call_slot(items, 7, &mut count as *mut _ as u64, 0, 0) < 0
            || count == 0
            || count as usize > handler.max_items
        {
            return false;
        }
        // Each additional type needs the same application and COM verb.
        // Enumerate each distinct extension once, independently of row order.
        let mut known = HashSet::from([handler.subject.to_lowercase()]);
        for index in 0..count {
            let Some(ext) = extension(items, index) else {
                return false;
            };
            if known.contains(&ext) {
                continue;
            }
            let Ok(candidates) = Catalog::collect(&ext, false, false) else {
                return false;
            };
            if !candidates.iter().any(|row| {
                row.exe.eq_ignore_ascii_case(&handler.exe)
                    && row.delegate == handler.delegate
                    && row.max_items >= count as usize
            }) {
                return false;
            }
            known.insert(ext);
        }
        true
    }

    unsafe fn execute(&self) -> HRESULT {
        if !self.supports() {
            return NO_ASSOCIATION;
        }
        let Some(delegate) = self.handler.delegate else {
            // No host process or system shell should be started from an
            // arbitrary command line in the guest's file association table.
            log::warn!("IAssocHandler::Invoke requires an in-process DelegateExecute handler");
            return win32(err::ERROR_NOT_SUPPORTED);
        };
        let mut object = null_mut();
        let hr = shell32::SHCoCreateInstance(
            null(),
            delegate.to_bytes().as_ptr(),
            null_mut(),
            IID_EXECUTE.to_bytes().as_ptr(),
            &mut object,
        );
        if hr < 0 {
            return hr;
        }
        let Some(object) = ComPtr::from_raw(object) else {
            return E_FAIL;
        };
        let selection = match object.query_interface(&IID_SELECTION) {
            Ok(ptr) => ptr,
            Err(hr) => return hr,
        };
        let hr = com_call_slot(selection.as_ptr(), 3, self.selection.as_ptr() as u64, 0, 0);
        if hr != S_OK {
            return hr;
        }
        com_call_slot(object.as_ptr(), 9, 0, 0, 0)
    }
}

unsafe extern "win64" fn qi(this: Invoker, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    qi_helper(this, iid, out, &[IID_INVOKER])
}

unsafe extern "win64" fn supports(this: Invoker) -> HRESULT {
    if ComObj::inner(this).supports() {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn run(this: Invoker) -> HRESULT {
    // Keep both objects alive even if the class or command implementation
    // drops the caller's last reference from a nested callback.
    ComObj::inner(this).clone().execute()
}

pub(super) unsafe extern "win64" fn invoke(this: Item, object: LPVOID) -> HRESULT {
    match Invocation::prepare(this, object) {
        Ok(invocation) => invocation.execute(),
        Err(hr) => hr,
    }
}

pub(super) unsafe extern "win64" fn create(
    this: Item,
    object: LPVOID,
    out: *mut LPVOID,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    write_null_out(out);
    let invocation = match Invocation::prepare(this, object) {
        Ok(invocation) => invocation,
        Err(hr) => return hr,
    };
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let vt = TABLE.get_or_init(|| {
        [
            qi as *const () as usize,
            com_add_ref::<Invocation> as *const () as usize,
            com_release::<Invocation> as *const () as usize,
            supports as *const () as usize,
            run as *const () as usize,
        ]
    });
    register_host_vtable(IID_INVOKER, vt.as_ptr(), vt.len());
    out.write_unaligned(ComObj::new(vt.as_ptr(), invocation).cast());
    S_OK
}
