//! In-process Win64 CreateProxyFromTypeInfo and CreateStubFromTypeInfo.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/ndr_typelib.c, Copyright 2018
//! Zebediah Figura, include/rpcproxy.h, Copyright 2001 Ove Kaaven, and
//! include/rpcndr.h, Copyright 2000 Francois Gouget. LGPL-2.1-or-later,
//! see LICENSE-LGPL-2.1.

mod format;

use super::super::{self as rpc, ndr::stub::refs, CANNOT_SUPPORT as UNSUPPORTED};
use super::factory::{self, clear_output, status, IID_UNKNOWN};
use super::interpreter::stubless::MAX_SLOTS;
use super::{
    access, call_method, disconnect, drop_reference, export_address, guest_code, method, query_server, read,
    release_ref, set, writable_slot, Uuid, BAD, STUB_HEADER_SIZE, STUB_SERVER, STUB_SIZE,
};
use crate::thread::defer_lock;
use crate::types::{E_FAIL, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER};
use std::collections::HashMap;
use std::mem::offset_of;
use std::ptr;
use std::sync::{atomic::AtomicUsize, Arc, LazyLock, Mutex};

type Result<T> = std::result::Result<T, i32>;

// Everything visible to x64 callers lives in data memory. Generated stubs
// and generated proxies have independent copies and retain no ITypeInfo,
// ITypeLib, FUNCDESC, PARAMDESC or borrowed table pointers.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct Layout {
    iid: Uuid,
    desc: [usize; 19], // MIDL_STUB_DESC
    offsets: [u16; MAX_SLOTS],
    server_info: [usize; 8],
    proxy_info: [usize; 6],
    stub: [usize; 14], // CInterfaceStubHeader + IRpcStubBufferVtbl
    source: [usize; 2 + MAX_SLOTS], // CInterfaceProxyHeader v2 + methods
                       // The bounded procedure descriptions immediately follow this header.
}

#[derive(PartialEq, Eq)]
pub(super) struct Image {
    base: usize,
    layout: Layout,
    procedures: Vec<u8>,
}

impl Image {
    unsafe fn create(api: &str, info: usize, iid: usize) -> Result<Arc<Self>> {
        let requested = read::<Uuid>(iid, 0)?;
        let format::Formats {
            count,
            offsets,
            procedures,
        } = format::collect(info, requested).inspect_err(|&error| {
            if matches!(error, UNSUPPORTED | E_NOTIMPL) {
                log::warn!("rpcrt4 {api} requires a direct Win64 IUnknown interface with scalar HRESULT methods");
            }
        })?;
        // ReleaseFuncDesc or Release can reenter the caller and change the
        // requested IID. Publish only the exact interface we inspected.
        if read::<Uuid>(iid, 0)? != requested {
            return Err(BAD);
        }
        let mut desc = [0usize; 19];
        desc[1] = export_address("NdrOleAllocate", rpc::NdrOleAllocate as *const () as usize);
        desc[2] = export_address("NdrOleFree", rpc::NdrOleFree as *const () as usize);
        desc[9] = 0x50002usize << 32; // version at offset 76
        let (unknown, stub_methods) = factory::generated_methods(release as *const () as usize);
        let bytes = size_of::<Layout>() + procedures.len();
        let base = crate::heap::alloc(bytes, true) as usize;
        if base == 0 {
            return Err(E_OUTOFMEMORY);
        }
        let iid = base + offset_of!(Layout, iid);
        let descriptor = base + offset_of!(Layout, desc);
        let string = base + size_of::<Layout>();
        let slots = base + offset_of!(Layout, offsets);
        let mut stub = [0usize; 14];
        stub[..4].copy_from_slice(&[iid, base + offset_of!(Layout, server_info), count, 0]);
        stub[4..].copy_from_slice(&stub_methods);
        let mut source = [0usize; 2 + MAX_SLOTS];
        source[..2].copy_from_slice(&[base + offset_of!(Layout, proxy_info), iid]);
        source[2..5].copy_from_slice(&unknown);
        source[5..2 + count].fill(usize::MAX);
        let layout = Layout {
            iid: requested,
            desc,
            offsets,
            server_info: [descriptor, 0, string, slots, 0, 0, 0, 0],
            proxy_info: [descriptor, string, slots, 0, 0, 0],
            stub,
            source,
        };
        set(base, 0, layout);
        ptr::copy_nonoverlapping(procedures.as_ptr(), string as *mut u8, procedures.len());
        let image = Arc::new(Self {
            base,
            layout,
            procedures,
        });
        // Validate our generated descriptors with the same interpreter
        // used for a caller's explicit MIDL tables before publication.
        for slot in 3..count {
            super::interpreter::validate(image.header(), slot)?;
        }
        Ok(image)
    }

