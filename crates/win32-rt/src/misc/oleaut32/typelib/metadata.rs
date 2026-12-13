//! ITypeLib2 and ITypeInfo2 metadata, including custom VARIANT ownership.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.c and include/oaidl.idl.
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Subject {
    Library,
    Type(usize),
    Function(usize, usize),
    Parameter(usize, usize, usize),
    Variable(usize, usize),
    Implemented(usize, usize),
}

// Older Automation descriptor fields can be attached to a live type
// description even though the MSFT and SLTG file formats do not carry them.
// Each revision owns its data independently of the caller's buffers.
#[derive(Clone, Default)]
pub(super) struct Attached {
    pub(super) schema: Text,
    pub(super) mops: Option<Arc<[u8]>>,
    pub(super) scodes: Arc<[i32]>,
    pub(super) idl: u16,
}

impl Attached {
    pub(super) fn is_empty(&self) -> bool {
        self.schema.is_none() && self.mops.is_none() && self.scodes.is_empty() && self.idl == 0
    }
}

#[derive(Clone, Default)]
pub(super) struct Metadata {
    pub(super) attached: HashMap<Subject, Attached>,
    pub(super) help_dll: Text,
    pub(super) help_context: HashMap<Subject, u32>,
    pub(super) custom: HashMap<Subject, Vec<(Guid, u32)>>,
    pub(super) statistics: Option<(u32, u32)>,
}

impl Metadata {
    // Help string contexts are independent of the help file contexts
    // returned by ITypeInfo::GetDocumentation.
    pub(super) fn set_context(&mut self, subject: Subject, context: u32) {
        if context == 0 {
            self.help_context.remove(&subject);
        } else {
            self.help_context.insert(subject, context);
        }
    }
}

impl Info {
    fn method_subject(&self, index: u32) -> Option<(&Library, Subject)> {
        let (ty, method) = self.func_position(index)?;
        Some((ty.library, Subject::Function(ty.index, method)))
    }

    fn parameter_subject(&self, index: u32, argument: u32) -> Option<(&Library, Subject)> {
        let (ty, method) = self.func_position(index)?;
        let Detail::Function { params, .. } = &ty.ty().members[method].detail else {
            return None;
        };
        params.get(argument as usize)?;
        Some((
            ty.library,
            Subject::Parameter(ty.index, method, argument as usize),
        ))
    }

    fn variable_subject(&self, index: u32) -> Option<Subject> {
        (index < self.ty().attr.vars as u32)
            .then_some(Subject::Variable(self.index, index as usize))
    }

    fn implemented_subject(&self, index: u32) -> Option<Subject> {
        (index < self.ty().attr.impl_types as u32)
            .then_some(Subject::Implemented(self.index, index as usize))
    }
}

impl Library {
    fn name_stats(&self) -> (u32, u32) {
        if let Some(stats) = self.metadata.statistics {
            return stats;
        }
        // A library made by CreateDispTypeInfo has no serialized name table.
        let mut names = HashSet::new();
        names.extend(self.doc.name.as_deref());
        for ty in &self.types {
            names.extend(ty.doc.name.as_deref());
            for member in &ty.members {
                names.extend(member.doc.name.as_deref());
                if let Detail::Function { params, .. } = &member.detail {
                    names.extend(params.iter().filter_map(|p| p.name.as_deref()));
                }
            }
        }
        (
            names.len() as u32,
            names
                .iter()
                .map(|name| name.encode_utf16().count() as u32)
                .sum(),
        )
    }

    unsafe fn help(
        &self,
        subject: Subject,
        doc: &Documentation,
        text: *mut *mut u16,
        context: *mut u32,
        dll: *mut *mut u16,
    ) -> HRESULT {
        // Use the inline documentation as Wine does. A resource DLL is
        // reported to the caller, never loaded while querying metadata.
        if !optional_output(context) {
            return E_INVALIDARG;
        }
        let hr = write_texts(&[
            (text, doc.description.as_deref()),
            (dll, self.metadata.help_dll.as_deref()),
        ]);
        if hr >= 0 && !context.is_null() {
            context.write_unaligned(*self.metadata.help_context.get(&subject).unwrap_or(&0));
        }
        hr
    }

