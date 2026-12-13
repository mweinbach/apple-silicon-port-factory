//! Checked vkd3d-shader compile-info chains and HLSL callbacks (Wine 12,
//! libs/vkd3d/include/vkd3d_shader.h, LGPL-2.1-or-later). Enumerate only
//! translations provided here. Do not substitute a different shader format.
use super::*;
use crate::misc::d3dcompiler_47 as compiler;
use dxil_metal::{native_dxbc, native_dxil, native_sm13, CompileOptions, CompileRequest};
use std::sync::OnceLock;

const SOURCES: &[u32] = &[1, 2, 3, 4]; // DXBC, HLSL, legacy bytecode, DXIL
const FX: u32 = 7;
const MSL: u32 = 8;
fn targets(source: u32) -> &'static [u32] {
    match source {
        1 | 3 | 4 => &[MSL],
        2 => {
            if cfg!(target_os = "macos") {
                &[FX, MSL]
            } else {
                &[FX]
            }
        }
        _ => &[],
    }
}
pub unsafe extern "win64" fn vkd3d_shader_get_supported_source_types(count: usize) -> usize {
    write(count, SOURCES.len() as u32);
    SOURCES.as_ptr() as usize
}
pub unsafe extern "win64" fn vkd3d_shader_get_supported_target_types(
    source: u32,
    count: usize,
) -> usize {
    let entries = targets(source);
    write(count, entries.len() as u32);
    if entries.is_empty() {
        0
    } else {
        entries.as_ptr() as usize
    }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(super) struct CompileInfo {
    pub kind: u32,
    pub next: usize,
    pub source: Code,
    pub source_type: u32,
    pub target_type: u32,
    pub options: usize,
    pub option_count: u32,
    pub log_level: u32,
    pub name: usize,
}
const _: () = assert!(std::mem::size_of::<CompileInfo>() == 64);
pub(super) struct Request {
    pub info: CompileInfo,
    pub extensions: Vec<(u32, usize)>,
    pub options: Vec<[u32; 2]>,
}
impl Request {
    pub(super) unsafe fn read(addr: usize) -> Option<Self> {
        let info = read::<CompileInfo>(addr)?;
        if info.kind != 0
            || !SOURCES.contains(&info.source_type)
            || info.source.len > 256 * 1024 * 1024
            || info.log_level > 3
        {
            return None;
        }
        info.source.bytes()?;
        let options = array::<[u32; 2]>(info.options, info.option_count, 4096)?;
        let mut extensions = vec![];
        let mut p = info.next;
        while p != 0 {
            if extensions.len() == 64 || extensions.iter().any(|&(_, q)| q == p) {
                return None;
            }
            let kind = read::<u32>(p)?;
            extensions.push((kind, p));
            p = read::<usize>(p.checked_add(8)?)?;
        }
        Some(Self {
            info,
            extensions,
            options,
        })
    }
    pub(super) fn find(&self, kind: u32) -> Option<usize> {
        self.extensions
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, addr)| *addr)
    }
    pub(super) fn option(&self, kind: u32, default: u32) -> u32 {
        self.options
            .iter()
            .rev()
            .find(|v| v[0] == kind)
            .map_or(default, |v| v[1])
    }
    pub(super) unsafe fn error(&self, messages: usize, e: i32, text: impl AsRef<str>) -> i32 {
        if self.info.log_level == 0 {
            e
        } else {
            message(messages, e, text)
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Preprocess {
    kind: u32,
    next: usize,
    macros: usize,
    count: u32,
    open: usize,
    close: usize,
    context: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Hlsl {
    kind: u32,
    next: usize,
    entry: usize,
    secondary: Code,
    profile: usize,
}

// ID3DInclude receives an output pointer and u32 length. vkd3d passes a
// shader_code pair to Open and expects the original pair on Close.
#[repr(C)]
struct Includes {
    vtable: usize,
    info: Preprocess,
    files: Vec<Code>,
}
impl Includes {
    fn new(info: Preprocess) -> Self {
        static TABLE: OnceLock<[usize; 2]> = OnceLock::new();
        let vtable = crate::com::register_vtable_once(&TABLE, || {
            [open as *const () as usize, close as *const () as usize]
        }) as usize;
        Self {
            vtable,
            info,
            files: vec![],
        }
    }
}
unsafe extern "win64" fn open(
    this: *mut Includes,
    kind: u32,
    filename: usize,
    parent: usize,
    data: usize,
    len: usize,
) -> i32 {
    let state = &mut *this;
    let mut code = Code::default();
    let hr = crate::call_guest8(
        state.info.open,
        filename as u64,
        u64::from(kind == 0),
        parent as u64,
        state.info.context as u64,
        &mut code as *mut Code as u64,
        0,
        0,
        0,
    ) as i32;
    if hr < 0 {
        return E_FAIL;
    }
    if code.bytes().is_none() {
        if state.info.close != 0 {
            crate::call_guest8(
                state.info.close,
                &code as *const _ as u64,
                state.info.context as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
        }
        return E_INVALIDARG;
    }
    write(data, code.addr);
    write(len, code.len as u32);
    state.files.push(code);
    S_OK
}
unsafe extern "win64" fn close(this: *mut Includes, data: usize) -> i32 {
    let state = &mut *this;
    let Some(index) = state.files.iter().rposition(|f| f.addr == data) else {
        return E_INVALIDARG;
    };
    let code = state.files.remove(index);
    if state.info.close != 0 {
        crate::call_guest8(
            state.info.close,
            &code as *const _ as u64,
            state.info.context as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
    }
    S_OK
}

type ShaderResult<T> = Result<T, (i32, String)>;
fn bad() -> (i32, String) {
    (BAD_ARGUMENT, "Invalid shader compilation arguments.".into())
}
unsafe fn preprocess(req: &Request) -> ShaderResult<(String, String)> {
    if req.info.source_type != 2 {
        return Err(bad());
    }
    let name = compiler::shader_arg(req.info.name as _, "").ok_or_else(bad)?;
    let mut defines = vec![];
    let mut includes = None;
    if let Some(addr) = req.find(7) {
        let info = read::<Preprocess>(addr).ok_or_else(bad)?;
        for [key, value] in array::<[usize; 2]>(info.macros, info.count, 4096).ok_or_else(bad)? {
            let key = compiler::shader_arg(key as _, "")
                .filter(|s| !s.is_empty())
                .ok_or_else(bad)?;
            let value = compiler::shader_arg(value as _, "").ok_or_else(bad)?;
            defines.push((key, value));
        }
        if info.open != 0 {
            includes = Some(Includes::new(info));
        }
    }
    let include = includes
        .as_mut()
        .map_or(std::ptr::null_mut(), |v| (v as *mut Includes).cast());
    let source = String::from_utf8_lossy(req.info.source.bytes().ok_or_else(bad)?).into_owned();
    let text = compiler::preproc::preprocess_hlsl_source(&source, &name, &defines, include)
        .map_err(|e| (BAD_SHADER, e))?;
    Ok((text, name))
}
pub unsafe extern "win64" fn vkd3d_shader_preprocess(
    info: usize,
    dst: usize,
    messages: usize,
) -> i32 {
    if !messages_start(messages) || !output::<Code>(dst) {
        return BAD_ARGUMENT;
    }
    let Some(req) = Request::read(info) else {
        return BAD_ARGUMENT;
    };
    match preprocess(&req) {
        Ok((text, _)) => publish_code(dst, text.into_bytes(), true),
        Err((e, msg)) => req.error(messages, e, msg),
    }
}

fn translate(kind: u32, bytes: &[u8]) -> ShaderResult<Vec<u8>> {
    if kind == 3 {
        return native_sm13::translate(bytes)
            .map(|t| t.msl.into_bytes())
            .map_err(|e| {
                (
                    if e.kind == native_sm13::ErrorKind::Unsupported {
                        UNSUPPORTED
                    } else {
                        BAD_SHADER
                    },
                    e.to_string(),
                )
            });
    }
    let c = container(bytes, 0).map_err(|e| (BAD_ARGUMENT, e.to_owned()))?;
    let opts = CompileOptions::default();
    let req = CompileRequest::new(bytes, None, &opts);
    if kind == 1 && c.is_sm4_bytecode() {
        return native_dxbc::translate(&req)
            .map(|t| t.msl.into_bytes())
            .map_err(|e| {
                (
                    if e.is_unsupported() {
                        UNSUPPORTED
                    } else {
                        BAD_SHADER
                    },
                    e.to_string(),
                )
            });
    }
    if kind == 4 && c.part(*b"DXIL").is_some() {
        return native_dxil::translate_strict(&req)
            .map(|t| t.msl.into_bytes())
            .map_err(|e| {
                (
                    if e.is_unsupported() {
                        UNSUPPORTED
                    } else {
                        BAD_SHADER
                    },
                    e.to_string(),
                )
            });
    }
    Err((
        BAD_SHADER,
        "The program does not match the declared source type.".into(),
    ))
}
unsafe fn compile(req: &Request) -> ShaderResult<Vec<u8>> {
    let info = req.info;
    if !targets(info.source_type).contains(&info.target_type) {
        return Err(bad());
    }
    // An interface map changes externally visible bindings. Accepting it
    // and emitting the native default layout would compile the wrong shader.
    if req
        .extensions
        .iter()
        .any(|&(k, _)| matches!(k, 1 | 3..=5 | 8 | 10 | 12))
    {
        return Err((
            UNSUPPORTED,
            "Explicit shader interface and stage remapping is unavailable.".into(),
        ));
    }
    if info.source_type != 2 {
        return translate(info.source_type, info.source.bytes().ok_or_else(bad)?);
    }
    let hlsl = req.find(6).and_then(|p| read::<Hlsl>(p)).ok_or_else(bad)?;
    if hlsl.secondary.len != 0 {
        return Err((UNSUPPORTED, "Secondary effect data is unavailable.".into()));
    }
    let entry = compiler::shader_arg(hlsl.entry as _, "main").ok_or_else(bad)?;
    let profile = compiler::shader_arg(hlsl.profile as _, "")
        .filter(|v| !v.is_empty())
        .ok_or_else(bad)?;
    let fx = matches!(profile.as_str(), "fx_4_0" | "fx_4_1");
    if fx != (info.target_type == FX) {
        return Err(bad());
    }
    let (text, name) = preprocess(req)?;
    let mut flags = match req.option(7, 0) {
        0 => 0,
        1 => 8,
        2 => 16,
        _ => return Err(bad()),
    };
    if req.option(8, 0) & 1 != 0 {
        flags |= 1 << 12;
    }
    if req.option(19, 0) != 0 {
        flags |= 1 << 13;
    }
    let (code, _) = compiler::compile_preprocessed(
        &text,
        &name,
        &entry,
        &profile,
        flags,
        req.option(11, 0) & 1,
        req.option(13, 0) != 0,
    )
    .map_err(|e| (BAD_SHADER, e))?;
    if fx {
        return Ok(code);
    }
    let c = dxil_metal::dxbc::Container::parse(&code).map_err(|e| (BAD_SHADER, e.to_string()))?;
    translate(if c.is_sm4_bytecode() { 1 } else { 4 }, &code)
}
pub unsafe extern "win64" fn vkd3d_shader_compile(info: usize, dst: usize, messages: usize) -> i32 {
    if !messages_start(messages) || !output::<Code>(dst) {
        return BAD_ARGUMENT;
    }
    let Some(req) = Request::read(info) else {
        return BAD_ARGUMENT;
    };
    match compile(&req) {
        Ok(bytes) => publish_code(dst, bytes, req.info.target_type == MSL),
        Err((e, msg)) => req.error(messages, e, msg),
    }
}
