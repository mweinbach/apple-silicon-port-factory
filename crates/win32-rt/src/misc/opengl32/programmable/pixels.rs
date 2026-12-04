//! Pixel stores used by programmable texture uploads and framebuffer reads.
//! The caller still owns the guest allocation. Check all offset arithmetic
//! and honor GL's aligned row length even when pixels start inside a larger image.
use super::*;

fn rows(
    store: &PixelStoreState,
    width: i32,
    height: i32,
    bytes: usize,
    address: usize,
) -> Result<(usize, usize)> {
    if !(0..=MAX_TEXTURE_SIZE).contains(&width) || !(0..=MAX_TEXTURE_SIZE).contains(&height) {
        return Err(GL_INVALID_VALUE);
    }
    if width == 0 || height == 0 {
        return Ok((0, 0));
    }
    let length = if store.row_length == 0 {
        width
    } else {
        store.row_length
    };
    let alignment = store.alignment as usize;
    let stride = (length as usize * bytes).div_ceil(alignment) * alignment;
    let offset = (store.skip_rows as usize)
        .checked_mul(stride)
        .and_then(|n| n.checked_add(store.skip_pixels as usize * bytes))
        .ok_or(GL_INVALID_VALUE)?;
    let end = (height as usize - 1)
        .checked_mul(stride)
        .and_then(|n| n.checked_add(offset))
        .and_then(|n| n.checked_add(width as usize * bytes))
        .ok_or(GL_INVALID_VALUE)?;
    if end > isize::MAX as usize || address.checked_add(end).is_none() {
        return Err(GL_INVALID_VALUE);
    }
    Ok((stride, offset))
}

pub fn upload(
    ctx: &GlContext,
    level: i32,
    width: i32,
    height: i32,
    format: u32,
    ty: u32,
    pixels: *const c_void,
) -> Result<(usize, usize)> {
    if ctx.bound_tex_2d == 0
        || level != 0
        || format != GL_RGBA
        || ty != GL_UNSIGNED_BYTE
        || !ctx.pixel_transfer.is_empty()
    {
        return Err(reject(
            "upload requires a named RGBA8 texture, level zero and no pixel transfers",
        ));
    }
    rows(&ctx.unpack, width, height, 4, pixels as usize)
}

pub fn read(
    ctx: &GlContext,
    width: i32,
    height: i32,
    format: u32,
    ty: u32,
    pixels: *mut c_void,
) -> Result<(usize, usize)> {
    if ctx.read_buffer != GL_BACK || !ctx.pixel_transfer.is_empty() {
        return Err(reject(
            "readback requires the back buffer and no pixel transfers",
        ));
    }
    let bytes = match (format, ty) {
        (GL_RGBA | GL_BGRA_EXT, GL_UNSIGNED_BYTE) => 4,
        (GL_RGB | GL_BGR_EXT, GL_UNSIGNED_BYTE) => 3,
        (GL_RGBA, GL_FLOAT) if !ctx.pack.swap_bytes => 16,
        (GL_DEPTH_COMPONENT, GL_FLOAT) if !ctx.pack.swap_bytes => 4,
        _ => return Err(reject("unsupported readback format, type or byte order")),
    };
    rows(&ctx.pack, width, height, bytes, pixels as usize)
}

pub unsafe fn get_texture(
    ctx: &GlContext,
    target: u32,
    level: i32,
    format: u32,
    ty: u32,
    pixels: *mut c_void,
) -> Result<()> {
    if target != GL_TEXTURE_2D
        || level != 0
        || format != GL_RGBA
        || ty != GL_UNSIGNED_BYTE
        || ctx.bound_tex_2d == 0
        || !ctx.pixel_transfer.is_empty()
    {
        return Err(GL_INVALID_OPERATION);
    }
    let sh = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
    let image = sh
        .textures
        .get(&ctx.bound_tex_2d)
        .and_then(|t| t.levels.get(&level))
        .ok_or(GL_INVALID_OPERATION)?;
    if image.format != format || image.data_type != ty {
        return Err(GL_INVALID_OPERATION);
    }
    let (stride, offset) = rows(&ctx.pack, image.width, image.height, 4, pixels as usize)?;
    if image.width == 0 {
        return Ok(());
    }
    for (i, row) in image
        .rgba_pixels
        .chunks_exact(image.width as usize * 4)
        .enumerate()
    {
        ptr::copy_nonoverlapping(
            row.as_ptr(),
            pixels.cast::<u8>().add(offset + i * stride),
            row.len(),
        );
    }
    Ok(())
}

pub fn reject_copy() -> bool {
    with_current_ctx(|ctx| {
        if ctx.programmable.is_some() {
            ctx.set_error(GL_INVALID_OPERATION);
            true
        } else {
            false
        }
    })
    .unwrap_or(false)
}
