//! Read-only asynchronous compound storage on a file fill wrapper.
//! The Win64 layouts follow Wine 12.0-rc2 include/objidl.idl, ocidl.idl,
//! objbase.h and winerror.h. The obsolete export is specified in Microsoft
//! Learn's StgOpenAsyncDocfileOnIFillLockBytes and IProgressNotify::OnProgress.
//! Copyright 1999 Paul Quinn and Francis Beaudet, 2002 Ove Kaaven,
//! 2003 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{com_call_qi, IID_IConnectionPointContainer, IID_ISequentialStream, IID_IStream};
use crate::misc::{coml2::IID_IStorage, ole32::ole_storage::ole_stream};

mod advice;
mod copy;

type Root = *mut ComObj<View>;
const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const STG_E_INVALIDPARAMETER: HRESULT = 0x8003_0057u32 as i32;
const STG_E_INVALIDHEADER: HRESULT = 0x8003_00fbu32 as i32;
const STG_E_INVALIDFLAG: HRESULT = 0x8003_00ffu32 as i32;
const STG_E_TERMINATED: HRESULT = 0x8003_0202u32 as i32;

struct Source {
    progress: Arc<Signal>,
    reader: ComPtr,
    inherit: bool,
}

impl Source {
    fn snapshot(&self) -> Hr<Progress> {
        let progress = self
            .progress
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0;
        if progress.state == State::Cancelled {
            return Err(STG_E_TERMINATED);
        }
        Ok(progress)
    }

    fn wait(&self, prior: Progress) {
        let lock = self
            .progress
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Recheck after calling the sinks. A sink can itself append data
        // or terminate the download before returning STG_S_BLOCK.
        drop(
            self.progress
                .changed
                .wait_while(lock, |item| item.0 == prior)
                .unwrap_or_else(|e| e.into_inner()),
        );
    }

