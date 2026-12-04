use super::*;
use gl::UniformType as Ty;

pub(super) unsafe extern "win64" fn attrib_location(id: u32, p: *const u8) -> i32 {
    with(-1, |_, sh| {
        let name = symbol(p)?;
        Ok(sh
            .linked(id)?
            .gpu
            .layout()
            .attributes
            .iter()
            .find(|v| v.name == name)
            .map_or(-1, |v| v.location as i32))
    })
}

pub(super) unsafe extern "win64" fn uniform_location(id: u32, p: *const u8) -> i32 {
    with(-1, |_, sh| {
        let name = symbol(p)?;
        Ok(sh
            .linked(id)?
            .gpu
            .layout()
            .uniforms
            .iter()
            .find(|(_, u)| u.name == name)
            .map_or(-1, |(&i, _)| i as i32))
    })
}

fn uniform_type(ty: Ty) -> u32 {
    match ty {
        Ty::Float => GL_FLOAT,
        Ty::Vec2 => 0x8b50,
        Ty::Vec3 => 0x8b51,
        Ty::Vec4 => 0x8b52,
        Ty::Int => GL_INT,
        Ty::Uint => GL_UNSIGNED_INT,
        Ty::Mat4 => 0x8b5c,
        Ty::Sampler2D => 0x8b5e,
    }
}

pub(super) unsafe extern "win64" fn active_attrib(
    id: u32,
    index: u32,
    limit: i32,
    len: *mut i32,
    size: *mut i32,
    ty: *mut u32,
    name: *mut u8,
) {
    with((), |_, sh| {
        let a = sh
            .linked(id)?
            .gpu
            .layout()
            .attributes
            .get(index as usize)
            .ok_or(GL_INVALID_VALUE)?;
        text(a.name.as_bytes(), limit, len, name)?;
        put(size, 1)?;
        put(
            ty,
            if a.lanes == 1 {
                GL_FLOAT
            } else {
                0x8b50 + u32::from(a.lanes) - 2
            },
        )
    })
}

pub(super) unsafe extern "win64" fn active_uniform(
    id: u32,
    index: u32,
    limit: i32,
    len: *mut i32,
    size: *mut i32,
    ty: *mut u32,
    name: *mut u8,
) {
    with((), |_, sh| {
        let u = sh
            .linked(id)?
            .default_uniforms()?
            .values()
            .nth(index as usize)
            .ok_or(GL_INVALID_VALUE)?;
        text(u.name.as_bytes(), limit, len, name)?;
        put(size, 1)?;
        put(ty, uniform_type(u.ty))
    })
}

unsafe fn set(location: i32, ty: Ty, count: i32, transpose: bool, p: *const u32) {
    with((), |state, sh| {
        let exe = sh.current_mut(state)?;
        if count < 0 {
            return Err(GL_INVALID_VALUE);
        }
        if location == -1 {
            return Ok(());
        }
        let location = location as u32;
        let expected = exe
            .gpu
            .layout()
            .uniforms
            .get(&location)
            .ok_or(GL_INVALID_OPERATION)?
            .ty;
        if count > 1 || (expected != ty && !(expected == Ty::Sampler2D && ty == Ty::Int)) {
            return Err(GL_INVALID_OPERATION);
        }
        if count == 0 {
            return Ok(());
        }
        if p.is_null() {
            return Err(GL_INVALID_VALUE);
        }
        let mut words = [0; 16];
        for (i, word) in words[..ty.words()].iter_mut().enumerate() {
            let index = if transpose { i % 4 * 4 + i / 4 } else { i };
            *word = p.add(index).read_unaligned();
        }
        if expected == Ty::Sampler2D && words[0] >= gl::MAX_TEXTURE_UNITS {
            return Err(GL_INVALID_VALUE);
        }
        exe.values.insert(location, words);
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn uniform1i(i: i32, x: i32) {
    set(i, Ty::Int, 1, false, &(x as u32))
}
pub(super) unsafe extern "win64" fn uniform1ui(i: i32, x: u32) {
    set(i, Ty::Uint, 1, false, &x)
}
pub(super) unsafe extern "win64" fn uniform1f(i: i32, x: f32) {
    set(i, Ty::Float, 1, false, &x.to_bits())
}
pub(super) unsafe extern "win64" fn uniform2f(i: i32, x: f32, y: f32) {
    set(i, Ty::Vec2, 1, false, [x, y].as_ptr().cast())
}
pub(super) unsafe extern "win64" fn uniform3f(i: i32, x: f32, y: f32, z: f32) {
    set(i, Ty::Vec3, 1, false, [x, y, z].as_ptr().cast())
}
pub(super) unsafe extern "win64" fn uniform4f(i: i32, x: f32, y: f32, z: f32, w: f32) {
    set(i, Ty::Vec4, 1, false, [x, y, z, w].as_ptr().cast())
}
crate::win64_bridge!(fn uniform1f(i32,f32)->());
crate::win64_bridge!(fn uniform2f(i32,f32,f32)->());
crate::win64_bridge!(fn uniform3f(i32,f32,f32,f32)->());
crate::win64_bridge!(fn uniform4f(i32,f32,f32,f32,f32)->());

pub(super) unsafe extern "win64" fn uniform1iv(i: i32, n: i32, p: *const i32) {
    set(i, Ty::Int, n, false, p.cast())
}
pub(super) unsafe extern "win64" fn uniform1uiv(i: i32, n: i32, p: *const u32) {
    set(i, Ty::Uint, n, false, p)
}
pub(super) unsafe extern "win64" fn uniform1fv(i: i32, n: i32, p: *const f32) {
    set(i, Ty::Float, n, false, p.cast())
}
pub(super) unsafe extern "win64" fn uniform2fv(i: i32, n: i32, p: *const f32) {
    set(i, Ty::Vec2, n, false, p.cast())
}
pub(super) unsafe extern "win64" fn uniform3fv(i: i32, n: i32, p: *const f32) {
    set(i, Ty::Vec3, n, false, p.cast())
}
pub(super) unsafe extern "win64" fn uniform4fv(i: i32, n: i32, p: *const f32) {
    set(i, Ty::Vec4, n, false, p.cast())
}
pub(super) unsafe extern "win64" fn matrix4fv(i: i32, n: i32, transpose: u8, p: *const f32) {
    set(i, Ty::Mat4, n, transpose != 0, p.cast())
}
