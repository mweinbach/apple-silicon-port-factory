//! Optional WGL procedures. They are context-dependent function pointers,
//! outside the static OpenGL 1.1 DLL export table.
mod buffers;
mod draw;
mod objects;
pub(super) mod pixels;
mod uniforms;

use super::state::*;
use buffers::*;
use d3d12_metal::metal::opengl as gpu;
use dxil_metal::{spirv_metal::opengl as gl, CompiledShader, ShaderStage};
use objects::*;
use std::{
    collections::{BTreeMap, HashMap},
    ffi::c_void,
    ptr,
    sync::Arc,
};
use uniforms::*;

type Result<T> = std::result::Result<T, u32>;

pub(super) fn opted_in() -> bool {
    std::env::var("PORT_GL_PROGRAMMABLE").as_deref() == Ok("1")
}

// Do not let a successful context request imply a complete later GL profile.
pub(super) unsafe fn context_attributes(p: *const i32) -> Result<()> {
    if p.is_null() {
        return Ok(());
    }
    for i in 0..32 {
        let key = p.add(2 * i).read_unaligned();
        if key == 0 {
            return Ok(());
        }
        let value = p.add(2 * i + 1).read_unaligned();
        match (key, value) {
            (0x2091, 1) | (0x2092, 0..=1) | (0x2093 | 0x2094, 0) => (),
            (0x2091 | 0x2092, _) => return Err(0x2095), // ERROR_INVALID_VERSION_ARB
            (0x9126, _) => return Err(0x2096),          // ERROR_INVALID_PROFILE_ARB
            _ => return Err(87),                        // ERROR_INVALID_PARAMETER
        }
    }
    Err(87)
}

#[derive(Clone, Default)]
struct Name {
    id: u32,
    // Deletion of an attached shader, current program or referenced buffer
    // waits for the last context or container to drop its reference.
    users: Arc<()>,
}

impl Name {
    fn held(&self) -> bool {
        Arc::strong_count(&self.users) > 1
    }
}

#[derive(Default)]
pub(super) struct Shared {
    next_object: u32,
    shaders: HashMap<u32, Shader>,
    programs: HashMap<u32, Program>,
    next_buffer: u32,
    buffers: HashMap<u32, Buffer>,
    pending: bool,
}

impl Shared {
    fn collect(&mut self) {
        if !self.pending {
            return;
        }
        self.pending = false;
        let mut keep = |delete: bool, name: &Name| {
            if !delete {
                return true;
            }
            self.pending |= name.held();
            name.held()
        };
        self.programs.retain(|_, p| keep(p.delete, &p.name));
        self.shaders.retain(|_, s| keep(s.delete, &s.name));
        self.buffers.retain(|_, b| keep(b.delete, &b.name));
    }

    pub(super) fn unused(&self) -> bool {
        self.next_object == 0 && self.next_buffer == 0
    }
}

fn new_name(next: &mut u32) -> Result<Name> {
    *next = next.checked_add(1).ok_or(GL_OUT_OF_MEMORY)?;
    Ok(Name {
        id: *next,
        ..Name::default()
    })
}

#[derive(Default)]
pub(super) struct State {
    current: Name,
    array: Name,
    uniform: Name,
    storage: Name,
    indexed: HashMap<(bool, u32), Binding>,
    default_vao: Vao,
    next_vao: u32,
    vao: u32,
    vaos: HashMap<u32, Vao>,
    active: usize,
    textures: [[u32; 2]; gl::MAX_TEXTURE_UNITS as usize],
}

impl State {
    pub(super) fn forget_texture(&mut self, id: u32) {
        for bound in self.textures.iter_mut().flatten() {
            if *bound == id {
                *bound = 0;
            }
        }
    }

    pub(super) fn query(&self, pname: u32) -> Option<f64> {
        Some(match pname {
            0x8b8d => self.current.id, // CURRENT_PROGRAM
            0x8894 => self.array.id,
            0x8895 => self.vao().element.id,
            0x8a28 => self.uniform.id,
            0x90d3 => self.storage.id,
            0x85b5 => self.vao,
            0x84e0 => 0x84c0 + self.active as u32,
            0x8869 => gl::MAX_ATTRIBUTES,
            0x8b4d | 0x8872 | 0x8b4c => gl::MAX_TEXTURE_UNITS,
            0x8a2f | 0x90dd => gl::MAX_BLOCK_BINDINGS,
            0x8a34 | 0x90df => 256, // block range alignment
            _ => return None,
        } as f64)
    }
}

pub(super) fn active(ctx: &GlContext) -> bool {
    ctx.programmable.as_ref().is_some_and(|s| s.current.id != 0)
}

pub(super) fn array_bound(ctx: &GlContext) -> bool {
    ctx.programmable.as_ref().is_some_and(|s| s.array.id != 0)
}

pub(super) fn elements_bound(ctx: &GlContext) -> bool {
    ctx.programmable
        .as_ref()
        .is_some_and(|s| s.vao().element.id != 0)
}

fn reject(why: impl std::fmt::Display) -> u32 {
    log::warn!(target:"opengl32", "programmable OpenGL: {why}");
    GL_INVALID_OPERATION
}

