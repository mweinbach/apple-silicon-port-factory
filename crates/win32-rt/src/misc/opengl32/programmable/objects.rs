use super::*;

pub(super) struct Shader {
    pub name: Name,
    pub delete: bool,
    stage: ShaderStage,
    source: Arc<[u8]>,
    compiled: Option<(Arc<CompiledShader>, Arc<[u8]>)>,
    log: String,
}

#[derive(Default)]
pub(super) struct Program {
    pub name: Name,
    pub delete: bool,
    attached: Vec<Name>,
    linked: bool,
    log: String,
    // Failed relinks leave a current executable installed until glUseProgram.
    executable: Option<Executable>,
}

pub(super) struct Executable {
    pub gpu: gpu::Program,
    pub values: BTreeMap<u32, [u32; 16]>,
}

impl Shared {
    fn shader(&mut self, id: u32) -> Result<&mut Shader> {
        self.shaders
            .get_mut(&id)
            .ok_or(if self.programs.contains_key(&id) {
                GL_INVALID_OPERATION
            } else {
                GL_INVALID_VALUE
            })
    }
    fn program(&mut self, id: u32) -> Result<&mut Program> {
        self.programs
            .get_mut(&id)
            .ok_or(if self.shaders.contains_key(&id) {
                GL_INVALID_OPERATION
            } else {
                GL_INVALID_VALUE
            })
    }
    pub(super) fn linked(&mut self, id: u32) -> Result<&Executable> {
        let p = self.program(id)?;
        if !p.linked {
            return Err(GL_INVALID_OPERATION);
        }
        p.executable.as_ref().ok_or(GL_INVALID_OPERATION)
    }
    pub(super) fn current(&self, state: &State) -> Result<&Executable> {
        self.programs
            .get(&state.current.id)
            .and_then(|p| p.executable.as_ref())
            .ok_or(GL_INVALID_OPERATION)
    }
    pub(super) fn current_mut(&mut self, state: &State) -> Result<&mut Executable> {
        self.programs
            .get_mut(&state.current.id)
            .and_then(|p| p.executable.as_mut())
            .ok_or(GL_INVALID_OPERATION)
    }
}

unsafe fn bytes(p: *const u8, len: i32, max: usize) -> Result<Vec<u8>> {
    if p.is_null() {
        return Err(GL_INVALID_VALUE);
    }
    if len >= 0 {
        if len as usize > max {
            return Err(GL_INVALID_VALUE);
        }
        return Ok(std::slice::from_raw_parts(p, len as usize).to_vec());
    }
    let mut out = Vec::new();
    for i in 0..=max {
        let b = p.add(i).read();
        if b == 0 {
            return Ok(out);
        }
        out.push(b);
    }
    Err(GL_INVALID_VALUE)
}

pub(super) unsafe fn symbol(p: *const u8) -> Result<String> {
    String::from_utf8(bytes(p, -1, 4096)?).map_err(|_| GL_INVALID_VALUE)
}

pub(super) unsafe fn put<T: Copy>(p: *mut T, v: T) -> Result<()> {
    if p.is_null() {
        return Err(GL_INVALID_VALUE);
    }
    p.write_unaligned(v);
    Ok(())
}

pub(super) unsafe fn text(src: &[u8], size: i32, length: *mut i32, out: *mut u8) -> Result<()> {
    if size < 0 || (size > 0 && out.is_null()) {
        return Err(GL_INVALID_VALUE);
    }
    let n = src.len().min((size as usize).saturating_sub(1));
    if size > 0 {
        ptr::copy_nonoverlapping(src.as_ptr(), out, n);
        out.add(n).write(0);
    }
    if !length.is_null() {
        length.write_unaligned(n as i32);
    }
    Ok(())
}

fn length(src: &[u8]) -> i32 {
    if src.is_empty() {
        0
    } else {
        src.len() as i32 + 1
    }
}

const VERTEX: i32 = 0x8b31;
const FRAGMENT: i32 = 0x8b30;
const COMPUTE: i32 = 0x91b9;
const DELETE_STATUS: u32 = 0x8b80;
const INFO_LOG_LENGTH: u32 = 0x8b84;

pub(super) unsafe extern "win64" fn create_shader(kind: u32) -> u32 {
    with(0, |_, sh| {
        let stage = match kind as i32 {
            VERTEX => ShaderStage::Vertex,
            FRAGMENT => ShaderStage::Fragment,
            COMPUTE => ShaderStage::Compute,
            _ => return Err(GL_INVALID_ENUM),
        };
        let name = new_name(&mut sh.next_object)?;
        let id = name.id;
        sh.shaders.insert(
            id,
            Shader {
                name,
                stage,
                delete: false,
                source: Arc::default(),
                compiled: None,
                log: String::new(),
            },
        );
        Ok(id)
    })
}

