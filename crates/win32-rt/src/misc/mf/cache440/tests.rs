//! Serial native unit tests for `mf.dll!MFCreateByteCacheFile` (`cache440`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, com_release,
    qi_helper, ComObj, ComPtr, IID_IUnknown,
};
use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
use crate::misc::mf::MFCreateFileBlockMap;
use crate::misc::mferror::{MF_E_INVALID_FILE_FORMAT, MF_E_SHUTDOWN};
use crate::misc::mfplat::{MFShutdown, MFStartup, E_UNEXPECTED};
use crate::types::E_NOINTERFACE;
use std::sync::mpsc;
use std::time::Duration;

static SERIAL: Mutex<()> = Mutex::new(());
static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(1);

const MF_VERSION: u32 = 0x0002_0070;
const PAGE_STRIDE: usize = 0x4000;
const MEM_COMMIT_RESERVE: u32 = 0x3000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

struct MfGuard;

impl MfGuard {
    unsafe fn start() -> Self {
        let hr = MFStartup(MF_VERSION, 0);
        assert_eq!(hr, S_OK, "MFStartup failed: {hr:#x}");
        Self
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

struct TempDirFixture {
    root: std::path::PathBuf,
    win_prefix: String,
    _mount: crate::path::tests::ScopedMountGuard,
}

impl TempDirFixture {
    fn new(tag: &str) -> Self {
        let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
        let unique = format!("mf-cache440-{tag}-{}-{seq}", std::process::id());
        let root = std::env::temp_dir().join(&unique);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let win_prefix = format!("W:\\{unique}");
        let mount = crate::path::tests::scoped_mount_for_test(&win_prefix, &root);
        Self {
            root,
            win_prefix,
            _mount: mount,
        }
    }

    fn wide_path(&self, name: &str) -> Vec<u16> {
        let mut units: Vec<u16> = format!("{}\\{name}", self.win_prefix)
            .encode_utf16()
            .collect();
        units.push(0);
        units
    }
}

impl Drop for TempDirFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct GuardPages {
    pair: *mut u8,
    ro: *mut u8,
}

impl GuardPages {
    unsafe fn new() -> Self {
        let pair = VirtualAlloc(
            null_mut(),
            PAGE_STRIDE * 2,
            MEM_COMMIT_RESERVE,
            PAGE_READWRITE,
        )
        .cast::<u8>();
        assert!(!pair.is_null());
        let mut old = 0u32;
        assert_ne!(
            VirtualProtect(
                pair.add(PAGE_STRIDE).cast(),
                PAGE_STRIDE,
                PAGE_NOACCESS,
                &mut old
            ),
            0
        );
        let ro =
            VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE).cast::<u8>();
        assert!(!ro.is_null());
        assert_ne!(
            VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old),
            0
        );
        Self { pair, ro }
    }

    unsafe fn noaccess(&self) -> *mut u8 {
        self.pair.add(PAGE_STRIDE)
    }
}

impl Drop for GuardPages {
    fn drop(&mut self) {
        unsafe {
            let _ = VirtualFree(self.pair.cast(), 0, MEM_RELEASE);
            let _ = VirtualFree(self.ro.cast(), 0, MEM_RELEASE);
        }
    }
}

type SimpleCallback = ComObj<mpsc::Sender<ComPtr>>;

unsafe extern "win64" fn simple_cb_qi(
    this: *mut SimpleCallback,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn simple_cb_params(
    _this: *mut SimpleCallback,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn simple_cb_invoke(
    this: *mut SimpleCallback,
    result: *mut c_void,
) -> HRESULT {
    let Some(res) = ComPtr::retain(result) else {
        return E_POINTER;
    };
    ComObj::inner(this).send(res).map_or(E_UNEXPECTED, |_| S_OK)
}

fn simple_cb_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            simple_cb_qi as *const () as usize,
            com_add_ref::<mpsc::Sender<ComPtr>> as *const () as usize,
            com_release::<mpsc::Sender<ComPtr>> as *const () as usize,
            simple_cb_params as *const () as usize,
            simple_cb_invoke as *const () as usize,
        ]
    })
}

unsafe fn make_callback() -> (ComPtr, mpsc::Receiver<ComPtr>) {
    let (tx, rx) = mpsc::channel();
    let raw = ComObj::new(simple_cb_vtable(), tx);
    (ComPtr::from_raw(raw.cast()).unwrap(), rx)
}

unsafe fn open_block_map_with_access(
    path_w: &[u16],
    block_size: u32,
    access: u32,
    disposition: u32,
) -> ComPtr {
    let mut raw: *mut c_void = null_mut();
    let hr = MFCreateFileBlockMap(
        block_size,
        path_w.as_ptr(),
        access,
        FILE_SHARE_READ,
        null_mut(),
        disposition,
        FILE_ATTRIBUTE_NORMAL,
        &mut raw,
    );
    assert_eq!(hr, S_OK, "MFCreateFileBlockMap failed: {hr:#x}");
    ComPtr::from_raw(raw).unwrap()
}

unsafe fn open_block_map(path_w: &[u16], block_size: u32, disposition: u32) -> ComPtr {
    open_block_map_with_access(path_w, block_size, GENERIC_READ | GENERIC_WRITE, disposition)
}

unsafe fn get_position(seg: &ComPtr) -> u64 {
    let mut pos = u64::MAX;
    assert_eq!(
        com_call_slot(seg.as_ptr(), 4, (&mut pos as *mut u64) as u64, 0, 0),
        S_OK
    );
    pos
}

unsafe fn load_block_zero(map: &ComPtr) -> ComPtr {
    let (cb, rx) = make_callback();
    assert_eq!(
        com_call_slot_raw(map.as_ptr(), 9, &[0, 1, cb.as_ptr() as u64, 0]).unwrap() as HRESULT,
        S_OK
    );
    let res = rx.recv_timeout(Duration::from_secs(5)).expect("load block 0");
    let mut raw: *mut c_void = null_mut();
    assert_eq!(
        com_call_slot(
            map.as_ptr(),
            10,
            res.as_ptr() as u64,
            (&mut raw as *mut *mut c_void) as u64,
            0,
        ),
        S_OK
    );
    ComPtr::from_raw(raw).unwrap()
}

unsafe fn read_buffer_u32(buf: &ComPtr, offset: usize) -> u32 {
    let mut pb: *mut u8 = null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    assert_eq!(
        com_call_slot(
            buf.as_ptr(),
            3,
            (&mut pb as *mut *mut u8) as u64,
            (&mut max_len as *mut u32) as u64,
            (&mut cur_len as *mut u32) as u64,
        ),
        S_OK
    );
    assert!(!pb.is_null());
    assert!((cur_len as usize) >= offset + 4);
    let bytes = std::slice::from_raw_parts(pb.add(offset), 4);
    let val = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    assert_eq!(com_call_slot(buf.as_ptr(), 4, 0, 0, 0), S_OK);
    val
}

struct ReopenOnFailState {
    action: Mutex<Option<(ComPtr, ComPtr, ComPtr, u32, ComPtr)>>,
    tx: mpsc::Sender<(HRESULT, HRESULT)>,
}

type ReopenOnFailCallback = ComObj<ReopenOnFailState>;

unsafe extern "win64" fn reopen_cb_qi(
    this: *mut ReopenOnFailCallback,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn reopen_cb_params(
    _this: *mut ReopenOnFailCallback,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn reopen_cb_invoke(
    this: *mut ReopenOnFailCallback,
    result: *mut c_void,
) -> HRESULT {
    let st = ComObj::inner(this);
    let Some((file, reopen_file, map, reopen_flags, reopen_cb)) =
        st.action.lock().unwrap_or_else(|e| e.into_inner()).take()
    else {
        return E_UNEXPECTED;
    };
    let end_hr = com_call_slot(file.as_ptr(), 6, result as u64, 0, 0);
    let reopen_hr = com_call_slot_raw(
        reopen_file.as_ptr(),
        5,
        &[
            map.as_ptr() as u64,
            reopen_flags as u64,
            reopen_cb.as_ptr() as u64,
            0,
        ],
    )
    .unwrap() as HRESULT;
    drop(reopen_cb);
    drop(map);
    drop(reopen_file);
    drop(file);
    st.tx
        .send((end_hr, reopen_hr))
        .map_or(E_UNEXPECTED, |_| S_OK)
}

fn reopen_cb_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            reopen_cb_qi as *const () as usize,
            com_add_ref::<ReopenOnFailState> as *const () as usize,
            com_release::<ReopenOnFailState> as *const () as usize,
            reopen_cb_params as *const () as usize,
            reopen_cb_invoke as *const () as usize,
        ]
    })
}

unsafe fn make_reopen_on_fail_callback(
    file: &ComPtr,
    reopen_file: &ComPtr,
    map: &ComPtr,
    reopen_flags: u32,
    reopen_cb: &ComPtr,
) -> (ComPtr, mpsc::Receiver<(HRESULT, HRESULT)>) {
    let (tx, rx) = mpsc::channel();
    let raw = ComObj::new(
        reopen_cb_vtable(),
        ReopenOnFailState {
            action: Mutex::new(Some((
                ComPtr::retain(file.as_ptr()).unwrap(),
                ComPtr::retain(reopen_file.as_ptr()).unwrap(),
                ComPtr::retain(map.as_ptr()).unwrap(),
                reopen_flags,
                ComPtr::retain(reopen_cb.as_ptr()).unwrap(),
            ))),
            tx,
        },
    );
    (ComPtr::from_raw(raw.cast()).unwrap(), rx)
}

