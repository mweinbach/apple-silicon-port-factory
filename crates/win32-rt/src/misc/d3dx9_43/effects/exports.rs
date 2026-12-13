//! Effect factory entry points, ID3DXInclude routing and compiler methods.
//! Signatures and validation order from Wine 12 dlls/d3dx9_36/effect.c
//! and include/d3dx9effect.h (Christian Costa, Rico Schüller), LGPL-2.1-or-later.

use super::super::shader;
use super::*;
use crate::d3d12::com::Obj;
use crate::misc::d3dcompiler_47::D3DPreprocess;
use model::MAX_INPUT;

type Defines = *const c_void;

enum Input {
    Memory(*const u8, u32),
    File(Name),
    Resource(Object, Name),
}

struct Request {
    sdk: u8,
    device: Object,
    defines: Defines,
    include: Object,
    skip: Handle,
    flags: u32,
    pool: Object,
    out: Out,
    errors: Out,
}

unsafe fn diagnostic(errors: Out, message: &str, hr: HRESULT) -> HRESULT {
    if !errors.is_null() && checked_range(errors, 1, true).is_ok() {
        errors.write_unaligned(blob::error(message));
    }
    log::warn!("D3DX9 effect error: {message}");
    hr
}

impl Request {
    unsafe fn load(&self, input: Input) -> Hr<()> {
        if self.sdk == 0 && self.out.is_null() {
            return Err(INVALID);
        }
        if self.sdk != 0 && self.device.is_null() {
            if matches!(input, Input::Memory(..)) {
                clear(self.out)?;
                clear(self.errors)?;
            }
            return Err(INVALID);
        }
        match input {
            Input::Memory(data, n) => self.memory(data, n, null(), self.include),
            Input::File(name) => {
                name.check().map_err(|_| INVALID)?;
                let file = match name {
                    Name::Ansi(p) => read_string(p)?,
                    Name::Wide(p) => {
                        CString::new(crate::strings::from_wide(p)).map_err(|_| INVALID)?
                    }
                };
                if self.sdk != 0 && !self.include.is_null() {
                    let open = checked_method(self.include, 0)?;
                    let close = checked_method(self.include, 1)?;
                    let mut data: *const u8 = null();
                    let mut n = 0u32;
                    let hr = crate::call_guest8(
                        open,
                        self.include as u64,
                        0,
                        file.as_ptr() as u64,
                        0,
                        &mut data as *mut _ as u64,
                        &mut n as *mut _ as u64,
                        0,
                        0,
                    ) as HRESULT;
                    if hr < 0 {
                        return Err(D3DXERR_INVALIDDATA);
                    }
                    let result = self.memory(data, n, file.as_ptr().cast(), self.include);
                    crate::call_guest8(close, self.include as u64, data as u64, 0, 0, 0, 0, 0, 0);
                    result
                } else {
                    let bytes = name.file_limited(MAX_INPUT)?;
                    // D3DPreprocess recognizes the standard-file-include
                    // sentinel and resolves paths through the Win32 VFS.
                    let include = if self.sdk != 0 {
                        1usize as Object
                    } else {
                        self.include
                    };
                    self.memory(
                        bytes.as_ptr(),
                        bytes.len() as u32,
                        file.as_ptr().cast(),
                        include,
                    )
                }
            }
            Input::Resource(module, name) => {
                let bytes = name.resource_types_limited(module, &[10], MAX_INPUT)?;
                self.memory(bytes.as_ptr(), bytes.len() as u32, null(), self.include)
            }
        }
    }
    unsafe fn memory(&self, data: *const u8, len: u32, file: Handle, include: Object) -> Hr<()> {
        if self.sdk == 0 && data.is_null() {
            return Err(INVALID);
        }
        clear(self.out)?;
        clear(self.errors)?;
        if data.is_null() {
            return Err(INVALID);
        }
        let len = if len == 0 && self.sdk == 0 {
            read_string(data)?.as_bytes().len()
        } else {
            len as usize
        };
        if len == 0 {
            return Err(E_FAIL);
        }
        // The effect validator accepts a null output after basic checks.
        if self.out.is_null() {
            return Ok(());
        }
        if len > MAX_INPUT {
            return Err(D3DXERR_INVALIDDATA);
        }
        checked_range(data, len, false)?;
        let skip = if self.skip.is_null() {
            None
        } else {
            Some(read_string(self.skip)?)
        };
        let is_binary = len >= 4 && data.cast::<u32>().read_unaligned() == binary::MAGIC;
        let mut source = Vec::new();
        let program = if is_binary {
            if self.sdk == 0 {
                return Err(diagnostic(self.errors, "expected effect source", E_FAIL));
            }
            binary::decode(std::slice::from_raw_parts(data, len))
                .map_err(|msg| diagnostic(self.errors, msg, D3DXERR_INVALIDDATA))?
        } else {
            let mut raw = null_mut();
            let mut errors = null_mut();
            let hr = D3DPreprocess(
                data.cast(),
                len,
                file,
                self.defines,
                include,
                &mut raw,
                &mut errors,
            );
            if !errors.is_null() {
                if !self.errors.is_null() && checked_range(self.errors, 1, true).is_ok() {
                    self.errors.write_unaligned(errors);
                } else {
                    crate::com::com_call_release(errors);
                }
            }
            if hr < 0 {
                return Err(hr);
            }
            if raw.is_null() {
                return Err(E_FAIL);
            }
            let expanded = &Obj::<blob::Blob>::get(raw.cast()).0;
            let flags = if matches!(self.sdk, 1..=36) {
                self.flags | 0x1000
            } else {
                self.flags
            };
            let parsed = syntax::source(expanded, flags, shader::assemble_d3d9_asm);
            if self.sdk == 0 && parsed.is_ok() {
                source = expanded.clone();
            }
            crate::com::com_call_release(raw);
            let p = parsed.map_err(|msg| diagnostic(self.errors, msg, E_FAIL))?;
            if self.sdk != 0 && p.techniques.is_empty() {
                return Err(diagnostic(self.errors, "no techniques found", E_FAIL));
            }
            p
        };
        if let Some(skip) = skip {
            let names: std::collections::HashSet<_> = skip
                .as_bytes()
                .split(|b| !b.is_ascii_alphanumeric() && *b != b'_')
                .filter(|s| !s.is_empty())
                .collect();
            for a in program
                .techniques
                .iter()
                .flat_map(|t| &t.passes)
                .flat_map(|p| &p.states)
            {
                if let model::Value::Parameter(i) = a.value {
                    if names.contains(program.params[i].name.as_bytes()) {
                        return Err(INVALID);
                    }
                }
            }
        }
        Fx::create(
            self.sdk,
            self.flags,
            Arc::new(program),
            self.device,
            self.pool,
            source,
            None,
            self.out,
        )
    }
}

