// Adapted from Wine 12.0-rc2 dlls/urlmon/umstream.c (Copyright 1999
// Juergen Schmied and 2003 Mike McCormack), binding.c (Copyright 2005-2007
// Jacek Caban) and umon.c (Copyright 1999 Ulrich Czekalla, 2002 Huw D M
// Davies and 2005 Jacek Caban). Local files use the shared guest IStream.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::binding::invoke;
use super::*;
use crate::com::{IID_ISequentialStream, IID_IStream};
use crate::misc::coml2::STATSTG;
use std::ptr::{addr_of_mut, null_mut, write_unaligned};

const IID_IBinding: Guid = guid("79eac9c0-baf9-11ce-8c82-00aa004ba90b");
const CLSID_FileProtocol: Guid = guid("79eac9e7-baf9-11ce-8c82-00aa004ba90b");
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const STGM_SHARE_DENY_NONE: u32 = 0x40;
const BINDSTATUS_SENDINGREQUEST: u32 = 11;
const BINDSTATUS_MIMETYPEAVAILABLE: u32 = 13;
const BINDSTATUS_CACHEFILENAMEAVAILABLE: u32 = 14;
const BSCF_FIRST_LAST_FULL: u32 = 1 | 4 | 8;
const TYMED_ISTREAM: u32 = 4;

// URLMON's protocol stream reports S_OK if *any* bytes were returned,
// including a short final read. A shell file stream reports S_FALSE for
// that read. Keep the file and its cursor under the existing Shell owner.
struct FileStream {
    file: OwnedComPtr,
}
type Stream = ComObj<FileStream>;

unsafe extern "win64" fn stream_qi(
    this: *mut Stream,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IStream, IID_ISequentialStream])
}

unsafe fn forward(this: *mut Stream, slot: usize, args: &[u64]) -> HRESULT {
    invoke(Stream::inner(this).file.0, slot, args)
}

