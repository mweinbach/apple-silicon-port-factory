//! Guest-local `d3dx9_24.dll`..`d3dx9_30.dll` shader target descriptor lookup
//! exports replacing the 14 Wine 12 stub rows in `db/wine12_exports.tsv`:
//! - `D3DXGetTargetDescByName`
//! - `D3DXGetTargetDescByVersion`
//!
//! # Static factual ABI & table evidence
//! Verified via read-only PE header/export/table inspection, PDB `S_PUB32`
//! symbol matching, and `llvm-objdump -d --x86-asm-syntax=intel` disassembly
//! against all seven official retail Microsoft x64 DirectX 9.0c redistributable
//! binaries extracted from `directx_Jun2010_redist.exe` (never executed):
//! - `d3dx9_24.dll` (`9.5.132.0`, Feb 2005, key `4205627437c000`, `ImageBase 0x400000`,
//!   SHA-256 `1ec422bd6421c741eef57847260967f215913649901e21dd9c46eb1b3bb10906`):
//!   ord `#162` RVA `0x169570` (`D3DXGetTargetDescByName`),
//!   ord `#163` RVA `0x169660` (`D3DXGetTargetDescByVersion`),
//!   44-entry table at VA `0x408680`.
//! - `d3dx9_25.dll` (`9.6.168.0`, Apr 2005, key `423B6F843c0000`, `ImageBase 0x400000`,
//!   SHA-256 `10b09474bfe4e2bb395472628646bc5f353fbfbec976575c45eeff49984ebaa6`):
//!   ord `#162` RVA `0x16c0e0`, ord `#163` RVA `0x16c1d0`, 44-entry table at VA `0x4086c0`.
//! - `d3dx9_26.dll` (`9.7.239.0`, Jun 2005, key `429643233b4000`, `ImageBase 0x400000`,
//!   SHA-256 `30b06dbbd202494bae3b87487e7273adcffd17a9d2c29977030fde0570aa841b`):
//!   ord `#166` RVA `0x14fc20`, ord `#167` RVA `0x14fd00`, 44-entry table at VA `0x408930`.
//! - `d3dx9_27.dll` (`9.8.299.0`, Aug 2005, key `42E18EA13bd000`, `ImageBase 0x400000`,
//!   SHA-256 `f9dd288c9895973f8db1856d172779041c6dee173ad1ef53b1727fc85cb6b75f`):
//!   ord `#166` RVA `0x150020`, ord `#167` RVA `0x150100`, 44-entry table at VA `0x408930`.
//! - `d3dx9_28.dll` (`9.10.455.0`, Dec 2005, key `4394E6E33bf000`, `ImageBase 0x400000`,
//!   SHA-256 `a2870f86e2f1b11646ff3f404bdbde10520c481c1400b20d25fdf56e66fb0a17`):
//!   ord `#166` RVA `0x1501f0`, ord `#167` RVA `0x1502d0`, 44-entry table at VA `0x408940`.
//! - `d3dx9_29.dll` (`9.11.519.0`, Feb 2006, key `43E37A303c0000`, `ImageBase 0x400000`,
//!   SHA-256 `d496c31a6b0f41398ecad7698987c55c2cb88eb6568976ba9b01a197879dd9dc`):
//!   ord `#166` RVA `0x150230`, ord `#167` RVA `0x150310`, 44-entry table at VA `0x408940`.
//! - `d3dx9_30.dll` (`9.12.589.0`, Apr 2006, key `442D83203da000`, `ImageBase 0x400000`,
//!   SHA-256 `7d1374e3b921a70b5028472ab164d9e582e3c3525334235d642664189da9b157`,
//!   matching MSDL `d3dx9_30.pdb` key `E2C9C982148C414CB13AC68CB478897B1`,
//!   SHA-256 `2372d14dedfbb5b07eacd783ae8467373b0acf6d454329024577233baff3aa4f`):
//!   ord `#166` RVA `0x151740`, ord `#167` RVA `0x151820`, 44-entry table at VA `0x408a50`.
//! - Both exports were removed starting in `d3dx9_31.dll` (Oct 2006) and do not
//!   exist in `d3dx9_31.dll`..`d3dx9_43.dll`.
//!
//! # Verified Win64 contracts (identical across all 7 DLLs)
//! - Descriptor layout (`16` bytes on Win64):
//!   `struct D3DXTARGET_DESC { LPCSTR Name; DWORD Version; DWORD Flags; }`
//!   (`+0x00` static NUL-terminated ASCII profile name pointer, `+0x08` shader
//!   version token e.g. `0xffff0200` / `0xfffe0300` / `0x54580100`, `+0x0c`
//!   target capability bitmask: `0x1` assembler (`CAssembler::Assemble`),
//!   `0x2` HLSL compiler (`CCompiler::CompileInternal`), `0x4` texture shader
//!   (`tx_1_0`, `CFXLProgram::InitCaps`)).
//! - `HRESULT WINAPI D3DXGetTargetDescByName(LPCSTR pName, DWORD dwFlags, D3DXTARGET_DESC *pDesc)`:
//!   - Rejects `pName == NULL` with `D3DERR_INVALIDCALL` (`0x8876086c`) without
//!     writing `*pDesc`.
//!   - Case-sensitively binary-searches the 44-entry ASCII-sorted static table
//!     with unsigned-byte `strcmp` semantics (`movzx` + `cmp`).
//!   - Requires `(entry.Flags & dwFlags) == dwFlags`; on missing name or flag
//!     mismatch returns `E_FAIL` (`0x80004005`) without modifying `*pDesc`.
//!   - When `pDesc != NULL`, writes the 16-byte descriptor and returns `S_OK`.
//!   - When `pDesc == NULL`, validates existence and flags and returns `S_OK`.
//! - `HRESULT WINAPI D3DXGetTargetDescByVersion(DWORD dwVersion, DWORD dwFlags, D3DXTARGET_DESC *pDesc)`:
//!   - Scans the 44-entry static table in **reverse** (`index 43` down to `0`)
//!     so canonical underscore profile names (`ps_2_0`, `vs_3_0`, etc.) win
//!     over earlier dot-syntax assembler aliases (`ps.2.0`, `vs.3.0`), while
//!     still falling back to an earlier entry when flags require it (e.g.
//!     `0xfffe0201` with `dwFlags = 0x2` skips `vs_2_x` (`0x1`) and matches
//!     `vs.2.x` (`0x3`)).
//!   - Matches first entry with `entry.Version == dwVersion` and
//!     `(entry.Flags & dwFlags) == dwFlags`; otherwise returns `E_FAIL`
//!     without modifying `*pDesc`.
//!   - Writes the 16-byte descriptor when `pDesc != NULL` and returns `S_OK`.
//! - Neither function mutates `LastError`, allocates memory, holds locks, or
//!   invokes callbacks.
//!
//! # Documented limits
//! - Pure read-only lookup over the exact 44-entry static target table shipped
//!   in `d3dx9_24.dll`..`d3dx9_30.dll`; zero mutable state and zero host/OS
//!   dependencies.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::guest;
use std::mem::{offset_of, size_of};