macro_rules! factories {
    ($module:ident,$sdk:literal) => {
        pub mod $module {
            use super::*;

            unsafe fn create(
                device: Object,
                input: Input,
                defines: Defines,
                include: Object,
                skip: Handle,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                run(|| {
                    Request {
                        sdk: $sdk,
                        device,
                        defines,
                        include,
                        skip,
                        flags,
                        pool,
                        out,
                        errors,
                    }
                    .load(input)
                })
            }
            pub unsafe extern "win64" fn D3DXCreateEffect(
                device: Object,
                data: *const c_void,
                len: u32,
                defines: Defines,
                include: Object,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                create(
                    device,
                    Input::Memory(data.cast(), len),
                    defines,
                    include,
                    null(),
                    flags,
                    pool,
                    out,
                    errors,
                )
            }
            pub unsafe extern "win64" fn D3DXCreateEffectEx(
                device: Object,
                data: *const c_void,
                len: u32,
                defines: Defines,
                include: Object,
                skip: Handle,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                create(
                    device,
                    Input::Memory(data.cast(), len),
                    defines,
                    include,
                    skip,
                    flags,
                    pool,
                    out,
                    errors,
                )
            }
            pub unsafe extern "win64" fn D3DXCreateEffectFromFileA(
                device: Object,
                file: *const u8,
                defines: Defines,
                include: Object,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                create(
                    device,
                    Input::File(Name::Ansi(file)),
                    defines,
                    include,
                    null(),
                    flags,
                    pool,
                    out,
                    errors,
                )
            }
            pub unsafe extern "win64" fn D3DXCreateEffectFromFileW(
                device: Object,
                file: *const u16,
                defines: Defines,
                include: Object,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                create(
                    device,
                    Input::File(Name::Wide(file)),
                    defines,
                    include,
                    null(),
                    flags,
                    pool,
                    out,
                    errors,
                )
            }
            pub unsafe extern "win64" fn D3DXCreateEffectFromFileExA(
                device: Object,
                file: *const u8,
                defines: Defines,
                include: Object,
                skip: Handle,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                create(
                    device,
                    Input::File(Name::Ansi(file)),
                    defines,
                    include,
                    skip,
                    flags,
                    pool,
                    out,
                    errors,
                )
            }
            pub unsafe extern "win64" fn D3DXCreateEffectFromFileExW(
                device: Object,
                file: *const u16,
                defines: Defines,
                include: Object,
                skip: Handle,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                create(
                    device,
                    Input::File(Name::Wide(file)),
                    defines,
                    include,
                    skip,
                    flags,
                    pool,
                    out,
                    errors,
                )
            }
            pub unsafe extern "win64" fn D3DXCreateEffectFromResourceA(
                device: Object,
                module: Object,
                resource: *const u8,
                defines: Defines,
                include: Object,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                create(
                    device,
                    Input::Resource(module, Name::Ansi(resource)),
                    defines,
                    include,
                    null(),
                    flags,
                    pool,
                    out,
                    errors,
                )
            }
            pub unsafe extern "win64" fn D3DXCreateEffectFromResourceW(
                device: Object,
                module: Object,
                resource: *const u16,
                defines: Defines,
                include: Object,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                create(
                    device,
                    Input::Resource(module, Name::Wide(resource)),
                    defines,
                    include,
                    null(),
                    flags,
                    pool,
                    out,
                    errors,
                )
            }
            pub unsafe extern "win64" fn D3DXCreateEffectFromResourceExA(
                device: Object,
                module: Object,
                resource: *const u8,
                defines: Defines,
                include: Object,
                skip: Handle,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                create(
                    device,
                    Input::Resource(module, Name::Ansi(resource)),
                    defines,
                    include,
                    skip,
                    flags,
                    pool,
                    out,
                    errors,
                )
            }
            pub unsafe extern "win64" fn D3DXCreateEffectFromResourceExW(
                device: Object,
                module: Object,
                resource: *const u16,
                defines: Defines,
                include: Object,
                skip: Handle,
                flags: u32,
                pool: Object,
                out: Out,
                errors: Out,
            ) -> HRESULT {
                create(
                    device,
                    Input::Resource(module, Name::Wide(resource)),
                    defines,
                    include,
                    skip,
                    flags,
                    pool,
                    out,
                    errors,
                )
            }
        }
    };
}

