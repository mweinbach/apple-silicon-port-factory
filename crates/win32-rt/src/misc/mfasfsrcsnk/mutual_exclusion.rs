//! IMFASFMutualExclusion. An object returned by CreateMutualExclusion
//! remains independent until AddMutualExclusion attaches it to a profile.
//! See https://learn.microsoft.com/windows/win32/medfound/using-mutual-exclusion-for-asf-streams
//! and wmcontainer.h for the Win64 record and stream array types.

use super::*;
use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
use crate::misc::mferror::MF_E_INVALIDREQUEST;

const IID: Guid = guid("12558291-e399-11d5-bc2a-00b0d0f3f4ab");

#[derive(Clone)]
struct Records {
    kind: Guid,
    members: Vec<Vec<u16>>,
}
type Object = *mut ComObj<Mutex<Records>>;

unsafe fn state<'a>(this: Object) -> std::sync::MutexGuard<'a, Records> {
    ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

unsafe extern "win64" fn query(this: Object, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    qi_helper(this, iid, out, &[IID])
}

unsafe extern "win64" fn get_type(this: Object, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_guid(out, state(this).kind);
    S_OK
}

unsafe extern "win64" fn set_type(this: Object, kind: *const Guid) -> HRESULT {
    let Some(kind) = read_guid(kind) else {
        return E_POINTER;
    };
    state(this).kind = kind;
    S_OK
}

unsafe extern "win64" fn count(this: Object, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(state(this).members.len() as u32);
    S_OK
}

unsafe extern "win64" fn streams(
    this: Object,
    index: u32,
    numbers: *mut u16,
    size: *mut u32,
) -> HRESULT {
    if size.is_null() {
        return E_POINTER;
    }
    let state = state(this);
    let Some(record) = state.members.get(index as usize) else {
        return MF_E_INVALIDINDEX;
    };
    // The Windows method returns the full count while copying only the
    // prefix that fits. A null array is a count-only query.
    if !numbers.is_null() {
        for (i, &number) in record
            .iter()
            .take(size.read_unaligned() as usize)
            .enumerate()
        {
            numbers.add(i).write_unaligned(number);
        }
    }
    size.write_unaligned(record.len() as u32);
    S_OK
}

unsafe extern "win64" fn add_stream(this: Object, index: u32, number: u16) -> HRESULT {
    if !(1..=127).contains(&number) {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let mut state = state(this);
    let Some(record) = state.members.get_mut(index as usize) else {
        return MF_E_INVALIDINDEX;
    };
    if record.contains(&number) {
        return MF_E_INVALIDREQUEST;
    }
    record.push(number);
    S_OK
}

unsafe extern "win64" fn remove_stream(this: Object, index: u32, number: u16) -> HRESULT {
    let mut state = state(this);
    let Some(record) = state.members.get_mut(index as usize) else {
        return MF_E_INVALIDINDEX;
    };
    let Some(i) = record.iter().position(|&v| v == number) else {
        return MF_E_INVALIDREQUEST;
    };
    record.remove(i);
    S_OK
}

unsafe extern "win64" fn remove_record(this: Object, index: u32) -> HRESULT {
    let mut state = state(this);
    if index as usize >= state.members.len() {
        return MF_E_INVALIDINDEX;
    }
    state.members.remove(index as usize);
    S_OK
}

unsafe extern "win64" fn add_record(this: Object, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let mut state = state(this);
    let len = state.members.len();
    if len == u32::MAX as usize || state.members.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    state.members.push(Vec::new());
    out.write_unaligned(len as u32);
    S_OK
}

unsafe extern "win64" fn duplicate(this: Object, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let copy = state(this).clone();
    out.write_unaligned(allocate(copy));
    S_OK
}

fn allocate(records: Records) -> *mut c_void {
    static TABLE: OnceLock<[usize; 12]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        register_vtable([
            query as *const () as usize,
            com_add_ref::<Mutex<Records>> as *const () as usize,
            com_release::<Mutex<Records>> as *const () as usize,
            get_type as *const () as usize,
            set_type as *const () as usize,
            count as *const () as usize,
            streams as *const () as usize,
            add_stream as *const () as usize,
            remove_stream as *const () as usize,
            remove_record as *const () as usize,
            add_record as *const () as usize,
            duplicate as *const () as usize,
        ])
    });
    ComObj::new(table.as_ptr(), Mutex::new(records)).cast()
}

pub(super) unsafe extern "win64" fn create(this: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if this == 0 {
        return E_INVALIDARG;
    }
    out.write_unaligned(allocate(Records {
        kind: Guid::ZERO,
        members: Vec::new(),
    }));
    S_OK
}
