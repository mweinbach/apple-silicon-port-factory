//! Embedded managed activation and a late-bound COM callable wrapper.
//! Activation follows Wine 12.0-rc2 dlls/mscoree/mscoree_main.c (Paul
//! Chitescu, 2006) and corruntimehost.c (Alistair Leslie-Hughes, 2008),
//! LGPL-2.1-or-later. The wrapper uses this project's embedded CLR heap,
//! method interpreter and Automation marshalling.

use crate::com::{
    com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, Guid, IID_IDispatch,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::clr::{
    self,
    metadata::{MethodSig, SigType},
    vm::{execute_method, lock_vm, CilVal, ClrVm, HeapObjKind, LoadedAssembly},
};
use crate::misc::oleaut32::SysAllocStringLen;
use crate::types::*;
use std::ffi::c_void;
use std::sync::OnceLock;

type Hr<T> = Result<T, HRESULT>;
type Wrapper = ComObj<Managed>;
const COR_E_MEMBERACCESS: HRESULT = 0x8013_151au32 as i32;
const COR_E_TYPEINITIALIZATION: HRESULT = 0x8013_1534u32 as i32;
const DISP_E_UNKNOWNINTERFACE: HRESULT = 0x8002_0001u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;
const DISP_E_TYPEMISMATCH: HRESULT = 0x8002_0005u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_NONAMEDARGS: HRESULT = 0x8002_0007u32 as i32;
const DISP_E_BADINDEX: HRESULT = 0x8002_000bu32 as i32;
const DISP_E_BADPARAMCOUNT: HRESULT = 0x8002_000eu32 as i32;

enum Target {
    ToString,
    BuilderAppend,
    BuilderClear,
    BuilderLength,
    Cil(usize, MethodSig),
}

struct Member {
    name: String,
    property: bool,
    target: Target,
}

struct Managed {
    handle: u32,
    members: Vec<Member>,
}

impl Drop for Managed {
    fn drop(&mut self) {
        clr::mono_gchandle_free(self.handle);
    }
}

fn wide_name(p: LPCWSTR) -> Hr<String> {
    if p.is_null() {
        return Err(E_POINTER);
    }
    let bytes = read_terminated_bytes::<2>(p as usize, 32768).map_err(|_| E_INVALIDARG)?;
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).map_err(|_| E_INVALIDARG)
}

// Binding a fully qualified type to a different loaded assembly with the
// same short type name is unsafe. Only admit identities we can verify.
fn identity_matches(assembly: &LoadedAssembly, filters: &[&str]) -> bool {
    if filters.is_empty() {
        return true;
    }
    let Some(image) = &assembly.image else {
        return false;
    };
    let Some(row) = image.assemblies.first() else {
        return false;
    };
    filters.iter().all(|part| {
        let Some((property, value)) = part.split_once('=') else {
            return false;
        };
        let value = value.trim();
        match property.trim().to_ascii_lowercase().as_str() {
            "version" => {
                let [a, b, c, d] = row.version;
                format!("{a}.{b}.{c}.{d}") == value
            }
            "culture" => {
                let culture = image.get_string(row.culture);
                let name = if culture.is_empty() {
                    "neutral"
                } else {
                    culture
                };
                name.eq_ignore_ascii_case(value)
            }
            "publickeytoken" if row.public_key == 0 => value.eq_ignore_ascii_case("null"),
            "publickeytoken" => {
                super::tokens::token(image.get_blob(row.public_key)).is_ok_and(|bytes| {
                    bytes
                        .iter()
                        .map(|x| format!("{x:02x}"))
                        .collect::<String>()
                        .eq_ignore_ascii_case(value)
                })
            }
            _ => false,
        }
    })
}

fn resolve(vm: &ClrVm, display: &str) -> Hr<(usize, usize)> {
    let mut parts = display.split(',').map(str::trim);
    let full = parts.next().ok_or(E_INVALIDARG)?;
    if full.is_empty() || full.contains(['[', ']', '*', '&', '\u{60}']) {
        return Err(clr::COR_E_TYPELOAD);
    }
    let assembly = parts.next();
    let filters: Vec<_> = parts.collect();
    for a in vm.assemblies.iter().rev() {
        if assembly.is_some_and(|name| !a.name.eq_ignore_ascii_case(name))
            || !identity_matches(a, &filters)
        {
            continue;
        }
        if let Some(class) = vm.find_class_by_full_name_in_assembly(a.id, full) {
            return Ok((a.id, class));
        }
    }
    Err(clr::COR_E_TYPELOAD)
}

