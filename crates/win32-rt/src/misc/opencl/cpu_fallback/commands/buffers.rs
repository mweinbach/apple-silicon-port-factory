use super::*;
const READ_WRITE: u64 = CL_MEM_READ_WRITE | CL_MEM_READ_ONLY | CL_MEM_WRITE_ONLY;
const HOST_ACCESS: u64 = CL_MEM_HOST_NO_ACCESS | CL_MEM_HOST_READ_ONLY | CL_MEM_HOST_WRITE_ONLY;
const STORAGE: u64 = CL_MEM_ALLOC_HOST_PTR | CL_MEM_USE_HOST_PTR | CL_MEM_COPY_HOST_PTR;
const MAP_READ: u64 = 1;
const MAP_WRITE: u64 = 2;
const MAP_INVALIDATE: u64 = 4;

pub(crate) unsafe fn sub_buffer(
    buffer: Handle,
    flags: u64,
    [offset, size]: [usize; 2],
    err: *mut i32,
) -> Handle {
    let mut st = state().lock().unwrap();
    let parent = buffer as usize;
    let Some(b) = st.buffers.get_mut(&parent) else {
        return extended::fail(err, CL_INVALID_MEM_OBJECT);
    };
    if b.parent != 0 {
        return extended::fail(err, CL_INVALID_MEM_OBJECT);
    }
    if size == 0 {
        return extended::fail(err, CL_INVALID_BUFFER_SIZE);
    }
    let invalid_access = (b.flags & CL_MEM_READ_ONLY != 0
        && flags & (CL_MEM_READ_WRITE | CL_MEM_WRITE_ONLY) != 0)
        || (b.flags & CL_MEM_WRITE_ONLY != 0
            && flags & (CL_MEM_READ_WRITE | CL_MEM_READ_ONLY) != 0)
        || (b.flags & CL_MEM_HOST_NO_ACCESS != 0
            && flags & (CL_MEM_HOST_READ_ONLY | CL_MEM_HOST_WRITE_ONLY) != 0)
        || (b.flags & CL_MEM_HOST_READ_ONLY != 0 && flags & CL_MEM_HOST_WRITE_ONLY != 0)
        || (b.flags & CL_MEM_HOST_WRITE_ONLY != 0 && flags & CL_MEM_HOST_READ_ONLY != 0);
    if flags & !(READ_WRITE | HOST_ACCESS) != 0
        || invalid_access
        || (flags & READ_WRITE).count_ones() > 1
        || (flags & HOST_ACCESS).count_ones() > 1
        || offset.checked_add(size).is_none_or(|end| end > b.size)
    {
        return extended::fail(err, CL_INVALID_VALUE);
    }
    if offset % 128 != 0 {
        return extended::fail(err, CL_MISALIGNED_SUB_BUFFER_OFFSET);
    }
    let mut flags = flags | (b.flags & STORAGE);
    for mask in [READ_WRITE, HOST_ACCESS] {
        if flags & mask == 0 {
            flags |= b.flags & mask;
        }
    }
    let context = b.context;
    let data = b.data_ptr_mut().add(offset) as usize;
    b.ref_count += 1;
    st.contexts.get_mut(&context).unwrap().ref_count += 1;
    let id = st.alloc_handle();
    st.buffers.insert(
        id,
        CpuBuffer {
            context,
            flags,
            parent,
            offset,
            size,
            ref_count: 1,
            maps: vec![],
            destructors: vec![],
            backing: BufferBacking::HostPtr(data),
        },
    );
    write_opt(err, CL_SUCCESS);
    id as Handle
}

fn host_access(mem: &CpuBuffer, read: bool, write: bool) -> Result<(), i32> {
    if mem.flags & CL_MEM_HOST_NO_ACCESS != 0
        || (read && mem.flags & CL_MEM_HOST_WRITE_ONLY != 0)
        || (write && mem.flags & CL_MEM_HOST_READ_ONLY != 0)
    {
        return Err(CL_INVALID_OPERATION);
    }
    Ok(())
}

pub(crate) unsafe fn fill(
    q: Handle,
    mem: Handle,
    pattern: &[u8],
    offset: usize,
    size: usize,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    let id = mem as usize;
    let bytes = pattern.to_vec();
    submit(q, 0x1207, n, list, out, false, vec![id], |st| {
        let b = st.buffers.get_mut(&id).unwrap();
        if offset.checked_add(size).is_none_or(|end| end > b.size) {
            return Err(CL_INVALID_VALUE);
        }
        let ptr = b.data_ptr_mut().add(offset) as usize;
        Ok(Box::new(move || {
            let dst = std::slice::from_raw_parts_mut(ptr as *mut u8, size);
            for slot in dst.chunks_exact_mut(bytes.len()) {
                slot.copy_from_slice(&bytes);
            }
        }))
    })
}