    unsafe fn load(&self, state: Progress) -> Hr<Option<ComPtr>> {
        let finished = state.state == State::Complete || state.expected == Some(state.available);
        if state.available > ole_stream::MAX_CFB as u64 {
            log::warn!("StgOpenAsyncDocfileOnIFillLockBytes cannot load compound files requiring external DIFAT sectors");
            return Err(STG_E_INVALIDHEADER);
        }
        // The local parser needs a complete compound-file image. An
        // unannounced length may already contain a complete existing file.
        if !finished
            && (state.expected.is_some() || state.available < 512 || state.available % 512 != 0)
        {
            return Ok(None);
        }
        if state.available < 512 {
            return Err(STG_E_INVALIDHEADER);
        }
        let mut bytes = vec![0u8; state.available as usize];
        let mut done = 0u32;
        call(
            self.reader.as_ptr(),
            3,
            &[
                0,
                bytes.as_mut_ptr() as u64,
                bytes.len() as u64,
                std::ptr::addr_of_mut!(done) as u64,
            ],
        )?;
        if done as usize != bytes.len() {
            return Err(STG_E_INVALIDHEADER);
        }
        match ole_stream::deserialize(&bytes) {
            Ok(storage) => Ok(Some(storage)),
            Err(CONVERT10_E_STG_FMT | STG_E_INVALIDHEADER) if !finished => Ok(None),
            Err(CONVERT10_E_STG_FMT) => Err(STG_E_INVALIDHEADER),
            Err(hr) => Err(hr),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Storage,
    Stream,
}

// Read-only MAPI attachment snapshots also need read-only descendants.
// They retain their source but expose no progress connection points.
#[derive(Clone)]
enum Origin {
    Asynchronous(Arc<Source>),
    Attachment { _owner: Arc<ComPtr> },
}

#[repr(C)]
struct View {
    container: *const usize,
    point: *const usize,
    origin: Origin,
    advice: Arc<advice::Advice>,
    kind: Kind,
    mode: u32,
    delegate: OnceLock<ComPtr>,
}

impl View {
    fn create(
        origin: Origin,
        advice: Arc<advice::Advice>,
        kind: Kind,
        mode: u32,
        actual: Option<ComPtr>,
    ) -> Object {
        let table = if kind == Kind::Storage {
            storage_table()
        } else {
            stream_table()
        };
        let delegate = OnceLock::new();
        if let Some(actual) = actual {
            let _ = delegate.set(actual);
        }
        ComObj::new(
            table,
            View {
                container: advice::container_table(),
                point: advice::point_table(),
                origin,
                advice,
                kind,
                mode,
                delegate,
            },
        )
        .cast()
    }

    unsafe fn target(&self) -> Hr<Object> {
        let Origin::Asynchronous(source) = &self.origin else {
            return self.delegate.get().map(ComPtr::as_ptr).ok_or(E_UNEXPECTED);
        };
        loop {
            let snapshot = source.snapshot()?;
            if let Some(owned) = self.delegate.get() {
                return Ok(owned.as_ptr());
            }
            if let Some(owned) = source.load(snapshot)? {
                // Concurrent readers can finish decoding together. Only one
                // tree becomes visible; other private copies are released.
                let _ = self.delegate.set(owned);
                continue;
            }
            if !self.advice.retry(snapshot)? {
                source.wait(snapshot);
            }
        }
    }

    unsafe fn child(&self, kind: Kind, mode: u32, result: ComPtr, out: Output) -> Hr<HRESULT> {
        if !valid(out, true) {
            return Err(E_POINTER);
        }
        let sinks = if matches!(&self.origin, Origin::Asynchronous(source) if source.inherit) {
            self.advice.clone()
        } else {
            Arc::default()
        };
        out.write_unaligned(Self::create(
            self.origin.clone(),
            sinks,
            kind,
            mode,
            Some(result),
        ));
        Ok(S_OK)
    }
}

// Pin the public interface before a progress or destination callback can
// unadvise, release its application reference or enter this object again.
unsafe fn with_target(this: Root, run: impl FnOnce(&View, Object) -> Hr<HRESULT>) -> HRESULT {
    com_add_ref(this);
    let view = ComObj::inner(this);
    let result = view.target().and_then(|target| run(view, target));
    com_release(this);
    result.unwrap_or_else(|hr| hr)
}

unsafe fn call(object: Object, slot: usize, args: &[u64]) -> Hr<HRESULT> {
    interface::method(object, slot)?;
    let hr = com_call_slot_raw(object, slot, args).ok_or(E_POINTER)? as HRESULT;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(hr)
    }
}

unsafe fn output(object: Object, slot: usize, args: &[u64]) -> Hr<ComPtr> {
    let mut result = null_mut();
    let mut slots = [0u64; 7];
    slots[..args.len()].copy_from_slice(args);
    slots[args.len()] = std::ptr::addr_of_mut!(result) as u64;
    call(object, slot, &slots)?;
    interface::method(result, 2)?;
    ComPtr::from_raw(result).ok_or(E_UNEXPECTED)
}

unsafe extern "win64" fn view_qi(this: Root, iid: *const Guid, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if !valid(iid, false) {
        return E_POINTER;
    }
    let id = iid.read_unaligned();
    let kind = ComObj::inner(this).kind;
    let result = if id == IID_IUnknown
        || (kind == Kind::Storage && id == IID_IStorage)
        || (kind == Kind::Stream && matches!(id, IID_IStream | IID_ISequentialStream))
    {
        this.cast()
    } else if id == IID_IConnectionPointContainer
        && matches!(ComObj::inner(this).origin, Origin::Asynchronous(_))
    {
        std::ptr::addr_of_mut!((*this).inner.container).cast()
    } else {
        return E_NOINTERFACE;
    };
    com_add_ref(this);
    out.write_unaligned(result);
    S_OK
}

fn read_mode(mode: u32) -> Hr<()> {
    if mode & 3 != 0 {
        log::warn!("Read-only IStorage view does not allow write access");
        return Err(STG_E_ACCESSDENIED);
    }
    if !matches!(mode, 0 | 0x10 | 0x20 | 0x30 | 0x40) {
        log::warn!("Read-only IStorage view does not support storage mode {mode:#x}");
        return Err(STG_E_INVALIDFLAG);
    }
    Ok(())
}

unsafe fn open_reader(
    progress: Arc<Signal>,
    reader: ComPtr,
    mode: u32,
    inherit: bool,
) -> Hr<Object> {
    let source = Arc::new(Source {
        progress,
        reader,
        inherit,
    });
    let actual = source.load(source.snapshot()?)?;
    Ok(View::create(
        Origin::Asynchronous(source),
        Arc::default(),
        Kind::Storage,
        mode,
        actual,
    ))
}

pub(super) fn attachment(owner: ComPtr, actual: ComPtr) -> Object {
    View::create(
        Origin::Attachment {
            _owner: Arc::new(owner),
        },
        Arc::default(),
        Kind::Storage,
        0x10,
        Some(actual),
    )
}

pub unsafe extern "win64" fn StgOpenAsyncDocfileOnIFillLockBytes(
    writer: Object,
    mode: u32,
    async_flags: u32,
    out: Output,
) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if async_flags > 1 || writer.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = read_mode(mode) {
        return hr;
    }
    let signal = FILES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(writer as usize))
        .and_then(Weak::upgrade);
    let Some(signal) = signal else {
        return E_INVALIDARG;
    };
    if let Err(hr) = interface::method(writer, 0) {
        return hr;
    }
    let mut reader = null_mut();
    let hr = com_call_qi(writer, &IID_ILockBytes, &mut reader);
    if hr < 0 {
        return hr;
    }
    let Some(reader) = ComPtr::from_raw(reader) else {
        return E_UNEXPECTED;
    };
    match open_reader(signal, reader, mode, async_flags != 0) {
        Ok(storage) => {
            out.write_unaligned(storage);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn open_child(
    this: Root,
    kind: Kind,
    name: *const u16,
    mode: u32,
    reserved: u32,
    out: Output,
) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if reserved != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    if let Err(hr) = read_mode(mode) {
        return hr;
    }
    let Ok(raw) = read_terminated_bytes::<2>(name as usize, 32) else {
        return STG_E_INVALIDPOINTER;
    };
    let mut local = [0u16; 32];
    for (unit, pair) in local.iter_mut().zip(raw.chunks_exact(2)) {
        *unit = u16::from_le_bytes([pair[0], pair[1]]);
    }
    with_target(this, |view, target| {
        let name = local.as_ptr() as u64;
        let result = if kind == Kind::Stream {
            output(target, 4, &[name, 0, mode as u64, 0])?
        } else {
            output(target, 6, &[name, 0, mode as u64, 0, 0])?
        };
        view.child(kind, mode, result, out)
    })
}

unsafe extern "win64" fn open_stream(
    this: Root,
    name: *const u16,
    reserved1: Object,
    mode: u32,
    reserved2: u32,
    out: Output,
) -> HRESULT {
    open_child(
        this,
        Kind::Stream,
        name,
        mode,
        reserved2 | u32::from(!reserved1.is_null()),
        out,
    )
}

unsafe extern "win64" fn open_storage(
    this: Root,
    name: *const u16,
    priority: Object,
    mode: u32,
    exclude: *const *const u16,
    reserved: u32,
    out: Output,
) -> HRESULT {
    if !priority.is_null() || !exclude.is_null() {
        if let Err(hr) = clear(out) {
            return hr;
        }
        return STG_E_INVALIDPARAMETER;
    }
    open_child(this, Kind::Storage, name, mode, reserved, out)
}

unsafe extern "win64" fn enumerate(
    this: Root,
    first: u32,
    second: Object,
    third: u32,
    out: Output,
) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if first != 0 || !second.is_null() || third != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    with_target(this, |_, target| {
        let result = output(target, 11, &[0, 0, 0])?;
        if !valid(out, true) {
            return Err(E_POINTER);
        }
        out.write_unaligned(result.into_raw());
        Ok(S_OK)
    })
}

