use super::*;

macro_rules! object_info {
    ($name:ident,$kind:ident) => {
        pub unsafe extern "win64" fn $name(
            obj: Handle,
            name: u32,
            size: usize,
            value: Handle,
            actual: *mut usize,
        ) -> i32 {
            let kind = Kind::$kind;
            if obj.is_null() {
                return kind.error();
            }
            #[cfg(target_os = "macos")]
            if let Some(cl) = native::backend() {
                let f = host!(cl, $name(Handle, u32, usize, Handle, *mut usize));
                if kind == Kind::Program && name == 0x1166 && !value.is_null() {
                    // CL_PROGRAM_BINARIES is an input list of output pointers.
                    // Never zero-initialize or overwrite those pointer slots.
                    let mut count = 0u32;
                    let rc = f(obj, 0x1162, 4, (&mut count as *mut u32).cast(), null_mut());
                    if rc != CL_SUCCESS {
                        return rc;
                    }
                    if size < 8 * count as usize {
                        return CL_INVALID_VALUE;
                    }
                    let mut pointers =
                        status!(array(value.cast::<Handle>(), count, CL_INVALID_VALUE));
                    let mut used = 0usize;
                    let rc = f(
                        obj,
                        name,
                        pointers.len() * 8,
                        pointers.as_mut_ptr().cast(),
                        &mut used,
                    );
                    if rc == CL_SUCCESS {
                        write_opt(actual, used);
                    }
                    return rc;
                }
                return native::forward_info_query(size, value, actual, |n, p, len| {
                    f(obj, name, n, p, len)
                });
            }
            cpu::info(kind, obj, name, size, value, actual)
        }
    };
}
object_info!(clGetContextInfo, Context);
object_info!(clGetCommandQueueInfo, Queue);
object_info!(clGetMemObjectInfo, Mem);
object_info!(clGetImageInfo, Image);
object_info!(clGetProgramInfo, Program);
object_info!(clGetKernelInfo, Kernel);
object_info!(clGetSamplerInfo, Sampler);
object_info!(clGetEventInfo, Event);
object_info!(clGetEventProfilingInfo, Profile);

macro_rules! lifetime {
    ($name:ident,$kind:ident) => {
        pub unsafe extern "win64" fn $name(obj: Handle) -> i32 {
            let kind = Kind::$kind;
            if obj.is_null() {
                return kind.error();
            }
            #[cfg(target_os = "macos")]
            if let Some(cl) = native::backend() {
                let f = host!(cl, $name(Handle));
                return f(obj);
            }
            // No sub-devices or samplers exist on the CPU backend. Device
            // retains and releases are defined no-ops for the root device.
            cpu::retain(kind, obj)
        }
    };
}
lifetime!(clRetainDevice, Device);
lifetime!(clReleaseDevice, Device);
lifetime!(clRetainCommandQueue, Queue);
lifetime!(clRetainMemObject, Mem);
lifetime!(clRetainSampler, Sampler);
lifetime!(clReleaseSampler, Sampler);
lifetime!(clRetainProgram, Program);
lifetime!(clRetainKernel, Kernel);
lifetime!(clRetainEvent, Event);

pub unsafe extern "win64" fn clCreateSubDevices(
    device: Handle,
    properties: *const isize,
    num: u32,
    devices: Out,
    count: *mut u32,
) -> i32 {
    if device.is_null() {
        return CL_INVALID_DEVICE;
    }
    if (devices.is_null() && count.is_null())
        || (!devices.is_null() && num == 0)
        || !readable(properties, 3)
    {
        return CL_INVALID_VALUE;
    }
    let mode = properties.read_unaligned();
    if !matches!(mode, 0x1086..=0x1088) {
        return CL_INVALID_VALUE;
    }
    let mut props = vec![mode];
    for i in 1..4096 {
        let p = properties.wrapping_add(i);
        if !readable(p, 1) {
            return CL_INVALID_VALUE;
        }
        let v = p.read_unaligned();
        props.push(v);
        if v == 0 {
            if mode == 0x1087 {
                let end = p.wrapping_add(1);
                if !readable(end, 1) || end.read_unaligned() != 0 {
                    return CL_INVALID_VALUE;
                }
                props.push(0);
            }
            break;
        }
        if i > 1 && mode != 0x1087 {
            return CL_INVALID_VALUE;
        }
    }
    if props.len() < 3 || props.last() != Some(&0) {
        return CL_INVALID_VALUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clCreateSubDevices(Handle, *const isize, u32, Out, *mut u32)
        );
        return counted(num, devices, count, |out, n| {
            f(device, props.as_ptr(), num, out, n)
        });
    }
    if device != cpu_fallback::device_id() {
        return CL_INVALID_DEVICE;
    }
    CL_INVALID_VALUE // CPU advertises an empty CL_DEVICE_PARTITION_PROPERTIES list.
}