unsafe fn create_cache_file() -> ComPtr {
    let mut raw: *mut c_void = null_mut();
    let hr = MFCreateByteCacheFile(null_mut(), &mut raw);
    assert_eq!(hr, S_OK, "MFCreateByteCacheFile failed: {hr:#x}");
    ComPtr::from_raw(raw).unwrap()
}

unsafe fn sync_open_cache(file: &ComPtr, map: &ComPtr, flags: u32) -> HRESULT {
    let (cb, rx) = make_callback();
    let hr = com_call_slot_raw(
        file.as_ptr(),
        5,
        &[map.as_ptr() as u64, flags as u64, cb.as_ptr() as u64, 0],
    )
    .unwrap() as HRESULT;
    if hr < 0 {
        return hr;
    }
    let res = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("open timeout");
    com_call_slot(file.as_ptr(), 6, res.as_ptr() as u64, 0, 0)
}

unsafe fn sync_flush_cache(file: &ComPtr) -> HRESULT {
    let (cb, rx) = make_callback();
    let hr = com_call_slot(file.as_ptr(), 7, cb.as_ptr() as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    let res = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("flush timeout");
    com_call_slot(file.as_ptr(), 8, res.as_ptr() as u64, 0, 0)
}

unsafe fn sync_write(seg: &ComPtr, descs: &[WriteBufferDesc]) -> HRESULT {
    let (cb, rx) = make_callback();
    let hr = com_call_slot_raw(
        seg.as_ptr(),
        7,
        &[
            descs.as_ptr() as u64,
            descs.len() as u64,
            cb.as_ptr() as u64,
            0,
        ],
    )
    .unwrap() as HRESULT;
    if hr < 0 {
        return hr;
    }
    let res = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("write timeout");
    com_call_slot(seg.as_ptr(), 8, res.as_ptr() as u64, 0, 0)
}

unsafe fn sync_read_all(seg: &ComPtr, cb_read: u32) -> (HRESULT, Vec<u8>, u32) {
    let (cb, rx) = make_callback();
    let hr = com_call_slot(seg.as_ptr(), 9, cb_read as u64, cb.as_ptr() as u64, 0);
    if hr < 0 {
        return (hr, Vec::new(), 0);
    }
    let res = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("read timeout");
    let mut ptr: *mut ReadBufferDesc = null_mut();
    let mut count: u32 = 0;
    let end_hr = com_call_slot(
        seg.as_ptr(),
        10,
        res.as_ptr() as u64,
        (&mut ptr as *mut *mut ReadBufferDesc) as u64,
        (&mut count as *mut u32) as u64,
    );
    let mut out = Vec::new();
    if end_hr == S_OK {
        for i in 0..(count as usize) {
            let d = ptr.add(i).read_unaligned();
            assert_eq!(d.cb_offset, 0);
            assert_ne!(d.p_media_buffer, 0);
            let slice = std::slice::from_raw_parts(d.pb_data as *const u8, d.cb_data as usize);
            out.extend_from_slice(slice);
        }
    }
    (end_hr, out, count)
}

unsafe fn open_segment(
    file: &ComPtr,
    id: &Guid,
    access: u32,
    open_mode: u32,
) -> Result<ComPtr, HRESULT> {
    let mut raw: *mut c_void = null_mut();
    let hr = com_call_slot_raw(
        file.as_ptr(),
        3,
        &[
            (id as *const Guid) as u64,
            access as u64,
            open_mode as u64,
            (&mut raw as *mut *mut c_void) as u64,
        ],
    )
    .unwrap() as HRESULT;
    if hr < 0 {
        assert!(raw.is_null());
        return Err(hr);
    }
    assert_eq!(hr, S_OK);
    Ok(ComPtr::from_raw(raw).unwrap())
}

unsafe fn get_limits(seg: &ComPtr) -> (u64, u64) {
    let mut start = u64::MAX;
    let mut len = u64::MAX;
    assert_eq!(
        com_call_slot(
            seg.as_ptr(),
            3,
            (&mut start as *mut u64) as u64,
            (&mut len as *mut u64) as u64,
            0,
        ),
        S_OK
    );
    (start, len)
}

unsafe fn sync_write_slice(seg: &ComPtr, data: &[u8]) -> HRESULT {
    let desc = [WriteBufferDesc {
        pb_data: data.as_ptr() as u64,
        cb_data: data.len() as u32,
        _pad: 0,
    }];
    sync_write(seg, &desc)
}

unsafe fn sync_trim(seg: &ComPtr, len: u64, origin: u32) -> HRESULT {
    let (cb, rx) = make_callback();
    let hr = com_call_slot_raw(
        seg.as_ptr(),
        11,
        &[len, origin as u64, cb.as_ptr() as u64, 0],
    )
    .unwrap() as HRESULT;
    if hr < 0 {
        return hr;
    }
    let res = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("trim timeout");
    com_call_slot(seg.as_ptr(), 12, res.as_ptr() as u64, 0, 0)
}

#[test]
fn mf_create_byte_cache_file_qi_and_invalid_args() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let gp = GuardPages::new();

        assert_eq!(MFCreateByteCacheFile(null_mut(), null_mut()), E_POINTER);
        assert_eq!(MFCreateByteCacheFile(null_mut(), gp.ro.cast()), E_POINTER);
        assert_eq!(
            MFCreateByteCacheFile(null_mut(), gp.noaccess().cast()),
            E_POINTER
        );

        let file = create_cache_file();
        let mut qi_out: *mut c_void = null_mut();
        assert_eq!(com_call_qi(file.as_ptr(), &IID_IUnknown, &mut qi_out), S_OK);
        assert_eq!(qi_out, file.as_ptr());
        let _ = com_call_release(qi_out);

        assert_eq!(
            com_call_qi(file.as_ptr(), &IID_IMF_BYTE_CACHE_FILE, &mut qi_out),
            S_OK
        );
        assert_eq!(qi_out, file.as_ptr());
        let _ = com_call_release(qi_out);

        let bogus = guid("11111111-2222-3333-4444-555555555555");
        assert_eq!(
            com_call_qi(file.as_ptr(), &bogus, &mut qi_out),
            E_NOINTERFACE
        );
        assert!(qi_out.is_null());

        // Operations before BeginOpen fail with MF_E_INVALIDREQUEST.
        let mut seg_raw: *mut c_void = null_mut();
        let hr = com_call_slot_raw(
            file.as_ptr(),
            3,
            &[
                (&bogus as *const Guid) as u64,
                3,
                0,
                (&mut seg_raw as *mut *mut c_void) as u64,
            ],
        )
        .unwrap() as HRESULT;
        assert_eq!(hr, MF_E_INVALIDREQUEST);
        assert!(seg_raw.is_null());

        assert_eq!(
            com_call_slot(file.as_ptr(), 4, (&bogus as *const Guid) as u64, 0, 0),
            MF_E_INVALIDREQUEST
        );
        assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
    }
}

