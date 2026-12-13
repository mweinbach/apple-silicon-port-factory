// SPDX-License-Identifier: LGPL-2.1-or-later
// IDispatch contracts and exception details adapted from Wine 12.0-rc2
// dlls/msi/automation.c, copyright 2007 Misha Koshelev. See
// LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Win64 VARIANT, DISPPARAMS and EXCEPINFO are 24, 24 and 64 bytes.
//! Positional values are reversed. Named values occupy the first entries
//! of rgvarg and use the matching entry in rgdispidNamedArgs.

use super::*;

pub(super) fn check<T>(p: *const T, count: usize, write: bool) -> Call<()> {
    let length = count
        .checked_mul(std::mem::size_of::<T>())
        .ok_or(E_INVALIDARG)?;
    if length != 0
        && (p.is_null()
            || crate::kernel32::memory::inaccessible(p as usize, length, write).is_some())
    {
        return Err(E_POINTER);
    }
    Ok(())
}

unsafe fn name_at(p: LPCWSTR) -> Call<String> {
    // A valid member or parameter name is much shorter than 128 units.
    // Respect a terminator at a mapping boundary.
    let mut units = Vec::new();
    let mut at = p;
    while units.len() < 128 {
        check(at, 1, false)?;
        let value = at.read_unaligned();
        if value == 0 {
            return Ok(String::from_utf16_lossy(&units));
        }
        units.push(value);
        at = at.wrapping_add(1);
    }
    Ok(String::new())
}

unsafe fn reserved(iid: *const Guid) -> Call<()> {
    check(iid, 1, false)?;
    if iid.read_unaligned() != Guid::default() {
        return Err(DISP_E_UNKNOWNINTERFACE);
    }
    Ok(())
}

pub(super) unsafe extern "win64" fn names(
    this: Interface,
    iid: *const Guid,
    strings: *mut LPWSTR,
    count: u32,
    _lcid: u32,
    ids: *mut i32,
) -> HRESULT {
    let lookup = || -> Call<()> {
        reserved(iid)?;
        if this.is_null() || count == 0 || count > 0xffff {
            return Err(E_INVALIDARG);
        }
        let count = count as usize;
        check(strings, count, false)?;
        check(ids, count, true)?;
        let kind = ComObj::inner(this).kind;
        let first = name_at(strings.read_unaligned())?;
        let member = kind
            .members()
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(&first));
        ids.write_unaligned(member.map_or(-1, |m| m.id));
        let mut unknown = member.is_none();
        for i in 1..count {
            let name = name_at(strings.add(i).read_unaligned())?;
            let id =
                member.and_then(|m| m.params.iter().position(|p| p.eq_ignore_ascii_case(&name)));
            ids.add(i)
                .write_unaligned(id.map_or(-1, |value| value as i32));
            unknown |= id.is_none();
        }
        if unknown {
            Err(DISP_E_UNKNOWNNAME)
        } else {
            Ok(())
        }
    };
    lookup().err().unwrap_or(S_OK)
}

