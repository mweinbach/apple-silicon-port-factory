// Ported from Wine 11.23 dlls/opengl32/ (LGPL-2.1-or-later)
//! `opengl32.dll`: WGL context/pixel-format manager and OpenGL 1.1 runtime.
//!
//! - WGL entry points (`wglCreateContext`, `wglDeleteContext`, `wglMakeCurrent`,
//!   `wglGetCurrentContext`, `wglGetCurrentDC`, `wglGetProcAddress`,
//!   `wglGetDefaultProcAddress`, `wglShareLists`, `wglChoosePixelFormat`,
//!   `wglDescribePixelFormat`, `wglGetPixelFormat`, `wglSetPixelFormat`,
//!   `wglSwapBuffers`, `wglCopyContext`, `wglUseFontBitmapsA/W`,
//!   `wglUseFontOutlinesA/W`, `wglCreateLayerContext`, `wglDescribeLayerPlane`,
//!   `wglSwapLayerBuffers`, `wglGet/Set/RealizeLayerPaletteEntries`) + WGL
//!   ARB/EXT extensions via `wglGetProcAddress`.
//! - OpenGL 1.1 entry points with matrix stacks, state machine,
//!   shared texture & display-list stores, client vertex arrays, immediate-mode
//!   software triangle/quad rasterization, and `glReadPixels`.
//! - ALL floating-point exports (`f32`/`f64`) are marshaled through
//!   `crate::win64_bridge!` + `EXTRA_EXPORTS` for exact ARM64 Win64 XMM ABI.
//! - Optional macOS `OpenGL.framework` dylib availability probe guarded behind
//!   `#[cfg(target_os = "macos")]` (iOS-safe).
//! - Set `PORT_GL_PROGRAMMABLE=1` before creating a context to resolve a
//!   subset of shader procedures through WGL. See `docs/OPENGL_PROGRAMMABLE.md`
//!   for the checked GLSL interface and sealed playback requirements.

mod programmable;
mod state;

use self::state::*;
use crate::types::*;
use std::ffi::c_void;
use std::sync::Arc;

pub use self::state::{
    GLYPHMETRICSFLOAT, LAYERPLANEDESCRIPTOR, PIXELFORMATDESCRIPTOR,
    GL_COLOR_BUFFER_BIT, GL_DEPTH_BUFFER_BIT, GL_DOUBLE, GL_FALSE, GL_FLOAT, GL_INT,
    GL_INVALID_ENUM, GL_INVALID_OPERATION, GL_INVALID_VALUE, GL_MODELVIEW,
    GL_MODELVIEW_MATRIX, GL_NO_ERROR, GL_OUT_OF_MEMORY, GL_PROJECTION, GL_PROJECTION_MATRIX,
    GL_RGBA, GL_RGB, GL_SHORT, GL_STACK_OVERFLOW, GL_STACK_UNDERFLOW, GL_TEXTURE, GL_TEXTURE_1D,
    GL_TEXTURE_2D, GL_TRUE, GL_UNSIGNED_BYTE, GL_UNSIGNED_INT, GL_UNSIGNED_SHORT, GL_VIEWPORT,
    GL_VENDOR, GL_RENDERER, GL_VERSION, GL_EXTENSIONS, GL_TRIANGLES, GL_TRIANGLE_STRIP,
    GL_TRIANGLE_FAN, GL_QUADS, GL_QUAD_STRIP, GL_LINES, GL_LINE_LOOP, GL_LINE_STRIP, GL_POINTS,
    GL_POLYGON, GL_PACK_ALIGNMENT, GL_PACK_ROW_LENGTH, GL_PACK_SKIP_ROWS, GL_PACK_SKIP_PIXELS,
    GL_UNPACK_ALIGNMENT, GL_UNPACK_ROW_LENGTH, GL_UNPACK_SKIP_ROWS, GL_UNPACK_SKIP_PIXELS,
    GL_PACK_SWAP_BYTES, GL_PACK_LSB_FIRST, GL_UNPACK_SWAP_BYTES, GL_UNPACK_LSB_FIRST,
    GL_MAX_TEXTURE_SIZE, GL_BYTE, GL_ALPHA, GL_LUMINANCE, GL_LUMINANCE_ALPHA, GL_RED, GL_GREEN,
    GL_BLUE, GL_BGR_EXT, GL_BGRA_EXT, GL_DEPTH_COMPONENT, GL_STENCIL_INDEX, GL_COLOR_INDEX,
    PFD_DOUBLEBUFFER, PFD_DRAW_TO_WINDOW, PFD_SUPPORT_OPENGL, PFD_TYPE_RGBA,
};

pub static ORDINALS: &[(u16, &str)] = &[];

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    // WGL float exports
    crate::Export { name: "wglUseFontOutlinesA", ptr: crate::Ptr(crate::bridge_entry!(wgl_use_font_outlines_a_impl)) },
    crate::Export { name: "wglUseFontOutlinesW", ptr: crate::Ptr(crate::bridge_entry!(wgl_use_font_outlines_w_impl)) },
    // GL clear / depth / viewport / pipeline float exports
    crate::Export { name: "glAccum", ptr: crate::Ptr(crate::bridge_entry!(gl_accum_impl)) },
    crate::Export { name: "glAlphaFunc", ptr: crate::Ptr(crate::bridge_entry!(gl_alpha_func_impl)) },
    crate::Export { name: "glBitmap", ptr: crate::Ptr(crate::bridge_entry!(gl_bitmap_impl)) },
    crate::Export { name: "glClearAccum", ptr: crate::Ptr(crate::bridge_entry!(gl_clear_accum_impl)) },
    crate::Export { name: "glClearColor", ptr: crate::Ptr(crate::bridge_entry!(gl_clear_color_impl)) },
    crate::Export { name: "glClearDepth", ptr: crate::Ptr(crate::bridge_entry!(gl_clear_depth_impl)) },
    crate::Export { name: "glClearIndex", ptr: crate::Ptr(crate::bridge_entry!(gl_clear_index_impl)) },
    crate::Export { name: "glDepthRange", ptr: crate::Ptr(crate::bridge_entry!(gl_depth_range_impl)) },
    crate::Export { name: "glFogf", ptr: crate::Ptr(crate::bridge_entry!(gl_fogf_impl)) },
    crate::Export { name: "glFrustum", ptr: crate::Ptr(crate::bridge_entry!(gl_frustum_impl)) },
    crate::Export { name: "glIndexd", ptr: crate::Ptr(crate::bridge_entry!(gl_indexd_impl)) },
    crate::Export { name: "glIndexf", ptr: crate::Ptr(crate::bridge_entry!(gl_indexf_impl)) },
    crate::Export { name: "glLightModelf", ptr: crate::Ptr(crate::bridge_entry!(gl_light_modelf_impl)) },
    crate::Export { name: "glLightf", ptr: crate::Ptr(crate::bridge_entry!(gl_lightf_impl)) },
    crate::Export { name: "glLineWidth", ptr: crate::Ptr(crate::bridge_entry!(gl_line_width_impl)) },
    crate::Export { name: "glMaterialf", ptr: crate::Ptr(crate::bridge_entry!(gl_materialf_impl)) },
    crate::Export { name: "glOrtho", ptr: crate::Ptr(crate::bridge_entry!(gl_ortho_impl)) },
    crate::Export { name: "glPassThrough", ptr: crate::Ptr(crate::bridge_entry!(gl_pass_through_impl)) },
    crate::Export { name: "glPixelStoref", ptr: crate::Ptr(crate::bridge_entry!(gl_pixel_storef_impl)) },
    crate::Export { name: "glPixelTransferf", ptr: crate::Ptr(crate::bridge_entry!(gl_pixel_transferf_impl)) },
    crate::Export { name: "glPixelZoom", ptr: crate::Ptr(crate::bridge_entry!(gl_pixel_zoom_impl)) },
    crate::Export { name: "glPointSize", ptr: crate::Ptr(crate::bridge_entry!(gl_point_size_impl)) },
    crate::Export { name: "glPolygonOffset", ptr: crate::Ptr(crate::bridge_entry!(gl_polygon_offset_impl)) },
    crate::Export { name: "glRotated", ptr: crate::Ptr(crate::bridge_entry!(gl_rotated_impl)) },
    crate::Export { name: "glRotatef", ptr: crate::Ptr(crate::bridge_entry!(gl_rotatef_impl)) },
    crate::Export { name: "glScaled", ptr: crate::Ptr(crate::bridge_entry!(gl_scaled_impl)) },
    crate::Export { name: "glScalef", ptr: crate::Ptr(crate::bridge_entry!(gl_scalef_impl)) },
    crate::Export { name: "glTexEnvf", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_envf_impl)) },
    crate::Export { name: "glTexGend", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_gend_impl)) },
    crate::Export { name: "glTexGenf", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_genf_impl)) },
    crate::Export { name: "glTexParameterf", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_parameterf_impl)) },
    crate::Export { name: "glTranslated", ptr: crate::Ptr(crate::bridge_entry!(gl_translated_impl)) },
    crate::Export { name: "glTranslatef", ptr: crate::Ptr(crate::bridge_entry!(gl_translatef_impl)) },
    // Vertex / Color / Normal / TexCoord / RasterPos / Rect / Eval / Map float/double exports
    crate::Export { name: "glColor3d", ptr: crate::Ptr(crate::bridge_entry!(gl_color3d_impl)) },
    crate::Export { name: "glColor3f", ptr: crate::Ptr(crate::bridge_entry!(gl_color3f_impl)) },
    crate::Export { name: "glColor4d", ptr: crate::Ptr(crate::bridge_entry!(gl_color4d_impl)) },
    crate::Export { name: "glColor4f", ptr: crate::Ptr(crate::bridge_entry!(gl_color4f_impl)) },
    crate::Export { name: "glNormal3d", ptr: crate::Ptr(crate::bridge_entry!(gl_normal3d_impl)) },
    crate::Export { name: "glNormal3f", ptr: crate::Ptr(crate::bridge_entry!(gl_normal3f_impl)) },
    crate::Export { name: "glVertex2d", ptr: crate::Ptr(crate::bridge_entry!(gl_vertex2d_impl)) },
    crate::Export { name: "glVertex2f", ptr: crate::Ptr(crate::bridge_entry!(gl_vertex2f_impl)) },
    crate::Export { name: "glVertex3d", ptr: crate::Ptr(crate::bridge_entry!(gl_vertex3d_impl)) },
    crate::Export { name: "glVertex3f", ptr: crate::Ptr(crate::bridge_entry!(gl_vertex3f_impl)) },
    crate::Export { name: "glVertex4d", ptr: crate::Ptr(crate::bridge_entry!(gl_vertex4d_impl)) },
    crate::Export { name: "glVertex4f", ptr: crate::Ptr(crate::bridge_entry!(gl_vertex4f_impl)) },
    crate::Export { name: "glTexCoord1d", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_coord1d_impl)) },
    crate::Export { name: "glTexCoord1f", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_coord1f_impl)) },
    crate::Export { name: "glTexCoord2d", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_coord2d_impl)) },
    crate::Export { name: "glTexCoord2f", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_coord2f_impl)) },
    crate::Export { name: "glTexCoord3d", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_coord3d_impl)) },
    crate::Export { name: "glTexCoord3f", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_coord3f_impl)) },
    crate::Export { name: "glTexCoord4d", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_coord4d_impl)) },
    crate::Export { name: "glTexCoord4f", ptr: crate::Ptr(crate::bridge_entry!(gl_tex_coord4f_impl)) },
    crate::Export { name: "glRasterPos2d", ptr: crate::Ptr(crate::bridge_entry!(gl_raster_pos2d_impl)) },
    crate::Export { name: "glRasterPos2f", ptr: crate::Ptr(crate::bridge_entry!(gl_raster_pos2f_impl)) },
    crate::Export { name: "glRasterPos3d", ptr: crate::Ptr(crate::bridge_entry!(gl_raster_pos3d_impl)) },
    crate::Export { name: "glRasterPos3f", ptr: crate::Ptr(crate::bridge_entry!(gl_raster_pos3f_impl)) },
    crate::Export { name: "glRasterPos4d", ptr: crate::Ptr(crate::bridge_entry!(gl_raster_pos4d_impl)) },
    crate::Export { name: "glRasterPos4f", ptr: crate::Ptr(crate::bridge_entry!(gl_raster_pos4f_impl)) },
    crate::Export { name: "glRectd", ptr: crate::Ptr(crate::bridge_entry!(gl_rectd_impl)) },
    crate::Export { name: "glRectf", ptr: crate::Ptr(crate::bridge_entry!(gl_rectf_impl)) },
    crate::Export { name: "glEvalCoord1d", ptr: crate::Ptr(crate::bridge_entry!(gl_eval_coord1d_impl)) },
    crate::Export { name: "glEvalCoord1f", ptr: crate::Ptr(crate::bridge_entry!(gl_eval_coord1f_impl)) },
    crate::Export { name: "glEvalCoord2d", ptr: crate::Ptr(crate::bridge_entry!(gl_eval_coord2d_impl)) },
    crate::Export { name: "glEvalCoord2f", ptr: crate::Ptr(crate::bridge_entry!(gl_eval_coord2f_impl)) },
    crate::Export { name: "glMap1d", ptr: crate::Ptr(crate::bridge_entry!(gl_map1d_impl)) },
    crate::Export { name: "glMap1f", ptr: crate::Ptr(crate::bridge_entry!(gl_map1f_impl)) },
    crate::Export { name: "glMap2d", ptr: crate::Ptr(crate::bridge_entry!(gl_map2d_impl)) },
    crate::Export { name: "glMap2f", ptr: crate::Ptr(crate::bridge_entry!(gl_map2f_impl)) },
    crate::Export { name: "glMapGrid1d", ptr: crate::Ptr(crate::bridge_entry!(gl_map_grid1d_impl)) },
    crate::Export { name: "glMapGrid1f", ptr: crate::Ptr(crate::bridge_entry!(gl_map_grid1f_impl)) },
    crate::Export { name: "glMapGrid2d", ptr: crate::Ptr(crate::bridge_entry!(gl_map_grid2d_impl)) },
    crate::Export { name: "glMapGrid2f", ptr: crate::Ptr(crate::bridge_entry!(gl_map_grid2f_impl)) },
];

// ---------------------------------------------------------------------------
// Static NUL-terminated OpenGL / WGL Strings
// ---------------------------------------------------------------------------

static VENDOR_STR: &[u8] = b"Apple Silicon Port Factory\0";
static RENDERER_MACOS_STR: &[u8] = b"PortFactory OpenGL 1.1 (macOS Framework Detected)\0";
static RENDERER_SW_STR: &[u8] = b"PortFactory OpenGL 1.1 Software Renderer\0";
static VERSION_STR: &[u8] = b"1.1.0 PortFactory\0";
static EXTENSIONS_STR: &[u8] =
    b"GL_EXT_bgra GL_EXT_texture_edge_clamp GL_ARB_multitexture GL_WIN_swap_hint\0";
static WGL_EXTENSIONS_STR: &[u8] = b"WGL_ARB_extensions_string WGL_EXT_extensions_string WGL_ARB_pixel_format WGL_ARB_create_context WGL_ARB_make_current_read WGL_EXT_swap_control\0";

// ---------------------------------------------------------------------------
// WGL Extension Thunks (resolved via wglGetProcAddress)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn wgl_get_extensions_string_arb(_hdc: usize) -> *const u8 {
    WGL_EXTENSIONS_STR.as_ptr()
}

unsafe extern "win64" fn wgl_get_extensions_string_ext() -> *const u8 {
    WGL_EXTENSIONS_STR.as_ptr()
}

unsafe extern "win64" fn wgl_swap_interval_ext(interval: i32) -> BOOL {
    if interval < 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    with_current_ctx(|ctx| {
        ctx.swap_interval = interval;
    });
    TRUE
}

unsafe extern "win64" fn wgl_get_swap_interval_ext() -> i32 {
    with_current_ctx(|ctx| ctx.swap_interval).unwrap_or(1)
}

unsafe extern "win64" fn wgl_get_current_read_dc_arb() -> usize {
    current_read_hdc()
}

