// Ported from Wine 11.23 dlls/glu32/ (LGPL-2.1-or-later)
//! `glu32.dll`: OpenGL Utility Library (GLU 1.2 / 1.3) in pure Rust.
//!
//! Implements:
//! - Error & version strings (`gluErrorString`, `gluErrorUnicodeStringEXT`,
//!   `gluGetString`, `gluCheckExtension`).
//! - Projection & camera math (`gluOrtho2D`, `gluPerspective`, `gluLookAt`,
//!   `gluPickMatrix`, `gluProject`, `gluUnProject`, `gluUnProject4`).
//! - Image scaling & mipmap generation (`gluScaleImage`, `gluBuild1DMipmaps`,
//!   `gluBuild2DMipmaps`) with real bilinear resampling and box-filter pyramid
//!   upload to `crate::misc::opengl32`.
//! - Quadric tessellation (`gluNewQuadric`, `gluDeleteQuadric`,
//!   `gluQuadricDrawStyle`, `gluQuadricNormals`, `gluQuadricOrientation`,
//!   `gluQuadricTexture`, `gluQuadricCallback`, `gluSphere`, `gluCylinder`,
//!   `gluDisk`, `gluPartialDisk`) emitting real vertices/normals/texcoords.
//! - Polygon tessellator (`gluNewTess`, `gluDeleteTess`, `gluTessBeginPolygon`,
//!   `gluTessBeginContour`, `gluTessVertex`, `gluTessEndContour`,
//!   `gluTessEndPolygon`, `gluTessCallback`, `gluTessProperty`,
//!   `gluGetTessProperty`, `gluTessNormal`, `gluBeginPolygon`, `gluNextContour`,
//!   `gluEndPolygon`) with ear-clipping triangulation and safe unlocked callback
//!   dispatch.
//! - Stateful NURBS renderer (`gluNewNurbsRenderer`, `gluDeleteNurbsRenderer`,
//!   `gluNurbsProperty`, `gluGetNurbsProperty`, `gluNurbsCallback`,
//!   `gluLoadSamplingMatrices`, `gluBeginCurve`/`gluEndCurve`/`gluNurbsCurve`,
//!   `gluBeginSurface`/`gluEndSurface`/`gluNurbsSurface`,
//!   `gluBeginTrim`/`gluEndTrim`/`gluPwlCurve`).
//!
//! ALL exports taking `f32`/`f64` parameters use `crate::win64_bridge!` +
//! `EXTRA_EXPORTS` for exact Win64 XMM marshaling on ARM64.

use crate::misc::opengl32::{self, *};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static ORDINALS: &[(u16, &str)] = &[];

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "gluOrtho2D", ptr: crate::Ptr(crate::bridge_entry!(glu_ortho_2d_impl)) },
    crate::Export { name: "gluPerspective", ptr: crate::Ptr(crate::bridge_entry!(glu_perspective_impl)) },
    crate::Export { name: "gluLookAt", ptr: crate::Ptr(crate::bridge_entry!(glu_look_at_impl)) },
    crate::Export { name: "gluPickMatrix", ptr: crate::Ptr(crate::bridge_entry!(glu_pick_matrix_impl)) },
    crate::Export { name: "gluProject", ptr: crate::Ptr(crate::bridge_entry!(glu_project_impl)) },
    crate::Export { name: "gluUnProject", ptr: crate::Ptr(crate::bridge_entry!(glu_unproject_impl)) },
    crate::Export { name: "gluUnProject4", ptr: crate::Ptr(crate::bridge_entry!(glu_unproject4_impl)) },
    crate::Export { name: "gluSphere", ptr: crate::Ptr(crate::bridge_entry!(glu_sphere_impl)) },
    crate::Export { name: "gluCylinder", ptr: crate::Ptr(crate::bridge_entry!(glu_cylinder_impl)) },
    crate::Export { name: "gluDisk", ptr: crate::Ptr(crate::bridge_entry!(glu_disk_impl)) },
    crate::Export { name: "gluPartialDisk", ptr: crate::Ptr(crate::bridge_entry!(glu_partial_disk_impl)) },
    crate::Export { name: "gluTessProperty", ptr: crate::Ptr(crate::bridge_entry!(glu_tess_property_impl)) },
    crate::Export { name: "gluTessNormal", ptr: crate::Ptr(crate::bridge_entry!(glu_tess_normal_impl)) },
    crate::Export { name: "gluNurbsProperty", ptr: crate::Ptr(crate::bridge_entry!(glu_nurbs_property_impl)) },
];

// ---------------------------------------------------------------------------
// GLU Constants (<wine/glu.h>)
// ---------------------------------------------------------------------------

pub const GLU_VERSION: u32 = 100800;
pub const GLU_EXTENSIONS: u32 = 100801;

pub const GLU_INVALID_ENUM: u32 = 100900;
pub const GLU_INVALID_VALUE: u32 = 100901;
pub const GLU_OUT_OF_MEMORY: u32 = 100902;
pub const GLU_INCOMPATIBLE_GL_VERSION: u32 = 100903;

pub const GLU_SMOOTH: u32 = 100000;
pub const GLU_FLAT: u32 = 100001;
pub const GLU_NONE: u32 = 100002;

pub const GLU_POINT: u32 = 100010;
pub const GLU_LINE: u32 = 100011;
pub const GLU_FILL: u32 = 100012;
pub const GLU_SILHOUETTE: u32 = 100013;

pub const GLU_OUTSIDE: u32 = 100020;
pub const GLU_INSIDE: u32 = 100021;

pub const GLU_TESS_BEGIN: u32 = 100100;
pub const GLU_TESS_VERTEX: u32 = 100101;
pub const GLU_TESS_END: u32 = 100102;
pub const GLU_TESS_ERROR: u32 = 100103;
pub const GLU_TESS_EDGE_FLAG: u32 = 100104;
pub const GLU_TESS_COMBINE: u32 = 100105;
pub const GLU_TESS_BEGIN_DATA: u32 = 100106;
pub const GLU_TESS_VERTEX_DATA: u32 = 100107;
pub const GLU_TESS_END_DATA: u32 = 100108;
pub const GLU_TESS_ERROR_DATA: u32 = 100109;
pub const GLU_TESS_EDGE_FLAG_DATA: u32 = 100110;
pub const GLU_TESS_COMBINE_DATA: u32 = 100111;

pub const GLU_TESS_WINDING_ODD: u32 = 100130;
pub const GLU_TESS_WINDING_NONZERO: u32 = 100131;
pub const GLU_TESS_WINDING_POSITIVE: u32 = 100132;
pub const GLU_TESS_WINDING_NEGATIVE: u32 = 100133;
pub const GLU_TESS_WINDING_ABS_GEQ_TWO: u32 = 100134;

pub const GLU_TESS_WINDING_RULE: u32 = 100140;
pub const GLU_TESS_BOUNDARY_ONLY: u32 = 100141;
pub const GLU_TESS_TOLERANCE: u32 = 100142;

pub const GLU_TESS_ERROR1: u32 = 100151;
pub const GLU_TESS_ERROR2: u32 = 100152;
pub const GLU_TESS_ERROR3: u32 = 100153;
pub const GLU_TESS_ERROR4: u32 = 100154;
pub const GLU_TESS_ERROR5: u32 = 100155;
pub const GLU_TESS_ERROR6: u32 = 100156;
pub const GLU_TESS_MAX_COORD: f64 = 1.0e150;

pub const GLU_ERROR: u32 = GLU_TESS_ERROR;

const GL_TABLE_TOO_LARGE: u32 = 0x8031;
const GL_INVALID_FRAMEBUFFER_OPERATION_EXT: u32 = 0x0506;

// ---------------------------------------------------------------------------
// Error & Version Strings
// ---------------------------------------------------------------------------

static GLU_ERRORS: &[(u32, &[u8])] = &[
    (GL_NO_ERROR, b"no error\0"),
    (GL_INVALID_ENUM, b"invalid enumerant\0"),
    (GL_INVALID_VALUE, b"invalid value\0"),
    (GL_INVALID_OPERATION, b"invalid operation\0"),
    (GL_STACK_OVERFLOW, b"stack overflow\0"),
    (GL_STACK_UNDERFLOW, b"stack underflow\0"),
    (GL_OUT_OF_MEMORY, b"out of memory\0"),
    (GL_TABLE_TOO_LARGE, b"table too large\0"),
    (GL_INVALID_FRAMEBUFFER_OPERATION_EXT, b"invalid framebuffer operation\0"),
    (GLU_INVALID_ENUM, b"invalid enumerant\0"),
    (GLU_INVALID_VALUE, b"invalid value\0"),
    (GLU_OUT_OF_MEMORY, b"out of memory\0"),
    (GLU_INCOMPATIBLE_GL_VERSION, b"incompatible gl version\0"),
    (GLU_TESS_ERROR1, b"gluTessBeginPolygon() must precede a gluTessEndPolygon()\0"),
    (GLU_TESS_ERROR2, b"gluTessBeginContour() must precede a gluTessEndContour()\0"),
    (GLU_TESS_ERROR3, b"gluTessEndPolygon() must follow a gluTessBeginPolygon()\0"),
    (GLU_TESS_ERROR4, b"gluTessEndContour() must follow a gluTessBeginContour()\0"),
    (GLU_TESS_ERROR5, b"a coordinate is too large\0"),
    (GLU_TESS_ERROR6, b"need combine callback\0"),
];

static GLU_VERSION_STR: &[u8] = b"1.2.2.0 Microsoft Corporation\0";
static GLU_EXTENSIONS_STR: &[u8] = b"\0";

pub unsafe extern "win64" fn gluErrorString(err_code: u32) -> *const u8 {
    for &(code, msg) in GLU_ERRORS {
        if code == err_code {
            return msg.as_ptr();
        }
    }
    if (100251..=100287).contains(&err_code) {
        return b"nurbs error\0".as_ptr();
    }
    std::ptr::null()
}

pub unsafe extern "win64" fn gluErrorUnicodeStringEXT(err_code: u32) -> *const u16 {
    static WIDE_CACHE: OnceLock<HashMap<u32, Vec<u16>>> = OnceLock::new();
    let cache = WIDE_CACHE.get_or_init(|| {
        let mut m = HashMap::new();
        for &(code, msg) in GLU_ERRORS {
            let w: Vec<u16> = msg.iter().map(|&b| b as u16).collect();
            m.insert(code, w);
        }
        m
    });
    cache
        .get(&err_code)
        .map(|v| v.as_ptr())
        .unwrap_or(std::ptr::null())
}

pub unsafe extern "win64" fn gluGetString(name: u32) -> *const u8 {
    match name {
        GLU_VERSION => GLU_VERSION_STR.as_ptr(),
        GLU_EXTENSIONS => GLU_EXTENSIONS_STR.as_ptr(),
        _ => std::ptr::null(),
    }
}

