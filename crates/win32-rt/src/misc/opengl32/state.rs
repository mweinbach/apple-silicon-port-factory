// Ported from Wine 11.23 dlls/opengl32/ (LGPL-2.1-or-later)
//! OpenGL 1.1 software state machine, column-major matrix stacks, texture &
//! display-list stores, WGL context/pixel-format management, and optional
//! macOS `OpenGL.framework` dylib probe.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// OpenGL 1.1 & WGL Constants
// ---------------------------------------------------------------------------

pub const GL_FALSE: u8 = 0;
pub const GL_TRUE: u8 = 1;

// Errors
pub const GL_NO_ERROR: u32 = 0;
pub const GL_INVALID_ENUM: u32 = 0x0500;
pub const GL_INVALID_VALUE: u32 = 0x0501;
pub const GL_INVALID_OPERATION: u32 = 0x0502;
pub const GL_STACK_OVERFLOW: u32 = 0x0503;
pub const GL_STACK_UNDERFLOW: u32 = 0x0504;
pub const GL_OUT_OF_MEMORY: u32 = 0x0505;

// Strings
pub const GL_VENDOR: u32 = 0x1F00;
pub const GL_RENDERER: u32 = 0x1F01;
pub const GL_VERSION: u32 = 0x1F02;
pub const GL_EXTENSIONS: u32 = 0x1F03;

// Primitives
pub const GL_POINTS: u32 = 0x0000;
pub const GL_LINES: u32 = 0x0001;
pub const GL_LINE_LOOP: u32 = 0x0002;
pub const GL_LINE_STRIP: u32 = 0x0003;
pub const GL_TRIANGLES: u32 = 0x0004;
pub const GL_TRIANGLE_STRIP: u32 = 0x0005;
pub const GL_TRIANGLE_FAN: u32 = 0x0006;
pub const GL_QUADS: u32 = 0x0007;
pub const GL_QUAD_STRIP: u32 = 0x0008;
pub const GL_POLYGON: u32 = 0x0009;

// Clear buffer bits
pub const GL_DEPTH_BUFFER_BIT: u32 = 0x0000_0100;
pub const GL_ACCUM_BUFFER_BIT: u32 = 0x0000_0200;
pub const GL_STENCIL_BUFFER_BIT: u32 = 0x0000_0400;
pub const GL_COLOR_BUFFER_BIT: u32 = 0x0000_4000;

// Matrix modes
pub const GL_MODELVIEW: u32 = 0x1700;
pub const GL_PROJECTION: u32 = 0x1701;
pub const GL_TEXTURE: u32 = 0x1702;

// Data types
pub const GL_BYTE: u32 = 0x1400;
pub const GL_UNSIGNED_BYTE: u32 = 0x1401;
pub const GL_SHORT: u32 = 0x1402;
pub const GL_UNSIGNED_SHORT: u32 = 0x1403;
pub const GL_INT: u32 = 0x1404;
pub const GL_UNSIGNED_INT: u32 = 0x1405;
pub const GL_FLOAT: u32 = 0x1406;
pub const GL_DOUBLE: u32 = 0x140A;

// Pixel formats
pub const GL_COLOR_INDEX: u32 = 0x1900;
pub const GL_STENCIL_INDEX: u32 = 0x1901;
pub const GL_DEPTH_COMPONENT: u32 = 0x1902;
pub const GL_RED: u32 = 0x1903;
pub const GL_GREEN: u32 = 0x1904;
pub const GL_BLUE: u32 = 0x1905;
pub const GL_ALPHA: u32 = 0x1906;
pub const GL_RGB: u32 = 0x1907;
pub const GL_RGBA: u32 = 0x1908;
pub const GL_LUMINANCE: u32 = 0x1909;
pub const GL_LUMINANCE_ALPHA: u32 = 0x190A;
pub const GL_BGR_EXT: u32 = 0x80E0;
pub const GL_BGRA_EXT: u32 = 0x80E1;

// Texture targets & params
pub const GL_TEXTURE_1D: u32 = 0x0DE0;
pub const GL_TEXTURE_2D: u32 = 0x0DE1;
pub const GL_PROXY_TEXTURE_1D: u32 = 0x8063;
pub const GL_PROXY_TEXTURE_2D: u32 = 0x8064;
pub const GL_TEXTURE_WIDTH: u32 = 0x1000;
pub const GL_TEXTURE_HEIGHT: u32 = 0x1001;
pub const GL_TEXTURE_INTERNAL_FORMAT: u32 = 0x1003;
pub const GL_TEXTURE_BORDER: u32 = 0x1005;
pub const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
pub const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
pub const GL_TEXTURE_WRAP_S: u32 = 0x2802;
pub const GL_TEXTURE_WRAP_T: u32 = 0x2803;
pub const GL_LINEAR: u32 = 0x2601;
pub const GL_NEAREST_MIPMAP_LINEAR: u32 = 0x2702;
pub const GL_REPEAT: u32 = 0x2901;

// Pixel store
pub const GL_UNPACK_SWAP_BYTES: u32 = 0x0CF0;
pub const GL_UNPACK_LSB_FIRST: u32 = 0x0CF1;
pub const GL_UNPACK_ROW_LENGTH: u32 = 0x0CF2;
pub const GL_UNPACK_SKIP_ROWS: u32 = 0x0CF3;
pub const GL_UNPACK_SKIP_PIXELS: u32 = 0x0CF4;
pub const GL_UNPACK_ALIGNMENT: u32 = 0x0CF5;
pub const GL_PACK_SWAP_BYTES: u32 = 0x0D00;
pub const GL_PACK_LSB_FIRST: u32 = 0x0D01;
pub const GL_PACK_ROW_LENGTH: u32 = 0x0D02;
pub const GL_PACK_SKIP_ROWS: u32 = 0x0D03;
pub const GL_PACK_SKIP_PIXELS: u32 = 0x0D04;
pub const GL_PACK_ALIGNMENT: u32 = 0x0D05;