fn scalar(sig: &SigType) -> bool {
    matches!(
        sig,
        SigType::Boolean
            | SigType::Char
            | SigType::I1
            | SigType::U1
            | SigType::I2
            | SigType::U2
            | SigType::I4
            | SigType::U4
            | SigType::I8
            | SigType::U8
            | SigType::R4
            | SigType::R8
            | SigType::String
    )
}

// Only publish implemented instance methods and zero-argument property
// getters. A type lacking a default constructor cannot use a parent's.
fn plan(vm: &ClrVm, aid: usize, cid: usize) -> Hr<(Option<usize>, Vec<Member>)> {
    let assembly = &vm.assemblies[aid];
    let class = &vm.classes[cid];
    let mut members = Vec::new();
    let mut constructor = None;
    if let Some(image) = &assembly.image {
        let idx = assembly
            .class_ids
            .iter()
            .position(|&id| id == cid)
            .ok_or(clr::COR_E_TYPELOAD)?;
        let ty = image.type_defs.get(idx).ok_or(clr::COR_E_TYPELOAD)?;
        if ty.flags & 7 != 1 || ty.flags & 0xa0 != 0 || class.is_value_type || class.is_delegate {
            return Err(COR_E_MEMBERACCESS);
        }
        for &mid in &class.methods {
            let method = &vm.methods[mid];
            let sig = &method.sig;
            if method.flags & 0x17 != 6
                || !sig.has_this
                || sig.explicit_this
                || method.body.is_none()
            {
                continue;
            }
            if method.name == ".ctor" && sig.params.is_empty() && sig.ret == SigType::Void {
                constructor = Some(mid);
                continue;
            }
            if method.name.starts_with('.')
                || !sig.params.iter().all(scalar)
                || (sig.ret != SigType::Void && !scalar(&sig.ret))
            {
                continue;
            }
            let property = class
                .properties
                .iter()
                .map(|&id| &vm.properties[id])
                .find(|property| property.getter_method_id == Some(mid) && sig.params.is_empty());
            if property.is_none() && method.flags & 0x0800 != 0 {
                continue;
            }
            members.push(Member {
                name: property.map_or_else(|| method.name.clone(), |p| p.name.clone()),
                property: property.is_some(),
                target: Target::Cil(mid, sig.clone()),
            });
        }
        if constructor.is_none() {
            return Err(clr::COR_E_MISSINGMETHOD);
        }
    } else if cid == vm.core.string_builder {
        for (name, target, property) in [
            ("Append", Target::BuilderAppend, false),
            ("Clear", Target::BuilderClear, false),
            ("Length", Target::BuilderLength, true),
        ] {
            members.push(Member {
                name: name.to_string(),
                target,
                property,
            });
        }
    } else if cid != vm.core.object {
        return Err(clr::COR_E_MISSINGMETHOD);
    }
    if !members
        .iter()
        .any(|m| m.name.eq_ignore_ascii_case("ToString"))
    {
        members.push(Member {
            name: "ToString".to_string(),
            property: false,
            target: Target::ToString,
        });
    }
    Ok((constructor, members))
}

unsafe fn create(display: &str) -> Hr<Managed> {
    super::legacy::start()?;
    let (cid, cctor, ctor, members) = {
        let mut vm = lock_vm();
        let (aid, cid) = resolve(&vm, display)?;
        let (ctor, members) = plan(&vm, aid, cid)?;
        let class = &mut vm.classes[cid];
        let cctor = if class.cctor_ran {
            None
        } else {
            class.cctor_ran = true;
            class.cctor_method_id
        };
        (cid, cctor, ctor, members)
    };
    // The interpreter acquires its own VM lock and can re-enter native code.
    if let Some(mid) = cctor {
        if execute_method(mid, Vec::new()).is_err() {
            lock_vm().classes[cid].cctor_ran = false;
            return Err(COR_E_TYPEINITIALIZATION);
        }
    }
    let (object, handle) = {
        let mut vm = lock_vm();
        let object = if cid == vm.core.string_builder {
            let vt = vm.classes[cid].mono_vtable;
            vm.heap.alloc_string_builder(vt, String::new())
        } else {
            vm.alloc_object_for_class(cid)
        };
        if object == 0 {
            return Err(E_OUTOFMEMORY);
        }
        (object, vm.heap.gchandle_new(object, false, false))
    };
    let instance = Managed { handle, members };
    if let Some(mid) = ctor {
        execute_method(mid, vec![CilVal::Obj(object)]).map_err(|e| clr::vm_err_to_hresult(&e))?;
    }
    Ok(instance)
}