unsafe extern "win64" fn view_stat(this: Root, out: *mut STATSTG, flags: u32) -> HRESULT {
    if !valid(out, true) {
        return STG_E_INVALIDPOINTER;
    }
    if flags > STATFLAG_NONAME {
        return STG_E_INVALIDFLAG;
    }
    with_target(this, |view, target| {
        let slot = if view.kind == Kind::Storage { 17 } else { 12 };
        let mut info = STATSTG::default();
        call(
            target,
            slot,
            &[std::ptr::addr_of_mut!(info) as u64, flags as u64],
        )?;
        if !valid(out, true) {
            if !info.pwcs_name.is_null() {
                crate::misc::ole32::CoTaskMemFree(info.pwcs_name.cast());
            }
            return Err(STG_E_INVALIDPOINTER);
        }
        info.grf_mode = view.mode;
        out.write_unaligned(info);
        Ok(S_OK)
    })
}

unsafe extern "win64" fn clone_stream(this: Root, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    with_target(this, |view, target| {
        view.child(Kind::Stream, view.mode, output(target, 13, &[])?, out)
    })
}

unsafe extern "win64" fn read_stream(
    this: Root,
    data: *mut u8,
    size: u32,
    done: *mut u32,
) -> HRESULT {
    if let Err(hr) = count(done, 0) {
        return hr;
    }
    if size != 0 && (data.is_null() || inaccessible(data as usize, size as usize, true).is_some()) {
        return STG_E_INVALIDPOINTER;
    }
    with_target(this, |_, target| {
        call(target, 3, &[data as u64, size as u64, done as u64])
    })
}

