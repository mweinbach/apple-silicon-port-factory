//! MethodDef tokens in an offline IL-only PE. ECMA-335 II.22.26 and
//! II.25.4 distinguish a MethodDef RVA (method header) from the actual
//! instruction bytes. Expose only the latter as the symbol's address range.
//! No CLR session is started and no method is run.

use super::{dword, span, tail, word, Result, BAD_IMAGE, MAX_NAME};
use crate::misc::clr::metadata::{table, AssemblyImage};
use crate::misc::dbghelp::symbols::Typed;
use crate::types::err;
use pe_image::Pe;

const MAX_ROOT: u32 = 32 * 1024 * 1024;
const MAX_ROWS: usize = 262_144;
const FUNCTION: u32 = 0x0800;
const METADATA: u32 = 0x0002_0000;
const CLR_TOKEN: u32 = 0x0004_0000;

fn body(pe: &Pe<'_>, rva: u32, limit: u32) -> Result<(u32, u32)> {
    if rva < pe.headers.size_of_headers {
        return Err(BAD_IMAGE);
    }
    let bytes = tail(pe, rva)?;
    let first = *bytes.first().ok_or(BAD_IMAGE)?;
    let (header, length) = match first & 3 {
        2 => (1, u32::from(first >> 2)),
        3 => {
            let header = u32::from(word(bytes, 0)? >> 12) * 4;
            if header < 12 || !rva.is_multiple_of(4) {
                return Err(BAD_IMAGE);
            }
            (header, dword(bytes, 4)?)
        }
        _ => return Err(BAD_IMAGE),
    };
    let code = rva.checked_add(header).ok_or(BAD_IMAGE)?;
    if length == 0
        || code.checked_add(length).is_none_or(|end| end > limit)
        || header as usize + length as usize > bytes.len()
    {
        return Err(BAD_IMAGE);
    }
    Ok((code, length))
}