unsafe extern "win64" fn query(
    this: *mut Wrapper,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IDispatch])
}

unsafe extern "win64" fn type_info_count(_this: *mut Wrapper, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    S_OK
}

unsafe extern "win64" fn type_info(
    _this: *mut Wrapper,
    _index: u32,
    _lcid: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(std::ptr::null_mut());
    DISP_E_BADINDEX
}

unsafe extern "win64" fn ids(
    this: *mut Wrapper,
    iid: *const Guid,
    names: *const LPCWSTR,
    count: u32,
    _lcid: u32,
    ids: *mut i32,
) -> HRESULT {
    if this.is_null() || iid.is_null() || names.is_null() || ids.is_null() {
        return E_POINTER;
    }
    if iid.read_unaligned() != Guid::ZERO {
        return DISP_E_UNKNOWNINTERFACE;
    }
    if count == 0 || count > 65535 {
        return E_INVALIDARG;
    }
    if inaccessible(names as usize, 8, false).is_some()
        || inaccessible(ids as usize, count as usize * 4, true).is_some()
    {
        return E_POINTER;
    }
    let name = wide_name(names.read_unaligned());
    for i in 0..count as usize {
        ids.add(i).write_unaligned(-1);
    }
    let Ok(name) = name else {
        return DISP_E_UNKNOWNNAME;
    };
    let Some(idx) = ComObj::inner(this)
        .members
        .iter()
        .position(|m| m.name.eq_ignore_ascii_case(&name))
    else {
        return DISP_E_UNKNOWNNAME;
    };
    ids.write_unaligned(idx as i32 + 1);
    if count == 1 {
        S_OK
    } else {
        DISP_E_UNKNOWNNAME
    }
}

unsafe fn bstr(pointer: usize) -> Hr<Vec<u16>> {
    if pointer == 0 {
        return Ok(Vec::new());
    }
    let prefix = pointer.checked_sub(4).ok_or(E_POINTER)?;
    if inaccessible(prefix, 4, false).is_some() {
        return Err(E_POINTER);
    }
    let len = (prefix as *const u32).read_unaligned() as usize;
    if len % 2 != 0 || len > 64 * 1024 * 1024 || inaccessible(pointer, len, false).is_some() {
        return Err(DISP_E_TYPEMISMATCH);
    }
    Ok(crate::strings::read_wide_slice(pointer as LPCWSTR, len / 2))
}

unsafe fn argument(v: *const u8, sig: &SigType) -> Hr<CilVal> {
    let ty = v.cast::<u16>().read_unaligned();
    let bits = v.add(8).cast::<u64>().read_unaligned();
    Ok(match (sig, ty) {
        (SigType::Boolean, 11) => CilVal::I32(i32::from(bits as u16 != 0)),
        (SigType::I1, 16) => CilVal::I32(bits as i8 as i32),
        (SigType::U1, 17) => CilVal::I32(bits as u8 as i32),
        (SigType::I2, 2) => CilVal::I32(bits as i16 as i32),
        (SigType::U2 | SigType::Char, 18) => CilVal::I32(bits as u16 as i32),
        (SigType::I4, 3 | 22) | (SigType::U4, 19 | 23) => CilVal::I32(bits as i32),
        (SigType::I8, 20) | (SigType::U8, 21) => CilVal::I64(bits as i64),
        (SigType::R4, 4) => CilVal::F64(f32::from_bits(bits as u32) as f64),
        (SigType::R8, 5) => CilVal::F64(f64::from_bits(bits)),
        (SigType::String, 8) if bits == 0 => CilVal::Obj(0),
        (SigType::String, 8) => {
            let value = bstr(bits as usize)?;
            CilVal::Obj(lock_vm().alloc_string_utf16(&value))
        }
        _ => return Err(DISP_E_TYPEMISMATCH),
    })
}

