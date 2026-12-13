// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/mesh.c (LGPL-2.1-or-later).
// Copyright (C) 2005 Henri Verbeet, 2006 Ivan Gyurdiev, 2009 David Adam,
// 2010 Tony Wasserka, 2011 Dylan Smith, 2011 Michael Mc Donnell,
// 2013 Christian Costa.
//! D3DX vertex layouts. Reads are by value because guest declarations need
//! not be aligned. A declaration ends at Stream == 0xff, independent of Type.

use super::{D3DERR_INVALIDCALL, HRESULT, S_OK};
use crate::kernel32::memory::inaccessible;
use crate::misc::d3d9::D3DVERTEXELEMENT9 as Element;

const POSITION_MASK: u32 = 0x400e;
const XYZ: u32 = 2;
const XYZRHW: u32 = 4;
const XYZB1: u32 = 6;
const XYZB5: u32 = 14;
const XYZW: u32 = 0x4002;
const NORMAL: u32 = 0x10;
const PSIZE: u32 = 0x20;
const DIFFUSE: u32 = 0x40;
const SPECULAR: u32 = 0x80;
const LAST_UBYTE4: u32 = 0x1000;
const LAST_COLOR: u32 = 0x8000;

const FLOAT1: u8 = 0;
const FLOAT3: u8 = 2;
const FLOAT4: u8 = 3;
const COLOR: u8 = 4;
const UBYTE4: u8 = 5;
const POSITION: u8 = 0;
const BLEND_WEIGHT: u8 = 1;
const BLEND_INDICES: u8 = 2;
const USAGE_NORMAL: u8 = 3;
const USAGE_PSIZE: u8 = 4;
const TEXCOORD: u8 = 5;
const POSITION_T: u8 = 9;
const USAGE_COLOR: u8 = 10;

// Indexed by D3DDECLTYPE, excluding UNUSED. Packed 10:10:10 and half
// float formats occupy whole DWORDs.
pub(super) const TYPE_SIZE: [u16; 17] = [4, 8, 12, 16, 4, 4, 4, 8, 4, 4, 8, 4, 8, 4, 4, 4, 8];
pub(super) const END: Element = Element {
    stream: 0xff,
    offset: 0,
    elem_type: 17,
    method: 0,
    usage: 0,
    usage_index: 0,
};

// Each two-bit FVF field encodes FLOAT2, FLOAT3, FLOAT4, FLOAT1 in that order.
fn tex_type(fvf: u32, i: u32) -> u8 {
    (((fvf >> (16 + 2 * i)) + 1) & 3) as u8
}

pub(super) fn fvf_size(fvf: u32) -> u32 {
    let position = fvf & POSITION_MASK;
    let mut size = match position {
        XYZ => 12,
        XYZRHW | XYZW => 16,
        XYZB1..=XYZB5 => 16 + 2 * (position - XYZB1),
        _ => 0,
    };
    if fvf & NORMAL != 0 {
        size += 12;
    }
    size += (fvf & (PSIZE | DIFFUSE | SPECULAR)).count_ones() * 4;
    let count = (fvf >> 8) & 15;
    if count > 8 {
        return 0;
    }
    for i in 0..count {
        size += TYPE_SIZE[tex_type(fvf, i) as usize] as u32;
    }
    size
}

