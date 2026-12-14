// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/shader.c, include/d3dx9shader.h.
// Copyright 2008 Luis Busquets, 2009 Matteo Bruni, 2011 Travis Athougies,
// 2014 Kai Tietz. See LICENSE-LGPL-2.1.
//! Fragment linker and HLSL fragment gatherer (SDK 24..41; removed in SDK 42).
//!
//! `D3DXGatherFragments*` preprocess HLSL source via `D3DPreprocess` (honoring
//! `D3DXMACRO` defines and `ID3DXInclude` callbacks), parse top-level
//! `vertexfragment` / `pixelfragment` / `fragment` `compile_fragment`
//! declarations and validate shader targets and entry-point definitions.
//! The linker accepts only live ID3DXBuffer views from this provider. The
//! exposed bytes contain the actual preprocessed HLSL declarations, not
//! compiled shader IR. Metadata and selection stay private to the buffer.
//!
//! Limitations (partial provider):
//! - External legacy Microsoft precompiled binary fragment blobs passed to
//!   `AddFragments` are not decoded and return `E_NOTIMPL`.
//! - Cross-fragment HLSL IR linking (`LinkShader`, `LinkVertexShader`,
//!   `LinkPixelShader`) validates arguments, handles, and stage compatibility
//!   and returns `E_NOTIMPL` with a diagnostic buffer instead of substituting
//!   unrelated shaders.

use super::children::{create, get_device, query, Child, Object, Out};
use super::image::D3DXERR_INVALIDDATA;
use super::surface_load::Name;
use super::{checked_range, frame::name_bytes, mesh_object::Interface, D3DERR_INVALIDCALL};
use crate::com::{com_add_ref, com_release, guid, register_vtable_once, ComObj, Guid};
use crate::d3d12::{blob, com::Obj};
use crate::misc::d3dcompiler_47::D3DPreprocess;
use crate::types::{E_FAIL, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, S_OK};
use std::collections::HashSet;
use std::ffi::{c_void, CStr, CString};
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

mod collection;

const MAX_FRAGMENT_SOURCE: usize = 16 * 1024 * 1024;
const MAX_FRAGMENTS: usize = 1024;
const MAX_IDENT_LEN: usize = 256;
const MAX_TOKENS: usize = 512 * 1024;

// D3D_COMPILE_STANDARD_FILE_INCLUDE sentinel recognized by D3DPreprocess.
const STANDARD_FILE_INCLUDE: usize = 1;

#[repr(C)]
struct FragmentDesc {
    name: *const u8,
    target: u32,
}