unsafe fn output(v: *mut u8, vt: u16, value: u64) {
    if !v.is_null() {
        let mut data = [0u8; 24];
        data[..2].copy_from_slice(&vt.to_le_bytes());
        data[8..16].copy_from_slice(&value.to_le_bytes());
        v.cast::<[u8; 24]>().write_unaligned(data);
    }
}

unsafe fn string_output(out: *mut u8, units: &[u16]) -> Hr<()> {
    if !out.is_null() {
        let value = SysAllocStringLen(units.as_ptr(), units.len() as u32);
        if value.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        output(out, 8, value as u64);
    }
    Ok(())
}

unsafe fn returned(out: *mut u8, sig: &SigType, value: Option<CilVal>) -> Hr<()> {
    let (ty, bits) = match (sig, value) {
        (SigType::Void, None) => (0, 0),
        (SigType::Boolean, Some(CilVal::I32(i))) => (11, if i != 0 { 0xffff } else { 0 }),
        (SigType::I1, Some(CilVal::I32(i))) => (16, i as u8 as u64),
        (SigType::U1, Some(CilVal::I32(i))) => (17, i as u8 as u64),
        (SigType::I2, Some(CilVal::I32(i))) => (2, i as u16 as u64),
        (SigType::U2 | SigType::Char, Some(CilVal::I32(i))) => (18, i as u16 as u64),
        (SigType::I4, Some(CilVal::I32(i))) => (3, i as u32 as u64),
        (SigType::U4, Some(CilVal::I32(i))) => (19, i as u32 as u64),
        (SigType::I8, Some(CilVal::I64(i))) => (20, i as u64),
        (SigType::U8, Some(CilVal::I64(i))) => (21, i as u64),
        (SigType::R4, Some(CilVal::F64(n))) => (4, (n as f32).to_bits() as u64),
        (SigType::R8, Some(CilVal::F64(n))) => (5, n.to_bits()),
        (SigType::String, Some(CilVal::Obj(0))) => (8, 0),
        (SigType::String, Some(CilVal::Obj(p))) => {
            let units = lock_vm()
                .heap
                .read_string_utf16(p)
                .ok_or(DISP_E_TYPEMISMATCH)?;
            return string_output(out, &units);
        }
        _ => return Err(DISP_E_TYPEMISMATCH),
    };
    output(out, ty, bits);
    Ok(())
}

unsafe fn dispatch(
    this: *mut Wrapper,
    id: i32,
    flags: u16,
    params: *const u8,
    out: *mut u8,
    arg_error: *mut u32,
) -> Hr<()> {
    let instance = ComObj::inner(this);
    let member = instance
        .members
        .get((id as usize).wrapping_sub(1))
        .ok_or(DISP_E_MEMBERNOTFOUND)?;
    let kind = if member.property { 2 } else { 1 };
    if flags & kind == 0 {
        return Err(DISP_E_MEMBERNOTFOUND);
    }
    if params.is_null()
        || inaccessible(params as usize, 24, false).is_some()
        || (!out.is_null() && inaccessible(out as usize, 24, true).is_some())
    {
        return Err(E_POINTER);
    }
    let args = params.cast::<*const u8>().read_unaligned();
    let count = params.add(16).cast::<u32>().read_unaligned() as usize;
    if params.add(20).cast::<u32>().read_unaligned() != 0 {
        return Err(DISP_E_NONAMEDARGS);
    }
    let needed = match &member.target {
        Target::BuilderAppend => 1,
        Target::Cil(_, sig) => sig.params.len(),
        _ => 0,
    };
    if count != needed {
        return Err(DISP_E_BADPARAMCOUNT);
    }
    if count != 0 && (args.is_null() || inaccessible(args as usize, count * 24, false).is_some()) {
        return Err(E_POINTER);
    }
    let object = clr::mono_gchandle_get_target(instance.handle) as usize;
    if object == 0 {
        return Err(E_FAIL);
    }
    match &member.target {
        Target::ToString => {
            let text = lock_vm().format_val_to_string(CilVal::Obj(object));
            string_output(out, &text.encode_utf16().collect::<Vec<_>>())?;
        }
        Target::Cil(mid, sig) => {
            let mut values = Vec::with_capacity(count + 1);
            values.push(CilVal::Obj(object));
            for (i, ty) in sig.params.iter().enumerate() {
                // Automation passes positional arguments in reverse order.
                let index = count - i - 1;
                match argument(args.add(index * 24), ty) {
                    Ok(value) => values.push(value),
                    Err(hr) => {
                        if !arg_error.is_null() {
                            arg_error.write_unaligned(index as u32);
                        }
                        return Err(hr);
                    }
                }
            }
            let value = execute_method(*mid, values).map_err(|e| clr::vm_err_to_hresult(&e))?;
            returned(out, &sig.ret, value)?;
        }
        Target::BuilderLength | Target::BuilderClear | Target::BuilderAppend => {
            let mut vm = lock_vm();
            let Some(HeapObjKind::StringBuilder { buf }) = vm.heap.get_managed_mut(object) else {
                return Err(E_FAIL);
            };
            match member.target {
                Target::BuilderLength => {
                    output(out, 3, buf.encode_utf16().count() as u64);
                    return Ok(());
                }
                Target::BuilderAppend => {
                    if args.cast::<u16>().read_unaligned() != 8 {
                        if !arg_error.is_null() {
                            arg_error.write_unaligned(0);
                        }
                        return Err(DISP_E_TYPEMISMATCH);
                    }
                    let units = bstr(args.add(8).cast::<usize>().read_unaligned())?;
                    buf.push_str(&String::from_utf16(&units).map_err(|_| DISP_E_TYPEMISMATCH)?);
                }
                Target::BuilderClear => buf.clear(),
                _ => return Err(DISP_E_MEMBERNOTFOUND),
            }
            if !out.is_null() {
                com_add_ref(this);
                output(out, 9, this as u64);
            }
        }
    }
    Ok(())
}

