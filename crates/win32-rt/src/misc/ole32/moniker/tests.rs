use super::*;
use crate::com::{com_call_release, IID_IClassFactory};
use crate::misc::ole32::{
    memory_stream, CoInitialize, CoUninitialize, OleLoadFromStream, OleSaveToStream,
};
use crate::strings::to_wide_z;
use std::sync::atomic::{AtomicUsize, Ordering};

const IID_STREAM: Guid = guid("0000000c-0000-0000-c000-000000000046");
const ITEM: Guid = guid("00000304-0000-0000-c000-000000000046");

struct Init;
impl Init {
    unsafe fn new() -> Self {
        assert!(CoInitialize(null_mut()) >= 0);
        Self
    }
}
impl Drop for Init {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

unsafe fn item(name: &str) -> ComPtr {
    let mut out = null_mut();
    let hr = CreateItemMoniker(to_wide_z("!").as_ptr(), to_wide_z(name).as_ptr(), &mut out);
    assert_eq!(hr, S_OK);
    ComPtr::from_raw(out).unwrap()
}

unsafe fn text(m: Interface, ctx: Interface) -> String {
    String::from_utf16(&display_name(m, ctx).unwrap()).unwrap()
}

#[test]
fn item_comparison_and_rot_data_cover_unaligned_input_and_output() {
    unsafe {
        let _init = Init::new();
        let ctx = context().unwrap();
        let mut name = [0u8; 20];
        let data = name.as_mut_ptr().add(1).cast::<u16>();
        data.cast::<[u16; 4]>().write_unaligned([97, 66, 99, 0]);
        let mut out = null_mut();
        assert_eq!(CreateItemMoniker([33, 0].as_ptr(), data, &mut out), S_OK);
        let obj = ComPtr::from_raw(out).unwrap();
        data.write_unaligned(0);
        assert_eq!(text(obj.as_ptr(), ctx.as_ptr()), "!aBc");
        let equal = item("AbC");
        assert_eq!(call(obj.as_ptr(), 13, &[equal.as_usize() as u64]), S_OK);
        let rot_data = obj.query_interface(&IID_IROT_DATA).unwrap();
        let identity = rot_data.query_interface(&IID_IUnknown).unwrap();
        assert_eq!(identity.as_ptr(), obj.as_ptr());
        let mut bytes = [0xa5u8; 28];
        let p = bytes.as_mut_ptr().add(1);
        let mut count = 0u32;
        let length = (&mut count) as *mut _ as u64;
        assert_eq!(
            call(rot_data.as_ptr(), 3, &[p as u64, 25, length]),
            E_OUTOFMEMORY
        );
        assert_eq!(count, 26);
        assert_eq!(p.read(), 0xa5);
        assert_eq!(call(rot_data.as_ptr(), 3, &[p as u64, 26, length]), S_OK);
        assert_eq!(p.cast::<Guid>().read_unaligned(), ITEM);
        assert_eq!(
            p.add(16).cast::<[u16; 5]>().read_unaligned(),
            [33, 65, 66, 67, 0]
        );
        assert_eq!((bytes[0], bytes[27]), (0xa5, 0xa5));
        let mut hash = 0u32;
        assert_eq!(
            call(obj.as_ptr(), 14, &[(&mut hash) as *mut _ as u64]),
            S_OK
        );
        assert_eq!(hash, ((65u32 * 3 ^ 66) * 3) ^ 67);
        assert_eq!(IsValidInterface(obj.as_ptr()), TRUE);
        assert_eq!(IsValidInterface(1usize as Interface), FALSE);
        let mut buf = [0u8; 20];
        let unaligned_iid = buf.as_ptr().add(1).cast::<Guid>();
        assert_eq!(IsValidPtrIn(std::ptr::null(), 0), TRUE);
        assert_eq!(IsValidPtrIn(std::ptr::null(), 1), FALSE);
        assert_eq!(IsValidPtrIn(buf.as_ptr().cast(), 20), TRUE);
        assert_eq!(IsValidPtrIn(1usize as *const c_void, 4), FALSE);
        assert_eq!(IsValidPtrOut(null_mut(), 0), FALSE);
        assert_eq!(IsValidPtrOut(null_mut(), 4), FALSE);
        assert_eq!(IsValidPtrOut(buf.as_mut_ptr().add(1).cast(), 16), TRUE);
        assert_eq!(IsValidPtrOut(1usize as *mut c_void, 4), FALSE);
        assert_eq!(IsValidIid(std::ptr::null()), FALSE);
        assert_eq!(IsValidIid(1usize as *const Guid), FALSE);
        assert_eq!(IsValidIid(unaligned_iid), TRUE);
    }
}

#[test]
fn composite_persistence_keeps_unicode_paths_and_rolls_back_bad_loads() {
    unsafe {
        let _init = Init::new();
        let ctx = context().unwrap();
        let mut file = null_mut();
        let filename = "C:\\测试\\document.doc";
        assert_eq!(
            CreateFileMoniker(to_wide_z(filename).as_ptr(), &mut file),
            S_OK
        );
        let file = ComPtr::from_raw(file).unwrap();
        let sub = item("Page");
        let mut pair = null_mut();
        assert_eq!(
            CreateGenericComposite(file.as_ptr(), sub.as_ptr(), &mut pair),
            S_OK
        );
        let pair = ComPtr::from_raw(pair).unwrap();
        assert_eq!(
            text(pair.as_ptr(), ctx.as_ptr()),
            format!("{filename}!Page")
        );
        let mut common = null_mut();
        assert_eq!(
            MonikerCommonPrefixWith(pair.as_ptr(), file.as_ptr(), &mut common),
            0x401e5
        );
        assert_eq!(common, file.as_ptr());
        com_call_release(common);
        let stream = ComPtr::from_raw(memory_stream(&[])).unwrap();
        assert_eq!(OleSaveToStream(pair.as_ptr(), stream.as_ptr()), S_OK);
        assert_eq!(call(stream.as_ptr(), 5, &[0, 0, 0]), S_OK);
        let mut copy = null_mut();
        assert_eq!(
            OleLoadFromStream(stream.as_ptr(), IID_IMONIKER.to_bytes().as_ptr(), &mut copy),
            S_OK
        );
        let copy = ComPtr::from_raw(copy).unwrap();
        assert_eq!(call(copy.as_ptr(), 13, &[pair.as_usize() as u64]), S_OK);
        let mut iterator = null_mut();
        assert_eq!(
            call(copy.as_ptr(), 12, &[0, (&mut iterator) as Output as u64]),
            S_OK
        );
        let iterator = ComPtr::from_raw(iterator).unwrap();
        let mut next = null_mut();
        assert_eq!(
            call(iterator.as_ptr(), 3, &[1, (&mut next) as Output as u64, 0]),
            S_OK
        );
        let next = ComPtr::from_raw(next).unwrap();
        assert_eq!(text(next.as_ptr(), ctx.as_ptr()), "!Page");
        let malformed = ComPtr::from_raw(memory_stream(&[2, 0, 0, 0, 33])).unwrap();
        assert_eq!(
            call(sub.as_ptr(), 5, &[malformed.as_usize() as u64]),
            0x8003001eu32 as i32
        );
        assert_eq!(text(sub.as_ptr(), ctx.as_ptr()), "!Page");
        let mut anti = null_mut();
        assert_eq!(CreateAntiMoniker(&mut anti), S_OK);
        let anti = ComPtr::from_raw(anti).unwrap();
        let mut prefix = null_mut();
        assert_eq!(
            CreateGenericComposite(pair.as_ptr(), anti.as_ptr(), &mut prefix),
            S_OK
        );
        assert_eq!(prefix, file.as_ptr());
        com_call_release(prefix);
    }
}

#[test]
fn parsed_class_factory_and_bound_pointer_retain_correct_identity() {
    unsafe {
        let _init = Init::new();
        let ctx = context().unwrap();
        let source = to_wide_z("CLSID:{00000304-0000-0000-C000-000000000046}:");
        let mut eaten = 0;
        let mut out = null_mut();
        assert_eq!(
            MkParseDisplayName(ctx.as_ptr(), source.as_ptr(), &mut eaten, &mut out),
            S_OK
        );
        assert_eq!(eaten as usize, source.len() - 1);
        let class = ComPtr::from_raw(out).unwrap();
        assert_eq!(
            text(class.as_ptr(), ctx.as_ptr()),
            "clsid:00000304-0000-0000-C000-000000000046:"
        );
        assert_eq!(
            CoGetObject(source.as_ptr(), null(), &IID_IClassFactory, &mut out),
            S_OK
        );
        let factory = ComPtr::from_raw(out).unwrap();
        assert_eq!(
            call(
                factory.as_ptr(),
                3,
                &[
                    0,
                    (&IID_IMONIKER) as *const _ as u64,
                    (&mut out) as Output as u64
                ]
            ),
            S_OK
        );
        let empty = ComPtr::from_raw(out).unwrap();
        let mut id = Guid::ZERO;
        assert_eq!(call(empty.as_ptr(), 3, &[(&mut id) as *mut _ as u64]), S_OK);
        assert_eq!(id, ITEM);
        let malformed = to_wide_z("clsid:xyz:");
        assert_eq!(
            MkParseDisplayName(ctx.as_ptr(), malformed.as_ptr(), &mut eaten, &mut out),
            MK_E_SYNTAX
        );
        assert_eq!(eaten, 0);
        assert!(out.is_null());

        let stream = memory_stream(&[4, 2]);
        assert_eq!(CreatePointerMoniker(stream, &mut out), S_OK);
        let pointer = ComPtr::from_raw(out).unwrap();
        assert_eq!(com_call_release(stream), 1);
        assert_eq!(
            BindMoniker(pointer.as_ptr(), 1, &IID_STREAM, &mut out),
            E_INVALIDARG
        );
        assert!(out.is_null());
        assert_eq!(
            BindMoniker(pointer.as_ptr(), 0, &IID_STREAM, &mut out),
            S_OK
        );
        assert_eq!(out, stream);
        drop(pointer);
        assert_eq!(com_call_release(out), 0);
    }
}

#[test]
fn running_table_enumerator_retains_only_the_registration_names() {
    unsafe {
        let _init = Init::new();
        let mut out = null_mut();
        assert_eq!(GetRunningObjectTable(1, &mut out), E_UNEXPECTED);
        assert_eq!(GetRunningObjectTable(0, &mut out), S_OK);
        let table = ComPtr::from_raw(out).unwrap();
        let ctx = context().unwrap();
        assert_eq!(call(ctx.as_ptr(), 8, &[(&mut out) as Output as u64]), S_OK);
        assert_eq!(out, table.as_ptr());
        com_call_release(out);
        let moniker = item("snapshot");
        let stream = memory_stream(&[]);
        let mut cookie = 0u32;
        let reg = |flags| {
            call(
                table.as_ptr(),
                3,
                &[
                    flags,
                    stream as u64,
                    moniker.as_usize() as u64,
                    (&mut cookie) as *mut _ as u64,
                ],
            )
        };
        let mut reg = reg;
        assert_eq!(reg(4), E_INVALIDARG);
        assert_eq!(reg(1), S_OK);
        assert_eq!(com_call_release(stream), 1);
        let time = FILETIME::from_u64(0x44556677_11223344);
        assert_eq!(
            call(
                table.as_ptr(),
                7,
                &[cookie as u64, (&time) as *const _ as u64]
            ),
            S_OK
        );
        let mut result = FILETIME::default();
        assert_eq!(
            call(
                table.as_ptr(),
                8,
                &[moniker.as_usize() as u64, (&mut result) as *mut _ as u64]
            ),
            S_OK
        );
        assert_eq!(result.to_u64(), time.to_u64());
        assert_eq!(
            call(table.as_ptr(), 9, &[(&mut out) as Output as u64]),
            S_OK
        );
        let iter = ComPtr::from_raw(out).unwrap();
        assert_eq!(call(table.as_ptr(), 4, &[cookie as u64]), S_OK);
        assert_eq!(
            call(table.as_ptr(), 5, &[moniker.as_usize() as u64]),
            S_FALSE
        );
        drop(moniker);
        let mut items = [null_mut(); 2];
        let mut actual = 9u32;
        assert_eq!(
            call(
                iter.as_ptr(),
                3,
                &[2, items.as_mut_ptr() as u64, (&mut actual) as *mut _ as u64]
            ),
            S_FALSE
        );
        assert_eq!(actual, 1);
        assert_eq!(text(items[0], ctx.as_ptr()), "!snapshot");
        com_call_release(items[0]);
        assert_eq!(call(iter.as_ptr(), 5, &[]), S_OK);
        assert_eq!(call(iter.as_ptr(), 6, &[(&mut out) as Output as u64]), S_OK);
        let clone = ComPtr::from_raw(out).unwrap();
        assert_eq!(call(clone.as_ptr(), 4, &[1]), S_OK);
        assert_eq!(call(clone.as_ptr(), 4, &[1]), S_FALSE);
    }
}

struct WeakSource(Arc<AtomicUsize>);
impl Drop for WeakSource {
    fn drop(&mut self) {
        self.0.store(0, Ordering::Release);
    }
}
type RefState = Arc<AtomicUsize>;

unsafe extern "win64" fn weak_source_qi(
    this: *mut ComObj<WeakSource>,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[guid("00000038-0000-0000-c000-000000000046")],
    )
}
unsafe extern "win64" fn ref_qi(
    this: *mut ComObj<RefState>,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[guid("00000037-0000-0000-c000-000000000046")],
    )
}
unsafe extern "win64" fn resolve(
    this: *mut ComObj<RefState>,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    let target = ComObj::inner(this).load(Ordering::Acquire) as Interface;
    out.write_unaligned(null_mut());
    if target.is_null() {
        S_OK
    } else {
        com_call_qi(target, iid, out)
    }
}
unsafe extern "win64" fn get_weak(this: *mut ComObj<WeakSource>, out: Output) -> HRESULT {
    static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            ref_qi as *const () as usize,
            com_add_ref::<RefState> as *const () as usize,
            com_release::<RefState> as *const () as usize,
            resolve as *const () as usize,
        ]
    });
    out.write_unaligned(ComObj::new(table, Arc::clone(&ComObj::inner(this).0)).cast());
    S_OK
}