pub unsafe extern "win64" fn clSetCommandQueueProperty(
    q: Handle,
    flags: u64,
    enable: u32,
    old: *mut u64,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(cl, clSetCommandQueueProperty(Handle, u64, u32, *mut u64));
        let mut previous = 0;
        let rc = f(q, flags, enable, &mut previous);
        if rc == CL_SUCCESS {
            write_opt(old, previous);
        }
        return rc;
    }
    cpu::queue_property(q, flags, enable, old)
}

pub unsafe extern "win64" fn clCreateUserEvent(context: Handle, err: *mut i32) -> Handle {
    if context.is_null() {
        return fail(err, CL_INVALID_CONTEXT);
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(cl, clCreateUserEvent(Handle, *mut i32), err);
        return create(err, |e| f(context, e));
    }
    cpu::user_event(context, err)
}

pub unsafe extern "win64" fn clSetUserEventStatus(event: Handle, status: i32) -> i32 {
    if event.is_null() {
        return CL_INVALID_EVENT;
    }
    if status > CL_COMPLETE {
        return CL_INVALID_VALUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(cl, clSetUserEventStatus(Handle, i32));
        // Apple accepts a duplicate transition. Serialize the check for the
        // same event without holding a lock across a driver callback.
        static SIGNALING: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
        let key = event as usize;
        {
            let mut active = SIGNALING.lock().unwrap();
            if active.contains(&key) {
                return CL_INVALID_OPERATION;
            }
            active.push(key);
        }
        let rc = (|| {
            let mut kind = 0u32;
            let mut current = 0i32;
            let rc = clGetEventInfo(event, 0x11d1, 4, (&mut kind as *mut u32).cast(), null_mut());
            if rc != CL_SUCCESS {
                return rc;
            }
            if kind != 0x1204 {
                return CL_INVALID_EVENT;
            }
            let rc = clGetEventInfo(
                event,
                0x11d3,
                4,
                (&mut current as *mut i32).cast(),
                null_mut(),
            );
            if rc != CL_SUCCESS {
                return rc;
            }
            if current <= CL_COMPLETE {
                return CL_INVALID_OPERATION;
            }
            f(event, status)
        })();
        SIGNALING.lock().unwrap().retain(|&h| h != key);
        return rc;
    }
    cpu::set_user_status(event, status)
}

#[cfg(target_os = "macos")]
struct Registration(usize, usize);
#[cfg(target_os = "macos")]
unsafe extern "C" fn on_event(obj: Handle, status: i32, user: Handle) {
    let r = Box::from_raw(user.cast::<Registration>());
    callback(r.0, obj as usize, status as u32 as usize, r.1);
}
#[cfg(target_os = "macos")]
unsafe extern "C" fn on_destroy(obj: Handle, user: Handle) {
    let r = Box::from_raw(user.cast::<Registration>());
    callback(r.0, obj as usize, r.1, 0);
}

pub unsafe extern "win64" fn clSetEventCallback(
    event: Handle,
    trigger: i32,
    target: usize,
    data: Handle,
) -> i32 {
    if event.is_null() {
        return CL_INVALID_EVENT;
    }
    if !(0..=2).contains(&trigger) || !crate::kernel32::threadpool::valid_callback(target) {
        return CL_INVALID_VALUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clSetEventCallback(Handle, i32, unsafe extern "C" fn(Handle, i32, Handle), Handle)
        );
        let registration = Box::into_raw(Box::new(Registration(target, data as usize)));
        let code = f(event, trigger, on_event, registration.cast());
        if code != CL_SUCCESS {
            drop(Box::from_raw(registration));
        }
        return code;
    }
    cpu::register(true, event, trigger, target, data)
}

pub unsafe extern "win64" fn clSetMemObjectDestructorCallback(
    mem: Handle,
    target: usize,
    data: Handle,
) -> i32 {
    if mem.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    if !crate::kernel32::threadpool::valid_callback(target) {
        return CL_INVALID_VALUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(
            cl,
            clSetMemObjectDestructorCallback(Handle, unsafe extern "C" fn(Handle, Handle), Handle)
        );
        let registration = Box::into_raw(Box::new(Registration(target, data as usize)));
        let code = f(mem, on_destroy, registration.cast());
        if code != CL_SUCCESS {
            drop(Box::from_raw(registration));
        }
        return code;
    }
    cpu::register(false, mem, 0, target, data)
}

