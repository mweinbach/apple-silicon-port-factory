use super::buffers::triple;
use super::*;

#[repr(C)]
#[derive(Clone, Copy)]
struct ImageDesc {
    kind: u32,
    width: usize,
    height: usize,
    depth: usize,
    count: usize,
    row: usize,
    slice: usize,
    levels: u32,
    samples: u32,
    buffer: Handle,
}
const _: () = assert!(std::mem::size_of::<ImageDesc>() == 72);
type Format = *const [u32; 2];

unsafe fn unsupported_image(context: Handle, err: *mut i32) -> Handle {
    let code = if cpu::exists(Kind::Context, context) {
        CL_INVALID_OPERATION
    } else {
        CL_INVALID_CONTEXT
    };
    fail(err, code)
}

fn image_queue(q: Handle) -> i32 {
    if cpu::exists(Kind::Queue, q) {
        CL_INVALID_MEM_OBJECT
    } else {
        CL_INVALID_COMMAND_QUEUE
    }
}

pub unsafe extern "win64" fn clGetSupportedImageFormats(
    context: Handle,
    flags: u64,
    kind: u32,
    n: u32,
    formats: *mut [u32; 2],
    count: *mut u32,
) -> i32 {
    if context.is_null() {
        return CL_INVALID_CONTEXT;
    }
    if (n == 0 && !formats.is_null())
        || (formats.is_null() && count.is_null())
        || !(0x10f1..=0x10f6).contains(&kind)
    {
        return CL_INVALID_VALUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clGetSupportedImageFormats(Handle, u64, u32, u32, *mut [u32; 2], *mut u32)
        );
        return counted(n, formats, count, |out, len| {
            f(context, flags, kind, n, out, len)
        });
    }
    if !cpu::exists(Kind::Context, context) {
        return CL_INVALID_CONTEXT;
    }
    if flags & !0x3bf != 0
        || (flags & 7).count_ones() > 1
        || (flags & 0x380).count_ones() > 1
        || (flags & 8 != 0 && flags & 0x30 != 0)
    {
        return CL_INVALID_VALUE;
    }
    // No CPU images. Leave the caller's format storage intact.
    write_opt(count, 0);
    CL_SUCCESS
}

pub unsafe extern "win64" fn clCreateImage(
    context: Handle,
    flags: u64,
    format: Format,
    desc: Input,
    host: Handle,
    err: *mut i32,
) -> Handle {
    if context.is_null() {
        return fail(err, CL_INVALID_CONTEXT);
    }
    if !readable(format, 1) {
        return fail(err, CL_INVALID_IMAGE_FORMAT_DESCRIPTOR);
    }
    if !readable(desc.cast::<ImageDesc>(), 1) {
        return fail(err, CL_INVALID_IMAGE_DESCRIPTOR);
    }
    let desc = desc.cast::<ImageDesc>().read_unaligned();
    if !(0x10f1..=0x10f6).contains(&desc.kind) {
        return fail(err, CL_INVALID_IMAGE_DESCRIPTOR);
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clCreateImage(Handle, u64, Format, *const ImageDesc, Handle, *mut i32),
            err
        );
        let fmt = format.read_unaligned();
        return create(err, |e| f(context, flags, &fmt, &desc, host, e));
    }
    let _ = (flags, host);
    unsupported_image(context, err)
}

pub unsafe extern "win64" fn clCreateImage2D(
    context: Handle,
    flags: u64,
    format: Format,
    width: usize,
    height: usize,
    row: usize,
    host: Handle,
    err: *mut i32,
) -> Handle {
    let desc = ImageDesc {
        kind: 0x10f1,
        width,
        height,
        depth: 0,
        count: 0,
        row,
        slice: 0,
        levels: 0,
        samples: 0,
        buffer: null_mut(),
    };
    clCreateImage(
        context,
        flags,
        format,
        (&desc as *const ImageDesc).cast(),
        host,
        err,
    )
}

pub unsafe extern "win64" fn clCreateImage3D(
    context: Handle,
    flags: u64,
    format: Format,
    width: usize,
    height: usize,
    depth: usize,
    row: usize,
    slice: usize,
    host: Handle,
    err: *mut i32,
) -> Handle {
    let desc = ImageDesc {
        kind: 0x10f2,
        width,
        height,
        depth,
        count: 0,
        row,
        slice,
        levels: 0,
        samples: 0,
        buffer: null_mut(),
    };
    clCreateImage(
        context,
        flags,
        format,
        (&desc as *const ImageDesc).cast(),
        host,
        err,
    )
}