// Only scalar Automation types are consumed by the MSI methods. Unwrap
// bounded by-reference chains first, preserving the original rgvarg index.
#[derive(Clone, Copy)]
struct Input {
    ty: u16,
    data: u64,
    index: u32,
}
impl Input {
    unsafe fn read(mut raw: *const u8, index: u32) -> Call<Self> {
        for _ in 0..8 {
            check(raw, 24, false)?;
            let ty = raw.cast::<u16>().read_unaligned();
            let payload = raw.add(8).cast::<u64>().read_unaligned();
            let target = payload as *const u8;
            if ty == (VT_BYREF | VT_VARIANT) {
                raw = target;
                continue;
            }
            let tag = ty & !VT_BYREF;
            let width = match tag {
                VT_EMPTY | 1 if ty & VT_BYREF == 0 => 0,
                16 | 17 => 1,
                VT_I2 | VT_BOOL | 18 => 2,
                VT_I4 | 4 | VT_ERROR | 19 | 22 | 23 => 4,
                5 | 6 | VT_DATE | VT_BSTR | VT_DISPATCH | 20 | 21 => 8,
                _ => return Err(DISP_E_TYPEMISMATCH),
            };
            let mut bytes = [0u8; 8];
            if ty & VT_BYREF != 0 {
                check(target, width, false)?;
                std::ptr::copy_nonoverlapping(target, bytes.as_mut_ptr(), width);
            } else {
                bytes[..width].copy_from_slice(&payload.to_le_bytes()[..width]);
            }
            let data = u64::from_le_bytes(bytes);
            if tag == VT_BSTR && data != 0 {
                let ptr = data as *const u16;
                check(ptr.cast::<u8>().wrapping_sub(4), 4, false)?;
                let len = oleaut32::SysStringByteLen(ptr) as usize;
                if len > 2 * 1024 * 1024 || !len.is_multiple_of(2) {
                    return Err(DISP_E_TYPEMISMATCH);
                }
                check(ptr, len / 2, false)?;
            }
            return Ok(Self {
                ty: tag,
                data,
                index,
            });
        }
        Err(DISP_E_TYPEMISMATCH)
    }
}

pub(super) struct Args {
    values: [Option<Input>; 4],
    pub(super) put: bool,
    lcid: u32,
    error: *mut u32,
}

impl Args {
    unsafe fn parse(
        member: &Member,
        flags: u16,
        lcid: u32,
        params: *const u8,
        error: *mut u32,
    ) -> Call<Self> {
        if !matches!(flags, METHOD | GET | 3 | PUT) || flags & member.flags == 0 {
            return Err(DISP_E_MEMBERNOTFOUND);
        }
        check(params, 24, false)?;
        let raw = params.cast::<*const u8>().read_unaligned();
        let names = params.add(8).cast::<*const i32>().read_unaligned();
        let count = params.add(16).cast::<u32>().read_unaligned() as usize;
        let named = params.add(20).cast::<u32>().read_unaligned() as usize;
        let put = flags == PUT;
        let expected = member.params.len() + usize::from(put);
        if count > expected || count < member.required + usize::from(put) || count > 4 {
            return Err(DISP_E_BADPARAMCOUNT);
        }
        if named > count {
            return Err(E_INVALIDARG);
        }
        check(raw, count * 24, false)?;
        check(names, named, false)?;
        let mut args = Self {
            values: [None; 4],
            put,
            lcid,
            error,
        };
        let mut bound = [false; 4];
        let mut has_value = false;
        for index in (0..named).chain((named..count).rev()) {
            let pos = if index < named {
                let id = names.add(index).read_unaligned();
                if put && id == DISPID_PROPERTYPUT {
                    has_value = true;
                    member.params.len()
                } else if id >= 0 && (id as usize) < member.params.len() {
                    id as usize
                } else {
                    return Err(args.bad(index as u32, DISP_E_PARAMNOTFOUND));
                }
            } else {
                bound[..expected]
                    .iter()
                    .position(|b| !*b)
                    .ok_or(DISP_E_BADPARAMCOUNT)?
            };
            if bound[pos] {
                return Err(args.bad(index as u32, DISP_E_PARAMNOTFOUND));
            }
            bound[pos] = true;
            let input = Input::read(raw.add(index * 24), index as u32)
                .map_err(|hr| args.bad(index as u32, hr))?;
            if input.ty == VT_ERROR && input.data as i32 == DISP_E_PARAMNOTFOUND {
                if pos < member.required || pos >= member.params.len() {
                    return Err(args.bad(index as u32, DISP_E_PARAMNOTFOUND));
                }
            } else {
                args.values[pos] = Some(input);
            }
        }
        if put && !has_value {
            return Err(args.bad(0, DISP_E_PARAMNOTFOUND));
        }
        if args.values[..member.required].iter().any(Option::is_none) {
            return Err(DISP_E_PARAMNOTOPTIONAL);
        }
        Ok(args)
    }