const _: () = {
    assert!(size_of::<FragmentDesc>() == 16);
    assert!(offset_of!(FragmentDesc, target) == 8);
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct FragmentRecord {
    name: String,
    target: u32,
    declaration: Arc<str>,
}

struct StoredFragment {
    // Heap-owned CString keeps D3DXHANDLE pointer addresses stable across Vec growth.
    name: CString,
    target: u32,
    declaration: Arc<str>,
}

impl StoredFragment {
    fn from_record(record: FragmentRecord) -> Result<Self, HRESULT> {
        let name = CString::new(record.name).map_err(|_| D3DXERR_INVALIDDATA)?;
        Ok(Self {
            name,
            target: record.target,
            declaration: record.declaration,
        })
    }

    fn handle(&self) -> *const u8 {
        self.name.as_ptr().cast()
    }

    fn to_record(&self) -> FragmentRecord {
        FragmentRecord {
            name: self.name.to_string_lossy().into_owned(),
            target: self.target,
            declaration: self.declaration.clone(),
        }
    }
}

#[derive(Default)]
struct LinkerState {
    fragments: Vec<StoredFragment>,
    cache_entries: usize,
}

struct Linker {
    device: Interface,
    cache_bytes: u32,
    flags: u32,
    state: Mutex<LinkerState>,
}

impl Linker {
    fn lock(&self) -> MutexGuard<'_, LinkerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

type This = *mut ComObj<Linker>;

impl Child for Linker {
    const IID: Guid = guid("1a2c0cc2-e5b6-4ebc-9e8d-390e057811b6");
    fn device(&self) -> &Interface {
        &self.device
    }

    fn table() -> *const usize {
        static TABLE: OnceLock<[usize; 15]> = OnceLock::new();
        register_vtable_once(&TABLE, || {
            [
                query::<Self> as *const () as usize,
                com_add_ref::<Self> as *const () as usize,
                com_release::<Self> as *const () as usize,
                get_device::<Self> as *const () as usize,
                count as *const () as usize,
                by_index as *const () as usize,
                by_name as *const () as usize,
                desc as *const () as usize,
                add as *const () as usize,
                all as *const () as usize,
                fragment as *const () as usize,
                link_shader as *const () as usize,
                link_vertex_shader as *const () as usize,
                link_pixel_shader as *const () as usize,
                clear as *const () as usize,
            ]
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Vertex,
    Pixel,
}

fn parse_target_profile(profile: &str) -> Option<(u32, Stage)> {
    match profile.to_ascii_lowercase().as_str() {
        "vs_1_1" => Some((0xFFFE_0101, Stage::Vertex)),
        "vs_2_0" => Some((0xFFFE_0200, Stage::Vertex)),
        "vs_2_a" => Some((0xFFFE_0201, Stage::Vertex)),
        "vs_2_sw" => Some((0xFFFE_02FF, Stage::Vertex)),
        "vs_3_0" => Some((0xFFFE_0300, Stage::Vertex)),
        "vs_3_sw" => Some((0xFFFE_03FF, Stage::Vertex)),
        "ps_1_1" => Some((0xFFFF_0101, Stage::Pixel)),
        "ps_1_2" => Some((0xFFFF_0102, Stage::Pixel)),
        "ps_1_3" => Some((0xFFFF_0103, Stage::Pixel)),
        "ps_1_4" => Some((0xFFFF_0104, Stage::Pixel)),
        "ps_2_0" => Some((0xFFFF_0200, Stage::Pixel)),
        "ps_2_a" => Some((0xFFFF_0201, Stage::Pixel)),
        "ps_2_b" => Some((0xFFFF_0202, Stage::Pixel)),
        "ps_2_sw" => Some((0xFFFF_02FF, Stage::Pixel)),
        "ps_3_0" => Some((0xFFFF_0300, Stage::Pixel)),
        "ps_3_sw" => Some((0xFFFF_03FF, Stage::Pixel)),
        _ => None,
    }
}

fn target_stage(target: u32) -> Option<Stage> {
    match target {
        0xFFFE_0101 | 0xFFFE_0200 | 0xFFFE_0201 | 0xFFFE_02FF | 0xFFFE_0300 | 0xFFFE_03FF => {
            Some(Stage::Vertex)
        }
        0xFFFF_0101 | 0xFFFF_0102 | 0xFFFF_0103 | 0xFFFF_0104 | 0xFFFF_0200 | 0xFFFF_0201
        | 0xFFFF_0202 | 0xFFFF_02FF | 0xFFFF_0300 | 0xFFFF_03FF => Some(Stage::Pixel),
        _ => None,
    }
}

fn is_valid_ident(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_IDENT_LEN {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_')
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Ident(String),
    Punct(char),
}

fn tokenize_hlsl(source: &str) -> Result<(Vec<Token>, Vec<usize>), String> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut offsets = Vec::new();
    let mut i = 0usize;
    let mut line_start = true;
    while i < bytes.len() {
        if tokens.len() >= MAX_TOKENS {
            return Err("shader fragment token limit exceeded".to_owned());
        }
        let b = bytes[i];
        if b == b'\n' || b == b'\r' {
            line_start = true;
            i += 1;
            continue;
        }
        if b == b' ' || b == b'\t' {
            i += 1;
            continue;
        }
        // Skip preprocessor directives such as #line emitted by D3DPreprocess.
        if line_start && b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        line_start = false;
        // Skip comments if any remain.
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        // Skip string/char literals without interpreting their contents as syntax.
        if b == b'"' || b == b'\'' {
            let quote = b;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                } else if bytes[i] == quote {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            offsets.push(start);
            tokens.push(Token::Ident(source[start..i].to_owned()));
            continue;
        }
        if b.is_ascii_digit() {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.') {
                i += 1;
            }
            continue;
        }
        offsets.push(i);
        tokens.push(Token::Punct(b as char));
        i += 1;
    }
    Ok((tokens, offsets))
}

fn find_matching_paren(tokens: &[Token], open_idx: usize) -> Option<usize> {
    if tokens.get(open_idx) != Some(&Token::Punct('(')) {
        return None;
    }
    let mut depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate().skip(open_idx) {
        match tok {
            Token::Punct('(') => depth += 1,
            Token::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn collect_top_level_functions(tokens: &[Token]) -> HashSet<String> {
    let mut functions = HashSet::new();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Punct('{') => {
                depth += 1;
                i += 1;
            }
            Token::Punct('}') => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            Token::Ident(name) if depth == 0 => {
                if tokens.get(i + 1) == Some(&Token::Punct('(')) {
                    if let Some(close) = find_matching_paren(tokens, i + 1) {
                        let mut after = close + 1;
                        if tokens.get(after) == Some(&Token::Punct(':')) {
                            after += 1;
                            if matches!(tokens.get(after), Some(Token::Ident(_))) {
                                after += 1;
                            }
                        }
                        if tokens.get(after) == Some(&Token::Punct('{'))
                            && !matches!(
                                name.as_str(),
                                "if" | "while" | "for" | "switch" | "compile" | "compile_fragment"
                            )
                        {
                            functions.insert(name.clone());
                        }
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    functions
}

fn parse_hlsl_fragments(source: &str) -> Result<Vec<FragmentRecord>, String> {
    let (tokens, offsets) = tokenize_hlsl(source)?;
    let functions = collect_top_level_functions(&tokens);
    let mut fragments = Vec::new();
    let mut seen_names = HashSet::new();
    let mut depth = 0usize;
    let mut i = 0usize;

    while i < tokens.len() {
        match &tokens[i] {
            Token::Punct('{') => {
                depth += 1;
                i += 1;
            }
            Token::Punct('}') => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            Token::Ident(kw)
                if depth == 0
                    && matches!(kw.as_str(), "vertexfragment" | "pixelfragment" | "fragment") =>
            {
                let expected_stage = match kw.as_str() {
                    "vertexfragment" => Some(Stage::Vertex),
                    "pixelfragment" => Some(Stage::Pixel),
                    _ => None,
                };
                let Some(Token::Ident(frag_name)) = tokens.get(i + 1) else {
                    return Err(format!("expected fragment name after '{kw}'"));
                };
                if !is_valid_ident(frag_name) {
                    return Err(format!("invalid fragment name '{frag_name}'"));
                }
                if tokens.get(i + 2) != Some(&Token::Punct('=')) {
                    return Err(format!(
                        "expected '=' in {kw} declaration '{frag_name}'"
                    ));
                }
                match tokens.get(i + 3) {
                    Some(Token::Ident(s)) if s == "compile_fragment" => {}
                    _ => {
                        return Err(format!(
                            "expected 'compile_fragment' in {kw} declaration '{frag_name}'"
                        ));
                    }
                }
                let Some(Token::Ident(target_name)) = tokens.get(i + 4) else {
                    return Err(format!(
                        "expected shader target profile for fragment '{frag_name}'"
                    ));
                };
                let Some((target, stage)) = parse_target_profile(target_name) else {
                    return Err(format!(
                        "unsupported shader target '{target_name}' for fragment '{frag_name}'"
                    ));
                };
                if let Some(req) = expected_stage {
                    if req != stage {
                        return Err(format!(
                            "{kw} '{frag_name}' target '{target_name}' does not match fragment stage"
                        ));
                    }
                }
                let Some(Token::Ident(entry_name)) = tokens.get(i + 5) else {
                    return Err(format!(
                        "expected entry function name for fragment '{frag_name}'"
                    ));
                };
                if !is_valid_ident(entry_name) {
                    return Err(format!("invalid entry function name '{entry_name}'"));
                }
                let Some(close_paren) = find_matching_paren(&tokens, i + 6) else {
                    return Err(format!(
                        "expected argument list for fragment '{frag_name}'"
                    ));
                };
                if tokens.get(close_paren + 1) != Some(&Token::Punct(';')) {
                    return Err(format!("expected ';' after fragment '{frag_name}'"));
                }
                if !functions.contains(entry_name) {
                    return Err(format!(
                        "fragment '{frag_name}' references undefined function '{entry_name}'"
                    ));
                }
                if !seen_names.insert(frag_name.clone()) {
                    return Err(format!("duplicate fragment name '{frag_name}'"));
                }
                if fragments.len() >= MAX_FRAGMENTS {
                    return Err("fragment count exceeds supported limit".to_owned());
                }
                fragments.push(FragmentRecord {
                    name: frag_name.clone(),
                    target,
                    declaration: Arc::from(&source[offsets[i]..=offsets[close_paren + 1]]),
                });
                i = close_paren + 2;
            }
            Token::Ident(kw) if depth == 0 && kw == "compile_fragment" => {
                return Err("malformed compile_fragment declaration".to_owned());
            }
            _ => i += 1,
        }
    }

    if fragments.is_empty() {
        return Err("no shader fragments found".to_owned());
    }
    Ok(fragments)
}

unsafe fn write_error_blob(out_errors: Out, message: &str) {
    if collection::writable(out_errors) {
        out_errors.write_unaligned(blob::error(message));
    }
}

unsafe fn prepare_gather_outputs(out_buffer: Out, out_errors: Out) -> Result<(), HRESULT> {
    if !out_errors.is_null()
        && (!collection::writable(out_errors)
            || (out_errors as usize).abs_diff(out_buffer as usize) < size_of::<Object>())
    {
        return Err(D3DERR_INVALIDCALL);
    }
    if !out_buffer.is_null() && !collection::writable(out_buffer) {
        return Err(D3DERR_INVALIDCALL);
    }
    if !out_errors.is_null() {
        out_errors.write_unaligned(null_mut());
    }
    if out_buffer.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    out_buffer.write_unaligned(null_mut());
    Ok(())
}

unsafe fn gather_from_bytes(
    bytes: &[u8],
    source_name: *const u8,
    defines: *const c_void,
    include: Object,
    _flags: u32,
    out_buffer: Out,
    out_errors: Out,
) -> HRESULT {
    if bytes.is_empty() {
        write_error_blob(out_errors, "empty shader fragment source");
        return E_FAIL;
    }
    if bytes.len() > MAX_FRAGMENT_SOURCE {
        return D3DXERR_INVALIDDATA;
    }
    let mut raw_text = null_mut();
    let mut raw_errors = null_mut();
    let hr = D3DPreprocess(
        bytes.as_ptr().cast(),
        bytes.len(),
        source_name,
        defines,
        include,
        &mut raw_text,
        &mut raw_errors,
    );
    if !raw_errors.is_null() {
        if hr < 0 && collection::writable(out_errors) {
            out_errors.write_unaligned(raw_errors);
        } else {
            crate::com::com_call_release(raw_errors);
        }
    }
    if hr < 0 {
        if !raw_text.is_null() {
            crate::com::com_call_release(raw_text);
        }
        return hr;
    }
    if raw_text.is_null() {
        return E_FAIL;
    }
    let expanded_bytes = {
        let slice = &Obj::<blob::Blob>::get(raw_text.cast()).0;
        let trimmed = slice.strip_suffix(&[0]).unwrap_or(slice);
        if trimmed.len() > MAX_FRAGMENT_SOURCE {
            crate::com::com_call_release(raw_text);
            return D3DXERR_INVALIDDATA;
        }
        trimmed.to_vec()
    };
    crate::com::com_call_release(raw_text);

    let Ok(expanded) = std::str::from_utf8(&expanded_bytes) else {
        return D3DXERR_INVALIDDATA;
    };
    let parsed = match parse_hlsl_fragments(expanded) {
        Ok(list) => list,
        Err(msg) => {
            write_error_blob(out_errors, &msg);
            return E_FAIL;
        }
    };
    // Re-validate output pointer after preprocessing / ID3DXInclude callbacks.
    if !out_errors.is_null() && !collection::writable(out_errors) {
        return D3DERR_INVALIDCALL;
    }
    collection::publish(parsed, out_buffer)
}

unsafe fn resolve_handle(fragments: &[StoredFragment], handle: *const u8) -> Option<usize> {
    if handle.is_null() {
        return None;
    }
    if let Some(idx) = fragments.iter().position(|f| f.handle() == handle) {
        return Some(idx);
    }
    let bytes = name_bytes(handle).ok().flatten()?;
    fragments.iter().position(|f| f.name.as_bytes() == bytes)
}

unsafe extern "win64" fn count(this: This) -> u32 {
    ComObj::inner(this).lock().fragments.len() as u32
}

unsafe extern "win64" fn by_index(this: This, index: u32) -> *const u8 {
    ComObj::inner(this)
        .lock()
        .fragments
        .get(index as usize)
        .map_or(null(), StoredFragment::handle)
}

unsafe extern "win64" fn by_name(this: This, name: *const u8) -> *const u8 {
    let linker = ComObj::inner(this);
    let state = linker.lock();
    resolve_handle(&state.fragments, name)
        .map_or(null(), |idx| state.fragments[idx].handle())
}

unsafe extern "win64" fn desc(
    this: This,
    handle: *const u8,
    out_desc: *mut FragmentDesc,
) -> HRESULT {
    if checked_range(out_desc, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    let linker = ComObj::inner(this);
    let state = linker.lock();
    let Some(idx) = resolve_handle(&state.fragments, handle) else {
        return D3DERR_INVALIDCALL;
    };
    let frag = &state.fragments[idx];
    addr_of_mut!((*out_desc).name).write_unaligned(frag.handle());
    addr_of_mut!((*out_desc).target).write_unaligned(frag.target);
    S_OK
}

unsafe extern "win64" fn add(this: This, stream: *const u32) -> HRESULT {
    let linker = ComObj::inner(this);
    let records = match collection::snapshot(stream) {
        Ok(list) => list,
        Err(E_NOTIMPL) => {
            log::warn!(
                "ID3DXFragmentLinker::AddFragments unsupported external bytecode (flags {:#x}, cache {} bytes)",
                linker.flags,
                linker.cache_bytes
            );
            return E_NOTIMPL;
        }
        Err(hr) => return hr,
    };
    let mut stored = Vec::new();
    if stored.try_reserve_exact(records.len()).is_err() {
        return E_OUTOFMEMORY;
    }
    for rec in records {
        match StoredFragment::from_record(rec) {
            Ok(item) => stored.push(item),
            Err(hr) => return hr,
        }
    }
    let mut state = linker.lock();
    if state.fragments.len().saturating_add(stored.len()) > MAX_FRAGMENTS
        || state.fragments.iter().chain(&stored).map(|f| f.declaration.len() + 1).sum::<usize>()
            > MAX_FRAGMENT_SOURCE
    {
        return E_OUTOFMEMORY;
    }
    // Reject duplicates transactionally before mutating linker state.
    for item in &stored {
        if state
            .fragments
            .iter()
            .any(|existing| existing.name.as_bytes() == item.name.as_bytes())
        {
            return D3DXERR_INVALIDDATA;
        }
    }
    if state.fragments.try_reserve(stored.len()).is_err() {
        return E_OUTOFMEMORY;
    }
    state.fragments.extend(stored);
    S_OK
}

unsafe extern "win64" fn all(this: This, out: Out) -> HRESULT {
    if !collection::writable(out) {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(null_mut());
    let records: Vec<FragmentRecord> = {
        let state = ComObj::inner(this).lock();
        state.fragments.iter().map(StoredFragment::to_record).collect()
    };
    collection::publish(records, out)
}

unsafe extern "win64" fn fragment(this: This, handle: *const u8, out: Out) -> HRESULT {
    if !collection::writable(out) {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(null_mut());
    let record = {
        let state = ComObj::inner(this).lock();
        let Some(idx) = resolve_handle(&state.fragments, handle) else {
            return D3DERR_INVALIDCALL;
        };
        state.fragments[idx].to_record()
    };
    collection::publish(vec![record], out)
}

unsafe fn link_common(
    this: This,
    profile: *const u8,
    _flags: u32,
    handles: *const *const u8,
    count: u32,
    out: Out,
    errors: Out,
    required_stage: Option<Stage>,
) -> HRESULT {
    if !errors.is_null() && checked_range(errors, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    if !errors.is_null() {
        errors.write_unaligned(null_mut());
    }
    if checked_range(out, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(null_mut());

    let profile_bytes = match name_bytes(profile) {
        Ok(Some(b)) => b,
        _ => return D3DERR_INVALIDCALL,
    };
    let Ok(profile_str) = std::str::from_utf8(profile_bytes) else {
        return D3DERR_INVALIDCALL;
    };
    let Some((_, profile_stage)) = parse_target_profile(profile_str) else {
        write_error_blob(errors, "unsupported target profile for fragment linking");
        return D3DERR_INVALIDCALL;
    };
    if let Some(req) = required_stage {
        if req != profile_stage {
            write_error_blob(errors, "target profile stage does not match link method");
            return D3DERR_INVALIDCALL;
        }
    }
    if count == 0 || count as usize > MAX_FRAGMENTS {
        return D3DERR_INVALIDCALL;
    }
    if checked_range(handles, count as usize, false).is_err() {
        return D3DERR_INVALIDCALL;
    }

    let mut raw_handles = Vec::new();
    if raw_handles.try_reserve_exact(count as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    for idx in 0..count as usize {
        raw_handles.push(handles.add(idx).read_unaligned());
    }

    let valid = {
        let state = ComObj::inner(this).lock();
        let mut ok = true;
        for &h in &raw_handles {
            let Some(idx) = resolve_handle(&state.fragments, h) else {
                ok = false;
                break;
            };
            if target_stage(state.fragments[idx].target) != Some(profile_stage) {
                ok = false;
                break;
            }
        }
        ok
    };
    if !valid {
        write_error_blob(errors, "invalid or stage-mismatched fragment handle");
        return D3DERR_INVALIDCALL;
    }

    write_error_blob(
        errors,
        "ID3DXFragmentLinker shader IR linking is not implemented",
    );
    log::warn!(
        "ID3DXFragmentLinker link to '{profile_str}' ({count} fragments) is not implemented"
    );
    E_NOTIMPL
}

unsafe extern "win64" fn link_shader(
    this: This,
    profile: *const u8,
    flags: u32,
    handles: *const *const u8,
    count: u32,
    out: Out,
    errors: Out,
) -> HRESULT {
    link_common(this, profile, flags, handles, count, out, errors, None)
}

unsafe extern "win64" fn link_vertex_shader(
    this: This,
    profile: *const u8,
    flags: u32,
    handles: *const *const u8,
    count: u32,
    out: Out,
    errors: Out,
) -> HRESULT {
    link_common(
        this,
        profile,
        flags,
        handles,
        count,
        out,
        errors,
        Some(Stage::Vertex),
    )
}

unsafe extern "win64" fn link_pixel_shader(
    this: This,
    profile: *const u8,
    flags: u32,
    handles: *const *const u8,
    count: u32,
    out: Out,
    errors: Out,
) -> HRESULT {
    link_common(
        this,
        profile,
        flags,
        handles,
        count,
        out,
        errors,
        Some(Stage::Pixel),
    )
}

unsafe extern "win64" fn clear(this: This) -> HRESULT {
    ComObj::inner(this).lock().cache_entries = 0;
    S_OK
}

pub unsafe extern "win64" fn D3DXCreateFragmentLinkerEx(
    device: Object,
    cache_bytes: u32,
    flags: u32,
    out: Out,
) -> HRESULT {
    create(device, out, |device| {
        Ok(Linker {
            device,
            cache_bytes,
            flags,
            state: Mutex::new(LinkerState::default()),
        })
    })
}

pub unsafe extern "win64" fn D3DXCreateFragmentLinker(
    device: Object,
    cache_bytes: u32,
    out: Out,
) -> HRESULT {
    D3DXCreateFragmentLinkerEx(device, cache_bytes, 0, out)
}

pub unsafe extern "win64" fn D3DXGatherFragments(
    src_data: *const u8,
    src_len: u32,
    defines: *const c_void,
    include: Object,
    flags: u32,
    out_buffer: Out,
    out_errors: Out,
) -> HRESULT {
    if let Err(hr) = prepare_gather_outputs(out_buffer, out_errors) {
        return hr;
    }
    if src_data.is_null() || src_len == 0 {
        return D3DERR_INVALIDCALL;
    }
    let len = src_len as usize;
    if len > MAX_FRAGMENT_SOURCE {
        return D3DXERR_INVALIDDATA;
    }
    if checked_range(src_data, len, false).is_err() {
        return D3DERR_INVALIDCALL;
    }
    let bytes = std::slice::from_raw_parts(src_data, len).to_vec();
    gather_from_bytes(&bytes, null(), defines, include, flags, out_buffer, out_errors)
}

pub unsafe extern "win64" fn D3DXGatherFragmentsFromFileA(
    filename: *const u8,
    defines: *const c_void,
    include: Object,
    flags: u32,
    out_buffer: Out,
    out_errors: Out,
) -> HRESULT {
    if let Err(hr) = prepare_gather_outputs(out_buffer, out_errors) {
        return hr;
    }
    let name = Name::Ansi(filename);
    let bytes = match name.file_limited(MAX_FRAGMENT_SOURCE) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    let source_name = CStr::from_ptr(filename.cast()).to_owned();
    let eff_include = if include.is_null() {
        STANDARD_FILE_INCLUDE as Object
    } else {
        include
    };
    gather_from_bytes(
        &bytes,
        source_name.as_ptr().cast(),
        defines,
        eff_include,
        flags,
        out_buffer,
        out_errors,
    )
}

pub unsafe extern "win64" fn D3DXGatherFragmentsFromFileW(
    filename: *const u16,
    defines: *const c_void,
    include: Object,
    flags: u32,
    out_buffer: Out,
    out_errors: Out,
) -> HRESULT {
    if let Err(hr) = prepare_gather_outputs(out_buffer, out_errors) {
        return hr;
    }
    let name = Name::Wide(filename);
    let bytes = match name.file_limited(MAX_FRAGMENT_SOURCE) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    let utf8 = String::from_utf16_lossy(&crate::strings::wide_vec_unaligned(filename));
    let source_name = CString::new(utf8).unwrap_or_default();
    let eff_include = if include.is_null() {
        STANDARD_FILE_INCLUDE as Object
    } else {
        include
    };
    gather_from_bytes(
        &bytes,
        source_name.as_ptr().cast(),
        defines,
        eff_include,
        flags,
        out_buffer,
        out_errors,
    )
}

pub unsafe extern "win64" fn D3DXGatherFragmentsFromResourceA(
    module: Object,
    resource: *const u8,
    defines: *const c_void,
    include: Object,
    flags: u32,
    out_buffer: Out,
    out_errors: Out,
) -> HRESULT {
    if let Err(hr) = prepare_gather_outputs(out_buffer, out_errors) {
        return hr;
    }
    if resource.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let bytes = match Name::Ansi(resource).resource_types_limited(module, &[10], MAX_FRAGMENT_SOURCE) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    gather_from_bytes(&bytes, null(), defines, include, flags, out_buffer, out_errors)
}

pub unsafe extern "win64" fn D3DXGatherFragmentsFromResourceW(
    module: Object,
    resource: *const u16,
    defines: *const c_void,
    include: Object,
    flags: u32,
    out_buffer: Out,
    out_errors: Out,
) -> HRESULT {
    if let Err(hr) = prepare_gather_outputs(out_buffer, out_errors) {
        return hr;
    }
    if resource.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let bytes = match Name::Wide(resource).resource_types_limited(module, &[10], MAX_FRAGMENT_SOURCE) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    gather_from_bytes(&bytes, null(), defines, include, flags, out_buffer, out_errors)
}

#[cfg(test)]
mod tests {
    use super::super::mesh_object::tests::TestDevice;
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};
    use crate::kernel32::file;
    use crate::types::S_OK;
    use std::ptr::{addr_of, addr_of_mut, null_mut};

    #[repr(C)]
    struct MacroPair {
        name: *const u8,
        value: *const u8,
    }

    #[test]
    fn fragment_linker_sdk_limits_identity_unaligned_outputs_and_device_lifetime() {
        let mut device = TestDevice::new();
        for sdk in 24..=43 {
            let dll = format!("d3dx9_{sdk}.dll");
            assert_eq!(
                crate::lookup(&dll, "D3DXCreateFragmentLinker").is_some(),
                sdk <= 41
            );
            assert_eq!(
                crate::lookup(&dll, "D3DXCreateFragmentLinkerEx").is_some(),
                (36..=41).contains(&sdk)
            );
            for sym in [
                "D3DXGatherFragments",
                "D3DXGatherFragmentsFromFileA",
                "D3DXGatherFragmentsFromFileW",
                "D3DXGatherFragmentsFromResourceA",
                "D3DXGatherFragmentsFromResourceW",
            ] {
                assert_eq!(
                    crate::lookup(&dll, sym).is_some(),
                    sdk <= 41,
                    "{dll}!{sym}"
                );
            }
        }
        unsafe {
            let mut bytes = [0xa5u8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(
                D3DXCreateFragmentLinker(null_mut(), 128, out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(bytes, [0xa5; 10]);
            assert_eq!(D3DXCreateFragmentLinkerEx(device.ptr(), 256, 1, out), S_OK);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            let linker = out.read_unaligned();
            let mut same = null_mut();
            assert_eq!(com_call_qi(linker, &Linker::IID, &mut same), S_OK);
            assert_eq!(same, linker);
            assert_eq!(com_call_release(same), 1);
            assert_eq!(com_call_slot(linker, 3, 0, 0, 0), D3DERR_INVALIDCALL);
            assert_eq!(com_call_slot(linker, 3, out as u64, 0, 0), S_OK);
            assert_eq!(out.read_unaligned(), device.ptr());
            assert_eq!(device.refs(), 3);
            assert_eq!(com_call_release(device.ptr()), 2);
            assert_eq!(com_call_slot_raw(linker, 4, &[]), Some(0));
            assert_eq!(com_call_slot(linker, 8, 0, 0, 0), D3DERR_INVALIDCALL);
            assert_eq!(com_call_release(linker), 0);
            assert_eq!(device.refs(), 1);
        }
    }

    #[test]
    fn gather_fragments_macros_linker_collection_round_trip_and_errors() {
        let mut device = TestDevice::new();
        let src = b"\
#ifdef ENABLE_PS\n\
float4 ShadePS(float4 c : COLOR0) : COLOR0 { return c; }\n\
pixelfragment ShadeFrag = compile_fragment ps_2_0 ShadePS();\n\
#endif\n\
float4 TransformVS(float4 p : POSITION) : POSITION { return p; }\n\
vertexfragment TransformFrag = compile_fragment vs_2_0 TransformVS();\n";
        let macros = [
            MacroPair {
                name: b"ENABLE_PS\0".as_ptr(),
                value: b"1\0".as_ptr(),
            },
            MacroPair {
                name: null(),
                value: null(),
            },
        ];

        unsafe {
            let mut out_raw = [0x5au8; 10];
            let out_buf = out_raw.as_mut_ptr().add(1).cast::<Object>();
            let mut errors = null_mut();

            // Negative gather calls.
            assert_eq!(
                D3DXGatherFragments(null(), 10, null(), null_mut(), 0, out_buf, &mut errors),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXGatherFragments(src.as_ptr(), 0, null(), null_mut(), 0, out_buf, &mut errors),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXGatherFragments(src.as_ptr(), src.len() as u32, null(), null_mut(), 0, null_mut(), &mut errors),
                D3DERR_INVALIDCALL
            );
            let bad_stage = b"float4 F() : COLOR0 { return 0; }\nvertexfragment Bad = compile_fragment ps_2_0 F();";
            assert_eq!(
                D3DXGatherFragments(
                    bad_stage.as_ptr(),
                    bad_stage.len() as u32,
                    null(),
                    null_mut(),
                    0,
                    out_buf,
                    &mut errors
                ),
                E_FAIL
            );
            assert!(out_buf.read_unaligned().is_null());
            assert!(!errors.is_null());
            assert_eq!(com_call_release(errors), 0);
            errors = null_mut();

            // Positive gather with D3DXMACRO defines and unaligned output.
            assert_eq!(
                D3DXGatherFragments(
                    src.as_ptr(),
                    src.len() as u32,
                    macros.as_ptr().cast(),
                    null_mut(),
                    0x4,
                    out_buf,
                    &mut errors
                ),
                S_OK
            );
            assert_eq!((out_raw[0], out_raw[9]), (0x5a, 0x5a));
            assert!(errors.is_null());
            let gathered = out_buf.read_unaligned();
            assert!(!gathered.is_null());
            let stream_ptr = com_call_slot_raw(gathered, 3, &[]).unwrap();
            let stream_len = com_call_slot_raw(gathered, 4, &[]).unwrap() as u32;
            assert!(stream_ptr != 0 && stream_len >= 20 && stream_len % 4 == 0);

            // Create linker, reject unknown legacy stream, ingest gathered stream.
            let mut linker = null_mut();
            assert_eq!(D3DXCreateFragmentLinker(device.ptr(), 512, &mut linker), S_OK);
            let foreign = [0xFFFF_0200u32, 0x0000_FFFF, 0, 0];
            assert_eq!(
                com_call_slot(linker, 8, foreign.as_ptr() as u64, 0, 0),
                E_NOTIMPL
            );
            assert_eq!(com_call_slot_raw(linker, 4, &[]), Some(0));

            // A copy has no owning buffer. Mutating the original must also
            // fail, without changing the collection or publishing handles.
            let copy = std::slice::from_raw_parts(stream_ptr as *const u8, stream_len as usize).to_vec();
            assert!(copy.starts_with(b"pixelfragment ShadeFrag"));
            assert_eq!(com_call_slot(linker, 8, copy.as_ptr() as u64, 0, 0), E_NOTIMPL);
            let data = stream_ptr as *mut u8;
            data.write(b'X');
            assert_eq!(
                com_call_slot(linker, 8, stream_ptr, 0, 0),
                D3DXERR_INVALIDDATA
            );
            data.write(copy[0]);
            assert_eq!(com_call_slot_raw(linker, 4, &[]), Some(0));

            // Valid AddFragments populates both fragments.
            assert_eq!(com_call_slot(linker, 8, stream_ptr, 0, 0), S_OK);
            assert_eq!(com_call_slot_raw(linker, 4, &[]), Some(2));
            // Duplicate AddFragments is rejected transactionally.
            assert_eq!(
                com_call_slot(linker, 8, stream_ptr, 0, 0),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(com_call_slot_raw(linker, 4, &[]), Some(2));

            let h0 = com_call_slot_raw(linker, 5, &[0]).unwrap() as *const u8;
            let h1 = com_call_slot_raw(linker, 5, &[1]).unwrap() as *const u8;
            assert!(!h0.is_null() && !h1.is_null());
            assert_eq!(com_call_slot_raw(linker, 5, &[2]), Some(0));
            assert_eq!(
                com_call_slot_raw(linker, 6, &[b"ShadeFrag\0".as_ptr() as u64]),
                Some(h0 as u64)
            );
            assert_eq!(
                com_call_slot_raw(linker, 6, &[b"TransformFrag\0".as_ptr() as u64]),
                Some(h1 as u64)
            );
            assert_eq!(
                com_call_slot_raw(linker, 6, &[b"Missing\0".as_ptr() as u64]),
                Some(0)
            );

            // GetFragmentDesc with unaligned buffer preserves trailing padding.
            let mut desc_raw = [0xeeu8; 18];
            let desc_ptr = desc_raw.as_mut_ptr().add(1).cast::<FragmentDesc>();
            assert_eq!(
                com_call_slot(linker, 7, h1 as u64, desc_ptr as u64, 0),
                S_OK
            );
            assert_eq!(desc_ptr.read_unaligned().name, h1);
            assert_eq!(desc_ptr.read_unaligned().target, 0xFFFE_0200);
            assert_eq!((desc_raw[0], desc_raw[17]), (0xee, 0xee));
            assert_eq!(&desc_raw[13..17], &[0xee; 4]);

            // GetFragment & GetAllFragments round-trip into a second linker.
            let mut one_buf = null_mut::<c_void>();
            let mut all_buf = null_mut::<c_void>();
            assert_eq!(
                com_call_slot(linker, 10, h0 as u64, addr_of_mut!(one_buf) as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(linker, 9, addr_of_mut!(all_buf) as u64, 0, 0),
                S_OK
            );
            assert!(!one_buf.is_null() && !all_buf.is_null());
            let mut linker2 = null_mut();
            assert_eq!(D3DXCreateFragmentLinker(device.ptr(), 256, &mut linker2), S_OK);
            let one_ptr = com_call_slot_raw(one_buf, 3, &[]).unwrap();
            assert_eq!(com_call_slot(linker2, 8, one_ptr, 0, 0), S_OK);
            assert_eq!(com_call_slot_raw(linker2, 4, &[]), Some(1));
            assert_ne!(
                com_call_slot_raw(linker2, 6, &[b"ShadeFrag\0".as_ptr() as u64]).unwrap_or(0),
                0
            );

            // ClearCache succeeds and keeps registered fragments.
            assert_eq!(com_call_slot(linker, 14, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot_raw(linker, 4, &[]), Some(2));

            // LinkVertexShader rejects stage mismatch with D3DERR_INVALIDCALL and returns
            // honest E_NOTIMPL + diagnostic blob for a valid vertex fragment request.
            let mut linked = null_mut::<c_void>();
            let mut link_err = null_mut::<c_void>();
            assert_eq!(
                com_call_slot_raw(
                    linker,
                    12,
                    &[
                        b"vs_2_0\0".as_ptr() as u64,
                        0,
                        addr_of!(h0) as u64,
                        1,
                        addr_of_mut!(linked) as u64,
                        addr_of_mut!(link_err) as u64,
                    ],
                )
                .unwrap() as i32,
                D3DERR_INVALIDCALL
            );
            if !link_err.is_null() {
                assert_eq!(com_call_release(link_err), 0);
                link_err = null_mut();
            }
            assert_eq!(
                com_call_slot_raw(
                    linker,
                    12,
                    &[
                        b"vs_2_0\0".as_ptr() as u64,
                        0,
                        addr_of!(h1) as u64,
                        1,
                        addr_of_mut!(linked) as u64,
                        addr_of_mut!(link_err) as u64,
                    ],
                )
                .unwrap() as i32,
                E_NOTIMPL
            );
            assert!(linked.is_null());
            assert!(!link_err.is_null());
            assert_eq!(com_call_release(link_err), 0);

            assert_eq!(com_call_release(one_buf), 0);
            assert!(collection::snapshot(one_ptr as *const u32).is_err());
            assert_eq!(com_call_slot_raw(linker2, 4, &[]), Some(1));
            assert_eq!(com_call_release(all_buf), 0);
            assert_eq!(com_call_release(gathered), 0);
            assert_eq!(com_call_release(linker2), 0);
            assert_eq!(com_call_release(linker), 0);
        }
    }

    #[test]
    fn gather_fragments_from_file_and_resource_paths() {
        unsafe {
            let mut buf = null_mut();
            let mut err = null_mut();

            // Null / missing file and resource checks.
            assert_eq!(
                D3DXGatherFragmentsFromFileA(null(), null(), null_mut(), 0, &mut buf, &mut err),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXGatherFragmentsFromFileW(null(), null(), null_mut(), 0, &mut buf, &mut err),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXGatherFragmentsFromResourceA(
                    null_mut(),
                    null(),
                    null(),
                    null_mut(),
                    0,
                    &mut buf,
                    &mut err
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXGatherFragmentsFromResourceW(
                    null_mut(),
                    null(),
                    null(),
                    null_mut(),
                    0,
                    &mut buf,
                    &mut err
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXGatherFragmentsFromResourceA(
                    null_mut(),
                    b"MISSING_RES\0".as_ptr(),
                    null(),
                    null_mut(),
                    0,
                    &mut buf,
                    &mut err
                ),
                D3DXERR_INVALIDDATA
            );

            // Real file round-trip for FromFileA and FromFileW (with odd-aligned LPCWSTR).
            let dir = b"Q:\\D3DX9Frag\0";
            let _mount =
                crate::path::tests::scoped_mount_for_test(r"Q:\D3DX9Frag", &std::env::temp_dir());
            let mut path_a = [0u8; 260];
            assert_ne!(
                file::GetTempFileNameA(dir.as_ptr(), b"d9f\0".as_ptr(), 0, path_a.as_mut_ptr()),
                0
            );
            struct Temp(*const u8);
            impl Drop for Temp {
                fn drop(&mut self) {
                    unsafe {
                        file::DeleteFileA(self.0);
                    }
                }
            }
            let _cleanup = Temp(path_a.as_ptr());

            let hlsl = b"float4 MainVS(float4 p : POSITION) : POSITION { return p; }\nvertexfragment FileFrag = compile_fragment vs_3_0 MainVS();\n";
            let h = file::CreateFileA(
                path_a.as_ptr(),
                0x4000_0000,
                0,
                null_mut(),
                2,
                0x80,
                null_mut(),
            );
            assert!(!h.is_null() && h != crate::types::INVALID_HANDLE_VALUE);
            let mut written = 0u32;
            assert_ne!(
                file::WriteFile(
                    h,
                    hlsl.as_ptr().cast(),
                    hlsl.len() as u32,
                    &mut written,
                    null_mut()
                ),
                0
            );
            assert_eq!(written as usize, hlsl.len());
            crate::kernel32::threads::CloseHandle(h);

            assert_eq!(
                D3DXGatherFragmentsFromFileA(
                    path_a.as_ptr(),
                    null(),
                    null_mut(),
                    0,
                    &mut buf,
                    &mut err
                ),
                S_OK
            );
            assert!(!buf.is_null() && err.is_null());
            assert_eq!(com_call_release(buf), 0);
            buf = null_mut();

            let mut wide_raw = [0u8; 521];
            for (i, &b) in path_a.iter().enumerate() {
                wide_raw[2 * i + 1] = b;
            }
            let odd_w = wide_raw.as_ptr().add(1).cast::<u16>();
            assert_eq!(
                D3DXGatherFragmentsFromFileW(odd_w, null(), null_mut(), 0, &mut buf, &mut err),
                S_OK
            );
            assert!(!buf.is_null() && err.is_null());
            assert_eq!(com_call_release(buf), 0);
        }
    }
}
