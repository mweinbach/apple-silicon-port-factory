//! Restricted error identity and local WinRT diagnostics. The Win64 ABI
//! follows roerrorapi.h. A debugger supplies all reads through the SDK's
//! PINSPECT_MEMORY_CALLBACK. The only recognized layout is this runtime's
//! AMD64 error record, populated from checked guest unwind metadata.

use super::{
    create_restricted_error_info, interface, ole_tls, rei_add_ref, GetRestrictedErrorInfo,
    InternalTlsAllocData, RestrictedErrorObj, SetRestrictedErrorInfo, THREAD_RESTRICTED_ERROR_INFO,
};
use crate::com::{com_call_release, ComPtr};
use crate::misc::oleaut32::marshal::check;
use crate::types::*;
use crate::unwind::{Context, RCX};
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr::{addr_of, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

const SIGNATURE: u64 = u64::from_le_bytes(*b"ROERR001");
const AMD64: u16 = 0x8664;
const MAX_FRAMES: usize = 128;
static NEXT: AtomicU64 = AtomicU64::new(1);
static LIVE: Mutex<Vec<usize>> = Mutex::new(Vec::new());

#[repr(C)]
pub(super) struct Trace {
    signature: u64,
    address: AtomicUsize,
    count: AtomicU32,
    reserved: u32,
}
const _: () = assert!(size_of::<Trace>() == 24);
impl Trace {
    pub(super) fn new() -> Self {
        Self {
            signature: SIGNATURE,
            address: AtomicUsize::new(0),
            count: AtomicU32::new(0),
            reserved: 0,
        }
    }
}

pub(super) fn reference() -> Vec<u16> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("RO-{id:016X}").encode_utf16().collect()
}

pub(super) fn register(object: *mut RestrictedErrorObj) -> bool {
    let mut live = LIVE.lock().unwrap();
    if live.try_reserve(1).is_err() {
        return false;
    }
    live.push(object as usize);
    true
}

pub(super) unsafe fn release(object: *mut RestrictedErrorObj) -> u32 {
    let mut live = LIVE.lock().unwrap();
    let previous = (*object).refs.fetch_sub(1, Ordering::AcqRel);
    if previous > 1 {
        return previous - 1;
    }
    if let Some(index) = live.iter().position(|entry| *entry == object as usize) {
        live.swap_remove(index);
    }
    drop(live);
    // Dropping a language exception can invoke a guest Release.
    drop(Box::from_raw(object));
    0
}

fn live_object(object: *mut c_void) -> Option<*mut RestrictedErrorObj> {
    if object.is_null() {
        return None;
    }
    LIVE.lock()
        .unwrap()
        .contains(&(object as usize))
        .then_some(object.cast())
}

pub(super) fn current() -> *mut c_void {
    THREAD_RESTRICTED_ERROR_INFO
        .try_with(|slot| slot.0.get())
        .unwrap_or(null_mut())
}

pub(super) fn current_system_object() -> usize {
    live_object(current()).map_or(0, |p| p as usize)
}

pub unsafe extern "win64" fn RoResolveRestrictedErrorInfoReference(
    reference: LPCWSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    if check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let mut value = [0u16; 19];
    for i in 0..=value.len() {
        if check(reference.cast(), (i + 1) * 2, false).is_err() {
            return E_INVALIDARG;
        }
        let ch = reference.add(i).read_unaligned();
        if i == value.len() {
            if ch != 0 {
                return E_INVALIDARG;
            }
            break;
        }
        if ch == 0 {
            return E_INVALIDARG;
        }
        value[i] = ch;
    }
    let live = LIVE.lock().unwrap();
    for &entry in live.iter() {
        let object = entry as *mut RestrictedErrorObj;
        let data = &(*object).data;
        if data.reference == value {
            rei_add_ref(object);
            out.write_unaligned(object.cast());
            return S_OK;
        }
    }
    E_INVALIDARG
}

