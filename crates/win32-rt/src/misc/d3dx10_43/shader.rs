//! D3DX10 and D3DX11 async shader data processors, and DX10 effect loaders.
//! File, resource, precompiled input and failure ordering follow Wine 12
//! dlls/d3dx9_36/d3dx10_compiler.c (Nikolay Sivov for CodeWeavers, 2021,
//! LGPL-2.1-or-later). SDK signatures are from D3DX10Async.h and D3DX11Async.h.

use super::texture::{self, overlap, writable, Api, Input, Source};
use crate::com::ComPtr;
use crate::d3d12::blob;
use crate::misc::d3d10::{D3D10CreateEffectFromMemory, D3D10CreateEffectPoolFromMemory};
use crate::misc::d3dcompiler_47::{
    compile_preprocessed,
    preproc::{preprocess_hlsl_source, read_guest_defines},
    shader_arg,
};
use crate::misc::d3dx9_43::{checked_method, checked_range};
use crate::misc::dbghelp::paths_local::Unit;
use crate::types::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, HRESULT, LPCSTR, LPCWSTR, S_OK};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};

type Object = *mut c_void;
type Out = *mut Object;
type Result<T> = std::result::Result<T, HRESULT>;
const D3DERR_INVALIDCALL: HRESULT = 0x8876086cu32 as HRESULT;

#[derive(Clone, Copy)]
enum Filename {
    A(LPCSTR),
    W(LPCWSTR),
}
impl Filename {
    unsafe fn read(self) -> Result<String> {
        match self {
            Self::A(s) => shader_arg(s, "").ok_or(E_INVALIDARG),
            Self::W(s) if s.is_null() => Ok(String::new()),
            Self::W(s) => u16::read(s, 32768).map_err(|_| E_INVALIDARG),
        }
    }
}
struct Arguments {
    filename: String,
    defines: Vec<(String, String)>,
    include: usize,
    target: Option<String>,
    flags: u32,
    fx_flags: u32,
}
impl Arguments {
    unsafe fn snapshot(
        name: Filename,
        defines: *const c_void,
        include: Object,
        profile: LPCSTR,
        flags: u32,
        fx_flags: u32,
    ) -> Result<Self> {
        let filename = name.read()?;
        let target = if profile.is_null() {
            None
        } else {
            Some(shader_arg(profile, "").ok_or(E_INVALIDARG)?)
        };
        let defines = read_guest_defines(defines).ok_or(E_INVALIDARG)?;
        Ok(Self {
            filename,
            defines,
            include: include as usize,
            target,
            flags,
            fx_flags,
        })
    }
}

enum Task {
    Compiler {
        entry: String,
        code: usize,
    },
    Preprocessor {
        code: usize,
    },
    Effect {
        device: ComPtr,
        parent: Option<ComPtr>,
        pool: bool,
        legacy: bool,
    },
}

enum Ready {
    Idle,
    Busy,
    Shader,
    Effect(Arc<Vec<u8>>),
}

pub(super) struct Processor {
    args: Arguments,
    task: Task,
    errors: usize,
    ready: Mutex<Ready>,
}

unsafe fn retain(ptr: Object) -> Result<ComPtr> {
    if ptr.is_null() {
        return Err(E_FAIL);
    }
    checked_method(ptr, 1)?;
    checked_method(ptr, 2)?;
    ComPtr::retain(ptr).ok_or(E_INVALIDARG)
}