pub(crate) unsafe fn map(
    q: Handle,
    mem: Handle,
    blocking: u32,
    flags: u64,
    offset: usize,
    size: usize,
    n: u32,
    list: Handles,
    out: Out,
    err: *mut i32,
) -> Handle {
    let id = mem as usize;
    let mut mapped = 0usize;
    let rc = submit(q, 0x11fb, n, list, out, blocking != 0, vec![id], |st| {
        let b = st.buffers.get_mut(&id).unwrap();
        if size == 0
            || flags == 0
            || flags & !(MAP_READ | MAP_WRITE | MAP_INVALIDATE) != 0
            || (flags & MAP_INVALIDATE != 0 && flags != MAP_INVALIDATE)
            || offset.checked_add(size).is_none_or(|end| end > b.size)
        {
            return Err(CL_INVALID_VALUE);
        }
        host_access(
            b,
            flags & MAP_READ != 0,
            flags & (MAP_WRITE | MAP_INVALIDATE) != 0,
        )?;
        mapped = b.data_ptr_mut().add(offset) as usize;
        b.maps.push(mapped);
        b.ref_count += 1;
        Ok(Box::new(|| {}))
    });
    if rc != CL_SUCCESS {
        if mapped != 0 {
            let mut st = state().lock().unwrap();
            if let Some(b) = st.buffers.get_mut(&id) {
                if let Some(index) = b.maps.iter().rposition(|&p| p == mapped) {
                    b.maps.swap_remove(index);
                }
            }
            drop(st);
            release_mem_object(mem);
        }
        return extended::fail(err, rc);
    }
    write_opt(err, rc);
    mapped as Handle
}

pub(crate) unsafe fn unmap(
    q: Handle,
    mem: Handle,
    ptr: Handle,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    let id = mem as usize;
    submit(q, 0x11fd, n, list, out, false, vec![id], |st| {
        let b = st.buffers.get_mut(&id).unwrap();
        let index = b
            .maps
            .iter()
            .position(|&p| p == ptr as usize)
            .ok_or(CL_INVALID_VALUE)?;
        b.maps.swap_remove(index);
        // The command itself holds a reference until it has completed.
        b.ref_count -= 1;
        Ok(Box::new(|| {}))
    })
}

pub(crate) unsafe fn migrate(q: Handle, mems: &[Handle], n: u32, list: Handles, out: Out) -> i32 {
    // The single CPU device already shares host storage. A migration still
    // waits for all prerequisites and pins each allocation until completion.
    let ids = mems.iter().map(|&m| m as usize).collect();
    submit(q, 0x1206, n, list, out, false, ids, |_| Ok(Box::new(|| {})))
}

#[derive(Clone, Copy)]
struct Rect {
    start: usize,
    row: usize,
    slice: usize,
    end: usize,
}

impl Rect {
    fn new(
        origin: [usize; 3],
        [width, height, depth]: [usize; 3],
        pitches: [usize; 2],
    ) -> Option<Self> {
        let [x, y, z] = origin;
        let row = if pitches[0] == 0 { width } else { pitches[0] };
        if width == 0 || height == 0 || depth == 0 || row < width {
            return None;
        }
        let rows = row.checked_mul(height)?;
        let slice = if pitches[1] == 0 { rows } else { pitches[1] };
        if slice < rows || slice % row != 0 {
            return None;
        }
        let start = x
            .checked_add(y.checked_mul(row)?)?
            .checked_add(z.checked_mul(slice)?)?;
        let end = start
            .checked_add((depth - 1).checked_mul(slice)?)?
            .checked_add((height - 1).checked_mul(row)?)?
            .checked_add(width)?;
        if end > isize::MAX as usize {
            return None;
        }
        Some(Self {
            start,
            row,
            slice,
            end,
        })
    }
    fn rows(self, base: usize, [_, height, depth]: [usize; 3]) -> impl Iterator<Item = usize> {
        (0..depth).flat_map(move |z| {
            (0..height).map(move |y| base + self.start + z * self.slice + y * self.row)
        })
    }
}