// Keep the same lock order as the texture path. The context check is also
// required for previously resolved pointers called after wglMakeCurrent.
fn run<T>(
    ctx: &mut GlContext,
    f: impl FnOnce(&mut GlContext, &mut SharedObjects) -> Result<T>,
) -> Option<T> {
    let result =
        if ctx.programmable.is_none() || ctx.in_begin.is_some() || ctx.compiling_list.is_some() {
            Err(GL_INVALID_OPERATION)
        } else {
            let shared = ctx.shared.clone();
            let mut objects = shared.lock().unwrap_or_else(|e| e.into_inner());
            objects.gl.collect();
            f(ctx, &mut objects)
        };
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            ctx.set_error(error);
            None
        }
    }
}

fn with<T>(fallback: T, f: impl FnOnce(&mut State, &mut Shared) -> Result<T>) -> T {
    with_current_ctx(|ctx| {
        run(ctx, |ctx, sh| {
            f(ctx.programmable.as_mut().unwrap(), &mut sh.gl)
        })
    })
    .flatten()
    .unwrap_or(fallback)
}

pub(super) fn draw(
    ctx: &mut GlContext,
    mode: u32,
    first: u32,
    count: u32,
    elements: Option<(u32, usize)>,
) {
    run(ctx, |ctx, sh| {
        draw::draw(ctx, sh, mode, first, count, elements)
    });
}

pub(super) fn lookup(name: &str) -> Option<usize> {
    if !with_current_ctx(|ctx| ctx.programmable.is_some()).unwrap_or(false) {
        return None;
    }
    // The native VA registration is shared with the WGL procedures. Float
    // values in argument slots 2-4 arrive in XMM registers on Win64.
    let p = match name {
        "glCreateShader" => create_shader as *const (),
        "glDeleteShader" => delete_shader as *const (),
        "glIsShader" => is_shader as *const (),
        "glShaderSource" => shader_source as *const (),
        "glGetShaderSource" => get_source as *const (),
        "glCompileShader" => compile as *const (),
        "glGetShaderiv" => shader_iv as *const (),
        "glGetShaderInfoLog" => shader_log as *const (),
        "glCreateProgram" => create_program as *const (),
        "glDeleteProgram" => delete_program as *const (),
        "glIsProgram" => is_program as *const (),
        "glAttachShader" => attach as *const (),
        "glDetachShader" => detach as *const (),
        "glGetAttachedShaders" => attached as *const (),
        "glLinkProgram" => link as *const (),
        "glGetProgramiv" => program_iv as *const (),
        "glGetProgramInfoLog" => program_log as *const (),
        "glUseProgram" => use_program as *const (),
        "glGetAttribLocation" => attrib_location as *const (),
        "glGetUniformLocation" => uniform_location as *const (),
        "glGetActiveAttrib" => active_attrib as *const (),
        "glGetActiveUniform" => active_uniform as *const (),
        "glUniform1i" => uniform1i as *const (),
        "glUniform1ui" => uniform1ui as *const (),
        "glUniform1f" => crate::bridge_entry!(uniform1f),
        "glUniform2f" => crate::bridge_entry!(uniform2f),
        "glUniform3f" => crate::bridge_entry!(uniform3f),
        "glUniform4f" => crate::bridge_entry!(uniform4f),
        "glUniform1iv" => uniform1iv as *const (),
        "glUniform1uiv" => uniform1uiv as *const (),
        "glUniform1fv" => uniform1fv as *const (),
        "glUniform2fv" => uniform2fv as *const (),
        "glUniform3fv" => uniform3fv as *const (),
        "glUniform4fv" => uniform4fv as *const (),
        "glUniformMatrix4fv" => matrix4fv as *const (),
        "glGenBuffers" => gen_buffers as *const (),
        "glBindBuffer" => bind_buffer as *const (),
        "glDeleteBuffers" => delete_buffers as *const (),
        "glIsBuffer" => is_buffer as *const (),
        "glBufferData" => buffer_data as *const (),
        "glBufferSubData" => sub_data as *const (),
        "glGetBufferSubData" => get_sub_data as *const (),
        "glGetBufferParameteriv" => buffer_iv as *const (),
        "glBindBufferBase" => bind_base as *const (),
        "glBindBufferRange" => bind_range as *const (),
        "glGenVertexArrays" => gen_vaos as *const (),
        "glBindVertexArray" => bind_vao as *const (),
        "glDeleteVertexArrays" => delete_vaos as *const (),
        "glIsVertexArray" => is_vao as *const (),
        "glVertexAttribPointer" => attrib_pointer as *const (),
        "glEnableVertexAttribArray" => enable_attrib as *const (),
        "glDisableVertexAttribArray" => disable_attrib as *const (),
        "glActiveTexture" => draw::active_texture as *const (),
        "glDispatchCompute" => draw::dispatch as *const (),
        "glMemoryBarrier" => draw::barrier as *const (),
        _ => return None,
    };
    Some(p as usize)
}
#[cfg(test)]
mod tests;