    fn bad(&self, index: u32, hr: HRESULT) -> HRESULT {
        if !self.error.is_null() && matches!(hr, DISP_E_TYPEMISMATCH | DISP_E_PARAMNOTFOUND) {
            unsafe { self.error.write_unaligned(index) };
        }
        hr
    }
    fn at(&self, pos: usize) -> Call<Input> {
        self.values
            .get(pos)
            .copied()
            .flatten()
            .ok_or(DISP_E_PARAMNOTOPTIONAL)
    }
    pub(super) fn ty(&self, pos: usize) -> u16 {
        self.values[pos].map_or(VT_EMPTY, |v| v.ty)
    }
    pub(super) fn absent(&self, pos: usize) -> bool {
        self.values[pos].is_none()
    }
    pub(super) fn mismatch(&self, pos: usize) -> HRESULT {
        self.bad(self.values[pos].map_or(0, |v| v.index), DISP_E_TYPEMISMATCH)
    }

    // Never invoke a foreign default property during scalar coercion.
    // MSI object parameters are resolved separately in handle().
    unsafe fn converted<T>(
        &self,
        pos: usize,
        target: u16,
        read: impl FnOnce(u64) -> Call<T>,
    ) -> Call<T> {
        let input = self.at(pos)?;
        if input.ty == target {
            return read(input.data);
        }
        if input.ty == VT_DISPATCH {
            return Err(self.mismatch(pos));
        }
        let mut src = [0u8; 24];
        src[..2].copy_from_slice(&input.ty.to_le_bytes());
        src[8..16].copy_from_slice(&input.data.to_le_bytes());
        let mut dst = [0u8; 24];
        let hr =
            oleaut32::VariantChangeTypeEx(dst.as_mut_ptr(), src.as_ptr(), self.lcid, 1, target);
        let value = if hr < 0 {
            Err(self.bad(input.index, hr))
        } else {
            read(dst.as_ptr().add(8).cast::<u64>().read_unaligned())
        };
        oleaut32::VariantClear(dst.as_mut_ptr());
        value
    }
    pub(super) fn int(&self, pos: usize) -> Call<i32> {
        let arg = self.at(pos)?;
        match arg.ty {
            VT_I2 => Ok(arg.data as i16 as i32),
            VT_I4 | 22 => Ok(arg.data as i32),
            _ => unsafe { self.converted(pos, VT_I4, |v| Ok(v as i32)) },
        }
    }
    pub(super) fn optional_int(&self, pos: usize) -> Call<i32> {
        if self.absent(pos) {
            Ok(0)
        } else {
            self.int(pos)
        }
    }
    pub(super) fn boolean(&self, pos: usize) -> Call<bool> {
        unsafe { self.converted(pos, VT_BOOL, |v| Ok(v as u16 != 0)) }
    }
    pub(super) fn date(&self, pos: usize) -> Call<f64> {
        let arg = self.at(pos)?;
        if arg.ty != VT_DATE {
            return Err(self.mismatch(pos));
        }
        Ok(f64::from_bits(arg.data))
    }
    pub(super) fn text(&self, pos: usize) -> Call<Vec<u16>> {
        unsafe {
            self.converted(pos, VT_BSTR, |value| {
                let b = value as LPCWSTR;
                let n = oleaut32::SysStringLen(b) as usize;
                if n >= 32768 {
                    return Err(DISP_E_EXCEPTION);
                }
                let mut units = crate::strings::read_wide_slice(b, n);
                // The MSI functions consume zero-terminated strings. Never
                // silently redirect a path by accepting an embedded NUL.
                if units.contains(&0) {
                    return Err(self.mismatch(pos));
                }
                units.push(0);
                Ok(units)
            })
        }
    }

    pub(super) fn handle(&self, pos: usize, kind: Kind, optional: bool) -> Call<MSIHANDLE> {
        if optional && self.absent(pos) {
            return Ok(0);
        }
        let arg = self.at(pos)?;
        if optional && arg.data == 0 && matches!(arg.ty, VT_EMPTY | VT_DISPATCH | VT_I2 | VT_I4) {
            return Ok(0);
        }
        if arg.ty != VT_DISPATCH {
            return Err(self.mismatch(pos));
        }
        let found = objects()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(arg.data as usize))
            .copied();
        match found {
            Some((actual, h)) if kind == actual && h != 0 => Ok(h),
            _ => Err(self.mismatch(pos)),
        }
    }
}

