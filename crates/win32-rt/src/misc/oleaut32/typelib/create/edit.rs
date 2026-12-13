//! ICreateTypeLib2 and ICreateTypeInfo2 edit operations.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.{c,h} and include/oaidl.idl.
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const TYPE_E_AMBIGUOUSNAME: HRESULT = 0x8002_802cu32 as i32;

impl Library {
    pub(super) fn known_reference(&self, href: u32) -> bool {
        if href & 1 == 0 {
            return self.local_ref(href).is_some();
        }
        let offset = (href & !3) as usize;
        offset % 12 == 0 && offset / 12 < self.imports.len()
    }

    fn subject(&self, owner: usize) -> Subject {
        if owner == usize::MAX {
            Subject::Library
        } else {
            Subject::Type(owner)
        }
    }

    fn check_subject(&self, subject: Subject) -> Hr<()> {
        let valid = match subject {
            Subject::Library => true,
            Subject::Type(i) => i < self.types.len(),
            Subject::Function(i, f) => f < self.types[i].attr.funcs as usize,
            Subject::Variable(i, v) => v < self.types[i].attr.vars as usize,
            Subject::Implemented(i, j) => j < self.types[i].implemented.len(),
            Subject::Parameter(i, f, p) => {
                matches!(self.types[i].members.get(f),
                    Some(Member { detail: Detail::Function { params, .. }, .. }) if p < params.len())
            }
        };
        if valid {
            Ok(())
        } else {
            Err(TYPE_E_ELEMENTNOTFOUND)
        }
    }

    fn documentation(&mut self, subject: Subject) -> Hr<&mut Documentation> {
        self.check_subject(subject)?;
        match subject {
            Subject::Library => Ok(&mut self.doc),
            Subject::Type(i) => Ok(&mut self.types[i].doc),
            Subject::Function(i, f) => Ok(&mut self.types[i].members[f].doc),
            Subject::Variable(i, v) => {
                let position = self.types[i].attr.funcs as usize + v;
                Ok(&mut self.types[i].members[position].doc)
            }
            _ => Err(E_INVALIDARG),
        }
    }
}

pub(super) unsafe fn text(p: *const u16) -> Hr<Arc<str>> {
    guest_text(p).map(Arc::from)
}

pub(super) unsafe fn identifier(p: *const u16) -> Hr<Arc<str>> {
    let name = text(p)?;
    if name.is_empty() {
        return Err(E_INVALIDARG);
    }
    if name.len() > u8::MAX as usize {
        return Err(TYPE_E_SIZETOOBIG);
    }
    Ok(name)
}

