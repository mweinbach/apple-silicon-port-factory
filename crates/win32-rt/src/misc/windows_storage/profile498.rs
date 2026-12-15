//! Explorer profile snapshots. Windows.Storage 26100.863 AMD64, matching
//! PDB 3D78230DF041182ABEE03363FBB75385: #127 (334830), SaveSharedMemCache
//! (2a1978), EnumINIFilesCB (2cffd0), LoadFromSharedMem (43ec0).
//! Only an in-process guest cache manager can publish the mapped heap. The
//! manager owns its storage format outside the allocation passed to Commit.

mod disk;

use super::globals::explorer_server_mode;
use crate::com::{guid, ComPtr, Guid, IID_IClassFactory};
use crate::heap::{self, OutputSpan, ProcessView};
use crate::misc::combase::{activation, current_apartment_id, interface::MethodWatch, ApartmentId};
use crate::misc::ole32;
use crate::types::{E_FAIL, E_OUTOFMEMORY, E_POINTER, HRESULT};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const CLASS: Guid = guid("1f486a52-3cb1-48fd-8f50-b8dc300d9f9d");
const MANAGER: Guid = guid("ecf31d61-e474-453c-bee7-de68e441c6d0");
const PROFILE: Guid = guid("afbf9f1a-8ee8-4c77-af34-c647e37ca0d9");
const HEADER: usize = 0x20;
const ITEM: usize = 0x20;
const DATA: usize = 0x7d0;
type Result<T> = std::result::Result<T, HRESULT>;

pub(in crate::misc) fn record(path: &str, section: &[u16]) {
    if section.len() >= DATA {
        return;
    }
    disk::record(path, section);
}

pub(in crate::misc) fn invalidate(path: &str) {
    disk::invalidate(path);
}

// Registration is held through the last Release. A callback can revoke it
// or replace the factory, even with an object at the same address.
struct Session {
    apartment: ApartmentId,
    registration: Arc<ComPtr>,
}

impl Session {
    fn live(&self) -> Result<()> {
        if !explorer_server_mode()
            || current_apartment_id() != Some(self.apartment)
            || !ole32::find_registered_class_object(&CLASS.to_bytes(), 1)
                .is_some_and(|p| Arc::ptr_eq(&p, &self.registration))
        {
            return Err(E_FAIL);
        }
        Ok(())
    }
}

struct Object<'a, const N: usize> {
    session: &'a Session,
    ptr: *mut c_void,
    watch: MethodWatch<N>,
}