    pub(super) fn iid(&self) -> usize {
        self.base + offset_of!(Layout, iid)
    }

    pub(super) fn count(&self) -> usize {
        self.layout.stub[2]
    }

    pub(super) fn header(&self) -> usize {
        self.base + offset_of!(Layout, stub)
    }

    pub(super) fn source(&self) -> usize {
        self.base + offset_of!(Layout, source)
    }

    fn bytes(&self) -> usize {
        size_of::<Layout>() + self.procedures.len()
    }

    pub(super) unsafe fn validate(&self) -> Result<()> {
        if crate::heap::size(self.base as *mut _) != Some(self.bytes()) {
            return Err(BAD);
        }
        access(self.base, self.bytes(), false)?;
        if (self.base as *const Layout).read_unaligned() != self.layout {
            return Err(BAD);
        }
        let string = (self.base + size_of::<Layout>()) as *const u8;
        for (i, expected) in self.procedures.iter().enumerate() {
            if string.add(i).read_unaligned() != *expected {
                return Err(BAD);
            }
        }
        Ok(())
    }

    pub(super) unsafe fn validate_iid(&self, iid: *const u8) -> Result<()> {
        self.validate()?;
        if read::<Uuid>(iid as usize, 0)? != self.layout.iid {
            return Err(BAD);
        }
        Ok(())
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            if crate::heap::size(self.base as *mut _) == Some(self.bytes()) {
                crate::heap::free(self.base as *mut _);
            }
        }
    }
}

pub(in super::super) unsafe fn create_proxy(
    info: *mut u8,
    outer: *mut u8,
    iid: *const u8,
    buffer: *mut *mut u8,
    out: *mut *mut u8,
) -> i32 {
    status((|| {
        factory::clear_proxy_outputs(buffer, out)?;
        let image = Image::create("CreateProxyFromTypeInfo", info as usize, iid as usize)?;
        factory::generated_proxy(image, outer, iid, buffer, out)
    })())
}

// Each live stub owns its metadata. A channel or server callback can
// release the last external reference during Invoke, so an active call
// keeps the allocation alive until it has stopped reading the header.
const STUB_BYTES: usize = STUB_SIZE + 8;
pub(super) struct Stub {
    address: usize,
    image: Arc<Image>,
    // Keep the actual owned reference distinct from a guest-writable slot.
    pub(super) server: AtomicUsize,
}

static STUBS: LazyLock<Mutex<HashMap<usize, Arc<Stub>>>> = LazyLock::new(Default::default);

impl Stub {
    pub(super) unsafe fn validate(&self) -> Result<()> {
        if crate::heap::size(self.address as *mut _) != Some(STUB_BYTES)
            || read::<usize>(self.address, 0)? != self.image.header() + STUB_HEADER_SIZE
            || refs(self.address, false)? == 0
        {
            return Err(BAD);
        }
        self.image.validate()
    }

    pub(super) unsafe fn replace_server(&self, object: usize) -> Result<usize> {
        // QueryInterface can reenter and release the last reference. Hold
        // the publication lock only across validation and the exchange.
        let live = defer_lock(&STUBS);
        let current = live.get(&self.address).ok_or(BAD)?;
        if !ptr::eq(self, current.as_ref()) {
            return Err(BAD);
        }
        self.validate()?;
        if object != 0 {
            server_methods(object, self.image.count())?;
        }
        super::exchange_tracked(self.address, STUB_SERVER, object, Some(&self.server))
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        unsafe {
            if crate::heap::size(self.address as *mut _) == Some(STUB_BYTES) {
                crate::heap::free(self.address as *mut _);
            }
        }
    }
}

pub(super) fn owner(stub: usize) -> Option<Arc<Stub>> {
    defer_lock(&STUBS).get(&stub).cloned()
}

pub(super) unsafe fn retain(stub: usize) -> Result<Option<Arc<Stub>>> {
    let owner = owner(stub);
    if let Some(owner) = &owner {
        owner.validate()?;
    }
    Ok(owner)
}

pub(super) unsafe fn release_owned(stub: usize) -> Option<u32> {
    let (owner, count) = {
        let live = defer_lock(&STUBS);
        let owner = live.get(&stub)?;
        if crate::heap::size(stub as *mut _) != Some(STUB_BYTES) {
            return Some(0);
        }
        let Ok(count) = release_ref(stub) else { return Some(0) };
        (Arc::clone(owner), count)
    };
    if count == 0 {
        // Wine's type-library release path disconnects its retained server
        // and has no IPSFactoryBuffer. Never hold STUBS across the callback.
        disconnect(stub as *mut _);
        let mut active = defer_lock(&STUBS);
        if active.get(&stub).is_some_and(|item| Arc::ptr_eq(item, &owner)) && refs(stub, false) == Ok(0) {
            active.remove(&stub);
        }
    }
    Some(count)
}

