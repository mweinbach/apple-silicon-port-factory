// Ported from Wine 11.23 dlls/xpssvcs/ (LGPL-2.1-or-later)
//! `xpssvcs.dll`: Windows XPS Serialization Services internal container/stream
//! pipeline factories. Exposes all 9 `xpssvcs.spec` exports with honest `E_NOTIMPL`
//! results for unimplemented internal Reach/Container factories.

use crate::types::{E_NOTIMPL, HRESULT, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub unsafe extern "win64" fn CreateContainerConsumer(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateContainerProducer(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateReachPackageReceiver(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateReachPackageSender(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateSeekableBuffer(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateStreamReceiverOnFileHandle(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateStreamSenderOnFileHandle(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateStreamSenderOnIStream(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn DDLogHelper(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xpssvcs_exports_return_honest_results() {
        unsafe {
            assert_eq!(CreateContainerConsumer(0, 0, 0, 0), E_NOTIMPL);
            assert_eq!(CreateContainerProducer(0, 0, 0, 0), E_NOTIMPL);
            assert_eq!(CreateReachPackageReceiver(0, 0, 0, 0), E_NOTIMPL);
            assert_eq!(CreateReachPackageSender(0, 0, 0, 0), E_NOTIMPL);
            assert_eq!(CreateSeekableBuffer(0, 0, 0, 0), E_NOTIMPL);
            assert_eq!(CreateStreamReceiverOnFileHandle(0, 0, 0, 0), E_NOTIMPL);
            assert_eq!(CreateStreamSenderOnFileHandle(0, 0, 0, 0), E_NOTIMPL);
            assert_eq!(CreateStreamSenderOnIStream(0, 0, 0, 0), E_NOTIMPL);
            assert_eq!(DDLogHelper(0, 0, 0, 0), S_OK);
        }
    }
}
