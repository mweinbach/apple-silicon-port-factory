//! CLR 2 workstation AMD64, CertCreateAuthenticodeLicense (RVA 2bc6b0).
//! Only builds unsigned public XML. There is no signing, trust decision,
//! key lookup or transport in this export.
use crate::{
    heap,
    kernel32::guest::{self, OutputBatch, RecordInput},
    misc::crypt32,
    types::{E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK},
};
use std::fmt::Write;

const HR_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as i32;

unsafe fn text(ptr: *const u16) -> Result<String, HRESULT> {
    let bytes = RecordInput::wide_bytes(ptr, 4096).map_err(|_| E_INVALIDARG)?;
    let wide = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect::<Vec<_>>();
    String::from_utf16(&wide).map_err(|_| E_INVALIDARG)
}

// The retail builder concatenates first and reparses the result. Accept
// only literals that survive both passes without escaping or normalization.
fn literal(value: &str) -> bool {
    value
        .bytes()
        .all(|b| (0x20..=0x7e).contains(&b) && !b"\"'<>&".contains(&b))
}

unsafe fn optional(ptr: *const u16) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Ok(String::new());
    }
    let value = text(ptr)?;
    literal(&value).then_some(value).ok_or(E_NOTIMPL)
}

// _AxlReplaceNameSpaceWithPrefix (2c7020, 2c6d90) uses the local name
// and preserves attribute order. Limit this to a single empty, unqualified
// assemblyIdentity. Reject unknown namespaces, entities and child content.
fn identity(xml: &str) -> Option<String> {
    let rest = xml.strip_prefix("<assemblyIdentity")?;
    let mut remaining = rest
        .strip_suffix("/>")
        .or_else(|| rest.strip_suffix("></assemblyIdentity>"))?;
    let mut names = Vec::new();
    let mut result = String::from("<as:assemblyIdentity");
    while !remaining.is_empty() {
        let attr = remaining.strip_prefix(' ')?.trim_start_matches(' ');
        if attr.is_empty() {
            break;
        }
        let (name, tail) = attr.split_once("=\"")?;
        let (value, tail) = tail.split_once('"')?;
        if !matches!(
            name,
            "name" | "version" | "processorArchitecture" | "publicKeyToken" | "language" | "type"
        ) || names.contains(&name)
            || !literal(value)
        {
            return None;
        }
        names.push(name);
        write!(result, " {name}=\"{value}\"").ok()?;
        remaining = tail;
    }
    result.push_str("></as:assemblyIdentity>");
    Some(result)
}

unsafe fn build(
    signer: *const u8,
    manifest: *const u16,
    hash: *const u8,
) -> Result<Vec<u8>, HRESULT> {
    // The size gate is 0x30, but the URL at +0x30 still needs a readable
    // eight-byte slot. Copy both records before following any pointers.
    let info = guest::read::<0x38>(signer).map_err(|_| E_INVALIDARG)?;
    let blob = guest::read::<16>(hash).map_err(|_| E_INVALIDARG)?;
    if u32::from_le_bytes(info[..4].try_into().unwrap()) < 0x30 || info[8..12] != [0; 4] {
        return Err(E_INVALIDARG);
    }
    let field = |i: usize| usize::from_le_bytes(info[i..i + 8].try_into().unwrap());
    let len = u32::from_le_bytes(blob[..4].try_into().unwrap()) as usize;
    let src = usize::from_le_bytes(blob[8..].try_into().unwrap());
    if src == 0 {
        return Err(E_INVALIDARG);
    }
    // CLR 2 checks the UTF-16 hex allocation before reading the payload
    // (2ba620..2ba643, 2ba6d4). Our smaller limit is a provider restriction.
    if len > 0x1fff_ffff {
        return Err(HR_ARITHMETIC_OVERFLOW);
    }
    if len > 4096 {
        return Err(E_NOTIMPL);
    }
    let id = identity(&text(manifest)?).ok_or(E_NOTIMPL)?;
    let mut bytes = vec![0; len];
    if len != 0 && !RecordInput::new(src, len).is_some_and(|p| p.copy(src as *const u8, &mut bytes))
    {
        return Err(E_INVALIDARG);
    }
    let mut hex = String::with_capacity(2 * len);
    for byte in bytes {
        write!(hex, "{byte:02x}").unwrap();
    }
    let description = optional(field(0x28) as *const u16)?;
    let url = optional(field(0x30) as *const u16)?;
    let subject = crypt32::registered_subject_cn(field(0x10))?;
    // _AxlCreateAuthenticodeLicense (2c3a70, literals 2810..2978) followed
    // by Microdom GetXml (30a0e0) expands both empty elements. The final
    // HeapAlloc and memcpy at 2bc81c..2bc848 copy Length, excluding NUL.
    let xml = format!(
        "<r:license xmlns:r=\"urn:mpeg:mpeg21:2003:01-REL-R-NS\" \
         xmlns:as=\"http://schemas.microsoft.com/windows/pki/2005/Authenticode\">\
         <r:grant><as:ManifestInformation Hash=\"{hex}\" Description=\"{description}\" Url=\"{url}\">\
         {id}</as:ManifestInformation><as:SignedBy></as:SignedBy>\
         <as:AuthenticodePublisher><as:X509SubjectName>{subject}</as:X509SubjectName>\
         </as:AuthenticodePublisher></r:grant><r:issuer></r:issuer></r:license>"
    );
    Ok(xml.encode_utf16().flat_map(u16::to_le_bytes).collect())
}

pub unsafe extern "win64" fn CertCreateAuthenticodeLicense(
    signer: *const u8,
    manifest: *const u16,
    hash: *const u8,
    flags: u32,
    out: *mut *mut u16,
) -> HRESULT {
    if flags != 0 || signer.is_null() || manifest.is_null() || hash.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let Some(output) = OutputBatch::capture([(out as usize, 8)]) else {
        return E_POINTER;
    };
    let bytes = match build(signer, manifest, hash) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    heap::with_process_heap_gate(|| {
        let block = heap::alloc(bytes.len(), false);
        if block.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), block.cast(), bytes.len());
        if !output.publish([&(block as usize).to_le_bytes()]) {
            heap::free(block);
            return E_POINTER;
        }
        S_OK
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_preserves_order_and_rejects_ambiguous_xml() {
        assert_eq!(
            identity("<assemblyIdentity version=\"1.0\"  name=\"Test\"></assemblyIdentity>")
                .unwrap(),
            "<as:assemblyIdentity version=\"1.0\" name=\"Test\"></as:assemblyIdentity>"
        );
        for xml in [
            "<assemblyIdentity name=\"a\" name=\"b\"/>",
            "<assemblyIdentity name=\"x\"version=\"y\"/>",
            "<assemblyIdentity xmlns=\"x\"/>",
            "<assemblyIdentity name=\"x&amp;y\"/>",
            "<assemblyIdentity><unexpected/></assemblyIdentity>",
            "<assemblyIdentity/><assemblyIdentity/>",
        ] {
            assert!(identity(xml).is_none());
        }
    }
}