fn validate_outputs(out: Out, errors: Out, hr: *mut HRESULT) -> Result<()> {
    if !writable(out)
        || (!errors.is_null() && !writable(errors))
        || (!hr.is_null() && !writable(hr))
        || overlap(out, errors)
        || overlap(errors, hr)
        || overlap(out, hr)
    {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

impl Processor {
    fn new(args: Arguments, task: Task, errors: Out) -> Self {
        Self {
            args,
            task,
            errors: errors as usize,
            ready: Mutex::new(Ready::Idle),
        }
    }
    unsafe fn effect(
        args: Arguments,
        device: Object,
        parent: Object,
        pool: bool,
        legacy: bool,
        errors: Out,
    ) -> Result<Self> {
        if !errors.is_null() && !writable(errors) {
            return Err(E_INVALIDARG);
        }
        let device = retain(device)?;
        let parent = if parent.is_null() {
            None
        } else {
            Some(retain(parent)?)
        };
        Ok(Self::new(
            args,
            Task::Effect {
                device,
                parent,
                pool,
                legacy,
            },
            errors,
        ))
    }

    unsafe fn diagnostic(&self, reason: &str, hr: HRESULT) -> HRESULT {
        if self.errors != 0 {
            let out = self.errors as Out;
            if !writable(out) {
                return E_INVALIDARG;
            }
            out.write_unaligned(blob::error(reason));
        } else if hr < 0 {
            log::warn!("D3DX shader processing failed: {reason}");
        }
        hr
    }

    unsafe fn prepare(&self, data: Object, size: usize) -> Result<Ready> {
        if size > texture::LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        if size == 0 || checked_range(data.cast::<u8>(), size, false).is_err() {
            return Err(E_FAIL);
        }
        let code = match self.task {
            Task::Compiler { code, .. } | Task::Preprocessor { code } => code as Out,
            Task::Effect { .. } => null_mut(),
        };
        let errors = self.errors as Out;
        if (!errors.is_null() && !writable(errors)) || (!code.is_null() && !writable(code)) {
            return Err(E_INVALIDARG);
        }
        let input = std::slice::from_raw_parts(data.cast::<u8>(), size);
        if matches!(self.task, Task::Effect { .. }) && input.starts_with(b"DXBC") {
            let copy = input.to_vec();
            if !errors.is_null() {
                errors.write_unaligned(null_mut());
            }
            return Ok(Ready::Effect(Arc::new(copy)));
        }
        // The include handler may re-enter or free guest memory. Do not
        // borrow the source or hold a registry/processor lock over it.
        let text = String::from_utf8_lossy(input).into_owned();
        if !code.is_null() {
            code.write_unaligned(null_mut());
        }
        if !errors.is_null() {
            errors.write_unaligned(null_mut());
        }
        let a = &self.args;
        if matches!(self.task, Task::Effect { .. }) && a.target.is_none() {
            return Err(
                self.diagnostic("FX10 source requires a target profile", D3DERR_INVALIDCALL)
            );
        }
        let include = a.include as Object;
        if a.include > 1 {
            checked_method(include, 0)?;
            checked_method(include, 1)?;
        }
        let source = preprocess_hlsl_source(
            text.trim_end_matches('\0'),
            &a.filename,
            &a.defines,
            include,
        )
        .map_err(|s| self.diagnostic(&s, E_FAIL))?;
        let (bytes, warnings) = match &self.task {
            Task::Preprocessor { .. } => {
                let mut bytes = source.into_bytes();
                bytes.push(0);
                (bytes, String::new())
            }
            Task::Compiler { entry, .. } => compile_preprocessed(
                &source,
                &a.filename,
                entry,
                a.target.as_deref().ok_or(E_INVALIDARG)?,
                a.flags,
                a.fx_flags,
                false,
            )
            .map_err(|s| self.diagnostic(&s, E_FAIL))?,
            Task::Effect { legacy, .. } => {
                let target = a.target.as_deref().ok_or(E_INVALIDARG)?;
                if !matches!(target, "fx_4_0" | "fx_4_1") {
                    return Err(self.diagnostic("expected fx_4_0 or fx_4_1", E_FAIL));
                }
                compile_preprocessed(
                    &source,
                    &a.filename,
                    "main",
                    target,
                    a.flags,
                    a.fx_flags,
                    *legacy,
                )
                .map_err(|s| self.diagnostic(&s, E_FAIL))?
            }
        };

        if code.is_null() {
            return Ok(Ready::Effect(Arc::new(bytes)));
        }
        if !writable(code) || (!errors.is_null() && !writable(errors)) {
            return Err(E_INVALIDARG);
        }
        if !warnings.is_empty() {
            self.diagnostic(&warnings, S_OK);
        }
        code.write_unaligned(blob::new(bytes));
        Ok(Ready::Shader)
    }

    pub(super) unsafe fn process(&self, data: Object, size: usize) -> HRESULT {
        {
            let mut ready = self.ready.lock().unwrap();
            if matches!(*ready, Ready::Busy) {
                return E_FAIL;
            }
            *ready = Ready::Busy;
        }
        let result = self.prepare(data, size);
        let mut slot = self.ready.lock().unwrap();
        match result {
            Ok(value) => {
                *slot = value;
                S_OK
            }
            Err(hr) => {
                *slot = Ready::Idle;
                hr
            }
        }
    }

    pub(super) unsafe fn create(&self, out: Out) -> HRESULT {
        let bytes = match &*self.ready.lock().unwrap() {
            Ready::Idle | Ready::Busy => return E_FAIL,
            Ready::Shader => return S_OK,
            Ready::Effect(bytes) => Arc::clone(bytes),
        };
        let Task::Effect {
            device,
            parent,
            pool,
            ..
        } = &self.task
        else {
            return E_FAIL;
        };
        if !writable(out) || overlap(out, self.errors as Out) {
            return E_INVALIDARG;
        }
        let ptr = bytes.as_ptr().cast();
        let size = bytes.len();
        if *pool {
            D3D10CreateEffectPoolFromMemory(ptr, size, self.args.fx_flags, device.as_ptr(), out)
        } else {
            D3D10CreateEffectFromMemory(
                ptr,
                size,
                self.args.fx_flags,
                device.as_ptr(),
                parent.as_ref().map_or(null_mut(), ComPtr::as_ptr),
                out,
            )
        }
    }
}

unsafe fn publish(out: Out, processor: Result<Processor>) -> HRESULT {
    match processor {
        Ok(processor) if writable(out) => {
            out.write_unaligned(texture::register_shader(processor));
            S_OK
        }
        Ok(_) => E_INVALIDARG,
        Err(hr) => hr,
    }
}

unsafe fn compiler(
    name: Filename,
    defines: *const c_void,
    include: Object,
    entry: LPCSTR,
    profile: LPCSTR,
    flags: u32,
    fx_flags: u32,
    code: Out,
    errors: Out,
    preprocess: bool,
) -> Result<Processor> {
    validate_outputs(code, errors, null_mut())?;
    let args = Arguments::snapshot(name, defines, include, profile, flags, fx_flags)?;
    let task = if preprocess {
        Task::Preprocessor {
            code: code as usize,
        }
    } else {
        if args.target.is_none() {
            return Err(E_INVALIDARG);
        }
        let entry = shader_arg(entry, "main").ok_or(E_INVALIDARG)?;
        Task::Compiler {
            entry,
            code: code as usize,
        }
    };
    Ok(Processor::new(args, task, errors))
}

pub unsafe extern "win64" fn D3DX10CreateAsyncCompilerProcessor(
    filename: LPCSTR,
    defines: *const c_void,
    include: Object,
    entry: LPCSTR,
    profile: LPCSTR,
    flags1: u32,
    flags2: u32,
    code: Out,
    errors: Out,
    out: Out,
) -> HRESULT {
    if !writable(out) || overlap(out, code) || overlap(out, errors) {
        return E_INVALIDARG;
    }
    publish(
        out,
        compiler(
            Filename::A(filename),
            defines,
            include,
            entry,
            profile,
            flags1,
            flags2,
            code,
            errors,
            false,
        ),
    )
}

pub unsafe extern "win64" fn D3DX10CreateAsyncShaderPreprocessProcessor(
    filename: LPCSTR,
    defines: *const c_void,
    include: Object,
    code: Out,
    errors: Out,
    out: Out,
) -> HRESULT {
    if !writable(out) || overlap(out, code) || overlap(out, errors) {
        return E_INVALIDARG;
    }
    publish(
        out,
        compiler(
            Filename::A(filename),
            defines,
            include,
            null(),
            null(),
            0,
            0,
            code,
            errors,
            true,
        ),
    )
}

pub unsafe extern "win64" fn D3DX10CreateAsyncEffectCreateProcessor(
    filename: LPCSTR,
    defines: *const c_void,
    include: Object,
    profile: LPCSTR,
    flags: u32,
    fx_flags: u32,
    device: Object,
    parent: Object,
    errors: Out,
    out: Out,
) -> HRESULT {
    if !writable(out) || overlap(out, errors) {
        return E_INVALIDARG;
    }
    let args = Arguments::snapshot(
        Filename::A(filename),
        defines,
        include,
        profile,
        flags,
        fx_flags,
    );
    publish(
        out,
        args.and_then(|args| Processor::effect(args, device, parent, false, false, errors)),
    )
}

pub unsafe extern "win64" fn D3DX10CreateAsyncEffectPoolCreateProcessor(
    filename: LPCSTR,
    defines: *const c_void,
    include: Object,
    profile: LPCSTR,
    flags: u32,
    fx_flags: u32,
    device: Object,
    errors: Out,
    out: Out,
) -> HRESULT {
    if !writable(out) || overlap(out, errors) {
        return E_INVALIDARG;
    }
    let args = Arguments::snapshot(
        Filename::A(filename),
        defines,
        include,
        profile,
        flags,
        fx_flags,
    );
    publish(
        out,
        args.and_then(|args| Processor::effect(args, device, null_mut(), true, false, errors)),
    )
}

// Source::File is loaded before diagnosing effect options in synchronous
// mode. An absent file or resource leaves both output pointers untouched.
unsafe fn effect(
    input: Input,
    filename: Filename,
    defines: *const c_void,
    include: Object,
    profile: LPCSTR,
    flags: u32,
    fx_flags: u32,
    device: Object,
    parent: Object,
    pump: Object,
    out: Out,
    errors: Out,
    result: *mut HRESULT,
    pool: bool,
    legacy: bool,
) -> HRESULT {
    let include = if include.is_null() && !matches!(input, Input::Resource(..)) {
        1usize as Object
    } else {
        include
    };
    let mut source = match Source::shader(Api::D3D10, input) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let mut binary = false;
    if pump.is_null() {
        if let Err(hr) = source.load() {
            return hr;
        }
        if let Ok((ptr, size)) = source.data() {
            binary = size >= 4 && (ptr as *const [u8; 4]).read_unaligned() == *b"DXBC";
        }
    } else if checked_method(pump, 3).is_err() {
        return E_INVALIDARG;
    }
    if device.is_null() {
        return E_FAIL;
    }
    if let Err(hr) = validate_outputs(out, errors, result) {
        return hr;
    }
    let args = if binary {
        Arguments {
            filename: String::new(),
            defines: Vec::new(),
            include: 0,
            target: None,
            flags,
            fx_flags,
        }
    } else {
        match Arguments::snapshot(filename, defines, include, profile, flags, fx_flags) {
            Ok(args) => args,
            Err(hr) => return hr,
        }
    };
    let processor = match Processor::effect(args, device, parent, pool, legacy, errors) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !pump.is_null() {
        return texture::submit(
            source,
            texture::register_shader(processor),
            pump,
            out,
            result,
        );
    }
    // The completion HRESULT belongs to the asynchronous path. Wine
    // returns the synchronous HRESULT directly without touching it.
    match source.data() {
        Ok((ptr, len)) => {
            let hr = processor.process(ptr as Object, len);
            if hr < 0 {
                hr
            } else {
                processor.create(out)
            }
        }
        Err(hr) => hr,
    }
}

pub(in crate::misc) unsafe fn async_shader(
    api: Api,
    input: Input,
    filename: LPCSTR,
    defines: *const c_void,
    include: Object,
    entry: LPCSTR,
    profile: LPCSTR,
    flags: u32,
    fx_flags: u32,
    pump: Object,
    code: Out,
    errors: Out,
    result: *mut HRESULT,
    preprocess: bool,
) -> HRESULT {
    if let Err(hr) = validate_outputs(code, errors, result) {
        return hr;
    }
    if checked_method(pump, 3).is_err() {
        return E_INVALIDARG;
    }
    let source = match Source::shader(api, input) {
        Ok(source) => source,
        Err(hr) => return hr,
    };
    let processor = match compiler(
        Filename::A(filename),
        defines,
        include,
        entry,
        profile,
        flags,
        fx_flags,
        code,
        errors,
        preprocess,
    ) {
        Ok(processor) => processor,
        Err(hr) => return hr,
    };
    texture::submit(
        source,
        texture::register_shader(processor),
        pump,
        null_mut(),
        result,
    )
}

// Through SDK 39, compilation preserves empty constant
// buffers, including $Globals. The bytecode loader is version independent.
macro_rules! effect_calls {
    ($legacy:expr) => {
        pub unsafe extern "win64" fn D3DX10CreateEffectFromMemory(
            data: *const c_void,
            size: usize,
            filename: LPCSTR,
            defines: *const c_void,
            include: Object,
            profile: LPCSTR,
            flags: u32,
            fx_flags: u32,
            device: Object,
            parent: Object,
            pump: Object,
            out: Out,
            errors: Out,
            result: *mut HRESULT,
        ) -> HRESULT {
            effect(
                Input::Memory(data, size),
                Filename::A(filename),
                defines,
                include,
                profile,
                flags,
                fx_flags,
                device,
                parent,
                pump,
                out,
                errors,
                result,
                false,
                $legacy,
            )
        }
        pub unsafe extern "win64" fn D3DX10CreateEffectFromFileA(
            filename: LPCSTR,
            defines: *const c_void,
            include: Object,
            profile: LPCSTR,
            flags: u32,
            fx_flags: u32,
            device: Object,
            parent: Object,
            pump: Object,
            out: Out,
            errors: Out,
            result: *mut HRESULT,
        ) -> HRESULT {
            effect(
                Input::FileA(filename),
                Filename::A(filename),
                defines,
                include,
                profile,
                flags,
                fx_flags,
                device,
                parent,
                pump,
                out,
                errors,
                result,
                false,
                $legacy,
            )
        }
        pub unsafe extern "win64" fn D3DX10CreateEffectFromFileW(
            filename: LPCWSTR,
            defines: *const c_void,
            include: Object,
            profile: LPCSTR,
            flags: u32,
            fx_flags: u32,
            device: Object,
            parent: Object,
            pump: Object,
            out: Out,
            errors: Out,
            result: *mut HRESULT,
        ) -> HRESULT {
            effect(
                Input::FileW(filename),
                Filename::W(filename),
                defines,
                include,
                profile,
                flags,
                fx_flags,
                device,
                parent,
                pump,
                out,
                errors,
                result,
                false,
                $legacy,
            )
        }
        pub unsafe extern "win64" fn D3DX10CreateEffectFromResourceA(
            module: Object,
            name: LPCSTR,
            filename: LPCSTR,
            defines: *const c_void,
            include: Object,
            profile: LPCSTR,
            flags: u32,
            fx_flags: u32,
            device: Object,
            parent: Object,
            pump: Object,
            out: Out,
            errors: Out,
            result: *mut HRESULT,
        ) -> HRESULT {
            effect(
                Input::Resource(module, name as usize, false),
                Filename::A(filename),
                defines,
                include,
                profile,
                flags,
                fx_flags,
                device,
                parent,
                pump,
                out,
                errors,
                result,
                false,
                $legacy,
            )
        }
        pub unsafe extern "win64" fn D3DX10CreateEffectFromResourceW(
            module: Object,
            name: LPCWSTR,
            filename: LPCWSTR,
            defines: *const c_void,
            include: Object,
            profile: LPCSTR,
            flags: u32,
            fx_flags: u32,
            device: Object,
            parent: Object,
            pump: Object,
            out: Out,
            errors: Out,
            result: *mut HRESULT,
        ) -> HRESULT {
            effect(
                Input::Resource(module, name as usize, true),
                Filename::W(filename),
                defines,
                include,
                profile,
                flags,
                fx_flags,
                device,
                parent,
                pump,
                out,
                errors,
                result,
                false,
                $legacy,
            )
        }
    };
}
effect_calls!(false);
pub mod legacy {
    use super::*;
    effect_calls!(true);
}
pub unsafe extern "win64" fn D3DX10CreateEffectPoolFromMemory(
    data: *const c_void,
    size: usize,
    filename: LPCSTR,
    defines: *const c_void,
    include: Object,
    profile: LPCSTR,
    flags: u32,
    fx_flags: u32,
    device: Object,
    pump: Object,
    out: Out,
    errors: Out,
    result: *mut HRESULT,
) -> HRESULT {
    effect(
        Input::Memory(data, size),
        Filename::A(filename),
        defines,
        include,
        profile,
        flags,
        fx_flags,
        device,
        null_mut(),
        pump,
        out,
        errors,
        result,
        true,
        false,
    )
}
pub unsafe extern "win64" fn D3DX10CreateEffectPoolFromFileA(
    filename: LPCSTR,
    defines: *const c_void,
    include: Object,
    profile: LPCSTR,
    flags: u32,
    fx_flags: u32,
    device: Object,
    pump: Object,
    out: Out,
    errors: Out,
    result: *mut HRESULT,
) -> HRESULT {
    effect(
        Input::FileA(filename),
        Filename::A(filename),
        defines,
        include,
        profile,
        flags,
        fx_flags,
        device,
        null_mut(),
        pump,
        out,
        errors,
        result,
        true,
        false,
    )
}
pub unsafe extern "win64" fn D3DX10CreateEffectPoolFromFileW(
    filename: LPCWSTR,
    defines: *const c_void,
    include: Object,
    profile: LPCSTR,
    flags: u32,
    fx_flags: u32,
    device: Object,
    pump: Object,
    out: Out,
    errors: Out,
    result: *mut HRESULT,
) -> HRESULT {
    effect(
        Input::FileW(filename),
        Filename::W(filename),
        defines,
        include,
        profile,
        flags,
        fx_flags,
        device,
        null_mut(),
        pump,
        out,
        errors,
        result,
        true,
        false,
    )
}
pub unsafe extern "win64" fn D3DX10CreateEffectPoolFromResourceA(
    module: Object,
    name: LPCSTR,
    filename: LPCSTR,
    defines: *const c_void,
    include: Object,
    profile: LPCSTR,
    flags: u32,
    fx_flags: u32,
    device: Object,
    pump: Object,
    out: Out,
    errors: Out,
    result: *mut HRESULT,
) -> HRESULT {
    effect(
        Input::Resource(module, name as usize, false),
        Filename::A(filename),
        defines,
        include,
        profile,
        flags,
        fx_flags,
        device,
        null_mut(),
        pump,
        out,
        errors,
        result,
        true,
        false,
    )
}
pub unsafe extern "win64" fn D3DX10CreateEffectPoolFromResourceW(
    module: Object,
    name: LPCWSTR,
    filename: LPCWSTR,
    defines: *const c_void,
    include: Object,
    profile: LPCSTR,
    flags: u32,
    fx_flags: u32,
    device: Object,
    pump: Object,
    out: Out,
    errors: Out,
    result: *mut HRESULT,
) -> HRESULT {
    effect(
        Input::Resource(module, name as usize, true),
        Filename::W(filename),
        defines,
        include,
        profile,
        flags,
        fx_flags,
        device,
        null_mut(),
        pump,
        out,
        errors,
        result,
        true,
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_release, com_call_slot, com_release, register_vtable_once, ComObj,
    };
    use crate::d3d12::com::Obj;
    use std::sync::OnceLock;

    #[test]
    fn processor_snapshots_and_invalidates_prior_work() {
        unsafe {
            let source = b"float NAME;";
            let mut replacement = *b"Initial\0";
            let macros = [
                c"NAME".as_ptr().cast::<u8>(),
                replacement.as_ptr(),
                null(),
                null(),
            ];
            let mut output = 0x1234 as Object;
            let mut errors = 0x1234 as Object;
            let mut proc = null_mut();
            assert_eq!(
                D3DX10CreateAsyncShaderPreprocessProcessor(
                    null(),
                    macros.as_ptr().cast(),
                    null_mut(),
                    &mut output,
                    &mut output,
                    &mut proc
                ),
                E_INVALIDARG
            );
            assert_eq!(output as usize, 0x1234);
            assert_eq!(
                D3DX10CreateAsyncShaderPreprocessProcessor(
                    null(),
                    macros.as_ptr().cast(),
                    null_mut(),
                    &mut output,
                    &mut errors,
                    &mut proc
                ),
                S_OK
            );
            replacement[0] = b'B';
            std::hint::black_box(&replacement);
            assert_eq!(
                texture::invoke_proc_create_device_object(proc, null_mut()),
                Some(E_FAIL)
            );
            assert_eq!(
                texture::invoke_proc_process(proc, source.as_ptr().cast_mut().cast(), source.len()),
                Some(S_OK)
            );
            assert!(errors.is_null());
            let bytes = &Obj::get(output.cast::<Obj<blob::Blob>>()).0;
            assert!(std::str::from_utf8(bytes).unwrap().contains("Initial"));
            assert_eq!(com_call_release(output), 0);
            assert_eq!(
                texture::invoke_proc_create_device_object(proc, null_mut()),
                Some(S_OK)
            );
            assert_eq!(
                texture::invoke_proc_process(proc, null_mut(), 0),
                Some(E_FAIL)
            );
            assert_eq!(
                texture::invoke_proc_create_device_object(proc, null_mut()),
                Some(E_FAIL)
            );
            assert_eq!(texture::invoke_proc_destroy(proc), Some(S_OK));
            assert_eq!(texture::invoke_proc_destroy(proc), None);
        }
    }

    unsafe fn device() -> Object {
        static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
        let vt = register_vtable_once(&TABLE, || {
            [
                0,
                com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize,
            ]
        });
        ComObj::new(vt, ()).cast()
    }

    #[test]
    fn effect_source_binary_and_pool_processors_preserve_failure_outputs() {
        unsafe {
            let src = b"cbuffer GameData : register(b0) { int n; }";
            let dev = device();
            let mut obj = 0x1234 as Object;
            let mut errors = 0x5678 as Object;
            let mut hr = 77;
            assert_eq!(
                D3DX10CreateEffectFromMemory(
                    null(),
                    0,
                    null(),
                    null(),
                    null_mut(),
                    null(),
                    0,
                    0,
                    dev,
                    null_mut(),
                    null_mut(),
                    &mut obj,
                    &mut errors,
                    &mut hr
                ),
                E_FAIL
            );
            assert_eq!((obj as usize, errors as usize, hr), (0x1234, 0x5678, 77));

            let profile = c"fx_4_0".as_ptr().cast::<u8>();
            for (i, create) in [
                D3DX10CreateEffectFromMemory,
                legacy::D3DX10CreateEffectFromMemory,
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(
                    create(
                        src.as_ptr().cast(),
                        src.len(),
                        null(),
                        null(),
                        null_mut(),
                        profile,
                        0,
                        0,
                        dev,
                        null_mut(),
                        null_mut(),
                        &mut obj,
                        &mut errors,
                        &mut hr
                    ),
                    S_OK
                );
                assert_eq!(hr, 77);
                assert!(errors.is_null());
                let mut desc = [0u32; 6];
                assert_eq!(com_call_slot(obj, 6, desc.as_mut_ptr() as u64, 0, 0), S_OK);
                assert_eq!(desc, [0, i as u32 + 1, 0, 1, 0, 0]);
                assert_eq!(com_call_release(obj), 0);
            }
            let bytes =
                crate::misc::d3dcompiler_47::fx::compile("technique10 Main {}", "fx_4_0", 0, false)
                    .unwrap();
            let mut proc = null_mut();
            assert_eq!(
                D3DX10CreateAsyncEffectPoolCreateProcessor(
                    null(),
                    null(),
                    null_mut(),
                    null(),
                    0,
                    0,
                    dev,
                    &mut errors,
                    &mut proc
                ),
                S_OK
            );
            assert_eq!(
                texture::invoke_proc_process(proc, bytes.as_ptr().cast_mut().cast(), bytes.len()),
                Some(S_OK)
            );
            assert_eq!(
                texture::invoke_proc_create_device_object(proc, null_mut()),
                Some(E_INVALIDARG)
            );
            assert_eq!(
                texture::invoke_proc_create_device_object(proc, &mut obj),
                Some(S_OK)
            );
            assert_eq!(texture::invoke_proc_destroy(proc), Some(S_OK));
            assert_eq!(com_call_release(obj), 0);
            assert_eq!(com_call_release(dev), 0);
        }
    }
}
