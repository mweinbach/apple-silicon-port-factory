//! ID3DXFragmentLinker::AddFragments takes a DWORD pointer without a length.
//! Only a live ID3DXBuffer created here supplies an authoritative extent and
//! a set of parsed declarations. Never infer either from caller-owned bytes.
use super::{
    checked_range, register_vtable_once, FragmentRecord, Guid, Object, Out, D3DERR_INVALIDCALL,
    D3DXERR_INVALIDDATA, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, MAX_FRAGMENT_SOURCE, S_OK,
};
use crate::com::private::PrivateComTable;
use crate::d3d12::blob::IID_ID3D10Blob;
use crate::heap::ProcessView;
use std::collections::BTreeMap;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};

struct Collection {
    view: ProcessView,
    bytes: usize,
    fragments: Vec<FragmentRecord>,
}

fn buffers() -> &'static PrivateComTable<Collection> {
    static TABLE: OnceLock<PrivateComTable<Collection>> = OnceLock::new();
    TABLE.get_or_init(|| PrivateComTable::new(1024))
}

// Data pointer to controlling IUnknown. Remove the entry before freeing the
// view. A pending snapshot keeps both the bytes and the metadata alive.
static VIEWS: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

impl Drop for Collection {
    fn drop(&mut self) {
        VIEWS.lock().unwrap().remove(&(self.view.as_ptr() as usize));
    }
}

unsafe extern "win64" fn query(this: Object, iid: *const Guid, out: Out) -> HRESULT {
    buffers().query_interface(this, iid, out, &[IID_ID3D10Blob], writable)
}

pub(super) fn writable(out: Out) -> bool {
    checked_range(out, 1, true).is_ok()
        && !buffers().overlaps_any(out as usize, size_of::<Object>())
}

unsafe extern "win64" fn retain(this: Object) -> u32 {
    buffers().add_ref(this)
}

unsafe extern "win64" fn release(this: Object) -> u32 {
    buffers().release(this).0
}

unsafe extern "win64" fn pointer(this: Object) -> Object {
    buffers().pin(this).map_or(null_mut(), |c| c.view.as_ptr())
}

unsafe extern "win64" fn size(this: Object) -> u32 {
    buffers().pin(this).map_or(0, |c| c.bytes as u32)
}

pub(super) unsafe fn publish(fragments: Vec<FragmentRecord>, out: Out) -> HRESULT {
    if !writable(out) {
        return D3DERR_INVALIDCALL;
    }
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            retain as *const () as usize,
            release as *const () as usize,
            pointer as *const () as usize,
            size as *const () as usize,
        ]
    });
    let len: usize = fragments.iter().map(|f| f.declaration.len() + 1).sum();
    if len > MAX_FRAGMENT_SOURCE {
        return E_OUTOFMEMORY;
    }
    let bytes = (len + 1).next_multiple_of(4);
    let Some(view) = ProcessView::new(bytes) else {
        return E_OUTOFMEMORY;
    };
    let data = view.as_ptr().cast::<u8>();
    let mut cursor = data;
    for f in &fragments {
        let text = f.declaration.as_bytes();
        cursor.copy_from_nonoverlapping(text.as_ptr(), text.len());
        cursor = cursor.add(text.len());
        cursor.write(b'\n');
        cursor = cursor.add(1);
    }
    // ProcessView zero-fills the terminator and DWORD padding.
    let state = Arc::new(Collection { view, bytes, fragments });
    let object = match buffers().alloc(vtable, state) {
        Ok(object) => object,
        Err(hr) => return hr,
    };
    VIEWS.lock().unwrap().insert(data as usize, object as usize);
    out.write_unaligned(object);
    S_OK
}

pub(super) unsafe fn snapshot(stream: *const u32) -> Result<Vec<FragmentRecord>, HRESULT> {
    checked_range(stream, 1, false)?;
    let collection = {
        let views = VIEWS.lock().unwrap();
        let &object = views.get(&(stream as usize)).ok_or(E_NOTIMPL)?;
        buffers().pin(object as Object).ok_or(D3DXERR_INVALIDDATA)?
    };
    if collection.view.as_ptr() as usize != stream as usize {
        return Err(D3DXERR_INVALIDDATA);
    }
    let mut data = vec![0; collection.bytes];
    if !crate::crash::safe_read(stream as u64, &mut data) {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut remaining = data.as_slice();
    for f in &collection.fragments {
        remaining = remaining
            .strip_prefix(f.declaration.as_bytes())
            .and_then(|tail| tail.strip_prefix(b"\n"))
            .ok_or(D3DXERR_INVALIDDATA)?;
    }
    if remaining.iter().any(|&byte| byte != 0) {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(collection.fragments.clone())
}
