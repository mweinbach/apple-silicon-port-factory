use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

unsafe fn connect() -> (Handle, Handle, Handle) {
    let mut platform = null_mut();
    let mut device = null_mut();
    assert_eq!(clGetPlatformIDs(1, &mut platform, null_mut()), CL_SUCCESS);
    assert_eq!(
        clGetDeviceIDs(platform, CL_DEVICE_TYPE_ALL, 1, &mut device, null_mut()),
        CL_SUCCESS
    );
    assert_eq!(clRetainDevice(device), CL_SUCCESS);
    assert_eq!(clReleaseDevice(device), CL_SUCCESS);
    let mut err = -1;
    let context = clCreateContext(null(), 1, &device, 0, null_mut(), &mut err);
    assert_eq!(err, CL_SUCCESS);
    let queue = clCreateCommandQueue(context, device, 2, &mut err);
    assert_eq!(err, CL_SUCCESS);
    assert!(!queue.is_null());
    (context, device, queue)
}

unsafe extern "win64" fn completed(event: Handle, status: i32, data: Handle) {
    if status == 0 {
        (*data.cast::<AtomicUsize>()).store(event as usize, Ordering::Release);
    }
}

unsafe extern "win64" fn destroyed(mem: Handle, data: Handle) {
    (*data.cast::<AtomicUsize>()).store(mem as usize, Ordering::Release);
}