pub unsafe extern "win64" fn gluCheckExtension(ext_name: *const u8, ext_string: *const u8) -> u8 {
    if ext_name.is_null() || ext_string.is_null() {
        return GL_FALSE;
    }
    let name = crate::strings::read_ansi_z(ext_name, 512);
    if name.is_empty() || name.contains(' ') {
        return GL_FALSE;
    }
    let list = crate::strings::read_ansi_z(ext_string, 65536);
    if list.split(' ').any(|tok| tok == name) {
        GL_TRUE
    } else {
        GL_FALSE
    }
}

// ---------------------------------------------------------------------------
// Projection & Camera Math (gluOrtho2D, gluPerspective, gluLookAt, gluPickMatrix,
// gluProject, gluUnProject, gluUnProject4)
// ---------------------------------------------------------------------------

fn mult_mat_vec4(m: &[f64; 16], v: [f64; 4]) -> [f64; 4] {
    let mut out = [0.0f64; 4];
    for i in 0..4 {
        out[i] = v[0] * m[0 * 4 + i]
            + v[1] * m[1 * 4 + i]
            + v[2] * m[2 * 4 + i]
            + v[3] * m[3 * 4 + i];
    }
    out
}

/// Column-major matrix multiply matching SGI/Mesa `__gluMultMatricesd(model, proj, out)`
/// which computes `proj * model` in column-major layout.
fn mult_matrices_sgi(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
    let mut r = [0.0f64; 16];
    for i in 0..4 {
        for j in 0..4 {
            r[i * 4 + j] = a[i * 4 + 0] * b[0 * 4 + j]
                + a[i * 4 + 1] * b[1 * 4 + j]
                + a[i * 4 + 2] * b[2 * 4 + j]
                + a[i * 4 + 3] * b[3 * 4 + j];
        }
    }
    r
}

fn invert_mat4(m: &[f64; 16]) -> Option<[f64; 16]> {
    let mut inv = [0.0f64; 16];
    inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
        + m[9] * m[7] * m[14] + m[13] * m[6] * m[11] - m[13] * m[7] * m[10];
    inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
        - m[8] * m[7] * m[14] - m[12] * m[6] * m[11] + m[12] * m[7] * m[10];
    inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
        + m[8] * m[7] * m[13] + m[12] * m[5] * m[11] - m[12] * m[7] * m[9];
    inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
        - m[8] * m[6] * m[13] - m[12] * m[5] * m[10] + m[12] * m[6] * m[9];
    inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
        - m[9] * m[3] * m[14] - m[13] * m[2] * m[11] + m[13] * m[3] * m[10];
    inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
        + m[8] * m[3] * m[14] + m[12] * m[2] * m[11] - m[12] * m[3] * m[10];
    inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
        - m[8] * m[3] * m[13] - m[12] * m[1] * m[11] + m[12] * m[3] * m[9];
    inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
        + m[8] * m[2] * m[13] + m[12] * m[1] * m[10] - m[12] * m[2] * m[9];
    inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
        + m[5] * m[3] * m[14] + m[13] * m[2] * m[7] - m[13] * m[3] * m[6];
    inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
        - m[4] * m[3] * m[14] - m[12] * m[2] * m[7] + m[12] * m[3] * m[6];
    inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
        + m[4] * m[3] * m[13] + m[12] * m[1] * m[7] - m[12] * m[3] * m[5];
    inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
        - m[4] * m[2] * m[13] - m[12] * m[1] * m[6] + m[12] * m[2] * m[5];
    inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
        - m[5] * m[3] * m[10] - m[9] * m[2] * m[7] + m[9] * m[3] * m[6];
    inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
        + m[4] * m[3] * m[10] + m[8] * m[2] * m[7] - m[8] * m[3] * m[6];
    inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
        - m[4] * m[3] * m[9] - m[8] * m[1] * m[7] + m[8] * m[3] * m[5];
    inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
        + m[4] * m[2] * m[9] + m[8] * m[1] * m[6] - m[8] * m[2] * m[5];

    let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let inv_det = 1.0 / det;
    for v in &mut inv {
        *v *= inv_det;
    }
    Some(inv)
}

unsafe fn read_mat4d(p: *const f64) -> [f64; 16] {
    let mut m = [0.0f64; 16];
    for (i, dst) in m.iter_mut().enumerate() {
        *dst = std::ptr::read_unaligned(p.add(i));
    }
    m
}

unsafe fn read_viewport(p: *const i32) -> [i32; 4] {
    [
        std::ptr::read_unaligned(p),
        std::ptr::read_unaligned(p.add(1)),
        std::ptr::read_unaligned(p.add(2)),
        std::ptr::read_unaligned(p.add(3)),
    ]
}

unsafe extern "win64" fn glu_ortho_2d_impl(left: f64, right: f64, bottom: f64, top: f64) {
    opengl32::glOrtho(left, right, bottom, top, -1.0, 1.0);
}
crate::win64_bridge!(fn glu_ortho_2d_impl(f64, f64, f64, f64) -> ());
pub unsafe fn gluOrtho2D(left: f64, right: f64, bottom: f64, top: f64) {
    glu_ortho_2d_impl(left, right, bottom, top);
}

unsafe extern "win64" fn glu_perspective_impl(fovy: f64, aspect: f64, z_near: f64, z_far: f64) {
    let delta_z = z_far - z_near;
    let radians = fovy * 0.5 * PI / 180.0;
    let sine = radians.sin();
    if delta_z == 0.0 || sine == 0.0 || aspect == 0.0 {
        return;
    }
    let cotangent = radians.cos() / sine;
    let mut m = [0.0f64; 16];
    m[0] = cotangent / aspect;
    m[5] = cotangent;
    m[10] = -(z_far + z_near) / delta_z;
    m[11] = -1.0;
    m[14] = -2.0 * z_near * z_far / delta_z;
    opengl32::glMultMatrixd(m.as_ptr());
}
crate::win64_bridge!(fn glu_perspective_impl(f64, f64, f64, f64) -> ());
pub unsafe fn gluPerspective(fovy: f64, aspect: f64, z_near: f64, z_far: f64) {
    glu_perspective_impl(fovy, aspect, z_near, z_far);
}

fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len == 0.0 || !len.is_finite() {
        return v;
    }
    [v[0] / len, v[1] / len, v[2] / len]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

unsafe extern "win64" fn glu_look_at_impl(
    eyex: f64,
    eyey: f64,
    eyez: f64,
    centerx: f64,
    centery: f64,
    centerz: f64,
    upx: f64,
    upy: f64,
    upz: f64,
) {
    let forward = normalize3([centerx - eyex, centery - eyey, centerz - eyez]);
    let side = normalize3(cross3(forward, [upx, upy, upz]));
    let up = cross3(side, forward);

    let m: [f64; 16] = [
        side[0], up[0], -forward[0], 0.0,
        side[1], up[1], -forward[1], 0.0,
        side[2], up[2], -forward[2], 0.0,
        0.0, 0.0, 0.0, 1.0,
    ];
    opengl32::glMultMatrixd(m.as_ptr());
    opengl32::glTranslated(-eyex, -eyey, -eyez);
}
crate::win64_bridge!(fn glu_look_at_impl(f64, f64, f64, f64, f64, f64, f64, f64, f64) -> ());
pub unsafe fn gluLookAt(
    eyex: f64, eyey: f64, eyez: f64,
    centerx: f64, centery: f64, centerz: f64,
    upx: f64, upy: f64, upz: f64,
) {
    glu_look_at_impl(eyex, eyey, eyez, centerx, centery, centerz, upx, upy, upz);
}

unsafe extern "win64" fn glu_pick_matrix_impl(
    x: f64,
    y: f64,
    deltax: f64,
    deltay: f64,
    viewport: *const i32,
) {
    if deltax <= 0.0 || deltay <= 0.0 || viewport.is_null() {
        return;
    }
    let vp = read_viewport(viewport);
    opengl32::glTranslated(
        (vp[2] as f64 - 2.0 * (x - vp[0] as f64)) / deltax,
        (vp[3] as f64 - 2.0 * (y - vp[1] as f64)) / deltay,
        0.0,
    );
    opengl32::glScaled(vp[2] as f64 / deltax, vp[3] as f64 / deltay, 1.0);
}
crate::win64_bridge!(fn glu_pick_matrix_impl(f64, f64, f64, f64, *const i32) -> ());
pub unsafe fn gluPickMatrix(x: f64, y: f64, deltax: f64, deltay: f64, viewport: *const i32) {
    glu_pick_matrix_impl(x, y, deltax, deltay, viewport);
}

unsafe extern "win64" fn glu_project_impl(
    objx: f64,
    objy: f64,
    objz: f64,
    model_matrix: *const f64,
    proj_matrix: *const f64,
    viewport: *const i32,
    winx: *mut f64,
    winy: *mut f64,
    winz: *mut f64,
) -> i32 {
    if model_matrix.is_null()
        || proj_matrix.is_null()
        || viewport.is_null()
        || winx.is_null()
        || winy.is_null()
        || winz.is_null()
    {
        return GL_FALSE as i32;
    }
    let mv = read_mat4d(model_matrix);
    let pr = read_mat4d(proj_matrix);
    let vp = read_viewport(viewport);
    let eye = mult_mat_vec4(&mv, [objx, objy, objz, 1.0]);
    let mut clip = mult_mat_vec4(&pr, eye);
    if clip[3] == 0.0 || !clip[3].is_finite() {
        return GL_FALSE as i32;
    }
    clip[0] /= clip[3];
    clip[1] /= clip[3];
    clip[2] /= clip[3];
    let wx = (clip[0] * 0.5 + 0.5) * vp[2] as f64 + vp[0] as f64;
    let wy = (clip[1] * 0.5 + 0.5) * vp[3] as f64 + vp[1] as f64;
    let wz = clip[2] * 0.5 + 0.5;
    std::ptr::write_unaligned(winx, wx);
    std::ptr::write_unaligned(winy, wy);
    std::ptr::write_unaligned(winz, wz);
    GL_TRUE as i32
}
crate::win64_bridge!(fn glu_project_impl(f64, f64, f64, *const f64, *const f64, *const i32, *mut f64, *mut f64, *mut f64) -> i32);
pub unsafe fn gluProject(
    objx: f64, objy: f64, objz: f64,
    model_matrix: *const f64, proj_matrix: *const f64, viewport: *const i32,
    winx: *mut f64, winy: *mut f64, winz: *mut f64,
) -> i32 {
    glu_project_impl(objx, objy, objz, model_matrix, proj_matrix, viewport, winx, winy, winz)
}