unsafe extern "win64" fn release(stub: *mut u8) -> u32 {
    release_owned(stub as usize).unwrap_or(0)
}

unsafe fn server_methods(object: usize, count: usize) -> Result<()> {
    for slot in 0..count {
        if !guest_code(method(object, slot)?) {
            return Err(BAD);
        }
    }
    Ok(())
}

unsafe fn server_reference(server: usize, image: &Image) -> Result<usize> {
    let (hr, object) = query_server(server, image.iid())?;
    if hr < 0 {
        // Wine accepts an already-typed object if QI fails. Only take
        // that path when all methods are present as genuine guest code.
        server_methods(server, image.count()).map_err(|_| hr)?;
        call_method(server, 1, 0, 0)?;
        if let Err(error) = server_methods(server, image.count()) {
            drop_reference(server);
            return Err(error);
        }
        return Ok(server);
    }
    if object == 0 {
        return Err(E_FAIL);
    }
    if let Err(error) = server_methods(object, image.count()) {
        drop_reference(object);
        return Err(error);
    }
    Ok(object)
}

pub(in super::super) unsafe fn create_stub(
    info: *mut u8,
    iid: *const u8,
    server: *mut u8,
    out: *mut *mut u8,
) -> i32 {
    status((|| {
        clear_output(out)?;
        let image = Image::create("CreateStubFromTypeInfo", info as usize, iid as usize)?;
        let object = server_reference(server as usize, &image)?;
        let result = (|| {
            image.validate_iid(iid)?;
            if !writable_slot(out) {
                return Err(E_POINTER);
            }
            let address = crate::heap::alloc(STUB_BYTES, true) as usize;
            if address == 0 {
                return Err(E_OUTOFMEMORY);
            }
            let owner = Arc::new(Stub {
                address,
                image,
                server: AtomicUsize::new(object),
            });
            set(address, 0, owner.image.header() + STUB_HEADER_SIZE);
            set(address, 8, 1u32);
            set(address, STUB_SERVER, object);
            let mut active = defer_lock(&STUBS);
            if active.contains_key(&address) {
                return Err(BAD);
            }
            active.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            active.insert(address, owner);
            out.write_unaligned(address as *mut u8);
            Ok(())
        })();
        if result.is_err() {
            drop_reference(object);
        }
        result
    })())
}

#[cfg(test)]
mod tests {
    use super::super::{interpreter::stubless, tests::Guest};
    use super::*;
    use crate::types::{E_INVALIDARG, E_NOINTERFACE, S_OK};

    const IID: Uuid = [0x5c; 16];
    const F_RESULT: u64 = 0xfedc_ba98_7654_3210;

    #[derive(Default)]
    struct Fixture {
        info_table: [usize; 21],
        lib_table: [usize; 13],
        // table, refs, attr, parent, library, two FUNCDESC pointers,
        // outstanding descriptor, total descriptor releases, failure mode.
        info: [usize; 10],
        parent: [usize; 10],
        library: [usize; 10],
        attr: [u64; 13],
        base_attr: [u64; 13],
        lib_attr: [u64; 5],
        functions: [[u64; 12]; 2],
        args: [u64; 13],
        types: [[u64; 3]; 2],
        server_table: [usize; 5],
        server: [usize; 4],
        channel_table: [usize; 7],
        channel: [usize; 6],
        request: u64,
        reply: [u64; 3],
    }