pub(crate) unsafe fn rect(
    q: Handle,
    src: Handle,
    dst: Handle,
    host: Handle,
    blocking: bool,
    origins: [[usize; 3]; 2],
    region: [usize; 3],
    pitches: [[usize; 2]; 2],
    command: u32,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    let src_id = src as usize;
    let dst_id = dst as usize;
    let host = host as usize;
    let ids = [src_id, dst_id].into_iter().filter(|&v| v != 0).collect();
    submit(q, command, n, list, out, blocking, ids, |st| {
        let a = Rect::new(origins[0], region, pitches[0]).ok_or(CL_INVALID_VALUE)?;
        let b = Rect::new(origins[1], region, pitches[1]).ok_or(CL_INVALID_VALUE)?;
        if src_id == dst_id && src_id != 0 && (a.row != b.row || a.slice != b.slice) {
            return Err(CL_INVALID_VALUE);
        }
        let mut address = |id: usize, rect: Rect, write: bool| -> Result<usize, i32> {
            if id == 0 {
                if host == 0 || host.checked_add(rect.end).is_none() {
                    return Err(CL_INVALID_VALUE);
                }
                if crate::kernel32::memory::inaccessible(
                    host + rect.start,
                    rect.end - rect.start,
                    write,
                )
                .is_some()
                {
                    return Err(CL_INVALID_VALUE);
                }
                return Ok(host);
            }
            let mem = st.buffers.get_mut(&id).unwrap();
            if rect.end > mem.size {
                return Err(CL_INVALID_VALUE);
            }
            if host != 0 {
                host_access(mem, !write, write)?;
            }
            Ok(mem.data_ptr_mut() as usize)
        };
        let from = address(src_id, a, false)?;
        let to = address(dst_id, b, true)?;
        let width = region[0];
        if host == 0 && from + a.start < to + b.end && to + b.start < from + a.end {
            // Pitched boxes can have overlapping envelopes but disjoint rows.
            let mut left = a.rows(from, region).peekable();
            let mut right = b.rows(to, region).peekable();
            while let (Some(&x), Some(&y)) = (left.peek(), right.peek()) {
                if x + width <= y {
                    left.next();
                } else if y + width <= x {
                    right.next();
                } else {
                    return Err(CL_MEM_COPY_OVERLAP);
                }
            }
        }
        Ok(Box::new(move || {
            for (x, y) in a.rows(from, region).zip(b.rows(to, region)) {
                std::ptr::copy(x as *const u8, y as *mut u8, width);
            }
        }))
    })
}

pub(crate) unsafe fn enqueue_read_buffer(
    q: Handle,
    mem: Handle,
    blocking: u32,
    offset: usize,
    size: usize,
    ptr: Handle,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    if mem.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    rect(
        q,
        mem,
        std::ptr::null_mut(),
        ptr,
        blocking != 0,
        [[offset, 0, 0], [0; 3]],
        [size, 1, 1],
        [[0; 2]; 2],
        CL_COMMAND_READ_BUFFER,
        n,
        list,
        out,
    )
}

pub(crate) unsafe fn enqueue_write_buffer(
    q: Handle,
    mem: Handle,
    blocking: u32,
    offset: usize,
    size: usize,
    ptr: *const c_void,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    if mem.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    rect(
        q,
        std::ptr::null_mut(),
        mem,
        ptr.cast_mut(),
        blocking != 0,
        [[0; 3], [offset, 0, 0]],
        [size, 1, 1],
        [[0; 2]; 2],
        CL_COMMAND_WRITE_BUFFER,
        n,
        list,
        out,
    )
}

pub(crate) unsafe fn enqueue_copy_buffer(
    q: Handle,
    src: Handle,
    dst: Handle,
    so: usize,
    doff: usize,
    size: usize,
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    if src.is_null() || dst.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    rect(
        q,
        src,
        dst,
        std::ptr::null_mut(),
        false,
        [[so, 0, 0], [doff, 0, 0]],
        [size, 1, 1],
        [[0; 2]; 2],
        CL_COMMAND_COPY_BUFFER,
        n,
        list,
        out,
    )
}

pub(crate) unsafe fn native_kernel(
    q: Handle,
    proc: usize,
    mut args: Vec<u128>,
    locations: Vec<usize>,
    mems: &[Handle],
    n: u32,
    list: Handles,
    out: Out,
) -> i32 {
    let ids: Vec<_> = mems
        .iter()
        .filter(|p| !p.is_null())
        .map(|&m| m as usize)
        .collect();
    submit(q, 0x11f2, n, list, out, false, ids, |st| {
        for (&mem, &off) in mems.iter().zip(&locations) {
            let addr = if mem.is_null() {
                0
            } else {
                st.buffers.get_mut(&(mem as usize)).unwrap().data_ptr_mut() as usize
            };
            args.as_mut_ptr()
                .cast::<u8>()
                .add(off)
                .cast::<usize>()
                .write_unaligned(addr);
        }
        Ok(Box::new(move || {
            let ptr = if args.is_empty() {
                0
            } else {
                args.as_mut_ptr() as usize
            };
            extended::callback(proc, ptr, 0, 0);
        }))
    })
}
