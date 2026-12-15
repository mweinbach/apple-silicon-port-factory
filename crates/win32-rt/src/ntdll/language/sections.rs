//! Read-only NLS views. NtGetNlsSectionPtr follows Wine 12.0-rc2
//! dlls/ntdll/unix/env.c and unix_private.h, using only the guest VFS
//! and our own NLS data. No dependency on a host Windows or Wine install.
//! Copyright Alexandre Julliard and the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::{
    user_security::ntstatus, STATUS_NO_MEMORY, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_UNSUCCESSFUL,
};
use super::{locale, pages};
use crate::kernel32::{file, memory, threads::CloseHandle};
use crate::strings::to_wide_z;
use crate::types::*;
use std::ptr::null_mut;

const INVALID_PARAMETER_1: NTSTATUS = 0xc000_00efu32 as i32;
const MAP_WRITE: u32 = 2;
const MAP_READ: u32 = 4;
const MAX_SECTION: usize = 32 * 1024 * 1024;

pub(super) enum Section {
    Locale,
    Sort,
    Case,
    CodePage(u32),
    Normalization(&'static str),
}

impl Section {
    pub(super) fn from_type(kind: u32, id: u32) -> Result<Self, NTSTATUS> {
        match (kind, id) {
            (9, 0) => Ok(Self::Sort),
            (10, 0) => Ok(Self::Case),
            (10, _) => Err(STATUS_UNSUCCESSFUL),
            (11, _) => Ok(Self::CodePage(id)),
            (12, _) => Ok(Self::Normalization(match id {
                1 => "normnfc",
                2 => "normnfd",
                5 => "normnfkc",
                6 => "normnfkd",
                13 => "normidna",
                _ => return Err(STATUS_OBJECT_NAME_NOT_FOUND),
            })),
            _ => Err(INVALID_PARAMETER_1),
        }
    }

    fn path(&self) -> String {
        let name = match self {
            Self::Locale => "locale".into(),
            Self::Sort => return r"C:\Windows\Globalization\Sorting\sortdefault.nls".into(),
            Self::Case => "l_intl".into(),
            Self::CodePage(id) => format!("c_{id:03}"),
            Self::Normalization(name) => name.to_string(),
        };
        format!(r"C:\Windows\System32\{name}.nls")
    }

    unsafe fn backing(&self) -> Result<Handle, NTSTATUS> {
        let name = to_wide_z(&self.path());
        let file = file::CreateFileW(name.as_ptr(), 0x8000_0000, 1, null_mut(), 3, 0, null_mut());
        if file != INVALID_HANDLE_VALUE && !file.is_null() {
            let file = Handle(file);
            let mut length = 0;
            if file::GetFileSizeEx(file.0, &mut length) == FALSE {
                return Err(last_status());
            }
            if length <= 0 || length > MAX_SECTION as i64 {
                return Err(STATUS_UNSUCCESSFUL);
            }
            return Handle::section(file.0, memory::PAGE_READONLY, 0);
        }
        // A denied or locked file is not an invitation to replace its data.
        if !matches!(crate::teb::last_error(), 2 | 3) {
            return Err(last_status());
        }
        match self {
            Self::Locale => Handle::from_bytes(locale::data()?),
            Self::Case => Handle::from_bytes(pages::case_map()),
            Self::CodePage(id) => Handle::from_bytes(&pages::code_page(*id)?),
            Self::Normalization(_) | Self::Sort => Err(STATUS_OBJECT_NAME_NOT_FOUND),
        }
    }

    pub(super) unsafe fn map(&self) -> Result<View, NTSTATUS> {
        let backing = self.backing()?;
        let size = file::mapping_size(backing.0).ok_or(STATUS_UNSUCCESSFUL)? as usize;
        let addr = file::MapViewOfFile(backing.0, MAP_READ, 0, 0, 0);
        if addr.is_null() {
            return Err(last_status());
        }
        let base = addr as usize;
        let Some(generation) = memory::allocation_generation(base) else {
            file::UnmapViewOfFile(addr);
            return Err(STATUS_UNSUCCESSFUL);
        };
        Ok(View {
            base,
            size: size.next_multiple_of(4096),
            generation,
            identity: file::mapped_file_identity_at(base),
        })
    }
}

fn last_status() -> NTSTATUS {
    match crate::teb::last_error() {
        0 => STATUS_UNSUCCESSFUL,
        code => ntstatus(code),
    }
}

struct Handle(HANDLE);

impl Handle {
    unsafe fn section(file: HANDLE, protect: u32, size: u64) -> Result<Self, NTSTATUS> {
        let h = file::create_mapping(file, protect, size, None);
        if h.is_null() {
            Err(last_status())
        } else {
            Ok(Self(h))
        }
    }

    unsafe fn from_bytes(bytes: &[u8]) -> Result<Self, NTSTATUS> {
        if bytes.is_empty() || bytes.len() > MAX_SECTION {
            return Err(STATUS_NO_MEMORY);
        }
        let length = bytes.len().next_multiple_of(4096);
        let section = Self::section(INVALID_HANDLE_VALUE, memory::PAGE_READWRITE, length as u64)?;
        let init = file::MapViewOfFile(section.0, MAP_WRITE, 0, 0, 0);
        if init.is_null() {
            return Err(last_status());
        }
        let copied = memory::write_guest_io_bytes(init.cast(), bytes);
        let closed = file::UnmapViewOfFile(init);
        if copied.is_err() || closed == FALSE {
            return Err(STATUS_UNSUCCESSFUL);
        }
        Ok(section)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

#[derive(Clone, Copy)]
pub(super) struct View {
    pub base: usize,
    pub size: usize,
    pub(super) generation: u64,
    identity: Option<(u64, u64)>,
}

impl View {
    pub(super) fn generated(self) -> bool {
        self.identity.is_none() && file::mapped_file_path_at(self.base) == Some(None)
    }

    pub(super) fn live(self) -> bool {
        memory::allocation_generation(self.base) == Some(self.generation)
            && file::mapped_file_path_at(self.base).is_some()
            && file::mapped_file_identity_at(self.base) == self.identity
            && memory::inaccessible(self.base, 32, false).is_none()
    }

    pub(super) unsafe fn discard(self) {
        file::UnmapViewOfFile(self.base as *const _);
    }
}