unsafe extern "win64" fn seek_stream(
    this: Root,
    distance: i64,
    origin: u32,
    pos: *mut u64,
) -> HRESULT {
    if !pos.is_null() && !valid(pos, true) {
        return STG_E_INVALIDPOINTER;
    }
    with_target(this, |_, target| {
        call(target, 5, &[distance as u64, origin as u64, pos as u64])
    })
}

unsafe extern "win64" fn write_stream(
    _this: Root,
    _data: *const u8,
    _size: u32,
    done: *mut u32,
) -> HRESULT {
    count(done, 0).map_or_else(|hr| hr, |()| STG_E_ACCESSDENIED)
}
unsafe extern "win64" fn resize_stream(_this: Root, _size: u64) -> HRESULT {
    STG_E_ACCESSDENIED
}
unsafe extern "win64" fn region_stream(_this: Root, _pos: u64, _size: u64, _mode: u32) -> HRESULT {
    STG_E_INVALIDFUNCTION
}
unsafe extern "win64" fn create(
    _this: Root,
    _name: *const u16,
    _mode: u32,
    _reserved1: u32,
    _reserved2: u32,
    out: Output,
) -> HRESULT {
    clear(out).map_or_else(|hr| hr, |()| STG_E_ACCESSDENIED)
}
unsafe extern "win64" fn move_to(
    _this: Root,
    _name: *const u16,
    _dest: Object,
    _new: *const u16,
    _flags: u32,
) -> HRESULT {
    STG_E_ACCESSDENIED
}
unsafe extern "win64" fn commit(_this: Root, _flags: u32) -> HRESULT {
    STG_E_ACCESSDENIED
}
unsafe extern "win64" fn revert(_this: Root) -> HRESULT {
    STG_E_INVALIDFUNCTION
}
unsafe extern "win64" fn destroy(_this: Root, _name: *const u16) -> HRESULT {
    STG_E_ACCESSDENIED
}
unsafe extern "win64" fn rename(_this: Root, _name: *const u16, _new: *const u16) -> HRESULT {
    STG_E_ACCESSDENIED
}
unsafe extern "win64" fn times(
    _this: Root,
    _name: *const u16,
    _create: *const u64,
    _access: *const u64,
    _modify: *const u64,
) -> HRESULT {
    STG_E_ACCESSDENIED
}
unsafe extern "win64" fn class(_this: Root, _id: *const Guid) -> HRESULT {
    STG_E_ACCESSDENIED
}
unsafe extern "win64" fn bits(_this: Root, _value: u32, _mask: u32) -> HRESULT {
    STG_E_ACCESSDENIED
}

fn storage_table() -> *const usize {
    static TABLE: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            view_qi as *const () as usize,
            com_add_ref::<View> as *const () as usize,
            com_release::<View> as *const () as usize,
            create as *const () as usize,
            open_stream as *const () as usize,
            create as *const () as usize,
            open_storage as *const () as usize,
            copy::storage as *const () as usize,
            move_to as *const () as usize,
            commit as *const () as usize,
            revert as *const () as usize,
            enumerate as *const () as usize,
            destroy as *const () as usize,
            rename as *const () as usize,
            times as *const () as usize,
            class as *const () as usize,
            bits as *const () as usize,
            view_stat as *const () as usize,
        ]
    })
}

fn stream_table() -> *const usize {
    static TABLE: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            view_qi as *const () as usize,
            com_add_ref::<View> as *const () as usize,
            com_release::<View> as *const () as usize,
            read_stream as *const () as usize,
            write_stream as *const () as usize,
            seek_stream as *const () as usize,
            resize_stream as *const () as usize,
            copy::stream as *const () as usize,
            commit as *const () as usize,
            revert as *const () as usize,
            region_stream as *const () as usize,
            region_stream as *const () as usize,
            view_stat as *const () as usize,
            clone_stream as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests;