unsafe extern "win64" fn wgl_make_context_current_arb(
    draw_hdc: usize,
    read_hdc: usize,
    hglrc: usize,
) -> BOOL {
    if make_current(draw_hdc, read_hdc, hglrc) {
        TRUE
    } else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

unsafe extern "win64" fn wgl_create_context_attribs_arb(
    hdc: usize,
    share_hglrc: usize,
    attribs: *const i32,
) -> usize {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    let checked = programmable::opted_in();
    if checked {
        if let Err(code) = programmable::context_attributes(attribs) {
            crate::teb::set_last_error(code);
            return 0;
        }
    }
    let hglrc = create_context(hdc, 0);
    if share_hglrc != 0 && wglShareLists(share_hglrc, hglrc) == FALSE && checked {
        delete_context(hglrc);
        return 0;
    }
    hglrc
}

unsafe extern "win64" fn wgl_choose_pixel_format_arb(
    _hdc: usize,
    attrib_i: *const i32,
    _attrib_f: *const f32,
    max_formats: u32,
    formats: *mut i32,
    num_formats: *mut u32,
) -> BOOL {
    if num_formats.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut want = make_pfd(true, 8, 24, 8);
    if !attrib_i.is_null() {
        let mut i = 0usize;
        while i < 128 {
            let k = std::ptr::read_unaligned(attrib_i.add(i));
            if k == 0 {
                break;
            }
            let v = std::ptr::read_unaligned(attrib_i.add(i + 1));
            match k {
                WGL_DOUBLE_BUFFER_ARB => {
                    if v != 0 {
                        want.dw_flags |= PFD_DOUBLEBUFFER;
                    } else {
                        want.dw_flags &= !PFD_DOUBLEBUFFER;
                    }
                }
                WGL_COLOR_BITS_ARB => want.c_color_bits = v.clamp(0, 32) as u8,
                WGL_ALPHA_BITS_ARB => want.c_alpha_bits = v.clamp(0, 8) as u8,
                WGL_DEPTH_BITS_ARB => want.c_depth_bits = v.clamp(0, 32) as u8,
                WGL_STENCIL_BITS_ARB => want.c_stencil_bits = v.clamp(0, 8) as u8,
                _ => {}
            }
            i += 2;
        }
    }
    let best = choose_pixel_format_index(&want);
    if max_formats == 0 || formats.is_null() {
        std::ptr::write_unaligned(num_formats, 1);
    } else {
        std::ptr::write_unaligned(formats, best);
        std::ptr::write_unaligned(num_formats, 1);
    }
    TRUE
}

fn query_pfd_attrib(pfd: &PIXELFORMATDESCRIPTOR, attrib: i32) -> i32 {
    match attrib {
        WGL_NUMBER_PIXEL_FORMATS_ARB => PIXEL_FORMATS.len() as i32,
        WGL_DRAW_TO_WINDOW_ARB => ((pfd.dw_flags & PFD_DRAW_TO_WINDOW) != 0) as i32,
        WGL_SUPPORT_OPENGL_ARB => ((pfd.dw_flags & PFD_SUPPORT_OPENGL) != 0) as i32,
        WGL_DOUBLE_BUFFER_ARB => ((pfd.dw_flags & PFD_DOUBLEBUFFER) != 0) as i32,
        WGL_PIXEL_TYPE_ARB => WGL_TYPE_RGBA_ARB,
        WGL_ACCELERATION_ARB => WGL_FULL_ACCELERATION_ARB,
        WGL_COLOR_BITS_ARB => pfd.c_color_bits as i32,
        WGL_RED_BITS_ARB => pfd.c_red_bits as i32,
        WGL_GREEN_BITS_ARB => pfd.c_green_bits as i32,
        WGL_BLUE_BITS_ARB => pfd.c_blue_bits as i32,
        WGL_ALPHA_BITS_ARB => pfd.c_alpha_bits as i32,
        WGL_DEPTH_BITS_ARB => pfd.c_depth_bits as i32,
        WGL_STENCIL_BITS_ARB => pfd.c_stencil_bits as i32,
        _ => 0,
    }
}

unsafe extern "win64" fn wgl_get_pixel_format_attribiv_arb(
    _hdc: usize,
    pixel_format: i32,
    _layer_plane: i32,
    n_attributes: u32,
    attributes: *const i32,
    values: *mut i32,
) -> BOOL {
    if attributes.is_null() || values.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let idx = if pixel_format == 0 { 1 } else { pixel_format };
    let Some(pfd) = PIXEL_FORMATS.get((idx - 1) as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    for i in 0..n_attributes as usize {
        let attr = std::ptr::read_unaligned(attributes.add(i));
        std::ptr::write_unaligned(values.add(i), query_pfd_attrib(pfd, attr));
    }
    TRUE
}

unsafe extern "win64" fn wgl_get_pixel_format_attribfv_arb(
    _hdc: usize,
    pixel_format: i32,
    _layer_plane: i32,
    n_attributes: u32,
    attributes: *const i32,
    values: *mut f32,
) -> BOOL {
    if attributes.is_null() || values.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let idx = if pixel_format == 0 { 1 } else { pixel_format };
    let Some(pfd) = PIXEL_FORMATS.get((idx - 1) as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    for i in 0..n_attributes as usize {
        let attr = std::ptr::read_unaligned(attributes.add(i));
        std::ptr::write_unaligned(values.add(i), query_pfd_attrib(pfd, attr) as f32);
    }
    TRUE
}

fn lookup_wgl_extension(name: &str) -> Option<usize> {
    let p: usize = match name {
        "wglGetExtensionsStringARB" => wgl_get_extensions_string_arb as *const () as usize,
        "wglGetExtensionsStringEXT" => wgl_get_extensions_string_ext as *const () as usize,
        "wglSwapIntervalEXT" => wgl_swap_interval_ext as *const () as usize,
        "wglGetSwapIntervalEXT" => wgl_get_swap_interval_ext as *const () as usize,
        "wglChoosePixelFormatARB" | "wglChoosePixelFormatEXT" => {
            wgl_choose_pixel_format_arb as *const () as usize
        }
        "wglGetPixelFormatAttribivARB" | "wglGetPixelFormatAttribivEXT" => {
            wgl_get_pixel_format_attribiv_arb as *const () as usize
        }
        "wglGetPixelFormatAttribfvARB" | "wglGetPixelFormatAttribfvEXT" => {
            wgl_get_pixel_format_attribfv_arb as *const () as usize
        }
        "wglCreateContextAttribsARB" => wgl_create_context_attribs_arb as *const () as usize,
        "wglMakeContextCurrentARB" | "wglMakeContextCurrentEXT" => {
            wgl_make_context_current_arb as *const () as usize
        }
        "wglGetCurrentReadDCARB" | "wglGetCurrentReadDCEXT" => {
            wgl_get_current_read_dc_arb as *const () as usize
        }
        _ => programmable::lookup(name)?,
    };
    crate::register_native_va(p as u64, p);
    Some(p)
}

// ---------------------------------------------------------------------------
// WGL 1.0 Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn wglChoosePixelFormat(
    hdc: usize,
    ppfd: *const PIXELFORMATDESCRIPTOR,
) -> i32 {
    if hdc == 0 || ppfd.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let want = std::ptr::read_unaligned(ppfd);
    choose_pixel_format_index(&want)
}

pub unsafe extern "win64" fn wglDescribePixelFormat(
    hdc: usize,
    index: i32,
    n_bytes: u32,
    ppfd: *mut PIXELFORMATDESCRIPTOR,
) -> i32 {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    let max_count = PIXEL_FORMATS.len() as i32;
    if ppfd.is_null() {
        return max_count;
    }
    if index < 1 || index > max_count || (n_bytes as usize) < std::mem::size_of::<PIXELFORMATDESCRIPTOR>() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    std::ptr::write_unaligned(ppfd, PIXEL_FORMATS[(index - 1) as usize]);
    max_count
}

// A newly allocated GDI DC can reuse the handle of a deleted one.
pub(super) fn forget_dc_pixel_format(hdc: usize) {
    dc_pixel_formats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hdc);
}

pub unsafe extern "win64" fn wglGetPixelFormat(hdc: usize) -> i32 {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    dc_pixel_formats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hdc)
        .copied()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn wglSetPixelFormat(
    hdc: usize,
    format: i32,
    _ppfd: *const PIXELFORMATDESCRIPTOR,
) -> BOOL {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if format < 1 || format > PIXEL_FORMATS.len() as i32 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    dc_pixel_formats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(hdc, format);
    TRUE
}

pub unsafe extern "win64" fn wglCreateContext(hdc: usize) -> usize {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    create_context(hdc, 0)
}

pub unsafe extern "win64" fn wglCreateLayerContext(hdc: usize, layer_plane: i32) -> usize {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    if layer_plane != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    create_context(hdc, layer_plane)
}

pub unsafe extern "win64" fn wglDeleteContext(hglrc: usize) -> BOOL {
    if delete_context(hglrc) {
        TRUE
    } else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn wglMakeCurrent(hdc: usize, hglrc: usize) -> BOOL {
    if make_current(hdc, hdc, hglrc) {
        TRUE
    } else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn wglGetCurrentContext() -> usize {
    current_hglrc()
}

pub unsafe extern "win64" fn wglGetCurrentDC() -> usize {
    current_hdc()
}

pub unsafe extern "win64" fn wglShareLists(src_hglrc: usize, dst_hglrc: usize) -> BOOL {
    if src_hglrc == 0 || dst_hglrc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let (src_ctx, dst_ctx) = {
        let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        match (map.get(&src_hglrc).cloned(), map.get(&dst_hglrc).cloned()) {
            (Some(s), Some(d)) => (s, d),
            _ => {
                crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
                return FALSE;
            }
        }
    };
    if src_hglrc == dst_hglrc {
        return TRUE;
    }
    let shared = Arc::clone(&src_ctx.lock().unwrap_or_else(|e| e.into_inner()).shared);
    let mut dst = dst_ctx.lock().unwrap_or_else(|e| e.into_inner());
    if dst.programmable.is_some() && !Arc::ptr_eq(&dst.shared, &shared) {
        // Existing references could otherwise bind unrelated objects with
        // the same integer names in the incoming namespace.
        let old = dst.shared.lock().unwrap_or_else(|e| e.into_inner());
        if !old.gl.unused() || !old.textures.is_empty() || !old.lists.is_empty() {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    dst.shared = shared;
    TRUE
}

pub unsafe extern "win64" fn wglCopyContext(src_hglrc: usize, dst_hglrc: usize, mask: u32) -> BOOL {
    if src_hglrc == 0 || dst_hglrc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let (src_ctx, dst_ctx) = {
        let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        match (map.get(&src_hglrc).cloned(), map.get(&dst_hglrc).cloned()) {
            (Some(s), Some(d)) => (s, d),
            _ => {
                crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
                return FALSE;
            }
        }
    };
    if src_hglrc == dst_hglrc || mask == 0 {
        return TRUE;
    }
    let snap = src_ctx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshot_attribs();
    dst_ctx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .restore_attribs(snap);
    TRUE
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn gl_main_sync(f: Box<dyn FnOnce() + Send + '_>) {
    if crate::macos::run_sync(f).is_none() {
        log::warn!(
            target: "opengl32",
            "wglSwapBuffers: main thread inactive; cannot configure CAMetalLayer"
        );
    }
}

pub unsafe extern "win64" fn wglSwapBuffers(hdc: usize) -> BOOL {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(ctx) = context_for_hdc(hdc) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(target) = crate::misc::gdi32::dc_present_target(hdc) else {
        log::warn!(
            target: "opengl32",
            "wglSwapBuffers: hdc {hdc:#x} has no backing HBITMAP or window surface"
        );
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };

    let (fb_w, fb_h, top_down, vsync) = {
        let g = ctx.lock().unwrap_or_else(|e| e.into_inner());
        let (w, h, pixels) = g.snapshot_top_down_rgba();
        (w, h, pixels, g.swap_interval != 0)
    };

    match target {
        crate::misc::gdi32::DcPresentTarget::MemoryBitmap { width, height } => {
            if !crate::misc::gdi32::blit_rgba_top_down_to_dc_bitmap(
                hdc,
                fb_w as u32,
                fb_h as u32,
                &top_down,
            ) {
                crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
                return FALSE;
            }
            let mut g = ctx.lock().unwrap_or_else(|e| e.into_inner());
            g.swap_count = g.swap_count.wrapping_add(1);
            if width > 0 && height > 0 && (width as usize != fb_w || height as usize != fb_h) {
                g.resize_fb_exact(width as usize, height as usize);
            }
            TRUE
        }
        crate::misc::gdi32::DcPresentTarget::Window { hwnd, width, height } => {
            let Some(layer) = crate::macos::metal_layer_for_hwnd(hwnd) else {
                log::warn!(
                    target: "opengl32",
                    "wglSwapBuffers(hwnd={hwnd:#x}): window has no native CAMetalLayer presentation surface"
                );
                crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            };
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let present_res = d3d12_metal::metal::swapchain::present_rgba_to_layer(
                layer,
                fb_w as u32,
                fb_h as u32,
                &top_down,
                vsync,
                &gl_main_sync,
            );
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let present_res: Result<(), String> = {
                let _ = (layer, vsync);
                Err("platform Metal layer presentation unavailable".into())
            };
            match present_res {
                Ok(()) => {
                    let mut g = ctx.lock().unwrap_or_else(|e| e.into_inner());
                    g.swap_count = g.swap_count.wrapping_add(1);
                    if width > 0 && height > 0 && (width as usize != fb_w || height as usize != fb_h)
                    {
                        g.resize_fb_exact(width as usize, height as usize);
                    }
                    TRUE
                }
                Err(e) => {
                    log::warn!(
                        target: "opengl32",
                        "wglSwapBuffers(hwnd={hwnd:#x}): Metal present failed: {e}"
                    );
                    crate::teb::set_last_error(err::ERROR_GEN_FAILURE);
                    FALSE
                }
            }
        }
    }
}

pub unsafe extern "win64" fn wglSwapLayerBuffers(hdc: usize, planes: u32) -> BOOL {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if planes == 0 {
        return TRUE;
    }
    if (planes & 1) != 0 {
        return wglSwapBuffers(hdc);
    }
    crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
    FALSE
}

pub unsafe extern "win64" fn wglGetProcAddress(name: *const u8) -> *const c_void {
    if current_hglrc() == 0 || name.is_null() {
        crate::teb::set_last_error(err::ERROR_PROC_NOT_FOUND);
        return std::ptr::null();
    }
    let sym = crate::strings::read_ansi_z(name, 256);
    if sym.is_empty() {
        return std::ptr::null();
    }
    if let Some(p) = lookup_wgl_extension(&sym) {
        return p as *const c_void;
    }
    // Check core opengl32 exports as well (many games query GL 1.1+ via wglGetProcAddress).
    if let Some(p) = crate::lookup("opengl32.dll", &sym) {
        let addr = p as usize;
        crate::register_native_va(addr as u64, addr);
        return addr as *const c_void;
    }
    std::ptr::null()
}

pub unsafe extern "win64" fn wglGetDefaultProcAddress(name: *const u8) -> *const c_void {
    if name.is_null() {
        return std::ptr::null();
    }
    let sym = crate::strings::read_ansi_z(name, 256);
    if sym.is_empty() {
        return std::ptr::null();
    }
    if let Some(p) = lookup_wgl_extension(&sym) {
        return p as *const c_void;
    }
    if let Some(p) = crate::lookup("opengl32.dll", &sym) {
        let addr = p as usize;
        crate::register_native_va(addr as u64, addr);
        return addr as *const c_void;
    }
    std::ptr::null()
}

pub unsafe extern "win64" fn wglDescribeLayerPlane(
    hdc: usize,
    _pixel_format: i32,
    layer_plane: i32,
    n_bytes: u32,
    plpd: *mut LAYERPLANEDESCRIPTOR,
) -> BOOL {
    if hdc == 0 || plpd.is_null() || (n_bytes as usize) < std::mem::size_of::<LAYERPLANEDESCRIPTOR>()
        || layer_plane == 0
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    FALSE
}

pub unsafe extern "win64" fn wglGetLayerPaletteEntries(
    hdc: usize,
    _layer_plane: i32,
    _start: i32,
    _entries: i32,
    _cr: *mut u32,
) -> i32 {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    }
    0
}

pub unsafe extern "win64" fn wglSetLayerPaletteEntries(
    hdc: usize,
    _layer_plane: i32,
    _start: i32,
    _entries: i32,
    _cr: *const u32,
) -> i32 {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    }
    0
}

pub unsafe extern "win64" fn wglRealizeLayerPalette(
    hdc: usize,
    _layer_plane: i32,
    _realize: BOOL,
) -> BOOL {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    FALSE
}

pub unsafe extern "win64" fn wglUseFontBitmapsA(
    hdc: usize,
    _first: u32,
    count: u32,
    list_base: u32,
) -> BOOL {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    with_current_ctx(|ctx| {
        let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..count {
            sh.lists
                .entry(list_base.wrapping_add(i))
                .or_insert_with(|| DisplayList { commands: Vec::new() });
        }
    });
    TRUE
}

pub unsafe extern "win64" fn wglUseFontBitmapsW(
    hdc: usize,
    first: u32,
    count: u32,
    list_base: u32,
) -> BOOL {
    wglUseFontBitmapsA(hdc, first, count, list_base)
}

unsafe extern "win64" fn wgl_use_font_outlines_a_impl(
    hdc: usize,
    _first: u32,
    count: u32,
    list_base: u32,
    _deviation: f32,
    _extrusion: f32,
    _format: i32,
    lpgmf: *mut GLYPHMETRICSFLOAT,
) -> BOOL {
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    with_current_ctx(|ctx| {
        let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..count {
            sh.lists
                .entry(list_base.wrapping_add(i))
                .or_insert_with(|| DisplayList { commands: Vec::new() });
        }
    });
    if !lpgmf.is_null() {
        for i in 0..count as usize {
            std::ptr::write_unaligned(
                lpgmf.add(i),
                GLYPHMETRICSFLOAT {
                    black_box_x: 0.6,
                    black_box_y: 1.0,
                    glyph_origin_x: 0.0,
                    glyph_origin_y: 0.0,
                    cell_inc_x: 0.6,
                    cell_inc_y: 0.0,
                },
            );
        }
    }
    TRUE
}
crate::win64_bridge!(fn wgl_use_font_outlines_a_impl(usize, u32, u32, u32, f32, f32, i32, *mut GLYPHMETRICSFLOAT) -> BOOL);

pub unsafe fn wglUseFontOutlinesA(
    hdc: usize,
    first: u32,
    count: u32,
    list_base: u32,
    deviation: f32,
    extrusion: f32,
    format: i32,
    lpgmf: *mut GLYPHMETRICSFLOAT,
) -> BOOL {
    wgl_use_font_outlines_a_impl(hdc, first, count, list_base, deviation, extrusion, format, lpgmf)
}

unsafe extern "win64" fn wgl_use_font_outlines_w_impl(
    hdc: usize,
    first: u32,
    count: u32,
    list_base: u32,
    deviation: f32,
    extrusion: f32,
    format: i32,
    lpgmf: *mut GLYPHMETRICSFLOAT,
) -> BOOL {
    wgl_use_font_outlines_a_impl(hdc, first, count, list_base, deviation, extrusion, format, lpgmf)
}
crate::win64_bridge!(fn wgl_use_font_outlines_w_impl(usize, u32, u32, u32, f32, f32, i32, *mut GLYPHMETRICSFLOAT) -> BOOL);

pub unsafe fn wglUseFontOutlinesW(
    hdc: usize,
    first: u32,
    count: u32,
    list_base: u32,
    deviation: f32,
    extrusion: f32,
    format: i32,
    lpgmf: *mut GLYPHMETRICSFLOAT,
) -> BOOL {
    wgl_use_font_outlines_w_impl(hdc, first, count, list_base, deviation, extrusion, format, lpgmf)
}

// ---------------------------------------------------------------------------
// OpenGL 1.1 Internal Helpers
// ---------------------------------------------------------------------------

fn submit_vertex(x: f64, y: f64, z: f64, w: f64) {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::Vertex([x, y, z, w])) {
            return;
        }
        if ctx.in_begin.is_some() {
            let rec = VertexRecord {
                pos: [x, y, z, w],
                color: ctx.current_color,
                _normal: ctx.current_normal,
                _texcoord: ctx.current_texcoord,
            };
            ctx.immediate_verts.push(rec);
            ctx.total_vertices_submitted += 1;
        }
    });
}

fn set_color(r: f32, g: f32, b: f32, a: f32) {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::Color([r, g, b, a])) {
            return;
        }
        ctx.current_color = [r, g, b, a];
    });
}

fn set_normal(x: f32, y: f32, z: f32) {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::Normal([x, y, z])) {
            return;
        }
        ctx.current_normal = [x, y, z];
    });
}

fn set_texcoord(s: f64, t: f64, r: f64, q: f64) {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::TexCoord([s, t, r, q])) {
            return;
        }
        ctx.current_texcoord = [s, t, r, q];
    });
}

fn set_raster_pos(x: f64, y: f64, z: f64, w: f64) {
    with_current_ctx(|ctx| {
        ctx.current_raster_pos = [x, y, z, w];
    });
}

fn draw_rect(x1: f64, y1: f64, x2: f64, y2: f64) {
    unsafe { glBegin(GL_POLYGON) };
    submit_vertex(x1, y1, 0.0, 1.0);
    submit_vertex(x2, y1, 0.0, 1.0);
    submit_vertex(x2, y2, 0.0, 1.0);
    submit_vertex(x1, y2, 0.0, 1.0);
    unsafe { glEnd() };
}

fn apply_mult_matrix(m: Mat4) {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::MultMatrix(m)) {
            return;
        }
        let cur = *ctx.current_matrix();
        *ctx.current_matrix_mut() = mat4_mul(&cur, &m);
    });
}

fn execute_list_commands(ctx: &mut GlContext, cmds: &[ListCommand], depth: usize) {
    if depth > 64 {
        return;
    }
    for cmd in cmds {
        match *cmd {
            ListCommand::Begin(mode) => {
                ctx.in_begin = Some(mode);
                ctx.immediate_verts.clear();
            }
            ListCommand::End => {
                if let Some(mode) = ctx.in_begin.take() {
                    let verts = std::mem::take(&mut ctx.immediate_verts);
                    ctx.rasterize_submitted_vertices(mode, &verts);
                }
            }
            ListCommand::Vertex(pos) => {
                if ctx.in_begin.is_some() {
                    let rec = VertexRecord {
                        pos,
                        color: ctx.current_color,
                        _normal: ctx.current_normal,
                        _texcoord: ctx.current_texcoord,
                    };
                    ctx.immediate_verts.push(rec);
                    ctx.total_vertices_submitted += 1;
                }
            }
            ListCommand::Color(c) => ctx.current_color = c,
            ListCommand::Normal(n) => ctx.current_normal = n,
            ListCommand::TexCoord(tc) => ctx.current_texcoord = tc,
            ListCommand::Enable(cap) => { ctx.enabled.insert(cap); }
            ListCommand::Disable(cap) => { ctx.enabled.remove(&cap); }
            ListCommand::MatrixMode(m) => ctx.matrix_mode = m,
            ListCommand::LoadIdentity => *ctx.current_matrix_mut() = MAT4_IDENTITY,
            ListCommand::LoadMatrix(m) => *ctx.current_matrix_mut() = m,
            ListCommand::MultMatrix(m) => {
                let cur = *ctx.current_matrix();
                *ctx.current_matrix_mut() = mat4_mul(&cur, &m);
            }
            ListCommand::PushMatrix => {
                let (st, max) = ctx.current_stack_mut();
                if st.len() < max {
                    let top = *st.last().unwrap();
                    st.push(top);
                } else {
                    ctx.set_error(GL_STACK_OVERFLOW);
                }
            }
            ListCommand::PopMatrix => {
                let (st, _) = ctx.current_stack_mut();
                if st.len() > 1 {
                    st.pop();
                } else {
                    ctx.set_error(GL_STACK_UNDERFLOW);
                }
            }
            ListCommand::BindTexture(target, tex) => match target {
                GL_TEXTURE_1D => ctx.bound_tex_1d = tex,
                GL_TEXTURE_2D => ctx.bound_tex_2d = tex,
                _ => {}
            },
            ListCommand::ClearColor(c) => ctx.clear_color = c,
            ListCommand::Clear(mask) => ctx.clear_buffers(mask),
            ListCommand::CallList(id) => {
                let nested = ctx
                    .shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .lists
                    .get(&id)
                    .map(|l| l.commands.clone());
                if let Some(nested_cmds) = nested {
                    execute_list_commands(ctx, &nested_cmds, depth + 1);
                }
            }
        }
    }
}

