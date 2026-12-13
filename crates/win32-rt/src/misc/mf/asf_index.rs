//! https://learn.microsoft.com/windows/win32/api/wmcontainer/nf-wmcontainer-mfcreateasfindexerbytestream
//! Use the same cursor and async I/O machinery as the other IMFByteStream
//! adapters. Wine 12.0-rc2 dlls/mf/mf.spec has no implementation here.

use crate::types::HRESULT;
use std::ffi::c_void;

pub unsafe extern "win64" fn MFCreateASFIndexerByteStream(
    content: *mut c_void,
    offset: u64,
    index: *mut *mut c_void,
) -> HRESULT {
    crate::misc::mfplat::byte_stream::create_index(content, offset, index)
}