unsafe extern "win64" fn read(
    this: *mut Stream,
    buf: *mut u8,
    size: u32,
    out: *mut u32,
) -> HRESULT {
    if size == 0 || buf.is_null() {
        if !out.is_null() {
            write_unaligned(out, 0);
        }
        return if size == 0 { S_FALSE } else { E_POINTER };
    }
    let mut got = 0u32;
    let hr = forward(
        this,
        3,
        &[buf as u64, size as u64, addr_of_mut!(got) as u64],
    );
    if !out.is_null() {
        write_unaligned(out, got);
    }
    if hr < 0 {
        hr
    } else if got > 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn write(
    _this: *mut Stream,
    _buf: *const u8,
    _size: u32,
    _out: *mut u32,
) -> HRESULT {
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn seek(
    this: *mut Stream,
    offset: i64,
    origin: u32,
    out: *mut u64,
) -> HRESULT {
    if origin > 2 {
        return E_FAIL;
    }
    let hr = forward(this, 5, &[offset as u64, origin as u64, out as u64]);
    if hr < 0 {
        E_FAIL
    } else {
        hr
    }
}

unsafe extern "win64" fn set_size(_this: *mut Stream, _size: u64) -> HRESULT {
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn copy(
    this: *mut Stream,
    target: *mut c_void,
    bytes: u64,
    read: *mut u64,
    written: *mut u64,
) -> HRESULT {
    forward(
        this,
        7,
        &[target as u64, bytes, read as u64, written as u64],
    )
}

unsafe extern "win64" fn commit(this: *mut Stream, flags: u32) -> HRESULT {
    forward(this, 8, &[flags as u64])
}

unsafe extern "win64" fn revert(this: *mut Stream) -> HRESULT {
    forward(this, 9, &[])
}

unsafe extern "win64" fn region<const SLOT: usize>(
    this: *mut Stream,
    offset: u64,
    size: u64,
    kind: u32,
) -> HRESULT {
    forward(this, SLOT, &[offset, size, kind as u64])
}

unsafe extern "win64" fn stat(this: *mut Stream, out: *mut STATSTG, flags: u32) -> HRESULT {
    if out.is_null() {
        return E_FAIL;
    }
    let mut info = STATSTG::default();
    let hr = forward(this, 12, &[addr_of_mut!(info) as u64, flags as u64]);
    if hr < 0 {
        return hr;
    }
    info.ty = 2; // STGTY_STREAM
    info.clsid = Guid::ZERO;
    info.grf_mode = if info.cb_size != 0 { 0x8000_0000 } else { 0 };
    write_unaligned(out, info);
    S_OK
}

unsafe extern "win64" fn clone_stream(this: *mut Stream, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut stream = null_mut::<c_void>();
    let hr = forward(this, 13, &[addr_of_mut!(stream) as u64]);
    if hr < 0 {
        return hr;
    }
    if stream.is_null() {
        return E_FAIL;
    }
    write_unaligned(out, wrap(OwnedComPtr(stream)).into_raw());
    S_OK
}

fn wrap(stream: OwnedComPtr) -> OwnedComPtr {
    static VTABLE: OnceLock<[usize; 14]> = OnceLock::new();
    let vt = register_vtable_once(&VTABLE, || {
        [
            stream_qi as *const () as usize,
            com_add_ref::<FileStream> as *const () as usize,
            com_release::<FileStream> as *const () as usize,
            read as *const () as usize,
            write as *const () as usize,
            seek as *const () as usize,
            set_size as *const () as usize,
            copy as *const () as usize,
            commit as *const () as usize,
            revert as *const () as usize,
            region::<10> as *const () as usize,
            region::<11> as *const () as usize,
            stat as *const () as usize,
            clone_stream as *const () as usize,
        ]
    });
    OwnedComPtr(Stream::new(vt, FileStream { file: stream }).cast())
}

enum Phase {
    Active,
    Aborted,
    Stopped(HRESULT),
}

type Binding = ComObj<Mutex<Phase>>;

unsafe extern "win64" fn binding_qi(
    this: *mut Binding,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IBinding])
}

unsafe extern "win64" fn abort(this: *mut Binding) -> HRESULT {
    let mut phase = Binding::inner(this).lock().unwrap();
    if !matches!(*phase, Phase::Active) {
        return E_FAIL;
    }
    *phase = Phase::Aborted;
    S_OK
}

// The local file protocol completes inline, without an asynchronous
// scheduler to suspend, resume or reprioritize.
unsafe extern "win64" fn suspend_or_resume(_this: *mut Binding) -> HRESULT {
    log::warn!("Synchronous URLMON IBinding does not support suspension");
    E_NOTIMPL
}
unsafe extern "win64" fn set_priority(_this: *mut Binding, _value: i32) -> HRESULT {
    log::warn!("Synchronous URLMON IBinding does not support priority changes");
    E_NOTIMPL
}
unsafe extern "win64" fn get_priority(_this: *mut Binding, _out: *mut i32) -> HRESULT {
    log::warn!("Synchronous URLMON IBinding does not support priority queries");
    E_NOTIMPL
}

unsafe extern "win64" fn result(
    this: *mut Binding,
    protocol: *mut Guid,
    code: *mut u32,
    message: *mut LPWSTR,
    reserved: *mut u32,
) -> HRESULT {
    if protocol.is_null() || code.is_null() || message.is_null() || !reserved.is_null() {
        return E_INVALIDARG;
    }
    let status = match *Binding::inner(this).lock().unwrap() {
        Phase::Stopped(hr) => hr,
        _ => S_OK,
    };
    write_unaligned(
        protocol,
        if status == S_OK {
            Guid::ZERO
        } else {
            CLSID_FileProtocol
        },
    );
    write_unaligned(code, status as u32);
    write_null_out(message);
    S_OK
}

fn binding() -> OwnedComPtr {
    static VTABLE: OnceLock<[usize; 9]> = OnceLock::new();
    let vt = register_vtable_once(&VTABLE, || {
        [
            binding_qi as *const () as usize,
            com_add_ref::<Mutex<Phase>> as *const () as usize,
            com_release::<Mutex<Phase>> as *const () as usize,
            abort as *const () as usize,
            suspend_or_resume as *const () as usize,
            suspend_or_resume as *const () as usize,
            set_priority as *const () as usize,
            get_priority as *const () as usize,
            result as *const () as usize,
        ]
    });
    OwnedComPtr(Binding::new(vt, Mutex::new(Phase::Active)).cast())
}

struct Notifications {
    callback: OwnedComPtr,
    binding: OwnedComPtr,
}

impl Notifications {
    unsafe fn start(callback: *mut c_void) -> Result<Self, HRESULT> {
        let this = Self {
            callback: OwnedComPtr::retain(callback),
            binding: binding(),
        };
        // Win64 BINDINFO, cbSize and dwBindVerb at byte offsets 0 and 44.
        let mut info = [0u64; 16];
        info[0] = std::mem::size_of_val(&info) as u64;
        let mut flags = 0u32;
        let hr = invoke(
            callback,
            8,
            &[addr_of_mut!(flags) as u64, info.as_mut_ptr() as u64],
        );
        let verb = info[5] >> 32;
        // A callback can change cbSize. Never let it extend the storage
        // released by ReleaseBindInfo beyond our actual stack allocation.
        info[0] = std::mem::size_of_val(&info) as u64;
        ReleaseBindInfo(info.as_mut_ptr().cast());
        if hr < 0 {
            return Err(hr);
        }
        if verb != 0 {
            log::warn!("URLMON local stream requires a read-only GET bind verb");
            return Err(E_NOTIMPL);
        }
        let hr = invoke(callback, 3, &[0xff, this.binding.0 as u64]);
        if hr < 0 {
            let error = if hr == E_ABORT || hr == E_NOTIMPL {
                hr
            } else {
                INET_E_DOWNLOAD_FAILURE
            };
            this.stop(error);
            return Err(error);
        }
        Ok(this)
    }

    unsafe fn check(&self, hr: HRESULT) -> Result<(), HRESULT> {
        if matches!(
            *Binding::inner(self.binding.0.cast()).lock().unwrap(),
            Phase::Aborted
        ) {
            Err(E_ABORT)
        } else if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }

    unsafe fn progress(&self, size: u32, status: u32, text: &str) -> Result<(), HRESULT> {
        let wide = strings::to_wide_z(text);
        let hr = invoke(
            self.callback.0,
            6,
            &[
                size as u64,
                size as u64,
                status as u64,
                wide.as_ptr() as u64,
            ],
        );
        self.check(hr)
    }

    unsafe fn deliver(&self, stream: &OwnedComPtr, size: u32, mime: &str) -> Result<(), HRESULT> {
        let format =
            crate::user32::misc::RegisterClipboardFormatW(strings::to_wide_z(mime).as_ptr());
        // Win64 FORMATETC and STGMEDIUM are borrowed for the callback.
        // A receiver retaining the stream must call AddRef before returning.
        let mut descriptor = [0u64; 4];
        descriptor[0] = format as u16 as u64;
        descriptor[2] = (u32::MAX as u64) << 32 | 1; // lindex=-1, DVASPECT_CONTENT
        descriptor[3] = TYMED_ISTREAM as u64;
        let mut medium = [TYMED_ISTREAM as u64, stream.0 as u64, stream.0 as u64];
        let hr = invoke(
            self.callback.0,
            9,
            &[
                BSCF_FIRST_LAST_FULL as u64,
                size as u64,
                descriptor.as_mut_ptr() as u64,
                medium.as_mut_ptr() as u64,
            ],
        );
        self.check(hr)
    }

    unsafe fn stop(&self, hr: HRESULT) {
        *Binding::inner(self.binding.0.cast()).lock().unwrap() = Phase::Stopped(hr);
        invoke(self.callback.0, 7, &[hr as u32 as u64, 0]);
    }
}

unsafe fn open_local(
    url: &str,
    path: &str,
    events: Option<&Notifications>,
    deliver: bool,
) -> Result<OwnedComPtr, HRESULT> {
    if let Some(callback) = events {
        callback.check(S_OK)?;
        callback.progress(0, BINDSTATUS_SENDINGREQUEST, url)?;
    }
    let mut raw = null_mut();
    let hr = crate::misc::shcore::SHCreateStreamOnFileW(
        strings::to_wide_z(path).as_ptr(),
        STGM_SHARE_DENY_NONE,
        &mut raw,
    );
    if hr < 0 {
        return Err(match hr as u32 {
            0x8007_0002 | 0x8007_0003 => INET_E_RESOURCE_NOT_FOUND,
            _ => hr,
        });
    }
    if raw.is_null() {
        return Err(E_FAIL);
    }
    let stream = wrap(OwnedComPtr(raw));
    if let Some(callback) = events {
        let mut info = STATSTG::default();
        let hr = invoke(stream.0, 12, &[addr_of_mut!(info) as u64, 1]);
        if hr < 0 {
            return Err(hr);
        }
        let size = info.cb_size.min(u32::MAX as u64) as u32;
        let mime = sniff_mime_from_url(url).unwrap_or_else(|| "application/octet-stream".into());
        callback.progress(0, BINDSTATUS_MIMETYPEAVAILABLE, &mime)?;
        callback.progress(size, BINDSTATUS_BEGINDOWNLOADDATA, url)?;
        callback.progress(size, BINDSTATUS_CACHEFILENAMEAVAILABLE, path)?;
        callback.progress(size, BINDSTATUS_ENDDOWNLOADDATA, url)?;
        if deliver {
            callback.deliver(&stream, size, &mime)?;
        }
    }
    Ok(stream)
}

unsafe fn open(url: &str, callback: *mut c_void, deliver: bool) -> Result<OwnedComPtr, HRESULT> {
    let parsed = ParsedUri::parse(url, URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME)
        .map_err(|_| INET_E_INVALID_URL)?;
    let path = local_file_path(&parsed)?;
    let events = if callback.is_null() {
        None
    } else {
        Some(Notifications::start(callback)?)
    };
    let result = open_local(url, &path, events.as_ref(), deliver);
    if let Some(callback) = events {
        callback.stop(result.as_ref().err().copied().unwrap_or(S_OK));
    }
    result
}

pub(super) unsafe extern "win64" fn bind_to_storage(
    this: *mut UrlMonikerObj,
    context: *mut c_void,
    _left: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if context.is_null() {
        return E_INVALIDARG;
    }
    if read_guid(iid) != Some(IID_IStream) {
        log::warn!("URL moniker BindToStorage only provides a read-only IStream");
        return E_NOTIMPL;
    }
    let uri = (*this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .uri
        .clone();
    let Some(uri) = uri else {
        return MK_E_SYNTAX;
    };
    let Some(url) = iuri_get_canonical_string(uri.0) else {
        return INET_E_INVALID_URL;
    };
    let callback = callback::registered(context);
    let ptr = callback.as_ref().map_or(null_mut(), |cb| cb.0);
    match open(&url, ptr, true) {
        Ok(stream) => {
            write_unaligned(out, stream.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn URLOpenBlockingStreamW(
    _caller: *mut c_void,
    url: LPCWSTR,
    out: *mut *mut c_void,
    _reserved: u32,
    callback: *mut c_void,
) -> HRESULT {
    if url.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    match open(&strings::from_wide(url), callback, false) {
        Ok(stream) => {
            write_unaligned(out, stream.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn URLOpenBlockingStreamA(
    caller: *mut c_void,
    url: LPCSTR,
    out: *mut *mut c_void,
    reserved: u32,
    callback: *mut c_void,
) -> HRESULT {
    if url.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let wide = strings::to_wide_z(&strings::from_ansi(url));
    URLOpenBlockingStreamW(caller, wide.as_ptr(), out, reserved, callback)
}

pub unsafe extern "win64" fn URLOpenStreamW(
    _caller: *mut c_void,
    url: LPCWSTR,
    _reserved: u32,
    callback: *mut c_void,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    // As in Wine's file protocol, all data can be ready synchronously.
    match open(&strings::from_wide(url), callback, true) {
        Ok(_) => S_OK,
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn URLOpenStreamA(
    caller: *mut c_void,
    url: LPCSTR,
    reserved: u32,
    callback: *mut c_void,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    let wide = strings::to_wide_z(&strings::from_ansi(url));
    URLOpenStreamW(caller, wide.as_ptr(), reserved, callback)
}

// Both signatures are declared in Wine 12 include/urlmon.idl. Neither
// export has a Wine implementation. Follow the documented pull contract:
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/ms775128(v=vs.85)
// A local file is already fully available. OnDataAvailable receives its
// IStream with the cursor at zero, and IStream::Read pulls only the bytes
// requested from the descriptor. No background transfer or E_PENDING.
pub unsafe extern "win64" fn URLOpenPullStreamW(
    caller: *mut c_void,
    url: LPCWSTR,
    reserved: u32,
    callback: *mut c_void,
) -> HRESULT {
    if url.is_null() || callback.is_null() || reserved != 0 {
        return E_INVALIDARG;
    }
    if !caller.is_null() {
        log::warn!("URLOpenPullStream does not support an ActiveX client site");
        return E_NOTIMPL;
    }
    match open(&strings::from_wide(url), callback, true) {
        Ok(_) => S_OK,
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn URLOpenPullStreamA(
    caller: *mut c_void,
    url: LPCSTR,
    reserved: u32,
    callback: *mut c_void,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    let wide = strings::to_wide_z(&strings::from_ansi(url));
    URLOpenPullStreamW(caller, wide.as_ptr(), reserved, callback)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::path::tests::{scoped_mount_for_test, ScopedMountGuard};
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicI32};

    pub(in crate::misc::urlmon) const URL: &str = "file:///Y:/UrlMonStream/report%20notes.txt";
    pub(in crate::misc::urlmon) const SAMPLE: &[u8] = b"local stream bytes";

    pub(in crate::misc::urlmon) struct Files {
        dir: std::path::PathBuf,
        _mount: ScopedMountGuard,
    }

    impl Files {
        pub(in crate::misc::urlmon) fn new() -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir =
                std::env::temp_dir().join(format!("urlmon-stream-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("report notes.txt"), SAMPLE).unwrap();
            let mount = scoped_mount_for_test(r"Y:\UrlMonStream", &dir);
            Self { dir, _mount: mount }
        }
    }

    impl Drop for Files {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    unsafe fn check_stream(stream: *mut c_void) {
        let mut bytes = [0x81u8; 64];
        let data = bytes.as_mut_ptr().add(1);
        let count = bytes.as_mut_ptr().add(57).cast::<u32>();
        assert_eq!(invoke(stream, 3, &[data as u64, 45, count as u64]), S_OK);
        assert_eq!(count.read_unaligned() as usize, SAMPLE.len());
        assert_eq!(&bytes[1..=SAMPLE.len()], SAMPLE);
        assert_eq!(invoke(stream, 3, &[data as u64, 45, count as u64]), S_FALSE);
        assert_eq!(count.read_unaligned(), 0);
        assert_eq!(invoke(stream, 5, &[0, 0, 0]), S_OK);
        assert_eq!(invoke(stream, 5, &[0, 4, 0]), E_FAIL);
        assert_eq!(invoke(stream, 3, &[data as u64, 5, 0]), S_OK);
        assert_eq!(
            invoke(stream, 4, &[data as u64, 5, count as u64]),
            STG_E_ACCESSDENIED
        );
        let mut info = [0xd5u8; 82];
        let ptr = info.as_mut_ptr().add(1).cast::<STATSTG>();
        assert_eq!(invoke(stream, 12, &[ptr as u64, 1]), S_OK);
        let stat = ptr.read_unaligned();
        assert_eq!((stat.ty, stat.cb_size), (2, SAMPLE.len() as u64));
        assert!(stat.pwcs_name.is_null());
        assert_eq!((info[0], info[81]), (0xd5, 0xd5));
        assert_eq!((bytes[0], bytes[62]), (0x81, 0x81));
    }

    #[test]
    fn blocking_file_stream_and_moniker_storage_have_independent_cursors() {
        let _files = Files::new();
        unsafe {
            let wide = strings::to_wide_z(URL);
            let mut raw = [0xa7u8; 10];
            let out = raw.as_mut_ptr().add(1).cast();
            assert_eq!(
                URLOpenBlockingStreamW(null_mut(), null(), out, 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(raw, [0xa7; 10]);
            assert_eq!(
                URLOpenBlockingStreamW(null_mut(), wide.as_ptr(), null_mut(), 0, null_mut()),
                E_INVALIDARG
            );
            for ansi in [false, true] {
                let hr = if ansi {
                    let url = format!("{URL}\0");
                    URLOpenBlockingStreamA(null_mut(), url.as_ptr(), out, 0, null_mut())
                } else {
                    URLOpenBlockingStreamW(null_mut(), wide.as_ptr(), out, 0, null_mut())
                };
                assert_eq!(hr, S_OK);
                let stream = OwnedComPtr(out.read_unaligned());
                check_stream(stream.0);
                assert_eq!(
                    OwnedComPtr::query(stream.0, &IID_ISequentialStream)
                        .unwrap()
                        .0,
                    stream.0
                );
            }
            assert_eq!((raw[0], raw[9]), (0xa7, 0xa7));
            let mut ptr = null_mut();
            assert_eq!(CreateURLMoniker(null_mut(), wide.as_ptr(), &mut ptr), S_OK);
            let moniker = OwnedComPtr(ptr);
            assert_eq!(create_bind_context(0, &mut ptr), S_OK);
            let context = OwnedComPtr(ptr);
            let mut args = [0, 0, &IID_IStream as *const Guid as u64, out as u64];
            assert_eq!(invoke(moniker.0, 9, &args), E_INVALIDARG);
            assert!(out.read_unaligned().is_null());
            args[0] = context.0 as u64;
            args[2] = &IID_IUnknown as *const Guid as u64;
            assert_eq!(invoke(moniker.0, 9, &args), E_NOTIMPL);
            assert!(out.read_unaligned().is_null());
            args[2] = &IID_IStream as *const Guid as u64;
            assert_eq!(invoke(moniker.0, 9, &args), S_OK);
            let stream = OwnedComPtr(out.read_unaligned());
            drop(context);
            drop(moniker);
            check_stream(stream.0);
            let missing = strings::to_wide_z("file:///Y:/UrlMonStream/missing");
            assert_eq!(
                URLOpenBlockingStreamW(null_mut(), missing.as_ptr(), out, 0, null_mut()),
                INET_E_RESOURCE_NOT_FOUND
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                URLOpenStreamA(null_mut(), null(), 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                URLOpenStreamW(null_mut(), null(), 0, null_mut()),
                E_INVALIDARG
            );
        }
    }

    struct Events {
        abort: bool,
        abort_data: AtomicBool,
        verb: AtomicU32,
        statuses: Mutex<Vec<u32>>,
        binding: Mutex<Option<OwnedComPtr>>,
        data: Mutex<Option<OwnedComPtr>>,
        stopped: AtomicI32,
    }
    type Sink = ComObj<Events>;

    unsafe extern "win64" fn sink_info(this: *mut Sink, flags: *mut u32, info: *mut u8) -> HRESULT {
        if info.cast::<u32>().read_unaligned() != 128 {
            return E_INVALIDARG;
        }
        flags.write_unaligned(0);
        info.add(44)
            .cast::<u32>()
            .write_unaligned(Sink::inner(this).verb.load(Ordering::Acquire));
        S_OK
    }
    unsafe extern "win64" fn sink_start(
        this: *mut Sink,
        reserved: u32,
        binding: *mut c_void,
    ) -> HRESULT {
        if reserved != 0xff || binding.is_null() {
            return E_INVALIDARG;
        }
        let state = Sink::inner(this);
        *state.binding.lock().unwrap() = Some(OwnedComPtr::retain(binding));
        if state.abort {
            return invoke(binding, 3, &[]);
        }
        S_OK
    }
    unsafe extern "win64" fn sink_data(
        this: *mut Sink,
        flags: u32,
        size: u32,
        format: *const u8,
        medium: *const u8,
    ) -> HRESULT {
        if flags != BSCF_FIRST_LAST_FULL
            || size as usize != SAMPLE.len()
            || format.add(24).cast::<u32>().read_unaligned() != TYMED_ISTREAM
            || medium.cast::<u32>().read_unaligned() != TYMED_ISTREAM
        {
            return E_INVALIDARG;
        }
        if Sink::inner(this).abort_data.load(Ordering::Acquire) {
            return E_ABORT;
        }
        let ptr = medium.add(8).cast::<*mut c_void>().read_unaligned();
        *Sink::inner(this).data.lock().unwrap() = Some(OwnedComPtr::retain(ptr));
        S_OK
    }
    unsafe extern "win64" fn sink_progress(
        this: *mut Sink,
        _current: u32,
        _total: u32,
        code: u32,
        text: LPCWSTR,
    ) -> HRESULT {
        if text.is_null() {
            return E_INVALIDARG;
        }
        Sink::inner(this).statuses.lock().unwrap().push(code);
        S_OK
    }
    unsafe extern "win64" fn sink_stop(this: *mut Sink, hr: HRESULT, _error: LPCWSTR) -> HRESULT {
        Sink::inner(this).stopped.store(hr, Ordering::Release);
        S_OK
    }

    fn sink(abort: bool) -> OwnedComPtr {
        static VT: OnceLock<[usize; 11]> = OnceLock::new();
        let table = register_vtable_once(&VT, || {
            [
                0,
                com_add_ref::<Events> as *const () as usize,
                com_release::<Events> as *const () as usize,
                sink_start as *const () as usize,
                0,
                0,
                sink_progress as *const () as usize,
                sink_stop as *const () as usize,
                sink_info as *const () as usize,
                sink_data as *const () as usize,
                0,
            ]
        });
        OwnedComPtr(
            Sink::new(
                table,
                Events {
                    abort,
                    abort_data: AtomicBool::new(false),
                    verb: AtomicU32::new(0),
                    statuses: Mutex::new(Vec::new()),
                    binding: Mutex::new(None),
                    data: Mutex::new(None),
                    stopped: AtomicI32::new(E_UNEXPECTED),
                },
            )
            .cast(),
        )
    }

    #[test]
    fn pull_stream_is_consumed_on_demand_and_supports_data_callback_abort() {
        let _files = Files::new();
        unsafe {
            let url = strings::to_wide_z(URL);
            let ansi = format!("{URL}\0");
            let listener = sink(false);
            let state = Sink::inner(listener.0.cast());
            assert_eq!(
                URLOpenPullStreamA(null_mut(), null(), 0, listener.0),
                E_INVALIDARG
            );
            assert_eq!(
                URLOpenPullStreamW(null_mut(), url.as_ptr(), 1, listener.0),
                E_INVALIDARG
            );
            assert_eq!(
                URLOpenPullStreamW(null_mut(), url.as_ptr(), 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                URLOpenPullStreamW(listener.0, url.as_ptr(), 0, listener.0),
                E_NOTIMPL
            );
            assert_eq!(
                URLOpenPullStreamA(
                    null_mut(),
                    b"https://remote.invalid/file\0".as_ptr(),
                    0,
                    listener.0
                ),
                INET_E_DOWNLOAD_FAILURE
            );
            assert_eq!(
                URLOpenPullStreamA(
                    null_mut(),
                    b"file://server.invalid/share/file\0".as_ptr(),
                    0,
                    listener.0
                ),
                INET_E_INVALID_URL
            );
            assert!(state.statuses.lock().unwrap().is_empty());
            assert_eq!(
                URLOpenPullStreamW(null_mut(), url.as_ptr(), 0, listener.0),
                S_OK
            );
            let stream = state.data.lock().unwrap().take().unwrap();
            let mut data = [0x11u8; 7];
            let mut got = 0u32;
            for part in SAMPLE.chunks(5) {
                assert_eq!(
                    invoke(
                        stream.0,
                        3,
                        &[data.as_mut_ptr().add(1) as u64, 5, addr_of_mut!(got) as u64]
                    ),
                    S_OK
                );
                assert_eq!(got as usize, part.len());
                assert_eq!(&data[1..=part.len()], part);
                assert_eq!((data[0], data[6]), (0x11, 0x11));
            }
            assert_eq!(
                invoke(
                    stream.0,
                    3,
                    &[data.as_mut_ptr() as u64, 1, addr_of_mut!(got) as u64]
                ),
                S_FALSE
            );
            assert_eq!(got, 0);
            state.abort_data.store(true, Ordering::Release);
            assert_eq!(
                URLOpenPullStreamA(null_mut(), ansi.as_ptr(), 0, listener.0),
                E_ABORT
            );
            assert_eq!(state.stopped.load(Ordering::Acquire), E_ABORT);
            assert!(state.data.lock().unwrap().is_none());
            state.abort_data.store(false, Ordering::Release);
            assert_eq!(
                URLOpenPullStreamA(null_mut(), ansi.as_ptr(), 0, listener.0),
                S_OK
            );
            let second = state.data.lock().unwrap().take().unwrap();
            drop(listener);
            check_stream(second.0);
        }
    }

    #[test]
    fn callback_stream_transfers_data_only_for_nonblocking_open_and_obeys_abort() {
        let _files = Files::new();
        unsafe {
            let url = format!("{URL}\0");
            for (blocking, abort) in [(false, false), (true, false), (false, true)] {
                let listener = sink(abort);
                let mut out = null_mut();
                let hr = if blocking {
                    URLOpenBlockingStreamA(null_mut(), url.as_ptr(), &mut out, 0, listener.0)
                } else {
                    URLOpenStreamA(null_mut(), url.as_ptr(), 0, listener.0)
                };
                let expected = if abort { E_ABORT } else { S_OK };
                assert_eq!(hr, expected);
                let state = Sink::inner(listener.0.cast());
                assert_eq!(state.stopped.load(Ordering::Acquire), expected);
                let reference = state.binding.lock().unwrap().take().unwrap();
                let mut code = 0xdeadbeefu32;
                let mut message = 1usize as LPWSTR;
                let mut protocol = Guid::ZERO;
                assert_eq!(
                    invoke(
                        reference.0,
                        8,
                        &[
                            addr_of_mut!(protocol) as u64,
                            addr_of_mut!(code) as u64,
                            addr_of_mut!(message) as u64,
                            0
                        ]
                    ),
                    S_OK
                );
                assert_eq!(code, expected as u32);
                assert!(message.is_null());
                assert!(
                    protocol
                        == if abort {
                            CLSID_FileProtocol
                        } else {
                            Guid::ZERO
                        }
                );
                assert_eq!(invoke(reference.0, 3, &[]), E_FAIL);
                let delivered = state.data.lock().unwrap().take();
                assert_eq!(delivered.is_some(), !blocking && !abort);
                if abort {
                    assert!(state.statuses.lock().unwrap().is_empty());
                } else {
                    assert_eq!(*state.statuses.lock().unwrap(), [11, 13, 4, 14, 6]);
                    let stream = if blocking {
                        OwnedComPtr(out)
                    } else {
                        delivered.unwrap()
                    };
                    check_stream(stream.0);
                }
            }
        }
    }

    #[test]
    fn local_bindings_reject_submission_and_asynchronous_scheduler_methods() {
        unsafe {
            let listener = sink(false);
            let events = Sink::inner(listener.0.cast());
            events.verb.store(1, Ordering::Release);
            assert_eq!(Notifications::start(listener.0).err(), Some(E_NOTIMPL));
            assert!(events.binding.lock().unwrap().is_none());
            assert!(events.statuses.lock().unwrap().is_empty());
            assert_eq!(events.stopped.load(Ordering::Acquire), E_UNEXPECTED);
            let object = binding();
            let mut value = -42i32;
            assert_eq!(invoke(object.0, 4, &[]), E_NOTIMPL);
            assert_eq!(invoke(object.0, 5, &[]), E_NOTIMPL);
            assert_eq!(invoke(object.0, 6, &[100]), E_NOTIMPL);
            assert_eq!(
                invoke(object.0, 7, &[addr_of_mut!(value) as u64]),
                E_NOTIMPL
            );
            assert_eq!(value, -42);
        }
    }
}
