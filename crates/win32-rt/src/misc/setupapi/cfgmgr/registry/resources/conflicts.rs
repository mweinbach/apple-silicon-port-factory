//! Compare fixed resource assignments visible on the virtual device tree.
//! Conflict lists own their snapshots independently of caller HKEYs.
use super::*;
use packed::{dword, qword};

const INVALID_LIST: u32 = 0x39;
const INVALID_INDEX: u32 = 0x3a;
const INVALID_SIZE: u32 = 0x3b;

struct Conflict {
    node: u32,
    description: String,
    cursor: Cursor,
}

fn table() -> &'static Mutex<HashMap<usize, Vec<Conflict>>> {
    static CONFLICTS: OnceLock<Mutex<HashMap<usize, Vec<Conflict>>>> = OnceLock::new();
    CONFLICTS.get_or_init(Default::default)
}

struct Request {
    space: u32,
    low: u64,
    high: u64,
    shared: bool,
    edge: bool,
    affinity: u64,
}

impl Request {
    fn parse(item: &Descriptor) -> Api<Self> {
        let b = &item.bytes;
        // Only allocated descriptors specify a concrete resource.
        if dword(b, 0) != 0 {
            return Err(CR_INVALID_DATA);
        }
        let (space, low, high) = match item.kind {
            1 | 7 => (1, qword(b, 8), qword(b, 16)),
            2 => {
                // An IO descriptor with fIOD_Memory is memory mapped.
                let space = if dword(b, 24) & 1 == 0 { 1 } else { 2 };
                (space, qword(b, 8), qword(b, 16))
            }
            3 | 4 => (item.kind, dword(b, 12) as u64, dword(b, 12) as u64),
            6 => (6, dword(b, 12) as u64, dword(b, 16) as u64),
            _ => return Err(INVALID_TYPE),
        };
        Ok(Self {
            space,
            low,
            high,
            shared: space == 4 && dword(b, 8) & 1 != 0,
            edge: space == 4 && dword(b, 8) & 2 != 0,
            affinity: if space == 4 { qword(b, 16) } else { 0 },
        })
    }
    fn intersects(&self, other: &Self) -> bool {
        if self.space != other.space || self.low > other.high || self.high < other.low {
            return false;
        }
        if self.space == 4 {
            if self.affinity != 0 && other.affinity != 0 && self.affinity & other.affinity == 0 {
                return false;
            }
            if self.shared && other.shared && self.edge == other.edge {
                return false;
            }
        }
        true
    }
}

unsafe fn collect(
    node: u32,
    id: u32,
    data: *const u8,
    length: u32,
    flags: u32,
) -> Api<Vec<Conflict>> {
    if flags != 0 {
        return Err(CR_INVALID_FLAG);
    }
    devnode(node)?;
    let wanted = Request::parse(&supplied(id, data, length)?)?;
    let mut conflicts = Vec::new();
    let mut budget = MAX_BYTES;
    let nodes = std::iter::once(DevEntry::Root).chain(live_nodes());
    for entry in nodes {
        if entry.dev_inst() == node {
            continue;
        }
        // Allocation overrides the forced and initial (boot) assignments.
        let mut active = Vec::new();
        for source in [2, 4, 3] {
            active = configs(&entry, source)?;
            if !active.is_empty() {
                break;
            }
        }
        if active.is_empty() {
            continue;
        }
        let configs: Arc<[Logical]> = active.into();
        for (index, logical) in configs.iter().enumerate() {
            for (i, resource) in logical.descriptors.iter().enumerate() {
                budget = budget
                    .checked_sub(resource.bytes.len() + std::mem::size_of::<Descriptor>())
                    .ok_or(2u32)?;
                if !wanted.intersects(&Request::parse(resource)?) {
                    continue;
                }
                let description = entry.instance_id();
                budget = budget
                    .checked_sub(description.len() + std::mem::size_of::<Conflict>())
                    .ok_or(2u32)?;
                conflicts.push(Conflict {
                    node: entry.dev_inst(),
                    description,
                    cursor: Cursor {
                        configs: configs.clone(),
                        index,
                        descriptor: Some(i),
                    },
                });
            }
        }
    }
    Ok(conflicts)
}