unsafe extern "win64" fn invoke(
    this: *mut Wrapper,
    id: i32,
    iid: *const Guid,
    _lcid: u32,
    flags: u16,
    params: *const u8,
    out: *mut u8,
    _exception: *mut c_void,
    arg_error: *mut u32,
) -> HRESULT {
    if this.is_null() || iid.is_null() {
        return E_POINTER;
    }
    if iid.read_unaligned() != Guid::ZERO {
        return DISP_E_UNKNOWNINTERFACE;
    }
    com_add_ref(this);
    let result = dispatch(this, id, flags, params, out, arg_error);
    com_release(this);
    result.map_or_else(|hr| hr, |_| S_OK)
}

fn vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Managed> as *const () as usize,
            com_release::<Managed> as *const () as usize,
            type_info_count as *const () as usize,
            type_info as *const () as usize,
            ids as *const () as usize,
            invoke as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn ClrCreateManagedInstance(
    name: LPCWSTR,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(std::ptr::null_mut());
    if iid.is_null() || inaccessible(iid as usize, 16, false).is_some() {
        return E_POINTER;
    }
    let requested = iid.read_unaligned();
    let display = match wide_name(name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let instance = match create(&display) {
        Ok(obj) => obj,
        Err(hr) => return hr,
    };
    if inaccessible(out as usize, 8, true).is_some() {
        return E_POINTER;
    }
    let object = ComObj::new(vtable(), instance);
    let hr = query(object, &requested, out);
    com_release(object);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IUnknown;
    use crate::misc::clr::metadata::test_asm::{TestAsmBuilder, TestMethodBody};
    use crate::misc::oleaut32::{SysFreeString, SysStringLen};
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    unsafe fn lookup(object: *mut Wrapper, name: &str) -> i32 {
        let name = to_wide_z(name);
        let mut id = -1;
        assert_eq!(
            ids(object, &Guid::ZERO, &name.as_ptr(), 1, 0, &mut id),
            S_OK
        );
        id
    }

    #[test]
    fn constructor_runs_cil_and_automation_invokes_the_same_instance() {
        let mut b = TestAsmBuilder::new("InteropCalculator");
        let reference = b.add_assembly_ref("mscorlib");
        let root = b.add_type_ref(reference, "System", "Object");
        b.add_type_def("Interop", "Calculator", Some(root));
        let field = b.add_field(1, "value", 8);
        let mut ctor = vec![0x02, 0x1f, 42, 0x7d]; // this.value = 42
        ctor.extend_from_slice(&field.to_le_bytes());
        ctor.push(0x2a);
        b.add_method(
            0x1886,
            0,
            ".ctor",
            &[0x20, 0, 1],
            Some(TestMethodBody::tiny(ctor)),
        );
        let mut sub = vec![0x02, 0x7b];
        sub.extend_from_slice(&field.to_le_bytes());
        sub.extend_from_slice(&[0x03, 0x59, 0x2a]); // return this.value - arg
        b.add_method(
            6,
            0,
            "Subtract",
            &[0x20, 1, 8, 8],
            Some(TestMethodBody::tiny(sub)),
        );
        b.add_type_def("Interop", "NoCtor", Some(root));
        lock_vm().load_assembly_bytes(&b.build(), None).unwrap();
        unsafe {
            let mut wrapper = null_mut();
            let instantiate = |text: &str, out: *mut *mut c_void| {
                ClrCreateManagedInstance(to_wide_z(text).as_ptr(), &IID_IDispatch, out)
            };
            assert_eq!(
                instantiate("Interop.Calculator, Wrong", &mut wrapper),
                clr::COR_E_TYPELOAD
            );
            assert_eq!(
                instantiate(
                    "Interop.Calculator, InteropCalculator, Version=2.0.0.0",
                    &mut wrapper
                ),
                clr::COR_E_TYPELOAD
            );
            assert_eq!(
                instantiate("Interop.NoCtor, InteropCalculator", &mut wrapper),
                clr::COR_E_MISSINGMETHOD
            );
            assert!(wrapper.is_null());
            assert_eq!(instantiate("Interop.Calculator, InteropCalculator, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null",&mut wrapper),S_OK);
            let ptr = wrapper.cast::<Wrapper>();
            let root = Wrapper::inner(ptr).handle;
            let id = lookup(ptr, "subtract");
            let arg = [3u64, 7, 0];
            let params = [arg.as_ptr() as u64, 0, 1];
            let mut result = [0xabu8; 26];
            let value = result.as_mut_ptr().add(1);
            assert_eq!(
                invoke(
                    ptr,
                    id,
                    &Guid::ZERO,
                    0,
                    1,
                    params.as_ptr().cast(),
                    value,
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(value.cast::<u16>().read_unaligned(), 3);
            assert_eq!(value.add(8).cast::<i32>().read_unaligned(), 35);
            assert_eq!([result[0], result[25]], [0xab; 2]);
            let bad = [11u64, 0, 0];
            let params = [bad.as_ptr() as u64, 0, 1];
            let mut index = 0xffff;
            assert_eq!(
                invoke(
                    ptr,
                    id,
                    &Guid::ZERO,
                    0,
                    1,
                    params.as_ptr().cast(),
                    value,
                    null_mut(),
                    &mut index
                ),
                DISP_E_TYPEMISMATCH
            );
            assert_eq!(index, 0);
            assert_eq!(value.add(8).cast::<i32>().read_unaligned(), 35);
            assert!(!clr::mono_gchandle_get_target(root).is_null());
            assert_eq!(com_release(ptr), 0);
            assert!(clr::mono_gchandle_get_target(root).is_null());
        }
    }

    #[test]
    fn activation_and_dispatch_identity_and_string_ownership() {
        unsafe {
            let mut wrapper = null_mut();
            assert_eq!(
                ClrCreateManagedInstance(null(), &IID_IUnknown, &mut wrapper),
                E_POINTER
            );
            let name = to_wide_z("System.Object, mscorlib");
            assert_eq!(
                ClrCreateManagedInstance(name.as_ptr(), &Guid::ZERO, &mut wrapper),
                E_NOINTERFACE
            );
            assert!(wrapper.is_null());
            assert_eq!(
                ClrCreateManagedInstance(name.as_ptr(), &IID_IUnknown, &mut wrapper),
                S_OK
            );
            let ptr = wrapper.cast::<Wrapper>();
            let mut dispatch = null_mut();
            assert_eq!(query(ptr, &IID_IDispatch, &mut dispatch), S_OK);
            assert_eq!(dispatch, wrapper);
            let mut variant = [0u64; 3];
            let params = [0u64; 3];
            assert_eq!(
                invoke(
                    ptr,
                    lookup(ptr, "ToString"),
                    &Guid::ZERO,
                    0,
                    1,
                    params.as_ptr().cast(),
                    variant.as_mut_ptr().cast(),
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(variant[0], 8);
            let s = variant[1] as *mut u16;
            let units = crate::strings::read_wide_slice(s, SysStringLen(s) as usize);
            assert_eq!(String::from_utf16(&units).unwrap(), "System.Object");
            SysFreeString(s);
            assert_eq!(com_release(ptr), 1);
            assert_eq!(com_release(ptr), 0);
        }
    }
}