fn query_state_f64(ctx: &GlContext, pname: u32) -> Option<Vec<f64>> {
    if let Some(value) = ctx.programmable.as_ref().and_then(|s| s.query(pname)) {
        return Some(vec![value]);
    }
    let pfd = PIXEL_FORMATS
        .get(ctx.pixel_format.saturating_sub(1) as usize)
        .copied()
        .unwrap_or(PIXEL_FORMATS[0]);
    Some(match pname {
        GL_VIEWPORT => ctx.viewport.iter().map(|&v| v as f64).collect(),
        GL_SCISSOR_BOX => ctx.scissor.iter().map(|&v| v as f64).collect(),
        GL_MATRIX_MODE => vec![ctx.matrix_mode as f64],
        GL_MODELVIEW_MATRIX => ctx.modelview_stack.last().unwrap().to_vec(),
        GL_PROJECTION_MATRIX => ctx.projection_stack.last().unwrap().to_vec(),
        GL_TEXTURE_MATRIX => ctx.texture_stack.last().unwrap().to_vec(),
        GL_MODELVIEW_STACK_DEPTH => vec![ctx.modelview_stack.len() as f64],
        GL_PROJECTION_STACK_DEPTH => vec![ctx.projection_stack.len() as f64],
        GL_TEXTURE_STACK_DEPTH => vec![ctx.texture_stack.len() as f64],
        GL_MAX_MODELVIEW_STACK_DEPTH => vec![MAX_MODELVIEW_STACK as f64],
        GL_MAX_PROJECTION_STACK_DEPTH => vec![MAX_PROJECTION_STACK as f64],
        GL_MAX_TEXTURE_STACK_DEPTH => vec![MAX_TEXTURE_STACK as f64],
        GL_MAX_TEXTURE_SIZE => vec![MAX_TEXTURE_SIZE as f64],
        GL_MAX_VIEWPORT_DIMS => vec![MAX_TEXTURE_SIZE as f64, MAX_TEXTURE_SIZE as f64],
        GL_MAX_LIGHTS => vec![8.0],
        GL_MAX_CLIP_PLANES => vec![6.0],
        GL_COLOR_CLEAR_VALUE => ctx.clear_color.iter().map(|&v| v as f64).collect(),
        GL_COLOR_WRITEMASK => ctx.color_mask.iter().map(|&b| if b { 1.0 } else { 0.0 }).collect(),
        GL_DEPTH_CLEAR_VALUE => vec![ctx.clear_depth],
        GL_DEPTH_WRITEMASK => vec![if ctx.depth_mask { 1.0 } else { 0.0 }],
        GL_DEPTH_FUNC => vec![ctx.depth_func as f64],
        GL_DEPTH_RANGE => vec![ctx.depth_range[0], ctx.depth_range[1]],
        GL_STENCIL_CLEAR_VALUE => vec![ctx.clear_stencil as f64],
        GL_STENCIL_FUNC => vec![ctx.stencil_func as f64],
        GL_STENCIL_REF => vec![ctx.stencil_ref as f64],
        GL_STENCIL_VALUE_MASK => vec![ctx.stencil_mask as f64],
        GL_STENCIL_WRITEMASK => vec![ctx.stencil_writemask as f64],
        GL_BLEND_SRC => vec![ctx.blend_src as f64],
        GL_BLEND_DST => vec![ctx.blend_dst as f64],
        GL_ALPHA_TEST_FUNC => vec![ctx.alpha_func as f64],
        GL_ALPHA_TEST_REF => vec![ctx.alpha_ref as f64],
        GL_CULL_FACE_MODE => vec![ctx.cull_face as f64],
        GL_FRONT_FACE => vec![ctx.front_face as f64],
        GL_SHADE_MODEL => vec![ctx.shade_model as f64],
        GL_POLYGON_MODE => vec![ctx.polygon_mode[0] as f64, ctx.polygon_mode[1] as f64],
        GL_LINE_WIDTH => vec![ctx.line_width as f64],
        GL_POINT_SIZE => vec![ctx.point_size as f64],
        GL_CURRENT_COLOR => ctx.current_color.iter().map(|&v| v as f64).collect(),
        GL_CURRENT_NORMAL => ctx.current_normal.iter().map(|&v| v as f64).collect(),
        GL_CURRENT_TEXTURE_COORDS => ctx.current_texcoord.to_vec(),
        GL_DRAW_BUFFER => vec![ctx.draw_buffer as f64],
        GL_READ_BUFFER => vec![ctx.read_buffer as f64],
        GL_RENDER_MODE => vec![ctx.render_mode as f64],
        GL_TEXTURE_BINDING_1D => vec![ctx.bound_tex_1d as f64],
        GL_TEXTURE_BINDING_2D => vec![ctx.bound_tex_2d as f64],
        GL_PACK_SWAP_BYTES => vec![if ctx.pack.swap_bytes { 1.0 } else { 0.0 }],
        GL_PACK_LSB_FIRST => vec![if ctx.pack.lsb_first { 1.0 } else { 0.0 }],
        GL_PACK_ROW_LENGTH => vec![ctx.pack.row_length as f64],
        GL_PACK_SKIP_ROWS => vec![ctx.pack.skip_rows as f64],
        GL_PACK_SKIP_PIXELS => vec![ctx.pack.skip_pixels as f64],
        GL_PACK_ALIGNMENT => vec![ctx.pack.alignment as f64],
        GL_UNPACK_SWAP_BYTES => vec![if ctx.unpack.swap_bytes { 1.0 } else { 0.0 }],
        GL_UNPACK_LSB_FIRST => vec![if ctx.unpack.lsb_first { 1.0 } else { 0.0 }],
        GL_UNPACK_ROW_LENGTH => vec![ctx.unpack.row_length as f64],
        GL_UNPACK_SKIP_ROWS => vec![ctx.unpack.skip_rows as f64],
        GL_UNPACK_SKIP_PIXELS => vec![ctx.unpack.skip_pixels as f64],
        GL_UNPACK_ALIGNMENT => vec![ctx.unpack.alignment as f64],
        GL_DOUBLEBUFFER => vec![if (pfd.dw_flags & PFD_DOUBLEBUFFER) != 0 { 1.0 } else { 0.0 }],
        GL_RED_BITS => vec![pfd.c_red_bits as f64],
        GL_GREEN_BITS => vec![pfd.c_green_bits as f64],
        GL_BLUE_BITS => vec![pfd.c_blue_bits as f64],
        GL_ALPHA_BITS => vec![pfd.c_alpha_bits as f64],
        GL_DEPTH_BITS => vec![pfd.c_depth_bits as f64],
        GL_STENCIL_BITS => vec![pfd.c_stencil_bits as f64],
        GL_BLEND | GL_DEPTH_TEST | GL_SCISSOR_TEST | GL_CULL_FACE | GL_STENCIL_TEST
        | GL_ALPHA_TEST | GL_TEXTURE_1D | GL_TEXTURE_2D => {
            vec![if ctx.enabled.contains(&pname) { 1.0 } else { 0.0 }]
        }
        _ => return None,
    })
}

unsafe fn read_array_elem_f64(ap: &ArrayPointer, index: usize, default_vals: [f64; 4]) -> [f64; 4] {
    let mut out = default_vals;
    if ap.ptr == 0 || ap.size <= 0 {
        return out;
    }
    let elem_bytes = type_byte_size(ap.data_type);
    let stride = if ap.stride > 0 {
        ap.stride as usize
    } else {
        (ap.size as usize).saturating_mul(elem_bytes)
    };
    let base = (ap.ptr as *const u8).add(index.saturating_mul(stride));
    let n = (ap.size as usize).min(4);
    for (c, dst) in out.iter_mut().enumerate().take(n) {
        let p = base.add(c * elem_bytes);
        *dst = match ap.data_type {
            GL_FLOAT => std::ptr::read_unaligned(p as *const f32) as f64,
            GL_DOUBLE => std::ptr::read_unaligned(p as *const f64),
            GL_INT => std::ptr::read_unaligned(p as *const i32) as f64,
            GL_SHORT => std::ptr::read_unaligned(p as *const i16) as f64,
            GL_UNSIGNED_BYTE => std::ptr::read_unaligned(p) as f64 / 255.0,
            GL_BYTE => (std::ptr::read_unaligned(p as *const i8) as f64 / 127.0).clamp(-1.0, 1.0),
            GL_UNSIGNED_SHORT => std::ptr::read_unaligned(p as *const u16) as f64 / 65535.0,
            GL_UNSIGNED_INT => std::ptr::read_unaligned(p as *const u32) as f64 / 4_294_967_295.0,
            _ => 0.0,
        };
    }
    out
}

// ---------------------------------------------------------------------------
// OpenGL 1.1 State, Error, Query & String Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn glGetString(name: u32) -> *const u8 {
    if current_hglrc() == 0 {
        return std::ptr::null();
    }
    match name {
        GL_VENDOR => VENDOR_STR.as_ptr(),
        GL_RENDERER => {
            if with_current_ctx(|ctx| ctx.programmable.is_some()).unwrap_or(false) {
                return b"Port Factory software and programmable Metal 4 subset\0".as_ptr();
            }
            if macos_opengl_dylib_available() {
                RENDERER_MACOS_STR.as_ptr()
            } else {
                RENDERER_SW_STR.as_ptr()
            }
        }
        GL_VERSION => VERSION_STR.as_ptr(),
        GL_EXTENSIONS => EXTENSIONS_STR.as_ptr(),
        _ => {
            with_current_ctx(|ctx| ctx.set_error(GL_INVALID_ENUM));
            std::ptr::null()
        }
    }
}

pub unsafe extern "win64" fn glGetError() -> u32 {
    with_current_ctx(|ctx| {
        let err = ctx.error;
        ctx.error = GL_NO_ERROR;
        err
    })
    .unwrap_or(GL_NO_ERROR)
}

pub unsafe extern "win64" fn glGetIntegerv(pname: u32, params: *mut i32) {
    if params.is_null() {
        return;
    }
    with_current_ctx(|ctx| match query_state_f64(ctx, pname) {
        Some(vals) => {
            for (i, v) in vals.into_iter().enumerate() {
                std::ptr::write_unaligned(params.add(i), v.round() as i32);
            }
        }
        None => ctx.set_error(GL_INVALID_ENUM),
    });
}

pub unsafe extern "win64" fn glGetFloatv(pname: u32, params: *mut f32) {
    if params.is_null() {
        return;
    }
    with_current_ctx(|ctx| match query_state_f64(ctx, pname) {
        Some(vals) => {
            for (i, v) in vals.into_iter().enumerate() {
                std::ptr::write_unaligned(params.add(i), v as f32);
            }
        }
        None => ctx.set_error(GL_INVALID_ENUM),
    });
}

pub unsafe extern "win64" fn glGetDoublev(pname: u32, params: *mut f64) {
    if params.is_null() {
        return;
    }
    with_current_ctx(|ctx| match query_state_f64(ctx, pname) {
        Some(vals) => {
            for (i, v) in vals.into_iter().enumerate() {
                std::ptr::write_unaligned(params.add(i), v);
            }
        }
        None => ctx.set_error(GL_INVALID_ENUM),
    });
}

pub unsafe extern "win64" fn glGetBooleanv(pname: u32, params: *mut u8) {
    if params.is_null() {
        return;
    }
    with_current_ctx(|ctx| match query_state_f64(ctx, pname) {
        Some(vals) => {
            for (i, v) in vals.into_iter().enumerate() {
                std::ptr::write_unaligned(params.add(i), if v != 0.0 { GL_TRUE } else { GL_FALSE });
            }
        }
        None => ctx.set_error(GL_INVALID_ENUM),
    });
}

pub unsafe extern "win64" fn glGetPointerv(pname: u32, params: *mut *mut c_void) {
    if params.is_null() {
        return;
    }
    with_current_ctx(|ctx| {
        let ptr = match pname {
            GL_VERTEX_ARRAY_POINTER => ctx.vertex_array.ptr,
            GL_NORMAL_ARRAY_POINTER => ctx.normal_array.ptr,
            GL_COLOR_ARRAY_POINTER => ctx.color_array.ptr,
            GL_INDEX_ARRAY_POINTER => ctx.index_array.ptr,
            GL_TEXTURE_COORD_ARRAY_POINTER => ctx.texcoord_array.ptr,
            GL_EDGE_FLAG_ARRAY_POINTER => ctx.edge_flag_array.ptr,
            _ => {
                ctx.set_error(GL_INVALID_ENUM);
                return;
            }
        };
        std::ptr::write_unaligned(params, ptr as *mut c_void);
    });
}

pub unsafe extern "win64" fn glEnable(cap: u32) {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::Enable(cap)) {
            return;
        }
        ctx.enabled.insert(cap);
    });
}

pub unsafe extern "win64" fn glDisable(cap: u32) {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::Disable(cap)) {
            return;
        }
        ctx.enabled.remove(&cap);
    });
}

pub unsafe extern "win64" fn glIsEnabled(cap: u32) -> u8 {
    with_current_ctx(|ctx| {
        if ctx.enabled.contains(&cap) || ctx.client_enabled.contains(&cap) {
            GL_TRUE
        } else {
            GL_FALSE
        }
    })
    .unwrap_or(GL_FALSE)
}

pub unsafe extern "win64" fn glEnableClientState(array: u32) {
    with_current_ctx(|ctx| {
        ctx.client_enabled.insert(array);
    });
}

pub unsafe extern "win64" fn glDisableClientState(array: u32) {
    with_current_ctx(|ctx| {
        ctx.client_enabled.remove(&array);
    });
}

pub unsafe extern "win64" fn glViewport(x: i32, y: i32, width: i32, height: i32) {
    with_current_ctx(|ctx| {
        if width < 0 || height < 0 {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        ctx.viewport = [x, y, width, height];
        let req_w = (x.max(0) as usize).saturating_add(width as usize);
        let req_h = (y.max(0) as usize).saturating_add(height as usize);
        ctx.ensure_fb_size(req_w, req_h);
    });
}

pub unsafe extern "win64" fn glScissor(x: i32, y: i32, width: i32, height: i32) {
    with_current_ctx(|ctx| {
        if width < 0 || height < 0 {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        ctx.scissor = [x, y, width, height];
    });
}

unsafe extern "win64" fn gl_clear_color_impl(r: f32, g: f32, b: f32, a: f32) {
    with_current_ctx(|ctx| {
        let c = [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0), a.clamp(0.0, 1.0)];
        if ctx.record_list_cmd(ListCommand::ClearColor(c)) {
            return;
        }
        ctx.clear_color = c;
    });
}
crate::win64_bridge!(fn gl_clear_color_impl(f32, f32, f32, f32) -> ());
pub unsafe fn glClearColor(r: f32, g: f32, b: f32, a: f32) {
    gl_clear_color_impl(r, g, b, a);
}

unsafe extern "win64" fn gl_clear_depth_impl(depth: f64) {
    with_current_ctx(|ctx| ctx.clear_depth = depth.clamp(0.0, 1.0));
}
crate::win64_bridge!(fn gl_clear_depth_impl(f64) -> ());
pub unsafe fn glClearDepth(depth: f64) {
    gl_clear_depth_impl(depth);
}

unsafe extern "win64" fn gl_clear_index_impl(c: f32) {
    with_current_ctx(|ctx| ctx.clear_index = c);
}
crate::win64_bridge!(fn gl_clear_index_impl(f32) -> ());

unsafe extern "win64" fn gl_clear_accum_impl(r: f32, g: f32, b: f32, a: f32) {
    with_current_ctx(|ctx| ctx.clear_accum = [r, g, b, a]);
}
crate::win64_bridge!(fn gl_clear_accum_impl(f32, f32, f32, f32) -> ());

pub unsafe extern "win64" fn glClearStencil(s: i32) {
    with_current_ctx(|ctx| ctx.clear_stencil = s);
}

pub unsafe extern "win64" fn glClear(mask: u32) {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::Clear(mask)) {
            return;
        }
        ctx.clear_buffers(mask);
    });
}

pub unsafe extern "win64" fn glFlush() {}
pub unsafe extern "win64" fn glFinish() {}

pub unsafe extern "win64" fn glColorMask(r: u8, g: u8, b: u8, a: u8) {
    with_current_ctx(|ctx| ctx.color_mask = [r != 0, g != 0, b != 0, a != 0]);
}

pub unsafe extern "win64" fn glDepthMask(flag: u8) {
    with_current_ctx(|ctx| ctx.depth_mask = flag != 0);
}

pub unsafe extern "win64" fn glDepthFunc(func: u32) {
    with_current_ctx(|ctx| ctx.depth_func = func);
}

unsafe extern "win64" fn gl_depth_range_impl(z_near: f64, z_far: f64) {
    with_current_ctx(|ctx| ctx.depth_range = [z_near.clamp(0.0, 1.0), z_far.clamp(0.0, 1.0)]);
}
crate::win64_bridge!(fn gl_depth_range_impl(f64, f64) -> ());
pub unsafe fn glDepthRange(z_near: f64, z_far: f64) {
    gl_depth_range_impl(z_near, z_far);
}

pub unsafe extern "win64" fn glBlendFunc(sfactor: u32, dfactor: u32) {
    with_current_ctx(|ctx| {
        ctx.blend_src = sfactor;
        ctx.blend_dst = dfactor;
    });
}

unsafe extern "win64" fn gl_alpha_func_impl(func: u32, ref_val: f32) {
    with_current_ctx(|ctx| {
        ctx.alpha_func = func;
        ctx.alpha_ref = ref_val.clamp(0.0, 1.0);
    });
}
crate::win64_bridge!(fn gl_alpha_func_impl(u32, f32) -> ());

unsafe extern "win64" fn gl_accum_impl(_op: u32, _value: f32) {}
crate::win64_bridge!(fn gl_accum_impl(u32, f32) -> ());

pub unsafe extern "win64" fn glStencilFunc(func: u32, ref_val: i32, mask: u32) {
    with_current_ctx(|ctx| {
        ctx.stencil_func = func;
        ctx.stencil_ref = ref_val;
        ctx.stencil_mask = mask;
    });
}

pub unsafe extern "win64" fn glStencilMask(mask: u32) {
    with_current_ctx(|ctx| ctx.stencil_writemask = mask);
}

pub unsafe extern "win64" fn glStencilOp(fail: u32, zfail: u32, zpass: u32) {
    with_current_ctx(|ctx| ctx.stencil_ops = [fail, zfail, zpass]);
}

pub unsafe extern "win64" fn glCullFace(mode: u32) {
    with_current_ctx(|ctx| ctx.cull_face = mode);
}

pub unsafe extern "win64" fn glFrontFace(mode: u32) {
    with_current_ctx(|ctx| ctx.front_face = mode);
}

pub unsafe extern "win64" fn glShadeModel(mode: u32) {
    with_current_ctx(|ctx| ctx.shade_model = mode);
}

pub unsafe extern "win64" fn glPolygonMode(face: u32, mode: u32) {
    with_current_ctx(|ctx| match face {
        GL_FRONT => ctx.polygon_mode[0] = mode,
        GL_BACK => ctx.polygon_mode[1] = mode,
        GL_FRONT_AND_BACK => ctx.polygon_mode = [mode, mode],
        _ => ctx.set_error(GL_INVALID_ENUM),
    });
}

unsafe extern "win64" fn gl_polygon_offset_impl(factor: f32, units: f32) {
    with_current_ctx(|ctx| ctx.polygon_offset = [factor, units]);
}
crate::win64_bridge!(fn gl_polygon_offset_impl(f32, f32) -> ());

unsafe extern "win64" fn gl_line_width_impl(width: f32) {
    with_current_ctx(|ctx| {
        if width <= 0.0 || !width.is_finite() {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        ctx.line_width = width;
    });
}
crate::win64_bridge!(fn gl_line_width_impl(f32) -> ());

unsafe extern "win64" fn gl_point_size_impl(size: f32) {
    with_current_ctx(|ctx| {
        if size <= 0.0 || !size.is_finite() {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        ctx.point_size = size;
    });
}
crate::win64_bridge!(fn gl_point_size_impl(f32) -> ());

pub unsafe extern "win64" fn glLineStipple(factor: i32, pattern: u16) {
    with_current_ctx(|ctx| ctx.line_stipple = (factor.clamp(1, 256), pattern));
}

pub unsafe extern "win64" fn glLogicOp(opcode: u32) {
    with_current_ctx(|ctx| ctx.logic_op = opcode);
}

pub unsafe extern "win64" fn glHint(target: u32, mode: u32) {
    with_current_ctx(|ctx| {
        ctx.hints.insert(target, mode);
    });
}

pub unsafe extern "win64" fn glDrawBuffer(mode: u32) {
    with_current_ctx(|ctx| ctx.draw_buffer = mode);
}

pub unsafe extern "win64" fn glReadBuffer(mode: u32) {
    with_current_ctx(|ctx| ctx.read_buffer = mode);
}

// ---------------------------------------------------------------------------
// OpenGL 1.1 Matrix Stack Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn glMatrixMode(mode: u32) {
    with_current_ctx(|ctx| {
        if !matches!(mode, GL_MODELVIEW | GL_PROJECTION | GL_TEXTURE) {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        }
        if ctx.record_list_cmd(ListCommand::MatrixMode(mode)) {
            return;
        }
        ctx.matrix_mode = mode;
    });
}

pub unsafe extern "win64" fn glLoadIdentity() {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::LoadIdentity) {
            return;
        }
        *ctx.current_matrix_mut() = MAT4_IDENTITY;
    });
}

pub unsafe extern "win64" fn glLoadMatrixf(m: *const f32) {
    if m.is_null() {
        return;
    }
    let mut mat = [0.0f64; 16];
    for (i, dst) in mat.iter_mut().enumerate() {
        *dst = std::ptr::read_unaligned(m.add(i)) as f64;
    }
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::LoadMatrix(mat)) {
            return;
        }
        *ctx.current_matrix_mut() = mat;
    });
}

pub unsafe extern "win64" fn glLoadMatrixd(m: *const f64) {
    if m.is_null() {
        return;
    }
    let mut mat = [0.0f64; 16];
    for (i, dst) in mat.iter_mut().enumerate() {
        *dst = std::ptr::read_unaligned(m.add(i));
    }
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::LoadMatrix(mat)) {
            return;
        }
        *ctx.current_matrix_mut() = mat;
    });
}

pub unsafe extern "win64" fn glMultMatrixf(m: *const f32) {
    if m.is_null() {
        return;
    }
    let mut mat = [0.0f64; 16];
    for (i, dst) in mat.iter_mut().enumerate() {
        *dst = std::ptr::read_unaligned(m.add(i)) as f64;
    }
    apply_mult_matrix(mat);
}

pub unsafe extern "win64" fn glMultMatrixd(m: *const f64) {
    if m.is_null() {
        return;
    }
    let mut mat = [0.0f64; 16];
    for (i, dst) in mat.iter_mut().enumerate() {
        *dst = std::ptr::read_unaligned(m.add(i));
    }
    apply_mult_matrix(mat);
}