pub(super) unsafe extern "win64" fn delete_shader(id: u32) {
    with((), |_, sh| {
        if id != 0 {
            sh.shader(id)?.delete = true;
            sh.pending = true;
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn is_shader(id: u32) -> u8 {
    with(0, |_, sh| Ok(sh.shaders.contains_key(&id) as u8))
}

pub(super) unsafe extern "win64" fn shader_source(
    id: u32,
    count: i32,
    strings: *const *const u8,
    lengths: *const i32,
) {
    with((), |_, sh| {
        let s = sh.shader(id)?;
        if !(0..=65536).contains(&count) || count > 0 && strings.is_null() {
            return Err(GL_INVALID_VALUE);
        }
        let mut source = Vec::new();
        for i in 0..count as usize {
            let len = if lengths.is_null() {
                -1
            } else {
                lengths.add(i).read_unaligned()
            };
            source.extend(bytes(
                strings.add(i).read_unaligned(),
                len,
                gl::MAX_SOURCE_BYTES - source.len(),
            )?);
        }
        // The compiled object changes only at the next glCompileShader.
        s.source = source.into();
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn get_source(id: u32, size: i32, length: *mut i32, out: *mut u8) {
    with((), |_, sh| text(&sh.shader(id)?.source, size, length, out))
}

pub(super) unsafe extern "win64" fn compile(id: u32) {
    with((), |_, sh| {
        let s = sh.shader(id)?;
        let result = std::str::from_utf8(&s.source)
            .map_err(|e| e.to_string())
            .and_then(|src| {
                dxil_metal::ShaderPipeline::opengl_global()
                    .and_then(|p| p.compile_opengl(src, s.stage, true).map(|shader| (p, shader)))
                    .map_err(|e| e.to_string())
            });
        match result {
            Ok((pipeline, shader)) => {
                // The WGL reader can be separate from the global Direct3D
                // pipeline. Report the reader that supplied this object.
                if log::log_enabled!(target: "opengl_shader", log::Level::Debug) {
                    let stats = pipeline.stats();
                    log::debug!(target: "opengl_shader",
                        "GL_SHADER stage={:?} producer={} key={:032x} backend={:?} namespace={} disk_hits={} compiles={}",
                        shader.stage, shader.producer.as_str(), shader.key, pipeline.backend(),
                        pipeline.converter_fingerprint(), stats.disk_hits, stats.compiles);
                }
                s.compiled = Some((shader, s.source.clone()));
                s.log.clear();
            }
            Err(log) => {
                s.compiled = None;
                s.log = log;
            }
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn shader_iv(id: u32, pname: u32, value: *mut i32) {
    with((), |_, sh| {
        let s = sh.shader(id)?;
        put(
            value,
            match pname {
                0x8b4f => match s.stage {
                    ShaderStage::Vertex => VERTEX,
                    ShaderStage::Fragment => FRAGMENT,
                    _ => COMPUTE,
                },
                0x8b81 => s.compiled.is_some() as i32,
                DELETE_STATUS => s.delete as i32,
                INFO_LOG_LENGTH => length(s.log.as_bytes()),
                0x8b88 => length(&s.source),
                _ => return Err(GL_INVALID_ENUM),
            },
        )
    })
}

pub(super) unsafe extern "win64" fn shader_log(id: u32, size: i32, length: *mut i32, out: *mut u8) {
    with((), |_, sh| {
        text(sh.shader(id)?.log.as_bytes(), size, length, out)
    })
}

pub(super) unsafe extern "win64" fn create_program() -> u32 {
    with(0, |_, sh| {
        let name = new_name(&mut sh.next_object)?;
        let id = name.id;
        sh.programs.insert(
            id,
            Program {
                name,
                ..Program::default()
            },
        );
        Ok(id)
    })
}

pub(super) unsafe extern "win64" fn delete_program(id: u32) {
    with((), |_, sh| {
        if id != 0 {
            sh.program(id)?.delete = true;
            sh.pending = true;
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn is_program(id: u32) -> u8 {
    with(0, |_, sh| Ok(sh.programs.contains_key(&id) as u8))
}

pub(super) unsafe extern "win64" fn attach(id: u32, shader: u32) {
    with((), |_, sh| {
        let name = sh.shader(shader)?.name.clone();
        let p = sh.program(id)?;
        if p.attached.iter().any(|s| s.id == shader) {
            return Err(GL_INVALID_OPERATION);
        }
        p.attached.push(name);
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn detach(id: u32, shader: u32) {
    with((), |_, sh| {
        sh.shader(shader)?;
        let p = sh.program(id)?;
        let i = p
            .attached
            .iter()
            .position(|s| s.id == shader)
            .ok_or(GL_INVALID_OPERATION)?;
        p.attached.remove(i);
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn attached(
    id: u32,
    limit: i32,
    count: *mut i32,
    names: *mut u32,
) {
    with((), |_, sh| {
        let p = sh.program(id)?;
        if limit < 0 {
            return Err(GL_INVALID_VALUE);
        }
        let n = p.attached.len().min(limit as usize);
        if n > 0 && names.is_null() {
            return Err(GL_INVALID_VALUE);
        }
        for (i, s) in p.attached[..n].iter().enumerate() {
            names.add(i).write_unaligned(s.id);
        }
        if !count.is_null() {
            count.write_unaligned(n as i32);
        }
        Ok(())
    })
}

fn build(sh: &Shared, attached: &[Name]) -> std::result::Result<Executable, String> {
    let mut stages = Vec::new();
    for name in attached {
        let s = &sh.shaders[&name.id];
        let (shader, source) = s
            .compiled
            .as_ref()
            .ok_or_else(|| format!("shader {} has no successful compile. {}", name.id, s.log))?;
        stages.push((
            shader.as_ref(),
            std::str::from_utf8(source).map_err(|e| e.to_string())?,
        ));
    }
    stages.sort_by_key(|(s, _)| s.stage.to_raw());
    let gpu = gpu::Program::link_guest(&stages)?;
    let values = gpu
        .layout()
        .uniforms
        .iter()
        .map(|(&location, u)| {
            let mut words = [0; 16];
            words[0] = u.unit;
            (location, words)
        })
        .collect();
    Ok(Executable { gpu, values })
}

pub(super) unsafe extern "win64" fn link(id: u32) {
    with((), |_, sh| {
        sh.program(id)?;
        let result = build(sh, &sh.programs[&id].attached);
        let p = sh.program(id)?;
        p.linked = result.is_ok();
        match result {
            Ok(executable) => {
                p.executable = Some(executable);
                p.log.clear();
            }
            Err(log) => {
                p.log = log;
                if !p.name.held() {
                    p.executable = None;
                }
            }
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn program_iv(id: u32, pname: u32, value: *mut i32) {
    with((), |_, sh| {
        let p = sh.program(id)?;
        let exe = || {
            p.executable
                .as_ref()
                .filter(|_| p.linked)
                .ok_or(GL_INVALID_OPERATION)
        };
        put(
            value,
            match pname {
                DELETE_STATUS => p.delete as i32,
                INFO_LOG_LENGTH => length(p.log.as_bytes()),
                0x8b82 => p.linked as i32,
                0x8b85 => p.attached.len() as i32,
                0x8b86 => exe()?.default_uniforms()?.len() as i32,
                0x8b87 => exe()?
                    .default_uniforms()?
                    .values()
                    .map(|u| length(u.name.as_bytes()))
                    .max()
                    .unwrap_or(0),
                0x8b89 => exe()?.gpu.layout().attributes.len() as i32,
                0x8b8a => exe()?
                    .gpu
                    .layout()
                    .attributes
                    .iter()
                    .map(|a| length(a.name.as_bytes()))
                    .max()
                    .unwrap_or(0),
                0x8267 => {
                    let sizes = exe()?.gpu.local_size().ok_or(GL_INVALID_OPERATION)?;
                    if value.is_null() {
                        return Err(GL_INVALID_VALUE);
                    }
                    for (i, n) in sizes.into_iter().enumerate() {
                        value.add(i).write_unaligned(n as i32);
                    }
                    return Ok(());
                }
                _ => return Err(GL_INVALID_ENUM),
            },
        )
    })
}

pub(super) unsafe extern "win64" fn program_log(
    id: u32,
    size: i32,
    length: *mut i32,
    out: *mut u8,
) {
    with((), |_, sh| {
        text(sh.program(id)?.log.as_bytes(), size, length, out)
    })
}

pub(super) unsafe extern "win64" fn use_program(id: u32) {
    with((), |state, sh| {
        state.current = if id == 0 {
            Name::default()
        } else {
            let p = sh.program(id)?;
            if !p.linked {
                return Err(GL_INVALID_OPERATION);
            }
            p.name.clone()
        };
        Ok(())
    })
}

impl Executable {
    pub(super) fn default_uniforms(&self) -> Result<&BTreeMap<u32, gl::Uniform>> {
        if self
            .gpu
            .stages()
            .any(|s| s.blocks.iter().any(|b| !b.storage))
        {
            return Err(reject(
                "active enumeration of uniform block members is unsupported",
            ));
        }
        Ok(&self.gpu.layout().uniforms)
    }
}