#[test]
fn weak_rot_entry_expires_without_retaining_the_source() {
    unsafe {
        let _init = Init::new();
        let mut table = null_mut();
        assert_eq!(GetRunningObjectTable(0, &mut table), S_OK);
        let table = ComPtr::from_raw(table).unwrap();
        static SOURCE: OnceLock<[usize; 4]> = OnceLock::new();
        let vtable = register_vtable_once(&SOURCE, || {
            [
                weak_source_qi as *const () as usize,
                com_add_ref::<WeakSource> as *const () as usize,
                com_release::<WeakSource> as *const () as usize,
                get_weak as *const () as usize,
            ]
        });
        let life = Arc::new(AtomicUsize::new(0));
        let source = ComObj::new(vtable, WeakSource(life.clone()));
        life.store(source as usize, Ordering::Release);
        let key = item("weak");
        let mut cookie = 0u32;
        assert_eq!(
            call(
                table.as_ptr(),
                3,
                &[
                    0,
                    source as u64,
                    key.as_usize() as u64,
                    (&mut cookie) as *mut _ as u64
                ]
            ),
            S_OK
        );
        let mut object = null_mut();
        assert_eq!(
            call(
                table.as_ptr(),
                6,
                &[key.as_usize() as u64, (&mut object) as Output as u64]
            ),
            S_OK
        );
        assert_eq!(object, source.cast());
        assert_eq!(com_call_release(object), 1);
        assert_eq!(com_release(source), 0);
        assert_eq!(life.load(Ordering::Acquire), 0);
        assert_eq!(
            call(
                table.as_ptr(),
                6,
                &[key.as_usize() as u64, (&mut object) as Output as u64]
            ),
            MK_E_UNAVAILABLE
        );
        assert!(object.is_null());
        assert_eq!(call(table.as_ptr(), 4, &[cookie as u64]), S_OK);
    }
}