pub unsafe extern "win64" fn RoGetMatchingRestrictedErrorInfo(
    hr: HRESULT,
    out: *mut *mut c_void,
) -> HRESULT {
    if check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if hr >= 0 {
        return E_INVALIDARG;
    }
    let mut old = null_mut();
    let result = GetRestrictedErrorInfo(&mut old);
    if result < 0 {
        return result;
    }
    if live_object(old).is_some_and(|p| (*p).data.error == hr) {
        out.write_unaligned(old);
        return S_OK;
    }
    if !old.is_null() {
        com_call_release(old);
    }
    let info = create_restricted_error_info(hr, Vec::new(), null_mut());
    if info.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(info);
    S_OK
}

unsafe fn record_frames(hr: HRESULT, frames: Vec<u64>) -> HRESULT {
    if hr >= 0 {
        return E_INVALIDARG;
    }
    if frames.is_empty() {
        return E_FAIL;
    }
    let mut tls = null_mut();
    let result = InternalTlsAllocData(&mut tls);
    if result < 0 {
        return result;
    }
    let old = current();
    let target = if live_object(old).is_some_and(|p| (*p).data.error == hr) {
        ComPtr::retain(old)
    } else {
        ComPtr::from_raw(create_restricted_error_info(hr, Vec::new(), null_mut()))
    };
    let Some(info) = target else {
        return E_OUTOFMEMORY;
    };
    let obj = &*info.as_ptr().cast::<RestrictedErrorObj>();
    // Once published, a trace remains at the same address until Release.
    // Preserve the first trace associated with a given error object.
    let frames = obj.data.frames.get_or_init(|| frames.into_boxed_slice());
    obj.trace
        .address
        .store(frames.as_ptr() as usize, Ordering::Release);
    obj.trace
        .count
        .store(frames.len() as u32, Ordering::Release);
    SetRestrictedErrorInfo(info.as_ptr())
}

crate::context_capturing_export!(RoCaptureErrorContext => capture);
unsafe extern "win64" fn capture(input: *mut Context, _cursor: usize) -> u64 {
    let mut ctx = Context::zeroed();
    ctx.gpr = addr_of!((*input).gpr).read_unaligned();
    ctx.rip = addr_of!((*input).rip).read_unaligned();
    let hr = ctx.gpr[RCX] as HRESULT;
    record_frames(hr, crate::ntdll::guest_backtrace(&ctx, MAX_FRAMES)) as u32 as u64
}

pub(super) unsafe fn report_capture(hr: HRESULT) {
    // Fail-fast must not wait for the registry lock. The thread's own
    // strong reference keeps the error alive while we read its trace.
    let object = current();
    if LIVE
        .try_lock()
        .is_ok_and(|live| live.contains(&(object as usize)))
    {
        let data = &(*object.cast::<RestrictedErrorObj>()).data;
        if data.error == hr {
            if let Some(frames) = data.frames.get() {
                log::error!(target:"com", "WinRT guest backtrace for {hr:#x}: {frames:x?}");
            }
        }
    }
}

struct Reader {
    callback: usize,
    context: usize,
}
impl Reader {
    fn new(machine: u16, callback: usize, context: usize) -> Result<Self, HRESULT> {
        if machine != AMD64 || callback == 0 {
            return Err(E_INVALIDARG);
        }
        interface::validate_function(callback)?;
        Ok(Self { callback, context })
    }

    unsafe fn read<const N: usize>(&self, base: usize, offset: usize) -> Result<[u8; N], HRESULT> {
        if base == 0 {
            return Err(E_INVALIDARG);
        }
        let address = base.checked_add(offset).ok_or(E_INVALIDARG)?;
        address.checked_add(N - 1).ok_or(E_INVALIDARG)?;
        let mut bytes = [0u8; N];
        let hr = crate::call_guest8(
            self.callback,
            self.context as u64,
            address as u64,
            N as u64,
            bytes.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            Err(hr)
        } else if hr != S_OK {
            Err(E_FAIL)
        } else {
            Ok(bytes)
        }
    }

