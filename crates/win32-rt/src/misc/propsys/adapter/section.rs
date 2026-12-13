// Direct-mode IPropertyStorage, Wine 12.0-rc2 include/propidl.idl and
// dlls/ole32/stg_prop.c. Copyright 2002 Ove Kaaven, 2004 Francois Gouget,
// 2005 Juan Lang, 1999 Francis Beaudet, Sylvain St-Germain, Thuy Nguyen,
// 2005-2006 Mike McCormack.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const IID_STORAGE: Guid = guid("00000138-0000-0000-c000-000000000046");
const STG_E_INVALIDPARAMETER: HRESULT = 0x8003_0057u32 as i32;

struct View {
    model: Arc<Model>,
    section: Arc<Section>,
    access: Arc<Access>,
}
type ViewPtr = *mut ComObj<View>;

impl Metadata {
    fn id(&self, name: &str) -> Option<u32> {
        if self.flags & PROPSETFLAG_CASE_SENSITIVE != 0 {
            return self
                .names
                .iter()
                .find(|(_, text)| text == name)
                .map(|p| p.0);
        }
        let wide = strings::to_wide_z(name);
        self.names
            .iter()
            .find(|(_, text)| {
                let candidate = strings::to_wide_z(text);
                unsafe {
                    crate::kernel32::string::CompareStringW(
                        self.locale,
                        1,
                        wide.as_ptr(),
                        -1,
                        candidate.as_ptr(),
                        -1,
                    ) == 2
                }
            })
            .map(|p| p.0)
    }

    fn name(&self, id: u32) -> Option<&str> {
        self.names
            .iter()
            .find(|(key, _)| *key == id)
            .map(|p| p.1.as_str())
    }

    fn assign(&mut self, id: u32, name: String) {
        let previous = self.id(&name);
        self.names
            .retain(|(key, _)| *key != id && Some(*key) != previous);
        self.names.push((id, name));
    }
}

enum Spec {
    Id(u32),
    Name(String),
}

impl Spec {
    unsafe fn read(spec: *const u8) -> Result<Self, HRESULT> {
        match spec.cast::<u32>().read_unaligned() {
            1 => Ok(Self::Id(spec.add(8).cast::<u32>().read_unaligned())),
            0 => {
                let name = spec.add(8).cast::<*const u16>().read_unaligned();
                strings::from_wide_opt(name)
                    .map(Self::Name)
                    .ok_or(E_INVALIDARG)
            }
            _ => Err(STG_E_INVALIDPARAMETER),
        }
    }

    fn id(&self, section: &Section) -> Option<u32> {
        match self {
            Spec::Id(id) => Some(*id),
            Spec::Name(name) => section.lock().id(name),
        }
    }
}

impl View {
    fn check(&self, write: bool) -> Result<(), HRESULT> {
        if !self.section.live.load(Ordering::Acquire) {
            return Err(STG_E_REVERTED);
        }
        let mode = self.access.mode & 3;
        if (write && mode == 0) || (!write && mode == 1) {
            return Err(STG_E_ACCESSDENIED);
        }
        Ok(())
    }

    fn key(&self, pid: u32) -> PropertyKey {
        PropertyKey {
            fmtid: self.section.fmtid,
            pid,
        }
    }

    unsafe fn keys(&self) -> Result<Vec<(PropertyKey, u16)>, HRESULT> {
        self.model.keys(Some(self.section.fmtid))
    }

    unsafe fn next_id(&self, first: u32) -> Result<u32, HRESULT> {
        if !ordinary(first) {
            return Err(STG_E_INVALIDPARAMETER);
        }
        let keys = self.keys()?;
        let data = self.section.lock();
        let highest = keys
            .iter()
            .map(|(key, _)| key.pid)
            .chain(data.names.iter().map(|p| p.0))
            .max()
            .unwrap_or(1);
        let id = first.max(highest + 1);
        if ordinary(id) {
            Ok(id)
        } else {
            Err(STG_E_INVALIDPARAMETER)
        }
    }