unsafe fn bstr(units: &[u16]) -> Call<LPWSTR> {
    let len = u32::try_from(units.len()).map_err(|_| E_OUTOFMEMORY)?;
    let result = oleaut32::SysAllocStringLen(units.as_ptr(), len);
    if result.is_null() {
        Err(E_OUTOFMEMORY)
    } else {
        Ok(result)
    }
}

unsafe fn exception(member: &Member, out: *mut u8) -> Call<()> {
    if out.is_null() {
        return Ok(());
    }
    std::ptr::write_bytes(out, 0, 64);
    let mut description = member.name.to_owned();
    for name in member.params {
        description.push(',');
        description.push_str(name);
    }
    let source = bstr(&"Msi API Error".encode_utf16().collect::<Vec<_>>())?;
    let message = bstr(&description.encode_utf16().collect::<Vec<_>>())
        .inspect_err(|_| oleaut32::SysFreeString(source))?;
    out.cast::<u16>().write_unaligned(1000);
    out.add(8).cast::<LPWSTR>().write_unaligned(source);
    out.add(16).cast::<LPWSTR>().write_unaligned(message);
    Ok(())
}

impl Output {
    pub(super) unsafe fn store(self, out: *mut u8) -> Call<()> {
        if out.is_null() {
            match self {
                Self::Object(obj) => {
                    ComObj::release(obj);
                }
                Self::Enumerator(obj) => {
                    ComObj::release(obj);
                }
                _ => {}
            }
            return Ok(());
        }
        let (tag, payload) = match self {
            Self::Void => (VT_EMPTY, 0u64),
            Self::Number(v) => (VT_I4, v as u32 as u64),
            Self::Bool(v) => (VT_BOOL, if v { 0xffff } else { 0 }),
            Self::Date(v) => (VT_DATE, v.to_bits()),
            Self::Text(value) => (VT_BSTR, bstr(&value)? as u64),
            Self::Object(obj) => (VT_DISPATCH, obj as u64),
            Self::Enumerator(obj) => (VT_UNKNOWN, obj as u64),
        };
        std::ptr::write_bytes(out, 0, 24);
        out.add(8).cast::<u64>().write_unaligned(payload);
        out.cast::<u16>().write_unaligned(tag);
        Ok(())
    }
}

pub(super) unsafe extern "win64" fn invoke(
    this: Interface,
    id: i32,
    iid: *const Guid,
    lcid: u32,
    flags: u16,
    params: *mut c_void,
    result: *mut c_void,
    info: *mut c_void,
    error: *mut u32,
) -> HRESULT {
    let call = || -> Call<()> {
        reserved(iid)?;
        if this.is_null() {
            return Err(E_INVALIDARG);
        }
        let obj = ComObj::inner(this);
        let member = obj
            .kind
            .members()
            .iter()
            .find(|m| m.id == id)
            .ok_or(DISP_E_MEMBERNOTFOUND)?;
        let output = if flags == PUT {
            null_mut()
        } else {
            result.cast::<u8>()
        };
        if !output.is_null() {
            check(output, 24, true)?;
        }
        if !info.is_null() {
            check(info.cast::<u8>(), 64, true)?;
        }
        if !error.is_null() {
            check(error, 1, true)?;
        }
        if output.is_null() && flags & GET != 0 {
            return Err(DISP_E_PARAMNOTOPTIONAL);
        }
        let args = Args::parse(member, flags, lcid, params.cast(), error)?;
        let invocation = operations::run(this, id, &args);
        match invocation {
            Ok(value) => value.store(output),
            Err(hr) => {
                if !output.is_null() {
                    std::ptr::write_bytes(output, 0, 24);
                }
                if hr == DISP_E_EXCEPTION {
                    exception(member, info.cast())?;
                }
                Err(hr)
            }
        }
    };
    call().err().unwrap_or(S_OK)
}
