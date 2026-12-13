use super::*;

pub unsafe extern "win64" fn clCreateSubBuffer(
    mem: Handle,
    flags: u64,
    kind: u32,
    info: Input,
    err: *mut i32,
) -> Handle {
    if mem.is_null() {
        return fail(err, CL_INVALID_MEM_OBJECT);
    }
    if kind != CL_BUFFER_CREATE_TYPE_REGION || !readable(info.cast::<usize>(), 2) {
        return fail(err, CL_INVALID_VALUE);
    }
    let region = info.cast::<[usize; 2]>().read_unaligned();
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clCreateSubBuffer(Handle, u64, u32, Input, *mut i32),
            err
        );
        return create(err, |e| f(mem, flags, kind, region.as_ptr().cast(), e));
    }
    cpu::sub_buffer(mem, flags, region, err)
}

pub unsafe extern "win64" fn clEnqueueFillBuffer(
    q: Handle,
    mem: Handle,
    pattern: Input,
    len: usize,
    offset: usize,
    size: usize,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if mem.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    if !len.is_power_of_two()
        || len > 128
        || size == 0
        || offset % len != 0
        || size % len != 0
        || !readable(pattern.cast::<u8>(), len)
    {
        return CL_INVALID_VALUE;
    }
    let mut storage = [0u128; 8];
    std::ptr::copy_nonoverlapping(pattern.cast::<u8>(), storage.as_mut_ptr().cast::<u8>(), len);
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueFillBuffer(Handle, Handle, Input, usize, usize, usize, u32, Handles, Out)
        );
        return enqueued(n, wait, out, |deps, ev| {
            f(
                q,
                mem,
                storage.as_ptr().cast(),
                len,
                offset,
                size,
                n,
                deps,
                ev,
            )
        });
    }
    cpu::fill(
        q,
        mem,
        std::slice::from_raw_parts(storage.as_ptr().cast::<u8>(), len),
        offset,
        size,
        n,
        wait,
        out,
    )
}

pub unsafe extern "win64" fn clEnqueueMapBuffer(
    q: Handle,
    mem: Handle,
    blocking: u32,
    flags: u64,
    offset: usize,
    size: usize,
    n: u32,
    wait: Handles,
    out: Out,
    err: *mut i32,
) -> Handle {
    if q.is_null() {
        return fail(err, CL_INVALID_COMMAND_QUEUE);
    }
    if mem.is_null() {
        return fail(err, CL_INVALID_MEM_OBJECT);
    }
    if size == 0 {
        return fail(err, CL_INVALID_VALUE);
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueMapBuffer(Handle, Handle, u32, u64, usize, usize, u32, Handles, Out, *mut i32),
            err
        );
        let mut ptr = null_mut();
        let rc = enqueued(n, wait, out, |deps, ev| {
            let mut status = CL_INVALID_OPERATION;
            ptr = f(
                q,
                mem,
                blocking,
                flags,
                offset,
                size,
                n,
                deps,
                ev,
                &mut status,
            );
            status
        });
        write_opt(err, rc);
        return ptr;
    }
    cpu::map(q, mem, blocking, flags, offset, size, n, wait, out, err)
}

pub unsafe extern "win64" fn clEnqueueUnmapMemObject(
    q: Handle,
    mem: Handle,
    ptr: Handle,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if mem.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    if ptr.is_null() {
        return CL_INVALID_VALUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueUnmapMemObject(Handle, Handle, Handle, u32, Handles, Out)
        );
        return enqueued(n, wait, out, |deps, ev| f(q, mem, ptr, n, deps, ev));
    }
    cpu::unmap(q, mem, ptr, n, wait, out)
}

