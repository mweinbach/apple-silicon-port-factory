use super::*;

pub unsafe extern "win64" fn clGetKernelArgInfo(
    kernel: Handle,
    index: u32,
    name: u32,
    size: usize,
    data: Handle,
    actual: *mut usize,
) -> i32 {
    if kernel.is_null() {
        return CL_INVALID_KERNEL;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clGetKernelArgInfo(Handle, u32, u32, usize, Handle, *mut usize)
        );
        return native::forward_info_query(size, data, actual, |n, p, len| {
            f(kernel, index, name, n, p, len)
        });
    }
    let _ = (index, name, size, data, actual);
    CL_INVALID_KERNEL
}

pub unsafe extern "win64" fn clGetKernelWorkGroupInfo(
    kernel: Handle,
    device: Handle,
    name: u32,
    size: usize,
    data: Handle,
    actual: *mut usize,
) -> i32 {
    if kernel.is_null() {
        return CL_INVALID_KERNEL;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clGetKernelWorkGroupInfo(Handle, Handle, u32, usize, Handle, *mut usize)
        );
        return native::forward_info_query(size, data, actual, |n, p, len| {
            f(kernel, device, name, n, p, len)
        });
    }
    let _ = (device, name, size, data, actual);
    CL_INVALID_KERNEL
}

pub unsafe extern "win64" fn clCreateKernelsInProgram(
    program: Handle,
    num: u32,
    kernels: Out,
    count: *mut u32,
) -> i32 {
    if program.is_null() {
        return CL_INVALID_PROGRAM;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(cl, clCreateKernelsInProgram(Handle, u32, Out, *mut u32));
        return counted(num, kernels, count, |out, n| f(program, num, out, n));
    }
    let _ = (num, kernels, count);
    if !cpu::exists(Kind::Program, program) {
        return CL_INVALID_PROGRAM;
    }
    CL_INVALID_PROGRAM_EXECUTABLE
}

pub unsafe extern "win64" fn clCreateProgramWithBinary(
    context: Handle,
    n: u32,
    devices: Handles,
    lengths: *const usize,
    binaries: *const *const u8,
    status: *mut i32,
    err: *mut i32,
) -> Handle {
    if context.is_null() {
        return fail(err, CL_INVALID_CONTEXT);
    }
    if n == 0 || devices.is_null() || lengths.is_null() || binaries.is_null() {
        return fail(err, CL_INVALID_VALUE);
    }
    let devs = created!(handles(n, devices, CL_INVALID_DEVICE), err);
    let lengths = created!(array(lengths, n, CL_INVALID_VALUE), err);
    let bins = created!(array(binaries, n, CL_INVALID_VALUE), err);
    if lengths
        .iter()
        .zip(&bins)
        .any(|(&len, &p)| len == 0 || !readable(p, len))
        || (!status.is_null() && !writable(status, n as usize))
    {
        return fail(err, CL_INVALID_VALUE);
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clCreateProgramWithBinary(
                Handle,
                u32,
                Handles,
                *const usize,
                *const *const u8,
                *mut i32,
                *mut i32,
            ),
            err
        );
        let mut results = vec![i32::MIN; n as usize];
        let program = create(err, |e| {
            f(
                context,
                n,
                devs.as_ptr(),
                lengths.as_ptr(),
                bins.as_ptr(),
                results.as_mut_ptr(),
                e,
            )
        });
        if !status.is_null() {
            for (i, result) in results.into_iter().enumerate() {
                if result != i32::MIN {
                    status.add(i).write_unaligned(result);
                }
            }
        }
        return program;
    }
    if !cpu::exists(Kind::Context, context) {
        return fail(err, CL_INVALID_CONTEXT);
    }
    if devs.iter().any(|&d| d != cpu_fallback::device_id()) {
        return fail(err, CL_INVALID_DEVICE);
    }
    if !status.is_null() {
        for i in 0..n as usize {
            status.add(i).write_unaligned(CL_INVALID_BINARY);
        }
    }
    fail(err, CL_INVALID_BINARY)
}

pub unsafe extern "win64" fn clCreateProgramWithBuiltInKernels(
    context: Handle,
    n: u32,
    devices: Handles,
    names: *const c_char,
    err: *mut i32,
) -> Handle {
    if context.is_null() {
        return fail(err, CL_INVALID_CONTEXT);
    }
    if n == 0 || devices.is_null() || !readable(names, 1) || names.read() == 0 {
        return fail(err, CL_INVALID_VALUE);
    }
    let devs = created!(handles(n, devices, CL_INVALID_DEVICE), err);
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clCreateProgramWithBuiltInKernels(Handle, u32, Handles, *const c_char, *mut i32),
            err
        );
        return create(err, |e| f(context, n, devs.as_ptr(), names, e));
    }
    if !cpu::exists(Kind::Context, context) {
        return fail(err, CL_INVALID_CONTEXT);
    }
    if devs.iter().any(|&d| d != cpu_fallback::device_id()) {
        return fail(err, CL_INVALID_DEVICE);
    }
    fail(err, CL_INVALID_VALUE) // CPU device advertises an empty built-in list.
}

fn notification(target: usize, data: Handle) -> bool {
    if target == 0 {
        data.is_null()
    } else {
        crate::kernel32::threadpool::valid_callback(target)
    }
}

