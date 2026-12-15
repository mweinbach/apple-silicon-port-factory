//! Unnamed SEC_IMAGE and a threadless AMD64 guest process. The PEB and
//! image addresses belong only to this object's private address space.
//! Neither is a host pointer, a loader registration or an executable view.
#[path = "passive582/layout.rs"]
mod layout;

use super::{
    user_process, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH,
    STATUS_INVALID_HANDLE, STATUS_INVALID_INFO_CLASS, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_SECTION_NOT_IMAGE, STATUS_SUCCESS,
};
use crate::{
    handles::{self, KObject, Waitable},
    kernel32::{
        file::{
            self,
            staging::{FixedDirectory, Slot},
        },
        guest::{self, OutputBatch},
        process,
        threads::DuplicateError,
    },
    types::{err, HANDLE, NTSTATUS},
};
use layout::ImageLayout;
use std::{
    any::Any,
    collections::HashMap,
    ffi::c_void,
    sync::{
        atomic::{AtomicU32, AtomicUsize, Ordering},
        Arc, LazyLock, Mutex, Weak,
    },
};

pub(super) const SEC_IMAGE: u32 = 0x0100_0000;
const TERMINATING: i32 = 0xc000010au32 as i32;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const QUERY: u32 = 0x1000;
const MAX_IMAGES: usize = 8;
const MAX_PROCESSES: usize = 256;
static IMAGES: AtomicUsize = AtomicUsize::new(0);
static PROCESSES: LazyLock<Mutex<HashMap<u32, Weak<Process>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

// Reserve before reading a file, including concurrent parses in the limit.
struct ImagePermit;
impl Drop for ImagePermit {
    fn drop(&mut self) {
        IMAGES.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Image {
    layout: ImageLayout,
    _reader: Slot,
    _permit: ImagePermit,
    handles: AtomicU32,
}

struct Process {
    pid: u32,
    affinity: usize,
    peb_addr: usize,
    peb: [u8; 4096],
    image: Arc<Image>,
    exit: handles::Guarded<Option<u32>>,
    handles: AtomicU32,
}

impl Waitable for Process {
    fn is_signaled(&self, g: &handles::WaitGuard, _: u32) -> bool {
        self.exit.get(g).is_some()
    }
    fn acquire(&self, _: &handles::WaitGuard, _: u32) -> bool {
        false
    }
}

#[derive(Clone)]
enum Object {
    Section(Arc<Image>),
    Process(Arc<Process>),
}

pub(crate) struct Grant {
    object: Object,
    access: u32,
}

impl Grant {
    fn count(&self) -> &AtomicU32 {
        match &self.object {
            Object::Process(p) => &p.handles,
            Object::Section(s) => &s.handles,
        }
    }
}

impl KObject for Grant {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn type_name(&self) -> &'static str {
        match self.object {
            Object::Section(_) => "Section",
            Object::Process(_) => "Process",
        }
    }
    fn on_handle_open(&self) {
        self.count().fetch_add(1, Ordering::AcqRel);
    }
    fn on_handle_close(&self) {
        self.count().fetch_sub(1, Ordering::AcqRel);
    }
    fn waitable(&self) -> Option<&dyn Waitable> {
        match &self.object {
            Object::Process(p) if self.access & 0x100000 != 0 => Some(&**p),
            _ => None,
        }
    }
    fn wait_error(&self) -> u32 {
        match self.object {
            Object::Process(_) => err::ERROR_ACCESS_DENIED,
            Object::Section(_) => err::ERROR_INVALID_HANDLE,
        }
    }
}

pub(crate) fn identity(obj: &dyn KObject) -> Option<usize> {
    Some(match &obj.as_any().downcast_ref::<Grant>()?.object {
        Object::Process(p) => Arc::as_ptr(p) as usize,
        Object::Section(s) => Arc::as_ptr(s) as usize,
    })
}

pub(super) fn basic_info(obj: &dyn KObject) -> Option<(u32, u32, u32)> {
    let g = obj.as_any().downcast_ref::<Grant>()?;
    let count = g.count().load(Ordering::Acquire);
    let refs = match &g.object {
        Object::Process(p) => Arc::strong_count(p),
        Object::Section(s) => Arc::strong_count(s),
    };
    Some((g.access, count, count.max(refs as u32)))
}

pub(crate) fn duplicate_grant(
    obj: Arc<dyn KObject>,
    requested: u32,
) -> Result<Arc<dyn KObject>, DuplicateError> {
    let Some(g) = obj.as_any().downcast_ref::<Grant>() else {
        return Ok(obj);
    };
    let explicit = requested & !MAXIMUM_ALLOWED;
    let access = match &g.object {
        Object::Section(_) => file::section_access(explicit),
        Object::Process(_) if explicit == 0 => 0,
        Object::Process(_) => {
            user_process::map_process_access(explicit).map_err(|_| DuplicateError::AccessDenied)?
        }
    };
    if access & !g.access != 0 {
        return Err(DuplicateError::AccessDenied);
    }
    if requested & MAXIMUM_ALLOWED != 0 {
        return Ok(obj);
    }
    Ok(Arc::new(Grant {
        object: g.object.clone(),
        access,
    }))
}

fn pin_image(file_handle: HANDLE) -> Result<Arc<Image>, i32> {
    let f = handles::get_as::<file::FileObj>(file_handle).ok_or(STATUS_INVALID_HANDLE)?;
    if f.kind != file::FileKind::Disk || f.access & 0x9000_0001 == 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    IMAGES
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < MAX_IMAGES).then_some(n + 1)
        })
        .map_err(|_| STATUS_NO_MEMORY)?;
    let permit = ImagePermit;
    let (reader, raw) = FixedDirectory::read_image(&f, 64 << 20).map_err(|e| match e {
        err::ERROR_SHARING_VIOLATION => 0xc0000043u32 as i32,
        err::ERROR_NOT_ENOUGH_MEMORY => STATUS_NO_MEMORY,
        _ => STATUS_ACCESS_DENIED,
    })?;
    let layout = ImageLayout::parse(&raw)?;
    Ok(Arc::new(Image {
        layout,
        _reader: reader,
        _permit: permit,
        handles: AtomicU32::new(0),
    }))
}