pub unsafe extern "win64" fn glPushMatrix() {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::PushMatrix) {
            return;
        }
        let (st, max) = ctx.current_stack_mut();
        if st.len() >= max {
            ctx.set_error(GL_STACK_OVERFLOW);
        } else {
            let top = *st.last().unwrap();
            st.push(top);
        }
    });
}

pub unsafe extern "win64" fn glPopMatrix() {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::PopMatrix) {
            return;
        }
        let (st, _) = ctx.current_stack_mut();
        if st.len() <= 1 {
            ctx.set_error(GL_STACK_UNDERFLOW);
        } else {
            st.pop();
        }
    });
}

unsafe extern "win64" fn gl_ortho_impl(
    left: f64,
    right: f64,
    bottom: f64,
    top: f64,
    z_near: f64,
    z_far: f64,
) {
    match mat4_ortho(left, right, bottom, top, z_near, z_far) {
        Some(m) => apply_mult_matrix(m),
        None => {
            with_current_ctx(|ctx| ctx.set_error(GL_INVALID_VALUE));
        }
    }
}
crate::win64_bridge!(fn gl_ortho_impl(f64, f64, f64, f64, f64, f64) -> ());
pub unsafe fn glOrtho(left: f64, right: f64, bottom: f64, top: f64, z_near: f64, z_far: f64) {
    gl_ortho_impl(left, right, bottom, top, z_near, z_far);
}

unsafe extern "win64" fn gl_frustum_impl(
    left: f64,
    right: f64,
    bottom: f64,
    top: f64,
    z_near: f64,
    z_far: f64,
) {
    match mat4_frustum(left, right, bottom, top, z_near, z_far) {
        Some(m) => apply_mult_matrix(m),
        None => {
            with_current_ctx(|ctx| ctx.set_error(GL_INVALID_VALUE));
        }
    }
}
crate::win64_bridge!(fn gl_frustum_impl(f64, f64, f64, f64, f64, f64) -> ());
pub unsafe fn glFrustum(left: f64, right: f64, bottom: f64, top: f64, z_near: f64, z_far: f64) {
    gl_frustum_impl(left, right, bottom, top, z_near, z_far);
}

unsafe extern "win64" fn gl_translatef_impl(x: f32, y: f32, z: f32) {
    apply_mult_matrix(mat4_translate(x as f64, y as f64, z as f64));
}
crate::win64_bridge!(fn gl_translatef_impl(f32, f32, f32) -> ());
pub unsafe fn glTranslatef(x: f32, y: f32, z: f32) {
    gl_translatef_impl(x, y, z);
}

unsafe extern "win64" fn gl_translated_impl(x: f64, y: f64, z: f64) {
    apply_mult_matrix(mat4_translate(x, y, z));
}
crate::win64_bridge!(fn gl_translated_impl(f64, f64, f64) -> ());
pub unsafe fn glTranslated(x: f64, y: f64, z: f64) {
    gl_translated_impl(x, y, z);
}

unsafe extern "win64" fn gl_rotatef_impl(angle: f32, x: f32, y: f32, z: f32) {
    apply_mult_matrix(mat4_rotate(angle as f64, x as f64, y as f64, z as f64));
}
crate::win64_bridge!(fn gl_rotatef_impl(f32, f32, f32, f32) -> ());
pub unsafe fn glRotatef(angle: f32, x: f32, y: f32, z: f32) {
    gl_rotatef_impl(angle, x, y, z);
}

unsafe extern "win64" fn gl_rotated_impl(angle: f64, x: f64, y: f64, z: f64) {
    apply_mult_matrix(mat4_rotate(angle, x, y, z));
}
crate::win64_bridge!(fn gl_rotated_impl(f64, f64, f64, f64) -> ());
pub unsafe fn glRotated(angle: f64, x: f64, y: f64, z: f64) {
    gl_rotated_impl(angle, x, y, z);
}

unsafe extern "win64" fn gl_scalef_impl(x: f32, y: f32, z: f32) {
    apply_mult_matrix(mat4_scale(x as f64, y as f64, z as f64));
}
crate::win64_bridge!(fn gl_scalef_impl(f32, f32, f32) -> ());
pub unsafe fn glScalef(x: f32, y: f32, z: f32) {
    gl_scalef_impl(x, y, z);
}

unsafe extern "win64" fn gl_scaled_impl(x: f64, y: f64, z: f64) {
    apply_mult_matrix(mat4_scale(x, y, z));
}
crate::win64_bridge!(fn gl_scaled_impl(f64, f64, f64) -> ());
pub unsafe fn glScaled(x: f64, y: f64, z: f64) {
    gl_scaled_impl(x, y, z);
}

// ---------------------------------------------------------------------------
// Immediate-Mode Rendering & Vertex Attributes
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn glBegin(mode: u32) {
    with_current_ctx(|ctx| {
        if programmable::active(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        if mode > GL_POLYGON {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        }
        if ctx.record_list_cmd(ListCommand::Begin(mode)) {
            return;
        }
        if ctx.in_begin.is_some() {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        ctx.in_begin = Some(mode);
        ctx.immediate_verts.clear();
    });
}

pub unsafe extern "win64" fn glEnd() {
    with_current_ctx(|ctx| {
        if ctx.record_list_cmd(ListCommand::End) {
            return;
        }
        let Some(mode) = ctx.in_begin.take() else {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        };
        let verts = std::mem::take(&mut ctx.immediate_verts);
        ctx.rasterize_submitted_vertices(mode, &verts);
    });
}

pub unsafe extern "win64" fn glEdgeFlag(flag: u8) {
    with_current_ctx(|ctx| ctx.edge_flag = flag != 0);
}

pub unsafe extern "win64" fn glEdgeFlagv(flag: *const u8) {
    if !flag.is_null() {
        glEdgeFlag(std::ptr::read_unaligned(flag));
    }
}

// Vertex variants (float/double bridged + int/short/vector)
unsafe extern "win64" fn gl_vertex2f_impl(x: f32, y: f32) { submit_vertex(x as f64, y as f64, 0.0, 1.0); }
crate::win64_bridge!(fn gl_vertex2f_impl(f32, f32) -> ());
pub unsafe fn glVertex2f(x: f32, y: f32) { gl_vertex2f_impl(x, y); }

unsafe extern "win64" fn gl_vertex2d_impl(x: f64, y: f64) { submit_vertex(x, y, 0.0, 1.0); }
crate::win64_bridge!(fn gl_vertex2d_impl(f64, f64) -> ());
pub unsafe fn glVertex2d(x: f64, y: f64) { gl_vertex2d_impl(x, y); }

unsafe extern "win64" fn gl_vertex3f_impl(x: f32, y: f32, z: f32) { submit_vertex(x as f64, y as f64, z as f64, 1.0); }
crate::win64_bridge!(fn gl_vertex3f_impl(f32, f32, f32) -> ());
pub unsafe fn glVertex3f(x: f32, y: f32, z: f32) { gl_vertex3f_impl(x, y, z); }

unsafe extern "win64" fn gl_vertex3d_impl(x: f64, y: f64, z: f64) { submit_vertex(x, y, z, 1.0); }
crate::win64_bridge!(fn gl_vertex3d_impl(f64, f64, f64) -> ());
pub unsafe fn glVertex3d(x: f64, y: f64, z: f64) { gl_vertex3d_impl(x, y, z); }

unsafe extern "win64" fn gl_vertex4f_impl(x: f32, y: f32, z: f32, w: f32) { submit_vertex(x as f64, y as f64, z as f64, w as f64); }
crate::win64_bridge!(fn gl_vertex4f_impl(f32, f32, f32, f32) -> ());
pub unsafe fn glVertex4f(x: f32, y: f32, z: f32, w: f32) { gl_vertex4f_impl(x, y, z, w); }

unsafe extern "win64" fn gl_vertex4d_impl(x: f64, y: f64, z: f64, w: f64) { submit_vertex(x, y, z, w); }
crate::win64_bridge!(fn gl_vertex4d_impl(f64, f64, f64, f64) -> ());
pub unsafe fn glVertex4d(x: f64, y: f64, z: f64, w: f64) { gl_vertex4d_impl(x, y, z, w); }

pub unsafe extern "win64" fn glVertex2i(x: i32, y: i32) { submit_vertex(x as f64, y as f64, 0.0, 1.0); }
pub unsafe extern "win64" fn glVertex2s(x: i16, y: i16) { submit_vertex(x as f64, y as f64, 0.0, 1.0); }
pub unsafe extern "win64" fn glVertex3i(x: i32, y: i32, z: i32) { submit_vertex(x as f64, y as f64, z as f64, 1.0); }
pub unsafe extern "win64" fn glVertex3s(x: i16, y: i16, z: i16) { submit_vertex(x as f64, y as f64, z as f64, 1.0); }
pub unsafe extern "win64" fn glVertex4i(x: i32, y: i32, z: i32, w: i32) { submit_vertex(x as f64, y as f64, z as f64, w as f64); }
pub unsafe extern "win64" fn glVertex4s(x: i16, y: i16, z: i16, w: i16) { submit_vertex(x as f64, y as f64, z as f64, w as f64); }

pub unsafe extern "win64" fn glVertex2fv(v: *const f32) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, 0.0, 1.0); }
}
pub unsafe extern "win64" fn glVertex2dv(v: *const f64) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), 0.0, 1.0); }
}
pub unsafe extern "win64" fn glVertex2iv(v: *const i32) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, 0.0, 1.0); }
}
pub unsafe extern "win64" fn glVertex2sv(v: *const i16) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, 0.0, 1.0); }
}
pub unsafe extern "win64" fn glVertex3fv(v: *const f32) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, 1.0); }
}
pub unsafe extern "win64" fn glVertex3dv(v: *const f64) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), 1.0); }
}
pub unsafe extern "win64" fn glVertex3iv(v: *const i32) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, 1.0); }
}
pub unsafe extern "win64" fn glVertex3sv(v: *const i16) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, 1.0); }
}
pub unsafe extern "win64" fn glVertex4fv(v: *const f32) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, std::ptr::read_unaligned(v.add(3)) as f64); }
}
pub unsafe extern "win64" fn glVertex4dv(v: *const f64) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), std::ptr::read_unaligned(v.add(3))); }
}
pub unsafe extern "win64" fn glVertex4iv(v: *const i32) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, std::ptr::read_unaligned(v.add(3)) as f64); }
}
pub unsafe extern "win64" fn glVertex4sv(v: *const i16) {
    if !v.is_null() { submit_vertex(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, std::ptr::read_unaligned(v.add(3)) as f64); }
}

// Color variants
unsafe extern "win64" fn gl_color3f_impl(r: f32, g: f32, b: f32) { set_color(r, g, b, 1.0); }
crate::win64_bridge!(fn gl_color3f_impl(f32, f32, f32) -> ());
pub unsafe fn glColor3f(r: f32, g: f32, b: f32) { gl_color3f_impl(r, g, b); }

unsafe extern "win64" fn gl_color3d_impl(r: f64, g: f64, b: f64) { set_color(r as f32, g as f32, b as f32, 1.0); }
crate::win64_bridge!(fn gl_color3d_impl(f64, f64, f64) -> ());

unsafe extern "win64" fn gl_color4f_impl(r: f32, g: f32, b: f32, a: f32) { set_color(r, g, b, a); }
crate::win64_bridge!(fn gl_color4f_impl(f32, f32, f32, f32) -> ());
pub unsafe fn glColor4f(r: f32, g: f32, b: f32, a: f32) { gl_color4f_impl(r, g, b, a); }

unsafe extern "win64" fn gl_color4d_impl(r: f64, g: f64, b: f64, a: f64) { set_color(r as f32, g as f32, b as f32, a as f32); }
crate::win64_bridge!(fn gl_color4d_impl(f64, f64, f64, f64) -> ());

pub unsafe extern "win64" fn glColor3b(r: i8, g: i8, b: i8) { set_color(r as f32 / 127.0, g as f32 / 127.0, b as f32 / 127.0, 1.0); }
pub unsafe extern "win64" fn glColor3ub(r: u8, g: u8, b: u8) { set_color(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0); }
pub unsafe extern "win64" fn glColor3s(r: i16, g: i16, b: i16) { set_color(r as f32 / 32767.0, g as f32 / 32767.0, b as f32 / 32767.0, 1.0); }
pub unsafe extern "win64" fn glColor3us(r: u16, g: u16, b: u16) { set_color(r as f32 / 65535.0, g as f32 / 65535.0, b as f32 / 65535.0, 1.0); }
pub unsafe extern "win64" fn glColor3i(r: i32, g: i32, b: i32) { set_color((r as f64 / i32::MAX as f64) as f32, (g as f64 / i32::MAX as f64) as f32, (b as f64 / i32::MAX as f64) as f32, 1.0); }
pub unsafe extern "win64" fn glColor3ui(r: u32, g: u32, b: u32) { set_color((r as f64 / u32::MAX as f64) as f32, (g as f64 / u32::MAX as f64) as f32, (b as f64 / u32::MAX as f64) as f32, 1.0); }
pub unsafe extern "win64" fn glColor4b(r: i8, g: i8, b: i8, a: i8) { set_color(r as f32 / 127.0, g as f32 / 127.0, b as f32 / 127.0, a as f32 / 127.0); }
pub unsafe extern "win64" fn glColor4ub(r: u8, g: u8, b: u8, a: u8) { set_color(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0); }
pub unsafe extern "win64" fn glColor4s(r: i16, g: i16, b: i16, a: i16) { set_color(r as f32 / 32767.0, g as f32 / 32767.0, b as f32 / 32767.0, a as f32 / 32767.0); }
pub unsafe extern "win64" fn glColor4us(r: u16, g: u16, b: u16, a: u16) { set_color(r as f32 / 65535.0, g as f32 / 65535.0, b as f32 / 65535.0, a as f32 / 65535.0); }
pub unsafe extern "win64" fn glColor4i(r: i32, g: i32, b: i32, a: i32) { set_color((r as f64 / i32::MAX as f64) as f32, (g as f64 / i32::MAX as f64) as f32, (b as f64 / i32::MAX as f64) as f32, (a as f64 / i32::MAX as f64) as f32); }
pub unsafe extern "win64" fn glColor4ui(r: u32, g: u32, b: u32, a: u32) { set_color((r as f64 / u32::MAX as f64) as f32, (g as f64 / u32::MAX as f64) as f32, (b as f64 / u32::MAX as f64) as f32, (a as f64 / u32::MAX as f64) as f32); }

pub unsafe extern "win64" fn glColor3bv(v: *const i8) { if !v.is_null() { glColor3b(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2))); } }
pub unsafe extern "win64" fn glColor3ubv(v: *const u8) { if !v.is_null() { glColor3ub(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2))); } }
pub unsafe extern "win64" fn glColor3sv(v: *const i16) { if !v.is_null() { glColor3s(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2))); } }
pub unsafe extern "win64" fn glColor3usv(v: *const u16) { if !v.is_null() { glColor3us(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2))); } }
pub unsafe extern "win64" fn glColor3iv(v: *const i32) { if !v.is_null() { glColor3i(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2))); } }
pub unsafe extern "win64" fn glColor3uiv(v: *const u32) { if !v.is_null() { glColor3ui(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2))); } }
pub unsafe extern "win64" fn glColor3fv(v: *const f32) { if !v.is_null() { set_color(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), 1.0); } }
pub unsafe extern "win64" fn glColor3dv(v: *const f64) { if !v.is_null() { set_color(std::ptr::read_unaligned(v) as f32, std::ptr::read_unaligned(v.add(1)) as f32, std::ptr::read_unaligned(v.add(2)) as f32, 1.0); } }
pub unsafe extern "win64" fn glColor4bv(v: *const i8) { if !v.is_null() { glColor4b(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), std::ptr::read_unaligned(v.add(3))); } }
pub unsafe extern "win64" fn glColor4ubv(v: *const u8) { if !v.is_null() { glColor4ub(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), std::ptr::read_unaligned(v.add(3))); } }
pub unsafe extern "win64" fn glColor4sv(v: *const i16) { if !v.is_null() { glColor4s(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), std::ptr::read_unaligned(v.add(3))); } }
pub unsafe extern "win64" fn glColor4usv(v: *const u16) { if !v.is_null() { glColor4us(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), std::ptr::read_unaligned(v.add(3))); } }
pub unsafe extern "win64" fn glColor4iv(v: *const i32) { if !v.is_null() { glColor4i(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), std::ptr::read_unaligned(v.add(3))); } }
pub unsafe extern "win64" fn glColor4uiv(v: *const u32) { if !v.is_null() { glColor4ui(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), std::ptr::read_unaligned(v.add(3))); } }
pub unsafe extern "win64" fn glColor4fv(v: *const f32) { if !v.is_null() { set_color(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), std::ptr::read_unaligned(v.add(3))); } }
pub unsafe extern "win64" fn glColor4dv(v: *const f64) { if !v.is_null() { set_color(std::ptr::read_unaligned(v) as f32, std::ptr::read_unaligned(v.add(1)) as f32, std::ptr::read_unaligned(v.add(2)) as f32, std::ptr::read_unaligned(v.add(3)) as f32); } }

// Normal variants
unsafe extern "win64" fn gl_normal3f_impl(x: f32, y: f32, z: f32) { set_normal(x, y, z); }
crate::win64_bridge!(fn gl_normal3f_impl(f32, f32, f32) -> ());
pub unsafe fn glNormal3f(x: f32, y: f32, z: f32) { gl_normal3f_impl(x, y, z); }

unsafe extern "win64" fn gl_normal3d_impl(x: f64, y: f64, z: f64) { set_normal(x as f32, y as f32, z as f32); }
crate::win64_bridge!(fn gl_normal3d_impl(f64, f64, f64) -> ());

pub unsafe extern "win64" fn glNormal3b(x: i8, y: i8, z: i8) { set_normal(x as f32 / 127.0, y as f32 / 127.0, z as f32 / 127.0); }
pub unsafe extern "win64" fn glNormal3s(x: i16, y: i16, z: i16) { set_normal(x as f32 / 32767.0, y as f32 / 32767.0, z as f32 / 32767.0); }
pub unsafe extern "win64" fn glNormal3i(x: i32, y: i32, z: i32) { set_normal((x as f64 / i32::MAX as f64) as f32, (y as f64 / i32::MAX as f64) as f32, (z as f64 / i32::MAX as f64) as f32); }
pub unsafe extern "win64" fn glNormal3bv(v: *const i8) { if !v.is_null() { glNormal3b(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2))); } }
pub unsafe extern "win64" fn glNormal3sv(v: *const i16) { if !v.is_null() { glNormal3s(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2))); } }
pub unsafe extern "win64" fn glNormal3iv(v: *const i32) { if !v.is_null() { glNormal3i(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2))); } }
pub unsafe extern "win64" fn glNormal3fv(v: *const f32) { if !v.is_null() { set_normal(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2))); } }
pub unsafe extern "win64" fn glNormal3dv(v: *const f64) { if !v.is_null() { set_normal(std::ptr::read_unaligned(v) as f32, std::ptr::read_unaligned(v.add(1)) as f32, std::ptr::read_unaligned(v.add(2)) as f32); } }

// TexCoord variants
unsafe extern "win64" fn gl_tex_coord1f_impl(s: f32) { set_texcoord(s as f64, 0.0, 0.0, 1.0); }
crate::win64_bridge!(fn gl_tex_coord1f_impl(f32) -> ());
unsafe extern "win64" fn gl_tex_coord1d_impl(s: f64) { set_texcoord(s, 0.0, 0.0, 1.0); }
crate::win64_bridge!(fn gl_tex_coord1d_impl(f64) -> ());
unsafe extern "win64" fn gl_tex_coord2f_impl(s: f32, t: f32) { set_texcoord(s as f64, t as f64, 0.0, 1.0); }
crate::win64_bridge!(fn gl_tex_coord2f_impl(f32, f32) -> ());
pub unsafe fn glTexCoord2f(s: f32, t: f32) { gl_tex_coord2f_impl(s, t); }
unsafe extern "win64" fn gl_tex_coord2d_impl(s: f64, t: f64) { set_texcoord(s, t, 0.0, 1.0); }
crate::win64_bridge!(fn gl_tex_coord2d_impl(f64, f64) -> ());
unsafe extern "win64" fn gl_tex_coord3f_impl(s: f32, t: f32, r: f32) { set_texcoord(s as f64, t as f64, r as f64, 1.0); }
crate::win64_bridge!(fn gl_tex_coord3f_impl(f32, f32, f32) -> ());
unsafe extern "win64" fn gl_tex_coord3d_impl(s: f64, t: f64, r: f64) { set_texcoord(s, t, r, 1.0); }
crate::win64_bridge!(fn gl_tex_coord3d_impl(f64, f64, f64) -> ());
unsafe extern "win64" fn gl_tex_coord4f_impl(s: f32, t: f32, r: f32, q: f32) { set_texcoord(s as f64, t as f64, r as f64, q as f64); }
crate::win64_bridge!(fn gl_tex_coord4f_impl(f32, f32, f32, f32) -> ());
unsafe extern "win64" fn gl_tex_coord4d_impl(s: f64, t: f64, r: f64, q: f64) { set_texcoord(s, t, r, q); }
crate::win64_bridge!(fn gl_tex_coord4d_impl(f64, f64, f64, f64) -> ());