impl<const N: usize> Drop for Object<'_, N> {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = self.watch.target(2) {
                crate::call_guest8(release, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

impl<'a, const N: usize> Object<'a, N> {
    unsafe fn adopt(session: &'a Session, ptr: *mut c_void, slots: [usize; N]) -> Result<Self> {
        let release = MethodWatch::capture(ptr, [2])?;
        let watch = match MethodWatch::capture(ptr, slots) {
            Ok(w) => w,
            Err(e) => {
                crate::call_guest8(release.target(2)?, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
                return Err(e);
            }
        };
        let obj = Self {
            session,
            ptr,
            watch,
        };
        session.live()?;
        Ok(obj)
    }

    unsafe fn call(&self, slot: usize, args: &[u64]) -> Result<()> {
        self.session.live()?;
        let mut a = [0; 6];
        a[..args.len()].copy_from_slice(args);
        let hr = crate::call_guest8(
            self.watch.target(slot)?,
            self.ptr as u64,
            a[0],
            a[1],
            a[2],
            a[3],
            a[4],
            a[5],
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        Ok(())
    }

    unsafe fn child<const M: usize>(
        &self,
        slot: usize,
        arg: usize,
        slots: [usize; M],
    ) -> Result<Object<'a, M>> {
        let out = stage(8)?;
        self.call(slot, &[arg as u64, out.as_ptr() as u64])?;
        Object::adopt(
            self.session,
            out.as_ptr().cast::<*mut c_void>().read_unaligned(),
            slots,
        )
    }

    unsafe fn base(&self) -> Result<usize> {
        let out = stage(8)?;
        self.call(5, &[out.as_ptr() as u64])?;
        Ok(out.as_ptr().cast::<usize>().read_unaligned())
    }

    unsafe fn alloc(&self, size: usize) -> Result<usize> {
        let out = stage(4)?;
        let off = out.as_ptr().cast::<u32>();
        off.write_unaligned(u32::MAX);
        self.call(3, &[size as u64, off as u64])?;
        Ok(off.read_unaligned() as usize)
    }
}

fn stage(size: usize) -> Result<ProcessView> {
    ProcessView::new(size).ok_or(E_OUTOFMEMORY)
}

unsafe fn activate(session: &Session) -> Result<Object<'_, 2>> {
    // Same QI / CreateInstance sequence as CoCreateInstance, with watched
    // release targets and process-heap arguments for the private interfaces.
    let reg = session.registration.as_ptr();
    let qi = MethodWatch::capture(reg, [0])?;
    let args = stage(24)?;
    let iid = args.as_ptr().cast::<Guid>();
    let out = iid.add(1).cast::<*mut c_void>();
    iid.write_unaligned(IID_IClassFactory);
    let hr = crate::call_guest8(
        qi.target(0)?,
        reg as u64,
        iid as u64,
        out as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let factory = Object::adopt(session, out.read_unaligned(), [2, 3])?;
    iid.write_unaligned(MANAGER);
    out.write_unaligned(std::ptr::null_mut());
    factory.call(3, &[0, iid as u64, out as u64])?;
    Object::adopt(session, out.read_unaligned(), [2, 3])
}

// All offsets, including those allocated by the data subheap, refer to
// the same base. Collect disjoint reservations before writing any bytes.
struct Layout {
    size: usize,
    ranges: Vec<std::ops::Range<usize>>,
}

impl Layout {
    fn claim(&mut self, start: usize, len: usize) -> Result<usize> {
        let end = start.checked_add(len).ok_or(E_POINTER)?;
        if start % 8 != 0
            || len == 0
            || end > self.size
            || self.ranges.iter().any(|r| start < r.end && r.start < end)
        {
            return Err(E_POINTER);
        }
        self.ranges.push(start..end);
        Ok(start)
    }
}

fn writable(base: usize, size: usize) -> bool {
    unsafe {
        !heap::borrowed(base as *mut c_void)
            && heap::size_in(heap::process_heap(), 0, base as *const c_void) == Some(size)
            && crate::kernel32::memory::guest_io_accessible(base, size, true)
    }
}

// _ParseFileT<char> (3b2c4), _ParseSectionT (3d238), and the key/value
// parser (3b474) edit the disk buffer *before* EnumINIFilesCB copies it.
// CRLF advances by two but only the first delimiter becomes a NUL. Keep
// the shared reader's exact offsets; reject syntax that needs trimming.
fn parsed_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.is_empty() || bytes.len() + 2 > DATA {
        return None;
    }
    let mut data = bytes.to_vec();
    let mut pos = 0;
    let mut section = false;
    while pos < bytes.len() {
        let end = bytes[pos..]
            .iter()
            .position(|b| matches!(b, b'\r' | b'\n'))
            .map_or(bytes.len(), |n| pos + n);
        let line = &bytes[pos..end];
        if line.is_empty()
            || !line.iter().all(|&b| (0x20..=0x7e).contains(&b))
            || line.first() == Some(&b' ')
            || line.last() == Some(&b' ')
        {
            return None;
        }
        match line[0] {
            b'[' => {
                let name = line.strip_prefix(b"[")?.strip_suffix(b"]")?;
                if name.is_empty()
                    || name.contains(&b']')
                    || name.starts_with(b" ")
                    || name.ends_with(b" ")
                {
                    return None;
                }
                section = true;
                data[end - 1] = 0;
            }
            b';' => {}
            _ if section => {
                let eq = line.iter().position(|&b| b == b'=')?;
                if eq == 0 || line[eq - 1] == b' ' || line.get(eq + 1).is_none_or(|&b| b == b' ') {
                    return None;
                }
                data[pos + eq] = 0;
            }
            _ => return None,
        }
        if end == bytes.len() {
            break;
        }
        data[end] = 0;
        pos = end
            + if bytes[end..].starts_with(b"\r\n") {
                2
            } else {
                1
            };
    }
    data.extend([0, 0]);
    section.then_some(data)
}

unsafe fn save(entries: &[Arc<disk::Entry>]) -> Result<()> {
    let (selected, payloads): (Vec<_>, Vec<_>) = entries
        .iter()
        .filter_map(|entry| Some((Arc::clone(entry), parsed_bytes(&entry.bytes)?)))
        .unzip();
    if selected.is_empty() {
        return Ok(());
    }
    let apartment = current_apartment_id().ok_or(E_FAIL)?;
    if activation::resolve(activation::Source::Unspecified, CLASS)? != CLASS {
        return Err(E_FAIL);
    }
    let registration = ole32::find_registered_class_object(&CLASS.to_bytes(), 1).ok_or(E_FAIL)?;
    let registered = MethodWatch::capture(registration.as_ptr(), [0, 2])?;
    let session = Session {
        apartment,
        registration,
    };
    session.live()?;
    let manager = activate(&session)?;
    let args = stage(32)?;
    let key = args.as_ptr().cast::<Guid>();
    key.write_unaligned(PROFILE);
    let status = key.add(1).cast::<u32>();
    let out = status.add(2).cast::<*mut c_void>();
    manager.call(3, &[key as u64, 1, 0xa, 0, status as u64, out as u64])?;
    let cache = Object::adopt(&session, out.read_unaligned(), [2, 5, 6])?;
    let count = entries.len();
    let size = HEADER + count * 0x9f8;
    let main = cache.child(5, size, [2, 3, 5, 7])?;
    let base = main.base()?;
    let span = OutputSpan::capture(base, size, writable).ok_or(E_POINTER)?;
    let mut layout = Layout {
        size,
        ranges: Vec::new(),
    };
    if main.base()? != base
        || layout.claim(main.alloc(HEADER)?, HEADER)? != 0
        || main.base()? != base
    {
        return Err(E_POINTER);
    }
    let items = layout.claim(main.alloc(ITEM * count)?, ITEM * count)?;
    let sub = main.child(7, DATA * count, [2, 3, 5])?;
    let mut writes = Vec::new();
    let mut header = Vec::new();
    for value in [1, selected.len() as u32, items as u32, count as u32] {
        header.extend(value.to_le_bytes());
    }
    writes.push((0, header));
    for (i, (entry, data)) in selected.iter().zip(payloads).enumerate() {
        let path: Vec<u8> = entry
            .path
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let path_off = layout.claim(main.alloc(path.len())?, path.len())?;
        if main.base()? != base || sub.base()? != base {
            return Err(E_POINTER);
        }
        let data_off = layout.claim(sub.alloc(data.len())?, data.len())?;
        let mut item = Vec::with_capacity(28);
        item.extend((path_off as u32).to_le_bytes());
        item.extend(entry.modified.to_le_bytes());
        item.extend((entry.bytes.len() as u32).to_le_bytes());
        item.extend(0u32.to_le_bytes()); // ANSI
        item.extend((data.len() as u32).to_le_bytes());
        item.extend((data_off as u32).to_le_bytes());
        writes.push((items + ITEM * i, item));
        writes.push((path_off, path));
        writes.push((data_off, data));
    }
    if !disk::valid(&selected) {
        return Err(E_FAIL);
    }
    session.live()?;
    let backing = base..base + size;
    if registered.overlaps(backing.clone())
        || manager.watch.overlaps(backing.clone())
        || cache.watch.overlaps(backing.clone())
        || main.watch.overlaps(backing.clone())
        || sub.watch.overlaps(backing)
    {
        return Err(E_POINTER);
    }
    registered.target(2)?;
    manager.watch.target(2)?;
    main.watch.target(2)?;
    sub.watch.target(2)?;
    cache.watch.target(6)?;
    if !span.publish(None, || {
        for (off, bytes) in &writes {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), (base + off) as *mut u8, bytes.len());
        }
    }) {
        return Err(E_FAIL);
    }
    cache.call(6, &[main.ptr as u64])
}

