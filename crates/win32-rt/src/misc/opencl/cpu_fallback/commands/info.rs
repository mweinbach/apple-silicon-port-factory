use super::*;
use extended::Kind;

pub(crate) fn retain(kind: Kind, handle: Handle) -> i32 {
    let mut st = state().lock().unwrap();
    let key = handle as usize;
    let count = match kind {
        Kind::Queue => st.queues.get_mut(&key).map(|q| &mut q.ref_count),
        Kind::Event => st.events.get_mut(&key).map(|e| &mut e.ref_count),
        Kind::Mem => st.buffers.get_mut(&key).map(|m| &mut m.ref_count),
        Kind::Program => st.programs.get_mut(&key).map(|p| &mut p.ref_count),
        Kind::Device if handle == device_id() => return CL_SUCCESS, // root devices are permanent
        _ => None,
    };
    let Some(count) = count else {
        return kind.error();
    };
    let Some(next) = count.checked_add(1) else {
        return CL_OUT_OF_HOST_MEMORY;
    };
    *count = next;
    CL_SUCCESS
}

pub(crate) fn exists(kind: Kind, handle: Handle) -> bool {
    let st = state().lock().unwrap();
    let key = handle as usize;
    match kind {
        Kind::Context => st.contexts.contains_key(&key),
        Kind::Queue => st.queues.contains_key(&key),
        Kind::Event => st.events.contains_key(&key),
        Kind::Mem => st.buffers.contains_key(&key),
        Kind::Program => st.programs.contains_key(&key),
        Kind::Device => handle == device_id(),
        _ => false,
    }
}

pub(crate) unsafe fn queue_property(q: Handle, flags: u64, enable: u32, old: *mut u64) -> i32 {
    let mut st = state().lock().unwrap();
    let Some(queue) = st.queues.get_mut(&(q as usize)) else {
        return CL_INVALID_COMMAND_QUEUE;
    };
    if flags & !(CL_QUEUE_PROFILING_ENABLE | CL_QUEUE_OUT_OF_ORDER_EXEC_MODE_ENABLE) != 0 {
        return CL_INVALID_VALUE;
    }
    if flags & CL_QUEUE_OUT_OF_ORDER_EXEC_MODE_ENABLE != 0 {
        return CL_INVALID_QUEUE_PROPERTIES;
    }
    write_opt(old, queue.properties);
    if enable != 0 {
        queue.properties |= flags;
    } else {
        queue.properties &= !flags;
    }
    CL_SUCCESS
}

pub(crate) unsafe fn info(
    kind: Kind,
    handle: Handle,
    name: u32,
    size: usize,
    data: Handle,
    actual: *mut usize,
) -> i32 {
    let st = state().lock().unwrap();
    let key = handle as usize;
    let reply = |bytes: &[u8]| write_info_bytes(bytes, size, data, actual);
    macro_rules! value {
        ($v:expr) => {
            reply(&$v.to_ne_bytes())
        };
    }
    match kind {
        Kind::Context => {
            let Some(c) = st.contexts.get(&key) else {
                return CL_INVALID_CONTEXT;
            };
            match name {
                0x1080 => value!(c.ref_count),
                0x1081 => value!((device_id() as usize)),
                0x1082 => reply(std::slice::from_raw_parts(
                    c.properties.as_ptr().cast::<u8>(),
                    std::mem::size_of_val(c.properties.as_slice()),
                )),
                0x1083 => value!(1u32),
                _ => CL_INVALID_VALUE,
            }
        }
        Kind::Queue => {
            let Some(q) = st.queues.get(&key) else {
                return CL_INVALID_COMMAND_QUEUE;
            };
            match name {
                0x1090 => value!(q.context),
                0x1091 => value!((device_id() as usize)),
                0x1092 => value!(q.ref_count),
                0x1093 => value!(q.properties),
                _ => CL_INVALID_VALUE,
            }
        }
        Kind::Mem => {
            let Some(mem) = st.buffers.get(&key) else {
                return CL_INVALID_MEM_OBJECT;
            };
            match name {
                0x1100 => value!(0x10f0u32),
                0x1101 => value!(mem.flags),
                0x1102 => value!(mem.size),
                0x1103 => value!(
                    (if mem.flags & CL_MEM_USE_HOST_PTR != 0 {
                        mem.data_ptr() as usize
                    } else {
                        0usize
                    })
                ),
                0x1104 => value!((mem.maps.len() as u32)),
                0x1105 => value!(mem.ref_count),
                0x1106 => value!(mem.context),
                0x1107 => value!(mem.parent),
                0x1108 => value!(mem.offset),
                _ => CL_INVALID_VALUE,
            }
        }
        Kind::Program => {
            let Some(p) = st.programs.get(&key) else {
                return CL_INVALID_PROGRAM;
            };
            match name {
                0x1160 => value!(p.ref_count),
                0x1161 => value!(p.context),
                0x1162 => value!(1u32),
                0x1163 => value!((device_id() as usize)),
                0x1164 => reply(&p.source),
                0x1165 => value!(0usize),
                0x1166 => {
                    // This host has no OpenCL C binary. The returned size covers
                    // the single guest pointer slot, whose target stays untouched.
                    if !data.is_null() && size < 8 {
                        return CL_INVALID_VALUE;
                    }
                    write_opt(actual, 8);
                    CL_SUCCESS
                }
                0x1167 | 0x1168 => CL_INVALID_PROGRAM_EXECUTABLE,
                _ => CL_INVALID_VALUE,
            }
        }
        Kind::Event | Kind::Profile => {
            let Some(e) = st.events.get(&key) else {
                return CL_INVALID_EVENT;
            };
            if matches!(kind, Kind::Profile) {
                if !(0x1280..=0x1283).contains(&name) {
                    return CL_INVALID_VALUE;
                }
                let Some(times) = e.times.filter(|_| e.status == CL_COMPLETE) else {
                    return CL_PROFILING_INFO_NOT_AVAILABLE;
                };
                return value!(times[(name - 0x1280) as usize]);
            }
            match name {
                0x11d0 => value!(e.queue),
                0x11d1 => value!(e.command_type),
                0x11d2 => value!(e.ref_count),
                0x11d3 => value!(e.status),
                0x11d4 => value!(e.context),
                _ => CL_INVALID_VALUE,
            }
        }
        _ => kind.error(),
    }
}