pub unsafe extern "win64" fn glTexCoord1i(s: i32) { set_texcoord(s as f64, 0.0, 0.0, 1.0); }
pub unsafe extern "win64" fn glTexCoord1s(s: i16) { set_texcoord(s as f64, 0.0, 0.0, 1.0); }
pub unsafe extern "win64" fn glTexCoord2i(s: i32, t: i32) { set_texcoord(s as f64, t as f64, 0.0, 1.0); }
pub unsafe extern "win64" fn glTexCoord2s(s: i16, t: i16) { set_texcoord(s as f64, t as f64, 0.0, 1.0); }
pub unsafe extern "win64" fn glTexCoord3i(s: i32, t: i32, r: i32) { set_texcoord(s as f64, t as f64, r as f64, 1.0); }
pub unsafe extern "win64" fn glTexCoord3s(s: i16, t: i16, r: i16) { set_texcoord(s as f64, t as f64, r as f64, 1.0); }
pub unsafe extern "win64" fn glTexCoord4i(s: i32, t: i32, r: i32, q: i32) { set_texcoord(s as f64, t as f64, r as f64, q as f64); }
pub unsafe extern "win64" fn glTexCoord4s(s: i16, t: i16, r: i16, q: i16) { set_texcoord(s as f64, t as f64, r as f64, q as f64); }
pub unsafe extern "win64" fn glTexCoord1fv(v: *const f32) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, 0.0, 0.0, 1.0); } }
pub unsafe extern "win64" fn glTexCoord1dv(v: *const f64) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v), 0.0, 0.0, 1.0); } }
pub unsafe extern "win64" fn glTexCoord1iv(v: *const i32) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, 0.0, 0.0, 1.0); } }
pub unsafe extern "win64" fn glTexCoord1sv(v: *const i16) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, 0.0, 0.0, 1.0); } }
pub unsafe extern "win64" fn glTexCoord2fv(v: *const f32) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, 0.0, 1.0); } }
pub unsafe extern "win64" fn glTexCoord2dv(v: *const f64) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), 0.0, 1.0); } }
pub unsafe extern "win64" fn glTexCoord2iv(v: *const i32) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, 0.0, 1.0); } }
pub unsafe extern "win64" fn glTexCoord2sv(v: *const i16) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, 0.0, 1.0); } }
pub unsafe extern "win64" fn glTexCoord3fv(v: *const f32) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, 1.0); } }
pub unsafe extern "win64" fn glTexCoord3dv(v: *const f64) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), 1.0); } }
pub unsafe extern "win64" fn glTexCoord3iv(v: *const i32) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, 1.0); } }
pub unsafe extern "win64" fn glTexCoord3sv(v: *const i16) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, 1.0); } }
pub unsafe extern "win64" fn glTexCoord4fv(v: *const f32) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, std::ptr::read_unaligned(v.add(3)) as f64); } }
pub unsafe extern "win64" fn glTexCoord4dv(v: *const f64) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), std::ptr::read_unaligned(v.add(3))); } }
pub unsafe extern "win64" fn glTexCoord4iv(v: *const i32) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, std::ptr::read_unaligned(v.add(3)) as f64); } }
pub unsafe extern "win64" fn glTexCoord4sv(v: *const i16) { if !v.is_null() { set_texcoord(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, std::ptr::read_unaligned(v.add(3)) as f64); } }

// RasterPos & Rect variants
unsafe extern "win64" fn gl_raster_pos2f_impl(x: f32, y: f32) { set_raster_pos(x as f64, y as f64, 0.0, 1.0); }
crate::win64_bridge!(fn gl_raster_pos2f_impl(f32, f32) -> ());
unsafe extern "win64" fn gl_raster_pos2d_impl(x: f64, y: f64) { set_raster_pos(x, y, 0.0, 1.0); }
crate::win64_bridge!(fn gl_raster_pos2d_impl(f64, f64) -> ());
unsafe extern "win64" fn gl_raster_pos3f_impl(x: f32, y: f32, z: f32) { set_raster_pos(x as f64, y as f64, z as f64, 1.0); }
crate::win64_bridge!(fn gl_raster_pos3f_impl(f32, f32, f32) -> ());
unsafe extern "win64" fn gl_raster_pos3d_impl(x: f64, y: f64, z: f64) { set_raster_pos(x, y, z, 1.0); }
crate::win64_bridge!(fn gl_raster_pos3d_impl(f64, f64, f64) -> ());
unsafe extern "win64" fn gl_raster_pos4f_impl(x: f32, y: f32, z: f32, w: f32) { set_raster_pos(x as f64, y as f64, z as f64, w as f64); }
crate::win64_bridge!(fn gl_raster_pos4f_impl(f32, f32, f32, f32) -> ());
unsafe extern "win64" fn gl_raster_pos4d_impl(x: f64, y: f64, z: f64, w: f64) { set_raster_pos(x, y, z, w); }
crate::win64_bridge!(fn gl_raster_pos4d_impl(f64, f64, f64, f64) -> ());

pub unsafe extern "win64" fn glRasterPos2i(x: i32, y: i32) { set_raster_pos(x as f64, y as f64, 0.0, 1.0); }
pub unsafe extern "win64" fn glRasterPos2s(x: i16, y: i16) { set_raster_pos(x as f64, y as f64, 0.0, 1.0); }
pub unsafe extern "win64" fn glRasterPos3i(x: i32, y: i32, z: i32) { set_raster_pos(x as f64, y as f64, z as f64, 1.0); }
pub unsafe extern "win64" fn glRasterPos3s(x: i16, y: i16, z: i16) { set_raster_pos(x as f64, y as f64, z as f64, 1.0); }
pub unsafe extern "win64" fn glRasterPos4i(x: i32, y: i32, z: i32, w: i32) { set_raster_pos(x as f64, y as f64, z as f64, w as f64); }
pub unsafe extern "win64" fn glRasterPos4s(x: i16, y: i16, z: i16, w: i16) { set_raster_pos(x as f64, y as f64, z as f64, w as f64); }
pub unsafe extern "win64" fn glRasterPos2fv(v: *const f32) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, 0.0, 1.0); } }
pub unsafe extern "win64" fn glRasterPos2dv(v: *const f64) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), 0.0, 1.0); } }
pub unsafe extern "win64" fn glRasterPos2iv(v: *const i32) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, 0.0, 1.0); } }
pub unsafe extern "win64" fn glRasterPos2sv(v: *const i16) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, 0.0, 1.0); } }
pub unsafe extern "win64" fn glRasterPos3fv(v: *const f32) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, 1.0); } }
pub unsafe extern "win64" fn glRasterPos3dv(v: *const f64) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), 1.0); } }
pub unsafe extern "win64" fn glRasterPos3iv(v: *const i32) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, 1.0); } }
pub unsafe extern "win64" fn glRasterPos3sv(v: *const i16) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, 1.0); } }
pub unsafe extern "win64" fn glRasterPos4fv(v: *const f32) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, std::ptr::read_unaligned(v.add(3)) as f64); } }
pub unsafe extern "win64" fn glRasterPos4dv(v: *const f64) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v), std::ptr::read_unaligned(v.add(1)), std::ptr::read_unaligned(v.add(2)), std::ptr::read_unaligned(v.add(3))); } }
pub unsafe extern "win64" fn glRasterPos4iv(v: *const i32) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, std::ptr::read_unaligned(v.add(3)) as f64); } }
pub unsafe extern "win64" fn glRasterPos4sv(v: *const i16) { if !v.is_null() { set_raster_pos(std::ptr::read_unaligned(v) as f64, std::ptr::read_unaligned(v.add(1)) as f64, std::ptr::read_unaligned(v.add(2)) as f64, std::ptr::read_unaligned(v.add(3)) as f64); } }

unsafe extern "win64" fn gl_rectf_impl(x1: f32, y1: f32, x2: f32, y2: f32) { draw_rect(x1 as f64, y1 as f64, x2 as f64, y2 as f64); }
crate::win64_bridge!(fn gl_rectf_impl(f32, f32, f32, f32) -> ());
unsafe extern "win64" fn gl_rectd_impl(x1: f64, y1: f64, x2: f64, y2: f64) { draw_rect(x1, y1, x2, y2); }
crate::win64_bridge!(fn gl_rectd_impl(f64, f64, f64, f64) -> ());
pub unsafe extern "win64" fn glRecti(x1: i32, y1: i32, x2: i32, y2: i32) { draw_rect(x1 as f64, y1 as f64, x2 as f64, y2 as f64); }
pub unsafe extern "win64" fn glRects(x1: i16, y1: i16, x2: i16, y2: i16) { draw_rect(x1 as f64, y1 as f64, x2 as f64, y2 as f64); }
pub unsafe extern "win64" fn glRectfv(v1: *const f32, v2: *const f32) {
    if !v1.is_null() && !v2.is_null() {
        draw_rect(std::ptr::read_unaligned(v1) as f64, std::ptr::read_unaligned(v1.add(1)) as f64, std::ptr::read_unaligned(v2) as f64, std::ptr::read_unaligned(v2.add(1)) as f64);
    }
}
pub unsafe extern "win64" fn glRectdv(v1: *const f64, v2: *const f64) {
    if !v1.is_null() && !v2.is_null() {
        draw_rect(std::ptr::read_unaligned(v1), std::ptr::read_unaligned(v1.add(1)), std::ptr::read_unaligned(v2), std::ptr::read_unaligned(v2.add(1)));
    }
}
pub unsafe extern "win64" fn glRectiv(v1: *const i32, v2: *const i32) {
    if !v1.is_null() && !v2.is_null() {
        draw_rect(std::ptr::read_unaligned(v1) as f64, std::ptr::read_unaligned(v1.add(1)) as f64, std::ptr::read_unaligned(v2) as f64, std::ptr::read_unaligned(v2.add(1)) as f64);
    }
}
pub unsafe extern "win64" fn glRectsv(v1: *const i16, v2: *const i16) {
    if !v1.is_null() && !v2.is_null() {
        draw_rect(std::ptr::read_unaligned(v1) as f64, std::ptr::read_unaligned(v1.add(1)) as f64, std::ptr::read_unaligned(v2) as f64, std::ptr::read_unaligned(v2.add(1)) as f64);
    }
}

// ---------------------------------------------------------------------------
// Textures (Shared Across wglShareLists)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn glGenTextures(n: i32, textures: *mut u32) {
    if n < 0 {
        with_current_ctx(|ctx| ctx.set_error(GL_INVALID_VALUE));
        return;
    }
    if n == 0 || textures.is_null() {
        return;
    }
    with_current_ctx(|ctx| {
        let ids = ctx
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .gen_textures(n as usize);
        for (i, id) in ids.into_iter().enumerate() {
            std::ptr::write_unaligned(textures.add(i), id);
        }
    });
}

pub unsafe extern "win64" fn glDeleteTextures(n: i32, textures: *const u32) {
    if n < 0 {
        with_current_ctx(|ctx| ctx.set_error(GL_INVALID_VALUE));
        return;
    }
    if n == 0 || textures.is_null() {
        return;
    }
    let mut ids = Vec::with_capacity(n as usize);
    for i in 0..n as usize {
        ids.push(std::ptr::read_unaligned(textures.add(i)));
    }
    with_current_ctx(|ctx| {
        let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            if id != 0 {
                sh.textures.remove(&id);
                if let Some(s) = &mut ctx.programmable {
                    s.forget_texture(id);
                }
                if ctx.bound_tex_1d == id {
                    ctx.bound_tex_1d = 0;
                }
                if ctx.bound_tex_2d == id {
                    ctx.bound_tex_2d = 0;
                }
            }
        }
    });
}

pub unsafe extern "win64" fn glBindTexture(target: u32, texture: u32) {
    with_current_ctx(|ctx| {
        if !matches!(target, GL_TEXTURE_1D | GL_TEXTURE_2D) {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        }
        if ctx.record_list_cmd(ListCommand::BindTexture(target, texture)) {
            return;
        }
        if texture != 0 {
            let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            let entry = sh
                .textures
                .entry(texture)
                .or_insert_with(|| TextureObj::new(target));
            if entry.target == 0 {
                entry.target = target;
            } else if ctx.programmable.is_some() && entry.target != target {
                drop(sh);
                ctx.set_error(GL_INVALID_OPERATION);
                return;
            }
        }
        match target {
            GL_TEXTURE_1D => ctx.bound_tex_1d = texture,
            GL_TEXTURE_2D => ctx.bound_tex_2d = texture,
            _ => {}
        }
    });
}

pub unsafe extern "win64" fn glIsTexture(texture: u32) -> u8 {
    if texture == 0 {
        return GL_FALSE;
    }
    with_current_ctx(|ctx| {
        let sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        if sh.textures.get(&texture).is_some_and(|t| ctx.programmable.is_none() || t.target != 0) {
            GL_TRUE
        } else {
            GL_FALSE
        }
    })
    .unwrap_or(GL_FALSE)
}

pub unsafe extern "win64" fn glAreTexturesResident(
    n: i32,
    textures: *const u32,
    residences: *mut u8,
) -> u8 {
    if n < 0 {
        with_current_ctx(|ctx| ctx.set_error(GL_INVALID_VALUE));
        return GL_FALSE;
    }
    if n == 0 || textures.is_null() {
        return GL_TRUE;
    }
    with_current_ctx(|ctx| {
        let sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = true;
        for i in 0..n as usize {
            let id = std::ptr::read_unaligned(textures.add(i));
            let res = id != 0 && sh.textures.contains_key(&id);
            if !res {
                all = false;
            }
            if !residences.is_null() {
                std::ptr::write_unaligned(residences.add(i), if res { GL_TRUE } else { GL_FALSE });
            }
        }
        if all { GL_TRUE } else { GL_FALSE }
    })
    .unwrap_or(GL_FALSE)
}

pub unsafe extern "win64" fn glPrioritizeTextures(
    n: i32,
    textures: *const u32,
    priorities: *const f32,
) {
    if n < 0 {
        with_current_ctx(|ctx| ctx.set_error(GL_INVALID_VALUE));
        return;
    }
    if n == 0 || textures.is_null() || priorities.is_null() {
        return;
    }
    with_current_ctx(|ctx| {
        let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..n as usize {
            let id = std::ptr::read_unaligned(textures.add(i));
            let prio = std::ptr::read_unaligned(priorities.add(i)).clamp(0.0, 1.0);
            if let Some(tex) = sh.textures.get_mut(&id) {
                tex.priority = prio;
            }
        }
    });
}

fn bound_tex_id(ctx: &GlContext, target: u32) -> Option<u32> {
    match target {
        GL_TEXTURE_1D => Some(ctx.bound_tex_1d),
        GL_TEXTURE_2D => Some(ctx.bound_tex_2d),
        _ => None,
    }
}

