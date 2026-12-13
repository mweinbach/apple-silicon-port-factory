//! Read guest PnP configuration snapshots stored in Enum. CM logical
//! configurations and descriptor handles have independent lifetimes. No
//! resource map from the Apple host is exposed to a guest.
//! ABI from Wine 12.0-rc2 include/cfgmgr32.h and SDK cfg.h, cfgmgr32.h,
//! ddk/wdm.h. See Microsoft Learn CM_Get_First_Log_Conf,
//! CM_Get_Next_Res_Des, CM_Query_Resource_Conflict_List and CM_Add_Res_Des.
use super::*;

mod conflicts;
mod packed;
pub use conflicts::*;

const INVALID_DESCRIPTOR: u32 = 6;
const INVALID_CONFIG: u32 = 7;
const INVALID_TYPE: u32 = 0xb;
const NO_MORE_CONFIG: u32 = 0xe;
const NO_MORE_DESCRIPTORS: u32 = 0xf;
const NO_ARBITRATOR: u32 = 0x1b;
const INVALID_PRIORITY: u32 = 0x27;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_DESCRIPTORS: usize = 65_536;

type Api<T> = Result<T, u32>;

#[derive(Debug)]
struct Descriptor {
    kind: u32,
    bytes: Vec<u8>,
}

#[derive(Debug)]
struct Logical {
    priority: u32,
    descriptors: Vec<Descriptor>,
}

#[derive(Clone)]
struct Cursor {
    configs: Arc<[Logical]>,
    index: usize,
    descriptor: Option<usize>,
}

impl Cursor {
    fn logical(&self) -> &Logical {
        &self.configs[self.index]
    }
    fn value(&self) -> Api<&Descriptor> {
        let index = self.descriptor.ok_or(INVALID_DESCRIPTOR)?;
        Ok(&self.logical().descriptors[index])
    }
    unsafe fn output(self, out: *mut usize) -> Api<()> {
        if out.is_null() {
            return Ok(());
        }
        let handle = devices::new_cookie();
        let mut guard = handles().lock().unwrap();
        guard.try_reserve(1).map_err(|_| 2u32)?;
        guard.insert(handle, self);
        out.write_unaligned(handle);
        Ok(())
    }
}

fn handles() -> &'static Mutex<HashMap<usize, Cursor>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Cursor>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

fn lookup(handle: usize, want_descriptor: Option<bool>) -> Api<Cursor> {
    let code = if want_descriptor == Some(false) {
        INVALID_CONFIG
    } else {
        INVALID_DESCRIPTOR
    };
    handles()
        .lock()
        .unwrap()
        .get(&handle)
        .filter(|item| want_descriptor.is_none_or(|want| item.descriptor.is_some() == want))
        .cloned()
        .ok_or(code)
}

fn release(handle: usize, descriptor: bool) -> u32 {
    let mut table = handles().lock().unwrap();
    if !table
        .get(&handle)
        .is_some_and(|item| item.descriptor.is_some() == descriptor)
    {
        return if descriptor {
            INVALID_DESCRIPTOR
        } else {
            INVALID_CONFIG
        };
    }
    table.remove(&handle);
    CR_SUCCESS
}

fn devnode(node: u32) -> Api<DevEntry> {
    if node == ROOT_DEVINST {
        Ok(DevEntry::Root)
    } else {
        device(node).ok_or(CR_INVALID_DEVNODE)
    }
}
fn output<T>(p: *mut T) -> Api<()> {
    if accessible(p as usize, std::mem::size_of::<T>(), true) {
        Ok(())
    } else {
        Err(CR_INVALID_POINTER)
    }
}
fn optional<T>(p: *mut T) -> Api<()> {
    if p.is_null() {
        Ok(())
    } else {
        output(p)
    }
}
fn status(operation: impl FnOnce() -> Api<()>) -> u32 {
    operation().err().unwrap_or(CR_SUCCESS)
}

fn kind(id: u32) -> Api<()> {
    if matches!(id,1..=4|6|7|0x8000..=0x8004|0xffff) {
        Ok(())
    } else {
        Err(INVALID_TYPE)
    }
}