factories!(sdk25, 25);
factories!(sdk26, 26);
factories!(sdk36, 36);
factories!(sdk43, 43);

unsafe fn compiler(
    input: Input,
    defines: Defines,
    include: Object,
    flags: u32,
    out: Out,
    errors: Out,
) -> HRESULT {
    run(|| {
        Request {
            sdk: 0,
            device: null_mut(),
            defines,
            include,
            skip: null(),
            flags,
            pool: null_mut(),
            out,
            errors,
        }
        .load(input)
    })
}
pub unsafe extern "win64" fn D3DXCreateEffectCompiler(
    data: *const u8,
    len: u32,
    defines: Defines,
    include: Object,
    flags: u32,
    out: Out,
    errors: Out,
) -> HRESULT {
    compiler(
        Input::Memory(data, len),
        defines,
        include,
        flags,
        out,
        errors,
    )
}
pub unsafe extern "win64" fn D3DXCreateEffectCompilerFromFileA(
    file: *const u8,
    defines: Defines,
    include: Object,
    flags: u32,
    out: Out,
    errors: Out,
) -> HRESULT {
    compiler(
        Input::File(Name::Ansi(file)),
        defines,
        include,
        flags,
        out,
        errors,
    )
}
pub unsafe extern "win64" fn D3DXCreateEffectCompilerFromFileW(
    file: *const u16,
    defines: Defines,
    include: Object,
    flags: u32,
    out: Out,
    errors: Out,
) -> HRESULT {
    compiler(
        Input::File(Name::Wide(file)),
        defines,
        include,
        flags,
        out,
        errors,
    )
}
pub unsafe extern "win64" fn D3DXCreateEffectCompilerFromResourceA(
    module: Object,
    resource: *const u8,
    defines: Defines,
    include: Object,
    flags: u32,
    out: Out,
    errors: Out,
) -> HRESULT {
    compiler(
        Input::Resource(module, Name::Ansi(resource)),
        defines,
        include,
        flags,
        out,
        errors,
    )
}
pub unsafe extern "win64" fn D3DXCreateEffectCompilerFromResourceW(
    module: Object,
    resource: *const u16,
    defines: Defines,
    include: Object,
    flags: u32,
    out: Out,
    errors: Out,
) -> HRESULT {
    compiler(
        Input::Resource(module, Name::Wide(resource)),
        defines,
        include,
        flags,
        out,
        errors,
    )
}