// Get pnames
pub const GL_CURRENT_COLOR: u32 = 0x0B00;
pub const GL_CURRENT_NORMAL: u32 = 0x0B02;
pub const GL_CURRENT_TEXTURE_COORDS: u32 = 0x0B03;
pub const GL_POINT_SIZE: u32 = 0x0B11;
pub const GL_LINE_WIDTH: u32 = 0x0B21;
pub const GL_POLYGON_MODE: u32 = 0x0B40;
pub const GL_CULL_FACE: u32 = 0x0B44;
pub const GL_CULL_FACE_MODE: u32 = 0x0B45;
pub const GL_FRONT_FACE: u32 = 0x0B46;
pub const GL_SHADE_MODEL: u32 = 0x0B54;
pub const GL_DEPTH_RANGE: u32 = 0x0B70;
pub const GL_DEPTH_TEST: u32 = 0x0B71;
pub const GL_DEPTH_WRITEMASK: u32 = 0x0B72;
pub const GL_DEPTH_CLEAR_VALUE: u32 = 0x0B73;
pub const GL_DEPTH_FUNC: u32 = 0x0B74;
pub const GL_STENCIL_TEST: u32 = 0x0B90;
pub const GL_STENCIL_CLEAR_VALUE: u32 = 0x0B91;
pub const GL_STENCIL_FUNC: u32 = 0x0B92;
pub const GL_STENCIL_VALUE_MASK: u32 = 0x0B93;
pub const GL_STENCIL_REF: u32 = 0x0B97;
pub const GL_STENCIL_WRITEMASK: u32 = 0x0B98;
pub const GL_MATRIX_MODE: u32 = 0x0BA0;
pub const GL_VIEWPORT: u32 = 0x0BA2;
pub const GL_MODELVIEW_STACK_DEPTH: u32 = 0x0BA3;
pub const GL_PROJECTION_STACK_DEPTH: u32 = 0x0BA4;
pub const GL_TEXTURE_STACK_DEPTH: u32 = 0x0BA5;
pub const GL_MODELVIEW_MATRIX: u32 = 0x0BA6;
pub const GL_PROJECTION_MATRIX: u32 = 0x0BA7;
pub const GL_TEXTURE_MATRIX: u32 = 0x0BA8;
pub const GL_ALPHA_TEST: u32 = 0x0BC0;
pub const GL_ALPHA_TEST_FUNC: u32 = 0x0BC1;
pub const GL_ALPHA_TEST_REF: u32 = 0x0BC2;
pub const GL_BLEND: u32 = 0x0BE2;
pub const GL_BLEND_DST: u32 = 0x0BE0;
pub const GL_BLEND_SRC: u32 = 0x0BE1;
pub const GL_SCISSOR_BOX: u32 = 0x0C10;
pub const GL_SCISSOR_TEST: u32 = 0x0C11;
pub const GL_COLOR_CLEAR_VALUE: u32 = 0x0C22;
pub const GL_COLOR_WRITEMASK: u32 = 0x0C23;
pub const GL_DRAW_BUFFER: u32 = 0x0C01;
pub const GL_READ_BUFFER: u32 = 0x0C02;
pub const GL_DOUBLEBUFFER: u32 = 0x0C32;
pub const GL_MAX_LIGHTS: u32 = 0x0D31;
pub const GL_MAX_CLIP_PLANES: u32 = 0x0D32;
pub const GL_MAX_TEXTURE_SIZE: u32 = 0x0D33;
pub const GL_MAX_MODELVIEW_STACK_DEPTH: u32 = 0x0D36;
pub const GL_MAX_PROJECTION_STACK_DEPTH: u32 = 0x0D38;
pub const GL_MAX_TEXTURE_STACK_DEPTH: u32 = 0x0D39;
pub const GL_MAX_VIEWPORT_DIMS: u32 = 0x0D3A;
pub const GL_RED_BITS: u32 = 0x0D52;
pub const GL_GREEN_BITS: u32 = 0x0D53;
pub const GL_BLUE_BITS: u32 = 0x0D54;
pub const GL_ALPHA_BITS: u32 = 0x0D55;
pub const GL_DEPTH_BITS: u32 = 0x0D56;
pub const GL_STENCIL_BITS: u32 = 0x0D57;
pub const GL_TEXTURE_BINDING_1D: u32 = 0x8068;
pub const GL_TEXTURE_BINDING_2D: u32 = 0x8069;
pub const GL_VERTEX_ARRAY: u32 = 0x8074;
pub const GL_NORMAL_ARRAY: u32 = 0x8075;
pub const GL_COLOR_ARRAY: u32 = 0x8076;
pub const GL_TEXTURE_COORD_ARRAY: u32 = 0x8078;
pub const GL_VERTEX_ARRAY_POINTER: u32 = 0x808E;
pub const GL_NORMAL_ARRAY_POINTER: u32 = 0x808F;
pub const GL_COLOR_ARRAY_POINTER: u32 = 0x8090;
pub const GL_INDEX_ARRAY_POINTER: u32 = 0x8091;
pub const GL_TEXTURE_COORD_ARRAY_POINTER: u32 = 0x8092;
pub const GL_EDGE_FLAG_ARRAY_POINTER: u32 = 0x8093;
pub const GL_RENDER: u32 = 0x1C00;
pub const GL_FEEDBACK: u32 = 0x1C01;
pub const GL_SELECT: u32 = 0x1C02;
pub const GL_RENDER_MODE: u32 = 0x0C40;

// Misc defaults
pub const GL_LESS: u32 = 0x0201;
pub const GL_ALWAYS: u32 = 0x0207;
pub const GL_ONE: u32 = 1;
pub const GL_ZERO: u32 = 0;
pub const GL_BACK: u32 = 0x0405;
pub const GL_FRONT: u32 = 0x0404;
pub const GL_FRONT_AND_BACK: u32 = 0x0408;
pub const GL_CCW: u32 = 0x0901;
pub const GL_FILL: u32 = 0x1B02;
pub const GL_SMOOTH: u32 = 0x1D01;
pub const GL_KEEP: u32 = 0x1E00;
pub const GL_COPY: u32 = 0x1503;

pub const MAX_TEXTURE_SIZE: i32 = 4096;
pub const MAX_MODELVIEW_STACK: usize = 32;
pub const MAX_PROJECTION_STACK: usize = 16;
pub const MAX_TEXTURE_STACK: usize = 16;
pub const MAX_ATTRIB_STACK: usize = 16;
const MAX_FB_DIM: usize = 4096;

// Pixel Format Descriptor flags (<wingdi.h>)
pub const PFD_DOUBLEBUFFER: u32 = 0x0000_0001;
pub const PFD_DRAW_TO_WINDOW: u32 = 0x0000_0004;
pub const PFD_DRAW_TO_BITMAP: u32 = 0x0000_0008;
pub const PFD_SUPPORT_GDI: u32 = 0x0000_0010;
pub const PFD_SUPPORT_OPENGL: u32 = 0x0000_0020;
pub const PFD_TYPE_RGBA: u8 = 0;
pub const PFD_MAIN_PLANE: u8 = 0;

// WGL_ARB_pixel_format attributes
pub const WGL_NUMBER_PIXEL_FORMATS_ARB: i32 = 0x2000;
pub const WGL_DRAW_TO_WINDOW_ARB: i32 = 0x2001;
pub const WGL_SUPPORT_OPENGL_ARB: i32 = 0x2010;
pub const WGL_DOUBLE_BUFFER_ARB: i32 = 0x2011;
pub const WGL_PIXEL_TYPE_ARB: i32 = 0x2013;
pub const WGL_COLOR_BITS_ARB: i32 = 0x2014;
pub const WGL_RED_BITS_ARB: i32 = 0x2015;
pub const WGL_GREEN_BITS_ARB: i32 = 0x2017;
pub const WGL_BLUE_BITS_ARB: i32 = 0x2019;
pub const WGL_ALPHA_BITS_ARB: i32 = 0x201B;
pub const WGL_DEPTH_BITS_ARB: i32 = 0x2022;
pub const WGL_STENCIL_BITS_ARB: i32 = 0x2023;
pub const WGL_ACCELERATION_ARB: i32 = 0x2003;
pub const WGL_FULL_ACCELERATION_ARB: i32 = 0x2027;
pub const WGL_TYPE_RGBA_ARB: i32 = 0x202B;

