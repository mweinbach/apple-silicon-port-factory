//! FTP whole-file transfers use only the tracked temporary files of the
//! current guest process. FtpOpenFile remains available for memory streams.
use super::*;
use crate::misc::wininet::TempFile;

// Wininet.h FtpGetFileEx and FtpPutFileEx keep the remote filename
// narrow while allowing a UTF-16 name at the local end.
#[derive(Clone, Copy)]
pub(super) enum Encoding {
    Ansi,
    Wide,
    WideLocal,
}

impl Encoding {
    unsafe fn names(self, remote: *const u8, local: *const u8) -> Result<(String, TempFile), u32> {
        let name = argument(remote, matches!(self, Self::Wide))?;
        let file = TempFile::new(&guest_text(local, !matches!(self, Self::Ansi))?)?;
        Ok((name, file))
    }
}

pub(super) unsafe fn get(
    h: usize,
    remote: *const u8,
    local: *const u8,
    fail_if_exists: BOOL,
    attributes: u32,
    flags: u32,
    encoding: Encoding,
) -> Result<(), u32> {
    let lease = Lease::acquire(h)?;
    transfer_type(flags)?;
    if !matches!(attributes, 0 | 0x80) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let (name, local) = encoding.names(remote, local)?;
    local.check_new(fail_if_exists != FALSE)?;
    let body = lease.0.download(&format!("RETR {name}"), flags)?;
    local.save(&body)
}

pub(super) unsafe fn put(
    h: usize,
    local: *const u8,
    remote: *const u8,
    flags: u32,
    encoding: Encoding,
) -> Result<(), u32> {
    let lease = Lease::acquire(h)?;
    transfer_type(flags)?;
    let (name, local) = encoding.names(remote, local)?;
    let bytes = local.read()?;
    let mut upload = Upload::start(lease, &name, flags)?;
    upload.write(&bytes)?;
    upload.finish()
}