#[test]
fn persistent_write_seek_read_flush_reopen_roundtrip() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("roundtrip");
        let path_w = fx.wide_path("cache.bin");
        let seg_id = guid("aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee");

        // Build deterministic 10,000-byte payload split across 3 scatter-gather descriptors.
        let mut expected = vec![0u8; 10_000];
        for (i, b) in expected.iter_mut().enumerate() {
            *b = ((i * 31 + 17) & 0xFF) as u8;
        }
        let descs = [
            WriteBufferDesc {
                pb_data: expected.as_ptr() as u64,
                cb_data: 1_500,
                _pad: 0,
            },
            WriteBufferDesc {
                pb_data: expected.as_ptr().add(1_500) as u64,
                cb_data: 5_000,
                _pad: 0,
            },
            WriteBufferDesc {
                pb_data: expected.as_ptr().add(6_500) as u64,
                cb_data: 3_500,
                _pad: 0,
            },
        ];

        {
            let map = open_block_map(&path_w, 4096, CREATE_ALWAYS);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);

            let mut seg_raw: *mut c_void = null_mut();
            let hr = com_call_slot_raw(
                file.as_ptr(),
                3,
                &[
                    (&seg_id as *const Guid) as u64,
                    3,
                    0,
                    (&mut seg_raw as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            let seg = ComPtr::from_raw(seg_raw).unwrap();

            assert_eq!(sync_write(&seg, &descs), S_OK);

            let mut start = 99u64;
            let mut len = 99u64;
            assert_eq!(
                com_call_slot(
                    seg.as_ptr(),
                    3,
                    (&mut start as *mut u64) as u64,
                    (&mut len as *mut u64) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(start, 0);
            assert_eq!(len, 10_000);

            let mut pos = 0u64;
            assert_eq!(
                com_call_slot(seg.as_ptr(), 4, (&mut pos as *mut u64) as u64, 0, 0),
                S_OK
            );
            assert_eq!(pos, 10_000);

            let mut is_end: BOOL = 0;
            assert_eq!(
                com_call_slot(seg.as_ptr(), 6, (&mut is_end as *mut BOOL) as u64, 0, 0),
                S_OK
            );
            assert_eq!(is_end, 1);

            // Seek back to start via mcsoCurrent (-10000) and verify EndRead + IMFMediaBuffer lifetime.
            let mut new_pos = 99u64;
            assert_eq!(
                com_call_slot(
                    seg.as_ptr(),
                    5,
                    SEEK_ORIGIN_CURRENT as u64,
                    (-10_000i64) as u64,
                    (&mut new_pos as *mut u64) as u64
                ),
                S_OK
            );
            assert_eq!(new_pos, 0);
            assert_eq!(
                com_call_slot(seg.as_ptr(), 5, 99, 0, null_mut::<u64>() as u64),
                E_INVALIDARG
            );

            let (cb, rx) = make_callback();
            assert_eq!(
                com_call_slot(seg.as_ptr(), 9, 10_000, cb.as_ptr() as u64, 0),
                S_OK
            );
            let res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut rptr: *mut ReadBufferDesc = null_mut();
            let mut rcnt: u32 = 0;
            assert_eq!(
                com_call_slot(
                    seg.as_ptr(),
                    10,
                    res.as_ptr() as u64,
                    (&mut rptr as *mut *mut ReadBufferDesc) as u64,
                    (&mut rcnt as *mut u32) as u64
                ),
                S_OK
            );
            assert!(rcnt >= 2);
            let d0 = rptr.read_unaligned();
            let mb0 = ComPtr::retain(d0.p_media_buffer as *mut c_void).unwrap();
            let d0_len = d0.cb_data;
            let mut got = Vec::new();
            for i in 0..(rcnt as usize) {
                let d = rptr.add(i).read_unaligned();
                assert_eq!(d.cb_offset, 0);
                got.extend_from_slice(std::slice::from_raw_parts(
                    d.pb_data as *const u8,
                    d.cb_data as usize,
                ));
            }
            assert_eq!(got, expected);

            // Release IMFAsyncResult first, then verify AddRef'd IMFMediaBuffer remains intact.
            drop(res);
            let mut locked: *mut u8 = null_mut();
            let mut max_l = 0u32;
            let mut cur_l = 0u32;
            assert_eq!(
                com_call_slot(
                    mb0.as_ptr(),
                    3,
                    (&mut locked as *mut *mut u8) as u64,
                    (&mut max_l as *mut u32) as u64,
                    (&mut cur_l as *mut u32) as u64
                ),
                S_OK
            );
            assert_eq!(max_l, d0_len);
            assert_eq!(cur_l, d0_len);
            assert_eq!(
                std::slice::from_raw_parts(locked, cur_l as usize),
                &expected[..cur_l as usize]
            );
            assert_eq!(com_call_slot(mb0.as_ptr(), 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(mb0.as_ptr(), 6, d0_len as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(mb0.as_ptr(), 6, (d0_len - 1) as u64, 0, 0),
                E_INVALIDARG
            );
            drop(mb0);

            assert_eq!(com_call_slot(seg.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(sync_flush_cache(&file), S_OK);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }

        // Verify backing file on disk starts with retail Block 0 magic and clean header flags (0).
        let disk_bytes = std::fs::read(fx.root.join("cache.bin")).unwrap();
        assert!(disk_bytes.len() >= 4096 * 4);
        assert_eq!(&disk_bytes[0..16], &storage::BYTE_CACHE_MAGIC);
        assert_eq!(
            u32::from_le_bytes(disk_bytes[16..20].try_into().unwrap()),
            0
        );

        // Reopen existing backing file with a fresh IMFBlockMap + IMFByteCacheFile.
        {
            let map = open_block_map(&path_w, 4096, OPEN_EXISTING);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);

            // OPEN_FAIL_IF_EXIST fails on existing segment.
            let mut fail_raw: *mut c_void = null_mut();
            let hr_dup = com_call_slot_raw(
                file.as_ptr(),
                3,
                &[
                    (&seg_id as *const Guid) as u64,
                    1,
                    OPEN_FAIL_IF_EXIST_BIT as u64,
                    (&mut fail_raw as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_dup, HRESULT_ERROR_ALREADY_EXISTS);

            // Open existing segment read-only.
            let mut seg_raw: *mut c_void = null_mut();
            let hr = com_call_slot_raw(
                file.as_ptr(),
                3,
                &[
                    (&seg_id as *const Guid) as u64,
                    1,
                    OPEN_FAIL_IF_NOT_EXIST_BIT as u64,
                    (&mut seg_raw as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            let seg = ComPtr::from_raw(seg_raw).unwrap();

            // Read past end clamps cleanly since active_writers == 0.
            let (r_hr, got, _) = sync_read_all(&seg, 20_000);
            assert_eq!(r_hr, S_OK);
            assert_eq!(got, expected);

            // Subsequent read at EOF returns S_FALSE with 0 buffers.
            let (eof_hr, eof_bytes, eof_cnt) = sync_read_all(&seg, 128);
            assert_eq!(eof_hr, S_FALSE);
            assert!(eof_bytes.is_empty());
            assert_eq!(eof_cnt, 0);

            // Read-only segment rejects BeginWrite with E_ACCESSDENIED.
            assert_eq!(sync_write(&seg, &descs[..1]), HRESULT_ERROR_ACCESS_DENIED);

            assert_eq!(com_call_slot(seg.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(file.as_ptr(), 4, (&seg_id as *const Guid) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(file.as_ptr(), 4, (&seg_id as *const Guid) as u64, 0, 0),
                S_FALSE
            );
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }
    }
}

#[test]
fn overwrite_preserves_exact_end_and_segment_keeps_file_alive() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("rewrite");
        let map = open_block_map(&fx.wide_path("cache.bin"), 4096, CREATE_ALWAYS);
        let file = create_cache_file();
        assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);
        let id = guid("4b7549ab-e27f-4a63-b7b4-c3c56e94faf2");
        let mut raw = null_mut();
        assert_eq!(
            com_call_slot_raw(
                file.as_ptr(),
                3,
                &[
                    &id as *const Guid as u64,
                    3,
                    0,
                    &mut raw as *mut *mut c_void as u64
                ]
            )
            .unwrap() as HRESULT,
            S_OK
        );
        let seg = ComPtr::from_raw(raw).unwrap();
        let write = |data: &[u8]| {
            sync_write(
                &seg,
                &[WriteBufferDesc {
                    pb_data: data.as_ptr() as u64,
                    cb_data: data.len() as u32,
                    _pad: 0,
                }],
            )
        };
        let mut expected = vec![0x65; 8192];
        assert_eq!(write(&expected), S_OK);
        assert_eq!(sync_flush_cache(&file), S_OK);
        let header_word = |at: usize| {
            let bytes = std::fs::read(fx.root.join("cache.bin")).unwrap();
            u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
        };
        assert_eq!(header_word(0x10), 0);
        assert_eq!(header_word(0x124 + 0x18), 4096);
        drop(file);
        drop(map);
        assert_eq!(com_call_slot(seg.as_ptr(), 5, 0, 4094, 0), S_OK);
        let bad = WriteBufferDesc {
            pb_data: 0,
            cb_data: 8,
            _pad: 0,
        };
        assert_eq!(sync_write(&seg, &[bad]), E_INVALIDARG);
        assert_eq!(header_word(0x10), 0);
        assert_eq!(write(b"corner"), S_OK);
        expected[4094..4100].copy_from_slice(b"corner");
        assert_eq!(header_word(0x10), 1);
        assert_eq!(com_call_slot(seg.as_ptr(), 5, 0, 0, 0), S_OK);
        let (hr, bytes, _) = sync_read_all(&seg, 8192);
        assert_eq!(hr, S_OK);
        assert_eq!(bytes, expected);
    }
}

#[test]
fn clone_pending_reader_trim_transient_and_unclean_reopen() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("features");
        let path_w = fx.wide_path("features.bin");
        let seg_id = guid("12345678-1234-4123-8123-123456789abc");

        // 1. Pending reader wakeup on writer write & writer close + trim.
        {
            let map = open_block_map(&path_w, 4096, CREATE_ALWAYS);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);

            let mut w_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    file.as_ptr(),
                    3,
                    &[
                        (&seg_id as *const Guid) as u64,
                        3,
                        0,
                        (&mut w_raw as *mut *mut c_void) as u64
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let writer = ComPtr::from_raw(w_raw).unwrap();

            // Clone as read-only at pos 0.
            let mut r_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    writer.as_ptr(),
                    14,
                    1,
                    (&mut r_raw as *mut *mut c_void) as u64,
                    0
                ),
                S_OK
            );
            let reader = ComPtr::from_raw(r_raw).unwrap();

            // Queue pending read for 5000 bytes before writer writes them.
            let (rcb, rrx) = make_callback();
            assert_eq!(
                com_call_slot(reader.as_ptr(), 9, 5000, rcb.as_ptr() as u64, 0),
                S_OK
            );
            assert!(rrx.recv_timeout(Duration::from_millis(50)).is_err());

            let data = vec![0x5Au8; 6000];
            let wd = [WriteBufferDesc {
                pb_data: data.as_ptr() as u64,
                cb_data: data.len() as u32,
                _pad: 0,
            }];
            assert_eq!(sync_write(&writer, &wd), S_OK);

            // Pending reader must now complete with 5000 bytes of 0x5A.
            let rres = rrx
                .recv_timeout(Duration::from_secs(5))
                .expect("reader wake");
            let mut rptr: *mut ReadBufferDesc = null_mut();
            let mut rcnt = 0u32;
            assert_eq!(
                com_call_slot(
                    reader.as_ptr(),
                    10,
                    rres.as_ptr() as u64,
                    (&mut rptr as *mut *mut ReadBufferDesc) as u64,
                    (&mut rcnt as *mut u32) as u64
                ),
                S_OK
            );
            let mut total = 0usize;
            for i in 0..(rcnt as usize) {
                let d = rptr.add(i).read_unaligned();
                let sl = std::slice::from_raw_parts(d.pb_data as *const u8, d.cb_data as usize);
                assert!(sl.iter().all(|&b| b == 0x5A));
                total += d.cb_data as usize;
            }
            assert_eq!(total, 5000);

            // Trim 4500 bytes from start and 500 bytes from end -> leaves [4500..5500), length 1000.
            let (tcb1, trx1) = make_callback();
            assert_eq!(
                com_call_slot_raw(
                    writer.as_ptr(),
                    11,
                    &[4500, TRIM_ORIGIN_BEGIN as u64, tcb1.as_ptr() as u64, 0]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let tres1 = trx1.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot(writer.as_ptr(), 12, tres1.as_ptr() as u64, 0, 0),
                S_OK
            );

            let (tcb2, trx2) = make_callback();
            assert_eq!(
                com_call_slot_raw(
                    writer.as_ptr(),
                    11,
                    &[500, TRIM_ORIGIN_END as u64, tcb2.as_ptr() as u64, 0]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let tres2 = trx2.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot(writer.as_ptr(), 12, tres2.as_ptr() as u64, 0, 0),
                S_OK
            );

            let mut lim_s = 0u64;
            let mut lim_l = 0u64;
            assert_eq!(
                com_call_slot(
                    writer.as_ptr(),
                    3,
                    (&mut lim_s as *mut u64) as u64,
                    (&mut lim_l as *mut u64) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(lim_s, 4500);
            assert_eq!(lim_l, 1000);

            // Closing writer wakes a pending reader clamped to 5500.
            assert_eq!(
                com_call_slot(reader.as_ptr(), 5, SEEK_ORIGIN_BEGIN as u64, 5000, 0),
                S_OK
            );
            let (rcb2, rrx2) = make_callback();
            assert_eq!(
                com_call_slot(reader.as_ptr(), 9, 2000, rcb2.as_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(writer.as_ptr(), 13, 0, 0, 0), S_OK);
            let rres2 = rrx2
                .recv_timeout(Duration::from_secs(5))
                .expect("writer close wake");
            let mut rptr2: *mut ReadBufferDesc = null_mut();
            let mut rcnt2 = 0u32;
            assert_eq!(
                com_call_slot(
                    reader.as_ptr(),
                    10,
                    rres2.as_ptr() as u64,
                    (&mut rptr2 as *mut *mut ReadBufferDesc) as u64,
                    (&mut rcnt2 as *mut u32) as u64
                ),
                S_OK
            );
            assert_eq!(rcnt2, 1);
            assert_eq!(rptr2.read_unaligned().cb_data, 500);

            // Close WITHOUT calling BeginFlush -> Block 0 keeps dirty bit 1 on disk!
            // Flush block map directly to force dirty Block 0 onto disk, then close.
            let (fcb, frx) = make_callback();
            assert_eq!(
                com_call_slot(map.as_ptr(), 11, fcb.as_ptr() as u64, 0, 0),
                S_OK
            );
            let fres = frx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot(map.as_ptr(), 12, fres.as_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }

        // 2. Unclean Block 0 header rejected on reopen with MF_E_INVALID_FILE_FORMAT.
        {
            let map = open_block_map(&path_w, 4096, OPEN_EXISTING);
            let file = create_cache_file();
            assert_eq!(
                sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT),
                MF_E_INVALID_FILE_FORMAT
            );
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }

        // 3. Transient mode (dwFlags == 0): data still backed in IMFBlockMap starting at block 0.
        {
            let path2 = fx.wide_path("transient.bin");
            let map = open_block_map(&path2, 4096, CREATE_ALWAYS);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, 0), S_OK);

            let mut seg_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    file.as_ptr(),
                    3,
                    &[
                        (&seg_id as *const Guid) as u64,
                        3,
                        0,
                        (&mut seg_raw as *mut *mut c_void) as u64
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let seg = ComPtr::from_raw(seg_raw).unwrap();
            let msg = b"transient-backed-in-block-map";
            let wd = [WriteBufferDesc {
                pb_data: msg.as_ptr() as u64,
                cb_data: msg.len() as u32,
                _pad: 0,
            }];
            assert_eq!(sync_write(&seg, &wd), S_OK);
            assert_eq!(com_call_slot(seg.as_ptr(), 5, 0, 0, 0), S_OK);
            let (rhr, got, cnt) = sync_read_all(&seg, msg.len() as u32);
            assert_eq!(rhr, S_OK);
            assert_eq!(cnt, 1);
            assert_eq!(got, msg);

            // Guard-page & aliased output checks on segment/file COM methods.
            let gp = GuardPages::new();
            let (gcb, _grx) = make_callback();
            assert_eq!(
                com_call_slot_raw(
                    seg.as_ptr(),
                    7,
                    &[gp.noaccess() as u64, 1, gcb.as_ptr() as u64, 0]
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            let bad_desc = [WriteBufferDesc {
                pb_data: gp.noaccess() as u64,
                cb_data: 16,
                _pad: 0,
            }];
            assert_eq!(
                com_call_slot_raw(
                    seg.as_ptr(),
                    7,
                    &[bad_desc.as_ptr() as u64, 1, gcb.as_ptr() as u64, 0]
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            let mut overlap = 0u64;
            assert_eq!(
                com_call_slot(
                    seg.as_ptr(),
                    10,
                    0,
                    (&mut overlap as *mut u64) as u64,
                    (&mut overlap as *mut u64) as u64
                ),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(
                    seg.as_ptr(),
                    10,
                    0,
                    gp.ro as u64,
                    (&mut overlap as *mut u64) as u64
                ),
                E_POINTER
            );
            assert_eq!(
                com_call_slot(seg.as_ptr(), 14, 1, gp.ro as u64, 0),
                E_POINTER
            );
            assert_eq!(
                com_call_slot_raw(
                    file.as_ptr(),
                    3,
                    &[
                        gp.noaccess() as u64,
                        1,
                        0,
                        (&mut seg_raw as *mut *mut c_void) as u64
                    ]
                )
                .unwrap() as HRESULT,
                E_POINTER
            );

            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }
    }
}

#[test]
fn rejected_and_abandoned_opens_release_the_allocator_without_dirtying_disk() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("abandoned");
        let file = create_cache_file();
        let map = open_block_map(&fx.wide_path("cache.bin"), 4096, CREATE_ALWAYS);
        let (cb, rx) = make_callback();
        let (callback, state) = retain_targets(cb.as_ptr(), null_mut()).unwrap();
        let job = Arc::new(CacheWorkJob::Flush {
            file: LIVE_CACHE_FILES.pin(file.as_ptr()).unwrap(),
            callback,
            state,
            _permit: PendingAsyncPermit::acquire().unwrap(),
        });
        let mut occupied = Vec::new();
        while let Ok(raw) = LIVE_WORK_JOBS.alloc(work_job_vtable(), job.clone()) {
            occupied.push(ComPtr::from_raw(raw).unwrap());
        }
        let begin = || {
            com_call_slot_raw(file.as_ptr(), 5, &[
                map.as_ptr() as u64, FILE_OPEN_PERSISTENT_BIT as u64, cb.as_ptr() as u64, 0,
            ]).unwrap() as HRESULT
        };
        assert_eq!(begin(), E_OUTOFMEMORY);
        drop(occupied);
        assert_eq!(begin(), S_OK);
        let result = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let rival = create_cache_file();
        assert_eq!(sync_open_cache(&rival, &map, 0), MF_E_INVALIDREQUEST);
        drop(result);
        // The MF worker may still own the final result reference.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let hr = begin();
            if hr != MF_E_INVALIDREQUEST {
                assert_eq!(hr, S_OK);
                break;
            }
            assert!(std::time::Instant::now() < deadline, "abandoned open kept the map");
            std::thread::yield_now();
        }
        let result = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(std::fs::metadata(fx.root.join("cache.bin")).unwrap().len(), 0);
        assert_eq!(com_call_slot(file.as_ptr(), 6, result.as_ptr() as u64, 0, 0), S_OK);
        let disk = || std::fs::read(fx.root.join("cache.bin")).unwrap();
        assert_eq!(disk()[0x10] & 1, 1);
        assert_eq!(sync_flush_cache(&file), S_OK);
        assert_eq!(disk()[0x10] & 1, 0);
        assert_eq!(sync_open_cache(&rival, &map, 0), MF_E_INVALIDREQUEST);
    }
}

#[test]
fn close_before_end_open_aborts_and_keeps_file_closed() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("close-before-end-open");
        let seg_id = guid("2a2a2a2a-1111-4222-8333-444444444444");

        // 1. New persistent file (cBlocks == 0): Close() after callback but before EndOpen().
        {
            let map = open_block_map(&fx.wide_path("new_persistent.bin"), 4096, CREATE_ALWAYS);
            let file = create_cache_file();
            let (cb, rx) = make_callback();
            assert_eq!(
                com_call_slot_raw(
                    file.as_ptr(),
                    5,
                    &[
                        map.as_ptr() as u64,
                        FILE_OPEN_PERSISTENT_BIT as u64,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("new open callback");
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);

            let end_hr = com_call_slot(file.as_ptr(), 6, res.as_ptr() as u64, 0, 0);
            assert!(
                matches!(end_hr, E_ABORT | MF_E_INVALIDREQUEST),
                "EndOpen after Close on new persistent file must fail, got {end_hr:#x}"
            );
            assert_eq!(
                open_segment(&file, &seg_id, 3, 0).err(),
                Some(MF_E_INVALIDREQUEST)
            );
            assert_eq!(sync_flush_cache(&file), MF_E_INVALIDREQUEST);
            let retry_map = open_block_map(&fx.wide_path("new_retry.bin"), 4096, CREATE_ALWAYS);
            assert_eq!(
                sync_open_cache(&file, &retry_map, FILE_OPEN_PERSISTENT_BIT),
                MF_E_INVALIDREQUEST
            );
        }

        // 2. Transient file (dwFlags == 0): Close() before EndOpen().
        {
            let map = open_block_map(&fx.wide_path("transient.bin"), 4096, CREATE_ALWAYS);
            let file = create_cache_file();
            let (cb, rx) = make_callback();
            assert_eq!(
                com_call_slot_raw(
                    file.as_ptr(),
                    5,
                    &[map.as_ptr() as u64, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("transient open callback");
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);

            let end_hr = com_call_slot(file.as_ptr(), 6, res.as_ptr() as u64, 0, 0);
            assert!(
                matches!(end_hr, E_ABORT | MF_E_INVALIDREQUEST),
                "EndOpen after Close on transient file must fail, got {end_hr:#x}"
            );
            assert_eq!(
                open_segment(&file, &seg_id, 3, 0).err(),
                Some(MF_E_INVALIDREQUEST)
            );
        }

        // 3. Existing flushed persistent file (cBlocks > 0): Close() both after callback
        //    and immediately after BeginOpen() before waiting on callback.
        for (tag, close_before_wait) in [
            ("existing_after_cb.bin", false),
            ("existing_inflight.bin", true),
        ] {
            let path_w = fx.wide_path(tag);
            {
                let map = open_block_map(&path_w, 4096, CREATE_ALWAYS);
                let file = create_cache_file();
                assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);
                let seg = open_segment(&file, &seg_id, 3, 0).unwrap();
                assert_eq!(sync_write_slice(&seg, b"seed-close-before-end-open"), S_OK);
                assert_eq!(com_call_slot(seg.as_ptr(), 13, 0, 0, 0), S_OK);
                assert_eq!(sync_flush_cache(&file), S_OK);
                assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
            }

            let map = open_block_map(&path_w, 4096, OPEN_EXISTING);
            let file = create_cache_file();
            let (cb, rx) = make_callback();
            assert_eq!(
                com_call_slot_raw(
                    file.as_ptr(),
                    5,
                    &[
                        map.as_ptr() as u64,
                        FILE_OPEN_PERSISTENT_BIT as u64,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res = if close_before_wait {
                assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
                rx.recv_timeout(Duration::from_secs(5))
                    .expect("in-flight open callback must still complete")
            } else {
                let res = rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("existing open callback");
                assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
                res
            };

            let end_hr = com_call_slot(file.as_ptr(), 6, res.as_ptr() as u64, 0, 0);
            assert!(
                matches!(end_hr, E_ABORT | MF_E_INVALIDREQUEST),
                "EndOpen after Close on {tag} must fail, got {end_hr:#x}"
            );
            assert_eq!(
                open_segment(&file, &seg_id, 1, OPEN_FAIL_IF_NOT_EXIST_BIT).err(),
                Some(MF_E_INVALIDREQUEST)
            );
            assert_eq!(sync_flush_cache(&file), MF_E_INVALIDREQUEST);
        }
    }
}

#[test]
fn reopen_after_closed_block_map() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("reopen-closed-map");
        let seg_id = guid("3b3b3b3b-1111-4222-8333-555555555555");

        // 1. Transient open against a closed block map must fail without bricking the file,
        //    so reopening the same IMFByteCacheFile with a live map succeeds.
        {
            let closed_map =
                open_block_map(&fx.wide_path("closed_transient.bin"), 4096, CREATE_ALWAYS);
            assert_eq!(com_call_slot(closed_map.as_ptr(), 13, 0, 0, 0), S_OK);

            let file = create_cache_file();
            let hr = sync_open_cache(&file, &closed_map, 0);
            assert!(
                matches!(hr, MF_E_INVALIDREQUEST | MF_E_SHUTDOWN | E_INVALIDARG),
                "transient open on closed map must fail, got {hr:#x}"
            );

            let live_map = open_block_map(&fx.wide_path("live_transient.bin"), 4096, CREATE_ALWAYS);
            assert_eq!(sync_open_cache(&file, &live_map, 0), S_OK);
            let seg = open_segment(&file, &seg_id, 3, 0).unwrap();
            let payload = b"reopened-transient";
            assert_eq!(sync_write_slice(&seg, payload), S_OK);
            assert_eq!(
                com_call_slot(seg.as_ptr(), 5, SEEK_ORIGIN_BEGIN as u64, 0, 0),
                S_OK
            );
            // This handle is still a writer. Reading past the payload would
            // wait for additional writes or for the final writer to close.
            let (rhr, got, _) = sync_read_all(&seg, payload.len() as u32);
            assert_eq!(rhr, S_OK);
            assert_eq!(got, payload);
            assert_eq!(com_call_slot(seg.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }

        // 2. Persistent open against a closed empty map fails; reopening same file with a live
        //    map succeeds, flushes cleanly, survives external map.Close(), and reopens from disk
        //    after another failed open on a closed existing map.
        let persist_path = fx.wide_path("persist_reopen.bin");
        let payload = b"persisted-across-closed-map-reopen";
        {
            let closed_empty =
                open_block_map(&fx.wide_path("closed_empty.bin"), 4096, CREATE_ALWAYS);
            assert_eq!(com_call_slot(closed_empty.as_ptr(), 13, 0, 0, 0), S_OK);

            let file = create_cache_file();
            let hr = sync_open_cache(&file, &closed_empty, FILE_OPEN_PERSISTENT_BIT);
            assert!(
                matches!(hr, MF_E_INVALIDREQUEST | MF_E_SHUTDOWN | E_INVALIDARG),
                "persistent open on closed empty map must fail, got {hr:#x}"
            );

            let live_map = open_block_map(&persist_path, 4096, CREATE_ALWAYS);
            assert_eq!(
                sync_open_cache(&file, &live_map, FILE_OPEN_PERSISTENT_BIT),
                S_OK
            );
            let seg = open_segment(&file, &seg_id, 3, 0).unwrap();
            assert_eq!(sync_write_slice(&seg, payload), S_OK);
            assert_eq!(sync_flush_cache(&file), S_OK);
            assert_eq!(com_call_slot(seg.as_ptr(), 13, 0, 0, 0), S_OK);

            // Closing the backing map externally prevents further flushes without corrupting
            // the clean flushed header on disk.
            assert_eq!(com_call_slot(live_map.as_ptr(), 13, 0, 0, 0), S_OK);
            assert!(sync_flush_cache(&file) < 0);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }

        {
            let closed_existing = open_block_map(&persist_path, 4096, OPEN_EXISTING);
            assert_eq!(com_call_slot(closed_existing.as_ptr(), 13, 0, 0, 0), S_OK);

            let file = create_cache_file();
            let hr = sync_open_cache(&file, &closed_existing, FILE_OPEN_PERSISTENT_BIT);
            assert!(
                matches!(hr, MF_E_INVALIDREQUEST | MF_E_SHUTDOWN | E_INVALIDARG),
                "persistent open on closed existing map must fail, got {hr:#x}"
            );

            let live_existing = open_block_map(&persist_path, 4096, OPEN_EXISTING);
            assert_eq!(
                sync_open_cache(&file, &live_existing, FILE_OPEN_PERSISTENT_BIT),
                S_OK
            );
            let seg = open_segment(&file, &seg_id, 1, OPEN_FAIL_IF_NOT_EXIST_BIT).unwrap();
            let (rhr, got, _) = sync_read_all(&seg, 128);
            assert_eq!(rhr, S_OK);
            assert_eq!(got, payload);
            assert_eq!(com_call_slot(seg.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }
    }
}

#[test]
fn whole_end_trim_to_zero_clears_segment_and_persists() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("whole-end-trim");
        let path_w = fx.wide_path("trim_zero.bin");
        let seg_id = guid("4c4c4c4c-1111-4222-8333-666666666666");

        {
            let map = open_block_map(&path_w, 4096, CREATE_ALWAYS);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);
            let seg = open_segment(&file, &seg_id, 3, 0).unwrap();

            let initial = vec![0x3Cu8; 6_000];
            assert_eq!(sync_write_slice(&seg, &initial), S_OK);
            assert_eq!(get_limits(&seg), (0, 6_000));

            // Trimming the entire [0..6000) range from TRIM_ORIGIN_END produces trim_start == 0
            // and must shrink the segment to (0, 0) rather than misclassifying as begin-trim.
            assert_eq!(sync_trim(&seg, 6_000, TRIM_ORIGIN_END), S_OK);
            assert_eq!(get_limits(&seg), (0, 0));

            assert_eq!(
                com_call_slot(seg.as_ptr(), 5, SEEK_ORIGIN_BEGIN as u64, 0, 0),
                S_OK
            );
            let mut is_end: BOOL = 0;
            assert_eq!(
                com_call_slot(seg.as_ptr(), 6, (&mut is_end as *mut BOOL) as u64, 0, 0),
                S_OK
            );
            assert_eq!(is_end, 1);

            assert_eq!(com_call_slot(seg.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(sync_flush_cache(&file), S_OK);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }

        // Reopen and verify empty limits persisted, then verify segment reuse and
        // non-zero-start whole end trim to zero.
        {
            let map = open_block_map(&path_w, 4096, OPEN_EXISTING);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);

            let seg_ro = open_segment(&file, &seg_id, 1, OPEN_FAIL_IF_NOT_EXIST_BIT).unwrap();
            assert_eq!(get_limits(&seg_ro), (0, 0));
            let (eof_hr, eof_bytes, eof_cnt) = sync_read_all(&seg_ro, 128);
            assert_eq!(eof_hr, S_FALSE);
            assert!(eof_bytes.is_empty());
            assert_eq!(eof_cnt, 0);
            assert_eq!(com_call_slot(seg_ro.as_ptr(), 13, 0, 0, 0), S_OK);

            let seg_rw = open_segment(&file, &seg_id, 3, OPEN_FAIL_IF_NOT_EXIST_BIT).unwrap();
            let reborn = b"reborn-after-whole-end-trim";
            assert_eq!(sync_write_slice(&seg_rw, reborn), S_OK);
            assert_eq!(get_limits(&seg_rw), (0, reborn.len() as u64));
            assert_eq!(
                com_call_slot(seg_rw.as_ptr(), 5, SEEK_ORIGIN_BEGIN as u64, 0, 0),
                S_OK
            );
            let (rhr, got, _) = sync_read_all(&seg_rw, reborn.len() as u32);
            assert_eq!(rhr, S_OK);
            assert_eq!(got, reborn);

            assert_eq!(
                com_call_slot(seg_rw.as_ptr(), 5, SEEK_ORIGIN_BEGIN as u64, 0, 0),
                S_OK
            );
            let body = vec![0x7Au8; 5_000];
            assert_eq!(sync_write_slice(&seg_rw, &body), S_OK);
            assert_eq!(sync_trim(&seg_rw, 1_000, TRIM_ORIGIN_BEGIN), S_OK);
            assert_eq!(get_limits(&seg_rw), (1_000, 4_000));
            assert_eq!(sync_trim(&seg_rw, 4_000, TRIM_ORIGIN_END), S_OK);
            assert_eq!(get_limits(&seg_rw), (1_000, 0));

            assert_eq!(com_call_slot(seg_rw.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(sync_flush_cache(&file), S_OK);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }
    }
}

#[test]
fn closing_reader_aborts_its_pending_reads_while_writer_active() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("reader-close-abort");
        let map = open_block_map(&fx.wide_path("reader_close.bin"), 4096, CREATE_ALWAYS);
        let file = create_cache_file();
        assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);

        let seg_id = guid("5d5d5d5d-1111-4222-8333-777777777777");
        let writer = open_segment(&file, &seg_id, 3, 0).unwrap();

        let mut r1_raw: *mut c_void = null_mut();
        assert_eq!(
            com_call_slot(
                writer.as_ptr(),
                14,
                1,
                (&mut r1_raw as *mut *mut c_void) as u64,
                0
            ),
            S_OK
        );
        let reader1 = ComPtr::from_raw(r1_raw).unwrap();

        let mut r2_raw: *mut c_void = null_mut();
        assert_eq!(
            com_call_slot(
                writer.as_ptr(),
                14,
                1,
                (&mut r2_raw as *mut *mut c_void) as u64,
                0
            ),
            S_OK
        );
        let reader2 = ComPtr::from_raw(r2_raw).unwrap();

        // Queue two pending reads on reader1 and one on reader2 while writer stays open.
        let (rcb1a, rrx1a) = make_callback();
        assert_eq!(
            com_call_slot(reader1.as_ptr(), 9, 4_096, rcb1a.as_ptr() as u64, 0),
            S_OK
        );
        let (rcb1b, rrx1b) = make_callback();
        assert_eq!(
            com_call_slot(reader1.as_ptr(), 9, 1_024, rcb1b.as_ptr() as u64, 0),
            S_OK
        );
        let (rcb2, rrx2) = make_callback();
        assert_eq!(
            com_call_slot(reader2.as_ptr(), 9, 4_096, rcb2.as_ptr() as u64, 0),
            S_OK
        );

        assert!(rrx1a.recv_timeout(Duration::from_millis(50)).is_err());
        assert!(rrx1b.recv_timeout(Duration::from_millis(50)).is_err());
        assert!(rrx2.recv_timeout(Duration::from_millis(50)).is_err());

        // Closing reader1 must immediately abort both of its pending reads with E_ABORT
        // even though writer is still active, without disturbing reader2.
        assert_eq!(com_call_slot(reader1.as_ptr(), 13, 0, 0, 0), S_OK);
        for rx in [&rrx1a, &rrx1b] {
            let res = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("closed reader pending read must abort");
            let mut ptr: *mut ReadBufferDesc = null_mut();
            let mut cnt = 99u32;
            assert_eq!(
                com_call_slot(
                    reader1.as_ptr(),
                    10,
                    res.as_ptr() as u64,
                    (&mut ptr as *mut *mut ReadBufferDesc) as u64,
                    (&mut cnt as *mut u32) as u64,
                ),
                E_ABORT
            );
            assert!(ptr.is_null());
            assert_eq!(cnt, 0);
        }

        let (closed_cb, _closed_rx) = make_callback();
        assert_eq!(
            com_call_slot(reader1.as_ptr(), 9, 16, closed_cb.as_ptr() as u64, 0),
            MF_E_INVALIDREQUEST
        );
        assert!(rrx2.recv_timeout(Duration::from_millis(50)).is_err());

        // Writer now supplies data; reader2's pending read must still complete cleanly.
        let payload = vec![0xA5u8; 4_096];
        assert_eq!(sync_write_slice(&writer, &payload), S_OK);
        let res2 = rrx2
            .recv_timeout(Duration::from_secs(5))
            .expect("reader2 must wake when writer writes");
        let mut ptr2: *mut ReadBufferDesc = null_mut();
        let mut cnt2 = 0u32;
        assert_eq!(
            com_call_slot(
                reader2.as_ptr(),
                10,
                res2.as_ptr() as u64,
                (&mut ptr2 as *mut *mut ReadBufferDesc) as u64,
                (&mut cnt2 as *mut u32) as u64,
            ),
            S_OK
        );
        let mut got = Vec::new();
        for i in 0..(cnt2 as usize) {
            let d = ptr2.add(i).read_unaligned();
            assert_eq!(d.cb_offset, 0);
            got.extend_from_slice(std::slice::from_raw_parts(
                d.pb_data as *const u8,
                d.cb_data as usize,
            ));
        }
        assert_eq!(got, payload);

        assert_eq!(com_call_slot(reader2.as_ptr(), 13, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(writer.as_ptr(), 13, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
    }
}

#[test]
fn failed_second_page_preserves_data_and_recycles_the_staged_block() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("write-rollback");
        // Leave exactly two blocks below the local map's 256 MiB limit.
        // The original write uses one, the first staged replacement the other.
        std::fs::File::create(fx.root.join("sparse.bin"))
            .unwrap()
            .set_len(256 * 1024 * 1024 - 8192)
            .unwrap();
        let map = open_block_map(&fx.wide_path("sparse.bin"), 4096, OPEN_EXISTING);
        let file = create_cache_file();
        assert_eq!(sync_open_cache(&file, &map, 0), S_OK);
        let id = guid("78145a15-5072-41bf-9a1a-acf028e5026f");
        let seg = open_segment(&file, &id, 3, 0).unwrap();
        assert_eq!(sync_write_slice(&seg, b"original"), S_OK);
        let rewind = || assert_eq!(com_call_slot(seg.as_ptr(), 5, 0, 0, 0), S_OK);
        rewind();
        assert_eq!(sync_write_slice(&seg, &[0x61; 4097]), E_OUTOFMEMORY);
        assert_eq!(get_limits(&seg), (0, 8));
        rewind();
        assert_eq!(sync_read_all(&seg, 8), (S_OK, b"original".to_vec(), 1));
        rewind();
        assert_eq!(sync_write_slice(&seg, b"replaced"), S_OK);
        rewind();
        assert_eq!(sync_read_all(&seg, 8), (S_OK, b"replaced".to_vec(), 1));
    }
}

#[test]
fn sparse_write_flush_and_reopen_roundtrip() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("sparse-reopen");
        let path_w = fx.wide_path("sparse.bin");
        let seg_hole_only = guid("6e6e6e6e-1111-4222-8333-888888888888");
        let seg_head_tail = guid("7f7f7f7f-1111-4222-8333-999999999999");

        // Segment 1: empty segment -> seek past 4 full blocks, straddle pages 4 and 5.
        let sparse_off1 = 4 * 4096 + 4090;
        let tail1 = b"0123456789ABCDEF";
        let len1 = sparse_off1 + tail1.len();
        let mut expected1 = vec![0u8; len1];
        expected1[sparse_off1..len1].copy_from_slice(tail1);

        // Segment 2: write head at 0, then seek past 5 full blocks and write tail.
        let head2 = b"sparse-head-data";
        let sparse_off2 = 6 * 4096 + 123;
        let tail2: Vec<u8> = (0..256).map(|i| ((i * 29 + 7) & 0xFF) as u8).collect();
        let len2 = sparse_off2 + tail2.len();
        let mut expected2 = vec![0u8; len2];
        expected2[..head2.len()].copy_from_slice(head2);
        expected2[sparse_off2..len2].copy_from_slice(&tail2);

        {
            let map = open_block_map(&path_w, 4096, CREATE_ALWAYS);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);

            let s1 = open_segment(&file, &seg_hole_only, 3, 0).unwrap();
            assert_eq!(
                com_call_slot(
                    s1.as_ptr(),
                    5,
                    SEEK_ORIGIN_BEGIN as u64,
                    sparse_off1 as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(sync_write_slice(&s1, tail1), S_OK);
            assert_eq!(get_limits(&s1), (0, len1 as u64));
            assert_eq!(
                com_call_slot(s1.as_ptr(), 5, SEEK_ORIGIN_BEGIN as u64, 0, 0),
                S_OK
            );
            let (hr1, got1, _) = sync_read_all(&s1, len1 as u32);
            assert_eq!(hr1, S_OK);
            assert_eq!(got1, expected1);
            assert_eq!(com_call_slot(s1.as_ptr(), 13, 0, 0, 0), S_OK);

            let s2 = open_segment(&file, &seg_head_tail, 3, 0).unwrap();
            assert_eq!(sync_write_slice(&s2, head2), S_OK);
            // A trimmed partial page must not expose its old suffix when
            // a later write extends the segment across a sparse gap.
            assert_eq!(sync_write_slice(&s2, &[0x95; 5000]), S_OK);
            assert_eq!(sync_trim(&s2, 5000, TRIM_ORIGIN_END), S_OK);
            assert_eq!(get_limits(&s2), (0, head2.len() as u64));
            assert_eq!(
                com_call_slot(
                    s2.as_ptr(),
                    5,
                    SEEK_ORIGIN_BEGIN as u64,
                    sparse_off2 as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(sync_write_slice(&s2, &tail2), S_OK);
            assert_eq!(get_limits(&s2), (0, len2 as u64));
            assert_eq!(
                com_call_slot(s2.as_ptr(), 5, SEEK_ORIGIN_BEGIN as u64, 0, 0),
                S_OK
            );
            let (hr2, got2, _) = sync_read_all(&s2, len2 as u32);
            assert_eq!(hr2, S_OK);
            assert_eq!(got2, expected2);
            assert_eq!(com_call_slot(s2.as_ptr(), 13, 0, 0, 0), S_OK);

            assert_eq!(sync_flush_cache(&file), S_OK);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }

        // Reopen from disk, verify zero-filled sparse holes survived, then patch inside a hole.
        let patch_off = 2 * 4096 + 50;
        let patch = b"filled-sparse-hole";
        {
            let map = open_block_map(&path_w, 4096, OPEN_EXISTING);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);

            let s1 = open_segment(&file, &seg_hole_only, 1, OPEN_FAIL_IF_NOT_EXIST_BIT).unwrap();
            assert_eq!(get_limits(&s1), (0, len1 as u64));
            let (hr1, got1, _) = sync_read_all(&s1, (len1 + 4096) as u32);
            assert_eq!(hr1, S_OK);
            assert_eq!(got1, expected1);
            assert_eq!(com_call_slot(s1.as_ptr(), 13, 0, 0, 0), S_OK);

            let s2 = open_segment(&file, &seg_head_tail, 3, OPEN_FAIL_IF_NOT_EXIST_BIT).unwrap();
            assert_eq!(get_limits(&s2), (0, len2 as u64));
            let (hr2, got2, _) = sync_read_all(&s2, len2 as u32);
            assert_eq!(hr2, S_OK);
            assert_eq!(got2, expected2);

            assert_eq!(
                com_call_slot(
                    s2.as_ptr(),
                    5,
                    SEEK_ORIGIN_BEGIN as u64,
                    patch_off as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(sync_write_slice(&s2, patch), S_OK);
            expected2[patch_off..patch_off + patch.len()].copy_from_slice(patch);
            assert_eq!(get_limits(&s2), (0, len2 as u64));
            assert_eq!(com_call_slot(s2.as_ptr(), 13, 0, 0, 0), S_OK);

            assert_eq!(sync_flush_cache(&file), S_OK);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }

        // Second reopen confirms the in-hole patch persisted alongside the remaining zeros and tail.
        {
            let map = open_block_map(&path_w, 4096, OPEN_EXISTING);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);

            let s2 = open_segment(&file, &seg_head_tail, 1, OPEN_FAIL_IF_NOT_EXIST_BIT).unwrap();
            assert_eq!(get_limits(&s2), (0, len2 as u64));
            let (hr2, got2, _) = sync_read_all(&s2, (len2 + 4096) as u32);
            assert_eq!(hr2, S_OK);
            assert_eq!(got2, expected2);
            assert_eq!(com_call_slot(s2.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }
    }
}

#[test]
fn failed_end_open_releases_map_claim_synchronously_for_immediate_reopen() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("end-open-reopen");
        let seg_id = guid("8a8a8a8a-1111-4222-8333-aaaaaaaaaaaa");

        // 1. Clean flushed persistent cache opened via read-only IMFBlockMap:
        //    EndOpen fails in mark_dirty with ERROR_ACCESS_DENIED, must not dirty the pinned
        //    shared Block 0 buffer, and must release the map claim synchronously so an immediate
        //    BeginOpen on the same map inside the completion callback succeeds.
        let clean_path = fx.wide_path("clean_ro_reopen.bin");
        {
            let map = open_block_map(&clean_path, 4096, CREATE_ALWAYS);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);
            let seg = open_segment(&file, &seg_id, 3, 0).unwrap();
            assert_eq!(sync_write_slice(&seg, b"clean-ro-seed"), S_OK);
            assert_eq!(com_call_slot(seg.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(sync_flush_cache(&file), S_OK);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }
        {
            let ro_map =
                open_block_map_with_access(&clean_path, 4096, GENERIC_READ, OPEN_EXISTING);
            let pinned_buf0 = load_block_zero(&ro_map);
            assert_eq!(read_buffer_u32(&pinned_buf0, 0x10), 0);

            let file = create_cache_file();
            let (cb2, rx2) = make_callback();
            let (cb1, rx1) = make_reopen_on_fail_callback(&file, &file, &ro_map, 0, &cb2);
            let hr = com_call_slot_raw(
                file.as_ptr(),
                5,
                &[
                    ro_map.as_ptr() as u64,
                    FILE_OPEN_PERSISTENT_BIT as u64,
                    cb1.as_ptr() as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);

            let (end_hr, reopen_hr) = rx1
                .recv_timeout(Duration::from_secs(5))
                .expect("read-only open callback");
            assert_eq!(end_hr, HRESULT_ERROR_ACCESS_DENIED);
            assert_eq!(
                reopen_hr, S_OK,
                "immediate BeginOpen on same map after EndOpen failure must not race stale claim"
            );
            let res2 = rx2
                .recv_timeout(Duration::from_secs(5))
                .expect("immediate transient reopen callback");
            assert_eq!(com_call_slot(file.as_ptr(), 6, res2.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(read_buffer_u32(&pinned_buf0, 0x10), 0);

            drop(pinned_buf0);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }

        // 2. Unclean (dirty) persistent cache where execute_open fails with
        //    MF_E_INVALID_FILE_FORMAT: EndOpen failure inside the completion callback
        //    releases the map claim synchronously so a second file can immediately
        //    BeginOpen the same map without MF_E_INVALIDREQUEST.
        let dirty_path = fx.wide_path("dirty_reopen.bin");
        {
            let map = open_block_map(&dirty_path, 4096, CREATE_ALWAYS);
            let file = create_cache_file();
            assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);
            assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
        }
        {
            let dirty_map = open_block_map(&dirty_path, 4096, OPEN_EXISTING);
            let file1 = create_cache_file();
            let file2 = create_cache_file();
            let (cb2, rx2) = make_callback();
            let (cb1, rx1) = make_reopen_on_fail_callback(&file1, &file2, &dirty_map, 0, &cb2);
            let hr = com_call_slot_raw(
                file1.as_ptr(),
                5,
                &[
                    dirty_map.as_ptr() as u64,
                    FILE_OPEN_PERSISTENT_BIT as u64,
                    cb1.as_ptr() as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);

            let (end_hr, reopen_hr) = rx1
                .recv_timeout(Duration::from_secs(5))
                .expect("dirty open callback");
            assert_eq!(end_hr, MF_E_INVALID_FILE_FORMAT);
            assert_eq!(
                reopen_hr, S_OK,
                "immediate BeginOpen on same map after failed execute_open must not race stale claim"
            );
            let res2 = rx2
                .recv_timeout(Duration::from_secs(5))
                .expect("immediate reopen callback on second file");
            assert_eq!(com_call_slot(file2.as_ptr(), 6, res2.as_ptr() as u64, 0, 0), S_OK);

            let other_map = open_block_map(&fx.wide_path("other_live.bin"), 4096, CREATE_ALWAYS);
            assert_eq!(sync_open_cache(&file1, &other_map, 0), S_OK);
            assert_eq!(com_call_slot(file2.as_ptr(), 9, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(file1.as_ptr(), 9, 0, 0, 0), S_OK);
        }
    }
}

#[test]
fn trim_invalidated_pending_reader_rolls_back_cursor_without_clobbering_later_ops() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("trim-cursor-rollback");
        let map = open_block_map(&fx.wide_path("trim_rollback.bin"), 4096, CREATE_ALWAYS);
        let file = create_cache_file();
        assert_eq!(sync_open_cache(&file, &map, FILE_OPEN_PERSISTENT_BIT), S_OK);

        let clone_reader = |src: &ComPtr, seek_pos: u64| -> ComPtr {
            let mut raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(src.as_ptr(), 14, 1, (&mut raw as *mut *mut c_void) as u64, 0),
                S_OK
            );
            let r = ComPtr::from_raw(raw).unwrap();
            assert_eq!(
                com_call_slot(r.as_ptr(), 5, SEEK_ORIGIN_BEGIN as u64, seek_pos, 0),
                S_OK
            );
            r
        };
        let expect_end_read_err =
            |seg: &ComPtr, rx: &mpsc::Receiver<ComPtr>, expected: HRESULT| {
                let res = rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("pending read error completion");
                let mut ptr: *mut ReadBufferDesc = null_mut();
                let mut cnt = 99u32;
                assert_eq!(
                    com_call_slot(
                        seg.as_ptr(),
                        10,
                        res.as_ptr() as u64,
                        (&mut ptr as *mut *mut ReadBufferDesc) as u64,
                        (&mut cnt as *mut u32) as u64,
                    ),
                    expected
                );
                assert!(ptr.is_null());
                assert_eq!(cnt, 0);
            };

        // 1. Single trim-invalidated pending read rolls cursor back to pr.start,
        //    matching an ordinary failed pending read when the last writer closes.
        let seg1_id = guid("91919191-1111-4222-8333-bbbbbbbbbbbb");
        let writer1 = open_segment(&file, &seg1_id, 3, 0).unwrap();
        assert_eq!(sync_write_slice(&writer1, &[0x41u8; 4_000]), S_OK);

        let reader_trim = clone_reader(&writer1, 0);
        let reader_ord = clone_reader(&writer1, 4_500);

        let (tcb, trx) = make_callback();
        assert_eq!(
            com_call_slot(reader_trim.as_ptr(), 9, 5_000, tcb.as_ptr() as u64, 0),
            S_OK
        );
        assert_eq!(get_position(&reader_trim), 5_000);

        let (ocb, orx) = make_callback();
        assert_eq!(
            com_call_slot(reader_ord.as_ptr(), 9, 500, ocb.as_ptr() as u64, 0),
            S_OK
        );
        assert_eq!(get_position(&reader_ord), 5_000);

        assert_eq!(sync_trim(&writer1, 1_000, TRIM_ORIGIN_BEGIN), S_OK);
        expect_end_read_err(&reader_trim, &trx, MF_E_INVALIDINDEX);
        assert_eq!(get_position(&reader_trim), 0);
        // Ordinary pending reader starting at 4500 >= 1000 stays pending until writer closes.
        assert!(orx.recv_timeout(Duration::from_millis(50)).is_err());
        assert_eq!(com_call_slot(writer1.as_ptr(), 13, 0, 0, 0), S_OK);
        expect_end_read_err(&reader_ord, &orx, MF_E_INVALIDINDEX);
        assert_eq!(get_position(&reader_ord), 4_500);
        assert_eq!(com_call_slot(reader_trim.as_ptr(), 13, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(reader_ord.as_ptr(), 13, 0, 0, 0), S_OK);

        // 2. Later Seek, later queued BeginRead, and later completed BeginRead must not be
        //    clobbered when an earlier pending read is invalidated by BeginTrim/EndTrim.
        let seg2_id = guid("92929292-1111-4222-8333-cccccccccccc");
        let writer2 = open_segment(&file, &seg2_id, 3, 0).unwrap();
        assert_eq!(sync_write_slice(&writer2, &[0xABu8; 4_000]), S_OK);

        // 2a. Pending read at 0..5000 followed by Seek(2500).
        let reader_seek = clone_reader(&writer2, 0);
        let (scb, srx) = make_callback();
        assert_eq!(
            com_call_slot(reader_seek.as_ptr(), 9, 5_000, scb.as_ptr() as u64, 0),
            S_OK
        );
        assert_eq!(get_position(&reader_seek), 5_000);
        assert_eq!(
            com_call_slot(reader_seek.as_ptr(), 5, SEEK_ORIGIN_BEGIN as u64, 2_500, 0),
            S_OK
        );
        assert_eq!(get_position(&reader_seek), 2_500);

        // 2b. Pending read at 0..5000 followed by second pending read at 5000..6000.
        let reader_two = clone_reader(&writer2, 0);
        let (cb_a, rx_a) = make_callback();
        assert_eq!(
            com_call_slot(reader_two.as_ptr(), 9, 5_000, cb_a.as_ptr() as u64, 0),
            S_OK
        );
        let (cb_b, rx_b) = make_callback();
        assert_eq!(
            com_call_slot(reader_two.as_ptr(), 9, 1_000, cb_b.as_ptr() as u64, 0),
            S_OK
        );
        assert_eq!(get_position(&reader_two), 6_000);

        // 2c. Pending read at 0..5000 followed by Seek(2000) + immediate completed read(500).
        let reader_read = clone_reader(&writer2, 0);
        let (rcb_old, rrx_old) = make_callback();
        assert_eq!(
            com_call_slot(reader_read.as_ptr(), 9, 5_000, rcb_old.as_ptr() as u64, 0),
            S_OK
        );
        assert_eq!(
            com_call_slot(reader_read.as_ptr(), 5, SEEK_ORIGIN_BEGIN as u64, 2_000, 0),
            S_OK
        );
        let (rhr, got_mid, _) = sync_read_all(&reader_read, 500);
        assert_eq!(rhr, S_OK);
        assert_eq!(got_mid, vec![0xABu8; 500]);
        assert_eq!(get_position(&reader_read), 2_500);

        // Trim 1000 bytes from start -> invalidates all three 0..5000 reads without
        // clobbering any of the three readers' newer cursors.
        assert_eq!(sync_trim(&writer2, 1_000, TRIM_ORIGIN_BEGIN), S_OK);
        expect_end_read_err(&reader_seek, &srx, MF_E_INVALIDINDEX);
        expect_end_read_err(&reader_two, &rx_a, MF_E_INVALIDINDEX);
        expect_end_read_err(&reader_read, &rrx_old, MF_E_INVALIDINDEX);

        assert_eq!(get_position(&reader_seek), 2_500);
        assert_eq!(get_position(&reader_two), 6_000);
        assert_eq!(get_position(&reader_read), 2_500);

        // Second pending read on reader_two (5000..6000) still completes when writer appends.
        assert!(rx_b.recv_timeout(Duration::from_millis(50)).is_err());
        assert_eq!(sync_write_slice(&writer2, &[0xCDu8; 2_000]), S_OK);
        let res_b = rx_b
            .recv_timeout(Duration::from_secs(5))
            .expect("second pending read must wake");
        let mut ptr_b: *mut ReadBufferDesc = null_mut();
        let mut cnt_b = 0u32;
        assert_eq!(
            com_call_slot(
                reader_two.as_ptr(),
                10,
                res_b.as_ptr() as u64,
                (&mut ptr_b as *mut *mut ReadBufferDesc) as u64,
                (&mut cnt_b as *mut u32) as u64,
            ),
            S_OK
        );
        let mut got_b = Vec::new();
        for i in 0..(cnt_b as usize) {
            let d = ptr_b.add(i).read_unaligned();
            got_b.extend_from_slice(std::slice::from_raw_parts(
                d.pb_data as *const u8,
                d.cb_data as usize,
            ));
        }
        assert_eq!(got_b, vec![0xCDu8; 1_000]);
        assert_eq!(get_position(&reader_two), 6_000);

        assert_eq!(com_call_slot(reader_seek.as_ptr(), 13, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(reader_two.as_ptr(), 13, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(reader_read.as_ptr(), 13, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(writer2.as_ptr(), 13, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(file.as_ptr(), 9, 0, 0, 0), S_OK);
    }
}