#[test]
fn class_binding_obeys_local_server_metadata_and_context_masks() {
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject, REGDB_E_CLASSNOTREG};
    unsafe {
        let _init = Init::new();
        let name = to_wide_z("clsid:{00000304-0000-0000-C000-000000000046}:");
        let local = to_wide_z("localhost");
        let remote = to_wide_z("nonlocal.invalid");
        let mut info = [0u8; 32];
        let mut opts = [0u8; 40]; // BIND_OPTS2
        opts[..4].copy_from_slice(&40u32.to_le_bytes());
        opts[20..24].copy_from_slice(&1u32.to_le_bytes());
        opts[32..].copy_from_slice(&(info.as_ptr() as usize).to_le_bytes());
        let resolve = |opts: &[u8], out: Output| {
            CoGetObject(name.as_ptr(), opts.as_ptr(), &IID_IClassFactory, out)
        };
        let mut out = null_mut();
        info[8..16].copy_from_slice(&(remote.as_ptr() as usize).to_le_bytes());
        assert_eq!(resolve(&opts, &mut out), 0x8000_4013u32 as i32);
        assert!(out.is_null());
        info[8..16].copy_from_slice(&(local.as_ptr() as usize).to_le_bytes());
        assert_eq!(resolve(&opts, &mut out), S_OK);
        let factory = ComPtr::from_raw(out).unwrap();
        opts[20..24].copy_from_slice(&4u32.to_le_bytes());
        assert_eq!(resolve(&opts, &mut out), REGDB_E_CLASSNOTREG);
        assert!(out.is_null());
        let mut cookie = 0;
        assert_eq!(
            CoRegisterClassObject(
                ITEM.to_bytes().as_ptr(),
                factory.as_ptr(),
                4,
                2,
                &mut cookie
            ),
            S_OK
        );
        assert_eq!(resolve(&opts, &mut out), S_OK);
        assert_eq!(out, factory.as_ptr());
        com_call_release(out);
        assert_eq!(CoRevokeClassObject(cookie), S_OK);
        opts[20..24].copy_from_slice(&16u32.to_le_bytes());
        assert_eq!(resolve(&opts, &mut out), 0x8000_4013u32 as i32);
        assert!(out.is_null());
    }
}