pub(super) unsafe extern "win64" fn set_name(this: *mut View, name: *const u16) -> HRESULT {
    (*this).modify(|draft, i| {
        let name = identifier(name)?;
        let lib = &mut draft.image;
        if i != usize::MAX
            && lib
                .types
                .iter()
                .enumerate()
                .any(|(j, ty)| j != i && matches_name(&ty.doc.name, &name))
        {
            return Err(TYPE_E_NAMECONFLICT);
        }
        lib.documentation(lib.subject(i))?.name = Some(name);
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_version(
    this: *mut View,
    major: u16,
    minor: u16,
) -> HRESULT {
    (*this).modify(|draft, i| {
        let lib = &mut draft.image;
        if i == usize::MAX {
            lib.attr.major = major;
            lib.attr.minor = minor;
        } else {
            lib.types[i].attr.major = major;
            lib.types[i].attr.minor = minor;
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_guid(this: *mut View, id: *const Guid) -> HRESULT {
    if !readable(id, 1) {
        return E_INVALIDARG;
    }
    let id = id.read_unaligned();
    (*this).modify(|draft, i| {
        let lib = &mut draft.image;
        if i == usize::MAX {
            lib.attr.guid = id;
        } else {
            if id != Guid::ZERO
                && lib
                    .types
                    .iter()
                    .enumerate()
                    .any(|(j, ty)| j != i && ty.attr.guid == id)
            {
                return Err(TYPE_E_DUPLICATEID);
            }
            let ty = &mut lib.types[i];
            if id == IID_DISPATCH {
                lib.dispatch_ref = ty.href;
            } else if ty.href == lib.dispatch_ref {
                lib.dispatch_ref = u32::MAX;
            }
            ty.attr.guid = id;
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_doc(this: *mut View, doc: *const u16) -> HRESULT {
    (*this).modify(|draft, i| {
        let lib = &mut draft.image;
        lib.documentation(lib.subject(i))?.description = Some(text(doc)?);
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_help_file(this: *mut View, file: *const u16) -> HRESULT {
    (*this).modify(|draft, _| {
        draft.image.help_file = Some(text(file)?);
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_help_dll(this: *mut View, file: *const u16) -> HRESULT {
    (*this).modify(|draft, _| {
        draft.image.metadata.help_dll = Some(text(file)?);
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_help_context(this: *mut View, context: u32) -> HRESULT {
    (*this).modify(|draft, i| {
        let lib = &mut draft.image;
        lib.documentation(lib.subject(i))?.context = context;
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_lcid(this: *mut View, lcid: u32) -> HRESULT {
    (*this).modify(|draft, _| {
        draft.image.attr.lcid = lcid;
        for ty in &mut draft.image.types {
            ty.attr.lcid = lcid;
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_lib_flags(this: *mut View, flags: u32) -> HRESULT {
    (*this).modify(|draft, _| {
        draft.image.attr.flags = flags as u16;
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_type_flags(this: *mut View, flags: u32) -> HRESULT {
    if flags & TYPEFLAG_FDUAL as u32 != 0 && (*this).edit().draft.image.dispatch_ref == u32::MAX {
        let mut lib = null_mut();
        let hr = LoadTypeLibEx(to_wide_z("stdole2.tlb").as_ptr(), 2, &mut lib);
        if hr < 0 {
            return hr;
        }
        let Some(lib) = ComPtr::from_raw(lib) else {
            return E_FAIL;
        };
        let mut dispatch = null_mut();
        if let Err(hr) = call_hr(
            lib.as_ptr(),
            6,
            &[
                &IID_DISPATCH as *const Guid as u64,
                &raw mut dispatch as u64,
            ],
        ) {
            return hr;
        }
        let Some(dispatch) = ComPtr::from_raw(dispatch) else {
            return E_FAIL;
        };
        let mut href = 0u32;
        let hr = add_reference(this, dispatch.as_ptr(), &mut href);
        if hr < 0 {
            return hr;
        }
    }
    (*this).modify(|draft, i| {
        draft.image.types[i].attr.flags = flags as u16;
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_alignment(this: *mut View, alignment: u16) -> HRESULT {
    if !matches!(alignment, 1 | 2 | 4 | 8 | 16) {
        return E_INVALIDARG;
    }
    (*this).modify(|draft, i| {
        draft.packing[i] = alignment;
        draft.image.types[i].attr.alignment = alignment;
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_alias(this: *mut View, ty: *const TypeDesc) -> HRESULT {
    (*this).modify(|draft, i| {
        encode::check(ty, 1)?;
        let lib = &mut draft.image;
        if lib.types[i].attr.kind != TKIND_ALIAS {
            return Err(TYPE_E_BADMODULEKIND);
        }
        lib.types[i].data =
            encode::capture(lib, |writer| writer.descriptor(ty.read_unaligned(), 0))?;
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_schema(this: *mut View, schema: *const u16) -> HRESULT {
    (*this).modify(|draft, i| {
        let schema = text(schema)?;
        let data = draft
            .image
            .metadata
            .attached
            .entry(Subject::Type(i))
            .or_default();
        data.schema = (!schema.is_empty()).then_some(schema);
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_mops(
    this: *mut View,
    index: u32,
    value: *const u16,
) -> HRESULT {
    (*this).modify(|draft, i| {
        let subject = Subject::Function(i, index as usize);
        draft.image.check_subject(subject)?;
        // MOPS is a BSTR and may contain zeroes. Preserve its byte length
        // and never bind an ITypeInfo to storage owned by its caller.
        let bytes = if value.is_null() {
            None
        } else {
            let prefix = value.cast::<u8>().wrapping_sub(4).cast::<u32>();
            encode::check(prefix, 1)?;
            let len = prefix.read_unaligned() as usize;
            if len > 16 * 1024 * 1024 {
                return Err(TYPE_E_SIZETOOBIG);
            }
            encode::check(value.cast::<u8>(), len)?;
            Some(Arc::from(std::slice::from_raw_parts(
                value.cast::<u8>(),
                len,
            )))
        };
        draft
            .image
            .metadata
            .attached
            .entry(subject)
            .or_default()
            .mops = bytes;
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_idl(this: *mut View, idl: *const TypeDesc) -> HRESULT {
    if encode::check(idl, 1).is_err() {
        return E_INVALIDARG;
    }
    let idl = idl.read_unaligned();
    if idl.value != 0 || idl.vt & !0x0f != 0 {
        return E_INVALIDARG;
    }
    (*this).modify(|draft, i| {
        draft.image.types[i].attr.idl = idl;
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn layout(this: *mut View) -> HRESULT {
    (*this).revision().map_or_else(|hr| hr, |_| S_OK)
}

pub(super) unsafe extern "win64" fn invalidate(this: *mut View) -> HRESULT {
    let old = (*this).edit().revision.take();
    drop(old);
    S_OK
}

impl Library {
    fn descriptor_uses(&self, mut code: u32, href: u32) -> Hr<bool> {
        for _ in 0..=32 {
            if code & 0x8000_0000 != 0 {
                return Ok(false);
            }
            let vt = word(&self.descriptors, code as usize).ok_or(TYPE_E_INVDATAREAD)?;
            let data = dword(&self.descriptors, code as usize + 4).ok_or(TYPE_E_INVDATAREAD)?;
            match vt {
                26 | 27 => code = data,
                28 => code = dword(&self.arrays, data as usize).ok_or(TYPE_E_INVDATAREAD)?,
                29 => return Ok(data & 1 == 0 && data & !3 == href),
                _ => return Err(TYPE_E_INVDATAREAD),
            }
        }
        Err(TYPE_E_CIRCULARTYPE)
    }

    fn referenced_elsewhere(&self, index: usize) -> Hr<bool> {
        let href = self.types[index].href;
        for (i, ty) in self.types.iter().enumerate() {
            if i == index {
                continue;
            }
            if ty
                .implemented
                .iter()
                .any(|&(other, _)| other & 1 == 0 && other & !3 == href)
                || (ty.attr.kind == TKIND_ALIAS && self.descriptor_uses(ty.data, href)?)
            {
                return Ok(true);
            }
            for member in &ty.members {
                if self.descriptor_uses(member.ty, href)? {
                    return Ok(true);
                }
                if let Detail::Function { params, .. } = &member.detail {
                    for param in params {
                        if self.descriptor_uses(param.ty, href)? {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    // Deletion preserves identifiers in the live library. Translate only the
    // isolated serialization snapshot to contiguous MSFT type offsets.
    pub(super) fn compact_references(&mut self) {
        if self
            .types
            .iter()
            .enumerate()
            .all(|(i, ty)| ty.href == (i * INFO_SIZE) as u32)
        {
            return;
        }
        let offsets: HashMap<_, _> = self
            .types
            .iter_mut()
            .enumerate()
            .map(|(i, ty)| {
                let old = ty.href;
                ty.href = (i * INFO_SIZE) as u32;
                (old, ty.href)
            })
            .collect();
        let translate = |href: u32| {
            if href & 1 != 0 {
                href
            } else {
                offsets
                    .get(&(href & !3))
                    .map_or(u32::MAX, |value| value | (href & 3))
            }
        };
        self.dispatch_ref = translate(self.dispatch_ref);
        for ty in &mut self.types {
            for (href, _) in &mut ty.implemented {
                *href = translate(*href);
            }
        }
        for record in self.descriptors.chunks_exact_mut(8) {
            if word(record, 0) == Some(29) {
                let target = dword(record, 4).unwrap_or(u32::MAX);
                record[4..].copy_from_slice(&translate(target).to_le_bytes());
            }
        }
    }
}

pub(super) unsafe extern "win64" fn delete_type(this: *mut View, name: *const u16) -> HRESULT {
    let name = match identifier(name) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let mut state = (*this).edit();
    let lib = &state.draft.image;
    let Some(index) = lib
        .types
        .iter()
        .position(|ty| matches_name(&ty.doc.name, &name))
    else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    // Removing this allocation requires all of its interfaces to be
    // released. Other boxed views keep their identities and HREFTYPEs.
    if state.views[index].in_use() {
        return TYPE_E_INVALIDSTATE;
    }
    match lib.referenced_elsewhere(index) {
        Ok(true) => return TYPE_E_INVALIDSTATE,
        Err(hr) => return hr,
        Ok(false) => (),
    }
    let draft = &mut state.draft;
    let removed = draft.image.types.remove(index);
    if removed.href == draft.image.dispatch_ref {
        draft.image.dispatch_ref = u32::MAX;
    }
    draft.packing.remove(index);
    reindex(&mut draft.image.metadata, 0, Group::Type, index, false);
    state.views.remove(index);
    let old = state.revision.take();
    drop(state);
    drop(old);
    S_OK
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Type,
    Function,
    Variable,
    Implemented,
}

// Metadata indices follow their descriptors across insertions and deletions.
fn reindex(metadata: &mut Metadata, owner: usize, group: Group, at: usize, insert: bool) {
    let shift = |i: usize| {
        if i < at {
            Some(i)
        } else if insert {
            Some(i + 1)
        } else if i == at {
            None
        } else {
            Some(i - 1)
        }
    };
    let remap = |subject: Subject| -> Option<Subject> {
        if group == Group::Type {
            return Some(match subject {
                Subject::Library => Subject::Library,
                Subject::Type(i) => Subject::Type(shift(i)?),
                Subject::Function(i, f) => Subject::Function(shift(i)?, f),
                Subject::Parameter(i, f, p) => Subject::Parameter(shift(i)?, f, p),
                Subject::Implemented(i, j) => Subject::Implemented(shift(i)?, j),
                Subject::Variable(i, v) => Subject::Variable(shift(i)?, v),
            });
        }
        Some(match subject {
            Subject::Function(i, f) if i == owner && group == Group::Function => {
                Subject::Function(i, shift(f)?)
            }
            Subject::Parameter(i, f, p) if i == owner && group == Group::Function => {
                Subject::Parameter(i, shift(f)?, p)
            }
            Subject::Variable(i, v) if i == owner && group == Group::Variable => {
                Subject::Variable(i, shift(v)?)
            }
            Subject::Implemented(i, j) if i == owner && group == Group::Implemented => {
                Subject::Implemented(i, shift(j)?)
            }
            _ => subject,
        })
    };
    metadata.attached = metadata
        .attached
        .drain()
        .filter_map(|(s, data)| Some((remap(s)?, data)))
        .collect();
    metadata.custom = metadata
        .custom
        .drain()
        .filter_map(|(s, data)| Some((remap(s)?, data)))
        .collect();
    metadata.help_context = metadata
        .help_context
        .drain()
        .filter_map(|(s, context)| Some((remap(s)?, context)))
        .collect();
}

pub(super) unsafe extern "win64" fn add_function(
    this: *mut View,
    index: u32,
    function: *const FuncDesc,
) -> HRESULT {
    (*this).modify(|draft, i| {
        let lib = &mut draft.image;
        let attr = lib.types[i].attr;
        if index > attr.funcs as u32 {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        }
        let count = attr.funcs.checked_add(1).ok_or(TYPE_E_SIZETOOBIG)?;
        let (member, attached) =
            encode::capture(lib, |writer| writer.function(attr.kind, function))?;
        lib.types[i].members.insert(index as usize, member);
        lib.types[i].attr.funcs = count;
        reindex(&mut lib.metadata, i, Group::Function, index as usize, true);
        if !attached.is_empty() {
            lib.metadata
                .attached
                .insert(Subject::Function(i, index as usize), attached);
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn add_variable(
    this: *mut View,
    index: u32,
    variable: *const VarDesc,
) -> HRESULT {
    (*this).modify(|draft, i| {
        let lib = &mut draft.image;
        let attr = lib.types[i].attr;
        if index > attr.vars as u32 {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        }
        let count = attr.vars.checked_add(1).ok_or(TYPE_E_SIZETOOBIG)?;
        let (member, attached) =
            encode::capture(lib, |writer| writer.variable(attr.kind, variable))?;
        lib.types[i]
            .members
            .insert(attr.funcs as usize + index as usize, member);
        lib.types[i].attr.vars = count;
        reindex(&mut lib.metadata, i, Group::Variable, index as usize, true);
        if !attached.is_empty() {
            lib.metadata
                .attached
                .insert(Subject::Variable(i, index as usize), attached);
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn add_impl(this: *mut View, index: u32, href: u32) -> HRESULT {
    (*this).modify(|draft, i| {
        let lib = &mut draft.image;
        if !lib.known_reference(href) {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        }
        if lib.local_ref(href) == Some(i) {
            return Err(TYPE_E_CIRCULARTYPE);
        }
        let ty = &mut lib.types[i];
        match ty.attr.kind {
            TKIND_INTERFACE | TKIND_DISPATCH if index != 0 => return Err(TYPE_E_ELEMENTNOTFOUND),
            TKIND_INTERFACE | TKIND_DISPATCH | TKIND_COCLASS => (),
            _ => return Err(TYPE_E_BADMODULEKIND),
        }
        if index != ty.attr.impl_types as u32 {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        }
        let original_flags = ty.attr.flags;
        ty.attr.impl_types = ty.attr.impl_types.checked_add(1).ok_or(TYPE_E_SIZETOOBIG)?;
        ty.implemented.push((href, 0));
        if href & !3 == lib.dispatch_ref & !3 {
            ty.attr.flags |= 0x1000; // TYPEFLAG_FDISPATCHABLE
        }
        if let Err(hr) = draft.revision() {
            let ty = &mut draft.image.types[i];
            ty.implemented.pop();
            ty.attr.impl_types -= 1;
            ty.attr.flags = original_flags;
            return Err(hr);
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_impl_flags(
    this: *mut View,
    index: u32,
    flags: i32,
) -> HRESULT {
    (*this).modify(|draft, i| {
        let ty = &mut draft.image.types[i];
        if ty.attr.kind != TKIND_COCLASS {
            return Err(TYPE_E_BADMODULEKIND);
        }
        ty.implemented
            .get_mut(index as usize)
            .ok_or(TYPE_E_ELEMENTNOTFOUND)?
            .1 = flags;
        Ok(())
    })
}

fn delete(lib: &mut Library, owner: usize, group: Group, index: usize) -> Hr<()> {
    let ty = &mut lib.types[owner];
    match group {
        Group::Function if index < ty.attr.funcs as usize => {
            ty.members.remove(index);
            ty.attr.funcs -= 1;
        }
        Group::Variable if index < ty.attr.vars as usize => {
            ty.members.remove(ty.attr.funcs as usize + index);
            ty.attr.vars -= 1;
        }
        Group::Implemented if index < ty.implemented.len() => {
            ty.implemented.remove(index);
            ty.attr.impl_types -= 1;
        }
        _ => return Err(TYPE_E_ELEMENTNOTFOUND),
    }
    reindex(&mut lib.metadata, owner, group, index, false);
    Ok(())
}

pub(super) unsafe extern "win64" fn delete_func(this: *mut View, index: u32) -> HRESULT {
    (*this).modify(|draft, i| delete(&mut draft.image, i, Group::Function, index as usize))
}

pub(super) unsafe extern "win64" fn delete_var(this: *mut View, index: u32) -> HRESULT {
    (*this).modify(|draft, i| delete(&mut draft.image, i, Group::Variable, index as usize))
}

pub(super) unsafe extern "win64" fn delete_impl(this: *mut View, index: u32) -> HRESULT {
    (*this).modify(|draft, i| delete(&mut draft.image, i, Group::Implemented, index as usize))
}

pub(super) unsafe extern "win64" fn delete_func_by_id(
    this: *mut View,
    id: i32,
    flags: u32,
) -> HRESULT {
    (*this).modify(|draft, i| {
        let model = draft.revision()?;
        let index = model.types[i].members.iter().position(|member| {
            member.id == id && matches!(member.detail, Detail::Function { invoke, .. } if invoke & flags != 0)
        }).ok_or(TYPE_E_ELEMENTNOTFOUND)?;
        delete(&mut draft.image, i, Group::Function, index)
    })
}

pub(super) unsafe extern "win64" fn delete_var_by_id(this: *mut View, id: i32) -> HRESULT {
    (*this).modify(|draft, i| {
        let model = draft.revision()?;
        let ty = &model.types[i];
        let index = ty
            .members
            .iter()
            .skip(ty.attr.funcs as usize)
            .position(|m| m.id == id)
            .ok_or(TYPE_E_ELEMENTNOTFOUND)?;
        delete(&mut draft.image, i, Group::Variable, index)
    })
}

pub(super) unsafe extern "win64" fn set_function_names(
    this: *mut View,
    index: u32,
    names: *const *const u16,
    count: u32,
) -> HRESULT {
    if names.is_null() {
        return E_INVALIDARG;
    }
    (*this).modify(|draft, i| {
        let index = index as usize;
        let ty = &mut draft.image.types[i];
        if index >= ty.attr.funcs as usize || count == 0 {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        }
        let Detail::Function { invoke, params, .. } = &ty.members[index].detail else {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        };
        let limit = params.len() + usize::from(invoke & 12 == 0);
        if count as usize > limit {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        }
        encode::check(names, count as usize)?;
        let name = identifier(names.read_unaligned())?;
        for (j, existing) in ty.members.iter().take(ty.attr.funcs as usize).enumerate() {
            if j != index && matches_name(&existing.doc.name, &name) {
                if matches!(existing.detail, Detail::Function { invoke: other, .. }
                    if other & 14 != 0 && invoke & 14 != 0 && other != *invoke)
                {
                    continue;
                }
                return Err(TYPE_E_AMBIGUOUSNAME);
            }
        }
        let arguments = (1..count as usize)
            .map(|n| identifier(names.add(n).read_unaligned()))
            .collect::<Hr<Vec<_>>>()?;
        let member = &mut ty.members[index];
        member.doc.name = Some(name);
        if let Detail::Function { params, .. } = &mut member.detail {
            for (param, name) in params.iter_mut().zip(arguments) {
                param.name = Some(name);
            }
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_variable_name(
    this: *mut View,
    index: u32,
    name: *const u16,
) -> HRESULT {
    (*this).modify(|draft, i| {
        let lib = &mut draft.image;
        let name = identifier(name)?;
        lib.documentation(Subject::Variable(i, index as usize))?
            .name = Some(name);
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_entry(
    this: *mut View,
    index: u32,
    dll: *const u16,
    proc: *const u16,
) -> HRESULT {
    (*this).modify(|draft, i| {
        let ty = &mut draft.image.types[i];
        if ty.attr.kind != TKIND_MODULE {
            return Err(TYPE_E_BADMODULEKIND);
        }
        let dll = text(dll)?;
        if dll.is_empty() || proc.is_null() {
            return Err(E_INVALIDARG);
        }
        if ty
            .dll
            .as_ref()
            .is_some_and(|current| !current.eq_ignore_ascii_case(&dll))
        {
            return Err(TYPE_E_NAMECONFLICT);
        }
        let member = ty
            .members
            .get_mut(index as usize)
            .ok_or(TYPE_E_ELEMENTNOTFOUND)?;
        let Detail::Function { entry, ordinal, .. } = &mut member.detail else {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        };
        if proc as usize <= u16::MAX as usize {
            *ordinal = proc as usize as u16;
            *entry = None;
        } else {
            *entry = Some(text(proc)?);
            *ordinal = u16::MAX;
        }
        ty.dll = Some(dll);
        Ok(())
    })
}

macro_rules! member_documentation {
    ($doc:ident, $context:ident, $string:ident, $subject:ident) => {
        pub(super) unsafe extern "win64" fn $doc(
            this: *mut View,
            index: u32,
            doc: *const u16,
        ) -> HRESULT {
            (*this).modify(|draft, i| {
                draft
                    .image
                    .documentation(Subject::$subject(i, index as usize))?
                    .description = Some(text(doc)?);
                Ok(())
            })
        }
        pub(super) unsafe extern "win64" fn $context(
            this: *mut View,
            index: u32,
            context: u32,
        ) -> HRESULT {
            (*this).modify(|draft, i| {
                draft
                    .image
                    .documentation(Subject::$subject(i, index as usize))?
                    .context = context;
                Ok(())
            })
        }
        pub(super) unsafe extern "win64" fn $string(
            this: *mut View,
            index: u32,
            context: u32,
        ) -> HRESULT {
            (*this).modify(|draft, i| {
                let subject = Subject::$subject(i, index as usize);
                draft.image.check_subject(subject)?;
                draft.image.metadata.set_context(subject, context);
                Ok(())
            })
        }
    };
}

member_documentation!(
    set_func_doc,
    set_func_context,
    set_func_string_context,
    Function
);
member_documentation!(
    set_var_doc,
    set_var_context,
    set_var_string_context,
    Variable
);

pub(super) unsafe extern "win64" fn set_help_string_context(
    this: *mut View,
    context: u32,
) -> HRESULT {
    (*this).modify(|draft, i| {
        let lib = &mut draft.image;
        lib.metadata.set_context(lib.subject(i), context);
        Ok(())
    })
}

unsafe fn custom(
    this: *mut View,
    subject: impl FnOnce(&Library, usize) -> Subject,
    id: *const Guid,
    variant: *const u8,
) -> HRESULT {
    if !readable(id, 1) {
        return E_INVALIDARG;
    }
    let id = id.read_unaligned();
    (*this).modify(|draft, owner| {
        let lib = &mut draft.image;
        let subject = subject(lib, owner);
        lib.check_subject(subject)?;
        if let Subject::Implemented(i, _) = subject {
            if lib.types[i].attr.kind != TKIND_COCLASS {
                return Err(TYPE_E_BADMODULEKIND);
            }
        }
        let code = encode::capture(lib, |writer| writer.variant(variant))?;
        let entries = lib.metadata.custom.entry(subject).or_default();
        if let Some((_, existing)) = entries.iter_mut().find(|(guid, _)| *guid == id) {
            *existing = code;
        } else {
            entries.push((id, code));
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn set_custom(
    this: *mut View,
    id: *const Guid,
    variant: *const u8,
) -> HRESULT {
    custom(this, Library::subject, id, variant)
}

pub(super) unsafe extern "win64" fn set_func_custom(
    this: *mut View,
    function: u32,
    id: *const Guid,
    variant: *const u8,
) -> HRESULT {
    custom(
        this,
        |_, owner| Subject::Function(owner, function as usize),
        id,
        variant,
    )
}

pub(super) unsafe extern "win64" fn set_param_custom(
    this: *mut View,
    function: u32,
    param: u32,
    id: *const Guid,
    variant: *const u8,
) -> HRESULT {
    custom(
        this,
        |_, owner| Subject::Parameter(owner, function as usize, param as usize),
        id,
        variant,
    )
}

pub(super) unsafe extern "win64" fn set_var_custom(
    this: *mut View,
    variable: u32,
    id: *const Guid,
    variant: *const u8,
) -> HRESULT {
    custom(
        this,
        |_, owner| Subject::Variable(owner, variable as usize),
        id,
        variant,
    )
}

pub(super) unsafe extern "win64" fn set_impl_custom(
    this: *mut View,
    index: u32,
    id: *const Guid,
    variant: *const u8,
) -> HRESULT {
    custom(
        this,
        |_, owner| Subject::Implemented(owner, index as usize),
        id,
        variant,
    )
}

unsafe fn parent_library(info: *mut c_void) -> Hr<(ComPtr, u32)> {
    let mut container = null_mut();
    let mut index = u32::MAX;
    call_hr(
        info,
        18,
        &[&raw mut container as u64, &raw mut index as u64],
    )?;
    Ok((metadata_ptr(container, false)?, index))
}

unsafe fn external(
    info: *mut c_void,
    container: &ComPtr,
    index: u32,
) -> Hr<(External, Option<ComPtr>)> {
    let attr: LibAttr = read_attributes(container.as_ptr(), 7, 12)?;
    let ty: TypeAttr = read_attributes(info, 3, 19)?;
    let origin = rpc::published_origin(info as usize, container.as_ptr() as usize, index);
    let loaded = origin.is_some().then(|| container.clone());
    let path = match origin {
        Some(path) => path.to_string(),
        None => find_path(attr.guid, attr.major, attr.minor, attr.lcid)?,
    };
    let (file, selector) = split_resource(&path);
    let mut name = file.rsplit(['\\', '/']).next().unwrap_or(file).to_owned();
    if let Some(index) = selector {
        name.push_str(&format!(r"\{index}"));
    }
    let mut levels = 0;
    let mut parent = metadata_ptr(info, true)?;
    if matches!(ty.kind, TKIND_INTERFACE | TKIND_DISPATCH) {
        loop {
            let mut href = 0u32;
            match call_hr(parent.as_ptr(), 8, &[0, &raw mut href as u64]) {
                Err(TYPE_E_ELEMENTNOTFOUND) => break,
                Err(hr) => return Err(hr),
                Ok(()) if href == u32::MAX => break,
                Ok(()) => (),
            }
            let mut next = null_mut();
            call_hr(parent.as_ptr(), 14, &[href as u64, &raw mut next as u64])?;
            parent = metadata_ptr(next, false)?;
            levels += 1;
            if levels >= 64 {
                return Err(TYPE_E_CIRCULARTYPE);
            }
        }
    }
    Ok((
        External {
            attr,
            ty,
            index,
            levels,
            name,
        },
        loaded,
    ))
}

pub(super) unsafe extern "win64" fn add_reference(
    this: *mut View,
    info: *mut c_void,
    out: *mut u32,
) -> HRESULT {
    if !readable(info.cast::<usize>(), 1) || !writable(out, 1) {
        return E_INVALIDARG;
    }
    let (container, index) = match parent_library(info) {
        Ok(found) => found,
        Err(hr) => return hr,
    };
    let view = &*this;
    if container.as_ptr() == view.owner().views.select(false).cast() {
        let state = view.edit();
        // GetContainingTypeLib may have observed an older index. Match
        // live views by COM identity while the current order is locked.
        let position = state
            .views
            .iter()
            .position(|views| views.select(false).cast() == info)
            .unwrap_or(index as usize);
        let Some(ty) = state.draft.image.types.get(position) else {
            return TYPE_E_ELEMENTNOTFOUND;
        };
        out.write_unaligned(ty.href);
        return S_OK;
    }
    // A foreign library may run guest code from every accessor, including
    // AddRef or Release. Obtain and detach all metadata outside the lock.
    let (reference, loaded) = match external(info, &container, index) {
        Ok(found) => found,
        Err(hr) => return hr,
    };
    let mut loaded = loaded;
    view.modify(|draft, _| {
        let known = draft.external.iter().position(|prior| {
            prior.attr.guid == reference.attr.guid
                && prior.attr.major == reference.attr.major
                && prior.attr.minor == reference.attr.minor
                && prior.attr.lcid == reference.attr.lcid
                && prior.index == reference.index
        });
        let lib = &mut draft.image;
        let index = match known {
            Some(index) => index,
            None => {
                if lib.imports.len() >= 1 << 19 {
                    return Err(TYPE_E_SIZETOOBIG);
                }
                let index = lib.imports.len();
                lib.imports.push(imports::authored(
                    reference.attr,
                    reference.name.clone(),
                    reference.ty.guid,
                    reference.index,
                    loaded.take(),
                ));
                draft.external.push(reference);
                index
            }
        };
        let href = (index * 12) as u32 | 1;
        if draft.external[index].ty.guid == IID_DISPATCH {
            lib.dispatch_ref = href;
        }
        out.write_unaligned(href);
        Ok(())
    })
}
