//! MIME schema defaults and guest registrations. The property IDs,
//! MPF flags and custom ID range follow Wine 12.0-rc2 include/mimeole.idl
//! and dlls/inetcomm/mimeole.c, Copyright 2006–2007 Robert Shearman and
//! 2007 Huw Davies for CodeWeavers, LGPL-2.1-or-later.

use super::*;

pub(super) const MPF_HASPARAMS: DWORD = 0x08;
const MPF_ADDRESS: DWORD = 0x04;
const MPF_MIME: DWORD = 0x10;
const MPF_READONLY: DWORD = 0x20;

#[derive(Clone, Copy)]
pub(super) struct Definition {
    pub(super) flags: DWORD,
    pub(super) number: DWORD,
    pub(super) kind: u16,
}

impl Definition {
    pub(super) fn builtin(id: DWORD) -> Self {
        let flags = match id {
            6 | 8 | 10 | 11 | 14 | 16 | 25 | 29 | 61 => MPF_ADDRESS,
            18 | 22 => MPF_MIME | MPF_HASPARAMS,
            17..=24 => MPF_MIME,
            _ => 0,
        };
        Self {
            flags,
            number: 0,
            kind: VT_LPSTR,
        }
    }

    fn checked(flags: DWORD, number: DWORD, kind: u16) -> Result<Self, HRESULT> {
        if flags & !0x3f != 0 {
            return Err(properties::MIME_E_INVALID_PROP_FLAGS);
        }
        if flags & MPF_READONLY != 0 {
            log::warn!("inetcomm registration of read-only MIME properties is unavailable");
            return Err(E_NOTIMPL);
        }
        let kind = match kind {
            VT_EMPTY => VT_LPSTR,
            VT_LPSTR | VT_LPWSTR | VT_UI4 | properties::VT_I4 => kind,
            _ => return Err(E_INVALIDARG),
        };
        Ok(Self {
            flags,
            number,
            kind,
        })
    }
}

impl PropSchemaState {
    fn register(&mut self, name: &str, def: Definition) -> Result<DWORD, HRESULT> {
        let lower = name.to_ascii_lowercase();
        if let Some(id) = self.by_name.get(&lower) {
            return Ok(*id);
        }
        let id = self.next_id;
        // PIDTOSTR names use the low word of a pointer. Never issue a
        // property ID that would subsequently be read as a string address.
        if id > u16::MAX as DWORD {
            return Err(E_OUTOFMEMORY);
        }
        self.next_id += 1;
        self.by_name.insert(lower, id);
        self.by_id.insert(id, name.to_owned());
        self.definitions.insert(id, def);
        Ok(id)
    }
}

pub(super) fn definition(name: &str) -> Result<(DWORD, Definition), HRESULT> {
    let mut state = properties::schema()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let id = state.register(name, Definition::builtin(0))?;
    Ok((id, state.definitions[&id]))
}

pub(super) fn has_parameters(name: &str) -> bool {
    let state = properties::schema()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    state
        .by_name
        .get(&name.to_ascii_lowercase())
        .and_then(|id| state.definitions.get(id))
        .is_some_and(|def| def.flags & MPF_HASPARAMS != 0)
}

pub(super) unsafe fn register(
    this: *mut ComObj<PropSchemaInner>,
    name: LPCSTR,
    flags: DWORD,
    number: DWORD,
    kind: u16,
    out: *mut DWORD,
    modify: bool,
) -> HRESULT {
    if this.is_null()
        || name as usize <= u16::MAX as usize
        || (!out.is_null() && !table::writable(out))
    {
        return E_INVALIDARG;
    }
    let name = match properties::header_name(name) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let def = match Definition::checked(flags, number, kind) {
        Ok(def) => def,
        Err(hr) => return hr,
    };
    let mut state = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if modify {
        let Some(id) = state.by_name.get(&name.to_ascii_lowercase()).copied() else {
            return MIME_E_NOT_FOUND;
        };
        state.definitions.insert(id, def);
        return S_OK;
    }
    let id = match state.register(&name, def) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    if !out.is_null() {
        out.write_unaligned(id);
    }
    S_OK
}