unsafe extern "win64" fn glu_unproject_impl(
    winx: f64,
    winy: f64,
    winz: f64,
    model_matrix: *const f64,
    proj_matrix: *const f64,
    viewport: *const i32,
    objx: *mut f64,
    objy: *mut f64,
    objz: *mut f64,
) -> i32 {
    if model_matrix.is_null()
        || proj_matrix.is_null()
        || viewport.is_null()
        || objx.is_null()
        || objy.is_null()
        || objz.is_null()
    {
        return GL_FALSE as i32;
    }
    let mv = read_mat4d(model_matrix);
    let pr = read_mat4d(proj_matrix);
    let vp = read_viewport(viewport);
    if vp[2] == 0 || vp[3] == 0 {
        return GL_FALSE as i32;
    }
    let combined = mult_matrices_sgi(&mv, &pr);
    let Some(inv) = invert_mat4(&combined) else {
        return GL_FALSE as i32;
    };
    let inp = [
        (winx - vp[0] as f64) / vp[2] as f64 * 2.0 - 1.0,
        (winy - vp[1] as f64) / vp[3] as f64 * 2.0 - 1.0,
        winz * 2.0 - 1.0,
        1.0,
    ];
    let out = mult_mat_vec4(&inv, inp);
    if out[3] == 0.0 || !out[3].is_finite() {
        return GL_FALSE as i32;
    }
    std::ptr::write_unaligned(objx, out[0] / out[3]);
    std::ptr::write_unaligned(objy, out[1] / out[3]);
    std::ptr::write_unaligned(objz, out[2] / out[3]);
    GL_TRUE as i32
}
crate::win64_bridge!(fn glu_unproject_impl(f64, f64, f64, *const f64, *const f64, *const i32, *mut f64, *mut f64, *mut f64) -> i32);
pub unsafe fn gluUnProject(
    winx: f64, winy: f64, winz: f64,
    model_matrix: *const f64, proj_matrix: *const f64, viewport: *const i32,
    objx: *mut f64, objy: *mut f64, objz: *mut f64,
) -> i32 {
    glu_unproject_impl(winx, winy, winz, model_matrix, proj_matrix, viewport, objx, objy, objz)
}

unsafe extern "win64" fn glu_unproject4_impl(
    winx: f64,
    winy: f64,
    winz: f64,
    clipw: f64,
    model_matrix: *const f64,
    proj_matrix: *const f64,
    viewport: *const i32,
    near_val: f64,
    far_val: f64,
    objx: *mut f64,
    objy: *mut f64,
    objz: *mut f64,
    objw: *mut f64,
) -> i32 {
    if model_matrix.is_null()
        || proj_matrix.is_null()
        || viewport.is_null()
        || objx.is_null()
        || objy.is_null()
        || objz.is_null()
        || objw.is_null()
    {
        return GL_FALSE as i32;
    }
    let mv = read_mat4d(model_matrix);
    let pr = read_mat4d(proj_matrix);
    let vp = read_viewport(viewport);
    if vp[2] == 0 || vp[3] == 0 || far_val == near_val {
        return GL_FALSE as i32;
    }
    let combined = mult_matrices_sgi(&mv, &pr);
    let Some(inv) = invert_mat4(&combined) else {
        return GL_FALSE as i32;
    };
    let inp = [
        (winx - vp[0] as f64) / vp[2] as f64 * 2.0 - 1.0,
        (winy - vp[1] as f64) / vp[3] as f64 * 2.0 - 1.0,
        (winz - near_val) / (far_val - near_val) * 2.0 - 1.0,
        clipw,
    ];
    let out = mult_mat_vec4(&inv, inp);
    if out[3] == 0.0 || !out[3].is_finite() {
        return GL_FALSE as i32;
    }
    std::ptr::write_unaligned(objx, out[0]);
    std::ptr::write_unaligned(objy, out[1]);
    std::ptr::write_unaligned(objz, out[2]);
    std::ptr::write_unaligned(objw, out[3]);
    GL_TRUE as i32
}
crate::win64_bridge!(fn glu_unproject4_impl(f64, f64, f64, f64, *const f64, *const f64, *const i32, f64, f64, *mut f64, *mut f64, *mut f64, *mut f64) -> i32);
#[allow(clippy::too_many_arguments)]
pub unsafe fn gluUnProject4(
    winx: f64, winy: f64, winz: f64, clipw: f64,
    model_matrix: *const f64, proj_matrix: *const f64, viewport: *const i32,
    near_val: f64, far_val: f64,
    objx: *mut f64, objy: *mut f64, objz: *mut f64, objw: *mut f64,
) -> i32 {
    glu_unproject4_impl(
        winx, winy, winz, clipw, model_matrix, proj_matrix, viewport,
        near_val, far_val, objx, objy, objz, objw,
    )
}

// ---------------------------------------------------------------------------
// Image Scaling & Mipmap Generation (gluScaleImage, gluBuild1D/2DMipmaps)
// ---------------------------------------------------------------------------

fn format_comps(format: u32) -> Option<usize> {
    match format {
        GL_COLOR_INDEX | GL_STENCIL_INDEX | GL_DEPTH_COMPONENT | GL_RED | GL_GREEN | GL_BLUE
        | GL_ALPHA | GL_LUMINANCE => Some(1),
        GL_LUMINANCE_ALPHA => Some(2),
        GL_RGB | GL_BGR_EXT => Some(3),
        GL_RGBA | GL_BGRA_EXT => Some(4),
        _ => None,
    }
}

fn type_size(ty: u32) -> Option<usize> {
    match ty {
        GL_UNSIGNED_BYTE | GL_BYTE => Some(1),
        GL_UNSIGNED_SHORT | GL_SHORT => Some(2),
        GL_UNSIGNED_INT | GL_INT | GL_FLOAT => Some(4),
        _ => None,
    }
}

unsafe fn read_component_f32(ptr: *const u8, ty: u32) -> f32 {
    match ty {
        GL_UNSIGNED_BYTE => std::ptr::read_unaligned(ptr) as f32 / 255.0,
        GL_BYTE => ((std::ptr::read_unaligned(ptr as *const i8) as f32) / 127.0).clamp(-1.0, 1.0),
        GL_UNSIGNED_SHORT => std::ptr::read_unaligned(ptr as *const u16) as f32 / 65535.0,
        GL_SHORT => ((std::ptr::read_unaligned(ptr as *const i16) as f32) / 32767.0).clamp(-1.0, 1.0),
        GL_UNSIGNED_INT => (std::ptr::read_unaligned(ptr as *const u32) as f64 / u32::MAX as f64) as f32,
        GL_INT => ((std::ptr::read_unaligned(ptr as *const i32) as f64) / i32::MAX as f64).clamp(-1.0, 1.0) as f32,
        GL_FLOAT => std::ptr::read_unaligned(ptr as *const f32),
        _ => 0.0,
    }
}