pub unsafe extern "win64" fn clCreateSampler(
    context: Handle,
    normalized: u32,
    address: u32,
    filter: u32,
    err: *mut i32,
) -> Handle {
    if context.is_null() {
        return fail(err, CL_INVALID_CONTEXT);
    }
    if normalized > 1
        || !(0x1130..=0x1134).contains(&address)
        || !(0x1140..=0x1141).contains(&filter)
        || (normalized == 0 && matches!(address, 0x1133 | 0x1134))
    {
        return fail(err, CL_INVALID_VALUE);
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(cl, clCreateSampler(Handle, u32, u32, u32, *mut i32), err);
        return create(err, |e| f(context, normalized, address, filter, e));
    }
    unsupported_image(context, err)
}

macro_rules! image_io {
    ($name:ident,$ptr:ty) => {
        pub unsafe extern "win64" fn $name(
            q: Handle,
            image: Handle,
            blocking: u32,
            origin: Triple,
            region: Triple,
            row: usize,
            slice: usize,
            host: $ptr,
            n: u32,
            wait: Handles,
            out: Out,
        ) -> i32 {
            if q.is_null() {
                return CL_INVALID_COMMAND_QUEUE;
            }
            if image.is_null() {
                return CL_INVALID_MEM_OBJECT;
            }
            if host.is_null() {
                return CL_INVALID_VALUE;
            }
            let start = status!(triple(origin));
            let shape = status!(triple(region));
            #[cfg(target_os = "macos")]
            if let Some(cl) = native::backend() {
                let f = host!(
                    cl,
                    $name(
                        Handle, Handle, u32, Triple, Triple, usize, usize, $ptr, u32, Handles, Out
                    )
                );
                return enqueued(n, wait, out, |deps, ev| {
                    f(
                        q,
                        image,
                        blocking,
                        start.as_ptr(),
                        shape.as_ptr(),
                        row,
                        slice,
                        host,
                        n,
                        deps,
                        ev,
                    )
                });
            }
            let _ = (start, shape, blocking, row, slice, n, wait, out);
            image_queue(q)
        }
    };
}
image_io!(clEnqueueReadImage, Handle);
image_io!(clEnqueueWriteImage, Input);

pub unsafe extern "win64" fn clEnqueueFillImage(
    q: Handle,
    image: Handle,
    color: Input,
    origin: Triple,
    region: Triple,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if image.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    if !readable(color.cast::<u8>(), 16) {
        return CL_INVALID_VALUE;
    }
    let start = status!(triple(origin));
    let shape = status!(triple(region));
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueFillImage(Handle, Handle, Input, Triple, Triple, u32, Handles, Out)
        );
        let rgba = color.cast::<u128>().read_unaligned();
        return enqueued(n, wait, out, |deps, ev| {
            f(
                q,
                image,
                (&rgba as *const u128).cast(),
                start.as_ptr(),
                shape.as_ptr(),
                n,
                deps,
                ev,
            )
        });
    }
    let _ = (start, shape, n, wait, out);
    image_queue(q)
}

pub unsafe extern "win64" fn clEnqueueCopyImage(
    q: Handle,
    src: Handle,
    dst: Handle,
    src_origin: Triple,
    dst_origin: Triple,
    region: Triple,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if src.is_null() || dst.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    let first = status!(triple(src_origin));
    let second = status!(triple(dst_origin));
    let shape = status!(triple(region));
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueCopyImage(Handle, Handle, Handle, Triple, Triple, Triple, u32, Handles, Out)
        );
        return enqueued(n, wait, out, |deps, ev| {
            f(
                q,
                src,
                dst,
                first.as_ptr(),
                second.as_ptr(),
                shape.as_ptr(),
                n,
                deps,
                ev,
            )
        });
    }
    let _ = (first, second, shape, n, wait, out);
    image_queue(q)
}