// Keep the registry's two encodings distinct: allocated/boot/forced data
// is a CM_RESOURCE_LIST. The other vectors describe possible configurations.
fn configs(entry: &DevEntry, flags: u32) -> Api<Vec<Logical>> {
    let (key, name, reg_type) = match flags {
        0 => ("LogConf", "BasicConfigVector", 10),
        1 => ("Control", "FilteredConfigVector", 10),
        2 => ("Control", "AllocConfig", 8),
        3 => ("LogConf", "BootConfig", 8),
        4 => ("LogConf", "ForcedConfig", 8),
        5 => ("LogConf", "OverrideConfigVector", 10),
        _ => return Err(CR_INVALID_FLAG),
    };
    let path = format!(r"{ENUM}\{}\{key}", entry.instance_id());
    let value = open(HKLM, &path, KEY_QUERY_VALUE, OPEN_EXISTING)
        .and_then(|h| OwnedKey(h).query(name, false));
    let (ty, bytes) = match value {
        Err(CR_NO_SUCH_REGISTRY_KEY | CR_NO_SUCH_VALUE) => return Ok(Vec::new()),
        other => other?,
    };
    if ty != reg_type {
        return Err(CR_WRONG_TYPE);
    }
    if bytes.len() > MAX_BYTES {
        return Err(2);
    }
    if ty == 8 {
        packed::allocated(&bytes, flags)
    } else {
        packed::requirements(&bytes)
    }
}

local_cm!(CM_Get_First_Log_Conf,CM_Get_First_Log_Conf_Ex,
(out:*mut usize,node:u32,flags:u32),{
    status(||{
        optional(out)?;
        if flags>5 {return Err(CR_INVALID_FLAG);}
        let configs=configs(&devnode(node)?,flags)?;
        if configs.is_empty(){return Err(NO_MORE_CONFIG);}
        Cursor{configs:configs.into(),index:0,descriptor:None}.output(out)
    })
});

local_cm!(CM_Get_Next_Log_Conf,CM_Get_Next_Log_Conf_Ex,
(out:*mut usize,handle:usize,flags:u32),{
    status(||{
        if flags!=0{return Err(CR_INVALID_FLAG);}
        optional(out)?;
        let mut cursor=lookup(handle,Some(false))?;
        cursor.index+=1;
        if cursor.index>=cursor.configs.len(){return Err(NO_MORE_CONFIG);}
        cursor.output(out)
    })
});

local_cm!(CM_Get_Log_Conf_Priority,CM_Get_Log_Conf_Priority_Ex,
(handle:usize,priority:*mut u32,flags:u32),{
    status(||{
        if flags!=0{return Err(CR_INVALID_FLAG);}
        output(priority)?;
        let cursor=lookup(handle,Some(false))?;
        priority.write_unaligned(cursor.logical().priority);
        Ok(())
    })
});

pub extern "win64" fn CM_Free_Log_Conf_Handle(handle: usize) -> u32 {
    release(handle, false)
}

pub extern "win64" fn CM_Free_Res_Des_Handle(handle: usize) -> u32 {
    release(handle, true)
}

local_cm!(CM_Get_Next_Res_Des,CM_Get_Next_Res_Des_Ex,
(out:*mut usize,handle:usize,filter:u32,resource_id:*mut u32,flags:u32),{
    status(||{
        if flags!=0{return Err(CR_INVALID_FLAG);}
        output(out)?;
        if filter==0 {output(resource_id)?;} else {kind(filter)?;}
        let mut cursor=lookup(handle,None)?;
        let start=cursor.descriptor.map_or(0,|i|i+1);
        let (index,resource)=cursor.logical().descriptors.iter().enumerate().skip(start)
            .find(|(_,d)|filter==0 || d.kind==filter).ok_or(NO_MORE_DESCRIPTORS)?;
        let id=resource.kind;
        cursor.descriptor=Some(index);
        cursor.output(out)?;
        if filter==0 {resource_id.write_unaligned(id);}
        Ok(())
    })
});

fn descriptor_bytes(handle: usize, flags: u32) -> Api<Vec<u8>> {
    if flags > 2 {
        return Err(CR_INVALID_FLAG);
    }
    let cursor = lookup(handle, Some(true))?;
    let value = cursor.value()?;
    let mut bytes = value.bytes.clone();
    if value.kind == 4 && flags == 1 {
        // IRQ_DES_32 has a four-byte affinity, compared with eight for
        // IRQ_DES_64. Do not drop high active processors on conversion.
        if bytes[20..24] != [0; 4] {
            return Err(CR_INVALID_DATA);
        }
        bytes.drain(20..24);
    }
    Ok(bytes)
}

local_cm!(CM_Get_Res_Des_Data_Size,CM_Get_Res_Des_Data_Size_Ex,
(size:*mut u32,handle:usize,flags:u32),{
    status(||{
        output(size)?;
        let data=descriptor_bytes(handle,flags)?;
        size.write_unaligned(data.len() as u32);
        Ok(())
    })
});
local_cm!(CM_Get_Res_Des_Data,CM_Get_Res_Des_Data_Ex,
(handle:usize,buffer:*mut u8,length:u32,flags:u32),{
    status(||{
        if buffer.is_null(){return Err(CR_INVALID_POINTER);}
        let data=descriptor_bytes(handle,flags)?;
        if (length as usize)<data.len(){return Err(CR_BUFFER_SMALL);}
        if !accessible(buffer as usize,data.len(),true){return Err(CR_INVALID_POINTER);}
        std::ptr::copy_nonoverlapping(data.as_ptr(),buffer,data.len());
        Ok(())
    })
});