    unsafe fn thread_error(&self, teb: usize) -> Result<usize, HRESULT> {
        let tls = usize::from_le_bytes(self.read(teb, ole_tls::RESERVED_FOR_OLE)?);
        if tls == 0 {
            return Ok(0);
        }
        Ok(usize::from_le_bytes(self.read(tls, ole_tls::ERROR_OFFSET)?))
    }

    unsafe fn trace(&self, obj: usize) -> Result<(u32, usize), HRESULT> {
        let bytes = self.read::<24>(obj, offset_of!(RestrictedErrorObj, trace))?;
        if bytes[..8] != SIGNATURE.to_le_bytes() {
            return Err(E_INVALIDARG);
        }
        let address = usize::from_le_bytes(bytes[8..16].try_into().unwrap());
        let count = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
        if count == 0 {
            return Ok((0, 0));
        }
        if count as usize > MAX_FRAMES
            || address == 0
            || address.checked_add(8 * count as usize).is_none()
        {
            return Err(E_INVALIDARG);
        }
        Ok((count, address))
    }
}

pub unsafe extern "win64" fn RoInspectThreadErrorInfo(
    teb: usize,
    machine: u16,
    callback: usize,
    context: usize,
    out: *mut usize,
) -> HRESULT {
    if check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    match Reader::new(machine, callback, context).and_then(|reader| reader.thread_error(teb)) {
        Ok(address) => {
            out.write_unaligned(address);
            if address == 0 {
                S_FALSE
            } else {
                S_OK
            }
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn RoInspectCapturedStackBackTrace(
    info: usize,
    machine: u16,
    callback: usize,
    context: usize,
    count: *mut u32,
    frames: *mut usize,
) -> HRESULT {
    if check(count.cast(), 4, true).is_err() || check(frames.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    match Reader::new(machine, callback, context).and_then(|reader| reader.trace(info)) {
        Ok((n, address)) => {
            count.write_unaligned(n);
            frames.write_unaligned(address);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn IsErrorPropagationEnabled() -> BOOL {
    // WinRT projections use propagation from Windows 8.1 onward.
    ((crate::teb::OS_MAJOR, crate::teb::OS_MINOR) >= (6, 3)) as BOOL
}

pub(super) unsafe fn report(info: *mut c_void) -> HRESULT {
    let Some(object) = live_object(info) else {
        return E_INVALIDARG;
    };
    let Some(held) = ComPtr::retain(info) else {
        return E_POINTER;
    };
    crate::misc::twinapi_appcore::unhandled::report(held, (*object).data.error)
}

pub unsafe extern "win64" fn RoReportFailedDelegate(
    delegate: *mut c_void,
    info: *mut c_void,
) -> HRESULT {
    if delegate.is_null() || info.is_null() {
        return E_INVALIDARG;
    }
    let _held = match super::lifecycle::observer(delegate, &crate::com::IID_IUnknown, 2) {
        Ok(target) => target,
        Err(hr) => return hr,
    };
    report(info)
}

#[cfg(test)]
mod tests {
    use super::super::{rei_get_reference, RoClearError, RoOriginateError};
    use super::*;
    use crate::com::register_vtable;
    use crate::misc::oleaut32::SysFreeString;
    use std::ptr::null;

    unsafe extern "win64" fn read(context: usize, address: usize, n: u32, out: *mut u8) -> HRESULT {
        if context != 0x1234 {
            return E_FAIL;
        }
        if check(address as *const u8, n as usize, false).is_err() {
            return E_POINTER;
        }
        std::ptr::copy_nonoverlapping(address as *const u8, out, n as usize);
        S_OK
    }

    #[test]
    fn matching_transfers_one_reference_and_resolution_expires_on_release() {
        std::thread::spawn(|| unsafe {
            let mut raw = [0x55u8; 10];
            let result = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(RoGetMatchingRestrictedErrorInfo(S_OK, result), E_INVALIDARG);
            assert!(result.read_unaligned().is_null());
            assert_eq!(RoOriginateError(E_FAIL, 0), TRUE);
            let original = current();
            assert_eq!(RoGetMatchingRestrictedErrorInfo(E_FAIL, result), S_OK);
            let object = result.read_unaligned();
            assert_eq!(object, original);
            assert!(current().is_null());
            let mut reference = null_mut();
            assert_eq!(rei_get_reference(object.cast(), &mut reference), S_OK);
            assert!(!reference.is_null());
            assert_eq!(
                RoResolveRestrictedErrorInfoReference(null(), result),
                E_INVALIDARG
            );
            assert_eq!(
                RoResolveRestrictedErrorInfoReference(reference, result),
                S_OK
            );
            assert_eq!(result.read_unaligned(), object);
            assert_eq!(com_call_release(object), 1);
            assert_eq!(com_call_release(object), 0);
            assert_eq!(
                RoResolveRestrictedErrorInfoReference(reference, result),
                E_INVALIDARG
            );
            assert!(result.read_unaligned().is_null());
            assert_eq!((raw[0], raw[9]), (0x55, 0x55));
            SysFreeString(reference);

            assert_eq!(RoOriginateError(E_POINTER, 0), TRUE);
            assert_eq!(RoGetMatchingRestrictedErrorInfo(E_INVALIDARG, result), S_OK);
            let result = result.read_unaligned().cast::<RestrictedErrorObj>();
            assert_eq!((*result).data.error, E_INVALIDARG);
            assert_eq!(com_call_release(result.cast()), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn inspectors_verify_signature_preserve_outputs_on_failure_and_use_callback() {
        std::thread::spawn(|| unsafe {
            let [callback] = register_vtable([read as *const () as usize]);
            let teb = crate::teb::current() as usize;
            let mut target = 0x55usize;
            assert_eq!(record_frames(E_FAIL, Vec::new()), E_FAIL);
            assert_eq!(
                record_frames(E_FAIL, vec![0x14000_1000, 0x14000_1234]),
                S_OK
            );
            assert_eq!(record_frames(E_FAIL, vec![1]), S_OK);
            assert_eq!(
                RoInspectThreadErrorInfo(teb, 0x14c, callback, 0x1234, &mut target),
                E_INVALIDARG
            );
            assert_eq!(
                RoInspectThreadErrorInfo(teb, AMD64, callback, 0, &mut target),
                E_FAIL
            );
            assert_eq!(target, 0x55);
            assert_eq!(
                RoInspectThreadErrorInfo(teb, AMD64, callback, 0x1234, &mut target),
                S_OK
            );
            assert_eq!(target, current() as usize);
            let fake = [0u8; 80];
            let (mut n, mut frames) = (42, 0x55);
            assert_eq!(
                RoInspectCapturedStackBackTrace(
                    fake.as_ptr() as usize,
                    AMD64,
                    callback,
                    0x1234,
                    &mut n,
                    &mut frames
                ),
                E_INVALIDARG
            );
            assert_eq!((n, frames), (42, 0x55));
            assert_eq!(
                RoInspectCapturedStackBackTrace(
                    target,
                    AMD64,
                    callback,
                    0x1234,
                    &mut n,
                    &mut frames
                ),
                S_OK
            );
            assert_eq!(n, 2);
            assert_eq!(
                (frames as *const [u64; 2]).read_unaligned(),
                [0x14000_1000, 0x14000_1234]
            );
            RoClearError();
            assert_eq!(
                RoInspectThreadErrorInfo(teb, AMD64, callback, 0x1234, &mut target),
                S_FALSE
            );
            assert_eq!(target, 0);
        })
        .join()
        .unwrap();
    }
}
