//! vkd3d-shader 2.2 code ownership and DXBC framing. Contracts from Wine
//! 12 libs/vkd3d/libs/vkd3d-shader/{dxbc,vkd3d_shader_main}.c, LGPL-2.1-or-later.
//! Section descriptors borrow their payloads from the original guest code.
//! Only memory handed out by this provider is released by its free functions.
use super::*;
use dxil_metal::dxbc::{self, Container};
use std::any::Any;
use std::collections::HashMap;
use std::ffi::CString;
use std::sync::{LazyLock, Mutex};

pub(super) const BAD_ARGUMENT: i32 = -3;
pub(super) const BAD_SHADER: i32 = -4;
pub(super) const UNSUPPORTED: i32 = -5;
pub(super) const NO_MEMORY: i32 = -2;

static ALLOCATIONS: LazyLock<Mutex<HashMap<usize, Box<dyn Any + Send>>>> =
    LazyLock::new(Default::default);

pub(super) fn keep<T: Send + 'static>(addr: usize, storage: T) {
    if addr != 0 {
        ALLOCATIONS.lock().unwrap().insert(addr, Box::new(storage));
    }
}
pub(super) fn dispose<T: Send + 'static>(addr: usize) {
    let mut allocations = ALLOCATIONS.lock().unwrap();
    if allocations.get(&addr).is_some_and(|v| v.is::<T>()) {
        allocations.remove(&addr);
    }
}
pub(super) unsafe fn messages_start(msg: usize) -> bool {
    if msg != 0 && !output::<usize>(msg) {
        return false;
    }
    write(msg, 0usize);
    true
}
pub(super) unsafe fn message(msg: usize, e: i32, text: impl AsRef<str>) -> i32 {
    if msg != 0 && output::<usize>(msg) {
        let owned = CString::new(text.as_ref().replace('\0', " ")).unwrap();
        let key = owned.as_ptr() as usize;
        keep(key, owned);
        write(msg, key);
    }
    e
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Code {
    pub addr: usize,
    pub len: usize,
}
impl Code {
    pub(super) unsafe fn bytes<'a>(&self) -> Option<&'a [u8]> {
        if self.len == 0 {
            return Some(&[]);
        }
        if self.len > u32::MAX as usize || !valid(self.addr, self.len, false) {
            return None;
        }
        Some(std::slice::from_raw_parts(self.addr as *const u8, self.len))
    }
}
pub(super) unsafe fn publish_code(dst: usize, mut bytes: Vec<u8>, nul: bool) -> i32 {
    if !output::<Code>(dst) {
        return BAD_ARGUMENT;
    }
    let len = bytes.len();
    if nul {
        bytes.push(0);
    }
    let addr = if bytes.is_empty() {
        0
    } else {
        bytes.as_ptr() as usize
    };
    keep(addr, bytes);
    write(dst, Code { addr, len });
    S_OK
}
pub unsafe extern "win64" fn vkd3d_shader_free_messages(messages: usize) {
    dispose::<CString>(messages);
}
pub unsafe extern "win64" fn vkd3d_shader_free_shader_code(code: usize) {
    if let Some(c) = read::<Code>(code) {
        dispose::<Vec<u8>>(c.addr);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Section {
    pub tag: [u8; 4],
    pub data: Code,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct DxbcDesc {
    pub tag: [u8; 4],
    pub checksum: [u8; 16],
    pub version: u32,
    pub size: usize,
    pub count: usize,
    pub sections: usize,
}
const _: () =
    assert!(std::mem::size_of::<Section>() == 24 && std::mem::size_of::<DxbcDesc>() == 48);

pub(super) fn container(bytes: &[u8], flags: u32) -> Result<Container<'_>, &'static str> {
    if bytes.len() < 32 || bytes.get(..4) != Some(b"DXBC") {
        return Err("Invalid DXBC header.");
    }
    if bytes[20..24] != 1u32.to_le_bytes() {
        return Err("Unsupported DXBC version.");
    }
    if u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize != bytes.len() {
        return Err("Invalid DXBC size.");
    }
    let c = Container::parse(bytes).map_err(|_| "Invalid DXBC section bounds.")?;
    if flags & 1 == 0 && !dxbc::verify_checksum(bytes) {
        return Err("Invalid DXBC checksum.");
    }
    Ok(c)
}

pub unsafe extern "win64" fn vkd3d_shader_parse_dxbc(
    code: usize,
    flags: u32,
    dst: usize,
    messages: usize,
) -> i32 {
    if !messages_start(messages) || !output::<DxbcDesc>(dst) {
        return BAD_ARGUMENT;
    }
    let Some(bytes) = read::<Code>(code).and_then(|v| v.bytes()) else {
        return BAD_ARGUMENT;
    };
    let c = match container(bytes, flags) {
        Ok(c) => c,
        Err(e) => return message(messages, BAD_ARGUMENT, e),
    };
    let sections = c
        .parts
        .iter()
        .map(|p| Section {
            tag: p.fourcc,
            data: Code {
                addr: p.data.as_ptr() as usize,
                len: p.data.len(),
            },
        })
        .collect::<Vec<_>>();
    let desc = DxbcDesc {
        tag: *b"DXBC",
        checksum: c.digest,
        version: 1,
        size: bytes.len(),
        count: sections.len(),
        sections: if sections.is_empty() {
            0
        } else {
            sections.as_ptr() as usize
        },
    };
    keep(desc.sections, sections);
    write(dst, desc);
    S_OK
}
pub unsafe extern "win64" fn vkd3d_shader_free_dxbc(desc: usize) {
    if let Some(d) = read::<DxbcDesc>(desc) {
        dispose::<Vec<Section>>(d.sections);
    }
}

pub unsafe extern "win64" fn vkd3d_shader_serialize_dxbc(
    count: usize,
    sections: usize,
    dst: usize,
    messages: usize,
) -> i32 {
    if !messages_start(messages) || !output::<Code>(dst) || count > 1024 {
        return BAD_ARGUMENT;
    }
    let Some(sections) = array::<Section>(sections, count as u32, 1024) else {
        return BAD_ARGUMENT;
    };
    let header = 32 + 4 * count;
    let mut total = header;
    for section in &sections {
        if section.data.len > u32::MAX as usize
            || !valid(section.data.addr, section.data.len, false)
        {
            return BAD_ARGUMENT;
        }
        total = total.next_multiple_of(4) + 8 + section.data.len;
        if total > u32::MAX as usize {
            return NO_MEMORY;
        }
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(total).is_err() {
        return NO_MEMORY;
    }
    bytes.resize(header, 0u8);
    bytes[..4].copy_from_slice(b"DXBC");
    bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
    bytes[24..28].copy_from_slice(&(total as u32).to_le_bytes());
    bytes[28..32].copy_from_slice(&(count as u32).to_le_bytes());
    for (i, section) in sections.iter().enumerate() {
        let off = bytes.len().next_multiple_of(4);
        bytes.resize(off, 0);
        bytes[32 + 4 * i..36 + 4 * i].copy_from_slice(&(off as u32).to_le_bytes());
        bytes.extend_from_slice(&section.tag);
        bytes.extend_from_slice(&(section.data.len as u32).to_le_bytes());
        let Some(payload) = section.data.bytes() else {
            return BAD_ARGUMENT;
        };
        bytes.extend_from_slice(payload);
    }
    if dxbc::sign_container(&mut bytes).is_err() {
        return BAD_ARGUMENT;
    }
    publish_code(dst, bytes, false)
}

pub unsafe extern "win64" fn vkd3d_shader_get_version(major: usize, minor: usize) -> usize {
    // Version and VCS suffix from the pinned config.h and vkd3d_version.h.
    write(major, 2u32);
    write(minor, 2u32);
    b"vkd3d-shader 2.2 (Wine bundled)\0".as_ptr() as usize
}