pub unsafe extern "win64" fn clEnqueueCopyImageToBuffer(
    q: Handle,
    src: Handle,
    dst: Handle,
    origin: Triple,
    region: Triple,
    offset: usize,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if src.is_null() || dst.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    let start = status!(triple(origin));
    let shape = status!(triple(region));
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueCopyImageToBuffer(
                Handle, Handle, Handle, Triple, Triple, usize, u32, Handles, Out
            )
        );
        return enqueued(n, wait, out, |deps, ev| {
            f(
                q,
                src,
                dst,
                start.as_ptr(),
                shape.as_ptr(),
                offset,
                n,
                deps,
                ev,
            )
        });
    }
    let _ = (start, shape, offset, n, wait, out);
    image_queue(q)
}

pub unsafe extern "win64" fn clEnqueueCopyBufferToImage(
    q: Handle,
    src: Handle,
    dst: Handle,
    offset: usize,
    origin: Triple,
    region: Triple,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if src.is_null() || dst.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    let start = status!(triple(origin));
    let shape = status!(triple(region));
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueCopyBufferToImage(
                Handle, Handle, Handle, usize, Triple, Triple, u32, Handles, Out
            )
        );
        return enqueued(n, wait, out, |deps, ev| {
            f(
                q,
                src,
                dst,
                offset,
                start.as_ptr(),
                shape.as_ptr(),
                n,
                deps,
                ev,
            )
        });
    }
    let _ = (start, shape, offset, n, wait, out);
    image_queue(q)
}

pub unsafe extern "win64" fn clEnqueueMapImage(
    q: Handle,
    image: Handle,
    blocking: u32,
    flags: u64,
    origin: Triple,
    region: Triple,
    row: *mut usize,
    slice: *mut usize,
    n: u32,
    wait: Handles,
    out: Out,
    err: *mut i32,
) -> Handle {
    if q.is_null() {
        return fail(err, CL_INVALID_COMMAND_QUEUE);
    }
    if image.is_null() {
        return fail(err, CL_INVALID_MEM_OBJECT);
    }
    if row.is_null() {
        return fail(err, CL_INVALID_VALUE);
    }
    let start = created!(triple(origin), err);
    let shape = created!(triple(region), err);
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueMapImage(
                Handle,
                Handle,
                u32,
                u64,
                Triple,
                Triple,
                *mut usize,
                *mut usize,
                u32,
                Handles,
                Out,
                *mut i32,
            ),
            err
        );
        let mut row_pitch = 0;
        let mut slice_pitch = 0;
        let mut ptr = null_mut();
        let code = enqueued(n, wait, out, |deps, ev| {
            let mut status = CL_INVALID_OPERATION;
            ptr = f(
                q,
                image,
                blocking,
                flags,
                start.as_ptr(),
                shape.as_ptr(),
                &mut row_pitch,
                if slice.is_null() {
                    null_mut()
                } else {
                    &mut slice_pitch
                },
                n,
                deps,
                ev,
                &mut status,
            );
            status
        });
        if code == CL_SUCCESS {
            write_opt(row, row_pitch);
            write_opt(slice, slice_pitch);
        }
        write_opt(err, code);
        return ptr;
    }
    let _ = (blocking, flags, start, shape, slice, n, wait, out);
    fail(err, image_queue(q))
}

// A guest WGL object name is not a CGL name. Do not pass a guest handle or
// object ID to Apple's GL implementation or advertise cl_khr_gl_sharing.
// The Khronos sharing extension requires a context created with the matching
// share group. No Windows guest context in this runtime has such a group.
unsafe fn unshared(context: Handle, flags: u64, name: u32, err: *mut i32) -> Handle {
    if context.is_null() {
        return fail(err, CL_INVALID_CONTEXT);
    }
    if flags & !7 != 0 || flags.count_ones() > 1 {
        return fail(err, CL_INVALID_VALUE);
    }
    if name == 0 {
        return fail(err, CL_INVALID_GL_OBJECT);
    }
    log::warn!("OpenCL: no shared guest WGL context for this OpenCL object");
    fail(err, CL_INVALID_CONTEXT)
}
pub unsafe extern "win64" fn clCreateFromGLBuffer(
    context: Handle,
    flags: u64,
    buffer: u32,
    err: *mut i32,
) -> Handle {
    unshared(context, flags, buffer, err)
}
pub unsafe extern "win64" fn clCreateFromGLRenderbuffer(
    context: Handle,
    flags: u64,
    renderbuffer: u32,
    err: *mut i32,
) -> Handle {
    unshared(context, flags, renderbuffer, err)
}