unsafe fn publish(output: OutputBatch<1>, grant: Arc<Grant>, flags: u32) -> NTSTATUS {
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let h = handles::insert_with_flags(grant.clone(), flags);
    if output.publish([&(h as usize).to_le_bytes()]) {
        STATUS_SUCCESS
    } else {
        handles::close_owned(h, &*grant);
        STATUS_ACCESS_VIOLATION
    }
}

pub(super) unsafe fn create_section(
    out: *mut HANDLE,
    desired: u32,
    file: HANDLE,
    flags: u32,
) -> NTSTATUS {
    let Some(output) = OutputBatch::capture([(out as usize, 8)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let access = file::section_access(desired);
    if access & !0x000f001f != 0 {
        return STATUS_ACCESS_DENIED;
    }
    let image = match pin_image(file) {
        Ok(image) => image,
        Err(status) => return status,
    };
    publish(
        output,
        Arc::new(Grant {
            object: Object::Section(image),
            access,
        }),
        flags,
    )
}

// PID namespace disjoint from Darwin pids. A weak entry never keeps a
// process alive. Check open counts too, since transient lookups hold Arcs.
fn new_process(image: Arc<Image>) -> Result<Arc<Process>, i32> {
    static NEXT: AtomicU32 = AtomicU32::new(0x6000_0000);
    let pid = NEXT
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |p| {
            (p < 0x6fff_fffc).then_some(p + 4)
        })
        .map_err(|_| STATUS_NO_MEMORY)?;
    // MmCreatePeb, AMD64 26100 (83f431, 8d6ba1..8d6d8d). The initial
    // thread has not run: leave process parameters, loader and heap NULL.
    use crate::teb::{self, peb_off as off};
    let info = &image.layout.info;
    let mut peb = [0; teb::PEB_SIZE];
    peb[3] = info[0x33] & 4;
    peb[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
    peb[off::IMAGE_BASE..off::IMAGE_BASE + 8].copy_from_slice(&image.layout.base.to_le_bytes());
    for (offset, value) in [
        (off::NUMBER_OF_PROCESSORS, crate::process::num_cpus()),
        (off::OS_MAJOR, teb::OS_MAJOR),
        (off::OS_MINOR, teb::OS_MINOR),
        (off::OS_BUILD, teb::OS_BUILD),
        (off::OS_PLATFORM_ID, 2),
        (
            off::IMAGE_SUBSYSTEM,
            u32::from_le_bytes(info[32..36].try_into().unwrap()),
        ),
        (
            off::IMAGE_SUBSYSTEM + 4,
            u16::from_le_bytes([info[38], info[39]]) as u32,
        ),
        (
            off::IMAGE_SUBSYSTEM + 8,
            u16::from_le_bytes([info[36], info[37]]) as u32,
        ),
        (off::SESSION_ID, 1),
    ] {
        peb[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    let mut peb_addr = 0x7fff_0000_0000usize;
    if (image.layout.base..image.layout.base + image.layout.bytes.len() as u64)
        .contains(&(peb_addr as u64))
    {
        peb_addr -= 0x1000_0000;
    }
    Ok(Arc::new(Process {
        pid,
        image,
        peb,
        peb_addr,
        affinity: process::current_process_affinity_mask(),
        exit: handles::Guarded::new(None),
        handles: AtomicU32::new(0),
    }))
}

// The ninth Win64 argument is the job member level (ULONG).
pub unsafe extern "win64" fn NtCreateProcessEx(
    out: *mut HANDLE,
    desired: u32,
    attrs: *const c_void,
    parent: HANDLE,
    flags: u32,
    section: HANDLE,
    debug: HANDLE,
    exception: HANDLE,
    job_level: u32,
) -> NTSTATUS {
    if flags != 0 || !debug.is_null() || !exception.is_null() || job_level != 0 || section.is_null()
    {
        return STATUS_NOT_SUPPORTED;
    }
    let handle_flags = match user_process::unnamed_handle_flags(attrs) {
        Ok(f) => f,
        Err(status) => return status,
    };
    if !process::is_self(parent) {
        return match handles::get(parent) {
            Some(o) if o.type_name() == "Process" => STATUS_NOT_SUPPORTED,
            Some(_) => STATUS_OBJECT_TYPE_MISMATCH,
            None => STATUS_INVALID_HANDLE,
        };
    }
    if user_process::granted_access_for_handle(parent).unwrap_or(0) & 0x80 == 0 {
        return STATUS_ACCESS_DENIED;
    }
    let access = match user_process::map_process_access(desired) {
        Ok(mask) => mask,
        Err(status) => return status,
    };
    let Some(output) = OutputBatch::capture([(out as usize, 8)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let Some(g) = handles::get_as::<Grant>(section) else {
        return if let Some((_, rights, _)) = file::mapping_info(section) {
            if rights & 8 == 0 {
                STATUS_ACCESS_DENIED
            } else {
                STATUS_SECTION_NOT_IMAGE
            }
        } else if handles::get(section).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
    };
    let Object::Section(image) = &g.object else {
        return STATUS_OBJECT_TYPE_MISMATCH;
    };
    if g.access & 8 == 0 {
        return STATUS_ACCESS_DENIED;
    }
    let p = match new_process(image.clone()) {
        Ok(p) => p,
        Err(status) => return status,
    };
    let mut registry = crate::thread::defer_lock(&PROCESSES);
    registry.retain(|_, weak| weak.strong_count() != 0);
    if registry.len() >= MAX_PROCESSES {
        return STATUS_NO_MEMORY;
    }
    let status = publish(
        output,
        Arc::new(Grant {
            object: Object::Process(p.clone()),
            access,
        }),
        handle_flags,
    );
    if status == STATUS_SUCCESS {
        registry.insert(p.pid, Arc::downgrade(&p));
    }
    status
}

/// Pin an already-live PID until the new handle takes ownership. A
/// transient query Arc alone must never let an open revive a closed PID.
pub(crate) struct Opening(Arc<Process>);
impl Opening {
    fn reserve(p: Arc<Process>) -> Option<Self> {
        p.handles
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                if n == 0 {
                    None
                } else {
                    n.checked_add(1)
                }
            })
            .ok()?;
        Some(Self(p))
    }
}

// DuplicateHandle can keep a source Arc alive after a racing last close.
// Reserve before narrowing rights, including DUPLICATE_SAME_ACCESS.
pub(crate) fn reserve_duplicate(obj: &dyn KObject) -> Result<Option<Opening>, DuplicateError> {
    match obj.as_any().downcast_ref::<Grant>().map(|g| &g.object) {
        Some(Object::Process(p)) => Opening::reserve(p.clone())
            .map(Some)
            .ok_or(DuplicateError::InvalidHandle),
        _ => Ok(None),
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.0.handles.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A terminated process still has a session until its last handle goes away.
/// Transient Arc references alone must not extend PID visibility.
pub(crate) fn contains_pid(pid: u32) -> bool {
    crate::thread::defer_lock(&PROCESSES)
        .get(&pid)
        .and_then(|entry| entry.upgrade())
        .is_some_and(|p| p.handles.load(Ordering::Acquire) != 0)
}

pub(crate) fn open(pid: u32, access: u32, flags: u32) -> Option<(HANDLE, Arc<Grant>)> {
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let p = crate::thread::defer_lock(&PROCESSES).get(&pid)?.upgrade()?;
    let pin = Opening::reserve(p)?;
    let grant = Arc::new(Grant {
        object: Object::Process(pin.0.clone()),
        access,
    });
    Some((handles::insert_with_flags(grant.clone(), flags), grant))
}

pub(crate) fn process_info(h: HANDLE) -> Option<Result<(u32, u32), i32>> {
    let g = handles::get_as::<Grant>(h)?;
    let Object::Process(p) = &g.object else {
        return None;
    };
    if g.access & QUERY == 0 {
        return Some(Err(STATUS_ACCESS_DENIED));
    }
    let code = *p.exit.get(&handles::wait_lock());
    Some(Ok((p.pid, code.unwrap_or(0x103))))
}

pub(crate) fn terminate(h: HANDLE, code: u32) -> Option<i32> {
    let g = handles::get_as::<Grant>(h)?;
    let Object::Process(p) = &g.object else {
        return None;
    };
    if g.access & 1 == 0 {
        return Some(STATUS_ACCESS_DENIED);
    }
    {
        let guard = handles::wait_lock();
        let exit = p.exit.get(&guard);
        if exit.is_some() {
            return Some(TERMINATING);
        }
        *exit = Some(code);
    }
    handles::notify_object_key(p.wait_key(), usize::MAX);
    Some(STATUS_SUCCESS)
}

unsafe fn reply(out: *mut u8, bytes: &[u8], ret: *mut u8, length: &[u8]) -> NTSTATUS {
    let success = if ret.is_null() {
        OutputBatch::capture([(out as usize, bytes.len())]).is_some_and(|b| b.publish([bytes]))
    } else {
        OutputBatch::capture([(out as usize, bytes.len()), (ret as usize, length.len())])
            .is_some_and(|b| b.publish([bytes, length]))
    };
    if success {
        STATUS_SUCCESS
    } else {
        STATUS_ACCESS_VIOLATION
    }
}

pub(super) unsafe fn query(
    h: HANDLE,
    section: bool,
    class: u32,
    out: *mut u8,
    len: usize,
    ret: *mut u8,
) -> Option<i32> {
    let grant = handles::get_as::<Grant>(h)?;
    if !section && class == 37 {
        // 26100 NtQueryInformationProcess: probe the address range and
        // ReturnLength (ae176d..ae17b5), then check the exact size before
        // referencing the process (ae2628..ae265f). Only success writes
        // ReturnLength (ae2739). The body isn't touched until after rundown.
        const STATUS_DATATYPE_MISALIGNMENT: i32 = 0x8000_0002u32 as i32;
        if len != 0 && out as usize & 3 != 0 {
            return Some(STATUS_DATATYPE_MISALIGNMENT);
        }
        if (len != 0 && (out as usize).saturating_add(len) > 0x7fff_ffff_0000)
            || (!ret.is_null() && (!guest::writable(ret, 4) || guest::read::<4>(ret).is_err()))
        {
            return Some(STATUS_ACCESS_VIOLATION);
        }
        if len != 64 {
            return Some(STATUS_INFO_LENGTH_MISMATCH);
        }
    }
    let mut data = [0u8; 64];
    let needed: usize = match (&grant.object, section) {
        (Object::Section(s), true) => {
            if grant.access & 1 == 0 {
                return Some(STATUS_ACCESS_DENIED);
            }
            match class {
                0 => {
                    data[8..12].copy_from_slice(&(SEC_IMAGE | 0x800000).to_le_bytes());
                    data[16..24].copy_from_slice(&s.layout.bytes.len().to_le_bytes());
                    24
                }
                1 => {
                    data = s.layout.info;
                    64
                }
                _ => return Some(STATUS_INVALID_INFO_CLASS),
            }
        }
        (Object::Process(p), false) => {
            if grant.access & QUERY == 0 {
                return Some(STATUS_ACCESS_DENIED);
            }
            let exit = *p.exit.get(&handles::wait_lock());
            match class {
                0 => {
                    data[..4].copy_from_slice(&exit.unwrap_or(0x103).to_le_bytes());
                    data[8..16].copy_from_slice(&p.peb_addr.to_le_bytes());
                    data[16..24].copy_from_slice(&p.affinity.to_le_bytes());
                    data[24..28].copy_from_slice(&8i32.to_le_bytes());
                    data[32..36].copy_from_slice(&p.pid.to_le_bytes());
                    data[40..44].copy_from_slice(&std::process::id().to_le_bytes());
                    48
                }
                0x1a => 8, // ProcessWow64Information: native AMD64, no WOW64 PEB.
                37 if exit.is_some() => return Some(TERMINATING),
                37 => {
                    data = p.image.layout.info;
                    64
                }
                _ => return Some(STATUS_INVALID_INFO_CLASS),
            }
        }
        _ => return Some(STATUS_OBJECT_TYPE_MISMATCH),
    };
    let length = needed.to_le_bytes();
    let length = &length[..if section { 8 } else { 4 }];
    if len < needed || (!section && len != needed) {
        if !ret.is_null() && guest::write(ret, length).is_err() {
            return Some(STATUS_ACCESS_VIOLATION);
        }
        return Some(STATUS_INFO_LENGTH_MISMATCH);
    }
    Some(reply(out, &data[..needed], ret, length))
}

/// Only the object's two owned byte arrays are addressable. In particular,
/// never reinterpret an offset in this snapshot as a local address.
pub(crate) unsafe fn read_snapshot(
    h: HANDLE,
    address: usize,
    out: *mut c_void,
    size: usize,
    ret: *mut usize,
) -> Option<i32> {
    let grant = handles::get_as::<Grant>(h)?;
    let Object::Process(p) = &grant.object else {
        return None;
    };
    if grant.access & 0x10 == 0 {
        return Some(STATUS_ACCESS_DENIED);
    }
    if p.exit.get(&handles::wait_lock()).is_some() {
        return Some(TERMINATING);
    }
    if size == 0 {
        return Some(if ret.is_null() || guest::write(ret, &[0; 8]).is_ok() {
            STATUS_SUCCESS
        } else {
            STATUS_ACCESS_VIOLATION
        });
    }
    for (base, bytes) in [
        (p.peb_addr, &p.peb[..]),
        (p.image.layout.base as usize, &p.image.layout.bytes[..]),
    ] {
        if let Some(part) = address
            .checked_sub(base)
            .and_then(|off| bytes.get(off..))
            .and_then(|rest| rest.get(..size))
        {
            return Some(reply(out.cast(), part, ret.cast(), &size.to_le_bytes()));
        }
    }
    Some(STATUS_ACCESS_VIOLATION)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        ptr::{null, null_mut},
    };

    #[test]
    fn exclusive_source_at_mount_root_transfers_only_the_image_lease() {
        let mount = crate::path::tests::temp_mount(r"Q:\exclusive582");
        fs::write(
            mount.root.join("image.exe"),
            layout::tests::make_zig_shaped_exe(),
        )
        .unwrap();
        let name = crate::strings::to_wide_z(r"Q:\exclusive582\image.exe");
        unsafe {
            let open = |access, share| {
                file::CreateFileW(name.as_ptr(), access, share, null_mut(), 3, 0, null_mut())
            };
            let source = open(0x80000000, 0);
            let image = pin_image(source).unwrap();
            assert_eq!(open(0x80000000, 7), crate::types::INVALID_HANDLE_VALUE);
            assert!(handles::close(source));
            assert!(handles::close(open(0x80000000, 7)));
            assert_eq!(open(0x40000000, 7), crate::types::INVALID_HANDLE_VALUE);
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            drop(image);
            assert!(handles::close(open(0x40000000, 7)));
        }
    }

    #[test]
    fn process_snapshot_is_independent_of_the_caller_and_replacement_file() {
        let mount = crate::path::tests::temp_mount(r"Q:\passive582");
        let dir = mount.root.join("test");
        fs::create_dir(&dir).unwrap();
        let image = dir.join("image.exe");
        fs::write(&image, layout::tests::make_zig_shaped_exe()).unwrap();
        let name = crate::strings::to_wide_z(r"Q:\passive582\test\image.exe");
        unsafe {
            let file =
                file::CreateFileW(name.as_ptr(), 0x80000000, 1, null_mut(), 3, 0, null_mut());
            assert!(handles::get_as::<file::FileObj>(file).is_some());
            let mut section = null_mut();
            assert_eq!(create_section(&mut section, 9, file, 0), STATUS_SUCCESS);
            let stale = crate::heap::alloc(8, true);
            assert!(!stale.is_null());
            let batch = OutputBatch::capture([(stale as usize, 8)]).unwrap();
            assert!(crate::heap::free(stale));
            let grant = handles::get_as::<Grant>(section).unwrap();
            assert_eq!(publish(batch, grant.clone(), 0), STATUS_ACCESS_VIOLATION);
            assert_eq!(grant.count().load(Ordering::Acquire), 1);
            drop(grant);
            fs::rename(&image, dir.join("old.exe")).unwrap();
            fs::write(&image, layout::tests::make_zig_shaped_exe()).unwrap();
            assert!(matches!(pin_image(file), Err(STATUS_ACCESS_DENIED)));
            assert!(handles::close(file));
            let mut child = null_mut();
            assert_eq!(
                NtCreateProcessEx(
                    &mut child,
                    0x101011,
                    null(),
                    handles::CURRENT_PROCESS,
                    0,
                    section,
                    null_mut(),
                    null_mut(),
                    0
                ),
                STATUS_SUCCESS
            );
            assert!(handles::close(section));
            let mut basic = [0u8; 49];
            assert_eq!(
                query(child, false, 0, basic.as_mut_ptr().add(1), 48, null_mut()),
                Some(0)
            );
            let peb = usize::from_le_bytes(basic[9..17].try_into().unwrap());
            let mut result = [0u8; 16];
            let mut n = 0;
            let dst = result.as_mut_ptr().cast();
            assert_eq!(read_snapshot(child, peb + 16, dst, 8, &mut n), Some(0));
            let base = usize::from_le_bytes(result[..8].try_into().unwrap());
            assert_eq!((base, n), (0x140000000, 8));
            assert_eq!(
                read_snapshot(child, base + 0x2000, dst, 16, &mut n),
                Some(0)
            );
            assert_eq!(result, [0xa5; 16]);
            assert_eq!(
                read_snapshot(child, dst as usize, dst, 8, &mut n),
                Some(STATUS_ACCESS_VIOLATION)
            );
            assert_eq!(
                read_snapshot(child, peb + 4095, dst, 2, &mut n),
                Some(STATUS_ACCESS_VIOLATION)
            );
            assert_eq!((result, n), ([0xa5; 16], 16));
            let pid = process_info(child).unwrap().unwrap().0;
            assert!(contains_pid(pid));
            let (reduced, _) = open(pid, QUERY, 0).unwrap();
            assert_eq!(
                read_snapshot(reduced, peb, dst, 8, &mut n),
                Some(STATUS_ACCESS_DENIED)
            );
            assert_eq!(terminate(child, 19), Some(0));
            assert_eq!(terminate(child, 20), Some(TERMINATING));
            assert_eq!(read_snapshot(child, peb, dst, 8, &mut n), Some(TERMINATING));
            assert_eq!(process_info(reduced), Some(Ok((pid, 19))));
            assert!(handles::close(child));
            let transient = handles::get(reduced).unwrap();
            let reservation = reserve_duplicate(&*transient).unwrap().unwrap();
            assert!(handles::close(reduced));
            let (other, _) = open(pid, QUERY, 0).unwrap();
            drop(reservation);
            assert!(handles::close(other));
            assert!(!contains_pid(pid));
            assert!(matches!(
                reserve_duplicate(&*transient),
                Err(DuplicateError::InvalidHandle)
            ));
            assert!(open(pid, QUERY, 0).is_none());
            drop(transient);
        }
    }
}