pub(super) unsafe fn from_fvf(fvf: u32, out: *mut Element) -> HRESULT {
    let tex_count = (fvf >> 8) & 15;
    if out.is_null() || fvf & 0x6001 != 0 || tex_count > 8 {
        return D3DERR_INVALIDCALL;
    }
    let position = fvf & POSITION_MASK;
    let indexed = fvf & (LAST_UBYTE4 | LAST_COLOR) != 0;
    if position == XYZB5 && !indexed {
        return D3DERR_INVALIDCALL;
    }

    let mut elements = [END; 16];
    let mut count = 0;
    let mut offset = 0;
    let mut push = |elem_type: u8, usage: u8, usage_index: u8| {
        elements[count] = Element {
            stream: 0,
            offset,
            elem_type,
            method: 0,
            usage,
            usage_index,
        };
        offset += TYPE_SIZE[elem_type as usize];
        count += 1;
    };
    if position == XYZRHW {
        push(FLOAT4, POSITION_T, 0);
    } else if position != 0 {
        push(FLOAT3, POSITION, 0);
        if position >= XYZB1 {
            let weights = 1 + (position - XYZB1) / 2 - u32::from(indexed);
            if weights > 0 {
                push((weights - 1) as u8, BLEND_WEIGHT, 0);
            }
            if indexed {
                push(
                    if fvf & LAST_UBYTE4 != 0 {
                        UBYTE4
                    } else {
                        COLOR
                    },
                    BLEND_INDICES,
                    0,
                );
            }
        }
    }
    for (flag, ty, usage, index) in [
        (NORMAL, FLOAT3, USAGE_NORMAL, 0),
        (PSIZE, FLOAT1, USAGE_PSIZE, 0),
        (DIFFUSE, COLOR, USAGE_COLOR, 0),
        (SPECULAR, COLOR, USAGE_COLOR, 1),
    ] {
        if fvf & flag != 0 {
            push(ty, usage, index);
        }
    }
    for i in 0..tex_count {
        push(tex_type(fvf, i), TEXCOORD, i as u8);
    }
    let len = (count + 1) * std::mem::size_of::<Element>();
    if inaccessible(out as usize, len, true).is_some() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::copy_nonoverlapping(elements.as_ptr().cast::<u8>(), out.cast::<u8>(), len);
    S_OK
}

// A declaration has a sentinel, not a length. Probe the first element
// and each guest 4 KiB page boundary, including an unaligned element that
// straddles the boundary. Avoid imposing the D3D9 runtime limit here since
// the D3DX inspection helpers also accept larger declarations.
struct Reader {
    next: usize,
    checked_until: usize,
}

impl Reader {
    fn new(decl: *const Element) -> Self {
        Self {
            next: decl as usize,
            checked_until: 0,
        }
    }

    unsafe fn read(&mut self) -> Option<Element> {
        let width = std::mem::size_of::<Element>();
        let address = self.next;
        self.next = address.checked_add(width)?;
        if self.next > self.checked_until {
            if inaccessible(address, width, false).is_some() {
                return None;
            }
            self.checked_until = self.next.checked_add(4095)? & !4095;
        }
        Some((address as *const Element).read_unaligned())
    }
}

pub(super) unsafe fn to_fvf(decl: *const Element, out: *mut u32) -> HRESULT {
    if out.is_null() || decl.is_null() || inaccessible(out as usize, 4, true).is_some() {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(0);
    let mut fvf = 0;
    let mut next = 0;
    let mut tex = 0u32;
    let mut offset = 0;
    // At most one position, two blend attributes, normal, point size, two
    // colors and eight texture coordinates can be represented in a DWORD.
    let mut reader = Reader::new(decl);
    for _ in 0..=15 {
        let Some(e) = reader.read() else {
            return D3DERR_INVALIDCALL;
        };
        if e.stream == 0xff {
            out.write_unaligned(fvf | (tex << 8));
            return S_OK;
        }
        if e.offset != offset {
            return D3DERR_INVALIDCALL;
        }
        let (rank, bits) = match (e.usage, e.elem_type, e.usage_index) {
            (POSITION, FLOAT3, _) => (0, XYZ),
            (POSITION_T, FLOAT4, 0) => (0, XYZRHW),
            (BLEND_WEIGHT, ty @ FLOAT1..=FLOAT4, 0) if fvf == XYZ => {
                fvf = XYZB1 + 2 * u32::from(ty);
                (1, 0)
            }
            (BLEND_INDICES, ty @ (COLOR | UBYTE4), 0) if fvf == XYZ || next == 2 => {
                fvf = if fvf == XYZ { XYZB1 } else { fvf + 2 };
                (
                    2,
                    if ty == UBYTE4 {
                        LAST_UBYTE4
                    } else {
                        LAST_COLOR
                    },
                )
            }
            (USAGE_NORMAL, FLOAT3, _) => (3, NORMAL),
            (USAGE_PSIZE, FLOAT1, 0) => (4, PSIZE),
            (USAGE_COLOR, COLOR, 0) => (5, DIFFUSE),
            (USAGE_COLOR, COLOR, 1) => (6, SPECULAR),
            (TEXCOORD, ty @ FLOAT1..=FLOAT4, n) if u32::from(n) == tex && tex < 8 => {
                let bits = ((u32::from(ty) + 3) & 3) << (16 + tex * 2);
                tex += 1;
                (6 + tex, bits)
            }
            _ => return D3DERR_INVALIDCALL,
        };
        if rank < next {
            return D3DERR_INVALIDCALL;
        }
        next = rank + 1;
        fvf |= bits;
        offset += TYPE_SIZE[e.elem_type as usize];
    }
    D3DERR_INVALIDCALL
}

pub(super) unsafe fn decl_stats(decl: *const Element, stream: u32) -> (u32, u32) {
    if decl.is_null() {
        return (0, 0);
    }
    let mut size = 0;
    let mut reader = Reader::new(decl);
    for count in 0..u32::MAX {
        let Some(e) = reader.read() else {
            return (0, 0);
        };
        if e.stream == 0xff {
            return (count, size);
        }
        if e.stream as u32 == stream {
            if let Some(&width) = TYPE_SIZE.get(e.elem_type as usize) {
                size = size.max(u32::from(e.offset) + u32::from(width));
            }
        }
    }
    (0, 0)
}

// ID3DXSkinInfo and ID3DXMesh keep their own validated stream-zero
// declaration, even if its attributes cannot be represented by an FVF.
pub(super) const MAX_DECLARATION: usize = 65;
#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub(super) elements: [Element; MAX_DECLARATION],
    pub(super) count: usize,
    pub(super) stride: usize,
    pub(super) fvf: u32,
}