fn expect_callback(slot: &AtomicUsize, handle: Handle) {
    let start = std::time::Instant::now();
    while slot.load(Ordering::Acquire) == 0 && start.elapsed() < std::time::Duration::from_secs(2) {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(slot.load(Ordering::Acquire), handle as usize);
}

#[test]
fn subbuffers_rectangles_and_mapping_preserve_guards() {
    unsafe {
        let (ctx, dev, q) = connect();
        let mut err = -1;
        let mut size = 0usize;
        let mut buf = [0xabu8; 16];
        let slot = buf.as_mut_ptr().add(1).cast::<usize>();
        assert_eq!(
            clGetCommandQueueInfo(q, 0x1091, 8, slot.cast(), &mut size),
            0
        );
        assert_eq!(size, 8);
        assert_eq!(slot.read_unaligned(), dev as usize);
        assert_eq!(clRetainCommandQueue(q), 0);
        assert_eq!(clReleaseCommandQueue(q), 0);

        let mem = clCreateBuffer(ctx, CL_MEM_READ_WRITE, 64, null_mut(), &mut err);
        assert_eq!(err, 0);
        let sub = clCreateSubBuffer(
            mem,
            0,
            CL_BUFFER_CREATE_TYPE_REGION,
            [0usize, 32].as_ptr().cast(),
            &mut err,
        );
        assert_eq!(err, 0);
        assert!(!sub.is_null());
        assert_eq!(
            clGetMemObjectInfo(sub, 0x1107, 8, slot.cast(), null_mut()),
            0
        );
        assert_eq!(slot.read_unaligned(), mem as usize);
        assert_eq!(
            clGetMemObjectInfo(sub, 0x1102, 7, slot.cast(), null_mut()),
            CL_INVALID_VALUE
        );
        assert_eq!(slot.read_unaligned(), mem as usize);
        assert_eq!(
            clGetMemObjectInfo(sub, 0x1102, 8, slot.cast(), null_mut()),
            0
        );
        assert_eq!(slot.read_unaligned(), 32);
        assert_eq!((buf[0], buf[9]), (0xab, 0xab));

        let mut filled = null_mut();
        let pattern = [4u8, 5, 6, 7];
        assert_eq!(
            clEnqueueFillBuffer(
                q,
                sub,
                pattern.as_ptr().cast(),
                3,
                0,
                30,
                0,
                null(),
                &mut filled
            ),
            CL_INVALID_VALUE
        );
        assert!(filled.is_null());
        assert_eq!(
            clEnqueueFillBuffer(
                q,
                sub,
                pattern.as_ptr().cast(),
                4,
                0,
                32,
                0,
                null(),
                &mut filled
            ),
            0
        );
        assert!(!filled.is_null());
        let mapped = clEnqueueMapBuffer(q, sub, 1, 3, 4, 8, 1, &filled, null_mut(), &mut err);
        assert_eq!(err, 0);
        assert!(!mapped.is_null());
        assert_eq!(
            mapped.cast::<[u8; 8]>().read_unaligned(),
            [4, 5, 6, 7, 4, 5, 6, 7]
        );
        mapped.cast::<u8>().write(99);
        assert_eq!(
            clEnqueueUnmapMemObject(q, sub, mapped, 0, null(), null_mut()),
            0
        );
        let dst = clCreateBuffer(ctx, CL_MEM_READ_WRITE, 64, null_mut(), &mut err);
        assert_eq!(err, 0);
        let base = [0usize; 3];
        let shape = [4usize, 2, 1];
        let src = [4usize, 0, 0];
        let dst_at = [1usize, 1, 0];
        assert_eq!(
            clEnqueueCopyBufferRect(
                q,
                sub,
                dst,
                src.as_ptr(),
                dst_at.as_ptr(),
                shape.as_ptr(),
                8,
                0,
                8,
                0,
                0,
                null(),
                null_mut()
            ),
            0
        );
        let mut readback = [0xedu8; 17];
        assert_eq!(
            clEnqueueReadBufferRect(
                q,
                dst,
                1,
                dst_at.as_ptr(),
                base.as_ptr(),
                shape.as_ptr(),
                8,
                0,
                8,
                0,
                readback.as_mut_ptr().add(1).cast(),
                0,
                null(),
                null_mut()
            ),
            0
        );
        assert_eq!(
            readback,
            [237, 99, 5, 6, 7, 237, 237, 237, 237, 4, 5, 6, 7, 237, 237, 237, 237]
        );
        let input = [1u8, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            clEnqueueWriteBufferRect(
                q,
                sub,
                1,
                base.as_ptr(),
                base.as_ptr(),
                shape.as_ptr(),
                8,
                0,
                4,
                0,
                input.as_ptr().cast(),
                0,
                null(),
                null_mut()
            ),
            0
        );
        let mut bytes = [0u8; 12];
        assert_eq!(
            clEnqueueReadBuffer(
                q,
                mem,
                1,
                0,
                12,
                bytes.as_mut_ptr().cast(),
                0,
                null(),
                null_mut()
            ),
            0
        );
        assert_eq!(bytes, [1, 2, 3, 4, 99, 5, 6, 7, 5, 6, 7, 8]);
        assert_eq!(
            clGetGLObjectInfo(sub, null_mut(), null_mut()),
            CL_INVALID_GL_OBJECT
        );
        assert!(clCreateFromGLBuffer(ctx, 1, 5, &mut err).is_null());
        assert_eq!(err, CL_INVALID_CONTEXT);
        let mut timestamp = 0u64;
        assert_eq!(
            clGetEventProfilingInfo(
                filled,
                0x1283,
                8,
                (&mut timestamp as *mut u64).cast(),
                null_mut()
            ),
            0
        );
        assert!(timestamp > 0);
        assert_eq!(clReleaseEvent(filled), 0);
        for handle in [mem, sub, dst] {
            assert_eq!(clReleaseMemObject(handle), 0);
        }
        assert_eq!(clReleaseCommandQueue(q), 0);
        assert_eq!(clReleaseContext(ctx), 0);
    }
}

#[test]
fn user_dependencies_and_destructors_notify_once() {
    unsafe {
        let (ctx, _, q) = connect();
        let mut err = -1;
        let user = clCreateUserEvent(ctx, &mut err);
        assert_eq!(err, 0);
        let mut marker = null_mut();
        assert_eq!(clEnqueueMarkerWithWaitList(q, 1, &user, &mut marker), 0);
        assert_eq!(clRetainEvent(marker), 0);
        assert_eq!(clReleaseEvent(marker), 0);
        assert_eq!(clSetUserEventStatus(user, 1), CL_INVALID_VALUE);
        let done = Box::into_raw(Box::new(AtomicUsize::new(0)));
        assert_eq!(
            clSetEventCallback(marker, 0, completed as *const () as usize, done.cast()),
            0
        );
        assert_eq!((*done).load(Ordering::Acquire), 0);
        // On Apple clFlush can synchronize with an internal work queue.
        // Signal the dependency on another thread, as a producer would.
        let producer = user as usize;
        let signal = std::thread::spawn(move || clSetUserEventStatus(producer as Handle, 0));
        assert_eq!(clFlush(q), 0);
        assert_eq!(signal.join().unwrap(), 0);
        assert_eq!(clWaitForEvents(1, &marker), 0);
        expect_callback(&*done, marker);
        drop(Box::from_raw(done));
        assert_eq!(clSetUserEventStatus(user, 0), CL_INVALID_OPERATION);
        assert_eq!(clEnqueueBarrierWithWaitList(q, 1, &marker, null_mut()), 0);
        assert_eq!(clFinish(q), 0);
        assert_eq!(clReleaseEvent(marker), 0);
        assert_eq!(clReleaseEvent(user), 0);

        let mem = clCreateBuffer(ctx, CL_MEM_READ_WRITE, 32, null_mut(), &mut err);
        assert_eq!(err, 0);
        let freed = Box::into_raw(Box::new(AtomicUsize::new(0)));
        assert_eq!(
            clSetMemObjectDestructorCallback(mem, destroyed as *const () as usize, freed.cast()),
            0
        );
        assert_eq!(clRetainMemObject(mem), 0);
        assert_eq!(clReleaseMemObject(mem), 0);
        assert_eq!((*freed).load(Ordering::Acquire), 0);
        assert_eq!(clReleaseMemObject(mem), 0);
        expect_callback(&*freed, mem);
        drop(Box::from_raw(freed));
        assert_eq!(clReleaseCommandQueue(q), 0);
        assert_eq!(clReleaseContext(ctx), 0);
    }
}

#[test]
fn image_and_sampler_follow_device_capability() {
    unsafe {
        let (ctx, dev, q) = connect();
        let mut err = -1;
        let mut enabled = 0u32;
        assert_eq!(
            clGetDeviceInfo(
                dev,
                CL_DEVICE_IMAGE_SUPPORT,
                4,
                (&mut enabled as *mut u32).cast(),
                null_mut()
            ),
            0
        );
        let mut count = 0u32;
        assert_eq!(
            clGetSupportedImageFormats(ctx, 1, 0x10f1, 0, null_mut(), &mut count),
            0
        );
        let fmt = [0x10b5u32, 0x10d2]; // CL_RGBA, CL_UNORM_INT8.
        let image = clCreateImage2D(ctx, 1, &fmt, 2, 2, 0, null_mut(), &mut err);
        if enabled != 0 {
            assert_ne!(count, 0);
            assert_eq!(err, 0);
            assert!(!image.is_null());
            let mut width = 0usize;
            assert_eq!(
                clGetImageInfo(
                    image,
                    0x1114,
                    8,
                    (&mut width as *mut usize).cast(),
                    null_mut()
                ),
                0
            );
            assert_eq!(width, 2);
            let sampler = clCreateSampler(ctx, 0, 0x1131, 0x1140, &mut err);
            assert_eq!(err, 0);
            assert_eq!(clRetainSampler(sampler), 0);
            assert_eq!(clReleaseSampler(sampler), 0);
            let origin = [0usize; 3];
            let region = [2usize, 2, 1];
            let rgba = [1f32, 0., 0., 1.];
            assert_eq!(
                clEnqueueFillImage(
                    q,
                    image,
                    rgba.as_ptr().cast(),
                    origin.as_ptr(),
                    region.as_ptr(),
                    0,
                    null(),
                    null_mut()
                ),
                0
            );
            let mut out = [0xeeu8; 24];
            assert_eq!(
                clEnqueueReadImage(
                    q,
                    image,
                    1,
                    origin.as_ptr(),
                    region.as_ptr(),
                    12,
                    0,
                    out.as_mut_ptr().cast(),
                    0,
                    null(),
                    null_mut()
                ),
                0
            );
            assert_eq!(
                out,
                [
                    255, 0, 0, 255, 255, 0, 0, 255, 238, 238, 238, 238, 255, 0, 0, 255, 255, 0, 0,
                    255, 238, 238, 238, 238
                ]
            );
            assert_eq!(clReleaseSampler(sampler), 0);
            assert_eq!(clReleaseMemObject(image), 0);
        } else {
            assert_eq!(count, 0);
            assert!(image.is_null());
            assert_eq!(err, CL_INVALID_OPERATION);
        }
        assert_eq!(clReleaseCommandQueue(q), 0);
        assert_eq!(clReleaseContext(ctx), 0);
    }
}

#[test]
fn program_lifecycle_and_task_readback() {
    unsafe {
        let (ctx, dev, q) = connect();
        let mut err = -1;
        let text = c"__kernel void set_value(__global uint *data) { data[0] = 0x51a73b09u; }";
        let src = clCreateProgramWithSource(ctx, 1, &text.as_ptr(), null(), &mut err);
        assert_eq!(err, 0);
        assert_eq!(clRetainProgram(src), 0);
        assert_eq!(clReleaseProgram(src), 0);
        let mut copy = [0u8; 100];
        let mut len = 0usize;
        assert_eq!(
            clGetProgramInfo(src, 0x1164, copy.len(), copy.as_mut_ptr().cast(), &mut len),
            0
        );
        assert_eq!(&copy[..len], text.to_bytes_with_nul());
        let mut compiler = 0u32;
        let mut linker = 0u32;
        assert_eq!(
            clGetDeviceInfo(
                dev,
                CL_DEVICE_COMPILER_AVAILABLE,
                4,
                (&mut compiler as *mut u32).cast(),
                null_mut()
            ),
            0
        );
        assert_eq!(
            clGetDeviceInfo(
                dev,
                CL_DEVICE_LINKER_AVAILABLE,
                4,
                (&mut linker as *mut u32).cast(),
                null_mut()
            ),
            0
        );
        let compiled = clCompileProgram(src, 1, &dev, null(), 0, null(), null(), 0, null_mut());
        if compiler == 0 || linker == 0 {
            assert_eq!(compiled, CL_COMPILER_NOT_AVAILABLE);
            assert!(
                clLinkProgram(ctx, 1, &dev, null(), 1, &src, 0, null_mut(), &mut err).is_null()
            );
            assert_eq!(err, CL_LINKER_NOT_AVAILABLE);
        }
        if compiler != 0 {
            let linked = if linker != 0 {
                assert_eq!(compiled, 0);
                let program = clLinkProgram(ctx, 1, &dev, null(), 1, &src, 0, null_mut(), &mut err);
                assert_eq!(err, 0);
                program
            } else {
                assert_eq!(clBuildProgram(src, 1, &dev, null(), 0, null_mut()), 0);
                assert_eq!(clRetainProgram(src), 0);
                src
            };
            let mut count = 0;
            let mut kernel = null_mut();
            assert_eq!(
                clCreateKernelsInProgram(linked, 1, &mut kernel, &mut count),
                0
            );
            assert_eq!(count, 1);
            let mut name = [0u8; 24];
            assert_eq!(
                clGetKernelInfo(
                    kernel,
                    0x1190,
                    name.len(),
                    name.as_mut_ptr().cast(),
                    &mut len
                ),
                0
            );
            assert_eq!(&name[..len], b"set_value\0");
            assert_eq!(clRetainKernel(kernel), 0);
            assert_eq!(clReleaseKernel(kernel), 0);
            let mut group_size = 0usize;
            assert_eq!(
                clGetKernelWorkGroupInfo(
                    kernel,
                    dev,
                    0x11b0,
                    8,
                    (&mut group_size as *mut usize).cast(),
                    null_mut()
                ),
                0
            );
            assert_ne!(group_size, 0);
            let mem = clCreateBuffer(ctx, CL_MEM_READ_WRITE, 4, null_mut(), &mut err);
            assert_eq!(err, 0);
            assert_eq!(
                clSetKernelArg(kernel, 0, 8, (&mem as *const Handle).cast()),
                0
            );
            let mut data = 0u32;
            assert_eq!(clEnqueueTask(q, kernel, 0, null(), null_mut()), 0);
            assert_eq!(
                clEnqueueReadBuffer(
                    q,
                    mem,
                    1,
                    0,
                    4,
                    (&mut data as *mut u32).cast(),
                    0,
                    null(),
                    null_mut()
                ),
                0
            );
            assert_eq!(data, 0x51a73b09);
            assert_eq!(clReleaseMemObject(mem), 0);
            assert_eq!(clReleaseKernel(kernel), 0);
            assert_eq!(clReleaseProgram(linked), 0);
        }
        assert_eq!(clReleaseProgram(src), 0);
        assert_eq!(clReleaseCommandQueue(q), 0);
        assert_eq!(clReleaseContext(ctx), 0);
    }
}