use crate::types::{E_FAIL, HRESULT, S_OK};

const D3DERR_INVALIDCALL: HRESULT = 0x8876_086Cu32 as i32;

/// Shader target descriptor (`16` bytes on Win64) returned by
/// `D3DXGetTargetDescByName` and `D3DXGetTargetDescByVersion`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct D3dxTargetDesc {
    pub name: *const u8,
    pub version: u32,
    pub flags: u32,
}

const _: () = assert!(size_of::<D3dxTargetDesc>() == 16);
const _: () = assert!(offset_of!(D3dxTargetDesc, name) == 0);
const _: () = assert!(offset_of!(D3dxTargetDesc, version) == 8);
const _: () = assert!(offset_of!(D3dxTargetDesc, flags) == 12);

struct TargetEntry {
    name_z: &'static [u8],
    version: u32,
    flags: u32,
}

/// Exact 44-entry ASCII-sorted target table verified identical across retail
/// `d3dx9_24.dll` through `d3dx9_30.dll`.
static TARGET_TABLE: [TargetEntry; 44] = [
    TargetEntry { name_z: b"ps\0", version: 0xffff_0000, flags: 0x0000_0000 },
    TargetEntry { name_z: b"ps.1.0\0", version: 0xffff_0100, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps.1.1\0", version: 0xffff_0101, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps.1.2\0", version: 0xffff_0102, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps.1.3\0", version: 0xffff_0103, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps.1.4\0", version: 0xffff_0104, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps.2.0\0", version: 0xffff_0200, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps.2.a\0", version: 0xffff_0202, flags: 0x0000_0002 },
    TargetEntry { name_z: b"ps.2.b\0", version: 0xffff_0203, flags: 0x0000_0002 },
    TargetEntry { name_z: b"ps.2.sw\0", version: 0xffff_02ff, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps.2.x\0", version: 0xffff_0201, flags: 0x0000_0001 },
    TargetEntry { name_z: b"ps.3.0\0", version: 0xffff_0300, flags: 0x0000_0001 },
    TargetEntry { name_z: b"ps.3.sw\0", version: 0xffff_03ff, flags: 0x0000_0001 },
    TargetEntry { name_z: b"ps_1_0\0", version: 0xffff_0100, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps_1_1\0", version: 0xffff_0101, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps_1_2\0", version: 0xffff_0102, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps_1_3\0", version: 0xffff_0103, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps_1_4\0", version: 0xffff_0104, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps_2_0\0", version: 0xffff_0200, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps_2_a\0", version: 0xffff_0202, flags: 0x0000_0002 },
    TargetEntry { name_z: b"ps_2_b\0", version: 0xffff_0203, flags: 0x0000_0002 },
    TargetEntry { name_z: b"ps_2_sw\0", version: 0xffff_02ff, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps_2_x\0", version: 0xffff_0201, flags: 0x0000_0001 },
    TargetEntry { name_z: b"ps_3_0\0", version: 0xffff_0300, flags: 0x0000_0003 },
    TargetEntry { name_z: b"ps_3_sw\0", version: 0xffff_03ff, flags: 0x0000_0003 },
    TargetEntry { name_z: b"tx\0", version: 0x5458_0000, flags: 0x0000_0000 },
    TargetEntry { name_z: b"tx_1_0\0", version: 0x5458_0100, flags: 0x0000_0006 },
    TargetEntry { name_z: b"vs\0", version: 0xfffe_0000, flags: 0x0000_0000 },
    TargetEntry { name_z: b"vs.1.0\0", version: 0xfffe_0100, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs.1.1\0", version: 0xfffe_0101, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs.2.0\0", version: 0xfffe_0200, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs.2.a\0", version: 0xfffe_0202, flags: 0x0000_0002 },
    TargetEntry { name_z: b"vs.2.sw\0", version: 0xfffe_02ff, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs.2.x\0", version: 0xfffe_0201, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs.3.0\0", version: 0xfffe_0300, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs.3.sw\0", version: 0xfffe_03ff, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs_1_0\0", version: 0xfffe_0100, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs_1_1\0", version: 0xfffe_0101, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs_2_0\0", version: 0xfffe_0200, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs_2_a\0", version: 0xfffe_0202, flags: 0x0000_0002 },
    TargetEntry { name_z: b"vs_2_sw\0", version: 0xfffe_02ff, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs_2_x\0", version: 0xfffe_0201, flags: 0x0000_0001 },
    TargetEntry { name_z: b"vs_3_0\0", version: 0xfffe_0300, flags: 0x0000_0003 },
    TargetEntry { name_z: b"vs_3_sw\0", version: 0xfffe_03ff, flags: 0x0000_0003 },
];

#[inline]
unsafe fn write_desc(out: *mut D3dxTargetDesc, entry: &TargetEntry) -> HRESULT {
    if out.is_null() {
        return S_OK;
    }
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&(entry.name_z.as_ptr() as usize).to_le_bytes());
    bytes[8..12].copy_from_slice(&entry.version.to_le_bytes());
    bytes[12..].copy_from_slice(&entry.flags.to_le_bytes());
    guest::write(out, &bytes).map_or(D3DERR_INVALIDCALL, |_| S_OK)
}

/// Looks up a D3DX9 shader target descriptor by exact case-sensitive ASCII name
/// and required capability flags mask.
pub unsafe extern "win64" fn D3DXGetTargetDescByName(
    name: *const u8,
    flags: u32,
    desc: *mut D3dxTargetDesc,
) -> HRESULT {
    if name.is_null() {
        return D3DERR_INVALIDCALL;
    }

    // Snapshot the name before copyout, including when it aliases the result.
    let mut key = [0; 8];
    for i in 0..key.len() {
        let Ok([byte]) = guest::read(name.wrapping_add(i)) else {
            return D3DERR_INVALIDCALL;
        };
        key[i] = byte;
        if byte == 0 {
            let Ok(idx) = TARGET_TABLE.binary_search_by(|e| e.name_z.cmp(&key[..=i])) else {
                return E_FAIL;
            };
            let entry = &TARGET_TABLE[idx];
            return if entry.flags & flags == flags { write_desc(desc, entry) } else { E_FAIL };
        }
    }
    E_FAIL
}

/// Looks up a D3DX9 shader target descriptor by shader version token and
/// required capability flags mask, scanning the target table in reverse order.
pub unsafe extern "win64" fn D3DXGetTargetDescByVersion(
    version: u32,
    flags: u32,
    desc: *mut D3dxTargetDesc,
) -> HRESULT {
    for entry in TARGET_TABLE.iter().rev() {
        if entry.version == version && (entry.flags & flags) == flags {
            return write_desc(desc, entry);
        }
    }
    E_FAIL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb;
    use std::ffi::CStr;
    use std::ptr::{self, null, null_mut};

    const SENTINEL_NAME: *const u8 = 0x1234_5678usize as *const u8;
    const SENTINEL_VERSION: u32 = 0xDEAD_BEEF;
    const SENTINEL_FLAGS: u32 = 0xCAFE_BABE;

    fn sentinel_desc() -> D3dxTargetDesc {
        D3dxTargetDesc {
            name: SENTINEL_NAME,
            version: SENTINEL_VERSION,
            flags: SENTINEL_FLAGS,
        }
    }

    unsafe fn cstr_bytes<'a>(p: *const u8) -> &'a [u8] {
        assert!(!p.is_null());
        CStr::from_ptr(p.cast()).to_bytes()
    }

    #[test]
    fn target_table_is_sorted_ascii_and_well_formed() {
        assert_eq!(TARGET_TABLE.len(), 44);
        for entry in &TARGET_TABLE {
            assert!(entry.name_z.len() >= 2 && entry.name_z.len() <= 8);
            assert_eq!(*entry.name_z.last().unwrap(), 0);
            let body = &entry.name_z[..entry.name_z.len() - 1];
            assert!(!body.contains(&0));
            assert!(body.is_ascii());
        }
        for pair in TARGET_TABLE.windows(2) {
            let a = &pair[0].name_z[..pair[0].name_z.len() - 1];
            let b = &pair[1].name_z[..pair[1].name_z.len() - 1];
            assert!(a < b, "table out of order: {:?} >= {:?}", a, b);
        }
    }

    #[test]
    fn get_target_desc_by_name_all_44_entries_and_flag_masks() {
        for entry in &TARGET_TABLE {
            let expected_body = &entry.name_z[..entry.name_z.len() - 1];
            let mut query = Vec::from(entry.name_z);
            query.extend_from_slice(b"trailing_junk");

            // Check flags = 0 and exact entry.flags, plus every individual bit in entry.flags.
            for mask in [0u32, entry.flags, entry.flags & 1, entry.flags & 2, entry.flags & 4] {
                let mut out = sentinel_desc();
                let hr = unsafe { D3DXGetTargetDescByName(query.as_ptr(), mask, &mut out) };
                assert_eq!(hr, S_OK, "expected S_OK for {:?} mask={mask:#x}", expected_body);
                assert_eq!(out.name, entry.name_z.as_ptr());
                assert_eq!(unsafe { cstr_bytes(out.name) }, expected_body);
                assert_eq!(out.version, entry.version);
                assert_eq!(out.flags, entry.flags);

                // NULL output pointer still validates successfully.
                assert_eq!(
                    unsafe { D3DXGetTargetDescByName(query.as_ptr(), mask, null_mut()) },
                    S_OK
                );
            }

            // Any required bit missing from entry.flags must fail without mutating out.
            for bit in [1u32, 2, 4, 8, 0x8000_0000] {
                if (entry.flags & bit) == 0 {
                    let mut out = sentinel_desc();
                    let hr = unsafe { D3DXGetTargetDescByName(query.as_ptr(), bit, &mut out) };
                    assert_eq!(hr, E_FAIL, "expected E_FAIL for {:?} bit={bit:#x}", expected_body);
                    assert_eq!(out, sentinel_desc());
                    assert_eq!(
                        unsafe { D3DXGetTargetDescByName(query.as_ptr(), bit, null_mut()) },
                        E_FAIL
                    );
                }
            }
        }
    }

    #[test]
    fn get_target_desc_by_name_negative_and_case_sensitivity() {
        let mut out = sentinel_desc();
        assert_eq!(unsafe { D3DXGetTargetDescByName(null(), 0, &mut out) }, D3DERR_INVALIDCALL);
        assert_eq!(out, sentinel_desc());
        assert_eq!(unsafe { D3DXGetTargetDescByName(null(), 0x3, null_mut()) }, D3DERR_INVALIDCALL);

        let misses: &[&[u8]] = &[
            b"\0",
            b"PS\0",
            b"PS_2_0\0",
            b"VS_3_0\0",
            b"TX_1_0\0",
            b"ps_2_0 \0",
            b" ps_2_0\0",
            b"ps_2_0_extra_long_suffix\0",
            b"ps_4_0\0",
            b"vs_4_0\0",
            b"fx_2_0\0",
            b"ps.\0",
            b"vs_\0",
            b"\xff\0",
            b"\x80ps_2_0\0",
        ];
        for &m in misses {
            let mut desc = sentinel_desc();
            assert_eq!(unsafe { D3DXGetTargetDescByName(m.as_ptr(), 0, &mut desc) }, E_FAIL);
            assert_eq!(desc, sentinel_desc());
            assert_eq!(unsafe { D3DXGetTargetDescByName(m.as_ptr(), 0, null_mut()) }, E_FAIL);
        }
    }

    #[test]
    fn get_target_desc_by_version_reverse_precedence_and_flag_fallback() {
        // Canonical reverse-scan results with flags = 0 for all 24 distinct versions.
        let expected_zero: &[(u32, &[u8], u32)] = &[
            (0xffff_0000, b"ps", 0x0),
            (0xffff_0100, b"ps_1_0", 0x3),
            (0xffff_0101, b"ps_1_1", 0x3),
            (0xffff_0102, b"ps_1_2", 0x3),
            (0xffff_0103, b"ps_1_3", 0x3),
            (0xffff_0104, b"ps_1_4", 0x3),
            (0xffff_0200, b"ps_2_0", 0x3),
            (0xffff_0201, b"ps_2_x", 0x1),
            (0xffff_0202, b"ps_2_a", 0x2),
            (0xffff_0203, b"ps_2_b", 0x2),
            (0xffff_02ff, b"ps_2_sw", 0x3),
            (0xffff_0300, b"ps_3_0", 0x3),
            (0xffff_03ff, b"ps_3_sw", 0x3),
            (0x5458_0000, b"tx", 0x0),
            (0x5458_0100, b"tx_1_0", 0x6),
            (0xfffe_0000, b"vs", 0x0),
            (0xfffe_0100, b"vs_1_0", 0x3),
            (0xfffe_0101, b"vs_1_1", 0x3),
            (0xfffe_0200, b"vs_2_0", 0x3),
            (0xfffe_0201, b"vs_2_x", 0x1),
            (0xfffe_0202, b"vs_2_a", 0x2),
            (0xfffe_02ff, b"vs_2_sw", 0x3),
            (0xfffe_0300, b"vs_3_0", 0x3),
            (0xfffe_03ff, b"vs_3_sw", 0x3),
        ];
        for &(ver, exp_name, exp_flags) in expected_zero {
            let mut out = sentinel_desc();
            assert_eq!(unsafe { D3DXGetTargetDescByVersion(ver, 0, &mut out) }, S_OK);
            assert_eq!(unsafe { cstr_bytes(out.name) }, exp_name);
            assert_eq!(out.version, ver);
            assert_eq!(out.flags, exp_flags);
            assert_eq!(unsafe { D3DXGetTargetDescByVersion(ver, 0, null_mut()) }, S_OK);
        }

        // Asymmetric flag fallback: 0xfffe0201 has vs_2_x (flags=1) at index 41 and
        // vs.2.x (flags=3) at index 33. Requiring compiler flag 0x2 or 0x3 skips vs_2_x
        // and returns vs.2.x.
        for req in [0x2u32, 0x3] {
            let mut out = sentinel_desc();
            assert_eq!(unsafe { D3DXGetTargetDescByVersion(0xfffe_0201, req, &mut out) }, S_OK);
            assert_eq!(unsafe { cstr_bytes(out.name) }, b"vs.2.x");
            assert_eq!(out.version, 0xfffe_0201);
            assert_eq!(out.flags, 0x3);
        }
        // Requiring flag 0x1 matches the later entry vs_2_x (flags=1).
        let mut out = sentinel_desc();
        assert_eq!(unsafe { D3DXGetTargetDescByVersion(0xfffe_0201, 0x1, &mut out) }, S_OK);
        assert_eq!(unsafe { cstr_bytes(out.name) }, b"vs_2_x");
        assert_eq!(out.flags, 0x1);

        // tx_1_0 (0x54580100) has flags = 0x6 (0x2 | 0x4): accepts 2/4/6, rejects 1/3/7.
        for req in [0x2u32, 0x4, 0x6] {
            let mut d = sentinel_desc();
            assert_eq!(unsafe { D3DXGetTargetDescByVersion(0x5458_0100, req, &mut d) }, S_OK);
            assert_eq!(unsafe { cstr_bytes(d.name) }, b"tx_1_0");
            assert_eq!(d.flags, 0x6);
        }
        for bad in [0x1u32, 0x3, 0x7, 0x8] {
            let mut d = sentinel_desc();
            assert_eq!(unsafe { D3DXGetTargetDescByVersion(0x5458_0100, bad, &mut d) }, E_FAIL);
            assert_eq!(d, sentinel_desc());
        }

        // Base profiles (flags = 0) reject any nonzero required flag mask.
        for ver in [0xffff_0000u32, 0x5458_0000, 0xfffe_0000] {
            let mut d = sentinel_desc();
            assert_eq!(unsafe { D3DXGetTargetDescByVersion(ver, 0x1, &mut d) }, E_FAIL);
            assert_eq!(d, sentinel_desc());
        }

        // Unknown shader version tokens return E_FAIL without mutating out.
        for bad_ver in [0u32, 0xffff_0105, 0xffff_0400, 0xfffe_0400, 0x5458_0200, u32::MAX] {
            let mut d = sentinel_desc();
            assert_eq!(unsafe { D3DXGetTargetDescByVersion(bad_ver, 0, &mut d) }, E_FAIL);
            assert_eq!(d, sentinel_desc());
            assert_eq!(unsafe { D3DXGetTargetDescByVersion(bad_ver, 0, null_mut()) }, E_FAIL);
        }
    }

    #[test]
    fn unaligned_pointers_and_last_error_preserved() {
        teb::set_last_error(0x1570_CAFE);

        let name_buf = [0xAAu8, b'p', b's', b'_', b'3', b'_', b'0', 0, 0xBB];
        let mut out_buf = [0x5Au8; 18];
        let unaligned_out = unsafe { out_buf.as_mut_ptr().add(1).cast::<D3dxTargetDesc>() };

        let hr = unsafe { D3DXGetTargetDescByName(name_buf.as_ptr().add(1), 0x3, unaligned_out) };
        assert_eq!(hr, S_OK);
        assert_eq!(out_buf[0], 0x5A);
        assert_eq!(out_buf[17], 0x5A);
        let got = unsafe { ptr::read_unaligned(unaligned_out) };
        assert_eq!(unsafe { cstr_bytes(got.name) }, b"ps_3_0");
        assert_eq!(got.version, 0xffff_0300);
        assert_eq!(got.flags, 0x3);

        let hr2 = unsafe { D3DXGetTargetDescByVersion(0xfffe_0201, 0x2, unaligned_out) };
        assert_eq!(hr2, S_OK);
        assert_eq!(out_buf[0], 0x5A);
        assert_eq!(out_buf[17], 0x5A);
        let got2 = unsafe { ptr::read_unaligned(unaligned_out) };
        assert_eq!(unsafe { cstr_bytes(got2.name) }, b"vs.2.x");
        assert_eq!(got2.version, 0xfffe_0201);
        assert_eq!(got2.flags, 0x3);

        // Failing calls must not disturb LastError either.
        assert_eq!(unsafe { D3DXGetTargetDescByName(null(), 0, unaligned_out) }, D3DERR_INVALIDCALL);
        assert_eq!(unsafe { D3DXGetTargetDescByVersion(0, 0, unaligned_out) }, E_FAIL);
        assert_eq!(teb::last_error(), 0x1570_CAFE);
    }
}