impl Layout {
    pub(super) unsafe fn read(data: *const Element) -> Result<Self, HRESULT> {
        let mut elements = [END; MAX_DECLARATION];
        let mut stride = 0;
        for count in 0..MAX_DECLARATION {
            let ptr = data.wrapping_add(count);
            super::checked_range(ptr, 1, false)?;
            let elem = ptr.read_unaligned();
            elements[count] = elem;
            if elem.stream == 0xff {
                let mut fvf = 0;
                // Valid declarations need not have an FVF equivalent.
                if to_fvf(elements.as_ptr(), &mut fvf) < 0 {
                    fvf = 0;
                }
                return Ok(Self {
                    elements,
                    count,
                    stride,
                    fvf,
                });
            }
            if elem.stream != 0 {
                return Err(D3DERR_INVALIDCALL);
            }
            let size = TYPE_SIZE
                .get(elem.elem_type as usize)
                .ok_or(D3DERR_INVALIDCALL)?;
            stride = stride.max(elem.offset as usize + *size as usize);
        }
        Err(D3DERR_INVALIDCALL)
    }

    pub(super) unsafe fn from_fvf(fvf: u32) -> Result<Self, HRESULT> {
        let mut elements = [END; MAX_DECLARATION];
        let hr = from_fvf(fvf, elements.as_mut_ptr());
        if hr < 0 { return Err(hr); }
        Self::read(elements.as_ptr())
    }