unsafe fn texture(
    ctx: Handle,
    flags: u64,
    target: u32,
    level: i32,
    name: u32,
    err: *mut i32,
    dimension: u32,
) -> Handle {
    if ctx.is_null() {
        return fail(err, CL_INVALID_CONTEXT);
    }
    let allowed = match dimension {
        2 => matches!(target, 0x0de1 | 0x84f5 | 0x8515..=0x851a),
        3 => target == 0x806f,
        _ => matches!(
            target,
            0x0de0 | 0x0de1 | 0x806f | 0x84f5 | 0x8515..=0x851a | 0x8c18 | 0x8c1a | 0x8c2a
        ),
    };
    if !allowed {
        return fail(err, CL_INVALID_VALUE);
    }
    if level < 0 || (matches!(target, 0x84f5 | 0x8c2a) && level != 0) {
        return fail(err, -62);
    } // CL_INVALID_MIP_LEVEL
    unshared(ctx, flags, name, err)
}
pub unsafe extern "win64" fn clCreateFromGLTexture(
    ctx: Handle,
    flags: u64,
    target: u32,
    level: i32,
    name: u32,
    err: *mut i32,
) -> Handle {
    texture(ctx, flags, target, level, name, err, 0)
}
pub unsafe extern "win64" fn clCreateFromGLTexture2D(
    ctx: Handle,
    flags: u64,
    target: u32,
    level: i32,
    name: u32,
    err: *mut i32,
) -> Handle {
    texture(ctx, flags, target, level, name, err, 2)
}
pub unsafe extern "win64" fn clCreateFromGLTexture3D(
    ctx: Handle,
    flags: u64,
    target: u32,
    level: i32,
    name: u32,
    err: *mut i32,
) -> Handle {
    texture(ctx, flags, target, level, name, err, 3)
}

unsafe fn gl_info(mem: Handle) -> i32 {
    let mut kind = 0u32;
    let hr = clGetMemObjectInfo(mem, 0x1100, 4, (&mut kind as *mut u32).cast(), null_mut());
    if hr != CL_SUCCESS {
        return hr;
    }
    CL_INVALID_GL_OBJECT
}
pub unsafe extern "win64" fn clGetGLObjectInfo(
    mem: Handle,
    _kind: *mut u32,
    _name: *mut u32,
) -> i32 {
    gl_info(mem)
}
pub unsafe extern "win64" fn clGetGLTextureInfo(
    mem: Handle,
    name: u32,
    _size: usize,
    _value: Handle,
    _actual: *mut usize,
) -> i32 {
    if !matches!(name, 0x2004 | 0x2005) {
        return CL_INVALID_VALUE;
    }
    gl_info(mem)
}
unsafe fn gl_transfer(
    q: Handle,
    count: u32,
    mems: Handles,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    // The extension specifies that a zero-object operation is a no-op.
    if count == 0 && mems.is_null() {
        return clEnqueueMarkerWithWaitList(q, n, wait, out);
    }
    let objects = status!(handles(count, mems, CL_INVALID_VALUE));
    let _ = status!(handles(n, wait, CL_INVALID_EVENT_WAIT_LIST));
    let mut context = null_mut();
    let rc = clGetCommandQueueInfo(q, 0x1090, 8, (&mut context as Out).cast(), null_mut());
    if rc != CL_SUCCESS {
        return rc;
    }
    for mem in objects {
        let mut obj_context = null_mut();
        let rc = clGetMemObjectInfo(mem, 0x1106, 8, (&mut obj_context as Out).cast(), null_mut());
        if rc != CL_SUCCESS {
            return rc;
        }
        if context != obj_context {
            return CL_INVALID_CONTEXT;
        }
    }
    CL_INVALID_GL_OBJECT
}
pub unsafe extern "win64" fn clEnqueueAcquireGLObjects(
    q: Handle,
    count: u32,
    objects: Handles,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    gl_transfer(q, count, objects, n, list, out)
}
pub unsafe extern "win64" fn clEnqueueReleaseGLObjects(
    q: Handle,
    count: u32,
    objects: Handles,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    gl_transfer(q, count, objects, n, list, out)
}