    unsafe fn custom_value(
        &self,
        subject: Option<Subject>,
        id: *const Guid,
        out: *mut u8,
    ) -> HRESULT {
        if !readable(id, 1) || !writable(out, 24) {
            return E_INVALIDARG;
        }
        let id = id.read_unaligned();
        let Some(subject) = subject else {
            return TYPE_E_ELEMENTNOTFOUND;
        };
        let value = self
            .metadata
            .custom
            .get(&subject)
            .and_then(|items| items.iter().find(|(guid, _)| *guid == id));
        let mut storage = DescriptorStorage::default();
        let value = match value {
            Some(&(_, code)) => match storage.constant(self, code) {
                Ok(value) => value,
                Err(hr) => return hr,
            },
            None if matches!(subject, Subject::Type(_) | Subject::Function(_, _)) => [0; 3],
            None => return TYPE_E_ELEMENTNOTFOUND,
        };
        out.cast::<[u64; 3]>().write_unaligned(value);
        storage.strings.clear(); // BSTR ownership transferred to the caller.
        S_OK
    }

    unsafe fn custom_values(&self, subject: Option<Subject>, out: *mut u8) -> HRESULT {
        if !writable(out, 16) {
            return E_INVALIDARG;
        }
        let Some(subject) = subject else {
            return TYPE_E_ELEMENTNOTFOUND;
        };
        let items = self
            .metadata
            .custom
            .get(&subject)
            .map_or(&[][..], Vec::as_slice);
        // Win64 CUSTDATA contains a count and an aligned CUSTDATAITEM*.
        // Each item is a 16-byte GUID followed by a 24-byte VARIANT.
        let buf = if items.is_empty() {
            null_mut()
        } else {
            let mem = CoTaskMemAlloc(items.len() * 40);
            if mem.is_null() {
                return E_OUTOFMEMORY;
            }
            mem.cast::<u8>()
        };
        let mut storage = DescriptorStorage::default();
        for (i, &(guid, code)) in items.iter().enumerate() {
            let value = match storage.constant(self, code) {
                Ok(value) => value,
                Err(hr) => {
                    CoTaskMemFree(buf.cast());
                    return hr;
                }
            };
            let item = buf.add(40 * i);
            item.cast::<Guid>().write_unaligned(guid);
            item.add(16).cast::<[u64; 3]>().write_unaligned(value);
        }
        out.cast::<u32>().write_unaligned(items.len() as u32);
        out.add(8).cast::<*mut u8>().write_unaligned(buf);
        storage.strings.clear(); // ClearCustData releases these and the array.
        S_OK
    }
}

pub(super) unsafe extern "win64" fn lib_custom(
    this: *mut Lib,
    id: *const Guid,
    out: *mut u8,
) -> HRESULT {
    ComObj::inner(this).custom_value(Some(Subject::Library), id, out)
}

pub(super) unsafe extern "win64" fn lib_statistics(
    this: *mut Lib,
    names: *mut u32,
    characters: *mut u32,
) -> HRESULT {
    if !optional_output(names) || !optional_output(characters) {
        return E_INVALIDARG;
    }
    let (count, length) = ComObj::inner(this).name_stats();
    if !names.is_null() {
        names.write_unaligned(count);
    }
    if !characters.is_null() {
        characters.write_unaligned(length);
    }
    S_OK
}

pub(super) unsafe extern "win64" fn lib_help(
    this: *mut Lib,
    index: i32,
    _lcid: u32,
    text: *mut *mut u16,
    context: *mut u32,
    dll: *mut *mut u16,
) -> HRESULT {
    let lib = ComObj::inner(this);
    if index == -1 {
        lib.help(Subject::Library, &lib.doc, text, context, dll)
    } else if let Some(ty) = lib.types.get(index as usize) {
        lib.help(Subject::Type(index as usize), &ty.doc, text, context, dll)
    } else {
        TYPE_E_ELEMENTNOTFOUND
    }
}

pub(super) unsafe extern "win64" fn lib_all(this: *mut Lib, out: *mut u8) -> HRESULT {
    ComObj::inner(this).custom_values(Some(Subject::Library), out)
}

pub(super) unsafe extern "win64" fn info_kind(this: *mut Info, out: *mut u32) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned((*this).kind());
    S_OK
}

pub(super) unsafe extern "win64" fn info_type_flags(this: *mut Info, out: *mut u32) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    out.write_unaligned((*this).ty().attr.flags as u32);
    S_OK
}

pub(super) unsafe extern "win64" fn info_func_index(
    this: *mut Info,
    id: i32,
    invoke: u32,
    out: *mut u32,
) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    let info = &*this;
    let mut end = if info.kind() == TKIND_DISPATCH {
        info.dispatch_count() as usize
    } else {
        info.ty().attr.funcs as usize
    };
    for ty in info.hierarchy() {
        let Some(start) = end.checked_sub(ty.attr.funcs as usize) else {
            break;
        };
        for (i, member) in ty.members.iter().take(ty.attr.funcs as usize).enumerate() {
            if id == member.id
                && matches!(member.detail, Detail::Function { invoke: kind, .. } if kind & invoke != 0)
            {
                out.write_unaligned((start + i) as u32);
                return S_OK;
            }
        }
        if start == 0 {
            break;
        }
        end = start;
    }
    TYPE_E_ELEMENTNOTFOUND
}