    unsafe fn read(&self, spec: Spec, pv: *mut u8) -> Result<bool, HRESULT> {
        let Some(id) = spec.id(&self.section) else {
            return Ok(false);
        };
        match id {
            PID_CODEPAGE => {
                pv_set_vt(pv, VT_I2);
                pv.add(8)
                    .cast::<u16>()
                    .write_unaligned(self.section.lock().codepage);
            }
            PID_LOCALE => {
                pv_set_vt(pv, VT_I4);
                pv.add(8)
                    .cast::<u32>()
                    .write_unaligned(self.section.lock().locale);
            }
            id if ordinary(id) => {
                let value = self.model.get(&self.key(id))?;
                if pv_vt(value.raw.as_ptr()) == VT_EMPTY {
                    return Ok(false);
                }
                serialization::transfer(value, pv);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    unsafe fn write(&self, spec: Spec, pv: *const u8, first: u32) -> Result<(), HRESULT> {
        let existing = spec.id(&self.section);
        let id = match existing {
            Some(id) => id,
            None => self.next_id(first)?,
        };
        match id {
            u32::MAX => return Ok(()), // PID_ILLEGAL is explicitly ignored.
            PID_CODEPAGE | PID_LOCALE => {
                if !self.keys()?.is_empty() {
                    return Err(STG_E_INVALIDPARAMETER);
                }
                let mut data = self.section.lock();
                if id == PID_CODEPAGE && pv_vt(pv) == VT_I2 {
                    data.codepage = pv.add(8).cast::<u16>().read_unaligned();
                    if data.codepage == 1200 {
                        data.flags &= !PROPSETFLAG_ANSI;
                    } else {
                        data.flags |= PROPSETFLAG_ANSI;
                    }
                } else if id == PID_LOCALE && pv_vt(pv) == VT_I4 {
                    data.locale = pv.add(8).cast::<u32>().read_unaligned();
                } else {
                    return Err(STG_E_INVALIDPARAMETER);
                }
            }
            id if ordinary(id) => {
                // Only direct, simple property sets are valid for this adapter.
                if matches!(pv_vt(pv), 66..=69) {
                    return Err(STG_E_INVALIDPARAMETER);
                }
                let hr = self.model.set(&self.key(id), pv);
                if hr < 0 {
                    return Err(hr);
                }
                if let (None, Spec::Name(name)) = (existing, spec) {
                    self.section.lock().assign(id, name);
                }
            }
            _ => return Err(STG_E_INVALIDPARAMETER),
        }
        Ok(())
    }

    unsafe fn delete(&self, spec: Spec) -> Result<(), HRESULT> {
        let Some(id) = spec.id(&self.section) else {
            return Ok(());
        };
        if !ordinary(id) {
            return Err(STG_E_INVALIDPARAMETER);
        }
        let key = self.key(id);
        if pv_vt(self.model.get(&key)?.raw.as_ptr()) != VT_EMPTY {
            let hr = self.model.set(&key, [0u8; 24].as_ptr());
            if hr < 0 {
                return Err(hr);
            }
        }
        Ok(())
    }

    unsafe fn flush_if_unbuffered(&self) -> HRESULT {
        if self.section.lock().flags & PROPSETFLAG_UNBUFFERED != 0 {
            return self.model.commit();
        }
        S_OK
    }
}

unsafe extern "win64" fn query(this: ViewPtr, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, out, &[IID_STORAGE])
}

unsafe extern "win64" fn read_multiple(
    this: ViewPtr,
    n: u32,
    specs: *const u8,
    out: *mut u8,
) -> HRESULT {
    if n == 0 {
        return S_FALSE;
    }
    if specs.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    if let Err(hr) = view.check(false) {
        return hr;
    }
    let mut found = false;
    for i in 0..n as usize {
        let pv = out.add(i * 24);
        pv_init(pv);
        match Spec::read(specs.add(i * 16)).and_then(|spec| view.read(spec, pv)) {
            Ok(present) => found |= present,
            Err(hr) => {
                ClearPropVariantArray(out, i as u32);
                return hr;
            }
        }
    }
    if found {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn write_multiple(
    this: ViewPtr,
    n: u32,
    specs: *const u8,
    values: *const u8,
    first: u32,
) -> HRESULT {
    if n != 0 && (specs.is_null() || values.is_null()) {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    if let Err(hr) = view.check(true) {
        return hr;
    }
    for i in 0..n as usize {
        if let Err(hr) = Spec::read(specs.add(i * 16))
            .and_then(|spec| view.write(spec, values.add(i * 24), first))
        {
            return hr;
        }
    }
    view.flush_if_unbuffered()
}

unsafe extern "win64" fn delete_multiple(this: ViewPtr, n: u32, specs: *const u8) -> HRESULT {
    if n != 0 && specs.is_null() {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    if let Err(hr) = view.check(true) {
        return hr;
    }
    for i in 0..n as usize {
        if let Err(hr) = Spec::read(specs.add(i * 16)).and_then(|spec| view.delete(spec)) {
            return hr;
        }
    }
    view.flush_if_unbuffered()
}

unsafe extern "win64" fn read_names(
    this: ViewPtr,
    n: u32,
    ids: *const u32,
    names: *mut *mut u16,
) -> HRESULT {
    if n != 0 && (ids.is_null() || names.is_null()) {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    if let Err(hr) = view.check(false) {
        return hr;
    }
    let mut found = false;
    for i in 0..n as usize {
        let id = ids.add(i).read_unaligned();
        let name = view.section.lock().name(id).map(str::to_owned);
        let value = if let Some(s) = name {
            let ptr = alloc_cotask_wide(&s);
            if ptr.is_null() {
                for j in 0..i {
                    CoTaskMemFree(names.add(j).read_unaligned().cast());
                    names.add(j).write_unaligned(null_mut());
                }
                return E_OUTOFMEMORY;
            }
            found = true;
            ptr
        } else {
            null_mut()
        };
        names.add(i).write_unaligned(value);
    }
    if found {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn write_names(
    this: ViewPtr,
    n: u32,
    ids: *const u32,
    names: *const *const u16,
) -> HRESULT {
    if n != 0 && (ids.is_null() || names.is_null()) {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    if let Err(hr) = view.check(true) {
        return hr;
    }
    for i in 0..n as usize {
        let id = ids.add(i).read_unaligned();
        if id == u32::MAX {
            continue;
        }
        if !ordinary(id) {
            return STG_E_INVALIDPARAMETER;
        }
        let Some(name) = strings::from_wide_opt(names.add(i).read_unaligned()) else {
            return E_INVALIDARG;
        };
        view.section.lock().assign(id, name);
    }
    view.flush_if_unbuffered()
}

unsafe extern "win64" fn delete_names(this: ViewPtr, n: u32, ids: *const u32) -> HRESULT {
    if n != 0 && ids.is_null() {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    if let Err(hr) = view.check(true) {
        return hr;
    }
    for i in 0..n as usize {
        let id = ids.add(i).read_unaligned();
        if id == 0 {
            if n != 1 {
                return STG_E_INVALIDPARAMETER;
            }
            view.section.lock().names.clear();
        } else {
            view.section.lock().names.retain(|p| p.0 != id);
        }
    }
    view.flush_if_unbuffered()
}

unsafe extern "win64" fn commit(this: ViewPtr, flags: u32) -> HRESULT {
    let view = ComObj::inner(this);
    if !view.section.live.load(Ordering::Acquire) {
        return STG_E_REVERTED;
    }
    if flags & !1 != 0 {
        return STG_E_INVALIDFLAG;
    }
    view.model.commit()
}

unsafe extern "win64" fn revert(this: ViewPtr) -> HRESULT {
    // IPropertyStorage::Revert is specified to do nothing and return S_OK
    // in direct mode. Transacted sets were rejected at Create/Open.
    if ComObj::inner(this).section.live.load(Ordering::Acquire) {
        S_OK
    } else {
        STG_E_REVERTED
    }
}

unsafe extern "win64" fn enum_properties(this: ViewPtr, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if out.is_null() {
        return E_POINTER;
    }
    let view = ComObj::inner(this);
    if let Err(hr) = view.check(false) {
        return hr;
    }
    let keys = match view.keys() {
        Ok(keys) => keys,
        Err(hr) => return hr,
    };
    let data = view.section.lock();
    let properties = keys
        .into_iter()
        .map(|(key, vt)| (key.pid, vt, data.name(key.pid).map(str::to_owned)))
        .collect();
    drop(data);
    stats::Entries::Properties(properties).create(out)
}

unsafe extern "win64" fn set_times(
    this: ViewPtr,
    creation: *const [u8; 8],
    access: *const [u8; 8],
    modified: *const [u8; 8],
) -> HRESULT {
    let view = ComObj::inner(this);
    if let Err(hr) = view.check(true) {
        return hr;
    }
    let mut data = view.section.lock();
    for (time, ptr) in data.times.iter_mut().zip([modified, creation, access]) {
        if !ptr.is_null() {
            *time = ptr.read_unaligned();
        }
    }
    S_OK
}

unsafe extern "win64" fn set_class(this: ViewPtr, class: *const Guid) -> HRESULT {
    let Some(class) = read_guid(class) else {
        return E_INVALIDARG;
    };
    let view = ComObj::inner(this);
    if let Err(hr) = view.check(true) {
        return hr;
    }
    view.section.lock().class = class;
    view.flush_if_unbuffered()
}

unsafe extern "win64" fn stat(this: ViewPtr, out: *mut [u8; 64]) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let section = &ComObj::inner(this).section;
    if !section.live.load(Ordering::Acquire) {
        return STG_E_REVERTED;
    }
    out.write_unaligned(section.stat());
    S_OK
}

pub(super) unsafe fn open(
    model: &Arc<Model>,
    section: Arc<Section>,
    mode: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    let access = match section.acquire(mode) {
        Ok(access) => access,
        Err(hr) => return hr,
    };
    static TABLE: OnceLock<[usize; 15]> = OnceLock::new();
    let vt = register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<View> as *const () as usize,
            com_release::<View> as *const () as usize,
            read_multiple as *const () as usize,
            write_multiple as *const () as usize,
            delete_multiple as *const () as usize,
            read_names as *const () as usize,
            write_names as *const () as usize,
            delete_names as *const () as usize,
            commit as *const () as usize,
            revert as *const () as usize,
            enum_properties as *const () as usize,
            set_times as *const () as usize,
            set_class as *const () as usize,
            stat as *const () as usize,
        ]
    });
    let view = View {
        model: Arc::clone(model),
        section,
        access,
    };
    out.write_unaligned(ComObj::new(vt, view).cast());
    S_OK
}