local_cm!(CM_Detect_Resource_Conflict,CM_Detect_Resource_Conflict_Ex,
(node:u32,id:u32,data:*const u8,length:u32,detected:*mut BOOL,flags:u32),{
    status(||{
        output(detected)?;
        let result=collect(node,id,data,length,flags)?;
        detected.write_unaligned((!result.is_empty()) as BOOL);
        Ok(())
    })
});

pub unsafe extern "win64" fn CM_Query_Resource_Conflict_List(
    out: *mut usize,
    node: u32,
    id: u32,
    data: *const u8,
    length: u32,
    flags: u32,
    machine: HANDLE,
) -> u32 {
    if !local_machine(machine) {
        return CR_CALL_NOT_IMPLEMENTED;
    }
    status(|| {
        output(out)?;
        let conflicts = collect(node, id, data, length, flags)?;
        let handle = devices::new_cookie();
        let mut table = table().lock().unwrap();
        table.try_reserve(1).map_err(|_| 2u32)?;
        table.insert(handle, conflicts);
        out.write_unaligned(handle);
        Ok(())
    })
}

pub extern "win64" fn CM_Free_Resource_Conflict_Handle(handle: usize) -> u32 {
    if table().lock().unwrap().remove(&handle).is_some() {
        CR_SUCCESS
    } else {
        INVALID_LIST
    }
}

pub unsafe extern "win64" fn CM_Get_Resource_Conflict_Count(handle: usize, count: *mut u32) -> u32 {
    status(|| {
        output(count)?;
        let guard = table().lock().unwrap();
        let records = guard.get(&handle).ok_or(INVALID_LIST)?;
        count.write_unaligned(records.len() as u32);
        Ok(())
    })
}

unsafe fn details<T: Unit>(handle: usize, index: u32, out: *mut u8) -> Api<()> {
    if !accessible(out as usize, 8, false) {
        return Err(CR_INVALID_POINTER);
    }
    let size = if std::mem::size_of::<T>() == 2 {
        552
    } else {
        288
    };
    if out.cast::<u32>().read_unaligned() as usize != size {
        return Err(INVALID_SIZE);
    }
    let mask = out.add(4).cast::<u32>().read_unaligned();
    if mask & !15 != 0 {
        return Err(CR_INVALID_FLAG);
    }
    if !accessible(out as usize, size, true) {
        return Err(CR_INVALID_POINTER);
    }
    let guard = table().lock().unwrap();
    let records = guard.get(&handle).ok_or(INVALID_LIST)?;
    let item = records.get(index as usize).ok_or(INVALID_INDEX)?;
    let mut text = T::encode(&item.description);
    text.push(T::default());
    if mask & 8 != 0 && text.len() > 260 {
        return Err(CR_BUFFER_SMALL);
    }
    if mask & 2 != 0 {
        item.cursor.clone().output(out.add(16).cast())?;
    }
    if mask & 1 != 0 {
        out.add(8).cast::<u32>().write_unaligned(item.node);
    }
    if mask & 4 != 0 {
        let flags = if item.node == ROOT_DEVINST { 2 } else { 0 };
        out.add(24).cast::<u32>().write_unaligned(flags);
    }
    if mask & 8 != 0 {
        copy_units(out.add(28).cast::<T>(), &text);
    }
    Ok(())
}

pub unsafe extern "win64" fn CM_Get_Resource_Conflict_DetailsA(
    handle: usize,
    index: u32,
    out: *mut u8,
) -> u32 {
    status(|| details::<u8>(handle, index, out))
}
pub unsafe extern "win64" fn CM_Get_Resource_Conflict_DetailsW(
    handle: usize,
    index: u32,
    out: *mut u8,
) -> u32 {
    status(|| details::<u16>(handle, index, out))
}