// These mutations require SeLoadDriverPrivilege even for local devices.
// Do not use a handle to a read-only registry snapshot to confer it.
fn mutation() -> Api<()> {
    let name = to_wide_z("SeLoadDriverPrivilege");
    let saved = crate::teb::last_error();
    let privileged = unsafe { DoesUserHavePrivilege(name.as_ptr()) } != FALSE;
    set_err(saved);
    if privileged {
        log::warn!("Resource configuration mutation requires a PnP manager");
        Err(CR_CALL_NOT_IMPLEMENTED)
    } else {
        Err(CR_ACCESS_DENIED)
    }
}

fn priority_valid(priority: u32) -> bool {
    matches!(
        priority,
        0 | 1
            | 0x2000
            | 0x3000
            | 0x3fff
            | 0x5000
            | 0x7fff
            | 0x8000
            | 0x9000
            | 0xa000
            | 0xc000
            | 0xe000
            | 0xf000
            | 0xffff
    )
}

local_cm!(CM_Add_Empty_Log_Conf,CM_Add_Empty_Log_Conf_Ex,
(out:*mut usize,node:u32,priority:u32,flags:u32),{
    status(||{
        output(out)?;
        if flags&!15!=0 || !matches!(flags&7,0|3|4|5){return Err(CR_INVALID_FLAG);}
        if !priority_valid(priority){return Err(INVALID_PRIORITY);}
        devnode(node)?;
        mutation()
    })
});

local_cm!(CM_Free_Log_Conf,CM_Free_Log_Conf_Ex,(handle:usize,flags:u32),{
    status(||{
        if flags!=0{return Err(CR_INVALID_FLAG);}
        lookup(handle,Some(false))?;
        mutation()
    })
});

unsafe fn supplied(id: u32, data: *const u8, length: u32) -> Api<Descriptor> {
    kind(id)?;
    let n = length as usize;
    if n > MAX_BYTES || n == 0 {
        return Err(CR_INVALID_DATA);
    }
    if !accessible(data as usize, n, false) {
        return Err(CR_INVALID_POINTER);
    }
    let data = std::slice::from_raw_parts(data, n);
    packed::validate(id, data)?;
    Ok(Descriptor {
        kind: id,
        bytes: data.to_vec(),
    })
}

local_cm!(CM_Add_Res_Des,CM_Add_Res_Des_Ex,
(out:*mut usize,config:usize,id:u32,bytes:*const u8,length:u32,flags:u32),{
    status(||{
        if flags!=0{return Err(CR_INVALID_FLAG);}
        optional(out)?;
        lookup(config,Some(false))?;
        supplied(id,bytes,length)?;
        mutation()
    })
});
local_cm!(CM_Modify_Res_Des,CM_Modify_Res_Des_Ex,
(out:*mut usize,handle:usize,id:u32,bytes:*const u8,length:u32,flags:u32),{
    status(||{
        if flags!=0{return Err(CR_INVALID_FLAG);}
        output(out)?;
        lookup(handle,Some(true))?;
        supplied(id,bytes,length)?;
        mutation()
    })
});

local_cm!(CM_Free_Res_Des,CM_Free_Res_Des_Ex,(previous:*mut usize,handle:usize,flags:u32),{
    status(||{
        if flags!=0{return Err(CR_INVALID_FLAG);}
        optional(previous)?;
        lookup(handle,Some(true))?;
        mutation()
    })
});

fn arbitrator(node: u32, id: u32, flags: u32) -> Api<()> {
    if flags > 1 {
        return Err(CR_INVALID_FLAG);
    }
    kind(id)?;
    devnode(node)?;
    // Guest metadata describes allocations, not the free address windows
    // of a bus arbiter. Do not publish a fictitious free range.
    Err(NO_ARBITRATOR)
}
local_cm!(CM_Query_Arbitrator_Free_Size,CM_Query_Arbitrator_Free_Size_Ex,
(size:*mut u32,node:u32,id:u32,flags:u32),{
    status(||{output(size)?;arbitrator(node,id,flags)})
});

local_cm!(CM_Query_Arbitrator_Free_Data,CM_Query_Arbitrator_Free_Data_Ex,
(data:*mut u8,length:u32,node:u32,id:u32,flags:u32),{
    status(||{
        if !accessible(data as usize,length as usize,true) {return Err(CR_INVALID_POINTER);}
        arbitrator(node,id,flags)
    })
});

#[cfg(test)]
mod tests;