#[test]
fn rejected_rot_registration_clears_the_cookie_and_retains_nothing() {
    unsafe {
        let _init = Init::new();
        let mut raw = null_mut();
        assert_eq!(GetRunningObjectTable(0, &mut raw), S_OK);
        let table = ComPtr::from_raw(raw).unwrap();
        let key = item("no-weak-source");
        let stream = memory_stream(&[1]);
        for (flags, expected) in [(0, E_NOTIMPL), (3, E_INVALIDARG), (8, E_INVALIDARG)] {
            let mut cookie = 0xfeed_beefu32;
            assert_eq!(
                call(
                    table.as_ptr(),
                    3,
                    &[
                        flags,
                        stream as u64,
                        key.as_ptr() as u64,
                        (&mut cookie) as *mut _ as u64,
                    ]
                ),
                expected
            );
            assert_eq!(cookie, 0);
            assert_eq!(call(table.as_ptr(), 5, &[key.as_ptr() as u64]), S_FALSE);
        }
        assert_eq!(com_call_release(stream), 0);
    }
}

#[test]
fn objref_display_roundtrip_rejects_replay_and_malformed_tokens() {
    unsafe {
        let _init = Init::new();
        let ctx = context().unwrap();
        let stream = memory_stream(&[1, 2, 3]);
        assert_eq!(CreateObjrefMoniker(stream, null_mut()), E_INVALIDARG);
        let mut out = null_mut();
        assert_eq!(CreateObjrefMoniker(stream, &mut out), S_OK);
        let m = ComPtr::from_raw(out).unwrap();
        assert_eq!(com_call_release(stream), 1);
        assert!(matches!(
            m.query_interface(&IID_IROT_DATA),
            Err(E_NOINTERFACE)
        ));
        assert_eq!(rot::key(m.as_ptr(), ctx.as_ptr()), Err(MK_E_NOTBINDABLE));
        let mut kind = 0u32;
        assert_eq!(call(m.as_ptr(), 22, &[&mut kind as *mut _ as u64]), S_OK);
        assert_eq!(kind, 8);
        let mut hash = 0u32;
        assert_eq!(call(m.as_ptr(), 14, &[&mut hash as *mut _ as u64]), S_OK);
        assert_eq!(hash, stream as usize as u32);
        let name = text(m.as_ptr(), ctx.as_ptr());
        assert!(name.starts_with("OBJREF:"));
        assert_eq!(name.len(), 99);
        drop(m);
        let mut encoded = to_wide_z(&name);
        let mut count = 10;
        encoded[10] = b'!' as u16;
        assert_eq!(
            MkParseDisplayName(ctx.as_ptr(), encoded.as_ptr(), &mut count, &mut out),
            MK_E_SYNTAX
        );
        assert!(out.is_null());
        assert_eq!(count, 0);
        let encoded = to_wide_z(&name);
        assert_eq!(
            MkParseDisplayName(ctx.as_ptr(), encoded.as_ptr(), &mut count, &mut out),
            S_OK
        );
        assert_eq!(count, 99);
        let parsed = ComPtr::from_raw(out).unwrap();
        assert_eq!(BindMoniker(parsed.as_ptr(), 0, &IID_STREAM, &mut out), S_OK);
        assert_eq!(out, stream);
        assert_eq!(com_call_release(out), 1);
        assert!(MkParseDisplayName(ctx.as_ptr(), encoded.as_ptr(), &mut count, &mut out) < 0);
        assert!(out.is_null());
        assert_eq!(count, 0);
        let disk = memory_stream(&[]);
        assert_eq!(call(parsed.as_ptr(), 6, &[disk as u64, 1]), E_NOTIMPL);
        assert_eq!(com_call_release(disk), 0);
    }
}