pub unsafe extern "win64" fn clEnqueueMigrateMemObjects(
    q: Handle,
    count: u32,
    objects: Handles,
    flags: u64,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if count == 0 || flags & !3 != 0 {
        return CL_INVALID_VALUE;
    }
    let mems = status!(handles(count, objects, CL_INVALID_MEM_OBJECT));
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueMigrateMemObjects(Handle, u32, Handles, u64, u32, Handles, Out)
        );
        return enqueued(n, wait, out, |deps, ev| {
            f(q, count, mems.as_ptr(), flags, n, deps, ev)
        });
    }
    cpu::migrate(q, &mems, n, wait, out)
}

pub(super) unsafe fn triple(p: Triple) -> Result<[usize; 3], i32> {
    if !readable(p, 3) {
        return Err(CL_INVALID_VALUE);
    }
    Ok(p.cast::<[usize; 3]>().read_unaligned())
}

pub unsafe extern "win64" fn clEnqueueReadBufferRect(
    q: Handle,
    mem: Handle,
    blocking: u32,
    origin: Triple,
    host_origin: Triple,
    region: Triple,
    row: usize,
    slice: usize,
    host_row: usize,
    host_slice: usize,
    host: Handle,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if mem.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    if host.is_null() {
        return CL_INVALID_VALUE;
    }
    let a = status!(triple(origin));
    let b = status!(triple(host_origin));
    let shape = status!(triple(region));
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueReadBufferRect(
                Handle, Handle, u32, Triple, Triple, Triple, usize, usize, usize, usize, Handle,
                u32, Handles, Out
            )
        );
        return enqueued(n, wait, out, |deps, ev| {
            f(
                q,
                mem,
                blocking,
                a.as_ptr(),
                b.as_ptr(),
                shape.as_ptr(),
                row,
                slice,
                host_row,
                host_slice,
                host,
                n,
                deps,
                ev,
            )
        });
    }
    cpu::rect(
        q,
        mem,
        null_mut(),
        host,
        blocking != 0,
        [a, b],
        shape,
        [[row, slice], [host_row, host_slice]],
        0x1201,
        n,
        wait,
        out,
    )
}

pub unsafe extern "win64" fn clEnqueueWriteBufferRect(
    q: Handle,
    mem: Handle,
    blocking: u32,
    origin: Triple,
    host_origin: Triple,
    region: Triple,
    row: usize,
    slice: usize,
    host_row: usize,
    host_slice: usize,
    host: Input,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if mem.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    if host.is_null() {
        return CL_INVALID_VALUE;
    }
    let a = status!(triple(origin));
    let b = status!(triple(host_origin));
    let shape = status!(triple(region));
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueWriteBufferRect(
                Handle, Handle, u32, Triple, Triple, Triple, usize, usize, usize, usize, Input,
                u32, Handles, Out
            )
        );
        return enqueued(n, wait, out, |deps, ev| {
            f(
                q,
                mem,
                blocking,
                a.as_ptr(),
                b.as_ptr(),
                shape.as_ptr(),
                row,
                slice,
                host_row,
                host_slice,
                host,
                n,
                deps,
                ev,
            )
        });
    }
    cpu::rect(
        q,
        null_mut(),
        mem,
        host.cast_mut(),
        blocking != 0,
        [b, a],
        shape,
        [[host_row, host_slice], [row, slice]],
        0x1202,
        n,
        wait,
        out,
    )
}

pub unsafe extern "win64" fn clEnqueueCopyBufferRect(
    q: Handle,
    src: Handle,
    dst: Handle,
    src_origin: Triple,
    dst_origin: Triple,
    region: Triple,
    src_row: usize,
    src_slice: usize,
    dst_row: usize,
    dst_slice: usize,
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
    let a = status!(triple(src_origin));
    let b = status!(triple(dst_origin));
    let shape = status!(triple(region));
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clEnqueueCopyBufferRect(
                Handle, Handle, Handle, Triple, Triple, Triple, usize, usize, usize, usize, u32,
                Handles, Out
            )
        );
        return enqueued(n, wait, out, |deps, ev| {
            f(
                q,
                src,
                dst,
                a.as_ptr(),
                b.as_ptr(),
                shape.as_ptr(),
                src_row,
                src_slice,
                dst_row,
                dst_slice,
                n,
                deps,
                ev,
            )
        });
    }
    cpu::rect(
        q,
        src,
        dst,
        null_mut(),
        false,
        [a, b],
        shape,
        [[src_row, src_slice], [dst_row, dst_slice]],
        0x1203,
        n,
        wait,
        out,
    )
}