    pub(super) fn attributes(&self) -> &[Element] {
        &self.elements[..self.count]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_layouts_roundtrip_unaligned() {
        unsafe {
            let mut buf = [0xcc; 130];
            let decl = buf.as_mut_ptr().add(1).cast::<Element>();
            let mut result = [0xcc; 6];
            let out = result.as_mut_ptr().add(1).cast::<u32>();
            for pos in [0, XYZ, XYZRHW, XYZB1, 8, 10, 12, XYZB5] {
                for last in [0, LAST_UBYTE4, LAST_COLOR] {
                    if pos == XYZB5 && last == 0 || pos < XYZB1 && last != 0 {
                        continue;
                    }
                    for tex_count in 0..=8 {
                        let mask = ((1u32 << (tex_count * 2)) - 1) << 16;
                        let fvf = pos
                            | last
                            | NORMAL
                            | PSIZE
                            | DIFFUSE
                            | SPECULAR
                            | (tex_count << 8)
                            | (0x1be4_0000 & mask);
                        assert_eq!(from_fvf(fvf, decl), S_OK);
                        assert_eq!(to_fvf(decl, out), S_OK);
                        assert_eq!(out.read_unaligned(), fvf);
                        let (count, size) = decl_stats(decl, 0);
                        assert_eq!(size, fvf_size(fvf), "FVF {fvf:x}");
                        assert_eq!(decl.add(count as usize).read_unaligned(), END);
                    }
                }
            }
            assert_eq!(
                (buf[0], buf[129], result[0], result[5]),
                (0xcc, 0xcc, 0xcc, 0xcc)
            );
        }
    }

    #[test]
    fn blend_precedence_and_invalid_layouts() {
        unsafe {
            let mut decl = [END; 16];
            let d = decl.as_mut_ptr();
            let mut fvf = 0;
            for invalid in [XYZW, XYZB5, 0xdead_beef, 9 << 8, 0x2000] {
                assert_eq!(from_fvf(invalid, d), D3DERR_INVALIDCALL);
                assert_eq!(decl[0], END);
            }
            assert_eq!(fvf_size(XYZW), 16);
            assert_eq!(fvf_size(XYZB5), 32);
            assert_eq!(fvf_size(XYZ | (8 << 8)), 76);
            assert_eq!(from_fvf(XYZB5 | LAST_UBYTE4 | LAST_COLOR, d), S_OK);
            assert_eq!(decl[1].elem_type, FLOAT4);
            assert_eq!(decl[2].offset, 28);
            assert_eq!(decl[2].elem_type, UBYTE4);
            assert_eq!(to_fvf(d, &mut fvf), S_OK);
            assert_eq!(fvf, XYZB5 | LAST_UBYTE4);
            decl[1].offset = 16;
            assert_eq!(to_fvf(decl.as_ptr(), &mut fvf), D3DERR_INVALIDCALL);
            assert_eq!(fvf, 0);
            assert_eq!(from_fvf(XYZ | NORMAL | (2 << 8), d), S_OK);
            decl[0].usage_index = 1;
            decl[1].usage_index = 1;
            assert_eq!(to_fvf(d, &mut fvf), S_OK);
            decl[3].usage_index = 0;
            assert_eq!(to_fvf(decl.as_ptr(), &mut fvf), D3DERR_INVALIDCALL);
            assert_eq!(to_fvf(std::ptr::null(), &mut fvf), D3DERR_INVALIDCALL);
            assert_eq!(decl_stats(std::ptr::null(), 0), (0, 0));
        }
    }

    #[test]
    fn declaration_stops_at_unreadable_page_even_when_unaligned() {
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let mem = libc::mmap(
                std::ptr::null_mut(),
                2 * page,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_ANON | libc::MAP_PRIVATE,
                -1,
                0,
            );
            assert_ne!(mem, libc::MAP_FAILED);
            let guard = mem.cast::<u8>().add(page);
            assert_eq!(libc::mprotect(guard.cast(), page, libc::PROT_NONE), 0);
            let mut fvf = u32::MAX;
            for offset in [0, 1, 4, 8, 9, 15] {
                let decl = guard.sub(offset).cast::<Element>();
                assert_eq!(decl_stats(decl, 0), (0, 0));
                assert_eq!(to_fvf(decl, &mut fvf), D3DERR_INVALIDCALL);
            }
            assert_eq!(from_fvf(XYZ, guard.sub(8).cast()), D3DERR_INVALIDCALL);
            assert_eq!(libc::munmap(mem, 2 * page), 0);
        }
    }

    #[test]
    fn noncontiguous_multistream_declarations() {
        let mut decl = [Element::default(); 70];
        decl[0].elem_type = FLOAT3;
        decl[1].stream = 1;
        decl[1].elem_type = 16;
        decl[1].offset = 12;
        decl[2].elem_type = 0xfe;
        decl[2].offset = u16::MAX;
        decl[69] = END;
        unsafe {
            assert_eq!(decl_stats(decl.as_ptr(), 0), (69, 12));
            assert_eq!(decl_stats(decl.as_ptr(), 1), (69, 20));
            assert_eq!(decl_stats(decl.as_ptr(), 2), (69, 0));
        }
    }
}