    impl Fixture {
        unsafe fn new(code: usize) -> Box<Self> {
            let mut f = Box::<Self>::default();
            f.info_table = std::array::from_fn(|slot| code + slot * 16);
            for slot in [1, 2, 7, 12] {
                f.lib_table[slot] = code + slot * 16 + if slot < 3 { 0 } else { 0x100 };
            }
            f.info[0] = f.info_table.as_mut_ptr() as usize;
            f.parent[0] = f.info[0];
            f.library[0] = f.lib_table.as_ptr() as usize;
            f.info[1] = 1;
            f.parent[1] = 1;
            f.library[1] = 1;
            // Every descriptor is intentionally unaligned.
            f.info[2] = f.attr.as_mut_ptr() as usize + 1;
            f.parent[2] = f.base_attr.as_mut_ptr() as usize + 1;
            f.library[2] = f.lib_attr.as_mut_ptr() as usize + 1;
            f.info[3] = f.parent.as_mut_ptr() as usize;
            f.info[4] = f.library.as_mut_ptr() as usize;
            set(f.info[2], 0, IID);
            set(f.info[2], 44, 3u32);
            set(f.info[2], 48, [2u16, 0, 1, 40]);
            set(f.parent[2], 0, IID_UNKNOWN);
            set(f.parent[2], 44, 3u32);
            set(f.parent[2], 48, [3u16, 0, 0, 24]);
            set(f.library[2], 20, 3u32);
            let args = f.args.as_mut_ptr() as usize + 1;
            set(args, 8, 19u16); // [in] ULONG
            for (index, vt) in [3u16, 20].into_iter().enumerate() {
                let element = f.types[index].as_mut_ptr() as usize + 1;
                set(element, 8, vt);
                set(args, (index + 1) * 32, element);
                set(args, (index + 1) * 32 + 8, 26u16); // VT_PTR
            }
            set(args, 32 + 24, 3u16); // [in,out] LONG *
            set(args, 64 + 24, 10u16); // [out,retval] LONGLONG *
            for index in 0..2 {
                let func = f.functions[index].as_mut_ptr() as usize + 1;
                f.info[5 + index] = func;
                set(func, 16, args);
                set(func, 24, [1u32, 1, 4]);
                set(func, 36, if index == 0 { 3i16 } else { 1i16 });
                set(func, 40, (24 + 8 * index) as i16);
                set(func, 56, 25u16); // HRESULT
            }
            f.server_table = [0x200, 0x10, 0x20, 0x230, 0x240].map(|v| v + code);
            f.server = [f.server_table.as_ptr() as usize, 1, 0, 0];
            f.channel_table = [0, 0x10, 0x20, 0x330, 0x340, 0x350, 0x360].map(|v| v + code);
            f.channel = [
                f.channel_table.as_ptr() as usize,
                1,
                ptr::addr_of_mut!(f.request) as usize,
                f.reply.as_mut_ptr() as usize,
                0,
                0,
            ];
            f
        }

        unsafe fn properties(code: usize) -> Box<Self> {
            let mut f = Self::new(code);
            let args = f.args.as_mut_ptr() as usize + 1;
            // WIDL Win64 [id(36),propget] HRESULT Value([out,retval] LONG *);
            //             [id(36),propput] HRESULT Value([in] LONG);
            for (slot, kind) in [(5, 2u32), (6, 4u32)] {
                set(f.info[slot], 0, 36i32);
                set(f.info[slot], 28, kind);
                set(f.info[slot], 36, 1i16);
            }
            set(f.info[5], 16, args + 32);
            set(args, 32 + 24, 10u16);
            set(args, 8, 3u16);
            set(args, 24, 1u16);
            f.server_table[3] = code + 0x280;
            f.server_table[4] = code + 0x290;
            f
        }

        unsafe fn create_stub(&mut self, info: *mut u8) -> *mut u8 {
            let server = self.server.as_mut_ptr().cast();
            let mut stub = ptr::null_mut();
            assert_eq!(rpc::CreateStubFromTypeInfo(info, IID.as_ptr(), server, &mut stub), S_OK);
            stub
        }

        unsafe fn connect(&mut self, info: *mut u8) -> (*mut u8, *mut u8, *mut u8) {
            let stub = self.create_stub(info);
            let mut proxy = ptr::null_mut();
            let mut iface = ptr::null_mut();
            assert_eq!(
                rpc::CreateProxyFromTypeInfo(info, ptr::null_mut(), IID.as_ptr(), &mut proxy, &mut iface),
                S_OK
            );
            self.channel[4] = stub as usize;
            type Connect = unsafe extern "win64" fn(*mut u8, *mut u8) -> i32;
            let connect = std::mem::transmute::<usize, Connect>(method(proxy as usize, 3).unwrap());
            assert_eq!(connect(proxy, self.channel.as_mut_ptr().cast()), S_OK);
            (stub, proxy, iface)
        }

        fn balanced(&self, descriptors: usize, parents: usize, libraries: usize) {
            for (object, count) in [
                (&self.info, descriptors),
                (&self.parent, parents),
                (&self.library, libraries),
            ] {
                assert_eq!((object[1], object[7], object[8]), (1, 0, count));
            }
        }
    }

    type Entry = unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> isize;

    unsafe fn entry(iface: *mut u8, slot: usize) -> Entry {
        let address = method(iface as usize, slot).unwrap();
        assert_eq!(stubless::method(slot), Some(address));
        std::mem::transmute::<usize, Entry>(address)
    }