pub(super) fn methods(pe: &Pe<'_>, limit: u32, public_only: bool) -> Result<Vec<(u32, Typed)>> {
    let Some(clr) = pe.clr_header().map_err(|_| BAD_IMAGE)? else {
        return Ok(Vec::new());
    };
    if clr.cb < 72 || clr.metadata.rva < pe.headers.size_of_headers || clr.metadata.size < 16 {
        return Err(BAD_IMAGE);
    }
    if clr.flags & 1 == 0 || clr.managed_native_header.rva != 0 {
        return Ok(Vec::new()); // Not IL-only, or native/ReadyToRun records.
    }
    if clr.metadata.size > MAX_ROOT {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let root = span(pe, clr.metadata.rva, clr.metadata.size as usize)?;
    let image = AssemblyImage::parse_metadata_root(root).map_err(|_| BAD_IMAGE)?;
    if image.method_defs.len() > MAX_ROWS {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let mut records = Vec::new();
    let mut left = MAX_ROOT as usize;
    for (row, method) in image.method_defs.iter().enumerate() {
        // MethodImplAttributes: IL and managed, neither ForwardRef nor
        // InternalCall. Exclude P/Invoke, abstract and bodyless entries.
        if method.rva == 0
            || method.impl_flags & 0x1017 != 0
            || method.flags & 0x2400 != 0
            || public_only && method.flags & 7 != 6
        {
            continue;
        }
        let strings = image
            .strings_heap
            .get(method.name as usize..)
            .ok_or(BAD_IMAGE)?;
        let length = strings
            .iter()
            .take(MAX_NAME + 1)
            .position(|&byte| byte == 0)
            .filter(|&n| n != 0)
            .ok_or(BAD_IMAGE)?;
        left = left.checked_sub(length).ok_or(err::ERROR_NOT_SUPPORTED)?;
        let name = std::str::from_utf8(&strings[..length])
            .map_err(|_| BAD_IMAGE)?
            .to_owned();
        let (rva, size) = body(pe, method.rva, limit)?;
        let token = u32::from(table::METHOD_DEF) << 24 | (row as u32 + 1);
        records.push((
            token,
            Typed {
                name,
                rva,
                size,
                type_index: 0,
                tag: 5,
                flags: FUNCTION | METADATA | CLR_TOKEN,
                locals: Vec::new(),
            },
        ));
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::clr::metadata::test_asm::{TestAsmBuilder, TestMethodBody};
    use crate::misc::dbghelp::{
        paths_local::{
            join,
            tests::{Fixture, Session, ROOT},
            Unit,
        },
        SymFromIndex, SymFromToken, SymFromTokenW, SymLoadModuleEx, SymUnloadModule64,
    };
    use crate::types::{FALSE, TRUE};
    use std::ptr::{null, null_mut};

    const BASE: u64 = 0x1_8400_0000;
    const FIRST: u32 = 0x0600_0001;

    fn fixture() -> Vec<u8> {
        let mut b = TestAsmBuilder::new("MetadataOnly");
        b.add_type_def("Tests", "Class", None);
        let sig = [0, 0, 1];
        assert_eq!(
            b.add_method(
                0x16,
                0,
                "ΔDemo",
                &sig,
                Some(TestMethodBody::tiny(vec![0, 0x2a]))
            ),
            FIRST
        );
        b.add_method(0x446, 0, "Abstract", &sig, None);
        b.add_method(
            0x11,
            0,
            "Hidden",
            &sig,
            Some(TestMethodBody::fat(vec![0x2a], 10, 0, Vec::new())),
        );
        b.build()
    }

    #[test]
    fn tokens_are_module_local_and_distinct_from_symbol_indices() {
        let bytes = fixture();
        let image = AssemblyImage::parse(&bytes).unwrap();
        let f = Fixture::new();
        f.file("managed.dll", &bytes);
        let path = u8::encode(&join(ROOT, "managed.dll"));
        let session = unsafe { Session::new("") };
        let h = session.handle();
        unsafe {
            let load = |flags| {
                SymLoadModuleEx(
                    h,
                    null_mut(),
                    path.as_ptr(),
                    null(),
                    BASE,
                    0,
                    null_mut(),
                    flags,
                )
            };
            assert_eq!(load(0), BASE);
            let mut buf = [0x5au8; 152];
            let out = buf.as_mut_ptr().add(1);
            out.cast::<u32>().write_unaligned(88);
            out.add(80).cast::<u32>().write_unaligned(24);
            let field = |offset| out.add(offset).cast::<u32>().read_unaligned();
            assert_eq!(SymFromTokenW(h, BASE, FIRST, out), TRUE);
            let index = field(24);
            assert_ne!(index, FIRST);
            assert_eq!(field(28), 2);
            assert_eq!(field(40), FUNCTION | METADATA | CLR_TOKEN);
            assert_eq!(field(72), 5);
            assert_eq!(field(76), 5);
            assert_eq!(
                out.add(56).cast::<u64>().read_unaligned(),
                BASE + u64::from(image.method_defs[0].rva) + 1
            );
            assert_eq!(u16::input(out.add(84).cast()).unwrap(), "ΔDemo");
            assert_eq!(SymFromIndex(h, BASE, index, out), TRUE);
            assert_eq!(u8::input(out.add(84)).unwrap(), "ΔDemo");
            assert_eq!(SymFromToken(h, BASE, FIRST + 2, out), TRUE);
            assert_eq!(field(28), 1);
            assert_eq!(
                out.add(56).cast::<u64>().read_unaligned(),
                BASE + u64::from(image.method_defs[2].rva) + 12
            );
            assert_eq!(u8::input(out.add(84)).unwrap(), "Hidden");
            assert_eq!((buf[0], buf[151]), (0x5a, 0x5a));
            let before = buf;
            for wrong in [0, index, 0x0400_0001, FIRST + 1, FIRST + 3] {
                assert_eq!(SymFromToken(h, BASE, wrong, out), FALSE);
            }
            assert_eq!(SymFromToken(null_mut(), BASE, FIRST, out), FALSE);
            assert_eq!(SymFromToken(h, BASE + 1, FIRST, out), FALSE);
            assert_eq!(SymFromToken(h, BASE, FIRST, null_mut()), FALSE);
            assert_eq!(SymUnloadModule64(h, BASE), TRUE);
            assert_eq!(SymFromToken(h, BASE, FIRST, out), FALSE);
            assert_eq!(load(super::super::SLMFLAG_NO_SYMBOLS), BASE);
            assert_eq!(SymFromTokenW(h, BASE, FIRST, out), FALSE);
            assert_eq!(buf, before);
        }
    }

    #[test]
    fn public_only_omits_private_il_and_bad_bodies_do_not_publish_records() {
        let mut bytes = fixture();
        let pe = Pe::parse(&bytes).unwrap();
        let size = pe.headers.size_of_image;
        let public = methods(&pe, size, true).unwrap();
        assert_eq!(public.len(), 1);
        assert_eq!(public[0].0, FIRST);
        let bad = pe.rva_to_offset(public[0].1.rva - 1).unwrap();
        assert!(methods(&pe, public[0].1.rva + 1, false).is_err());
        bytes[bad] = 0;
        assert!(matches!(
            methods(&Pe::parse(&bytes).unwrap(), size, false),
            Err(BAD_IMAGE)
        ));
        bytes[0x210] = 0;
        assert!(methods(&Pe::parse(&bytes).unwrap(), size, false)
            .unwrap()
            .is_empty());
    }
}