#[test]
fn reference_moniker_direct_marshaler_moves_target_and_checks_identity() {
    unsafe {
        let _init = Init::new();
        let stream = memory_stream(&[19, 23]);
        let mut out = null_mut();
        let mut empty = null_mut();
        assert_eq!(CreateObjrefMoniker(stream, &mut out), S_OK);
        let source = ComPtr::from_raw(out).unwrap();
        assert_eq!(CreateObjrefMoniker(null_mut(), &mut empty), S_OK);
        let dest = ComPtr::from_raw(empty).unwrap();
        assert_eq!(BindMoniker(empty, 0, &IID_STREAM, &mut out), E_UNEXPECTED);
        let marshal = source.query_interface(&crate::com::IID_IMarshal).unwrap();
        let receive = dest.query_interface(&crate::com::IID_IMarshal).unwrap();
        let mut class = Guid::ZERO;
        assert_eq!(
            call(
                marshal.as_ptr(),
                3,
                &[0, 0, 3, 0, 0, &mut class as *mut _ as u64]
            ),
            S_OK
        );
        assert_eq!(class, guid("00000327-0000-0000-c000-000000000046"));
        let wire = memory_stream(&[]);
        let iid = &IID_IMONIKER as *const _ as u64;
        assert_eq!(
            call(marshal.as_ptr(), 5, &[wire as u64, iid, 0, 3, 0, 0]),
            S_OK
        );
        assert_eq!(call(wire, 5, &[0, 0, 0]), S_OK);
        assert_eq!(
            call(
                receive.as_ptr(),
                6,
                &[wire as u64, iid, &mut out as Output as u64]
            ),
            S_OK
        );
        assert_eq!(out, empty);
        com_call_release(out);
        assert_eq!(call(source.as_ptr(), 13, &[empty as u64]), S_OK);
        assert_eq!(BindMoniker(empty, 0, &IID_STREAM, &mut out), S_OK);
        assert_eq!(out, stream);
        com_call_release(out);
        assert_eq!(call(receive.as_ptr(), 8, &[5]), E_INVALIDARG);
        assert_eq!(call(receive.as_ptr(), 8, &[0]), S_OK);
        assert_eq!(BindMoniker(empty, 0, &IID_STREAM, &mut out), E_UNEXPECTED);
        assert_eq!(com_call_release(wire), 0);
        assert_eq!(com_call_release(stream), 1);
    }
}