pub unsafe extern "win64" fn CPrivateProfileCache_Save() {
    static SAVING: AtomicBool = AtomicBool::new(false);
    struct SaveGuard;
    impl Drop for SaveGuard {
        fn drop(&mut self) {
            SAVING.store(false, Ordering::Release);
        }
    }
    if !explorer_server_mode() || SAVING.swap(true, Ordering::AcqRel) {
        return;
    }
    let _guard = SaveGuard;
    let entries = disk::snapshots();
    if !entries.is_empty() {
        if let Err(hr) = save(&entries) {
            log::warn!("CPrivateProfileCache_Save skipped or failed: {hr:#x}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_reader_sees_in_place_section_key_and_value_terminators() {
        let bytes = b"[.ShellClassInfo]\r\nInfoTip=Local folder\r\nIconFile=a=b.ico";
        assert_eq!(
            parsed_bytes(bytes).unwrap(),
            b"[.ShellClassInfo\0\0\nInfoTip\0Local folder\0\nIconFile\0a=b.ico\0\0"
        );
        assert!(parsed_bytes(b"[.ShellClassInfo]\nInfoTip = spaced\n").is_none());
        assert!(parsed_bytes(b"[.ShellClassInfo]\nInfoTip=broken\0x\n").is_none());
    }

    #[test]
    fn common_base_rejects_subheap_aliases_and_bad_offsets() {
        let mut layout = Layout {
            size: 0xa18,
            ranges: Vec::new(),
        };
        assert_eq!(layout.claim(0, HEADER), Ok(0));
        assert_eq!(layout.claim(32, ITEM), Ok(32));
        assert_eq!(layout.claim(64, 4), Ok(64));
        assert_eq!(layout.claim(56, 8), Err(E_POINTER));
        assert_eq!(layout.claim(24, 64), Err(E_POINTER));
        assert_eq!(layout.claim(u32::MAX as usize, 20), Err(E_POINTER));
        assert_eq!(layout.claim(usize::MAX - 7, 8), Err(E_POINTER));
        assert_eq!(layout.claim(0xa10, 9), Err(E_POINTER));
        assert_eq!(layout.claim(0xa10, 8), Ok(0xa10));
    }
}