pub(super) unsafe extern "win64" fn info_var_index(
    this: *mut Info,
    id: i32,
    out: *mut u32,
) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    let ty = (*this).ty();
    let mut vars = ty.members.iter().skip(ty.attr.funcs as usize);
    if let Some(index) = vars.position(|member| member.id == id) {
        out.write_unaligned(index as u32);
        S_OK
    } else {
        TYPE_E_ELEMENTNOTFOUND
    }
}

pub(super) unsafe extern "win64" fn info_custom(
    this: *mut Info,
    id: *const Guid,
    out: *mut u8,
) -> HRESULT {
    let info = &*this;
    info.library()
        .custom_value(Some(Subject::Type(info.index)), id, out)
}

pub(super) unsafe extern "win64" fn info_func_custom(
    this: *mut Info,
    index: u32,
    id: *const Guid,
    out: *mut u8,
) -> HRESULT {
    let info = &*this;
    let Some((lib, subject)) = info.method_subject(index) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    lib.custom_value(Some(subject), id, out)
}

pub(super) unsafe extern "win64" fn info_param_custom(
    this: *mut Info,
    index: u32,
    arg: u32,
    id: *const Guid,
    out: *mut u8,
) -> HRESULT {
    let info = &*this;
    let Some((lib, subject)) = info.parameter_subject(index, arg) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    lib.custom_value(Some(subject), id, out)
}

pub(super) unsafe extern "win64" fn info_var_custom(
    this: *mut Info,
    index: u32,
    id: *const Guid,
    out: *mut u8,
) -> HRESULT {
    let info = &*this;
    info.library()
        .custom_value(info.variable_subject(index), id, out)
}

pub(super) unsafe extern "win64" fn info_impl_custom(
    this: *mut Info,
    index: u32,
    id: *const Guid,
    out: *mut u8,
) -> HRESULT {
    let info = &*this;
    info.library()
        .custom_value(info.implemented_subject(index), id, out)
}

pub(super) unsafe extern "win64" fn info_help(
    this: *mut Info,
    id: i32,
    _lcid: u32,
    text: *mut *mut u16,
    context: *mut u32,
    dll: *mut *mut u16,
) -> HRESULT {
    let info = &*this;
    let lib = info.library();
    if id == -1 {
        return lib.help(
            Subject::Type(info.index),
            &info.ty().doc,
            text,
            context,
            dll,
        );
    }
    for entry in info.hierarchy_entries() {
        let index = entry.index;
        let ty = entry.ty();
        if let Some((i, member)) = ty.members.iter().enumerate().find(|(_, m)| m.id == id) {
            let owner = if i < ty.attr.funcs as usize {
                Subject::Function(index, i)
            } else {
                Subject::Variable(index, i - ty.attr.funcs as usize)
            };
            return entry.library.help(owner, &member.doc, text, context, dll);
        }
    }
    TYPE_E_ELEMENTNOTFOUND
}

pub(super) unsafe extern "win64" fn info_all(this: *mut Info, out: *mut u8) -> HRESULT {
    let info = &*this;
    info.library()
        .custom_values(Some(Subject::Type(info.index)), out)
}

pub(super) unsafe extern "win64" fn info_all_func(
    this: *mut Info,
    index: u32,
    out: *mut u8,
) -> HRESULT {
    let info = &*this;
    let Some((lib, subject)) = info.method_subject(index) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    lib.custom_values(Some(subject), out)
}

pub(super) unsafe extern "win64" fn info_all_param(
    this: *mut Info,
    index: u32,
    arg: u32,
    out: *mut u8,
) -> HRESULT {
    let info = &*this;
    let Some((lib, subject)) = info.parameter_subject(index, arg) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    lib.custom_values(Some(subject), out)
}

pub(super) unsafe extern "win64" fn info_all_var(
    this: *mut Info,
    index: u32,
    out: *mut u8,
) -> HRESULT {
    let info = &*this;
    info.library()
        .custom_values(info.variable_subject(index), out)
}

pub(super) unsafe extern "win64" fn info_all_impl(
    this: *mut Info,
    index: u32,
    out: *mut u8,
) -> HRESULT {
    let info = &*this;
    info.library()
        .custom_values(info.implemented_subject(index), out)
}