pub unsafe extern "win64" fn clEnqueueBarrier(q: Handle) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        return host!(cl, clEnqueueBarrier(Handle))(q);
    }
    cpu::marker(q, true, 0, null(), null_mut())
}

pub unsafe extern "win64" fn clEnqueueMarker(q: Handle, out: Out) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if out.is_null() {
        return CL_INVALID_VALUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(cl, clEnqueueMarker(Handle, Out));
        return enqueued(0, null(), out, |_, ev| f(q, ev));
    }
    cpu::marker(q, false, 0, null(), out)
}

pub unsafe extern "win64" fn clEnqueueWaitForEvents(q: Handle, n: u32, list: Handles) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    if n == 0 || list.is_null() {
        return CL_INVALID_VALUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let deps = status!(handles(n, list, CL_INVALID_EVENT));
        return host!(cl, clEnqueueWaitForEvents(Handle, u32, Handles))(q, n, deps.as_ptr());
    }
    let rc = cpu::marker(q, true, n, list, null_mut());
    if rc == CL_INVALID_EVENT_WAIT_LIST {
        CL_INVALID_EVENT
    } else {
        rc
    }
}

pub unsafe extern "win64" fn clEnqueueMarkerWithWaitList(
    q: Handle,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(cl, clEnqueueMarkerWithWaitList(Handle, u32, Handles, Out));
        return enqueued(n, list, out, |deps, ev| f(q, n, deps, ev));
    }
    cpu::marker(q, false, n, list, out)
}

pub unsafe extern "win64" fn clEnqueueBarrierWithWaitList(
    q: Handle,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let f = host!(cl, clEnqueueBarrierWithWaitList(Handle, u32, Handles, Out));
        return enqueued(n, list, out, |deps, ev| f(q, n, deps, ev));
    }
    cpu::marker(q, true, n, list, out)
}

// Only expose a guest-callable thunk for an extension with a verified ABI.
// The SDK documents this as the old spelling of the OpenCL 1.1 callback.
// Never return dlsym results, even for known core names.
unsafe fn extension(platform: Option<Handle>, name: *const c_char) -> Handle {
    let alias = b"clSetMemObjectDestructorAPPLE\0";
    if !readable(name, alias.len())
        || std::slice::from_raw_parts(name.cast::<u8>(), alias.len()) != alias
    {
        return null_mut();
    }
    #[cfg(target_os = "macos")]
    if let Some(cl) = native::backend() {
        let mut apple = null_mut();
        if (cl.get_platform_ids)(1, &mut apple, null_mut()) != CL_SUCCESS
            || platform.is_some_and(|p| p != apple)
        {
            return null_mut();
        }
        let mut ext = [0u8; 4096];
        if (cl.get_platform_info)(
            apple,
            CL_PLATFORM_EXTENSIONS,
            ext.len(),
            ext.as_mut_ptr().cast(),
            null_mut(),
        ) != CL_SUCCESS
            || !ext
                .split(|b| matches!(b, b' ' | 0))
                .any(|s| s == b"cl_APPLE_SetMemObjectDestructor")
        {
            return null_mut();
        }
        if let Some(loader) = crate::try_loader() {
            return loader
                .get_module_handle(Some("opencl.dll"))
                .filter(|&module| loader.is_builtin_module(module))
                .and_then(|module| {
                    loader.get_proc_address(
                        module,
                        crate::ProcName::Name("clSetMemObjectDestructorCallback"),
                    )
                })
                .unwrap_or(0) as Handle;
        }
        if !crate::has_guest_dispatcher() {
            let entry = clSetMemObjectDestructorCallback as *const () as usize;
            crate::register_native_va(entry as u64, entry);
            return entry as Handle;
        }
    }
    let _ = platform;
    null_mut()
}
pub unsafe extern "win64" fn clGetExtensionFunctionAddress(name: *const c_char) -> Handle {
    extension(None, name)
}
pub unsafe extern "win64" fn clGetExtensionFunctionAddressForPlatform(
    platform: Handle,
    name: *const c_char,
) -> Handle {
    if platform.is_null() {
        return null_mut();
    }
    extension(Some(platform), name)
}