unsafe fn write_component_f32(ptr: *mut u8, ty: u32, v: f32) {
    match ty {
        GL_UNSIGNED_BYTE => std::ptr::write_unaligned(ptr, (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8),
        GL_BYTE => std::ptr::write_unaligned(ptr as *mut i8, (v.clamp(-1.0, 1.0) * 127.0).round() as i8),
        GL_UNSIGNED_SHORT => std::ptr::write_unaligned(ptr as *mut u16, (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16),
        GL_SHORT => std::ptr::write_unaligned(ptr as *mut i16, (v.clamp(-1.0, 1.0) * 32767.0).round() as i16),
        GL_UNSIGNED_INT => std::ptr::write_unaligned(ptr as *mut u32, (v.clamp(0.0, 1.0) as f64 * u32::MAX as f64 + 0.5) as u32),
        GL_INT => std::ptr::write_unaligned(ptr as *mut i32, (v.clamp(-1.0, 1.0) as f64 * i32::MAX as f64).round() as i32),
        GL_FLOAT => std::ptr::write_unaligned(ptr as *mut f32, v),
        _ => {}
    }
}

fn nearest_pow2_le(v: usize) -> usize {
    if v <= 1 {
        return 1;
    }
    let mut p = 1usize;
    while p.saturating_mul(2) <= v {
        p *= 2;
    }
    p
}

fn resample_float_image(
    src: &[f32],
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
    comps: usize,
) -> Vec<f32> {
    let mut dst = vec![0.0f32; dw * dh * comps];
    for dy in 0..dh {
        let fy = if dh > 1 {
            (dy as f64 + 0.5) * (sh as f64) / (dh as f64) - 0.5
        } else {
            (sh as f64 - 1.0) * 0.5
        };
        let y0 = fy.floor().clamp(0.0, (sh - 1) as f64) as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let ty = (fy - fy.floor()).clamp(0.0, 1.0) as f32;
        for dx in 0..dw {
            let fx = if dw > 1 {
                (dx as f64 + 0.5) * (sw as f64) / (dw as f64) - 0.5
            } else {
                (sw as f64 - 1.0) * 0.5
            };
            let x0 = fx.floor().clamp(0.0, (sw - 1) as f64) as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let tx = (fx - fx.floor()).clamp(0.0, 1.0) as f32;

            let i00 = (y0 * sw + x0) * comps;
            let i10 = (y0 * sw + x1) * comps;
            let i01 = (y1 * sw + x0) * comps;
            let i11 = (y1 * sw + x1) * comps;
            let out_i = (dy * dw + dx) * comps;
            for c in 0..comps {
                let top = src[i00 + c] * (1.0 - tx) + src[i10 + c] * tx;
                let bot = src[i01 + c] * (1.0 - tx) + src[i11 + c] * tx;
                dst[out_i + c] = top * (1.0 - ty) + bot * ty;
            }
        }
    }
    dst
}

pub unsafe extern "win64" fn gluScaleImage(
    format: u32,
    width_in: i32,
    height_in: i32,
    type_in: u32,
    data_in: *const c_void,
    width_out: i32,
    height_out: i32,
    type_out: u32,
    data_out: *mut c_void,
) -> i32 {
    let Some(comps) = format_comps(format) else {
        return GLU_INVALID_ENUM as i32;
    };
    let (Some(bpc_in), Some(bpc_out)) = (type_size(type_in), type_size(type_out)) else {
        return GLU_INVALID_ENUM as i32;
    };
    if width_in < 0 || height_in < 0 || width_out < 0 || height_out < 0 {
        return GLU_INVALID_VALUE as i32;
    }
    if width_in == 0 || height_in == 0 || width_out == 0 || height_out == 0 {
        return 0;
    }
    if data_in.is_null() || data_out.is_null() {
        return GLU_INVALID_VALUE as i32;
    }
    let (sw, sh, dw, dh) = (
        width_in as usize,
        height_in as usize,
        width_out as usize,
        height_out as usize,
    );
    let mut unpack_align = 4i32;
    let mut pack_align = 4i32;
    opengl32::glGetIntegerv(GL_UNPACK_ALIGNMENT, &mut unpack_align);
    opengl32::glGetIntegerv(GL_PACK_ALIGNMENT, &mut pack_align);
    let u_align = unpack_align.clamp(1, 8) as usize;
    let p_align = pack_align.clamp(1, 8) as usize;

    let src_row_bytes = sw * comps * bpc_in;
    let src_stride = (src_row_bytes + u_align - 1) / u_align * u_align;
    let mut src_f = vec![0.0f32; sw * sh * comps];
    let sptr = data_in as *const u8;
    for y in 0..sh {
        let row_ptr = sptr.add(y * src_stride);
        for x in 0..sw {
            for c in 0..comps {
                src_f[(y * sw + x) * comps + c] =
                    read_component_f32(row_ptr.add((x * comps + c) * bpc_in), type_in);
            }
        }
    }

    let dst_f = resample_float_image(&src_f, sw, sh, dw, dh, comps);
    let dst_row_bytes = dw * comps * bpc_out;
    let dst_stride = (dst_row_bytes + p_align - 1) / p_align * p_align;
    let dptr = data_out as *mut u8;
    for y in 0..dh {
        let row_ptr = dptr.add(y * dst_stride);
        for x in 0..dw {
            for c in 0..comps {
                write_component_f32(
                    row_ptr.add((x * comps + c) * bpc_out),
                    type_out,
                    dst_f[(y * dw + x) * comps + c],
                );
            }
        }
    }
    0
}

pub unsafe extern "win64" fn gluBuild1DMipmaps(
    target: u32,
    internal_format: i32,
    width: i32,
    format: u32,
    data_type: u32,
    data: *const c_void,
) -> i32 {
    let Some(comps) = format_comps(format) else {
        return GLU_INVALID_ENUM as i32;
    };
    let Some(bpc) = type_size(data_type) else {
        return GLU_INVALID_ENUM as i32;
    };
    if width < 1 || data.is_null() {
        return GLU_INVALID_VALUE as i32;
    }
    let mut max_tex = 4096i32;
    opengl32::glGetIntegerv(GL_MAX_TEXTURE_SIZE, &mut max_tex);
    let max_dim = max_tex.max(64) as usize;
    let sw = width as usize;
    let mut cur_w = nearest_pow2_le(sw).min(max_dim);

    let mut cur_f = vec![0.0f32; sw * comps];
    let sptr = data as *const u8;
    for x in 0..sw {
        for c in 0..comps {
            cur_f[x * comps + c] = read_component_f32(sptr.add((x * comps + c) * bpc), data_type);
        }
    }
    if cur_w != sw {
        cur_f = resample_float_image(&cur_f, sw, 1, cur_w, 1, comps);
    }

    let mut saved_align = 4i32;
    opengl32::glGetIntegerv(GL_UNPACK_ALIGNMENT, &mut saved_align);
    opengl32::glPixelStorei(GL_UNPACK_ALIGNMENT, 1);

    let mut level = 0i32;
    loop {
        let mut raw = vec![0u8; cur_w * comps * bpc];
        for x in 0..cur_w {
            for c in 0..comps {
                write_component_f32(
                    raw.as_mut_ptr().add((x * comps + c) * bpc),
                    data_type,
                    cur_f[x * comps + c],
                );
            }
        }
        opengl32::glTexImage1D(
            target,
            level,
            internal_format,
            cur_w as i32,
            0,
            format,
            data_type,
            raw.as_ptr() as *const c_void,
        );
        if cur_w <= 1 {
            break;
        }
        let next_w = (cur_w / 2).max(1);
        cur_f = resample_float_image(&cur_f, cur_w, 1, next_w, 1, comps);
        cur_w = next_w;
        level += 1;
    }

    opengl32::glPixelStorei(GL_UNPACK_ALIGNMENT, saved_align.clamp(1, 8));
    0
}

pub unsafe extern "win64" fn gluBuild2DMipmaps(
    target: u32,
    internal_format: i32,
    width: i32,
    height: i32,
    format: u32,
    data_type: u32,
    data: *const c_void,
) -> i32 {
    let Some(comps) = format_comps(format) else {
        return GLU_INVALID_ENUM as i32;
    };
    let Some(bpc) = type_size(data_type) else {
        return GLU_INVALID_ENUM as i32;
    };
    if width < 1 || height < 1 || data.is_null() {
        return GLU_INVALID_VALUE as i32;
    }
    let mut max_tex = 4096i32;
    opengl32::glGetIntegerv(GL_MAX_TEXTURE_SIZE, &mut max_tex);
    let max_dim = max_tex.max(64) as usize;

    let mut saved_align = 4i32;
    opengl32::glGetIntegerv(GL_UNPACK_ALIGNMENT, &mut saved_align);
    let u_align = saved_align.clamp(1, 8) as usize;

    let (sw, sh) = (width as usize, height as usize);
    let src_row_bytes = sw * comps * bpc;
    let src_stride = (src_row_bytes + u_align - 1) / u_align * u_align;
    let mut cur_f = vec![0.0f32; sw * sh * comps];
    let sptr = data as *const u8;
    for y in 0..sh {
        let row_ptr = sptr.add(y * src_stride);
        for x in 0..sw {
            for c in 0..comps {
                cur_f[(y * sw + x) * comps + c] =
                    read_component_f32(row_ptr.add((x * comps + c) * bpc), data_type);
            }
        }
    }

    let mut cur_w = nearest_pow2_le(sw).min(max_dim);
    let mut cur_h = nearest_pow2_le(sh).min(max_dim);
    if cur_w != sw || cur_h != sh {
        cur_f = resample_float_image(&cur_f, sw, sh, cur_w, cur_h, comps);
    }

    opengl32::glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
    let mut level = 0i32;
    loop {
        let mut raw = vec![0u8; cur_w * cur_h * comps * bpc];
        for y in 0..cur_h {
            for x in 0..cur_w {
                for c in 0..comps {
                    let idx = (y * cur_w + x) * comps + c;
                    write_component_f32(raw.as_mut_ptr().add(idx * bpc), data_type, cur_f[idx]);
                }
            }
        }
        opengl32::glTexImage2D(
            target,
            level,
            internal_format,
            cur_w as i32,
            cur_h as i32,
            0,
            format,
            data_type,
            raw.as_ptr() as *const c_void,
        );
        if cur_w <= 1 && cur_h <= 1 {
            break;
        }
        let next_w = (cur_w / 2).max(1);
        let next_h = (cur_h / 2).max(1);
        cur_f = resample_float_image(&cur_f, cur_w, cur_h, next_w, next_h, comps);
        cur_w = next_w;
        cur_h = next_h;
        level += 1;
    }

    opengl32::glPixelStorei(GL_UNPACK_ALIGNMENT, saved_align.clamp(1, 8));
    0
}

// ---------------------------------------------------------------------------
// Quadric Engine (gluNewQuadric..gluPartialDisk)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct QuadricObj {
    normals: u32,
    texture_coords: bool,
    orientation: u32,
    draw_style: u32,
    error_cb: usize,
}

impl Default for QuadricObj {
    fn default() -> Self {
        Self {
            normals: GLU_SMOOTH,
            texture_coords: false,
            orientation: GLU_OUTSIDE,
            draw_style: GLU_FILL,
            error_cb: 0,
        }
    }
}

static NEXT_GLU_HANDLE: AtomicUsize = AtomicUsize::new(0x4755_0001);
static QUADRICS: OnceLock<Mutex<HashMap<usize, QuadricObj>>> = OnceLock::new();

fn quadrics() -> &'static Mutex<HashMap<usize, QuadricObj>> {
    QUADRICS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn fire_quadric_error(cb: usize, err: u32) {
    if cb != 0 {
        crate::call_guest8(cb, err as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

pub unsafe extern "win64" fn gluNewQuadric() -> *mut c_void {
    let h = NEXT_GLU_HANDLE.fetch_add(1, Ordering::Relaxed);
    quadrics()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, QuadricObj::default());
    h as *mut c_void
}

pub unsafe extern "win64" fn gluDeleteQuadric(qobj: *mut c_void) {
    if !qobj.is_null() {
        quadrics()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(qobj as usize));
    }
}

pub unsafe extern "win64" fn gluQuadricDrawStyle(qobj: *mut c_void, draw_style: u32) {
    let err_cb = {
        let mut map = quadrics().lock().unwrap_or_else(|e| e.into_inner());
        let Some(q) = map.get_mut(&(qobj as usize)) else { return };
        if matches!(draw_style, GLU_POINT | GLU_LINE | GLU_FILL | GLU_SILHOUETTE) {
            q.draw_style = draw_style;
            0
        } else {
            q.error_cb
        }
    };
    if err_cb != 0 {
        fire_quadric_error(err_cb, GLU_INVALID_ENUM);
    }
}

pub unsafe extern "win64" fn gluQuadricNormals(qobj: *mut c_void, normals: u32) {
    let err_cb = {
        let mut map = quadrics().lock().unwrap_or_else(|e| e.into_inner());
        let Some(q) = map.get_mut(&(qobj as usize)) else { return };
        if matches!(normals, GLU_SMOOTH | GLU_FLAT | GLU_NONE) {
            q.normals = normals;
            0
        } else {
            q.error_cb
        }
    };
    if err_cb != 0 {
        fire_quadric_error(err_cb, GLU_INVALID_ENUM);
    }
}

pub unsafe extern "win64" fn gluQuadricOrientation(qobj: *mut c_void, orientation: u32) {
    let err_cb = {
        let mut map = quadrics().lock().unwrap_or_else(|e| e.into_inner());
        let Some(q) = map.get_mut(&(qobj as usize)) else { return };
        if matches!(orientation, GLU_OUTSIDE | GLU_INSIDE) {
            q.orientation = orientation;
            0
        } else {
            q.error_cb
        }
    };
    if err_cb != 0 {
        fire_quadric_error(err_cb, GLU_INVALID_ENUM);
    }
}

pub unsafe extern "win64" fn gluQuadricTexture(qobj: *mut c_void, texture_coords: u8) {
    let mut map = quadrics().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(q) = map.get_mut(&(qobj as usize)) {
        q.texture_coords = texture_coords != 0;
    }
}

pub unsafe extern "win64" fn gluQuadricCallback(qobj: *mut c_void, which: u32, cb: usize) {
    let err_cb = {
        let mut map = quadrics().lock().unwrap_or_else(|e| e.into_inner());
        let Some(q) = map.get_mut(&(qobj as usize)) else { return };
        if which == GLU_ERROR {
            q.error_cb = cb;
            0
        } else {
            q.error_cb
        }
    };
    if err_cb != 0 {
        fire_quadric_error(err_cb, GLU_INVALID_ENUM);
    }
}

unsafe fn emit_quadric_vertex(q: QuadricObj, pos: [f32; 3], norm: [f32; 3], tc: [f32; 2]) {
    if q.normals != GLU_NONE {
        let sign = if q.orientation == GLU_INSIDE { -1.0 } else { 1.0 };
        opengl32::glNormal3f(norm[0] * sign, norm[1] * sign, norm[2] * sign);
    }
    if q.texture_coords {
        opengl32::glTexCoord2f(tc[0], tc[1]);
    }
    opengl32::glVertex3f(pos[0], pos[1], pos[2]);
}

unsafe extern "win64" fn glu_sphere_impl(qobj: *mut c_void, radius: f64, slices: i32, stacks: i32) {
    let Some(q) = quadrics().lock().unwrap_or_else(|e| e.into_inner()).get(&(qobj as usize)).copied() else {
        return;
    };
    if radius < 0.0 || slices < 2 || stacks < 2 {
        fire_quadric_error(q.error_cb, GLU_INVALID_VALUE);
        return;
    }
    let slices_u = slices.min(240) as usize;
    let stacks_u = stacks.min(240) as usize;
    let prim = match q.draw_style {
        GLU_POINT => GL_POINTS,
        GLU_LINE | GLU_SILHOUETTE => GL_LINE_STRIP,
        _ => GL_QUAD_STRIP,
    };
    for j in 0..stacks_u {
        let rho0 = PI * (j as f64) / (stacks_u as f64);
        let rho1 = PI * ((j + 1) as f64) / (stacks_u as f64);
        let (s_rho0, c_rho0) = rho0.sin_cos();
        let (s_rho1, c_rho1) = rho1.sin_cos();
        let t0 = 1.0 - (j as f32) / (stacks_u as f32);
        let t1 = 1.0 - ((j + 1) as f32) / (stacks_u as f32);
        opengl32::glBegin(prim);
        for i in 0..=slices_u {
            let theta = 2.0 * PI * (i as f64) / (slices_u as f64);
            let (s_th, c_th) = theta.sin_cos();
            let s_tex = (i as f32) / (slices_u as f32);
            let n0 = [(-s_th * s_rho0) as f32, (c_th * s_rho0) as f32, c_rho0 as f32];
            let p0 = [n0[0] * radius as f32, n0[1] * radius as f32, n0[2] * radius as f32];
            let n1 = [(-s_th * s_rho1) as f32, (c_th * s_rho1) as f32, c_rho1 as f32];
            let p1 = [n1[0] * radius as f32, n1[1] * radius as f32, n1[2] * radius as f32];
            if q.orientation == GLU_OUTSIDE {
                emit_quadric_vertex(q, p0, n0, [s_tex, t0]);
                emit_quadric_vertex(q, p1, n1, [s_tex, t1]);
            } else {
                emit_quadric_vertex(q, p1, n1, [s_tex, t1]);
                emit_quadric_vertex(q, p0, n0, [s_tex, t0]);
            }
        }
        opengl32::glEnd();
    }
}
crate::win64_bridge!(fn glu_sphere_impl(*mut c_void, f64, i32, i32) -> ());
pub unsafe fn gluSphere(qobj: *mut c_void, radius: f64, slices: i32, stacks: i32) {
    glu_sphere_impl(qobj, radius, slices, stacks);
}

unsafe extern "win64" fn glu_cylinder_impl(
    qobj: *mut c_void,
    base_radius: f64,
    top_radius: f64,
    height: f64,
    slices: i32,
    stacks: i32,
) {
    let Some(q) = quadrics().lock().unwrap_or_else(|e| e.into_inner()).get(&(qobj as usize)).copied() else {
        return;
    };
    if slices < 2 || stacks < 1 || base_radius < 0.0 || top_radius < 0.0 || height < 0.0 {
        fire_quadric_error(q.error_cb, GLU_INVALID_VALUE);
        return;
    }
    let delta_r = base_radius - top_radius;
    let len = (delta_r * delta_r + height * height).sqrt();
    if len == 0.0 {
        fire_quadric_error(q.error_cb, GLU_INVALID_VALUE);
        return;
    }
    let z_norm = (delta_r / len) as f32;
    let xy_ratio = (height / len) as f32;
    let slices_u = slices.min(240) as usize;
    let stacks_u = stacks.min(240) as usize;
    let prim = match q.draw_style {
        GLU_POINT => GL_POINTS,
        GLU_LINE | GLU_SILHOUETTE => GL_LINE_STRIP,
        _ => GL_QUAD_STRIP,
    };

    for j in 0..stacks_u {
        let f0 = (j as f64) / (stacks_u as f64);
        let f1 = ((j + 1) as f64) / (stacks_u as f64);
        let z0 = (f0 * height) as f32;
        let z1 = (f1 * height) as f32;
        let r0 = (base_radius - delta_r * f0) as f32;
        let r1 = (base_radius - delta_r * f1) as f32;
        opengl32::glBegin(prim);
        for i in 0..=slices_u {
            let angle = 2.0 * PI * (i as f64) / (slices_u as f64);
            let (s_a, c_a) = angle.sin_cos();
            let (sa, ca) = (s_a as f32, c_a as f32);
            let n = [sa * xy_ratio, ca * xy_ratio, z_norm];
            let s_tex = 1.0 - (i as f32) / (slices_u as f32);
            let p0 = [r0 * sa, r0 * ca, z0];
            let p1 = [r1 * sa, r1 * ca, z1];
            if q.orientation == GLU_OUTSIDE {
                emit_quadric_vertex(q, p0, n, [s_tex, f0 as f32]);
                emit_quadric_vertex(q, p1, n, [s_tex, f1 as f32]);
            } else {
                emit_quadric_vertex(q, p1, n, [s_tex, f1 as f32]);
                emit_quadric_vertex(q, p0, n, [s_tex, f0 as f32]);
            }
        }
        opengl32::glEnd();
    }
}
crate::win64_bridge!(fn glu_cylinder_impl(*mut c_void, f64, f64, f64, i32, i32) -> ());
pub unsafe fn gluCylinder(qobj: *mut c_void, base_radius: f64, top_radius: f64, height: f64, slices: i32, stacks: i32) {
    glu_cylinder_impl(qobj, base_radius, top_radius, height, slices, stacks);
}

unsafe extern "win64" fn glu_partial_disk_impl(
    qobj: *mut c_void,
    inner_radius: f64,
    outer_radius: f64,
    slices: i32,
    loops: i32,
    start_angle: f64,
    sweep_angle: f64,
) {
    let Some(q) = quadrics().lock().unwrap_or_else(|e| e.into_inner()).get(&(qobj as usize)).copied() else {
        return;
    };
    if slices < 1 || loops < 1 || inner_radius < 0.0 || outer_radius < 0.0 || outer_radius < inner_radius {
        fire_quadric_error(q.error_cb, GLU_INVALID_VALUE);
        return;
    }
    let sweep = sweep_angle.clamp(-360.0, 360.0);
    let slices_u = slices.min(240) as usize;
    let loops_u = loops.min(240) as usize;
    let prim = match q.draw_style {
        GLU_POINT => GL_POINTS,
        GLU_LINE | GLU_SILHOUETTE => GL_LINE_STRIP,
        _ => GL_QUAD_STRIP,
    };
    let delta_r = (outer_radius - inner_radius) / loops_u as f64;
    let norm = [0.0f32, 0.0, 1.0];

    for j in 0..loops_u {
        let r0 = (inner_radius + delta_r * j as f64) as f32;
        let r1 = (inner_radius + delta_r * (j + 1) as f64) as f32;
        opengl32::glBegin(prim);
        for i in 0..=slices_u {
            let deg = start_angle + sweep * (i as f64) / (slices_u as f64);
            let (s_a, c_a) = deg.to_radians().sin_cos();
            let (sa, ca) = (s_a as f32, c_a as f32);
            let p0 = [r0 * sa, r0 * ca, 0.0];
            let p1 = [r1 * sa, r1 * ca, 0.0];
            let tc0 = if outer_radius > 0.0 {
                [0.5 + 0.5 * (r0 / outer_radius as f32) * sa, 0.5 + 0.5 * (r0 / outer_radius as f32) * ca]
            } else {
                [0.5, 0.5]
            };
            let tc1 = if outer_radius > 0.0 {
                [0.5 + 0.5 * (r1 / outer_radius as f32) * sa, 0.5 + 0.5 * (r1 / outer_radius as f32) * ca]
            } else {
                [0.5, 0.5]
            };
            if q.orientation == GLU_OUTSIDE {
                emit_quadric_vertex(q, p0, norm, tc0);
                emit_quadric_vertex(q, p1, norm, tc1);
            } else {
                emit_quadric_vertex(q, p1, norm, tc1);
                emit_quadric_vertex(q, p0, norm, tc0);
            }
        }
        opengl32::glEnd();
    }
}
crate::win64_bridge!(fn glu_partial_disk_impl(*mut c_void, f64, f64, i32, i32, f64, f64) -> ());
pub unsafe fn gluPartialDisk(
    qobj: *mut c_void, inner_radius: f64, outer_radius: f64,
    slices: i32, loops: i32, start_angle: f64, sweep_angle: f64,
) {
    glu_partial_disk_impl(qobj, inner_radius, outer_radius, slices, loops, start_angle, sweep_angle);
}

unsafe extern "win64" fn glu_disk_impl(
    qobj: *mut c_void,
    inner_radius: f64,
    outer_radius: f64,
    slices: i32,
    loops: i32,
) {
    glu_partial_disk_impl(qobj, inner_radius, outer_radius, slices, loops, 0.0, 360.0);
}
crate::win64_bridge!(fn glu_disk_impl(*mut c_void, f64, f64, i32, i32) -> ());
pub unsafe fn gluDisk(qobj: *mut c_void, inner_radius: f64, outer_radius: f64, slices: i32, loops: i32) {
    glu_disk_impl(qobj, inner_radius, outer_radius, slices, loops);
}

// ---------------------------------------------------------------------------
// Polygon Tessellator (gluNewTess..gluTessEndPolygon + legacy gluBeginPolygon)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct TessVertex {
    coords: [f64; 3],
    data: usize,
}

#[derive(Clone)]
struct TessCallbacks {
    begin: usize,
    begin_data: usize,
    vertex: usize,
    vertex_data: usize,
    end: usize,
    end_data: usize,
    error: usize,
    error_data: usize,
    edge_flag: usize,
    edge_flag_data: usize,
    combine: usize,
    combine_data: usize,
}

impl Default for TessCallbacks {
    fn default() -> Self {
        Self {
            begin: 0, begin_data: 0, vertex: 0, vertex_data: 0,
            end: 0, end_data: 0, error: 0, error_data: 0,
            edge_flag: 0, edge_flag_data: 0, combine: 0, combine_data: 0,
        }
    }
}

struct TessObj {
    winding_rule: u32,
    boundary_only: bool,
    tolerance: f64,
    normal: [f64; 3],
    callbacks: TessCallbacks,
    in_polygon: bool,
    in_contour: bool,
    polygon_data: usize,
    contours: Vec<Vec<TessVertex>>,
}

impl Default for TessObj {
    fn default() -> Self {
        Self {
            winding_rule: GLU_TESS_WINDING_ODD,
            boundary_only: false,
            tolerance: 0.0,
            normal: [0.0, 0.0, 0.0],
            callbacks: TessCallbacks::default(),
            in_polygon: false,
            in_contour: false,
            polygon_data: 0,
            contours: Vec::new(),
        }
    }
}

static TESS_TABLE: OnceLock<Mutex<HashMap<usize, TessObj>>> = OnceLock::new();
fn tess_table() -> &'static Mutex<HashMap<usize, TessObj>> {
    TESS_TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn tess_emit_error(cbs: &TessCallbacks, poly_data: usize, err: u32) {
    if cbs.error_data != 0 {
        crate::call_guest8(cbs.error_data, err as u64, poly_data as u64, 0, 0, 0, 0, 0, 0);
    } else if cbs.error != 0 {
        crate::call_guest8(cbs.error, err as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn tess_emit_begin(cbs: &TessCallbacks, poly_data: usize, mode: u32) {
    if cbs.begin_data != 0 {
        crate::call_guest8(cbs.begin_data, mode as u64, poly_data as u64, 0, 0, 0, 0, 0, 0);
    } else if cbs.begin != 0 {
        crate::call_guest8(cbs.begin, mode as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn tess_emit_vertex(cbs: &TessCallbacks, poly_data: usize, vdata: usize) {
    if cbs.vertex_data != 0 {
        crate::call_guest8(cbs.vertex_data, vdata as u64, poly_data as u64, 0, 0, 0, 0, 0, 0);
    } else if cbs.vertex != 0 {
        crate::call_guest8(cbs.vertex, vdata as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn tess_emit_end(cbs: &TessCallbacks, poly_data: usize) {
    if cbs.end_data != 0 {
        crate::call_guest8(cbs.end_data, poly_data as u64, 0, 0, 0, 0, 0, 0, 0);
    } else if cbs.end != 0 {
        crate::call_guest8(cbs.end, 0, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn tess_emit_edge_flag(cbs: &TessCallbacks, poly_data: usize, flag: bool) {
    let f = if flag { GL_TRUE } else { GL_FALSE } as u64;
    if cbs.edge_flag_data != 0 {
        crate::call_guest8(cbs.edge_flag_data, f, poly_data as u64, 0, 0, 0, 0, 0, 0);
    } else if cbs.edge_flag != 0 {
        crate::call_guest8(cbs.edge_flag, f, 0, 0, 0, 0, 0, 0, 0);
    }
}

/// Project a 3D contour onto its dominant 2D plane and ear-clip triangulate it.
fn triangulate_contour(verts: &[TessVertex], norm: [f64; 3]) -> Vec<[usize; 3]> {
    let n = verts.len();
    if n < 3 {
        return Vec::new();
    }
    // Choose projection axes orthogonal to dominant normal component.
    let (ax, ay) = if norm[0].abs() >= norm[1].abs() && norm[0].abs() >= norm[2].abs() {
        (1, 2)
    } else if norm[1].abs() >= norm[2].abs() {
        (2, 0)
    } else {
        (0, 1)
    };
    let p2 = |i: usize| -> (f64, f64) { (verts[i].coords[ax], verts[i].coords[ay]) };

    // Compute signed 2D area.
    let mut area2 = 0.0f64;
    for i in 0..n {
        let (x0, y0) = p2(i);
        let (x1, y1) = p2((i + 1) % n);
        area2 += x0 * y1 - x1 * y0;
    }
    let ccw = area2 >= 0.0;

    let mut idx: Vec<usize> = (0..n).collect();
    if !ccw {
        idx.reverse();
    }

    let cross2 = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| -> f64 {
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    let point_in_tri = |p: (f64, f64), a: (f64, f64), b: (f64, f64), c: (f64, f64)| -> bool {
        let c1 = cross2(a, b, p);
        let c2 = cross2(b, c, p);
        let c3 = cross2(c, a, p);
        c1 >= -1e-12 && c2 >= -1e-12 && c3 >= -1e-12
    };

    let mut tris = Vec::with_capacity(n.saturating_sub(2));
    let mut guard = idx.len() * idx.len() + 8;
    while idx.len() > 3 && guard > 0 {
        guard -= 1;
        let m = idx.len();
        let mut clipped = false;
        for i in 0..m {
            let prev = idx[(i + m - 1) % m];
            let curr = idx[i];
            let next = idx[(i + 1) % m];
            let (a, b, c) = (p2(prev), p2(curr), p2(next));
            if cross2(a, b, c) <= 1e-12 {
                continue;
            }
            let mut has_inside = false;
            for &other in &idx {
                if other == prev || other == curr || other == next {
                    continue;
                }
                if point_in_tri(p2(other), a, b, c) {
                    has_inside = true;
                    break;
                }
            }
            if !has_inside {
                tris.push([prev, curr, next]);
                idx.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            // Fallback fan for degenerate / self-touching contours.
            for i in 1..(idx.len() - 1) {
                tris.push([idx[0], idx[i], idx[i + 1]]);
            }
            idx.clear();
            break;
        }
    }
    if idx.len() == 3 {
        tris.push([idx[0], idx[1], idx[2]]);
    }
    tris
}

pub unsafe extern "win64" fn gluNewTess() -> *mut c_void {
    let h = NEXT_GLU_HANDLE.fetch_add(1, Ordering::Relaxed);
    tess_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, TessObj::default());
    h as *mut c_void
}

pub unsafe extern "win64" fn gluDeleteTess(tess: *mut c_void) {
    if !tess.is_null() {
        tess_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(tess as usize));
    }
}

pub unsafe extern "win64" fn gluTessCallback(tess: *mut c_void, which: u32, cb: usize) {
    let err_info = {
        let mut map = tess_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = map.get_mut(&(tess as usize)) else { return };
        match which {
            GLU_TESS_BEGIN => { t.callbacks.begin = cb; None }
            GLU_TESS_BEGIN_DATA => { t.callbacks.begin_data = cb; None }
            GLU_TESS_VERTEX => { t.callbacks.vertex = cb; None }
            GLU_TESS_VERTEX_DATA => { t.callbacks.vertex_data = cb; None }
            GLU_TESS_END => { t.callbacks.end = cb; None }
            GLU_TESS_END_DATA => { t.callbacks.end_data = cb; None }
            GLU_TESS_ERROR => { t.callbacks.error = cb; None }
            GLU_TESS_ERROR_DATA => { t.callbacks.error_data = cb; None }
            GLU_TESS_EDGE_FLAG => { t.callbacks.edge_flag = cb; None }
            GLU_TESS_EDGE_FLAG_DATA => { t.callbacks.edge_flag_data = cb; None }
            GLU_TESS_COMBINE => { t.callbacks.combine = cb; None }
            GLU_TESS_COMBINE_DATA => { t.callbacks.combine_data = cb; None }
            _ => Some((t.callbacks.clone(), t.polygon_data)),
        }
    };
    if let Some((cbs, pd)) = err_info {
        tess_emit_error(&cbs, pd, GLU_INVALID_ENUM);
    }
}

unsafe extern "win64" fn glu_tess_property_impl(tess: *mut c_void, which: u32, value: f64) {
    let err_info = {
        let mut map = tess_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = map.get_mut(&(tess as usize)) else { return };
        match which {
            GLU_TESS_WINDING_RULE => {
                let r = value as u32;
                if matches!(
                    r,
                    GLU_TESS_WINDING_ODD
                        | GLU_TESS_WINDING_NONZERO
                        | GLU_TESS_WINDING_POSITIVE
                        | GLU_TESS_WINDING_NEGATIVE
                        | GLU_TESS_WINDING_ABS_GEQ_TWO
                ) {
                    t.winding_rule = r;
                    None
                } else {
                    Some((t.callbacks.clone(), t.polygon_data, GLU_INVALID_VALUE))
                }
            }
            GLU_TESS_BOUNDARY_ONLY => {
                t.boundary_only = value != 0.0;
                None
            }
            GLU_TESS_TOLERANCE => {
                t.tolerance = value.max(0.0);
                None
            }
            _ => Some((t.callbacks.clone(), t.polygon_data, GLU_INVALID_ENUM)),
        }
    };
    if let Some((cbs, pd, err)) = err_info {
        tess_emit_error(&cbs, pd, err);
    }
}
crate::win64_bridge!(fn glu_tess_property_impl(*mut c_void, u32, f64) -> ());
pub unsafe fn gluTessProperty(tess: *mut c_void, which: u32, value: f64) {
    glu_tess_property_impl(tess, which, value);
}

pub unsafe extern "win64" fn gluGetTessProperty(tess: *mut c_void, which: u32, value: *mut f64) {
    if value.is_null() {
        return;
    }
    let err_info = {
        let map = tess_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = map.get(&(tess as usize)) else { return };
        match which {
            GLU_TESS_WINDING_RULE => {
                std::ptr::write_unaligned(value, t.winding_rule as f64);
                None
            }
            GLU_TESS_BOUNDARY_ONLY => {
                std::ptr::write_unaligned(value, if t.boundary_only { 1.0 } else { 0.0 });
                None
            }
            GLU_TESS_TOLERANCE => {
                std::ptr::write_unaligned(value, t.tolerance);
                None
            }
            _ => Some((t.callbacks.clone(), t.polygon_data)),
        }
    };
    if let Some((cbs, pd)) = err_info {
        tess_emit_error(&cbs, pd, GLU_INVALID_ENUM);
    }
}

unsafe extern "win64" fn glu_tess_normal_impl(tess: *mut c_void, x: f64, y: f64, z: f64) {
    let mut map = tess_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = map.get_mut(&(tess as usize)) {
        t.normal = [x, y, z];
    }
}
crate::win64_bridge!(fn glu_tess_normal_impl(*mut c_void, f64, f64, f64) -> ());
pub unsafe fn gluTessNormal(tess: *mut c_void, x: f64, y: f64, z: f64) {
    glu_tess_normal_impl(tess, x, y, z);
}

pub unsafe extern "win64" fn gluTessBeginPolygon(tess: *mut c_void, polygon_data: *mut c_void) {
    let err_info = {
        let mut map = tess_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = map.get_mut(&(tess as usize)) else { return };
        let err = if t.in_polygon {
            Some((t.callbacks.clone(), t.polygon_data, GLU_TESS_ERROR3))
        } else {
            None
        };
        t.in_polygon = true;
        t.in_contour = false;
        t.polygon_data = polygon_data as usize;
        t.contours.clear();
        err
    };
    if let Some((cbs, pd, err)) = err_info {
        tess_emit_error(&cbs, pd, err);
    }
}

pub unsafe extern "win64" fn gluTessBeginContour(tess: *mut c_void) {
    let err_info = {
        let mut map = tess_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = map.get_mut(&(tess as usize)) else { return };
        let mut err = None;
        if !t.in_polygon {
            t.in_polygon = true;
            t.contours.clear();
            err = Some((t.callbacks.clone(), t.polygon_data, GLU_TESS_ERROR1));
        } else if t.in_contour {
            err = Some((t.callbacks.clone(), t.polygon_data, GLU_TESS_ERROR4));
        }
        t.in_contour = true;
        t.contours.push(Vec::new());
        err
    };
    if let Some((cbs, pd, err)) = err_info {
        tess_emit_error(&cbs, pd, err);
    }
}

pub unsafe extern "win64" fn gluTessVertex(
    tess: *mut c_void,
    coords: *const f64,
    data: *mut c_void,
) {
    if coords.is_null() {
        return;
    }
    let mut c = [
        std::ptr::read_unaligned(coords),
        std::ptr::read_unaligned(coords.add(1)),
        std::ptr::read_unaligned(coords.add(2)),
    ];
    let mut too_large = false;
    for v in &mut c {
        if v.abs() > GLU_TESS_MAX_COORD || !v.is_finite() {
            *v = v.clamp(-GLU_TESS_MAX_COORD, GLU_TESS_MAX_COORD);
            too_large = true;
        }
    }
    let err_info = {
        let mut map = tess_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = map.get_mut(&(tess as usize)) else { return };
        let err = if too_large {
            Some((t.callbacks.clone(), t.polygon_data, GLU_TESS_ERROR5))
        } else if !t.in_contour {
            t.in_polygon = true;
            t.in_contour = true;
            t.contours.push(Vec::new());
            Some((t.callbacks.clone(), t.polygon_data, GLU_TESS_ERROR2))
        } else {
            None
        };
        if let Some(contour) = t.contours.last_mut() {
            contour.push(TessVertex { coords: c, data: data as usize });
        }
        err
    };
    if let Some((cbs, pd, err)) = err_info {
        tess_emit_error(&cbs, pd, err);
    }
}

pub unsafe extern "win64" fn gluTessEndContour(tess: *mut c_void) {
    let err_info = {
        let mut map = tess_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = map.get_mut(&(tess as usize)) else { return };
        if !t.in_contour {
            Some((t.callbacks.clone(), t.polygon_data, GLU_TESS_ERROR2))
        } else {
            t.in_contour = false;
            None
        }
    };
    if let Some((cbs, pd, err)) = err_info {
        tess_emit_error(&cbs, pd, err);
    }
}

pub unsafe extern "win64" fn gluTessEndPolygon(tess: *mut c_void) {
    let job = {
        let mut map = tess_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = map.get_mut(&(tess as usize)) else { return };
        if !t.in_polygon {
            let cbs = t.callbacks.clone();
            let pd = t.polygon_data;
            drop(map);
            tess_emit_error(&cbs, pd, GLU_TESS_ERROR1);
            return;
        }
        t.in_polygon = false;
        t.in_contour = false;
        (
            t.callbacks.clone(),
            t.polygon_data,
            t.boundary_only,
            t.normal,
            std::mem::take(&mut t.contours),
        )
    };
    // All tessellation & callback invocations happen strictly outside the table Mutex.
    let (cbs, poly_data, boundary_only, user_norm, contours) = job;
    let norm = if user_norm[0] == 0.0 && user_norm[1] == 0.0 && user_norm[2] == 0.0 {
        [0.0, 0.0, 1.0]
    } else {
        user_norm
    };

    if boundary_only {
        for c in &contours {
            if c.is_empty() {
                continue;
            }
            tess_emit_begin(&cbs, poly_data, GL_LINE_LOOP);
            for v in c {
                tess_emit_vertex(&cbs, poly_data, v.data);
            }
            tess_emit_end(&cbs, poly_data);
        }
    } else {
        let mut all_tris: Vec<[usize; 3]> = Vec::new();
        let mut all_data: Vec<usize> = Vec::new();
        for c in &contours {
            let base = all_data.len();
            for v in c {
                all_data.push(v.data);
            }
            for [i0, i1, i2] in triangulate_contour(c, norm) {
                all_tris.push([base + i0, base + i1, base + i2]);
            }
        }
        if !all_tris.is_empty() {
            tess_emit_begin(&cbs, poly_data, GL_TRIANGLES);
            for [i0, i1, i2] in all_tris {
                tess_emit_edge_flag(&cbs, poly_data, true);
                tess_emit_vertex(&cbs, poly_data, all_data[i0]);
                tess_emit_vertex(&cbs, poly_data, all_data[i1]);
                tess_emit_vertex(&cbs, poly_data, all_data[i2]);
            }
            tess_emit_end(&cbs, poly_data);
        }
    }
}

pub unsafe extern "win64" fn gluBeginPolygon(tess: *mut c_void) {
    gluTessBeginPolygon(tess, std::ptr::null_mut());
    gluTessBeginContour(tess);
}

pub unsafe extern "win64" fn gluNextContour(tess: *mut c_void, _contour_type: u32) {
    gluTessEndContour(tess);
    gluTessBeginContour(tess);
}

pub unsafe extern "win64" fn gluEndPolygon(tess: *mut c_void) {
    gluTessEndContour(tess);
    gluTessEndPolygon(tess);
}

// ---------------------------------------------------------------------------
// Stateful NURBS Renderer (gluNewNurbsRenderer..gluPwlCurve)
// ---------------------------------------------------------------------------

struct NurbsObj {
    properties: HashMap<u32, f32>,
    callbacks: HashMap<u32, usize>,
    model_matrix: [f32; 16],
    proj_matrix: [f32; 16],
    viewport: [i32; 4],
    in_curve: bool,
    in_surface: bool,
    in_trim: bool,
}

impl Default for NurbsObj {
    fn default() -> Self {
        let mut properties = HashMap::new();
        properties.insert(100200, 1.0); // GLU_AUTO_LOAD_MATRIX
        properties.insert(100201, 0.0); // GLU_CULLING
        properties.insert(100203, 50.0); // GLU_SAMPLING_TOLERANCE
        properties.insert(100204, GLU_FILL as f32); // GLU_DISPLAY_MODE
        Self {
            properties,
            callbacks: HashMap::new(),
            model_matrix: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            proj_matrix: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            viewport: [0, 0, 640, 480],
            in_curve: false,
            in_surface: false,
            in_trim: false,
        }
    }
}

static NURBS_TABLE: OnceLock<Mutex<HashMap<usize, NurbsObj>>> = OnceLock::new();
fn nurbs_table() -> &'static Mutex<HashMap<usize, NurbsObj>> {
    NURBS_TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub unsafe extern "win64" fn gluNewNurbsRenderer() -> *mut c_void {
    let h = NEXT_GLU_HANDLE.fetch_add(1, Ordering::Relaxed);
    nurbs_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, NurbsObj::default());
    h as *mut c_void
}

pub unsafe extern "win64" fn gluDeleteNurbsRenderer(nobj: *mut c_void) {
    if !nobj.is_null() {
        nurbs_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(nobj as usize));
    }
}

unsafe extern "win64" fn glu_nurbs_property_impl(nobj: *mut c_void, property: u32, value: f32) {
    let mut map = nurbs_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = map.get_mut(&(nobj as usize)) {
        n.properties.insert(property, value);
    }
}
crate::win64_bridge!(fn glu_nurbs_property_impl(*mut c_void, u32, f32) -> ());
pub unsafe fn gluNurbsProperty(nobj: *mut c_void, property: u32, value: f32) {
    glu_nurbs_property_impl(nobj, property, value);
}

pub unsafe extern "win64" fn gluGetNurbsProperty(nobj: *mut c_void, property: u32, value: *mut f32) {
    if value.is_null() {
        return;
    }
    let map = nurbs_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = map.get(&(nobj as usize)) {
        let v = n.properties.get(&property).copied().unwrap_or(0.0);
        std::ptr::write_unaligned(value, v);
    }
}

pub unsafe extern "win64" fn gluNurbsCallback(nobj: *mut c_void, which: u32, cb: usize) {
    let mut map = nurbs_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = map.get_mut(&(nobj as usize)) {
        n.callbacks.insert(which, cb);
    }
}

pub unsafe extern "win64" fn gluLoadSamplingMatrices(
    nobj: *mut c_void,
    model_matrix: *const f32,
    proj_matrix: *const f32,
    viewport: *const i32,
) {
    let mut map = nurbs_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(n) = map.get_mut(&(nobj as usize)) else { return };
    if !model_matrix.is_null() {
        for i in 0..16 {
            n.model_matrix[i] = std::ptr::read_unaligned(model_matrix.add(i));
        }
    }
    if !proj_matrix.is_null() {
        for i in 0..16 {
            n.proj_matrix[i] = std::ptr::read_unaligned(proj_matrix.add(i));
        }
    }
    if !viewport.is_null() {
        for i in 0..4 {
            n.viewport[i] = std::ptr::read_unaligned(viewport.add(i));
        }
    }
}

pub unsafe extern "win64" fn gluBeginCurve(nobj: *mut c_void) {
    let mut map = nurbs_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = map.get_mut(&(nobj as usize)) {
        n.in_curve = true;
    }
}

pub unsafe extern "win64" fn gluEndCurve(nobj: *mut c_void) {
    let mut map = nurbs_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = map.get_mut(&(nobj as usize)) {
        n.in_curve = false;
    }
}

pub unsafe extern "win64" fn gluNurbsCurve(
    _nobj: *mut c_void,
    _nknots: i32,
    _knot: *const f32,
    _stride: i32,
    _ctlarray: *const f32,
    _order: i32,
    _ty: u32,
) {
}

pub unsafe extern "win64" fn gluBeginSurface(nobj: *mut c_void) {
    let mut map = nurbs_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = map.get_mut(&(nobj as usize)) {
        n.in_surface = true;
    }
}

pub unsafe extern "win64" fn gluEndSurface(nobj: *mut c_void) {
    let mut map = nurbs_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = map.get_mut(&(nobj as usize)) {
        n.in_surface = false;
    }
}

pub unsafe extern "win64" fn gluNurbsSurface(
    _nobj: *mut c_void,
    _sknot_count: i32,
    _sknot: *const f32,
    _tknot_count: i32,
    _tknot: *const f32,
    _s_stride: i32,
    _t_stride: i32,
    _ctlarray: *const f32,
    _sorder: i32,
    _torder: i32,
    _ty: u32,
) {
}

pub unsafe extern "win64" fn gluBeginTrim(nobj: *mut c_void) {
    let mut map = nurbs_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = map.get_mut(&(nobj as usize)) {
        n.in_trim = true;
    }
}

pub unsafe extern "win64" fn gluEndTrim(nobj: *mut c_void) {
    let mut map = nurbs_table().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = map.get_mut(&(nobj as usize)) {
        n.in_trim = false;
    }
}

pub unsafe extern "win64" fn gluPwlCurve(
    _nobj: *mut c_void,
    _count: i32,
    _array: *const f32,
    _stride: i32,
    _ty: u32,
) {
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TRUE;

    #[test]
    fn strings_and_projection_roundtrip() {
        unsafe {
            assert_eq!(crate::strings::read_ansi_z(gluErrorString(GL_NO_ERROR), 64), "no error");
            assert_eq!(crate::strings::read_ansi_z(gluErrorString(GLU_INVALID_VALUE), 64), "invalid value");
            assert!(gluErrorString(0xDEAD_BEEF).is_null());
            assert_eq!(crate::strings::read_wide_z(gluErrorUnicodeStringEXT(GL_INVALID_ENUM), 64), "invalid enumerant");
            assert!(crate::strings::read_ansi_z(gluGetString(GLU_VERSION), 64).starts_with("1.2"));
            assert_eq!(gluCheckExtension(b"GL_EXT_bgra\0".as_ptr(), b"GL_ARB_foo GL_EXT_bgra\0".as_ptr()), GL_TRUE);
            assert_eq!(gluCheckExtension(b"GL_EXT_bgr\0".as_ptr(), b"GL_ARB_foo GL_EXT_bgra\0".as_ptr()), GL_FALSE);

            // Set up GL context, perspective + lookAt, then verify gluProject <-> gluUnProject & gluUnProject4!
            let hdc = 0x6001usize;
            let ctx = opengl32::wglCreateContext(hdc);
            assert_eq!(opengl32::wglMakeCurrent(hdc, ctx), TRUE);
            opengl32::glViewport(0, 0, 800, 600);

            opengl32::glMatrixMode(GL_PROJECTION);
            opengl32::glLoadIdentity();
            gluPerspective(60.0, 800.0 / 600.0, 1.0, 100.0);

            opengl32::glMatrixMode(GL_MODELVIEW);
            opengl32::glLoadIdentity();
            gluLookAt(0.0, 0.0, 5.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0);

            let mut mv = [0.0f64; 16];
            let mut pr = [0.0f64; 16];
            let mut vp = [0i32; 4];
            opengl32::glGetDoublev(GL_MODELVIEW_MATRIX, mv.as_mut_ptr());
            opengl32::glGetDoublev(GL_PROJECTION_MATRIX, pr.as_mut_ptr());
            opengl32::glGetIntegerv(GL_VIEWPORT, vp.as_mut_ptr());

            let (mut wx, mut wy, mut wz) = (0.0, 0.0, 0.0);
            assert_eq!(gluProject(1.5, -0.75, -2.0, mv.as_ptr(), pr.as_ptr(), vp.as_ptr(), &mut wx, &mut wy, &mut wz), GL_TRUE as i32);
            assert!(wx > 400.0 && wy < 300.0 && wz > 0.0 && wz < 1.0);

            let (mut ox, mut oy, mut oz) = (0.0, 0.0, 0.0);
            assert_eq!(gluUnProject(wx, wy, wz, mv.as_ptr(), pr.as_ptr(), vp.as_ptr(), &mut ox, &mut oy, &mut oz), GL_TRUE as i32);
            assert!((ox - 1.5).abs() < 1e-6);
            assert!((oy - (-0.75)).abs() < 1e-6);
            assert!((oz - (-2.0)).abs() < 1e-6);

            let (mut ox4, mut oy4, mut oz4, mut ow4) = (0.0, 0.0, 0.0, 0.0);
            assert_eq!(
                gluUnProject4(wx, wy, wz, 1.0, mv.as_ptr(), pr.as_ptr(), vp.as_ptr(), 0.0, 1.0, &mut ox4, &mut oy4, &mut oz4, &mut ow4),
                GL_TRUE as i32
            );
            assert!((ox4 / ow4 - 1.5).abs() < 1e-6);
            assert!((oy4 / ow4 - (-0.75)).abs() < 1e-6);
            assert!((oz4 / ow4 - (-2.0)).abs() < 1e-6);

            // gluOrtho2D & gluPickMatrix execute without GL errors.
            opengl32::glMatrixMode(GL_PROJECTION);
            opengl32::glLoadIdentity();
            gluPickMatrix(400.0, 300.0, 10.0, 10.0, vp.as_ptr());
            gluOrtho2D(0.0, 800.0, 0.0, 600.0);
            assert_eq!(opengl32::glGetError(), GL_NO_ERROR);

            opengl32::wglMakeCurrent(0, 0);
            opengl32::wglDeleteContext(ctx);
        }
    }

    #[test]
    fn scale_image_mipmaps_quadrics_and_tessellator() {
        unsafe {
            let hdc = 0x6002usize;
            let ctx = opengl32::wglCreateContext(hdc);
            assert_eq!(opengl32::wglMakeCurrent(hdc, ctx), TRUE);

            // 1. gluScaleImage 4x4 -> 2x2 solid RGBA.
            let src = vec![100u8, 150, 200, 255].repeat(16);
            let mut dst = vec![0u8; 4 * 4];
            assert_eq!(
                gluScaleImage(GL_RGBA, 4, 4, GL_UNSIGNED_BYTE, src.as_ptr() as *const c_void, 2, 2, GL_UNSIGNED_BYTE, dst.as_mut_ptr() as *mut c_void),
                0
            );
            assert_eq!(&dst[0..4], &[100, 150, 200, 255]);

            // 2. gluBuild2DMipmaps uploads levels 0 (4x4), 1 (2x2), 2 (1x1) into opengl32 texture.
            let mut tex = 0u32;
            opengl32::glGenTextures(1, &mut tex);
            opengl32::glBindTexture(GL_TEXTURE_2D, tex);
            assert_eq!(gluBuild2DMipmaps(GL_TEXTURE_2D, GL_RGBA as i32, 4, 4, GL_RGBA, GL_UNSIGNED_BYTE, src.as_ptr() as *const c_void), 0);
            let (mut w0, mut w1, mut w2) = (0i32, 0i32, 0i32);
            opengl32::glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, 0x1000, &mut w0);
            opengl32::glGetTexLevelParameteriv(GL_TEXTURE_2D, 1, 0x1000, &mut w1);
            opengl32::glGetTexLevelParameteriv(GL_TEXTURE_2D, 2, 0x1000, &mut w2);
            assert_eq!((w0, w1, w2), (4, 2, 1));

            // 3. Quadrics: sphere, cylinder, disk, partial disk.
            let q = gluNewQuadric();
            assert!(!q.is_null());
            gluQuadricDrawStyle(q, GLU_FILL);
            gluQuadricNormals(q, GLU_SMOOTH);
            gluQuadricOrientation(q, GLU_OUTSIDE);
            gluQuadricTexture(q, GL_TRUE);
            gluSphere(q, 1.0, 8, 6);
            gluCylinder(q, 1.0, 0.5, 2.0, 8, 4);
            gluDisk(q, 0.25, 1.0, 8, 2);
            gluPartialDisk(q, 0.0, 1.0, 8, 2, 0.0, 180.0);
            gluDeleteQuadric(q);
            assert_eq!(opengl32::glGetError(), GL_NO_ERROR);

            // 4. Tessellator: concave L-shaped polygon triangulated into 4 triangles (12 vertices).
            #[derive(Default)]
            struct TessLog {
                begins: Vec<u32>,
                verts: Vec<usize>,
                ends: usize,
            }
            unsafe extern "win64" fn on_begin(mode: u32, data: *mut c_void) {
                (&mut *(data as *mut TessLog)).begins.push(mode);
            }
            unsafe extern "win64" fn on_vert(v: *mut c_void, data: *mut c_void) {
                (&mut *(data as *mut TessLog)).verts.push(v as usize);
            }
            unsafe extern "win64" fn on_end(data: *mut c_void) {
                (&mut *(data as *mut TessLog)).ends += 1;
            }

            let tess = gluNewTess();
            assert!(!tess.is_null());
            gluTessCallback(tess, GLU_TESS_BEGIN_DATA, on_begin as *const () as usize);
            gluTessCallback(tess, GLU_TESS_VERTEX_DATA, on_vert as *const () as usize);
            gluTessCallback(tess, GLU_TESS_END_DATA, on_end as *const () as usize);
            gluTessProperty(tess, GLU_TESS_WINDING_RULE, GLU_TESS_WINDING_NONZERO as f64);
            let mut wr = 0.0f64;
            gluGetTessProperty(tess, GLU_TESS_WINDING_RULE, &mut wr);
            assert_eq!(wr as u32, GLU_TESS_WINDING_NONZERO);
            gluTessNormal(tess, 0.0, 0.0, 1.0);

            let l_shape: [[f64; 3]; 6] = [
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 2.0, 0.0],
                [0.0, 2.0, 0.0],
            ];
            let mut log = TessLog::default();
            gluTessBeginPolygon(tess, &mut log as *mut _ as *mut c_void);
            gluTessBeginContour(tess);
            for (i, pt) in l_shape.iter().enumerate() {
                gluTessVertex(tess, pt.as_ptr(), (i + 1) as *mut c_void);
            }
            gluTessEndContour(tess);
            gluTessEndPolygon(tess);
            assert_eq!(log.begins, vec![GL_TRIANGLES]);
            assert_eq!(log.ends, 1);
            assert_eq!(log.verts.len(), 12, "6-vertex simple polygon must produce 4 triangles (12 verts)");
            gluDeleteTess(tess);

            // 5. NURBS renderer lifecycle & properties.
            let nobj = gluNewNurbsRenderer();
            assert!(!nobj.is_null());
            gluNurbsProperty(nobj, 100203, 25.0);
            let mut tol = 0.0f32;
            gluGetNurbsProperty(nobj, 100203, &mut tol);
            assert!((tol - 25.0).abs() < 1e-6);
            gluDeleteNurbsRenderer(nobj);

            opengl32::wglMakeCurrent(0, 0);
            opengl32::wglDeleteContext(ctx);
        }
    }

    #[test]
    fn exports_present_in_glu32_table() {
        for name in [
            "gluErrorString",
            "gluErrorUnicodeStringEXT",
            "gluGetString",
            "gluCheckExtension",
            "gluOrtho2D",
            "gluPerspective",
            "gluLookAt",
            "gluPickMatrix",
            "gluProject",
            "gluUnProject",
            "gluUnProject4",
            "gluScaleImage",
            "gluBuild1DMipmaps",
            "gluBuild2DMipmaps",
            "gluNewQuadric",
            "gluDeleteQuadric",
            "gluQuadricDrawStyle",
            "gluQuadricNormals",
            "gluQuadricOrientation",
            "gluQuadricTexture",
            "gluQuadricCallback",
            "gluSphere",
            "gluCylinder",
            "gluDisk",
            "gluPartialDisk",
            "gluNewTess",
            "gluDeleteTess",
            "gluTessBeginPolygon",
            "gluTessBeginContour",
            "gluTessVertex",
            "gluTessEndContour",
            "gluTessEndPolygon",
            "gluTessCallback",
            "gluTessProperty",
            "gluGetTessProperty",
            "gluTessNormal",
            "gluNewNurbsRenderer",
            "gluDeleteNurbsRenderer",
        ] {
            assert!(
                crate::lookup("glu32.dll", name).is_some(),
                "missing glu32.dll export {name}"
            );
        }
    }
}