pub unsafe extern "win64" fn clCompileProgram(
    program: Handle,
    n: u32,
    devices: Handles,
    options: *const c_char,
    count: u32,
    headers: Handles,
    names: *const *const c_char,
    notify: usize,
    data: Handle,
) -> i32 {
    if program.is_null() {
        return CL_INVALID_PROGRAM;
    }
    if !notification(notify, data) {
        return CL_INVALID_VALUE;
    }
    let devs = status!(handles(n, devices, CL_INVALID_VALUE));
    let headers = status!(handles(count, headers, CL_INVALID_VALUE));
    let names = status!(array(names, count, CL_INVALID_VALUE));
    if names.iter().any(|p| p.is_null()) {
        return CL_INVALID_VALUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        if !native::separate_compilation() {
            let rc = clGetProgramInfo(program, 0x1161, 0, null_mut(), null_mut());
            if rc != CL_SUCCESS {
                return rc;
            }
            log::warn!("OpenCL: separate compilation is unavailable on this device");
            return CL_COMPILER_NOT_AVAILABLE;
        }
        let f = host!(
            cl,
            clCompileProgram(
                Handle,
                u32,
                Handles,
                *const c_char,
                u32,
                Handles,
                *const *const c_char,
                Input,
                Handle,
            )
        );
        // Preserve clBuildProgram's callback convention. The host receives
        // no guest code address, and the result is visible during reentry.
        let rc = f(
            program,
            n,
            input(&devs),
            options,
            count,
            input(&headers),
            input(&names),
            null(),
            null_mut(),
        );
        if notify != 0 && matches!(rc, CL_SUCCESS | CL_COMPILE_PROGRAM_FAILURE) {
            callback(notify, program as usize, data as usize, 0);
        }
        return rc;
    }
    let _ = options;
    if !cpu::exists(Kind::Program, program)
        || headers.iter().any(|&h| !cpu::exists(Kind::Program, h))
    {
        return CL_INVALID_PROGRAM;
    }
    if devs.iter().any(|&d| d != cpu_fallback::device_id()) {
        return CL_INVALID_DEVICE;
    }
    CL_COMPILER_NOT_AVAILABLE
}

pub unsafe extern "win64" fn clLinkProgram(
    context: Handle,
    n: u32,
    devices: Handles,
    options: *const c_char,
    count: u32,
    inputs: Handles,
    notify: usize,
    data: Handle,
    err: *mut i32,
) -> Handle {
    if context.is_null() {
        return fail(err, CL_INVALID_CONTEXT);
    }
    if !notification(notify, data) || count == 0 || inputs.is_null() {
        return fail(err, CL_INVALID_VALUE);
    }
    let devs = created!(handles(n, devices, CL_INVALID_VALUE), err);
    let inputs = created!(handles(count, inputs, CL_INVALID_PROGRAM), err);
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        if !native::separate_compilation() {
            let rc = clGetContextInfo(context, 0x1083, 0, null_mut(), null_mut());
            if rc != CL_SUCCESS {
                return fail(err, rc);
            }
            return fail(err, CL_LINKER_NOT_AVAILABLE);
        }
        let f = host!(
            cl,
            clLinkProgram(
                Handle,
                u32,
                Handles,
                *const c_char,
                u32,
                Handles,
                Input,
                Handle,
                *mut i32,
            ),
            err
        );
        let program = create(err, |e| {
            f(
                context,
                n,
                input(&devs),
                options,
                count,
                inputs.as_ptr(),
                null(),
                null_mut(),
                e,
            )
        });
        if notify != 0 && !program.is_null() {
            callback(notify, program as usize, data as usize, 0);
        }
        return program;
    }
    let _ = options;
    if !cpu::exists(Kind::Context, context) {
        return fail(err, CL_INVALID_CONTEXT);
    }
    if inputs.iter().any(|&p| !cpu::exists(Kind::Program, p)) {
        return fail(err, CL_INVALID_PROGRAM);
    }
    if devs.iter().any(|&d| d != cpu_fallback::device_id()) {
        return fail(err, CL_INVALID_DEVICE);
    }
    fail(err, CL_LINKER_NOT_AVAILABLE)
}

pub unsafe extern "win64" fn clEnqueueTask(
    q: Handle,
    kernel: Handle,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if kernel.is_null() {
        return CL_INVALID_KERNEL;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(cl, clEnqueueTask(Handle, Handle, u32, Handles, Out));
        return enqueued(n, list, out, |wait, ev| f(q, kernel, n, wait, ev));
    }
    let _ = (n, list, out);
    cpu_fallback::enqueue_nd_range_kernel(q)
}

pub unsafe extern "win64" fn clUnloadPlatformCompiler(platform: Handle) -> i32 {
    if platform.is_null() {
        return CL_INVALID_PLATFORM;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        return host!(cl, clUnloadPlatformCompiler(Handle))(platform);
    }
    // This is an advisory release. The CPU backend has no compiler state.
    if platform == cpu_fallback::platform_id() {
        CL_SUCCESS
    } else {
        CL_INVALID_PLATFORM
    }
}

pub unsafe extern "win64" fn clUnloadCompiler() -> i32 {
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        return host!(cl, clUnloadCompiler())();
    }
    clUnloadPlatformCompiler(cpu_fallback::platform_id())
}