// ---------------------------------------------------------------------------
// Win64 WGL ABI Structs (<wingdi.h>)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PIXELFORMATDESCRIPTOR {
    pub n_size: u16,
    pub n_version: u16,
    pub dw_flags: u32,
    pub i_pixel_type: u8,
    pub c_color_bits: u8,
    pub c_red_bits: u8,
    pub c_red_shift: u8,
    pub c_green_bits: u8,
    pub c_green_shift: u8,
    pub c_blue_bits: u8,
    pub c_blue_shift: u8,
    pub c_alpha_bits: u8,
    pub c_alpha_shift: u8,
    pub c_accum_bits: u8,
    pub c_accum_red_bits: u8,
    pub c_accum_green_bits: u8,
    pub c_accum_blue_bits: u8,
    pub c_accum_alpha_bits: u8,
    pub c_depth_bits: u8,
    pub c_stencil_bits: u8,
    pub c_aux_buffers: u8,
    pub i_layer_type: u8,
    pub b_reserved: u8,
    pub dw_layer_mask: u32,
    pub dw_visible_mask: u32,
    pub dw_damage_mask: u32,
}
const _: () = assert!(std::mem::size_of::<PIXELFORMATDESCRIPTOR>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LAYERPLANEDESCRIPTOR {
    pub n_size: u16,
    pub n_version: u16,
    pub dw_flags: u32,
    pub i_pixel_type: u8,
    pub c_color_bits: u8,
    pub c_red_bits: u8,
    pub c_red_shift: u8,
    pub c_green_bits: u8,
    pub c_green_shift: u8,
    pub c_blue_bits: u8,
    pub c_blue_shift: u8,
    pub c_alpha_bits: u8,
    pub c_alpha_shift: u8,
    pub c_accum_bits: u8,
    pub c_accum_red_bits: u8,
    pub c_accum_green_bits: u8,
    pub c_accum_blue_bits: u8,
    pub c_accum_alpha_bits: u8,
    pub c_depth_bits: u8,
    pub c_stencil_bits: u8,
    pub c_aux_buffers: u8,
    pub i_layer_plane: u8,
    pub b_reserved: u8,
    pub cr_transparent: u32,
}
const _: () = assert!(std::mem::size_of::<LAYERPLANEDESCRIPTOR>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GLYPHMETRICSFLOAT {
    pub black_box_x: f32,
    pub black_box_y: f32,
    pub glyph_origin_x: f32,
    pub glyph_origin_y: f32,
    pub cell_inc_x: f32,
    pub cell_inc_y: f32,
}
const _: () = assert!(std::mem::size_of::<GLYPHMETRICSFLOAT>() == 24);

pub const fn make_pfd(
    double_buf: bool,
    alpha: u8,
    depth: u8,
    stencil: u8,
) -> PIXELFORMATDESCRIPTOR {
    let mut flags = PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL;
    if double_buf {
        flags |= PFD_DOUBLEBUFFER;
    } else {
        flags |= PFD_DRAW_TO_BITMAP | PFD_SUPPORT_GDI;
    }
    PIXELFORMATDESCRIPTOR {
        n_size: 40,
        n_version: 1,
        dw_flags: flags,
        i_pixel_type: PFD_TYPE_RGBA,
        c_color_bits: if alpha > 0 { 32 } else { 24 },
        c_red_bits: 8,
        c_red_shift: 0,
        c_green_bits: 8,
        c_green_shift: 8,
        c_blue_bits: 8,
        c_blue_shift: 16,
        c_alpha_bits: alpha,
        c_alpha_shift: if alpha > 0 { 24 } else { 0 },
        c_accum_bits: 0,
        c_accum_red_bits: 0,
        c_accum_green_bits: 0,
        c_accum_blue_bits: 0,
        c_accum_alpha_bits: 0,
        c_depth_bits: depth,
        c_stencil_bits: stencil,
        c_aux_buffers: 0,
        i_layer_type: PFD_MAIN_PLANE,
        b_reserved: 0,
        dw_layer_mask: 0,
        dw_visible_mask: 0,
        dw_damage_mask: 0,
    }
}

pub const PIXEL_FORMATS: &[PIXELFORMATDESCRIPTOR] = &[
    make_pfd(true, 8, 24, 8),  // 1: RGBA32, double, D24S8 (default)
    make_pfd(true, 8, 24, 0),  // 2: RGBA32, double, D24
    make_pfd(true, 8, 16, 0),  // 3: RGBA32, double, D16
    make_pfd(true, 8, 0, 0),   // 4: RGBA32, double, no depth
    make_pfd(true, 0, 24, 8),  // 5: RGB24, double, D24S8
    make_pfd(false, 8, 24, 8), // 6: RGBA32, single, D24S8
    make_pfd(false, 8, 24, 0), // 7: RGBA32, single, D24
    make_pfd(false, 0, 16, 0), // 8: RGB24, single, D16
];

pub fn choose_pixel_format_index(want: &PIXELFORMATDESCRIPTOR) -> i32 {
    let want_db = (want.dw_flags & PFD_DOUBLEBUFFER) != 0;
    let mut best_idx = 1i32;
    let mut best_score = i32::MAX;
    for (i, cand) in PIXEL_FORMATS.iter().enumerate() {
        let mut score = 0i32;
        let cand_db = (cand.dw_flags & PFD_DOUBLEBUFFER) != 0;
        if cand_db != want_db {
            score += 1000;
        }
        if want.c_alpha_bits > 0 && cand.c_alpha_bits == 0 {
            score += 200;
        } else {
            score += (cand.c_alpha_bits as i32 - want.c_alpha_bits as i32).abs();
        }
        if want.c_depth_bits > 0 && cand.c_depth_bits < want.c_depth_bits {
            score += 100 + (want.c_depth_bits as i32 - cand.c_depth_bits as i32);
        } else {
            score += (cand.c_depth_bits as i32 - want.c_depth_bits as i32).abs();
        }
        if want.c_stencil_bits > 0 && cand.c_stencil_bits < want.c_stencil_bits {
            score += 100;
        } else {
            score += (cand.c_stencil_bits as i32 - want.c_stencil_bits as i32).abs();
        }
        score += (cand.c_color_bits as i32 - want.c_color_bits as i32).abs();
        if score < best_score {
            best_score = score;
            best_idx = (i + 1) as i32;
        }
    }
    best_idx
}

// ---------------------------------------------------------------------------
// Optional macOS OpenGL.framework dynamic probe (never returns raw C ABI ptrs)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
pub fn macos_opengl_dylib_available() -> bool {
    static HANDLE: OnceLock<usize> = OnceLock::new();
    let h = *HANDLE.get_or_init(|| unsafe {
        let p = libc::dlopen(
            c"/System/Library/Frameworks/OpenGL.framework/OpenGL".as_ptr(),
            libc::RTLD_LAZY | libc::RTLD_LOCAL,
        );
        p as usize
    });
    h != 0
}

#[cfg(not(target_os = "macos"))]
pub fn macos_opengl_dylib_available() -> bool {
    false
}

// ---------------------------------------------------------------------------
// 4x4 Column-Major OpenGL Matrix Math (f64)
// ---------------------------------------------------------------------------

pub type Mat4 = [f64; 16];

pub const MAT4_IDENTITY: Mat4 = [
    1.0, 0.0, 0.0, 0.0, // col 0
    0.0, 1.0, 0.0, 0.0, // col 1
    0.0, 0.0, 1.0, 0.0, // col 2
    0.0, 0.0, 0.0, 1.0, // col 3
];

/// OpenGL column-major matrix multiplication: `out = a * b`.
/// `m[col * 4 + row]`.
pub fn mat4_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut r = [0.0f64; 16];
    for col in 0..4 {
        for row in 0..4 {
            r[col * 4 + row] = a[0 * 4 + row] * b[col * 4 + 0]
                + a[1 * 4 + row] * b[col * 4 + 1]
                + a[2 * 4 + row] * b[col * 4 + 2]
                + a[3 * 4 + row] * b[col * 4 + 3];
        }
    }
    r
}

pub fn mat4_transform_vec4(m: &Mat4, v: [f64; 4]) -> [f64; 4] {
    let mut out = [0.0f64; 4];
    for row in 0..4 {
        out[row] = m[0 * 4 + row] * v[0]
            + m[1 * 4 + row] * v[1]
            + m[2 * 4 + row] * v[2]
            + m[3 * 4 + row] * v[3];
    }
    out
}

pub fn mat4_ortho(l: f64, r: f64, b: f64, t: f64, n: f64, f: f64) -> Option<Mat4> {
    if r == l || t == b || f == n {
        return None;
    }
    let mut m = MAT4_IDENTITY;
    m[0] = 2.0 / (r - l);
    m[5] = 2.0 / (t - b);
    m[10] = -2.0 / (f - n);
    m[12] = -(r + l) / (r - l);
    m[13] = -(t + b) / (t - b);
    m[14] = -(f + n) / (f - n);
    Some(m)
}

pub fn mat4_frustum(l: f64, r: f64, b: f64, t: f64, n: f64, f: f64) -> Option<Mat4> {
    if n <= 0.0 || f <= 0.0 || r == l || t == b || f == n {
        return None;
    }
    let mut m = [0.0f64; 16];
    m[0] = 2.0 * n / (r - l);
    m[5] = 2.0 * n / (t - b);
    m[8] = (r + l) / (r - l);
    m[9] = (t + b) / (t - b);
    m[10] = -(f + n) / (f - n);
    m[11] = -1.0;
    m[14] = -2.0 * f * n / (f - n);
    Some(m)
}

pub fn mat4_translate(x: f64, y: f64, z: f64) -> Mat4 {
    let mut m = MAT4_IDENTITY;
    m[12] = x;
    m[13] = y;
    m[14] = z;
    m
}

pub fn mat4_scale(x: f64, y: f64, z: f64) -> Mat4 {
    let mut m = MAT4_IDENTITY;
    m[0] = x;
    m[5] = y;
    m[10] = z;
    m
}

pub fn mat4_rotate(angle_deg: f64, x: f64, y: f64, z: f64) -> Mat4 {
    let len = (x * x + y * y + z * z).sqrt();
    if len == 0.0 || !len.is_finite() {
        return MAT4_IDENTITY;
    }
    let (ux, uy, uz) = (x / len, y / len, z / len);
    let rad = angle_deg.to_radians();
    let c = rad.cos();
    let s = rad.sin();
    let omc = 1.0 - c;

    [
        ux * ux * omc + c,
        uy * ux * omc + uz * s,
        uz * ux * omc - uy * s,
        0.0,
        ux * uy * omc - uz * s,
        uy * uy * omc + c,
        uz * uy * omc + ux * s,
        0.0,
        ux * uz * omc + uy * s,
        uy * uz * omc - ux * s,
        uz * uz * omc + c,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ]
}

// ---------------------------------------------------------------------------
// Shared Objects (Textures & Display Lists, shareable via wglShareLists)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct TextureLevel {
    pub width: i32,
    pub height: i32,
    pub border: i32,
    pub internal_format: i32,
    pub format: u32,
    pub data_type: u32,
    pub rgba_pixels: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct TextureObj {
    pub target: u32,
    pub levels: HashMap<i32, TextureLevel>,
    pub params_i: HashMap<u32, i32>,
    pub params_f: HashMap<u32, f32>,
    pub priority: f32,
}

impl TextureObj {
    pub fn new(target: u32) -> Self {
        let mut params_i = HashMap::new();
        params_i.insert(GL_TEXTURE_MIN_FILTER, GL_NEAREST_MIPMAP_LINEAR as i32);
        params_i.insert(GL_TEXTURE_MAG_FILTER, GL_LINEAR as i32);
        params_i.insert(GL_TEXTURE_WRAP_S, GL_REPEAT as i32);
        params_i.insert(GL_TEXTURE_WRAP_T, GL_REPEAT as i32);
        Self {
            target,
            levels: HashMap::new(),
            params_i,
            params_f: HashMap::new(),
            priority: 1.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DisplayList {
    pub commands: Vec<ListCommand>,
}

#[derive(Clone, Debug)]
pub enum ListCommand {
    Begin(u32),
    End,
    Vertex([f64; 4]),
    Color([f32; 4]),
    Normal([f32; 3]),
    TexCoord([f64; 4]),
    Enable(u32),
    Disable(u32),
    MatrixMode(u32),
    LoadIdentity,
    LoadMatrix(Mat4),
    MultMatrix(Mat4),
    PushMatrix,
    PopMatrix,
    BindTexture(u32, u32),
    ClearColor([f32; 4]),
    Clear(u32),
    CallList(u32),
}

#[derive(Default)]
pub struct SharedObjects {
    pub gl: super::programmable::Shared,
    pub next_tex_id: u32,
    pub textures: HashMap<u32, TextureObj>,
    pub next_list_id: u32,
    pub lists: HashMap<u32, DisplayList>,
}

impl SharedObjects {
    pub fn new() -> Self {
        Self {
            gl: Default::default(),
            next_tex_id: 1,
            textures: HashMap::new(),
            next_list_id: 1,
            lists: HashMap::new(),
        }
    }

    pub fn gen_textures(&mut self, count: usize) -> Vec<u32> {
        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            while self.next_tex_id == 0 || self.textures.contains_key(&self.next_tex_id) {
                self.next_tex_id = self.next_tex_id.wrapping_add(1).max(1);
            }
            let id = self.next_tex_id;
            self.next_tex_id = self.next_tex_id.wrapping_add(1).max(1);
            self.textures.insert(id, TextureObj::new(0));
            ids.push(id);
        }
        ids
    }

    pub fn gen_lists(&mut self, range: u32) -> u32 {
        if range == 0 {
            return 0;
        }
        let base = self.next_list_id.max(1);
        self.next_list_id = base.saturating_add(range);
        for i in 0..range {
            self.lists
                .entry(base + i)
                .or_insert_with(|| DisplayList { commands: Vec::new() });
        }
        base
    }
}

// ---------------------------------------------------------------------------
// Client Array Descriptors & Software Framebuffer
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub struct ArrayPointer {
    pub size: i32,
    pub data_type: u32,
    pub stride: i32,
    pub ptr: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct VertexRecord {
    pub pos: [f64; 4],
    pub color: [f32; 4],
    pub _normal: [f32; 3],
    pub _texcoord: [f64; 4],
}

#[derive(Clone, Debug)]
pub struct PixelStoreState {
    pub swap_bytes: bool,
    pub lsb_first: bool,
    pub row_length: i32,
    pub skip_rows: i32,
    pub skip_pixels: i32,
    pub alignment: i32,
}

impl Default for PixelStoreState {
    fn default() -> Self {
        Self {
            swap_bytes: false,
            lsb_first: false,
            row_length: 0,
            skip_rows: 0,
            skip_pixels: 0,
            alignment: 4,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AttribSnapshot {
    pub enabled: HashSet<u32>,
    pub clear_color: [f32; 4],
    pub clear_depth: f64,
    pub clear_stencil: i32,
    pub color_mask: [bool; 4],
    pub depth_mask: bool,
    pub depth_func: u32,
    pub depth_range: [f64; 2],
    pub viewport: [i32; 4],
    pub scissor: [i32; 4],
    pub blend_src: u32,
    pub blend_dst: u32,
    pub alpha_func: u32,
    pub alpha_ref: f32,
    pub cull_face: u32,
    pub front_face: u32,
    pub shade_model: u32,
    pub polygon_mode: [u32; 2],
    pub line_width: f32,
    pub point_size: f32,
    pub matrix_mode: u32,
    pub current_color: [f32; 4],
    pub current_normal: [f32; 3],
    pub current_texcoord: [f64; 4],
}

pub struct GlContext {
    pub programmable: Option<Box<super::programmable::State>>,
    pub hdc: usize,
    pub _layer_plane: i32,
    pub pixel_format: i32,
    pub shared: Arc<Mutex<SharedObjects>>,
    pub error: u32,
    pub swap_interval: i32,
    pub swap_count: u64,

    // Matrix stacks
    pub matrix_mode: u32,
    pub modelview_stack: Vec<Mat4>,
    pub projection_stack: Vec<Mat4>,
    pub texture_stack: Vec<Mat4>,

    // Viewport, scissor, framebuffer
    pub viewport: [i32; 4],
    pub scissor: [i32; 4],
    pub depth_range: [f64; 2],
    pub fb_width: usize,
    pub fb_height: usize,
    pub color_buffer: Vec<u8>, // RGBA8, bottom-up (OpenGL origin = bottom-left)
    pub depth_buffer: Vec<f32>,

    // Pipeline state
    pub enabled: HashSet<u32>,
    pub client_enabled: HashSet<u32>,
    pub clear_color: [f32; 4],
    pub clear_depth: f64,
    pub clear_stencil: i32,
    pub clear_index: f32,
    pub clear_accum: [f32; 4],
    pub color_mask: [bool; 4],
    pub depth_mask: bool,
    pub depth_func: u32,
    pub stencil_func: u32,
    pub stencil_ref: i32,
    pub stencil_mask: u32,
    pub stencil_writemask: u32,
    pub stencil_ops: [u32; 3],
    pub blend_src: u32,
    pub blend_dst: u32,
    pub alpha_func: u32,
    pub alpha_ref: f32,
    pub cull_face: u32,
    pub front_face: u32,
    pub shade_model: u32,
    pub polygon_mode: [u32; 2],
    pub polygon_offset: [f32; 2],
    pub line_width: f32,
    pub point_size: f32,
    pub line_stipple: (i32, u16),
    pub logic_op: u32,
    pub draw_buffer: u32,
    pub read_buffer: u32,
    pub hints: HashMap<u32, u32>,

    // Current vertex attributes & immediate mode
    pub current_color: [f32; 4],
    pub current_normal: [f32; 3],
    pub current_texcoord: [f64; 4],
    pub current_raster_pos: [f64; 4],
    pub current_index: f64,
    pub edge_flag: bool,
    pub in_begin: Option<u32>,
    pub immediate_verts: Vec<VertexRecord>,
    pub total_vertices_submitted: u64,

    // Client array pointers
    pub vertex_array: ArrayPointer,
    pub normal_array: ArrayPointer,
    pub color_array: ArrayPointer,
    pub texcoord_array: ArrayPointer,
    pub index_array: ArrayPointer,
    pub edge_flag_array: ArrayPointer,

    // Texture bindings
    pub bound_tex_1d: u32,
    pub bound_tex_2d: u32,
    pub tex_env_i: HashMap<(u32, u32), i32>,
    pub tex_env_f: HashMap<(u32, u32), [f32; 4]>,
    pub tex_gen_i: HashMap<(u32, u32), i32>,
    pub tex_gen_d: HashMap<(u32, u32), [f64; 4]>,

    // Lighting, materials, fog, clip planes
    pub lights: HashMap<(u32, u32), [f32; 4]>,
    pub light_model: HashMap<u32, [f32; 4]>,
    pub materials: HashMap<(u32, u32), [f32; 4]>,
    pub fog_params: HashMap<u32, [f32; 4]>,
    pub clip_planes: HashMap<u32, [f64; 4]>,

    // Pixel store/transfer
    pub pack: PixelStoreState,
    pub unpack: PixelStoreState,
    pub pixel_zoom: [f32; 2],
    pub pixel_transfer: HashMap<u32, f32>,

    // Display lists & selection/feedback
    pub list_base: u32,
    pub compiling_list: Option<(u32, u32, Vec<ListCommand>)>,
    pub render_mode: u32,
    pub name_stack: Vec<u32>,
    pub select_buffer: (usize, i32),
    pub feedback_buffer: (usize, i32, u32),

    // Attribute stacks
    pub attrib_stack: Vec<AttribSnapshot>,
    pub client_attrib_stack: Vec<(HashSet<u32>, PixelStoreState, PixelStoreState)>,
}

fn dc_target_dims(hdc: usize) -> Option<(usize, usize)> {
    match crate::misc::gdi32::dc_present_target(hdc) {
        Some(crate::misc::gdi32::DcPresentTarget::MemoryBitmap { width, height })
        | Some(crate::misc::gdi32::DcPresentTarget::Window { width, height, .. })
            if width > 0 && height > 0 =>
        {
            Some((
                (width as usize).clamp(1, MAX_FB_DIM),
                (height as usize).clamp(1, MAX_FB_DIM),
            ))
        }
        _ => None,
    }
}

impl GlContext {
    pub fn new(hdc: usize, layer_plane: i32, pixel_format: i32) -> Self {
        let (fb_w, fb_h) = dc_target_dims(hdc).unwrap_or((640usize, 480usize));
        Self {
            hdc,
            _layer_plane: layer_plane,
            pixel_format,
            programmable: super::programmable::opted_in().then(|| {
                // A WGL-only process never creates the D3D device that would
                // otherwise register the final device archive flush.
                crate::process::register_exit_hook(
                    d3d12_metal::metal::pipeline::flush_pso_cache_if_initialized,
                );
                Default::default()
            }),
            shared: Arc::new(Mutex::new(SharedObjects::new())),
            error: GL_NO_ERROR,
            swap_interval: 1,
            swap_count: 0,
            matrix_mode: GL_MODELVIEW,
            modelview_stack: vec![MAT4_IDENTITY],
            projection_stack: vec![MAT4_IDENTITY],
            texture_stack: vec![MAT4_IDENTITY],
            viewport: [0, 0, fb_w as i32, fb_h as i32],
            scissor: [0, 0, fb_w as i32, fb_h as i32],
            depth_range: [0.0, 1.0],
            fb_width: fb_w,
            fb_height: fb_h,
            color_buffer: vec![0u8; fb_w * fb_h * 4],
            depth_buffer: vec![1.0f32; fb_w * fb_h],
            enabled: HashSet::new(),
            client_enabled: HashSet::new(),
            clear_color: [0.0, 0.0, 0.0, 0.0],
            clear_depth: 1.0,
            clear_stencil: 0,
            clear_index: 0.0,
            clear_accum: [0.0; 4],
            color_mask: [true; 4],
            depth_mask: true,
            depth_func: GL_LESS,
            stencil_func: GL_ALWAYS,
            stencil_ref: 0,
            stencil_mask: u32::MAX,
            stencil_writemask: u32::MAX,
            stencil_ops: [GL_KEEP; 3],
            blend_src: GL_ONE,
            blend_dst: GL_ZERO,
            alpha_func: GL_ALWAYS,
            alpha_ref: 0.0,
            cull_face: GL_BACK,
            front_face: GL_CCW,
            shade_model: GL_SMOOTH,
            polygon_mode: [GL_FILL, GL_FILL],
            polygon_offset: [0.0, 0.0],
            line_width: 1.0,
            point_size: 1.0,
            line_stipple: (1, 0xFFFF),
            logic_op: GL_COPY,
            draw_buffer: GL_BACK,
            read_buffer: GL_BACK,
            hints: HashMap::new(),
            current_color: [1.0, 1.0, 1.0, 1.0],
            current_normal: [0.0, 0.0, 1.0],
            current_texcoord: [0.0, 0.0, 0.0, 1.0],
            current_raster_pos: [0.0, 0.0, 0.0, 1.0],
            current_index: 1.0,
            edge_flag: true,
            in_begin: None,
            immediate_verts: Vec::new(),
            total_vertices_submitted: 0,
            vertex_array: ArrayPointer::default(),
            normal_array: ArrayPointer::default(),
            color_array: ArrayPointer::default(),
            texcoord_array: ArrayPointer::default(),
            index_array: ArrayPointer::default(),
            edge_flag_array: ArrayPointer::default(),
            bound_tex_1d: 0,
            bound_tex_2d: 0,
            tex_env_i: HashMap::new(),
            tex_env_f: HashMap::new(),
            tex_gen_i: HashMap::new(),
            tex_gen_d: HashMap::new(),
            lights: HashMap::new(),
            light_model: HashMap::new(),
            materials: HashMap::new(),
            fog_params: HashMap::new(),
            clip_planes: HashMap::new(),
            pack: PixelStoreState::default(),
            unpack: PixelStoreState::default(),
            pixel_zoom: [1.0, 1.0],
            pixel_transfer: HashMap::new(),
            list_base: 0,
            compiling_list: None,
            render_mode: GL_RENDER,
            name_stack: Vec::new(),
            select_buffer: (0, 0),
            feedback_buffer: (0, 0, 0),
            attrib_stack: Vec::new(),
            client_attrib_stack: Vec::new(),
        }
    }

    pub fn set_error(&mut self, err: u32) {
        if self.error == GL_NO_ERROR {
            self.error = err;
        }
    }

    pub fn current_stack_mut(&mut self) -> (&mut Vec<Mat4>, usize) {
        match self.matrix_mode {
            GL_PROJECTION => (&mut self.projection_stack, MAX_PROJECTION_STACK),
            GL_TEXTURE => (&mut self.texture_stack, MAX_TEXTURE_STACK),
            _ => (&mut self.modelview_stack, MAX_MODELVIEW_STACK),
        }
    }

    pub fn current_matrix(&self) -> &Mat4 {
        match self.matrix_mode {
            GL_PROJECTION => self.projection_stack.last().unwrap(),
            GL_TEXTURE => self.texture_stack.last().unwrap(),
            _ => self.modelview_stack.last().unwrap(),
        }
    }

    pub fn current_matrix_mut(&mut self) -> &mut Mat4 {
        match self.matrix_mode {
            GL_PROJECTION => self.projection_stack.last_mut().unwrap(),
            GL_TEXTURE => self.texture_stack.last_mut().unwrap(),
            _ => self.modelview_stack.last_mut().unwrap(),
        }
    }

    pub fn ensure_fb_size(&mut self, req_w: usize, req_h: usize) {
        let w = req_w.clamp(1, MAX_FB_DIM);
        let h = req_h.clamp(1, MAX_FB_DIM);
        if w > self.fb_width || h > self.fb_height {
            let nw = self.fb_width.max(w);
            let nh = self.fb_height.max(h);
            self.fb_width = nw;
            self.fb_height = nh;
            self.color_buffer.resize(nw * nh * 4, 0);
            self.depth_buffer.resize(nw * nh, 1.0);
        }
    }

    pub fn resize_fb_exact(&mut self, req_w: usize, req_h: usize) {
        let nw = req_w.clamp(1, MAX_FB_DIM);
        let nh = req_h.clamp(1, MAX_FB_DIM);
        if nw == self.fb_width && nh == self.fb_height {
            return;
        }
        self.fb_width = nw;
        self.fb_height = nh;
        self.color_buffer.clear();
        self.color_buffer.resize(nw * nh * 4, 0);
        self.depth_buffer.clear();
        self.depth_buffer.resize(nw * nh, 1.0);
    }

    /// Flip OpenGL's bottom-up `color_buffer` into a top-down `RGBA8` buffer
    /// suitable for GDI bitmap blits and Metal `CAMetalLayer` presentation.
    pub fn snapshot_top_down_rgba(&self) -> (usize, usize, Vec<u8>) {
        let w = self.fb_width;
        let h = self.fb_height;
        let row_bytes = w * 4;
        let mut top_down = vec![0u8; row_bytes * h];
        for y in 0..h {
            let src_row = (h - 1 - y) * row_bytes;
            let dst_row = y * row_bytes;
            top_down[dst_row..dst_row + row_bytes]
                .copy_from_slice(&self.color_buffer[src_row..src_row + row_bytes]);
        }
        (w, h, top_down)
    }

    pub fn clear_buffers(&mut self, mask: u32) {
        if (mask & !(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT | GL_ACCUM_BUFFER_BIT)) != 0 {
            self.set_error(GL_INVALID_VALUE);
            return;
        }
        let (x0, y0, x1, y1) = if self.enabled.contains(&GL_SCISSOR_TEST) {
            let sx0 = self.scissor[0].max(0) as usize;
            let sy0 = self.scissor[1].max(0) as usize;
            let sx1 = (self.scissor[0].saturating_add(self.scissor[2])).max(0) as usize;
            let sy1 = (self.scissor[1].saturating_add(self.scissor[3])).max(0) as usize;
            (
                sx0.min(self.fb_width),
                sy0.min(self.fb_height),
                sx1.min(self.fb_width),
                sy1.min(self.fb_height),
            )
        } else {
            (0, 0, self.fb_width, self.fb_height)
        };

        if (mask & GL_COLOR_BUFFER_BIT) != 0 {
            let r = (self.clear_color[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let g = (self.clear_color[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let b = (self.clear_color[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let a = (self.clear_color[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let cm = self.color_mask;
            for y in y0..y1 {
                let row = y * self.fb_width * 4;
                for x in x0..x1 {
                    let off = row + x * 4;
                    if cm[0] { self.color_buffer[off] = r; }
                    if cm[1] { self.color_buffer[off + 1] = g; }
                    if cm[2] { self.color_buffer[off + 2] = b; }
                    if cm[3] { self.color_buffer[off + 3] = a; }
                }
            }
        }
        if (mask & GL_DEPTH_BUFFER_BIT) != 0 && self.depth_mask {
            let d = self.clear_depth.clamp(0.0, 1.0) as f32;
            for y in y0..y1 {
                let row = y * self.fb_width;
                for x in x0..x1 {
                    self.depth_buffer[row + x] = d;
                }
            }
        }
    }

    /// Project an object-space vertex through `PROJECTION * MODELVIEW` and viewport,
    /// plotting points/vertices into the software framebuffer so simple draws and
    /// `glReadPixels` produce real output.
    pub fn rasterize_submitted_vertices(&mut self, mode: u32, verts: &[VertexRecord]) {
        if super::programmable::active(self) {
            self.set_error(GL_INVALID_OPERATION);
            return;
        }
        if verts.is_empty() {
            return;
        }
        let mv = *self.modelview_stack.last().unwrap();
        let proj = *self.projection_stack.last().unwrap();
        let mvp = mat4_mul(&proj, &mv);
        let [vx, vy, vw, vh] = self.viewport;
        if vw <= 0 || vh <= 0 {
            return;
        }
        let depth_range = self.depth_range;

        let to_screen = |v: &VertexRecord| -> Option<(f64, f64, f64, [u8; 4])> {
            let clip = mat4_transform_vec4(&mvp, v.pos);
            if clip[3].abs() < 1e-12 {
                return None;
            }
            let ndc_x = clip[0] / clip[3];
            let ndc_y = clip[1] / clip[3];
            let ndc_z = clip[2] / clip[3];
            if !ndc_x.is_finite() || !ndc_y.is_finite() || !ndc_z.is_finite() {
                return None;
            }
            let sx = vx as f64 + (ndc_x * 0.5 + 0.5) * vw as f64;
            let sy = vy as f64 + (ndc_y * 0.5 + 0.5) * vh as f64;
            let sz = depth_range[0] + (ndc_z * 0.5 + 0.5) * (depth_range[1] - depth_range[0]);
            let rgba = [
                (v.color[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
                (v.color[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
                (v.color[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
                (v.color[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
            ];
            Some((sx, sy, sz, rgba))
        };

        match mode {
            GL_TRIANGLES => {
                for tri in verts.chunks_exact(3) {
                    if let (Some(a), Some(b), Some(c)) =
                        (to_screen(&tri[0]), to_screen(&tri[1]), to_screen(&tri[2]))
                    {
                        self.raster_triangle(a, b, c);
                    }
                }
            }
            GL_TRIANGLE_STRIP if verts.len() >= 3 => {
                for i in 0..(verts.len() - 2) {
                    let (i0, i1, i2) = if i % 2 == 0 { (i, i + 1, i + 2) } else { (i + 1, i, i + 2) };
                    if let (Some(a), Some(b), Some(c)) =
                        (to_screen(&verts[i0]), to_screen(&verts[i1]), to_screen(&verts[i2]))
                    {
                        self.raster_triangle(a, b, c);
                    }
                }
            }
            GL_TRIANGLE_FAN | GL_POLYGON if verts.len() >= 3 => {
                if let Some(a) = to_screen(&verts[0]) {
                    for i in 1..(verts.len() - 1) {
                        if let (Some(b), Some(c)) = (to_screen(&verts[i]), to_screen(&verts[i + 1])) {
                            self.raster_triangle(a, b, c);
                        }
                    }
                }
            }
            GL_QUADS => {
                for q in verts.chunks_exact(4) {
                    if let (Some(a), Some(b), Some(c), Some(d)) =
                        (to_screen(&q[0]), to_screen(&q[1]), to_screen(&q[2]), to_screen(&q[3]))
                    {
                        self.raster_triangle(a, b, c);
                        self.raster_triangle(a, c, d);
                    }
                }
            }
            GL_QUAD_STRIP if verts.len() >= 4 => {
                let mut i = 0;
                while i + 3 < verts.len() {
                    if let (Some(a), Some(b), Some(c), Some(d)) = (
                        to_screen(&verts[i]),
                        to_screen(&verts[i + 1]),
                        to_screen(&verts[i + 3]),
                        to_screen(&verts[i + 2]),
                    ) {
                        self.raster_triangle(a, b, c);
                        self.raster_triangle(a, c, d);
                    }
                    i += 2;
                }
            }
            _ => {
                for v in verts {
                    if let Some((sx, sy, sz, rgba)) = to_screen(v) {
                        self.plot_pixel(sx.floor() as i32, sy.floor() as i32, sz as f32, rgba);
                    }
                }
            }
        }
    }

    fn plot_pixel(&mut self, x: i32, y: i32, z: f32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x as usize >= self.fb_width || y as usize >= self.fb_height {
            return;
        }
        if self.enabled.contains(&GL_SCISSOR_TEST) {
            if x < self.scissor[0]
                || y < self.scissor[1]
                || x >= self.scissor[0].saturating_add(self.scissor[2])
                || y >= self.scissor[1].saturating_add(self.scissor[3])
            {
                return;
            }
        }
        let idx = y as usize * self.fb_width + x as usize;
        if self.enabled.contains(&GL_DEPTH_TEST) {
            if z >= self.depth_buffer[idx] {
                return;
            }
            if self.depth_mask {
                self.depth_buffer[idx] = z;
            }
        }
        let off = idx * 4;
        if self.color_mask[0] { self.color_buffer[off] = rgba[0]; }
        if self.color_mask[1] { self.color_buffer[off + 1] = rgba[1]; }
        if self.color_mask[2] { self.color_buffer[off + 2] = rgba[2]; }
        if self.color_mask[3] { self.color_buffer[off + 3] = rgba[3]; }
    }

    fn raster_triangle(
        &mut self,
        a: (f64, f64, f64, [u8; 4]),
        b: (f64, f64, f64, [u8; 4]),
        c: (f64, f64, f64, [u8; 4]),
    ) {
        let min_x = a.0.min(b.0).min(c.0).floor().max(0.0) as i32;
        let max_x = a.0.max(b.0).max(c.0).ceil().min((self.fb_width as i32 - 1) as f64) as i32;
        let min_y = a.1.min(b.1).min(c.1).floor().max(0.0) as i32;
        let max_y = a.1.max(b.1).max(c.1).ceil().min((self.fb_height as i32 - 1) as f64) as i32;
        let area = (b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1);
        if area.abs() < 1e-6 {
            return;
        }
        let inv_area = 1.0 / area;
        for py in min_y..=max_y {
            let cy = py as f64 + 0.5;
            for px in min_x..=max_x {
                let cx = px as f64 + 0.5;
                let w0 = ((b.0 - cx) * (c.1 - cy) - (c.0 - cx) * (b.1 - cy)) * inv_area;
                let w1 = ((c.0 - cx) * (a.1 - cy) - (a.0 - cx) * (c.1 - cy)) * inv_area;
                let w2 = 1.0 - w0 - w1;
                if w0 >= -1e-6 && w1 >= -1e-6 && w2 >= -1e-6 {
                    let z = (w0 * a.2 + w1 * b.2 + w2 * c.2) as f32;
                    let rgba = [
                        (w0 * a.3[0] as f64 + w1 * b.3[0] as f64 + w2 * c.3[0] as f64).clamp(0.0, 255.0) as u8,
                        (w0 * a.3[1] as f64 + w1 * b.3[1] as f64 + w2 * c.3[1] as f64).clamp(0.0, 255.0) as u8,
                        (w0 * a.3[2] as f64 + w1 * b.3[2] as f64 + w2 * c.3[2] as f64).clamp(0.0, 255.0) as u8,
                        (w0 * a.3[3] as f64 + w1 * b.3[3] as f64 + w2 * c.3[3] as f64).clamp(0.0, 255.0) as u8,
                    ];
                    self.plot_pixel(px, py, z, rgba);
                }
            }
        }
    }

    pub fn snapshot_attribs(&self) -> AttribSnapshot {
        AttribSnapshot {
            enabled: self.enabled.clone(),
            clear_color: self.clear_color,
            clear_depth: self.clear_depth,
            clear_stencil: self.clear_stencil,
            color_mask: self.color_mask,
            depth_mask: self.depth_mask,
            depth_func: self.depth_func,
            depth_range: self.depth_range,
            viewport: self.viewport,
            scissor: self.scissor,
            blend_src: self.blend_src,
            blend_dst: self.blend_dst,
            alpha_func: self.alpha_func,
            alpha_ref: self.alpha_ref,
            cull_face: self.cull_face,
            front_face: self.front_face,
            shade_model: self.shade_model,
            polygon_mode: self.polygon_mode,
            line_width: self.line_width,
            point_size: self.point_size,
            matrix_mode: self.matrix_mode,
            current_color: self.current_color,
            current_normal: self.current_normal,
            current_texcoord: self.current_texcoord,
        }
    }

    pub fn restore_attribs(&mut self, s: AttribSnapshot) {
        self.enabled = s.enabled;
        self.clear_color = s.clear_color;
        self.clear_depth = s.clear_depth;
        self.clear_stencil = s.clear_stencil;
        self.color_mask = s.color_mask;
        self.depth_mask = s.depth_mask;
        self.depth_func = s.depth_func;
        self.depth_range = s.depth_range;
        self.viewport = s.viewport;
        self.scissor = s.scissor;
        self.blend_src = s.blend_src;
        self.blend_dst = s.blend_dst;
        self.alpha_func = s.alpha_func;
        self.alpha_ref = s.alpha_ref;
        self.cull_face = s.cull_face;
        self.front_face = s.front_face;
        self.shade_model = s.shade_model;
        self.polygon_mode = s.polygon_mode;
        self.line_width = s.line_width;
        self.point_size = s.point_size;
        self.matrix_mode = s.matrix_mode;
        self.current_color = s.current_color;
        self.current_normal = s.current_normal;
        self.current_texcoord = s.current_texcoord;
    }

    pub fn record_list_cmd(&mut self, cmd: ListCommand) -> bool {
        if let Some((_, mode, ref mut cmds)) = self.compiling_list {
            cmds.push(cmd);
            // GL_COMPILE = 0x1300 (compile only); GL_COMPILE_AND_EXECUTE = 0x1301
            return mode == 0x1300;
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Global WGL Context Table & Thread-Local Current Context
// ---------------------------------------------------------------------------

static NEXT_HGLRC: AtomicUsize = AtomicUsize::new(0x474C_0001);
static CONTEXTS: OnceLock<Mutex<HashMap<usize, Arc<Mutex<GlContext>>>>> = OnceLock::new();
static DC_PIXEL_FORMATS: OnceLock<Mutex<HashMap<usize, i32>>> = OnceLock::new();

pub fn contexts() -> &'static Mutex<HashMap<usize, Arc<Mutex<GlContext>>>> {
    CONTEXTS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn dc_pixel_formats() -> &'static Mutex<HashMap<usize, i32>> {
    DC_PIXEL_FORMATS.get_or_init(|| Mutex::new(HashMap::new()))
}

thread_local! {
    static CURRENT_BINDING: RefCell<(usize, usize)> = const { RefCell::new((0, 0)) };
    static CURRENT_READ_DC: RefCell<usize> = const { RefCell::new(0) };
}

pub fn create_context(hdc: usize, layer_plane: i32) -> usize {
    let pf = dc_pixel_formats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hdc)
        .copied()
        .unwrap_or(1);
    let hglrc = NEXT_HGLRC.fetch_add(1, Ordering::Relaxed);
    let ctx = Arc::new(Mutex::new(GlContext::new(hdc, layer_plane, pf)));
    contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(hglrc, ctx);
    hglrc
}

pub fn delete_context(hglrc: usize) -> bool {
    if hglrc == 0 {
        return false;
    }
    CURRENT_BINDING.with(|b| {
        if b.borrow().1 == hglrc {
            *b.borrow_mut() = (0, 0);
        }
    });
    contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hglrc)
        .is_some()
}

pub fn make_current(hdc: usize, read_hdc: usize, hglrc: usize) -> bool {
    if hglrc == 0 {
        CURRENT_BINDING.with(|b| *b.borrow_mut() = (0, 0));
        CURRENT_READ_DC.with(|r| *r.borrow_mut() = 0);
        return true;
    }
    let ctx = contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hglrc)
        .cloned();
    let Some(ctx) = ctx else {
        return false;
    };
    {
        let mut g = ctx.lock().unwrap_or_else(|e| e.into_inner());
        let hdc_changed = g.hdc != hdc;
        g.hdc = hdc;
        if let Some((tw, th)) = dc_target_dims(hdc) {
            if (hdc_changed || g.swap_count == 0) && (g.fb_width != tw || g.fb_height != th) {
                g.resize_fb_exact(tw, th);
                if g.swap_count == 0 {
                    g.viewport = [0, 0, tw as i32, th as i32];
                    g.scissor = [0, 0, tw as i32, th as i32];
                }
            }
        }
    }
    CURRENT_BINDING.with(|b| *b.borrow_mut() = (hdc, hglrc));
    CURRENT_READ_DC.with(|r| *r.borrow_mut() = if read_hdc != 0 { read_hdc } else { hdc });
    true
}

pub fn context_for_hdc(hdc: usize) -> Option<Arc<Mutex<GlContext>>> {
    if hdc == 0 {
        return None;
    }
    let cur_hglrc = current_hglrc();
    let cur_hdc = current_hdc();
    let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    if cur_hglrc != 0 && cur_hdc == hdc {
        if let Some(ctx) = map.get(&cur_hglrc) {
            return Some(Arc::clone(ctx));
        }
    }
    for ctx in map.values() {
        if ctx.lock().unwrap_or_else(|e| e.into_inner()).hdc == hdc {
            return Some(Arc::clone(ctx));
        }
    }
    None
}

pub fn current_hglrc() -> usize {
    CURRENT_BINDING.with(|b| b.borrow().1)
}

pub fn current_hdc() -> usize {
    CURRENT_BINDING.with(|b| b.borrow().0)
}

pub fn current_read_hdc() -> usize {
    CURRENT_READ_DC.with(|r| *r.borrow())
}

pub fn with_current_ctx<R>(f: impl FnOnce(&mut GlContext) -> R) -> Option<R> {
    let hglrc = current_hglrc();
    if hglrc == 0 {
        return None;
    }
    let ctx = contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hglrc)
        .cloned()?;
    let mut guard = ctx.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

pub fn format_components(format: u32) -> usize {
    match format {
        GL_RED | GL_GREEN | GL_BLUE | GL_ALPHA | GL_LUMINANCE | GL_DEPTH_COMPONENT
        | GL_STENCIL_INDEX | GL_COLOR_INDEX => 1,
        GL_LUMINANCE_ALPHA => 2,
        GL_RGB | GL_BGR_EXT => 3,
        GL_RGBA | GL_BGRA_EXT => 4,
        _ => 4,
    }
}

pub fn type_byte_size(ty: u32) -> usize {
    match ty {
        GL_BYTE | GL_UNSIGNED_BYTE => 1,
        GL_SHORT | GL_UNSIGNED_SHORT => 2,
        GL_INT | GL_UNSIGNED_INT | GL_FLOAT => 4,
        GL_DOUBLE => 8,
        _ => 1,
    }
}