    unsafe fn callback(target: u64, this: u64, b: u64, c: u64, d: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
        let address = this as usize;
        let field = |i: usize| read::<usize>(address, i * 8).unwrap();
        let code = target & 4095;
        match code {
            0x10 | 0x20 => {
                let refs = if code == 0x10 { field(1) + 1 } else { field(1) - 1 };
                set(address, 8, refs);
                refs as u64
            }
            0x30 | 0x50 | 0x170 => {
                assert_eq!((field(1), field(7)), (2, 0));
                if code == 0x50 && b == 1 && field(9) == 1 {
                    return E_FAIL as u64;
                }
                let (out, value) = if code == 0x50 {
                    (c, field(5 + b as usize))
                } else {
                    (b, field(2))
                };
                set(out as usize, 0, value);
                if code == 0x50 {
                    match field(9) {
                        2 => set(field(0), 20 * 8, (target & !4095) + 0x250),
                        3 => set(address, 0, 0usize),
                        _ => {}
                    }
                }
                set(address, 56, value);
                0
            }
            0x130 | 0x140 | 0x1c0 => {
                assert_eq!(field(7), b as usize);
                set(address, 56, 0usize);
                set(address, 64, field(8) + 1);
                0
            }
            0x80 => {
                assert_eq!(b, 0);
                set(c as usize, 0, 0x8abcu32);
                0
            }
            0xe0 | 0x120 => {
                let (out, object) = if code == 0xe0 {
                    assert_eq!(b, 0x8abc);
                    (c, field(3))
                } else {
                    set(c as usize, 0, 9u32);
                    (b, field(4))
                };
                assert_eq!(read::<usize>(object, 8), Ok(1));
                set(object, 8, 2usize);
                set(out as usize, 0, object);
                0
            }
            0x200 => {
                assert_eq!(read::<Uuid>(b as usize, 0), Ok(IID));
                if field(3) == 1 {
                    return E_NOINTERFACE as u64;
                }
                if field(3) == 2 {
                    set(b as usize, 0, IID_UNKNOWN);
                }
                if field(3) > 2 {
                    let stub = field(3) as *mut u8;
                    assert_eq!(release(stub), 0);
                    assert_eq!(crate::heap::size(stub.cast()), Some(STUB_BYTES));
                    assert_eq!(read::<Uuid>(b as usize, 0), Ok(IID));
                }
                set(c as usize, 0, address);
                set(address, 8, field(1) + 1);
                0
            }
            0x230 | 0x240 => {
                assert_eq!((field(1), b), (3, 0x7654_3210));
                if field(3) > 2 {
                    let stub = field(3) as *mut u8;
                    assert_eq!(release(stub), 0);
                    assert_eq!(crate::heap::size(stub.cast()), Some(STUB_BYTES));
                    assert_eq!(field(1), 2);
                }
                set(address, 16, field(2) + 1);
                if code == 0x230 {
                    assert_eq!(read::<i32>(c as usize, 0), Ok(-77));
                    assert_eq!(read::<u64>(d as usize, 0), Ok(0));
                    set(c as usize, 0, -99i32);
                    set(d as usize, 0, F_RESULT);
                    1
                } else {
                    E_FAIL as u64
                }
            }
            0x260 => {
                assert_eq!((field(1), b, c, d), (3, 0, 0, 0));
                set(address, 16, field(2) + 1);
                E_FAIL as u64
            }
            0x270 => {
                let stub = field(3) as *mut u8;
                assert_eq!(release(stub), 0);
                assert_eq!(crate::heap::size(stub.cast()), Some(STUB_BYTES));
                assert_eq!(field(1), 2); // Release deferred until AddRef returns
                set(address, 8, 3usize);
                3
            }
            0x280 => {
                assert_eq!(read::<u32>(b as usize, 0), Ok(0));
                set(b as usize, 0, field(2) as u32);
                0
            }
            0x290 => {
                set(address, 16, b as u32 as usize);
                0
            }
            0x330 => {
                let msg = b as usize;
                let (buffer, expected) = match read::<u32>(msg, 28).unwrap() {
                    0x8003 if field(2) == 0 => (0, 0),
                    0x8003 => (field(2), 8),
                    0x8004 if field(2) == 0 => (0, 0),
                    0x8004 => (field(2), 4),
                    3 if field(2) == 0 => (field(3), 8),
                    3 => (field(3), 20),
                    4 => (field(3), 4),
                    _ => unreachable!(),
                };
                assert_eq!(read::<u32>(msg, 24), Ok(expected));
                assert_eq!(read::<Uuid>(c as usize, 0), Ok(IID));
                set(msg, 16, buffer);
                0
            }
            0x340 => {
                let msg = b as usize;
                set(msg, 28, read::<u32>(msg, 28).unwrap() & 0x7fff);
                set(c as usize, 0, 0u32);
                rpc::CStdStubBuffer_Invoke(field(4) as *mut _, msg as *mut _, address as *mut _) as u64
            }
            0x350 => {
                set(address, 40, field(5) + 1);
                0
            }
            0x360 => {
                set(b as usize, 0, 3u32);
                set(c as usize, 0, 0usize);
                0
            }
            _ => panic!("unexpected type-library callback {code:#x}"),
        }
    }