unsafe fn path_moniker(name: &str) -> ComPtr {
    let mut out = null_mut();
    let hr = CreateFileMoniker(to_wide_z(name).as_ptr(), &mut out);
    owned(hr, out).unwrap()
}

unsafe fn pair(left: &ComPtr, right: &ComPtr) -> ComPtr {
    let mut out = null_mut();
    let hr = CreateGenericComposite(left.as_ptr(), right.as_ptr(), &mut out);
    owned(hr, out).unwrap()
}

#[test]
fn file_moniker_relative_path_recomposes_drive_and_unc_paths() {
    unsafe {
        let _init = Init::new();
        let ctx = context().unwrap();
        let export: unsafe extern "win64" fn(Interface, Interface, Output, BOOL) -> HRESULT =
            MonikerRelativePathTo;
        for (from, to, relative, prefix) in [
            (
                r"C:\work\docs\report.doc",
                r"c:\Work\art\picture.bmp",
                r"..\..\art\picture.bmp",
                "C:\\work\\",
            ),
            (
                r"\\server\share\α\report.doc",
                r"\\SERVER\SHARE\α\sub\leaf",
                r"..\sub\leaf",
                "\\\\server\\share\\α\\",
            ),
            (r"D:\A", r"D:\B", r"..\B", "D:\\"),
        ] {
            let left = path_moniker(from);
            let right = path_moniker(to);
            let mut bytes = [0xa5u8; 10];
            let result = bytes.as_mut_ptr().add(1).cast::<Interface>();
            assert_eq!(export(left.as_ptr(), right.as_ptr(), result, TRUE), S_OK);
            assert_eq!([bytes[0], bytes[9]], [0xa5; 2]);
            let rel = ComPtr::from_raw(result.read_unaligned()).unwrap();
            assert_eq!(text(rel.as_ptr(), ctx.as_ptr()), relative);
            let mut out = null_mut();
            let hr = call(
                left.as_ptr(),
                11,
                &[rel.as_usize() as u64, 1, (&mut out) as Output as u64],
            );
            let joined = owned(hr, out).unwrap();
            assert_eq!(call(joined.as_ptr(), 13, &[right.as_usize() as u64]), S_OK);
            assert_eq!(
                MonikerCommonPrefixWith(left.as_ptr(), right.as_ptr(), &mut out),
                S_OK
            );
            let common = ComPtr::from_raw(out).unwrap();
            assert_eq!(text(common.as_ptr(), ctx.as_ptr()), prefix);
        }
    }
}