// Prefix the argument copy with a callback address and length. The driver
// copies the entire block, then patches only the relocated memory slots.
#[cfg(target_os = "macos")]
unsafe extern "C" fn invoke_native(ptr: Handle) {
    let p = ptr.cast::<u8>();
    let target = p.cast::<usize>().read_unaligned();
    let len = p.add(8).cast::<usize>().read_unaligned();
    callback(target, if len == 0 { 0 } else { p.add(16) as usize }, 0, 0);
}

pub unsafe extern "win64" fn clEnqueueNativeKernel(
    q: Handle,
    target: usize,
    args: Handle,
    size: usize,
    count: u32,
    mems: Handles,
    locations: *const Input,
    n: u32,
    wait: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if !crate::kernel32::threadpool::valid_callback(target)
        || args.is_null() != (size == 0)
        || (size == 0 && count != 0)
        || (size != 0 && !readable(args.cast::<u8>(), size))
    {
        return CL_INVALID_VALUE;
    }
    let mems = status!(array(mems, count, CL_INVALID_VALUE));
    let locs = status!(array(locations, count, CL_INVALID_VALUE));
    let mut offsets = Vec::new();
    for loc in locs {
        let Some(offset) = (loc as usize).checked_sub(args as usize) else {
            return CL_INVALID_VALUE;
        };
        if offset.checked_add(8).is_none_or(|end| end > size) {
            return CL_INVALID_VALUE;
        }
        offsets.push(offset);
    }
    let mut copy = Vec::<u128>::new();
    let words = size.div_ceil(16);
    if copy.try_reserve_exact(words + 1).is_err() {
        return CL_OUT_OF_HOST_MEMORY;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let mut device = null_mut();
        let rc = clGetCommandQueueInfo(q, 0x1091, 8, (&mut device as Out).cast(), null_mut());
        if rc != CL_SUCCESS {
            return rc;
        }
        let mut caps = 0u64;
        let rc = clGetDeviceInfo(
            device,
            CL_DEVICE_EXECUTION_CAPABILITIES,
            8,
            (&mut caps as *mut u64).cast(),
            null_mut(),
        );
        if rc != CL_SUCCESS {
            return rc;
        }
        if caps & 2 == 0 {
            return CL_INVALID_OPERATION;
        }
        let f = host!(
            cl,
            clEnqueueNativeKernel(
                Handle,
                unsafe extern "C" fn(Handle),
                Handle,
                usize,
                u32,
                Handles,
                *const Input,
                u32,
                Handles,
                Out,
            )
        );
        copy.resize(words + 1, 0);
        let ptr = copy.as_mut_ptr().cast::<u8>();
        ptr.cast::<usize>().write_unaligned(target);
        ptr.add(8).cast::<usize>().write_unaligned(size);
        if size > 0 {
            std::ptr::copy_nonoverlapping(args.cast::<u8>(), ptr.add(16), size);
        }
        let locs: Vec<Input> = offsets
            .iter()
            .map(|off| ptr.add(16 + *off).cast_const().cast())
            .collect();
        return enqueued(n, wait, out, |deps, ev| {
            f(
                q,
                invoke_native,
                ptr.cast(),
                size + 16,
                count,
                input(&mems),
                input(&locs),
                n,
                deps,
                ev,
            )
        });
    }
    copy.resize(words, 0);
    if size > 0 {
        std::ptr::copy_nonoverlapping(args.cast::<u8>(), copy.as_mut_ptr().cast(), size);
    }
    cpu::native_kernel(q, target, copy, offsets, &mems, n, wait, out)
}