    #[test]
    fn generated_metadata_outlives_descriptors_and_roundtrips_both_vtable_slots() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            let mut f = Fixture::new(guest.code);
            let info = f.info.as_mut_ptr().cast();
            let (stub, proxy, iface) = f.connect(info);
            f.balanced(6, 2, 2);
            f.functions.fill([0; 12]);
            f.args.fill(0);
            f.attr.fill(0);
            let stub_data = retain(stub as usize).unwrap().unwrap().image.base;
            let proxy_data = read::<usize>(proxy as usize, 24).unwrap();
            assert_ne!(stub_data, proxy_data);
            let mut left = -77i32;
            let mut right = u64::MAX;
            assert_eq!(
                entry(iface, 3)(
                    iface as u64,
                    0x7654_3210,
                    ptr::addr_of_mut!(left) as u64,
                    ptr::addr_of_mut!(right) as u64,
                    0,
                    0,
                    0,
                    0
                ),
                1
            );
            assert_eq!((left, right), (-99, F_RESULT));
            let second = entry(iface, 4);
            let run = || second(iface as u64, 0x7654_3210, 0, 0, 0, 0, 0, 0) as i32;
            assert_eq!(run(), E_FAIL); // application result
            for (data, frees) in [(proxy_data, 2), (stub_data, 3)] {
                let version = data + offset_of!(Layout, desc) + 76;
                set(version, 0, 0x50003u32);
                assert_eq!(run(), rpc::NdrProxyErrorHandler(BAD as u32));
                set(version, 0, 0x50002u32);
                assert_eq!((f.server[2], f.channel[5]), (2, frees));
            }
            assert_eq!(rpc::IUnknown_Release_Proxy(iface), 1);
            assert_eq!(call_method(proxy as usize, 2, 0, 0), Ok(0));
            assert_eq!(release(stub), 0);
            assert_eq!((f.server[1], f.channel[1]), (1, 1));
            assert_eq!(crate::heap::size(proxy_data as *mut _), None);
            assert_eq!(crate::heap::size(stub_data as *mut _), None);
            assert!(retain(stub as usize).unwrap().is_none());
        }
    }

    #[test]
    fn scalar_property_accessors_share_the_member_id_and_roundtrip_at_distinct_slots() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            let mut f = Fixture::properties(guest.code);
            let info = f.info.as_mut_ptr().cast();
            let (stub, proxy, iface) = f.connect(info);
            f.balanced(6, 2, 2);
            let getter = entry(iface, 3);
            let setter = entry(iface, 4);
            let value = -0x3142_5867i32;
            assert_eq!(setter(iface as u64, value as u64, 0, 0, 0, 0, 0, 0), 0);
            assert_eq!(f.server[2] as i32, value);
            f.channel[2] = 0;
            let mut bytes = [0x5au8; 6];
            let out = bytes.as_mut_ptr().add(1) as usize;
            assert_eq!(getter(iface as u64, out as u64, 0, 0, 0, 0, 0, 0), 0);
            assert_eq!(read::<i32>(out, 0), Ok(value));
            assert_eq!((bytes[0], bytes[5]), (0x5a, 0x5a));
            assert_eq!(
                getter(iface as u64, 0, 0, 0, 0, 0, 0, 0) as i32,
                rpc::NdrProxyErrorHandler(1780)
            );
            assert_eq!(f.channel[5], 2);
            assert_eq!(rpc::IUnknown_Release_Proxy(iface), 1);
            assert_eq!(call_method(proxy as usize, 2, 0, 0), Ok(0));
            assert_eq!(release(stub), 0);
            assert_eq!((f.server[1], f.channel[1]), (1, 1));
        }
    }

    #[test]
    fn ambiguous_or_indexed_properties_fail_before_publishing_a_stub() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            for mode in 0..12 {
                let mut f = Fixture::properties(guest.code);
                let get = f.info[5];
                let put = f.info[6];
                let args = f.args.as_mut_ptr() as usize + 1;
                match mode {
                    0 => set(get, 36, 2i16),         // indexed
                    1 => set(get, 28, 3u32),         // ambiguous INVOKEKIND
                    2 => set(get, 0, -1i32),         // MEMBERID_NIL
                    3 => set(args, 32 + 24, 2u16),   // missing retval
                    4 => set(args, 32 + 16, 1usize), // unexpected PARAMDESCEX
                    5 => set(put, 28, 8u32),         // propputref
                    6 => set(put, 38, 1i16),         // optional
                    7 => set(args, 24, 0u16),        // implicit direction
                    8 => set(args, 24, 3u16),        // in/out
                    9 => set(args, 8, 19u16),        // ULONG setter, LONG getter
                    10 => set(put, 28, 1u32),        // method reuses property ID
                    _ => {
                        // duplicate getter
                        set(put, 28, 2u32);
                        set(put, 16, args + 32);
                    }
                }
                let mut stub = 1usize as *mut u8;
                let result = rpc::CreateStubFromTypeInfo(
                    f.info.as_mut_ptr().cast(),
                    IID.as_ptr(),
                    f.server.as_mut_ptr().cast(),
                    &mut stub,
                );
                assert_eq!(result, if mode < 9 { E_NOTIMPL } else { E_INVALIDARG }, "mode {mode}");
                assert!(stub.is_null());
                assert_eq!(f.server[1], 1);
                f.balanced(if mode < 5 { 2 } else { 3 }, 1, 1);
            }
        }
    }

    #[test]
    fn parameterless_hresult_method_accepts_empty_channel_request() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            let mut f = Fixture::new(guest.code);
            let info = f.info.as_mut_ptr().cast();
            set(f.info[6], 16, 0usize); // no ELEMDESC array
            set(f.info[6], 36, 0i16);
            f.server_table[4] = guest.code + 0x260;
            f.channel[2] = 0; // the channel returns NULL for the empty request
            let (stub, proxy, iface) = f.connect(info);
            f.balanced(6, 2, 2);
            // Extra contents of the caller's registers do not become parameters.
            let result = entry(iface, 4)(iface as u64, 1, 2, 3, 4, 5, 6, 7);
            assert_eq!(result as i32, E_FAIL);
            assert_eq!((f.server[2], f.channel[5]), (1, 1));
            assert_eq!(rpc::IUnknown_Release_Proxy(iface), 1);
            assert_eq!(call_method(proxy as usize, 2, 0, 0), Ok(0));
            assert_eq!(release(stub), 0);
            assert_eq!((f.server[1], f.channel[1]), (1, 1));
        }
    }

    #[test]
    fn typeinfo_rejects_invalid_signatures_and_balances_every_descriptor_on_error() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            for mode in 0..12 {
                let mut f = Fixture::new(guest.code);
                let mut allocated = ptr::null_mut();
                let args = f.args.as_mut_ptr() as usize + 1;
                let (error, releases) = match mode {
                    0 => {
                        set(f.info[2], 54, 32u16);
                        (E_INVALIDARG, (1, 0, 0))
                    }
                    1 => {
                        set(f.library[2], 20, 1u32);
                        (E_NOTIMPL, (1, 0, 1))
                    }
                    2 => {
                        set(f.parent[2], 0, IID);
                        (E_NOTIMPL, (1, 1, 1))
                    }
                    3 => {
                        set(f.info[5], 40, 32i16);
                        (E_INVALIDARG, (2, 1, 1))
                    }
                    4 => {
                        set(args, 8, 5u16);
                        (E_NOTIMPL, (2, 1, 1))
                    } // FP by value
                    5 => {
                        set(args, 32, 0usize);
                        (E_INVALIDARG, (2, 1, 1))
                    }
                    6 => {
                        f.info[9] = 1;
                        (E_FAIL, (2, 1, 1))
                    } // GetFuncDesc(1)
                    7 => {
                        f.info_table[20] = f.info[5];
                        (E_INVALIDARG, (1, 1, 1))
                    }
                    8 => {
                        set(f.info[2], 0, IID_UNKNOWN);
                        (E_NOINTERFACE, (1, 0, 0))
                    }
                    9 | 10 => {
                        // GetFuncDesc changes the ReleaseFuncDesc slot
                        // or removes the entire vtable before returning.
                        f.info[9] = mode - 7;
                        (E_INVALIDARG, (2, 1, 1))
                    }
                    _ => {
                        allocated = crate::heap::alloc(95, true);
                        assert!(!allocated.is_null());
                        ptr::copy_nonoverlapping(args as *const u8, allocated.cast(), 95);
                        set(f.info[5], 16, allocated as usize);
                        (E_INVALIDARG, (2, 1, 1))
                    }
                };
                let mut proxy = 1usize as *mut u8;
                let mut iface = proxy;
                assert_eq!(
                    rpc::CreateProxyFromTypeInfo(
                        f.info.as_mut_ptr().cast(),
                        ptr::null_mut(),
                        IID.as_ptr(),
                        &mut proxy,
                        &mut iface
                    ),
                    error,
                    "mode {mode}"
                );
                assert!(proxy.is_null() && iface.is_null());
                f.balanced(releases.0, releases.1, releases.2);
                if !allocated.is_null() {
                    assert!(crate::heap::free(allocated));
                }
            }
        }
    }

    #[test]
    fn typeinfo_server_query_failure_and_reentry_balance_object_ownership() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            for mode in 1..=3 {
                let mut f = Fixture::new(guest.code);
                f.server[3] = if mode == 2 { 2 } else { 1 };
                if mode == 3 {
                    f.server_table[4] = f.info[2]; // data is not a fallback method
                }
                let mut stub = 1usize as *mut u8;
                let result = rpc::CreateStubFromTypeInfo(
                    f.info.as_mut_ptr().cast(),
                    IID.as_ptr(),
                    f.server.as_mut_ptr().cast(),
                    &mut stub,
                );
                f.balanced(3, 1, 1);
                match mode {
                    1 => {
                        assert_eq!((result, f.server[1]), (S_OK, 2));
                        assert_eq!(rpc::CStdStubBuffer_AddRef(stub), 2);
                        assert_eq!(release(stub), 1);
                        assert_eq!(release(stub), 0);
                    }
                    2 => assert_eq!(result, E_INVALIDARG),
                    _ => assert_eq!(result, E_NOINTERFACE),
                }
                assert_eq!(f.server[1], 1);
                assert!(mode == 1 || stub.is_null());
            }
        }
    }

    #[test]
    fn generated_stub_tracks_the_actual_server_across_reconnect_and_slot_changes() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            let mut f = Fixture::new(guest.code);
            let info = f.info.as_mut_ptr().cast();
            let stub = f.create_stub(info);
            let mut next = [f.server[0], 1, 0, 0];
            let server = next.as_mut_ptr().cast();
            assert_eq!(rpc::CStdStubBuffer_Connect(stub, server), S_OK);
            assert_eq!((f.server[1], next[1]), (1, 2));
            let mut out = ptr::null_mut();
            assert_eq!(rpc::CStdStubBuffer_DebugServerQueryInterface(stub, &mut out), S_OK);
            assert_eq!((out, next[1]), (server, 3));
            rpc::CStdStubBuffer_DebugServerRelease(stub, out);
            set(stub as usize, STUB_SERVER, f.server.as_mut_ptr() as usize);
            assert_eq!(
                rpc::CStdStubBuffer_DebugServerQueryInterface(stub, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            assert_eq!((f.server[1], next[1]), (1, 2));
            rpc::CStdStubBuffer_Disconnect(stub);
            assert_eq!((f.server[1], next[1]), (1, 1));

            // A valid IUnknown is insufficient for the generated method slots.
            let mut short = f.server_table;
            short[4] = f.info[2];
            next[0] = short.as_ptr() as usize;
            assert_eq!(rpc::CStdStubBuffer_Connect(stub, server), E_POINTER);
            assert_eq!(next[1], 1);
            assert_eq!(read::<usize>(stub as usize, STUB_SERVER), Ok(0));
            assert_eq!(rpc::CStdStubBuffer_Connect(stub, f.server.as_mut_ptr().cast()), S_OK);
            assert_eq!(release(stub), 0);
            assert_eq!((f.server[1], next[1]), (1, 1));
        }
    }

    #[test]
    fn final_release_during_query_or_addref_cannot_publish_a_retired_stub() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            for reconnect in [false, true] {
                let mut f = Fixture::new(guest.code);
                let info = f.info.as_mut_ptr().cast();
                let stub = f.create_stub(info);
                if reconnect {
                    let mut next = [f.server[0], 1, 0, stub as usize];
                    assert_eq!(rpc::CStdStubBuffer_Connect(stub, next.as_mut_ptr().cast()), E_POINTER);
                    assert_eq!(next[1], 1);
                } else {
                    f.server_table[1] = guest.code + 0x270;
                    f.server[3] = stub as usize;
                    let mut out = stub;
                    assert_eq!(
                        rpc::CStdStubBuffer_DebugServerQueryInterface(stub, &mut out),
                        E_INVALIDARG
                    );
                    assert!(out.is_null());
                }
                assert_eq!(f.server[1], 1);
                assert!(owner(stub as usize).is_none());
                assert_eq!(crate::heap::size(stub.cast()), None);
            }
        }
    }

    #[test]
    fn final_release_during_invoke_keeps_the_stub_alive_until_dispatch_returns() {
        unsafe {
            let guest = Guest::with_dispatcher(callback);
            let mut f = Fixture::new(guest.code);
            let info = f.info.as_mut_ptr().cast();
            let stub = f.create_stub(info);
            f.server[3] = stub as usize;
            f.request = 0x7654_3210;
            let mut message = [0u64; 10];
            let msg = message.as_mut_ptr() as usize;
            set(msg, 8, 0x10u32);
            set(msg, 16, f.channel[2]);
            set(msg, 24, [4u32, 4]);
            assert_eq!(
                rpc::CStdStubBuffer_Invoke(stub, msg as *mut u8, f.channel.as_mut_ptr().cast()),
                rpc::NdrProxyErrorHandler(BAD as u32)
            );
            assert_eq!((f.server[1], f.server[2], f.channel[5]), (1, 1, 0));
            assert!(retain(stub as usize).unwrap().is_none());
            assert_eq!(crate::heap::size(stub.cast()), None);
        }
    }
}
