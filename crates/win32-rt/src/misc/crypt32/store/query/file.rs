//! Read-only CryptQueryObject file recognition. Based on Wine 12.0-rc2
//! dlls/crypt32/object.c, Copyright 2007-2008 Juan Lang, LGPL-2.1-or-later.
//! File and blob queries publish the same metadata and handle types.
//! PE inputs use the SIP record reader. No code is mapped or executed.

use super::*;
use crate::misc::crypt32::{headers, sip};

const PFX: u32 = 12;
const PFX_AND_LOAD: u32 = 14;

impl Query {
    pub(super) unsafe fn envelope(
        &self,
        size: usize,
        formats: u32,
        read: impl FnMut(usize, &mut [u8]) -> Result<(), u32>,
    ) -> Option<BOOL> {
        if !headers::pfx_header(size, read).unwrap_or(false) {
            return None;
        }
        // Only the public version is reported. Never load, decrypt or
        // return a context from a PFX packet.
        if self.wants(PFX_AND_LOAD) {
            return Some(crypt_error(err::ERROR_NOT_SUPPORTED));
        }
        if formats & CERT_QUERY_FORMAT_FLAG_BINARY == 0 || !self.wants(PFX) {
            return Some(crypt_error(CRYPT_E_NO_MATCH));
        }
        self.report(X509_ASN_ENCODING, PFX, CERT_QUERY_FORMAT_BINARY);
        Some(TRUE)
    }

    unsafe fn from_source(
        &self,
        len: u64,
        formats: u32,
        mut read: impl FnMut(usize, &mut [u8]) -> Result<(), u32>,
        image: impl FnOnce() -> Result<Vec<u8>, u32>,
    ) -> Result<BOOL, u32> {
        let size = usize::try_from(len).map_err(|_| err::ERROR_INVALID_DATA)?;
        if size < 2 {
            return Err(CRYPT_E_NO_MATCH);
        }
        let mut magic = [0; 2];
        read(0, &mut magic)?;
        if &magic == b"MZ" {
            if formats & CERT_QUERY_FORMAT_FLAG_BINARY == 0
                || !self.wants(CERT_QUERY_CONTENT_PKCS7_SIGNED_EMBED)
            {
                return Err(CRYPT_E_NO_MATCH);
            }
            let pkcs7 = image()?;
            let (object, padding) = asn1::parse_der_item(&pkcs7).ok_or(CRYPT_E_NO_MATCH)?;
            if padding.len() > 7 || padding.iter().any(|&b| b != 0) {
                return Err(CRYPT_E_NO_MATCH);
            }
            let mut parsed =
                wintrust::parse_standalone_pkcs7_info(object.raw).ok_or(CRYPT_E_NO_MATCH)?;
            parsed.embedded_in_pe = true;
            self.deliver_signed(object.raw, CERT_QUERY_FORMAT_BINARY, parsed)
                .ok_or(CRYPT_E_NO_MATCH)?;
            return Ok(TRUE);
        }
        if magic[0] == 0x30 {
            if let Some(result) = self.envelope(size, formats, &mut read) {
                return Ok(result);
            }
        }
        if self.wanted
            & !((1 << PFX) | (1 << PFX_AND_LOAD) | (1 << CERT_QUERY_CONTENT_PKCS7_SIGNED_EMBED))
            == 0
        {
            return Err(CRYPT_E_NO_MATCH);
        }
        if size > control::MAX_BYTES {
            return Err(err::ERROR_INVALID_DATA);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| err::ERROR_OUTOFMEMORY)?;
        bytes.resize(size, 0);
        read(0, &mut bytes)?;
        Ok(self.bytes(&bytes, formats))
    }

    pub(in super::super) unsafe fn file(&self, name: LPCWSTR, formats: u32) -> BOOL {
        match sip::with_file(null_mut(), name, |handle, source, len| {
            self.from_source(
                len,
                formats,
                |offset, data| sip::read_at(source, offset, data),
                || sip::message::pe_message(handle),
            )
        }) {
            Ok(result) => result,
            Err(error) => crypt_error(error),
        }
    }
}

#[cfg(test)]
mod tests;
