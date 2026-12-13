//! Earlier NDR32 client and server entry points. The layouts come from
//! rpcdcep.h and rpcndr.h and share the checked Ndr*InitializeNew path.
//! A partial message must already contain the requested prefix. Name
//! service calls use the resolved in-process binding and do not contact a
//! host directory. ORPC constants follow Wine's include/wine/orpc.idl.

use super::super::{writable_slot, INVALID_ARG, OK};
use super::{
    read,
    stub::{self, access, set},
    Result, BAD, LIMIT, UNSUPPORTED,
};
use std::ptr;

pub(in super::super) unsafe fn partial(
    msg: usize,
    stub: usize,
    desc: usize,
    requested: u32,
) -> Result<()> {
    let available = read::<u32>(msg, 24)?;
    let flags = read::<u32>(msg, 72)?;
    if requested as usize > LIMIT || available as usize > LIMIT {
        return Err(BAD);
    }
    if requested > available && flags & 0x1000 == 0 {
        // RPC_BUFFER_COMPLETE
        return Err(UNSUPPORTED);
    }
    stub::initialize(msg, stub, desc, None)
}

/// The marshalling phase follows successful acquisition of the server
/// response buffer. Keep descriptor, allocation and correlation state.
pub(in super::super) unsafe fn marshall(msg: usize, stub: usize) -> Result<()> {
    access(stub, 232, true)?;
    if read::<usize>(stub, 0)? != msg
        || read::<u8>(stub, 56)? != 0
        || read::<usize>(stub, 224)? != 0
    {
        return Err(BAD);
    }
    let base = read::<usize>(msg, 16)?;
    let length = read::<u32>(msg, 24)?;
    let end = base.checked_add(length as usize).ok_or(BAD)?;
    if length as usize > LIMIT {
        return Err(BAD);
    }
    if length != 0 {
        access(base, length as usize, true)?;
        if (base < msg.checked_add(80).ok_or(BAD)? && msg < end)
            || (base < stub.checked_add(400).ok_or(BAD)? && stub < end)
        {
            return Err(BAD);
        }
    }
    set(stub, 8, [base, base, end]);
    set(stub, 40, length);
    Ok(())
}

pub(in super::super) unsafe fn dcom_version(stub: usize, out: *mut [u16; 2]) -> i32 {
    if !writable_slot(out) || !super::super::accessible(stub, 232, false) {
        return INVALID_ARG;
    }
    // Only a connected local channel has a known ORPC version here.
    if stub::channel::local_protocol(stub).is_err() {
        return UNSUPPORTED;
    }
    out.write_unaligned([5, 3]);
    OK
}

/// USER_MARSHAL_CB.Flags contains the source representation in its upper
/// word. IEEE floating point is processed as raw bits, including NaNs.
pub(in super::super) unsafe fn convert(flags: usize, buffer: usize, format: u8) -> Result<*mut u8> {
    let label = read::<u32>(flags, 0)? >> 16;
    if !matches!(label, 0 | 0x10) || !(1..=12).contains(&format) {
        return Err(UNSUPPORTED);
    }
    let (width, _) = stub::scalar_layout(format)?;
    let at = buffer.checked_add(width - 1).ok_or(BAD)? & !(width - 1);
    let next = at.checked_add(width).ok_or(BAD)?;
    let swap = label == 0 && width > 1;
    access(buffer, next - buffer, swap)?;
    if swap {
        let mut bytes = [0u8; 8];
        ptr::copy_nonoverlapping(at as *const u8, bytes.as_mut_ptr(), width);
        bytes[..width].reverse();
        ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, width);
    }
    Ok(next as *mut u8)
}

#[cfg(test)]
mod tests {
    use super::super::super as rpc;
    use super::*;

    #[test]
    fn separate_initialization_phases_retain_the_descriptor_and_limit_the_window() {
        unsafe {
            let mut msg = [0u8; 81];
            let mut stub = [0xa5u8; 401];
            let mut desc = [0usize; 3];
            let mut wire = [0u8; 17];
            let wire = wire.as_mut_ptr().add(1) as usize;
            let msg = msg.as_mut_ptr().add(1) as usize;
            let address = stub.as_mut_ptr().add(1) as usize;
            let desc = desc.as_mut_ptr() as usize;
            set(msg, 16, wire);
            set(msg, 24, 8u32);
            assert_eq!(partial(msg, address, desc, 9), Err(UNSUPPORTED));
            assert_eq!(stub, [0xa5u8; 401]);
            set(msg, 72, 0x1000u32);
            assert_eq!(partial(msg, address, desc, 9), Ok(()));
            assert_eq!(read::<[usize; 3]>(address, 8), Ok([wire, wire, wire + 8]));
            set(msg, 16, wire + 9);
            set(msg, 24, 4u32);
            assert_eq!(marshall(msg, address), Ok(()));
            assert_eq!(
                read::<[usize; 3]>(address, 8),
                Ok([wire + 9, wire + 9, wire + 13])
            );
            assert_eq!(read::<usize>(address, 168), Ok(desc));
            let mut version = [0x7777; 2];
            assert_eq!(dcom_version(address, &mut version), UNSUPPORTED);
            assert_eq!(version, [0x7777; 2]);
            rpc::NdrClientInitialize(msg, address, desc, 9);
            assert_eq!(read::<u32>(msg, 28), Ok(0x8009));
            assert_eq!(marshall(msg, address), Err(BAD));
            assert_eq!(stub[0], 0xa5);
        }
    }

    #[test]
    fn scalar_conversion_keeps_padding_and_ieee_payloads_unchanged_on_errors() {
        unsafe {
            let mut wire = [0x3232323232323232u64, 0x443322110000f87f];
            let base = wire.as_mut_ptr() as usize;
            let mut flags = [0u8; 5];
            let flags = flags.as_mut_ptr().add(1) as usize;
            set(flags, 0, 3u32);
            assert_eq!(convert(flags, base + 3, 12), Ok((base + 16) as *mut u8));
            assert_eq!(wire, [0x3232323232323232, 0x7ff8000011223344]);
            let before = wire;
            set(flags, 0, 0x0010_0003u32);
            assert_eq!(convert(flags, base + 3, 12), Ok((base + 16) as *mut u8));
            assert_eq!(convert(flags, base, 13), Err(UNSUPPORTED));
            set(flags, 0, 0x0100_0003u32);
            assert_eq!(convert(flags, base, 12), Err(UNSUPPORTED));
            assert_eq!(wire, before);
            set(flags, 0, 0u32);
            assert_eq!(convert(flags, usize::MAX, 7), Err(BAD));
        }
    }
}