#[test]
fn relative_path_cancels_source_tail_and_retains_foreign_roots() {
    unsafe {
        let _init = Init::new();
        let left = path_moniker(r"C:\docs\book");
        let right = path_moniker(r"C:\docs\file");
        let shared = item("Page");
        let first = pair(&pair(&left, &shared), &item("From"));
        for other in [
            pair(&right, &item("Cell")),
            pair(&pair(&left, &shared), &item("To")),
            left.clone(),
        ] {
            let mut out = null_mut();
            let hr = call(
                first.as_ptr(),
                19,
                &[other.as_usize() as u64, (&mut out) as Output as u64],
            );
            assert_eq!(hr, S_OK);
            let relative = ComPtr::from_raw(out).unwrap();
            let joined = pair(&first, &relative);
            assert_eq!(call(joined.as_ptr(), 13, &[other.as_usize() as u64]), S_OK);
        }
        let foreign = path_moniker(r"D:\other");
        let mut out = null_mut();
        assert_eq!(
            MonikerRelativePathTo(first.as_ptr(), foreign.as_ptr(), &mut out, TRUE),
            0x401e5
        );
        assert_eq!(out, foreign.as_ptr());
        com_call_release(out);
        assert_eq!(
            MonikerRelativePathTo(first.as_ptr(), foreign.as_ptr(), &mut out, FALSE),
            E_INVALIDARG
        );
        assert!(out.is_null());
        assert_eq!(
            MonikerRelativePathTo(shared.as_ptr(), left.as_ptr(), &mut out, TRUE),
            MK_E_NOTBINDABLE
        );
        assert!(out.is_null());
        let escape = path_moniker(r"..\..\..\outside");
        assert_eq!(
            CreateGenericComposite(left.as_ptr(), escape.as_ptr(), &mut out),
            MK_E_SYNTAX
        );
        assert!(out.is_null());
    }
}