pub unsafe extern "win64" fn D3DXDisassembleEffect(
    effect: Object,
    color: i32,
    out: Out,
) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        let p = programs()
            .get(&(effect as usize))
            .and_then(Weak::upgrade)
            .ok_or(D3DXERR_INVALIDDATA)?;
        let mut text = p.disassemble(color != 0).into_bytes();
        text.push(0);
        out.write_unaligned(blob::new(text));
        Ok(())
    })
}

unsafe extern "win64" fn set_literal(this: This, h: Handle, literal: i32) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        let param = &fx.p.params[sel.id];
        if param.flags & 4 != 0 || sel.ty != param.ty {
            return Err(INVALID);
        }
        lock(&fx.literals)[sel.id] = literal != 0;
        Ok(())
    })
}
unsafe extern "win64" fn get_literal(this: This, h: Handle, out: *mut i32) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        let param = &fx.p.params[sel.id];
        if param.flags & 4 != 0 || sel.ty != param.ty {
            return Err(INVALID);
        }
        store(out, i32::from(lock(&fx.literals)[sel.id]))
    })
}

unsafe extern "win64" fn compile_effect(this: This, _flags: u32, out: Out, errors: Out) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        store(out, null_mut())?;
        clear(errors)?;
        let mut program = (*fx.p).clone();
        let literals = lock(&fx.literals).clone();
        for (i, param) in program.params.iter_mut().enumerate() {
            param.flags = (param.flags & !2) | (u32::from(literals[i]) << 1);
            param.initial = match fx.value(i) {
                Datum::Words(words) => Initial::Words(words),
                Datum::Text(Some(s)) => Initial::Text((*s).clone()),
                Datum::Object(Some(_)) => {
                    return Err(diagnostic(
                        errors,
                        "cannot serialize a live device object",
                        E_FAIL,
                    ))
                }
                _ => Initial::Null,
            };
        }
        let data = binary::encode(&program).map_err(|s| diagnostic(errors, s, E_FAIL))?;
        out.write_unaligned(blob::new(data));
        Ok(())
    })
}

unsafe extern "win64" fn compile_shader(
    this: This,
    h: Handle,
    target: Handle,
    flags: u32,
    out: Out,
    errors: Out,
    constants: Out,
) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        store(out, null_mut())?;
        clear(errors)?;
        clear(constants)?;
        let name = &fx.p.functions[fx.function(h)?];
        let target = read_string(target)?;
        if !target.as_bytes().starts_with(b"ps_") && !target.as_bytes().starts_with(b"vs_") {
            return Err(INVALID);
        }
        let hr = shader::compile_shader(
            fx.source.as_ptr(),
            fx.source.len() as u32,
            null(),
            null_mut(),
            name.as_ptr().cast(),
            target.as_ptr().cast(),
            flags | fx.flags,
            out,
            errors,
            constants,
        );
        if hr < 0 {
            return Err(hr);
        }
        Ok(())
    })
}

pub(super) fn compiler_methods(table: &mut Vec<usize>) {
    table.extend([
        set_literal as *const () as usize,
        get_literal as *const () as usize,
        compile_effect as *const () as usize,
        compile_shader as *const () as usize,
    ]);
}