pub unsafe extern "win64" fn glTexImage2D(
    target: u32,
    level: i32,
    internal_format: i32,
    width: i32,
    height: i32,
    border: i32,
    format: u32,
    data_type: u32,
    pixels: *const c_void,
) {
    with_current_ctx(|ctx| {
        if level < 0 || width < 0 || height < 0 || (border != 0 && border != 1) {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        if target == GL_PROXY_TEXTURE_2D {
            return;
        }
        if target != GL_TEXTURE_2D {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        }
        let tex_id = ctx.bound_tex_2d;
        let comps = format_components(format);
        let bpc = type_byte_size(data_type);
        let row_bytes = (width as usize).saturating_mul(comps).saturating_mul(bpc);
        let align = ctx.unpack.alignment.max(1) as usize;
        let (stride, offset) = if ctx.programmable.is_some() {
            if border != 0 || !matches!(internal_format, 4 | 0x1908 | 0x8058) {
                ctx.set_error(GL_INVALID_OPERATION);
                return;
            }
            match programmable::pixels::upload(ctx, level, width, height, format, data_type, pixels) {
                Ok(layout) => layout,
                Err(e) => { ctx.set_error(e); return; }
            }
        } else {
            let stride = if ctx.unpack.row_length > 0 {
                (ctx.unpack.row_length as usize).saturating_mul(comps).saturating_mul(bpc)
            } else {
                (row_bytes + align - 1) / align * align
            };
            let skip_px = ctx.unpack.skip_pixels.max(0) as usize * comps * bpc;
            (stride, (ctx.unpack.skip_rows.max(0) as usize).saturating_mul(stride).saturating_add(skip_px))
        };
        let total = row_bytes.saturating_mul(height as usize);
        let mut buf = vec![0u8; total];
        if !pixels.is_null() && total > 0 {
            let src = pixels as *const u8;
            for y in 0..height as usize {
                let s_off = y.saturating_mul(stride).saturating_add(offset);
                let d_off = y * row_bytes;
                std::ptr::copy_nonoverlapping(src.add(s_off), buf.as_mut_ptr().add(d_off), row_bytes);
            }
        }
        let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        let tex = sh
            .textures
            .entry(tex_id)
            .or_insert_with(|| TextureObj::new(GL_TEXTURE_2D));
        tex.levels.insert(
            level,
            TextureLevel {
                width,
                height,
                border,
                internal_format,
                format,
                data_type,
                rgba_pixels: buf,
            },
        );
    });
}

pub unsafe extern "win64" fn glTexImage1D(
    target: u32,
    level: i32,
    internal_format: i32,
    width: i32,
    border: i32,
    format: u32,
    data_type: u32,
    pixels: *const c_void,
) {
    with_current_ctx(|ctx| {
        if level < 0 || width < 0 || (border != 0 && border != 1) {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        if target == GL_PROXY_TEXTURE_1D {
            return;
        }
        if target != GL_TEXTURE_1D {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        }
        let tex_id = ctx.bound_tex_1d;
        let comps = format_components(format);
        let bpc = type_byte_size(data_type);
        let total = (width as usize).saturating_mul(comps).saturating_mul(bpc);
        let mut buf = vec![0u8; total];
        if !pixels.is_null() && total > 0 {
            std::ptr::copy_nonoverlapping(pixels as *const u8, buf.as_mut_ptr(), total);
        }
        let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        let tex = sh
            .textures
            .entry(tex_id)
            .or_insert_with(|| TextureObj::new(GL_TEXTURE_1D));
        tex.levels.insert(
            level,
            TextureLevel {
                width,
                height: 1,
                border,
                internal_format,
                format,
                data_type,
                rgba_pixels: buf,
            },
        );
    });
}

pub unsafe extern "win64" fn glTexSubImage2D(
    target: u32,
    level: i32,
    xoffset: i32,
    yoffset: i32,
    width: i32,
    height: i32,
    format: u32,
    data_type: u32,
    pixels: *const c_void,
) {
    with_current_ctx(|ctx| {
        if pixels.is_null() {
            if ctx.programmable.is_some() && width != 0 && height != 0 {
                ctx.set_error(GL_INVALID_VALUE);
            }
            return;
        }
        if target != GL_TEXTURE_2D || level < 0 || width < 0 || height < 0 || xoffset < 0 || yoffset < 0 {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        let tex_id = ctx.bound_tex_2d;
        let unpack_align = ctx.unpack.alignment.max(1) as usize;
        let layout = if ctx.programmable.is_some() {
            match programmable::pixels::upload(ctx, level, width, height, format, data_type, pixels) {
                Ok(layout) => Some(layout),
                Err(e) => { ctx.set_error(e); return; }
            }
        } else {
            None
        };
        let mut oob = false;
        {
            let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(lvl) = sh.textures.get_mut(&tex_id).and_then(|t| t.levels.get_mut(&level)) {
                if xoffset > lvl.width - width || yoffset > lvl.height - height {
                    oob = true;
                } else if format == lvl.format && data_type == lvl.data_type {
                    let bpp = format_components(format) * type_byte_size(data_type);
                    let dst_stride = lvl.width as usize * bpp;
                    let src_row = width as usize * bpp;
                    let (src_stride, offset) = layout.unwrap_or(((src_row + unpack_align - 1) / unpack_align * unpack_align, 0));
                    for y in 0..height as usize {
                        let d_off = (yoffset as usize + y) * dst_stride + xoffset as usize * bpp;
                        let s_off = y * src_stride + offset;
                        if d_off + src_row <= lvl.rgba_pixels.len() {
                            std::ptr::copy_nonoverlapping(
                                (pixels as *const u8).add(s_off),
                                lvl.rgba_pixels.as_mut_ptr().add(d_off),
                                src_row,
                            );
                        }
                    }
                } else if layout.is_some() {
                    drop(sh);
                    ctx.set_error(GL_INVALID_OPERATION);
                    return;
                }
            } else if layout.is_some() {
                drop(sh);
                ctx.set_error(GL_INVALID_OPERATION);
                return;
            }
        }
        if oob {
            ctx.set_error(GL_INVALID_VALUE);
        }
    });
}

pub unsafe extern "win64" fn glTexSubImage1D(
    target: u32,
    level: i32,
    xoffset: i32,
    width: i32,
    format: u32,
    data_type: u32,
    pixels: *const c_void,
) {
    if pixels.is_null() || target != GL_TEXTURE_1D {
        return;
    }
    with_current_ctx(|ctx| {
        let tex_id = ctx.bound_tex_1d;
        let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(lvl) = sh.textures.get_mut(&tex_id).and_then(|t| t.levels.get_mut(&level)) {
            if xoffset >= 0 && width >= 0 && xoffset + width <= lvl.width && format == lvl.format && data_type == lvl.data_type {
                let bpp = format_components(format) * type_byte_size(data_type);
                let d_off = xoffset as usize * bpp;
                let n = width as usize * bpp;
                if d_off + n <= lvl.rgba_pixels.len() {
                    std::ptr::copy_nonoverlapping(
                        pixels as *const u8,
                        lvl.rgba_pixels.as_mut_ptr().add(d_off),
                        n,
                    );
                }
            }
        }
    });
}

pub unsafe extern "win64" fn glCopyTexImage1D(
    target: u32,
    level: i32,
    internal_format: u32,
    _x: i32,
    _y: i32,
    width: i32,
    border: i32,
) {
    if programmable::pixels::reject_copy() { return; }
    glTexImage1D(target, level, internal_format as i32, width, border, GL_RGBA, GL_UNSIGNED_BYTE, std::ptr::null());
}

pub unsafe extern "win64" fn glCopyTexImage2D(
    target: u32,
    level: i32,
    internal_format: u32,
    _x: i32,
    _y: i32,
    width: i32,
    height: i32,
    border: i32,
) {
    if programmable::pixels::reject_copy() { return; }
    glTexImage2D(target, level, internal_format as i32, width, height, border, GL_RGBA, GL_UNSIGNED_BYTE, std::ptr::null());
}

pub unsafe extern "win64" fn glCopyTexSubImage1D(_target: u32, _level: i32, _xoff: i32, _x: i32, _y: i32, _w: i32) {
    programmable::pixels::reject_copy();
}
pub unsafe extern "win64" fn glCopyTexSubImage2D(_target: u32, _level: i32, _xoff: i32, _yoff: i32, _x: i32, _y: i32, _w: i32, _h: i32) {
    programmable::pixels::reject_copy();
}

pub unsafe extern "win64" fn glTexParameteri(target: u32, pname: u32, param: i32) {
    with_current_ctx(|ctx| {
        let Some(tex_id) = bound_tex_id(ctx, target) else {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        };
        let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        let tex = sh.textures.entry(tex_id).or_insert_with(|| TextureObj::new(target));
        tex.params_i.insert(pname, param);
        tex.params_f.insert(pname, param as f32);
    });
}

unsafe extern "win64" fn gl_tex_parameterf_impl(target: u32, pname: u32, param: f32) {
    with_current_ctx(|ctx| {
        let Some(tex_id) = bound_tex_id(ctx, target) else {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        };
        let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        let tex = sh.textures.entry(tex_id).or_insert_with(|| TextureObj::new(target));
        tex.params_f.insert(pname, param);
        tex.params_i.insert(pname, param.round() as i32);
    });
}
crate::win64_bridge!(fn gl_tex_parameterf_impl(u32, u32, f32) -> ());

pub unsafe extern "win64" fn glTexParameteriv(target: u32, pname: u32, params: *const i32) {
    if !params.is_null() {
        glTexParameteri(target, pname, std::ptr::read_unaligned(params));
    }
}

pub unsafe extern "win64" fn glTexParameterfv(target: u32, pname: u32, params: *const f32) {
    if !params.is_null() {
        gl_tex_parameterf_impl(target, pname, std::ptr::read_unaligned(params));
    }
}

pub unsafe extern "win64" fn glGetTexParameteriv(target: u32, pname: u32, params: *mut i32) {
    if params.is_null() {
        return;
    }
    with_current_ctx(|ctx| {
        let Some(tex_id) = bound_tex_id(ctx, target) else {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        };
        let sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        let val = sh
            .textures
            .get(&tex_id)
            .and_then(|t| t.params_i.get(&pname).copied())
            .unwrap_or(0);
        std::ptr::write_unaligned(params, val);
    });
}

pub unsafe extern "win64" fn glGetTexParameterfv(target: u32, pname: u32, params: *mut f32) {
    if params.is_null() {
        return;
    }
    with_current_ctx(|ctx| {
        let Some(tex_id) = bound_tex_id(ctx, target) else {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        };
        let sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        let val = sh
            .textures
            .get(&tex_id)
            .and_then(|t| t.params_f.get(&pname).copied().or_else(|| t.params_i.get(&pname).map(|&i| i as f32)))
            .unwrap_or(0.0);
        std::ptr::write_unaligned(params, val);
    });
}

pub unsafe extern "win64" fn glGetTexLevelParameteriv(
    target: u32,
    level: i32,
    pname: u32,
    params: *mut i32,
) {
    if params.is_null() {
        return;
    }
    with_current_ctx(|ctx| {
        let Some(tex_id) = bound_tex_id(ctx, target) else {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        };
        let sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        let v = sh
            .textures
            .get(&tex_id)
            .and_then(|t| t.levels.get(&level))
            .map(|l| match pname {
                GL_TEXTURE_WIDTH => l.width,
                GL_TEXTURE_HEIGHT => l.height,
                GL_TEXTURE_INTERNAL_FORMAT => l.internal_format,
                GL_TEXTURE_BORDER => l.border,
                _ => 0,
            })
            .unwrap_or(0);
        std::ptr::write_unaligned(params, v);
    });
}

pub unsafe extern "win64" fn glGetTexLevelParameterfv(
    target: u32,
    level: i32,
    pname: u32,
    params: *mut f32,
) {
    if params.is_null() {
        return;
    }
    let mut v = 0i32;
    glGetTexLevelParameteriv(target, level, pname, &mut v);
    std::ptr::write_unaligned(params, v as f32);
}

pub unsafe extern "win64" fn glGetTexImage(
    target: u32,
    level: i32,
    format: u32,
    data_type: u32,
    pixels: *mut c_void,
) {
    if pixels.is_null() {
        return;
    }
    with_current_ctx(|ctx| {
        if ctx.programmable.is_some() {
            if let Err(e) = programmable::pixels::get_texture(ctx, target, level, format, data_type, pixels) {
                ctx.set_error(e);
            }
            return;
        }
        let Some(tex_id) = bound_tex_id(ctx, target) else {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        };
        let sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(lvl) = sh.textures.get(&tex_id).and_then(|t| t.levels.get(&level)) {
            if lvl.format == format && lvl.data_type == data_type && !lvl.rgba_pixels.is_empty() {
                std::ptr::copy_nonoverlapping(
                    lvl.rgba_pixels.as_ptr(),
                    pixels as *mut u8,
                    lvl.rgba_pixels.len(),
                );
            }
        }
    });
}

// TexEnv / TexGen
pub unsafe extern "win64" fn glTexEnvi(target: u32, pname: u32, param: i32) {
    with_current_ctx(|ctx| { ctx.tex_env_i.insert((target, pname), param); });
}
unsafe extern "win64" fn gl_tex_envf_impl(target: u32, pname: u32, param: f32) {
    with_current_ctx(|ctx| { ctx.tex_env_f.insert((target, pname), [param, 0.0, 0.0, 0.0]); });
}
crate::win64_bridge!(fn gl_tex_envf_impl(u32, u32, f32) -> ());
pub unsafe extern "win64" fn glTexEnviv(target: u32, pname: u32, params: *const i32) {
    if !params.is_null() { glTexEnvi(target, pname, std::ptr::read_unaligned(params)); }
}
pub unsafe extern "win64" fn glTexEnvfv(target: u32, pname: u32, params: *const f32) {
    if !params.is_null() {
        let v = std::ptr::read_unaligned(params);
        with_current_ctx(|ctx| { ctx.tex_env_f.insert((target, pname), [v, 0.0, 0.0, 0.0]); });
    }
}
pub unsafe extern "win64" fn glGetTexEnviv(target: u32, pname: u32, params: *mut i32) {
    if params.is_null() { return; }
    with_current_ctx(|ctx| {
        let v = ctx.tex_env_i.get(&(target, pname)).copied().unwrap_or(0);
        std::ptr::write_unaligned(params, v);
    });
}
pub unsafe extern "win64" fn glGetTexEnvfv(target: u32, pname: u32, params: *mut f32) {
    if params.is_null() { return; }
    with_current_ctx(|ctx| {
        let v = ctx.tex_env_f.get(&(target, pname)).map(|a| a[0]).unwrap_or(0.0);
        std::ptr::write_unaligned(params, v);
    });
}

pub unsafe extern "win64" fn glTexGeni(coord: u32, pname: u32, param: i32) {
    with_current_ctx(|ctx| { ctx.tex_gen_i.insert((coord, pname), param); });
}
unsafe extern "win64" fn gl_tex_genf_impl(coord: u32, pname: u32, param: f32) {
    with_current_ctx(|ctx| { ctx.tex_gen_d.insert((coord, pname), [param as f64, 0.0, 0.0, 0.0]); });
}
crate::win64_bridge!(fn gl_tex_genf_impl(u32, u32, f32) -> ());
unsafe extern "win64" fn gl_tex_gend_impl(coord: u32, pname: u32, param: f64) {
    with_current_ctx(|ctx| { ctx.tex_gen_d.insert((coord, pname), [param, 0.0, 0.0, 0.0]); });
}
crate::win64_bridge!(fn gl_tex_gend_impl(u32, u32, f64) -> ());
pub unsafe extern "win64" fn glTexGeniv(coord: u32, pname: u32, params: *const i32) {
    if !params.is_null() { glTexGeni(coord, pname, std::ptr::read_unaligned(params)); }
}
pub unsafe extern "win64" fn glTexGenfv(coord: u32, pname: u32, params: *const f32) {
    if !params.is_null() {
        let v = [std::ptr::read_unaligned(params) as f64, 0.0, 0.0, 0.0];
        with_current_ctx(|ctx| { ctx.tex_gen_d.insert((coord, pname), v); });
    }
}
pub unsafe extern "win64" fn glTexGendv(coord: u32, pname: u32, params: *const f64) {
    if !params.is_null() {
        let v = [std::ptr::read_unaligned(params), 0.0, 0.0, 0.0];
        with_current_ctx(|ctx| { ctx.tex_gen_d.insert((coord, pname), v); });
    }
}
pub unsafe extern "win64" fn glGetTexGeniv(coord: u32, pname: u32, params: *mut i32) {
    if params.is_null() { return; }
    with_current_ctx(|ctx| {
        let v = ctx.tex_gen_i.get(&(coord, pname)).copied().unwrap_or(0);
        std::ptr::write_unaligned(params, v);
    });
}
pub unsafe extern "win64" fn glGetTexGenfv(coord: u32, pname: u32, params: *mut f32) {
    if params.is_null() { return; }
    with_current_ctx(|ctx| {
        let v = ctx.tex_gen_d.get(&(coord, pname)).map(|a| a[0] as f32).unwrap_or(0.0);
        std::ptr::write_unaligned(params, v);
    });
}
pub unsafe extern "win64" fn glGetTexGendv(coord: u32, pname: u32, params: *mut f64) {
    if params.is_null() { return; }
    with_current_ctx(|ctx| {
        let v = ctx.tex_gen_d.get(&(coord, pname)).map(|a| a[0]).unwrap_or(0.0);
        std::ptr::write_unaligned(params, v);
    });
}

// ---------------------------------------------------------------------------
// Vertex Arrays & Draw Commands
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn glVertexPointer(size: i32, data_type: u32, stride: i32, ptr: *const c_void) {
    with_current_ctx(|ctx| {
        if programmable::array_bound(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        if !(2..=4).contains(&size) || stride < 0 {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        ctx.vertex_array = ArrayPointer { size, data_type, stride, ptr: ptr as usize };
    });
}

pub unsafe extern "win64" fn glNormalPointer(data_type: u32, stride: i32, ptr: *const c_void) {
    with_current_ctx(|ctx| {
        if programmable::array_bound(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        if stride < 0 { ctx.set_error(GL_INVALID_VALUE); return; }
        ctx.normal_array = ArrayPointer { size: 3, data_type, stride, ptr: ptr as usize };
    });
}

pub unsafe extern "win64" fn glColorPointer(size: i32, data_type: u32, stride: i32, ptr: *const c_void) {
    with_current_ctx(|ctx| {
        if programmable::array_bound(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        if !(3..=4).contains(&size) || stride < 0 { ctx.set_error(GL_INVALID_VALUE); return; }
        ctx.color_array = ArrayPointer { size, data_type, stride, ptr: ptr as usize };
    });
}

pub unsafe extern "win64" fn glTexCoordPointer(size: i32, data_type: u32, stride: i32, ptr: *const c_void) {
    with_current_ctx(|ctx| {
        if programmable::array_bound(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        if !(1..=4).contains(&size) || stride < 0 { ctx.set_error(GL_INVALID_VALUE); return; }
        ctx.texcoord_array = ArrayPointer { size, data_type, stride, ptr: ptr as usize };
    });
}

pub unsafe extern "win64" fn glIndexPointer(data_type: u32, stride: i32, ptr: *const c_void) {
    with_current_ctx(|ctx| {
        if programmable::array_bound(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        if stride < 0 { ctx.set_error(GL_INVALID_VALUE); return; }
        ctx.index_array = ArrayPointer { size: 1, data_type, stride, ptr: ptr as usize };
    });
}

pub unsafe extern "win64" fn glEdgeFlagPointer(stride: i32, ptr: *const c_void) {
    with_current_ctx(|ctx| {
        if programmable::array_bound(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        if stride < 0 { ctx.set_error(GL_INVALID_VALUE); return; }
        ctx.edge_flag_array = ArrayPointer { size: 1, data_type: GL_UNSIGNED_BYTE, stride, ptr: ptr as usize };
    });
}

pub unsafe extern "win64" fn glInterleavedArrays(_format: u32, _stride: i32, _pointer: *const c_void) {
    with_current_ctx(|ctx| {
        if ctx.programmable.is_some() { ctx.set_error(GL_INVALID_OPERATION); }
    });
}

pub unsafe extern "win64" fn glArrayElement(index: i32) {
    if index < 0 {
        return;
    }
    with_current_ctx(|ctx| {
        if programmable::active(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        let i = index as usize;
        if ctx.client_enabled.contains(&GL_COLOR_ARRAY) {
            let c = read_array_elem_f64(&ctx.color_array, i, [1.0, 1.0, 1.0, 1.0]);
            ctx.current_color = [c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32];
        }
        if ctx.client_enabled.contains(&GL_NORMAL_ARRAY) {
            let n = read_array_elem_f64(&ctx.normal_array, i, [0.0, 0.0, 1.0, 0.0]);
            ctx.current_normal = [n[0] as f32, n[1] as f32, n[2] as f32];
        }
        if ctx.client_enabled.contains(&GL_TEXTURE_COORD_ARRAY) {
            ctx.current_texcoord = read_array_elem_f64(&ctx.texcoord_array, i, [0.0, 0.0, 0.0, 1.0]);
        }
        if ctx.client_enabled.contains(&GL_VERTEX_ARRAY) && ctx.in_begin.is_some() {
            let pos = read_array_elem_f64(&ctx.vertex_array, i, [0.0, 0.0, 0.0, 1.0]);
            let rec = VertexRecord {
                pos,
                color: ctx.current_color,
                _normal: ctx.current_normal,
                _texcoord: ctx.current_texcoord,
            };
            ctx.immediate_verts.push(rec);
            ctx.total_vertices_submitted += 1;
        }
    });
}

pub unsafe extern "win64" fn glDrawArrays(mode: u32, first: i32, count: i32) {
    with_current_ctx(|ctx| {
        if mode > GL_POLYGON {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        }
        if count < 0 || first < 0 {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        if programmable::active(ctx) {
            programmable::draw(ctx, mode, first as u32, count as u32, None);
            return;
        }
        if count == 0 || !ctx.client_enabled.contains(&GL_VERTEX_ARRAY) || ctx.vertex_array.ptr == 0 {
            return;
        }
        let mut verts = Vec::with_capacity(count as usize);
        let has_color = ctx.client_enabled.contains(&GL_COLOR_ARRAY) && ctx.color_array.ptr != 0;
        let has_normal = ctx.client_enabled.contains(&GL_NORMAL_ARRAY) && ctx.normal_array.ptr != 0;
        let has_tc = ctx.client_enabled.contains(&GL_TEXTURE_COORD_ARRAY) && ctx.texcoord_array.ptr != 0;
        for i in (first as usize)..(first as usize + count as usize) {
            let pos = read_array_elem_f64(&ctx.vertex_array, i, [0.0, 0.0, 0.0, 1.0]);
            let color = if has_color {
                let c = read_array_elem_f64(&ctx.color_array, i, [1.0, 1.0, 1.0, 1.0]);
                [c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32]
            } else {
                ctx.current_color
            };
            let normal = if has_normal {
                let n = read_array_elem_f64(&ctx.normal_array, i, [0.0, 0.0, 1.0, 0.0]);
                [n[0] as f32, n[1] as f32, n[2] as f32]
            } else {
                ctx.current_normal
            };
            let texcoord = if has_tc {
                read_array_elem_f64(&ctx.texcoord_array, i, [0.0, 0.0, 0.0, 1.0])
            } else {
                ctx.current_texcoord
            };
            verts.push(VertexRecord { pos, color, _normal: normal, _texcoord: texcoord });
        }
        ctx.total_vertices_submitted += verts.len() as u64;
        ctx.rasterize_submitted_vertices(mode, &verts);
    });
}

pub unsafe extern "win64" fn glDrawElements(
    mode: u32,
    count: i32,
    index_type: u32,
    indices: *const c_void,
) {
    with_current_ctx(|ctx| {
        if mode > GL_POLYGON {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        }
        if count < 0 {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        if !matches!(index_type, GL_UNSIGNED_BYTE | GL_UNSIGNED_SHORT | GL_UNSIGNED_INT) {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        }
        if programmable::active(ctx) {
            programmable::draw(ctx, mode, 0, count as u32, Some((index_type, indices as usize)));
            return;
        }
        if programmable::elements_bound(ctx) {
            // A buffer byte offset is never a legacy client pointer.
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        if count == 0 || indices.is_null() || !ctx.client_enabled.contains(&GL_VERTEX_ARRAY) || ctx.vertex_array.ptr == 0 {
            return;
        }
        let mut verts = Vec::with_capacity(count as usize);
        let has_color = ctx.client_enabled.contains(&GL_COLOR_ARRAY) && ctx.color_array.ptr != 0;
        let has_normal = ctx.client_enabled.contains(&GL_NORMAL_ARRAY) && ctx.normal_array.ptr != 0;
        let has_tc = ctx.client_enabled.contains(&GL_TEXTURE_COORD_ARRAY) && ctx.texcoord_array.ptr != 0;
        for k in 0..count as usize {
            let idx = match index_type {
                GL_UNSIGNED_BYTE => std::ptr::read_unaligned((indices as *const u8).add(k)) as usize,
                GL_UNSIGNED_SHORT => std::ptr::read_unaligned((indices as *const u16).add(k)) as usize,
                GL_UNSIGNED_INT => std::ptr::read_unaligned((indices as *const u32).add(k)) as usize,
                _ => 0,
            };
            let pos = read_array_elem_f64(&ctx.vertex_array, idx, [0.0, 0.0, 0.0, 1.0]);
            let color = if has_color {
                let c = read_array_elem_f64(&ctx.color_array, idx, [1.0, 1.0, 1.0, 1.0]);
                [c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32]
            } else {
                ctx.current_color
            };
            let normal = if has_normal {
                let n = read_array_elem_f64(&ctx.normal_array, idx, [0.0, 0.0, 1.0, 0.0]);
                [n[0] as f32, n[1] as f32, n[2] as f32]
            } else {
                ctx.current_normal
            };
            let texcoord = if has_tc {
                read_array_elem_f64(&ctx.texcoord_array, idx, [0.0, 0.0, 0.0, 1.0])
            } else {
                ctx.current_texcoord
            };
            verts.push(VertexRecord { pos, color, _normal: normal, _texcoord: texcoord });
        }
        ctx.total_vertices_submitted += verts.len() as u64;
        ctx.rasterize_submitted_vertices(mode, &verts);
    });
}

// ---------------------------------------------------------------------------
// Pixel Read / Write / Store
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn glReadPixels(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    format: u32,
    data_type: u32,
    pixels: *mut c_void,
) {
    with_current_ctx(|ctx| {
        if pixels.is_null() {
            if ctx.programmable.is_some() && width != 0 && height != 0 {
                ctx.set_error(GL_INVALID_VALUE);
            }
            return;
        }
        if width < 0 || height < 0 {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        let comps = format_components(format);
        let bpc = type_byte_size(data_type);
        let row_bytes = (width as usize).saturating_mul(comps).saturating_mul(bpc);
        let align = ctx.pack.alignment.max(1) as usize;
        let (stride, offset) = if ctx.programmable.is_some() {
            match programmable::pixels::read(ctx, width, height, format, data_type, pixels) {
                Ok(layout) => layout,
                Err(e) => { ctx.set_error(e); return; }
            }
        } else {
            let stride = if ctx.pack.row_length > 0 {
                (ctx.pack.row_length as usize) * comps * bpc
            } else {
                (row_bytes + align - 1) / align * align
            };
            let skip_rows = ctx.pack.skip_rows.max(0) as usize;
            let skip_px = ctx.pack.skip_pixels.max(0) as usize * comps * bpc;
            (stride, skip_rows * stride + skip_px)
        };
        let dst = pixels as *mut u8;

        for row in 0..height as usize {
            let sy = y.saturating_add(row as i32);
            let row_base = row * stride + offset;
            for col in 0..width as usize {
                let sx = x.saturating_add(col as i32);
                let (rgba, depth) = if sx >= 0
                    && sy >= 0
                    && (sx as usize) < ctx.fb_width
                    && (sy as usize) < ctx.fb_height
                {
                    let idx = sy as usize * ctx.fb_width + sx as usize;
                    let off = idx * 4;
                    (
                        [
                            ctx.color_buffer[off],
                            ctx.color_buffer[off + 1],
                            ctx.color_buffer[off + 2],
                            ctx.color_buffer[off + 3],
                        ],
                        ctx.depth_buffer[idx],
                    )
                } else {
                    ([0, 0, 0, 0], 1.0)
                };
                let p = dst.add(row_base + col * comps * bpc);
                match (format, data_type) {
                    (GL_RGBA, GL_UNSIGNED_BYTE) => {
                        std::ptr::copy_nonoverlapping(rgba.as_ptr(), p, 4);
                    }
                    (GL_RGB, GL_UNSIGNED_BYTE) => {
                        std::ptr::copy_nonoverlapping(rgba.as_ptr(), p, 3);
                    }
                    (GL_BGRA_EXT, GL_UNSIGNED_BYTE) => {
                        let bgra = [rgba[2], rgba[1], rgba[0], rgba[3]];
                        std::ptr::copy_nonoverlapping(bgra.as_ptr(), p, 4);
                    }
                    (GL_BGR_EXT, GL_UNSIGNED_BYTE) => {
                        let bgr = [rgba[2], rgba[1], rgba[0]];
                        std::ptr::copy_nonoverlapping(bgr.as_ptr(), p, 3);
                    }
                    (GL_RGBA, GL_FLOAT) => {
                        for (c, &ch) in rgba.iter().enumerate() {
                            std::ptr::write_unaligned((p as *mut f32).add(c), ch as f32 / 255.0);
                        }
                    }
                    (GL_DEPTH_COMPONENT, GL_FLOAT) => {
                        std::ptr::write_unaligned(p as *mut f32, depth);
                    }
                    _ => {
                        for c in 0..comps {
                            if data_type == GL_UNSIGNED_BYTE {
                                std::ptr::write_unaligned(p.add(c), rgba[c.min(3)]);
                            } else if data_type == GL_FLOAT {
                                std::ptr::write_unaligned(
                                    (p as *mut f32).add(c),
                                    rgba[c.min(3)] as f32 / 255.0,
                                );
                            }
                        }
                    }
                }
            }
        }
    });
}

pub unsafe extern "win64" fn glDrawPixels(
    _width: i32,
    _height: i32,
    _format: u32,
    _data_type: u32,
    _pixels: *const c_void,
) {
    reject_programmable_pixels();
}

pub unsafe extern "win64" fn glCopyPixels(_x: i32, _y: i32, _width: i32, _height: i32, _ty: u32) {
    reject_programmable_pixels();
}

fn reject_programmable_pixels() {
    with_current_ctx(|ctx| {
        if programmable::active(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
        }
    });
}

unsafe extern "win64" fn gl_bitmap_impl(
    _width: i32,
    _height: i32,
    _xorig: f32,
    _yorig: f32,
    xmove: f32,
    ymove: f32,
    _bitmap: *const u8,
) {
    with_current_ctx(|ctx| {
        if programmable::active(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        ctx.current_raster_pos[0] += xmove as f64;
        ctx.current_raster_pos[1] += ymove as f64;
    });
}
crate::win64_bridge!(fn gl_bitmap_impl(i32, i32, f32, f32, f32, f32, *const u8) -> ());

pub unsafe extern "win64" fn glPixelStorei(pname: u32, param: i32) {
    with_current_ctx(|ctx| match pname {
        GL_PACK_SWAP_BYTES => ctx.pack.swap_bytes = param != 0,
        GL_PACK_LSB_FIRST => ctx.pack.lsb_first = param != 0,
        GL_PACK_ROW_LENGTH => {
            if param < 0 { ctx.set_error(GL_INVALID_VALUE); } else { ctx.pack.row_length = param; }
        }
        GL_PACK_SKIP_ROWS => {
            if param < 0 { ctx.set_error(GL_INVALID_VALUE); } else { ctx.pack.skip_rows = param; }
        }
        GL_PACK_SKIP_PIXELS => {
            if param < 0 { ctx.set_error(GL_INVALID_VALUE); } else { ctx.pack.skip_pixels = param; }
        }
        GL_PACK_ALIGNMENT => {
            if !matches!(param, 1 | 2 | 4 | 8) { ctx.set_error(GL_INVALID_VALUE); } else { ctx.pack.alignment = param; }
        }
        GL_UNPACK_SWAP_BYTES => ctx.unpack.swap_bytes = param != 0,
        GL_UNPACK_LSB_FIRST => ctx.unpack.lsb_first = param != 0,
        GL_UNPACK_ROW_LENGTH => {
            if param < 0 { ctx.set_error(GL_INVALID_VALUE); } else { ctx.unpack.row_length = param; }
        }
        GL_UNPACK_SKIP_ROWS => {
            if param < 0 { ctx.set_error(GL_INVALID_VALUE); } else { ctx.unpack.skip_rows = param; }
        }
        GL_UNPACK_SKIP_PIXELS => {
            if param < 0 { ctx.set_error(GL_INVALID_VALUE); } else { ctx.unpack.skip_pixels = param; }
        }
        GL_UNPACK_ALIGNMENT => {
            if !matches!(param, 1 | 2 | 4 | 8) { ctx.set_error(GL_INVALID_VALUE); } else { ctx.unpack.alignment = param; }
        }
        _ => ctx.set_error(GL_INVALID_ENUM),
    });
}

unsafe extern "win64" fn gl_pixel_storef_impl(pname: u32, param: f32) {
    glPixelStorei(pname, param.round() as i32);
}
crate::win64_bridge!(fn gl_pixel_storef_impl(u32, f32) -> ());

pub unsafe extern "win64" fn glPixelTransferi(pname: u32, param: i32) {
    gl_pixel_transferf_impl(pname, param as f32);
}
unsafe extern "win64" fn gl_pixel_transferf_impl(pname: u32, param: f32) {
    with_current_ctx(|ctx| {
        if ctx.programmable.is_some() {
            ctx.set_error(GL_INVALID_OPERATION);
        } else {
            ctx.pixel_transfer.insert(pname, param);
        }
    });
}
crate::win64_bridge!(fn gl_pixel_transferf_impl(u32, f32) -> ());
unsafe extern "win64" fn gl_pixel_zoom_impl(xfactor: f32, yfactor: f32) {
    with_current_ctx(|ctx| ctx.pixel_zoom = [xfactor, yfactor]);
}
crate::win64_bridge!(fn gl_pixel_zoom_impl(f32, f32) -> ());

pub unsafe extern "win64" fn glPixelMapfv(_map: u32, _mapsize: i32, _values: *const f32) {}
pub unsafe extern "win64" fn glPixelMapuiv(_map: u32, _mapsize: i32, _values: *const u32) {}
pub unsafe extern "win64" fn glPixelMapusv(_map: u32, _mapsize: i32, _values: *const u16) {}
pub unsafe extern "win64" fn glGetPixelMapfv(_map: u32, values: *mut f32) {
    if !values.is_null() { std::ptr::write_unaligned(values, 0.0); }
}
pub unsafe extern "win64" fn glGetPixelMapuiv(_map: u32, values: *mut u32) {
    if !values.is_null() { std::ptr::write_unaligned(values, 0); }
}
pub unsafe extern "win64" fn glGetPixelMapusv(_map: u32, values: *mut u16) {
    if !values.is_null() { std::ptr::write_unaligned(values, 0); }
}

// ---------------------------------------------------------------------------
// Display Lists & Attribute Stacks
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn glPushAttrib(_mask: u32) {
    with_current_ctx(|ctx| {
        if ctx.attrib_stack.len() >= MAX_ATTRIB_STACK {
            ctx.set_error(GL_STACK_OVERFLOW);
        } else {
            let snap = ctx.snapshot_attribs();
            ctx.attrib_stack.push(snap);
        }
    });
}

pub unsafe extern "win64" fn glPopAttrib() {
    with_current_ctx(|ctx| {
        if let Some(snap) = ctx.attrib_stack.pop() {
            ctx.restore_attribs(snap);
        } else {
            ctx.set_error(GL_STACK_UNDERFLOW);
        }
    });
}

pub unsafe extern "win64" fn glPushClientAttrib(_mask: u32) {
    with_current_ctx(|ctx| {
        if ctx.client_attrib_stack.len() >= MAX_ATTRIB_STACK {
            ctx.set_error(GL_STACK_OVERFLOW);
        } else {
            let snap = (ctx.client_enabled.clone(), ctx.pack.clone(), ctx.unpack.clone());
            ctx.client_attrib_stack.push(snap);
        }
    });
}

pub unsafe extern "win64" fn glPopClientAttrib() {
    with_current_ctx(|ctx| {
        if let Some((ce, p, u)) = ctx.client_attrib_stack.pop() {
            ctx.client_enabled = ce;
            ctx.pack = p;
            ctx.unpack = u;
        } else {
            ctx.set_error(GL_STACK_UNDERFLOW);
        }
    });
}

pub unsafe extern "win64" fn glGenLists(range: i32) -> u32 {
    if range < 0 {
        with_current_ctx(|ctx| ctx.set_error(GL_INVALID_VALUE));
        return 0;
    }
    if range == 0 {
        return 0;
    }
    with_current_ctx(|ctx| {
        ctx.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .gen_lists(range as u32)
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn glDeleteLists(list: u32, range: i32) {
    if range < 0 {
        with_current_ctx(|ctx| ctx.set_error(GL_INVALID_VALUE));
        return;
    }
    with_current_ctx(|ctx| {
        let mut sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..range as u32 {
            sh.lists.remove(&list.wrapping_add(i));
        }
    });
}

pub unsafe extern "win64" fn glIsList(list: u32) -> u8 {
    if list == 0 {
        return GL_FALSE;
    }
    with_current_ctx(|ctx| {
        if ctx
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lists
            .contains_key(&list)
        {
            GL_TRUE
        } else {
            GL_FALSE
        }
    })
    .unwrap_or(GL_FALSE)
}

pub unsafe extern "win64" fn glListBase(base: u32) {
    with_current_ctx(|ctx| ctx.list_base = base);
}

pub unsafe extern "win64" fn glNewList(list: u32, mode: u32) {
    with_current_ctx(|ctx| {
        if programmable::active(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        if list == 0 {
            ctx.set_error(GL_INVALID_VALUE);
            return;
        }
        if mode != 0x1300 && mode != 0x1301 {
            ctx.set_error(GL_INVALID_ENUM);
            return;
        }
        if ctx.compiling_list.is_some() {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        ctx.compiling_list = Some((list, mode, Vec::new()));
    });
}

pub unsafe extern "win64" fn glEndList() {
    with_current_ctx(|ctx| {
        let Some((list, _mode, cmds)) = ctx.compiling_list.take() else {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        };
        ctx.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lists
            .insert(list, DisplayList { commands: cmds });
    });
}

pub unsafe extern "win64" fn glCallList(list: u32) {
    with_current_ctx(|ctx| {
        if programmable::active(ctx) {
            ctx.set_error(GL_INVALID_OPERATION);
            return;
        }
        if ctx.record_list_cmd(ListCommand::CallList(list)) {
            return;
        }
        let cmds = ctx
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lists
            .get(&list)
            .map(|l| l.commands.clone());
        if let Some(c) = cmds {
            execute_list_commands(ctx, &c, 0);
        }
    });
}

pub unsafe extern "win64" fn glCallLists(n: i32, list_type: u32, lists: *const c_void) {
    if n <= 0 || lists.is_null() {
        return;
    }
    let base = with_current_ctx(|ctx| ctx.list_base).unwrap_or(0);
    for i in 0..n as usize {
        let offset = match list_type {
            GL_UNSIGNED_BYTE => std::ptr::read_unaligned((lists as *const u8).add(i)) as i32,
            GL_BYTE => std::ptr::read_unaligned((lists as *const i8).add(i)) as i32,
            GL_UNSIGNED_SHORT => std::ptr::read_unaligned((lists as *const u16).add(i)) as i32,
            GL_SHORT => std::ptr::read_unaligned((lists as *const i16).add(i)) as i32,
            GL_INT => std::ptr::read_unaligned((lists as *const i32).add(i)),
            GL_UNSIGNED_INT => std::ptr::read_unaligned((lists as *const u32).add(i)) as i32,
            _ => 0,
        };
        glCallList(base.wrapping_add(offset as u32));
    }
}

// ---------------------------------------------------------------------------
// Lighting, Materials, Fog, Clip Planes, Index, Selection, Evaluators
// ---------------------------------------------------------------------------

unsafe extern "win64" fn gl_lightf_impl(light: u32, pname: u32, param: f32) {
    with_current_ctx(|ctx| { ctx.lights.insert((light, pname), [param, 0.0, 0.0, 0.0]); });
}
crate::win64_bridge!(fn gl_lightf_impl(u32, u32, f32) -> ());
pub unsafe extern "win64" fn glLighti(light: u32, pname: u32, param: i32) {
    with_current_ctx(|ctx| { ctx.lights.insert((light, pname), [param as f32, 0.0, 0.0, 0.0]); });
}
pub unsafe extern "win64" fn glLightfv(light: u32, pname: u32, params: *const f32) {
    if params.is_null() { return; }
    let v = std::ptr::read_unaligned(params);
    with_current_ctx(|ctx| { ctx.lights.insert((light, pname), [v, 0.0, 0.0, 0.0]); });
}
pub unsafe extern "win64" fn glLightiv(light: u32, pname: u32, params: *const i32) {
    if params.is_null() { return; }
    let v = std::ptr::read_unaligned(params) as f32;
    with_current_ctx(|ctx| { ctx.lights.insert((light, pname), [v, 0.0, 0.0, 0.0]); });
}
pub unsafe extern "win64" fn glGetLightfv(light: u32, pname: u32, params: *mut f32) {
    if params.is_null() { return; }
    with_current_ctx(|ctx| {
        let v = ctx.lights.get(&(light, pname)).map(|a| a[0]).unwrap_or(0.0);
        std::ptr::write_unaligned(params, v);
    });
}
pub unsafe extern "win64" fn glGetLightiv(light: u32, pname: u32, params: *mut i32) {
    if params.is_null() { return; }
    with_current_ctx(|ctx| {
        let v = ctx.lights.get(&(light, pname)).map(|a| a[0].round() as i32).unwrap_or(0);
        std::ptr::write_unaligned(params, v);
    });
}

unsafe extern "win64" fn gl_light_modelf_impl(pname: u32, param: f32) {
    with_current_ctx(|ctx| { ctx.light_model.insert(pname, [param, 0.0, 0.0, 0.0]); });
}
crate::win64_bridge!(fn gl_light_modelf_impl(u32, f32) -> ());
pub unsafe extern "win64" fn glLightModeli(pname: u32, param: i32) {
    with_current_ctx(|ctx| { ctx.light_model.insert(pname, [param as f32, 0.0, 0.0, 0.0]); });
}
pub unsafe extern "win64" fn glLightModelfv(pname: u32, params: *const f32) {
    if !params.is_null() {
        let v = std::ptr::read_unaligned(params);
        with_current_ctx(|ctx| { ctx.light_model.insert(pname, [v, 0.0, 0.0, 0.0]); });
    }
}
pub unsafe extern "win64" fn glLightModeliv(pname: u32, params: *const i32) {
    if !params.is_null() {
        let v = std::ptr::read_unaligned(params) as f32;
        with_current_ctx(|ctx| { ctx.light_model.insert(pname, [v, 0.0, 0.0, 0.0]); });
    }
}

unsafe extern "win64" fn gl_materialf_impl(face: u32, pname: u32, param: f32) {
    with_current_ctx(|ctx| { ctx.materials.insert((face, pname), [param, 0.0, 0.0, 0.0]); });
}
crate::win64_bridge!(fn gl_materialf_impl(u32, u32, f32) -> ());
pub unsafe extern "win64" fn glMateriali(face: u32, pname: u32, param: i32) {
    with_current_ctx(|ctx| { ctx.materials.insert((face, pname), [param as f32, 0.0, 0.0, 0.0]); });
}
pub unsafe extern "win64" fn glMaterialfv(face: u32, pname: u32, params: *const f32) {
    if !params.is_null() {
        let v = std::ptr::read_unaligned(params);
        with_current_ctx(|ctx| { ctx.materials.insert((face, pname), [v, 0.0, 0.0, 0.0]); });
    }
}
pub unsafe extern "win64" fn glMaterialiv(face: u32, pname: u32, params: *const i32) {
    if !params.is_null() {
        let v = std::ptr::read_unaligned(params) as f32;
        with_current_ctx(|ctx| { ctx.materials.insert((face, pname), [v, 0.0, 0.0, 0.0]); });
    }
}
pub unsafe extern "win64" fn glGetMaterialfv(face: u32, pname: u32, params: *mut f32) {
    if params.is_null() { return; }
    with_current_ctx(|ctx| {
        let v = ctx.materials.get(&(face, pname)).map(|a| a[0]).unwrap_or(0.0);
        std::ptr::write_unaligned(params, v);
    });
}
pub unsafe extern "win64" fn glGetMaterialiv(face: u32, pname: u32, params: *mut i32) {
    if params.is_null() { return; }
    with_current_ctx(|ctx| {
        let v = ctx.materials.get(&(face, pname)).map(|a| a[0].round() as i32).unwrap_or(0);
        std::ptr::write_unaligned(params, v);
    });
}
pub unsafe extern "win64" fn glColorMaterial(_face: u32, _mode: u32) {}

unsafe extern "win64" fn gl_fogf_impl(pname: u32, param: f32) {
    with_current_ctx(|ctx| { ctx.fog_params.insert(pname, [param, 0.0, 0.0, 0.0]); });
}
crate::win64_bridge!(fn gl_fogf_impl(u32, f32) -> ());
pub unsafe extern "win64" fn glFogi(pname: u32, param: i32) {
    with_current_ctx(|ctx| { ctx.fog_params.insert(pname, [param as f32, 0.0, 0.0, 0.0]); });
}
pub unsafe extern "win64" fn glFogfv(pname: u32, params: *const f32) {
    if !params.is_null() {
        let v = std::ptr::read_unaligned(params);
        with_current_ctx(|ctx| { ctx.fog_params.insert(pname, [v, 0.0, 0.0, 0.0]); });
    }
}
pub unsafe extern "win64" fn glFogiv(pname: u32, params: *const i32) {
    if !params.is_null() {
        let v = std::ptr::read_unaligned(params) as f32;
        with_current_ctx(|ctx| { ctx.fog_params.insert(pname, [v, 0.0, 0.0, 0.0]); });
    }
}

pub unsafe extern "win64" fn glClipPlane(plane: u32, equation: *const f64) {
    if equation.is_null() { return; }
    let eq = [
        std::ptr::read_unaligned(equation),
        std::ptr::read_unaligned(equation.add(1)),
        std::ptr::read_unaligned(equation.add(2)),
        std::ptr::read_unaligned(equation.add(3)),
    ];
    with_current_ctx(|ctx| { ctx.clip_planes.insert(plane, eq); });
}

pub unsafe extern "win64" fn glGetClipPlane(plane: u32, equation: *mut f64) {
    if equation.is_null() { return; }
    with_current_ctx(|ctx| {
        let eq = ctx.clip_planes.get(&plane).copied().unwrap_or([0.0; 4]);
        for (i, &v) in eq.iter().enumerate() {
            std::ptr::write_unaligned(equation.add(i), v);
        }
    });
}

pub unsafe extern "win64" fn glPolygonStipple(_mask: *const u8) {}
pub unsafe extern "win64" fn glGetPolygonStipple(mask: *mut u8) {
    if !mask.is_null() {
        std::ptr::write_bytes(mask, 0xFF, 128);
    }
}

pub unsafe extern "win64" fn glIndexMask(_mask: u32) {}
unsafe extern "win64" fn gl_indexf_impl(c: f32) { with_current_ctx(|ctx| ctx.current_index = c as f64); }
crate::win64_bridge!(fn gl_indexf_impl(f32) -> ());
unsafe extern "win64" fn gl_indexd_impl(c: f64) { with_current_ctx(|ctx| ctx.current_index = c); }
crate::win64_bridge!(fn gl_indexd_impl(f64) -> ());
pub unsafe extern "win64" fn glIndexi(c: i32) { with_current_ctx(|ctx| ctx.current_index = c as f64); }
pub unsafe extern "win64" fn glIndexs(c: i16) { with_current_ctx(|ctx| ctx.current_index = c as f64); }
pub unsafe extern "win64" fn glIndexub(c: u8) { with_current_ctx(|ctx| ctx.current_index = c as f64); }
pub unsafe extern "win64" fn glIndexfv(c: *const f32) { if !c.is_null() { gl_indexf_impl(std::ptr::read_unaligned(c)); } }
pub unsafe extern "win64" fn glIndexdv(c: *const f64) { if !c.is_null() { gl_indexd_impl(std::ptr::read_unaligned(c)); } }
pub unsafe extern "win64" fn glIndexiv(c: *const i32) { if !c.is_null() { glIndexi(std::ptr::read_unaligned(c)); } }
pub unsafe extern "win64" fn glIndexsv(c: *const i16) { if !c.is_null() { glIndexs(std::ptr::read_unaligned(c)); } }
pub unsafe extern "win64" fn glIndexubv(c: *const u8) { if !c.is_null() { glIndexub(std::ptr::read_unaligned(c)); } }

pub unsafe extern "win64" fn glInitNames() { with_current_ctx(|ctx| ctx.name_stack.clear()); }
pub unsafe extern "win64" fn glLoadName(name: u32) {
    with_current_ctx(|ctx| {
        if let Some(last) = ctx.name_stack.last_mut() {
            *last = name;
        }
    });
}
pub unsafe extern "win64" fn glPushName(name: u32) {
    with_current_ctx(|ctx| ctx.name_stack.push(name));
}
pub unsafe extern "win64" fn glPopName() {
    with_current_ctx(|ctx| {
        if ctx.name_stack.pop().is_none() {
            ctx.set_error(GL_STACK_UNDERFLOW);
        }
    });
}
pub unsafe extern "win64" fn glSelectBuffer(size: i32, buffer: *mut u32) {
    with_current_ctx(|ctx| ctx.select_buffer = (buffer as *const () as usize, size));
}
pub unsafe extern "win64" fn glFeedbackBuffer(size: i32, ty: u32, buffer: *mut f32) {
    with_current_ctx(|ctx| ctx.feedback_buffer = (buffer as *const () as usize, size, ty));
}
pub unsafe extern "win64" fn glRenderMode(mode: u32) -> i32 {
    with_current_ctx(|ctx| {
        if !matches!(mode, GL_RENDER | GL_SELECT | GL_FEEDBACK) {
            ctx.set_error(GL_INVALID_ENUM);
            return 0;
        }
        ctx.render_mode = mode;
        0
    })
    .unwrap_or(0)
}
unsafe extern "win64" fn gl_pass_through_impl(_token: f32) {}
crate::win64_bridge!(fn gl_pass_through_impl(f32) -> ());

// Evaluators & debug entry
unsafe extern "win64" fn gl_eval_coord1f_impl(_u: f32) {}
crate::win64_bridge!(fn gl_eval_coord1f_impl(f32) -> ());
unsafe extern "win64" fn gl_eval_coord1d_impl(_u: f64) {}
crate::win64_bridge!(fn gl_eval_coord1d_impl(f64) -> ());
unsafe extern "win64" fn gl_eval_coord2f_impl(_u: f32, _v: f32) {}
crate::win64_bridge!(fn gl_eval_coord2f_impl(f32, f32) -> ());
unsafe extern "win64" fn gl_eval_coord2d_impl(_u: f64, _v: f64) {}
crate::win64_bridge!(fn gl_eval_coord2d_impl(f64, f64) -> ());
pub unsafe extern "win64" fn glEvalCoord1fv(_u: *const f32) {}
pub unsafe extern "win64" fn glEvalCoord1dv(_u: *const f64) {}
pub unsafe extern "win64" fn glEvalCoord2fv(_u: *const f32) {}
pub unsafe extern "win64" fn glEvalCoord2dv(_u: *const f64) {}
pub unsafe extern "win64" fn glEvalMesh1(_mode: u32, _i1: i32, _i2: i32) {}
pub unsafe extern "win64" fn glEvalMesh2(_mode: u32, _i1: i32, _i2: i32, _j1: i32, _j2: i32) {}
pub unsafe extern "win64" fn glEvalPoint1(_i: i32) {}
pub unsafe extern "win64" fn glEvalPoint2(_i: i32, _j: i32) {}
unsafe extern "win64" fn gl_map1f_impl(_t: u32, _u1: f32, _u2: f32, _stride: i32, _order: i32, _pts: *const f32) {}
crate::win64_bridge!(fn gl_map1f_impl(u32, f32, f32, i32, i32, *const f32) -> ());
unsafe extern "win64" fn gl_map1d_impl(_t: u32, _u1: f64, _u2: f64, _stride: i32, _order: i32, _pts: *const f64) {}
crate::win64_bridge!(fn gl_map1d_impl(u32, f64, f64, i32, i32, *const f64) -> ());
unsafe extern "win64" fn gl_map2f_impl(_t: u32, _u1: f32, _u2: f32, _ustride: i32, _uorder: i32, _v1: f32, _v2: f32, _vstride: i32, _vorder: i32, _pts: *const f32) {}
crate::win64_bridge!(fn gl_map2f_impl(u32, f32, f32, i32, i32, f32, f32, i32, i32, *const f32) -> ());
unsafe extern "win64" fn gl_map2d_impl(_t: u32, _u1: f64, _u2: f64, _ustride: i32, _uorder: i32, _v1: f64, _v2: f64, _vstride: i32, _vorder: i32, _pts: *const f64) {}
crate::win64_bridge!(fn gl_map2d_impl(u32, f64, f64, i32, i32, f64, f64, i32, i32, *const f64) -> ());
unsafe extern "win64" fn gl_map_grid1f_impl(_un: i32, _u1: f32, _u2: f32) {}
crate::win64_bridge!(fn gl_map_grid1f_impl(i32, f32, f32) -> ());
unsafe extern "win64" fn gl_map_grid1d_impl(_un: i32, _u1: f64, _u2: f64) {}
crate::win64_bridge!(fn gl_map_grid1d_impl(i32, f64, f64) -> ());
unsafe extern "win64" fn gl_map_grid2f_impl(_un: i32, _u1: f32, _u2: f32, _vn: i32, _v1: f32, _v2: f32) {}
crate::win64_bridge!(fn gl_map_grid2f_impl(i32, f32, f32, i32, f32, f32) -> ());
unsafe extern "win64" fn gl_map_grid2d_impl(_un: i32, _u1: f64, _u2: f64, _vn: i32, _v1: f64, _v2: f64) {}
crate::win64_bridge!(fn gl_map_grid2d_impl(i32, f64, f64, i32, f64, f64) -> ());
pub unsafe extern "win64" fn glGetMapdv(_target: u32, _query: u32, _v: *mut f64) {}
pub unsafe extern "win64" fn glGetMapfv(_target: u32, _query: u32, _v: *mut f32) {}
pub unsafe extern "win64" fn glGetMapiv(_target: u32, _query: u32, _v: *mut i32) {}
pub unsafe extern "win64" fn glDebugEntry(_unknown1: u32, _unknown2: u32) -> i32 { 0 }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgl_pixel_format_context_and_share_lists() {
        unsafe {
            let hdc = crate::misc::gdi32::CreateCompatibleDC(0);
            assert_ne!(hdc, 0);
            let hbm = crate::misc::gdi32::CreateBitmap(16, 16, 1, 32, std::ptr::null());
            assert_ne!(hbm, 0);
            let prev_bm = crate::misc::gdi32::SelectObject(hdc, hbm);
            let mut want = PIXELFORMATDESCRIPTOR {
                n_size: 40,
                n_version: 1,
                dw_flags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                i_pixel_type: PFD_TYPE_RGBA,
                c_color_bits: 32,
                c_alpha_bits: 8,
                c_depth_bits: 24,
                c_stencil_bits: 8,
                ..Default::default()
            };
            let pf = wglChoosePixelFormat(hdc, &want);
            assert_eq!(pf, 1);
            let mut desc = PIXELFORMATDESCRIPTOR::default();
            let max_pf = wglDescribePixelFormat(hdc, pf, 40, &mut desc);
            assert!(max_pf >= 4);
            assert_eq!(desc.c_depth_bits, 24);
            assert_eq!(desc.c_stencil_bits, 8);
            assert_eq!(wglSetPixelFormat(hdc, pf, &want), TRUE);
            assert_eq!(wglGetPixelFormat(hdc), pf);

            // Create two contexts and share texture namespace.
            let ctx1 = wglCreateContext(hdc);
            let ctx2 = wglCreateContext(hdc);
            assert_ne!(ctx1, 0);
            assert_ne!(ctx2, 0);
            assert_eq!(wglShareLists(ctx1, ctx2), TRUE);

            assert_eq!(wglMakeCurrent(hdc, ctx1), TRUE);
            assert_eq!(wglGetCurrentContext(), ctx1);
            assert_eq!(wglGetCurrentDC(), hdc);

            // wglGetProcAddress resolves WGL extensions and core GL functions.
            let ext_fn = wglGetProcAddress(b"wglGetExtensionsStringARB\0".as_ptr());
            assert!(!ext_fn.is_null());
            assert!(wglGetProcAddress(b"glNonExistentExtensionXYZ\0".as_ptr()).is_null());

            // Create texture in ctx1, verify visible in ctx2 via wglShareLists.
            let mut tex = 0u32;
            glGenTextures(1, &mut tex);
            assert_ne!(tex, 0);
            glBindTexture(GL_TEXTURE_2D, tex);
            let pixels = [255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
            glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA as i32, 2, 2, 0, GL_RGBA, GL_UNSIGNED_BYTE, pixels.as_ptr() as *const c_void);
            glTexParameteri(GL_TEXTURE_2D, state::GL_TEXTURE_MIN_FILTER, state::GL_LINEAR as i32);

            assert_eq!(wglMakeCurrent(hdc, ctx2), TRUE);
            assert_eq!(glIsTexture(tex), GL_TRUE);
            glBindTexture(GL_TEXTURE_2D, tex);
            let mut w = 0i32;
            glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, state::GL_TEXTURE_WIDTH, &mut w);
            assert_eq!(w, 2);

            let mut readback = [0u8; 16];
            glGetTexImage(GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_BYTE, readback.as_mut_ptr() as *mut c_void);
            assert_eq!(readback, pixels);

            // wglUseFontOutlinesA writes glyph metrics.
            let mut gmf = [GLYPHMETRICSFLOAT::default(); 2];
            assert_eq!(wglUseFontOutlinesA(hdc, 65, 2, 100, 0.0, 0.1, 0, gmf.as_mut_ptr()), TRUE);
            assert!(gmf[0].cell_inc_x > 0.0);
            assert_eq!(wglSwapBuffers(hdc), TRUE);

            want.c_depth_bits = 16;
            assert!(wglChoosePixelFormat(hdc, &want) >= 1);

            assert_eq!(wglMakeCurrent(0, 0), TRUE);
            assert_eq!(wglGetCurrentContext(), 0);
            assert_eq!(wglDeleteContext(ctx1), TRUE);
            assert_eq!(wglDeleteContext(ctx2), TRUE);
            crate::misc::gdi32::SelectObject(hdc, prev_bm);
            assert_eq!(crate::misc::gdi32::DeleteObject(hbm), TRUE);
            assert_eq!(crate::misc::gdi32::DeleteDC(hdc), TRUE);
        }
    }

    #[test]
    fn wgl_swap_buffers_presents_to_dib_and_rejects_unbacked_dcs() {
        unsafe {
            // 1. Memory DC backed by a real 16x16 32bpp HBITMAP receives flipped OpenGL pixels.
            let hdc = crate::misc::gdi32::CreateCompatibleDC(0);
            let hbm = crate::misc::gdi32::CreateBitmap(16, 16, 1, 32, std::ptr::null());
            let prev_bm = crate::misc::gdi32::SelectObject(hdc, hbm);
            let ctx = wglCreateContext(hdc);
            assert_eq!(wglMakeCurrent(hdc, ctx), TRUE);

            glViewport(0, 0, 16, 16);
            glMatrixMode(GL_PROJECTION);
            glLoadIdentity();
            glOrtho(0.0, 16.0, 0.0, 16.0, -1.0, 1.0);
            glMatrixMode(GL_MODELVIEW);
            glLoadIdentity();

            // Clear to blue, draw red quad in OpenGL top-left (x=0..8, y=8..16 => GDI y=0..8).
            glClearColor(0.0, 0.0, 1.0, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
            glBegin(GL_QUADS);
            glColor4f(1.0, 0.0, 0.0, 1.0);
            glVertex2f(0.0, 8.0);
            glVertex2f(8.0, 8.0);
            glVertex2f(8.0, 16.0);
            glVertex2f(0.0, 16.0);
            glEnd();

            assert_eq!(wglSwapBuffers(hdc), TRUE);
            // GDI (3, 3) is top-left => red (0x000000FF); GDI (3, 12) is bottom-left => blue (0x00FF0000).
            assert_eq!(crate::misc::gdi32::GetPixel(hdc, 3, 3), 0x0000_00FF);
            assert_eq!(crate::misc::gdi32::GetPixel(hdc, 3, 12), 0x00FF_0000);
            assert_eq!(crate::misc::gdi32::GetPixel(hdc, 12, 3), 0x00FF_0000);

            // gdi32::SwapBuffers forwards to the same presentation path.
            glClearColor(0.0, 1.0, 0.0, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
            assert_eq!(crate::misc::gdi32::SwapBuffers(hdc), TRUE);
            assert_eq!(crate::misc::gdi32::GetPixel(hdc, 3, 3), 0x0000_FF00);

            // Overlay planes are unsupported and must fail honestly.
            assert_eq!(wglSwapLayerBuffers(hdc, 2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(wglSwapLayerBuffers(hdc, 1), TRUE);

            assert_eq!(wglMakeCurrent(0, 0), TRUE);
            assert_eq!(wglDeleteContext(ctx), TRUE);
            crate::misc::gdi32::SelectObject(hdc, prev_bm);
            assert_eq!(crate::misc::gdi32::DeleteObject(hbm), TRUE);
            assert_eq!(crate::misc::gdi32::DeleteDC(hdc), TRUE);

            // 2. Unbacked/fake HDC must fail with ERROR_INVALID_HANDLE (no fake success).
            let fake_hdc = 0xDEAD_5001usize;
            let fake_ctx = wglCreateContext(fake_hdc);
            assert_eq!(wglMakeCurrent(fake_hdc, fake_ctx), TRUE);
            assert_eq!(wglSwapBuffers(fake_hdc), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(wglMakeCurrent(0, 0), TRUE);
            assert_eq!(wglDeleteContext(fake_ctx), TRUE);

            // 3. Memory DC without a selected bitmap must fail with ERROR_INVALID_HANDLE.
            let empty_dc = crate::misc::gdi32::CreateCompatibleDC(0);
            let empty_ctx = wglCreateContext(empty_dc);
            assert_eq!(wglMakeCurrent(empty_dc, empty_ctx), TRUE);
            assert_eq!(wglSwapBuffers(empty_dc), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(wglMakeCurrent(0, 0), TRUE);
            assert_eq!(wglDeleteContext(empty_ctx), TRUE);
            assert_eq!(crate::misc::gdi32::DeleteDC(empty_dc), TRUE);

            // 4. Headless window DC without a native CAMetalLayer must fail with ERROR_NOT_SUPPORTED.
            let win_dc = crate::misc::gdi32::window_dc(0x0009_9100);
            let win_ctx = wglCreateContext(win_dc);
            assert_eq!(wglMakeCurrent(win_dc, win_ctx), TRUE);
            assert_eq!(wglSwapBuffers(win_dc), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(wglMakeCurrent(0, 0), TRUE);
            assert_eq!(wglDeleteContext(win_ctx), TRUE);
        }
    }

    #[test]
    fn matrix_stack_clear_rasterize_and_read_pixels() {
        unsafe {
            let hdc = 0x5002usize;
            let ctx = wglCreateContext(hdc);
            assert_eq!(wglMakeCurrent(hdc, ctx), TRUE);

            let vendor = crate::strings::read_ansi_z(glGetString(GL_VENDOR), 128);
            assert!(vendor.contains("Port Factory"));
            assert_eq!(glGetError(), GL_NO_ERROR);

            // Matrix stack math.
            glMatrixMode(GL_MODELVIEW);
            glLoadIdentity();
            glPushMatrix();
            glTranslatef(10.0, 20.0, 30.0);
            glScalef(2.0, 3.0, 4.0);
            let mut mv = [0.0f32; 16];
            glGetFloatv(GL_MODELVIEW_MATRIX, mv.as_mut_ptr());
            assert!((mv[0] - 2.0).abs() < 1e-5);
            assert!((mv[5] - 3.0).abs() < 1e-5);
            assert!((mv[10] - 4.0).abs() < 1e-5);
            assert!((mv[12] - 10.0).abs() < 1e-5);
            assert!((mv[13] - 20.0).abs() < 1e-5);
            assert!((mv[14] - 30.0).abs() < 1e-5);
            glPopMatrix();
            glGetFloatv(GL_MODELVIEW_MATRIX, mv.as_mut_ptr());
            assert!((mv[0] - 1.0).abs() < 1e-5 && mv[12].abs() < 1e-5);
            // Popping past bottom sets GL_STACK_UNDERFLOW.
            glPopMatrix();
            assert_eq!(glGetError(), GL_STACK_UNDERFLOW);
            assert_eq!(glGetError(), GL_NO_ERROR);

            // Viewport, clear, immediate-mode quad draw, and glReadPixels verification!
            glViewport(0, 0, 16, 16);
            glMatrixMode(GL_PROJECTION);
            glLoadIdentity();
            glOrtho(0.0, 16.0, 0.0, 16.0, -1.0, 1.0);
            glMatrixMode(GL_MODELVIEW);
            glLoadIdentity();

            glClearColor(0.0, 0.0, 1.0, 1.0);
            glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);

            glBegin(GL_QUADS);
            glColor4f(1.0, 0.0, 0.0, 1.0);
            glVertex2f(4.0, 4.0);
            glVertex2f(12.0, 4.0);
            glVertex2f(12.0, 12.0);
            glVertex2f(4.0, 12.0);
            glEnd();

            let mut px = [0u8; 4];
            glReadPixels(1, 1, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px.as_mut_ptr() as *mut c_void);
            assert_eq!(px, [0, 0, 255, 255], "corner pixel should be cleared blue");
            glReadPixels(8, 8, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px.as_mut_ptr() as *mut c_void);
            assert_eq!(px, [255, 0, 0, 255], "center pixel should be rasterized red");

            // DrawArrays & Display Lists.
            let tri_verts: [f32; 6] = [0.0, 0.0, 4.0, 0.0, 0.0, 4.0];
            glEnableClientState(state::GL_VERTEX_ARRAY);
            glVertexPointer(2, GL_FLOAT, 0, tri_verts.as_ptr() as *const c_void);
            glColor4f(0.0, 1.0, 0.0, 1.0);
            glDrawArrays(GL_TRIANGLES, 0, 3);
            glReadPixels(1, 1, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px.as_mut_ptr() as *mut c_void);
            assert_eq!(px, [0, 255, 0, 255], "triangle draw via glDrawArrays should overwrite (1,1) green");

            let list = glGenLists(1);
            assert_ne!(list, 0);
            glNewList(list, 0x1300); // GL_COMPILE
            glClearColor(1.0, 1.0, 0.0, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
            glEndList();
            glCallList(list);
            glReadPixels(8, 8, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px.as_mut_ptr() as *mut c_void);
            assert_eq!(px, [255, 255, 0, 255]);
            glDeleteLists(list, 1);

            assert_eq!(wglMakeCurrent(0, 0), TRUE);
            assert_eq!(wglDeleteContext(ctx), TRUE);
        }
    }

    #[test]
    fn exports_present_in_opengl32_table() {
        for name in [
            "wglCreateContext",
            "wglDeleteContext",
            "wglMakeCurrent",
            "wglGetCurrentContext",
            "wglGetCurrentDC",
            "wglGetProcAddress",
            "wglShareLists",
            "wglChoosePixelFormat",
            "wglDescribePixelFormat",
            "wglGetPixelFormat",
            "wglSetPixelFormat",
            "wglSwapBuffers",
            "wglCopyContext",
            "wglUseFontBitmapsA",
            "wglUseFontBitmapsW",
            "wglUseFontOutlinesA",
            "wglUseFontOutlinesW",
            "wglCreateLayerContext",
            "wglDescribeLayerPlane",
            "wglSwapLayerBuffers",
            "glGetString",
            "glGetIntegerv",
            "glGetFloatv",
            "glGetBooleanv",
            "glGetError",
            "glEnable",
            "glDisable",
            "glViewport",
            "glScissor",
            "glClearColor",
            "glClear",
            "glFlush",
            "glFinish",
            "glBegin",
            "glEnd",
            "glVertex3f",
            "glColor4f",
            "glTexCoord2f",
            "glMatrixMode",
            "glLoadIdentity",
            "glLoadMatrixf",
            "glMultMatrixf",
            "glPushMatrix",
            "glPopMatrix",
            "glOrtho",
            "glFrustum",
            "glTranslatef",
            "glRotatef",
            "glScalef",
            "glGenTextures",
            "glDeleteTextures",
            "glBindTexture",
            "glTexImage2D",
            "glTexParameteri",
            "glDrawArrays",
            "glDrawElements",
            "glReadPixels",
        ] {
            assert!(
                crate::lookup("opengl32.dll", name).is_some(),
                "missing opengl32.dll export {name}"
            );
        }
    }
}
