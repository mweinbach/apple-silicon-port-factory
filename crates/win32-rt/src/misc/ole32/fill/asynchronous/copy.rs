//! Copy completed, read-only views through the same checked tree transfer
//! as the OLE storage converters. The generic COML2 fallback can omit
//! substorages and discard short writes on external destinations.
use super::*;

const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;

pub(super) unsafe extern "win64" fn storage(
    this: Root,
    count: u32,
    iids: *const Guid,
    exclude: *const *const u16,
    dst: Object,
) -> HRESULT {
    if count != 0 || !iids.is_null() || !exclude.is_null() {
        log::warn!("Asynchronous IStorage::CopyTo cannot exclude interfaces or names");
        return STG_E_INVALIDPARAMETER;
    }
    if dst.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    with_target(this, |_, target| {
        for slot in [3, 5, 15, 16] {
            interface::method(dst, slot)?;
        }
        let source = ComPtr::retain(target).ok_or(E_POINTER)?;
        ole_stream::transfer_compound(&source, dst)?;
        Ok(S_OK)
    })
}

pub(super) unsafe extern "win64" fn stream(
    this: Root,
    dst: Object,
    size: u64,
    read: *mut u64,
    written: *mut u64,
) -> HRESULT {
    for p in [read, written] {
        if !p.is_null() {
            if !valid(p, true) {
                return STG_E_INVALIDPOINTER;
            }
            p.write_unaligned(0);
        }
    }
    if dst.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    with_target(this, |_, source| {
        interface::method(dst, 4)?;
        let mut input = 0u64;
        let mut output = 0u64;
        let result = call(
            source,
            7,
            &[
                dst as u64,
                size,
                std::ptr::addr_of_mut!(input) as u64,
                std::ptr::addr_of_mut!(output) as u64,
            ],
        );
        for (p, value) in [(read, input), (written, output)] {
            if !p.is_null() {
                if !valid(p, true) {
                    return Err(STG_E_INVALIDPOINTER);
                }
                p.write_unaligned(value);
            }
        }
        let hr = result?;
        if output > input {
            return Err(E_UNEXPECTED);
        }
        if output < input {
            return Err(STG_E_MEDIUMFULL);
        }
        Ok(hr)
    })
}
