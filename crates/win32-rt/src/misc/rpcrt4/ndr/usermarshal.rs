//! Local NDR32 FC_USER_MARSHAL dispatch. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_marshall.c (Copyright 2002 Greg Turner, 2003-2006
//! CodeWeavers), include/rpcndr.h (Copyright 2000 Francois Gouget), and
//! include/ndrtypes.h (Copyright 2006 Robert Shearman for CodeWeavers).
//! Local handle tags follow dlls/combase/usrmarshal.c, dlls/ole32/usrmarshal.c
//! and include/wtypes.idl, Copyright 2005 Robert Shearman and 2009 Huw Davies.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::super::{builtin_thunk, guest_callback};
use super::stub::{access, allocate, set, window};
use super::{ptr, read, Result, BAD, LIMIT, UNSUPPORTED};
use crate::misc::combase::bitmap as gdi;
use crate::misc::ole32::marshal::{self as storage, NdrStorageType};
use crate::misc::oleaut32::marshal::{ndr_user_marshal, NdrAutomationType, WireResult};
use crate::misc::{combase as com, oleaut32 as ole};

// Win64 MIDL_STUB_MESSAGE and MIDL_STUB_DESC fields.
const BUFFER: usize = 8;
const LENGTH: usize = 40;
const MEMORY_SIZE: usize = 44;
const IGNORE_POINTERS: usize = 80;
const POINTER_MARK: usize = 88;
const STUB_DESC: usize = 168;
const POINTER_LENGTH: usize = 188;
const DEST_CONTEXT: usize = 196;
const QUADRUPLES: usize = 104;
const DIFFERENT_MACHINE: u16 = 2;
const IN_PROCESS: u16 = 3;
const WDT_INPROC_CALL: u32 = 0x4874_6457;
const WDT_REMOTE_CALL: u32 = 0x5274_6457;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Format {
    address: usize,
    pointer: bool,
    align: usize,
    index: usize,
    native: usize,
    fixed: usize,
}

impl Format {
    unsafe fn parse(address: usize) -> Result<Self> {
        // Only the first eight bytes are used by the callback routines.
        // The relative offset following them describes the transmitted type.
        let [fc, flags, i, j, m, n, a, b] = read::<[u8; 8]>(address, 0)?;
        if fc != 0xb4 {
            return Err(1766); // RPC_S_INTERNAL_ERROR
        }
        let align = usize::from(flags & 15) + 1;
        let native = usize::from(u16::from_le_bytes([m, n]));
        if !matches!(align, 1 | 2 | 4 | 8) || flags & 0xc0 == 0xc0 || native == 0 {
            return Err(BAD);
        }
        if flags & 0x30 != 0 {
            return Err(UNSUPPORTED); // Includes the JIT-only USER_MARSHAL_IID.
        }
        let pointer = flags & 0xc0 != 0; // USER_MARSHAL_UNIQUE or USER_MARSHAL_REF
        Ok(Self {
            address,
            pointer,
            align: if pointer { 8 } else { align },
            index: usize::from(u16::from_le_bytes([i, j])),
            native,
            fixed: usize::from(u16::from_le_bytes([a, b])),
        })
    }

    unsafe fn entry(self, stub: usize, op: Op) -> Result<usize> {
        let desc = read::<usize>(stub, STUB_DESC)?;
        let table = read::<usize>(desc, QUADRUPLES)?;
        // MIDL uses an unsigned 16-bit index into an array of four pointers.
        read(table, (4 * self.index + op as usize) * size_of::<usize>())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Op {
    Size,
    Marshal,
    Unmarshal,
    Free,
}

// The first argument points to Flags, but NdrGetUserMarshalInfo reads the
// complete USER_MARSHAL_CB around it. Use integers for guest-mutable fields.
#[repr(C)]
struct UserMarshalCb {
    flags: u32,
    padding: u32,
    stub: usize,
    reserve: usize,
    signature: u32,
    kind: u32,
    format: usize,
    type_format: usize,
}

const _: () = assert!(size_of::<UserMarshalCb>() == 48);
const _: () = assert!(std::mem::offset_of!(UserMarshalCb, signature) == 24);

// Imported builtins are host code. Accept only a known function in its own
// slot, with its actual ABI and presented type. Never cast a table entry to a
// host function pointer. Guest PE functions and import thunks use call_guest8.
struct Routines<T> {
    names: [&'static str; 4],
    size: unsafe extern "win64" fn(*const u32, u32, *const T) -> u32,
    marshal: unsafe extern "win64" fn(*const u32, *mut u8, *const T) -> *mut u8,
    unmarshal: unsafe extern "win64" fn(*const u32, *mut u8, *mut T) -> *mut u8,
    free: unsafe extern "win64" fn(*const u32, *mut T),
}

impl<T> Routines<T> {
    fn address(&self, op: Op) -> usize {
        match op {
            Op::Size => self.size as *const () as usize,
            Op::Marshal => self.marshal as *const () as usize,
            Op::Unmarshal => self.unmarshal as *const () as usize,
            Op::Free => self.free as *const () as usize,
        }
    }

    unsafe fn call(&self, op: Op, flags: *mut u32, start: usize, memory: usize) -> usize {
        match op {
            Op::Size => (self.size)(flags, start as u32, memory as *const T) as usize,
            Op::Marshal => (self.marshal)(flags, start as *mut u8, memory as *const T) as usize,
            Op::Unmarshal => (self.unmarshal)(flags, start as *mut u8, memory as *mut T) as usize,
            Op::Free => {
                (self.free)(flags, memory as *mut T);
                0
            }
        }
    }
}

macro_rules! routines {
    ($module:ident, $size:ident, $write:ident, $read:ident, $free:ident) => {
        Routines {
            names: [
                stringify!($size),
                stringify!($write),
                stringify!($read),
                stringify!($free),
            ],
            size: $module::$size,
            marshal: $module::$write,
            unmarshal: $module::$read,
            free: $module::$free,
        }
    };
}

static BSTR: Routines<*mut u16> = routines!(ole, BSTR_UserSize, BSTR_UserMarshal, BSTR_UserUnmarshal, BSTR_UserFree);
static VARIANT: Routines<u8> = routines!(
    ole,
    VARIANT_UserSize,
    VARIANT_UserMarshal,
    VARIANT_UserUnmarshal,
    VARIANT_UserFree
);
static SAFEARRAY: Routines<*mut u8> = routines!(
    ole,
    LPSAFEARRAY_UserSize,
    LPSAFEARRAY_UserMarshal,
    LPSAFEARRAY_UserUnmarshal,
    LPSAFEARRAY_UserFree
);
static CLIPFORMAT: Routines<u16> = routines!(
    com,
    CLIPFORMAT_UserSize,
    CLIPFORMAT_UserMarshal,
    CLIPFORMAT_UserUnmarshal,
    CLIPFORMAT_UserFree
);
static HGLOBAL: Routines<crate::types::HANDLE> = routines!(
    com,
    HGLOBAL_UserSize,
    HGLOBAL_UserMarshal,
    HGLOBAL_UserUnmarshal,
    HGLOBAL_UserFree
);

static HBITMAP: Routines<usize> = routines!(
    com,
    HBITMAP_UserSize,
    HBITMAP_UserMarshal,
    HBITMAP_UserUnmarshal,
    HBITMAP_UserFree
);
static HPALETTE: Routines<usize> = routines!(
    com,
    HPALETTE_UserSize,
    HPALETTE_UserMarshal,
    HPALETTE_UserUnmarshal,
    HPALETTE_UserFree
);
static HENHMETAFILE: Routines<usize> = routines!(
    storage,
    HENHMETAFILE_UserSize,
    HENHMETAFILE_UserMarshal,
    HENHMETAFILE_UserUnmarshal,
    HENHMETAFILE_UserFree
);
static HMETAFILE: Routines<usize> = routines!(
    storage,
    HMETAFILE_UserSize,
    HMETAFILE_UserMarshal,
    HMETAFILE_UserUnmarshal,
    HMETAFILE_UserFree
);
static HMETAFILEPICT: Routines<usize> = routines!(
    storage,
    HMETAFILEPICT_UserSize,
    HMETAFILEPICT_UserMarshal,
    HMETAFILEPICT_UserUnmarshal,
    HMETAFILEPICT_UserFree
);
static SNB: Routines<*mut *mut u16> =
    routines!(storage, SNB_UserSize, SNB_UserMarshal, SNB_UserUnmarshal, SNB_UserFree);
static STGMEDIUM: Routines<u8> = routines!(
    storage,
    STGMEDIUM_UserSize,
    STGMEDIUM_UserMarshal,
    STGMEDIUM_UserUnmarshal,
    STGMEDIUM_UserFree
);

// OLE storage and GDI resources share the in-process borrowing rules.
// The checked codecs take remaining bytes after DWORD alignment.
struct Resource {
    size: unsafe fn(u32, usize) -> WireResult<usize>,
    wire_size: unsafe fn(u32, *const u8, usize) -> WireResult<usize>,
    marshal: unsafe fn(u32, *mut u8, usize, usize) -> WireResult<usize>,
    unmarshal: unsafe fn(u32, *const u8, usize) -> WireResult<(usize, usize)>,
    free: unsafe fn(u32, usize) -> WireResult<()>,
}

static GLOBAL: Resource = Resource {
    size: storage::global_size,
    wire_size: storage::global_wire_size,
    marshal: storage::global_marshal,
    unmarshal: storage::global_unmarshal,
    free: storage::global_free,
};
static BITMAP: Resource = Resource {
    size: gdi::bitmap_size,
    wire_size: gdi::bitmap_wire_size,
    marshal: gdi::bitmap_marshal,
    unmarshal: gdi::bitmap_unmarshal,
    free: gdi::bitmap_free,
};
static PALETTE: Resource = Resource {
    size: gdi::palette_size,
    wire_size: gdi::palette_wire_size,
    marshal: gdi::palette_marshal,
    unmarshal: gdi::palette_unmarshal,
    free: gdi::palette_free,
};

// A METAFILEPICT is a movable block with signed dimensions and a nested
// HMETAFILE. Select the matching layout for all five operations together.
macro_rules! metafile {
    ($kind:ident) => {{
        use storage::MetafileKind::$kind;
        Resource {
            size: |f, h| unsafe { storage::metafile_size($kind, f, h) },
            wire_size: |f, p, n| unsafe { storage::metafile_wire_size($kind, f, p, n) },
            marshal: |f, p, n, h| unsafe { storage::metafile_marshal($kind, f, p, n, h) },
            unmarshal: |f, p, n| unsafe { storage::metafile_unmarshal($kind, f, p, n) },
            free: |f, h| unsafe { storage::metafile_free($kind, f, h) },
        }
    }};
}
static METAFILE: Resource = metafile!(Classic);
static METAFILE_PICT: Resource = metafile!(Picture);
static ENH_METAFILE: Resource = metafile!(Enhanced);

#[rustfmt::skip]
static HANDLES: &[Routines<usize>] = &[
    routines!(com, HACCEL_UserSize, HACCEL_UserMarshal, HACCEL_UserUnmarshal, HACCEL_UserFree),
    routines!(com, HBRUSH_UserSize, HBRUSH_UserMarshal, HBRUSH_UserUnmarshal, HBRUSH_UserFree),
    routines!(com, HDC_UserSize, HDC_UserMarshal, HDC_UserUnmarshal, HDC_UserFree),
    routines!(com, HICON_UserSize, HICON_UserMarshal, HICON_UserUnmarshal, HICON_UserFree),
    routines!(com, HMENU_UserSize, HMENU_UserMarshal, HMENU_UserUnmarshal, HMENU_UserFree),
    routines!(com, HWND_UserSize, HWND_UserMarshal, HWND_UserUnmarshal, HWND_UserFree),
];

enum Target {
    Guest,
    Bstr,
    ClipFormat,
    Resource(&'static Resource),
    Storage(NdrStorageType),
    Automation(NdrAutomationType),
    Handle(&'static Routines<usize>),
}

impl Target {
    fn builtin(native: usize, op: Op, matches: impl Fn(usize, &str) -> bool) -> Option<Self> {
        // Identical release functions can share one address. Require the
        // correct presented width even for a borrowed value's free slot.
        let i = op as usize;
        match native {
            2 if matches(CLIPFORMAT.address(op), CLIPFORMAT.names[i]) => Some(Self::ClipFormat),
            24 if matches(VARIANT.address(op), VARIANT.names[i]) => Some(Self::Automation(NdrAutomationType::Variant)),
            8 if matches(BSTR.address(op), BSTR.names[i]) => Some(Self::Bstr),
            8 if matches(SAFEARRAY.address(op), SAFEARRAY.names[i]) => {
                Some(Self::Automation(NdrAutomationType::SafeArray))
            }
            24 if matches(STGMEDIUM.address(op), STGMEDIUM.names[i]) => Some(Self::Storage(NdrStorageType::StgMedium)),
            8 if matches(SNB.address(op), SNB.names[i]) => Some(Self::Storage(NdrStorageType::Snb)),
            8 if matches(HGLOBAL.address(op), HGLOBAL.names[i]) => Some(Self::Resource(&GLOBAL)),
            8 if matches(HBITMAP.address(op), HBITMAP.names[i]) => Some(Self::Resource(&BITMAP)),
            8 if matches(HPALETTE.address(op), HPALETTE.names[i]) => Some(Self::Resource(&PALETTE)),
            8 if matches(HENHMETAFILE.address(op), HENHMETAFILE.names[i]) => Some(Self::Resource(&ENH_METAFILE)),
            8 if matches(HMETAFILE.address(op), HMETAFILE.names[i]) => Some(Self::Resource(&METAFILE)),
            8 if matches(HMETAFILEPICT.address(op), HMETAFILEPICT.names[i]) => Some(Self::Resource(&METAFILE_PICT)),
            8 => HANDLES
                .iter()
                .find(|r| matches(r.address(op), r.names[i]))
                .map(Self::Handle),
            _ => None,
        }
    }

    fn resolve(address: usize, native: usize, op: Op) -> Result<Self> {
        if address == 0 {
            return Err(BAD);
        }
        if let Some(target) = Self::builtin(native, op, |entry, _| entry == address) {
            return Ok(target);
        }
        // GetProcAddress returns a thunk inside a synthetic PE image.
        // Identify it by module and exact slot. Such an address must
        // never enter the guest dispatcher as ordinary x64 code.
        if let Some(loader) = crate::try_loader() {
            if let Some(module) = loader
                .module_from_address(address)
                .filter(|&m| loader.is_builtin_module(m))
            {
                let dll = ["oleaut32.dll", "combase.dll", "ole32.dll"]
                    .into_iter()
                    .find(|&dll| loader.get_module_handle(Some(dll)) == Some(module))
                    .ok_or(BAD)?;
                return Self::builtin(native, op, |_, name| builtin_thunk(dll, name) == Some(address)).ok_or(BAD);
            }
        }
        if guest_callback(address) {
            return Ok(Self::Guest);
        }
        // LLVM can emit separate copies of a function in different codegen
        // units. For that case accept the compiled-in catalog's address for
        // the exact slot. Runtime registrations and overrides are excluded.
        crate::builtin_dlls()
            .iter()
            .filter(|d| matches!(d.name, "combase.dll" | "ole32.dll" | "oleaut32.dll"))
            .flat_map(|d| d.exports)
            .filter(|e| e.ptr.0 as usize == address)
            .find_map(|e| Self::builtin(native, op, |_, name| e.name == name))
            .ok_or(BAD)
    }
}

struct Callback {
    address: usize,
    target: Target,
    op: Op,
    cb: UserMarshalCb,
}

impl Callback {
    unsafe fn resolve(stub: usize, fmt: Format, op: Op) -> Result<Self> {
        let address = fmt.entry(stub, op)?;
        let target = Target::resolve(address, fmt.native, op)?;
        let message = read::<usize>(stub, 0)?;
        let representation = read::<u32>(message, 8)?;
        let context = read::<u32>(stub, DEST_CONTEXT)?;
        if matches!(target, Target::Resource(_)) && context as u16 > 4 {
            return Err(UNSUPPORTED);
        }
        Ok(Self {
            address,
            target,
            op,
            cb: UserMarshalCb {
                flags: (representation << 16) | (context & 0xffff),
                padding: 0,
                stub,
                reserve: 0,
                signature: 0x5553_5243, // USER_MARSHAL_CB_SIGNATURE
                kind: op as u32,
                format: fmt.address,
                type_format: 0,
            },
        })
    }

    // Validate the presented object, including the prefix of an input BSTR.
    // A callback replacing or freeing a BSTR must own its old allocation.
    unsafe fn object(&self, fmt: Format, memory: usize) -> Result<usize> {
        let replacing = matches!(self.op, Op::Free | Op::Unmarshal);
        access(memory, fmt.native, replacing)?;
        if matches!(self.target, Target::ClipFormat)
            && !replacing
            && self.cb.flags as u16 == DIFFERENT_MACHINE
            && read::<u16>(memory, 0)? >= 0xc000
        {
            return Err(UNSUPPORTED); // Requires a registered name on the wire.
        }
        if let Target::Resource(codec) = self.target {
            // The free routine checks its own ownership and validity. Its
            // cleanup must not depend on the payload fitting a wire buffer.
            if self.op == Op::Free {
                return Ok(0);
            }
            let value = read::<usize>(memory, 0)?;
            if self.op == Op::Unmarshal {
                if value != 0 && self.cb.flags as u16 != IN_PROCESS {
                    // Do not overwrite an owned block without knowing its
                    // provenance. Borrowed in-process slots can be reused.
                    return Err(UNSUPPORTED);
                }
                return Ok(0);
            }
            return (codec.size)(self.cb.flags, value).map_err(|code| code as i32);
        }
        if !matches!(self.target, Target::Bstr) {
            return Ok(0);
        }
        let string = read::<usize>(memory, 0)?;
        if string == 0 {
            return Ok(0);
        }
        let prefix = string.checked_sub(4).ok_or(BAD)?;
        let bytes = read::<u32>(prefix, 0)? as usize;
        let padded = bytes + (bytes & 1);
        if replacing {
            let size = crate::heap::size(prefix as *mut _).ok_or(BAD)?;
            let end = prefix.checked_add(size).ok_or(BAD)?;
            if size < 6 + padded || (memory < end && prefix < memory.checked_add(8).ok_or(BAD)?) {
                return Err(BAD);
            }
        } else if padded > LIMIT {
            return Err(BAD);
        } else if matches!(self.op, Op::Marshal) {
            access(string, padded, false)?;
        }
        Ok(padded)
    }

    // Builtins probe host pages, but only this layer knows the actual end of
    // an RPC buffer. Check the complete native payload before calling them.
    unsafe fn expected_end(&self, start: usize, limit: usize, payload: usize) -> Result<Option<usize>> {
        let wire = start.checked_next_multiple_of(4).ok_or(BAD)?;
        let end = |bytes: usize| wire.checked_add(bytes).filter(|&end| end <= limit).ok_or(BAD);
        let size = match self.target {
            Target::Guest | Target::Automation(_) | Target::Storage(_) => return Ok(None),
            Target::Handle(_) | Target::ClipFormat => {
                end(8)?;
                if self.op == Op::Unmarshal {
                    match read::<u32>(wire, 0)? {
                        WDT_INPROC_CALL => (),
                        WDT_REMOTE_CALL if matches!(self.target, Target::ClipFormat) => return Err(UNSUPPORTED),
                        _ => return Err(BAD),
                    }
                } else if matches!(self.target, Target::Handle(_)) && self.cb.flags as u16 == DIFFERENT_MACHINE {
                    return Err(1733); // RPC_S_INVALID_TAG
                }
                8
            }
            Target::Resource(codec) if self.op == Op::Unmarshal => {
                let available = limit.checked_sub(wire).ok_or(BAD)?;
                (codec.wire_size)(self.cb.flags, wire as *const u8, available).map_err(|code| code as i32)?
            }
            Target::Resource(_) => payload,
            Target::Bstr if self.op == Op::Unmarshal => {
                end(12)?;
                let [units, bytes, actual] = read::<[u32; 3]>(wire, 0)?;
                let expected = if bytes == u32::MAX { 0 } else { bytes.div_ceil(2) };
                if units != actual || units != expected || units as usize > LIMIT / 2 {
                    return Err(BAD);
                }
                12 + units as usize * 2
            }
            Target::Bstr => 12 + payload,
        };
        let next = end(size)?;
        if self.op != Op::Size {
            access(start, next - start, self.op == Op::Marshal)?;
        }
        Ok(Some(next))
    }

    unsafe fn resource(&self, codec: &Resource, start: usize, limit: usize, memory: usize) -> Result<usize> {
        let flags = self.cb.flags;
        let value = read::<usize>(memory, 0)?;
        let wire = start.checked_next_multiple_of(4).ok_or(BAD)?;
        let available = limit.checked_sub(wire).ok_or(BAD)?;
        let bytes = match self.op {
            Op::Size => (codec.size)(flags, value),
            Op::Marshal => (codec.marshal)(flags, wire as *mut u8, available, value),
            Op::Unmarshal => {
                let (bytes, received) =
                    (codec.unmarshal)(flags, wire as *const u8, available).map_err(|code| code as i32)?;
                set(memory, 0, received);
                Ok(bytes)
            }
            Op::Free => return (codec.free)(flags, value).map(|_| 0).map_err(|code| code as i32),
        }
        .map_err(|code| code as i32)?;
        wire.checked_add(bytes).filter(|&end| end <= limit).ok_or(BAD)
    }

    unsafe fn call(
        &mut self,
        fmt: Format,
        start: usize,
        memory: usize,
        limit: usize,
        expected: Option<usize>,
    ) -> Result<usize> {
        // Publishing the callback's cursor can change an aliased argument,
        // and a guest allocator can change the wire header. A host routine
        // must never use stale lengths to read or write the guest buffer.
        if let Some(end) = expected {
            if !matches!(self.target, Target::Guest | Target::Automation(_) | Target::Storage(_)) {
                let padded = self.object(fmt, memory)?;
                if self.expected_end(start, end, padded)? != Some(end) {
                    return Err(BAD);
                }
            }
        }
        let flags = ptr::from_mut(&mut self.cb).cast::<u32>();
        Ok(match self.target {
            // Use the shared checked implementation so exceptions propagate
            // to this active RPC entry, including when OLE rejects a value.
            Target::Automation(kind) => {
                ndr_user_marshal(kind, self.op as u32, flags, start, expected.unwrap_or(limit), memory)
                    .map_err(|code| code as i32)?
            }
            Target::Bstr => BSTR.call(self.op, flags, start, memory),
            Target::ClipFormat => CLIPFORMAT.call(self.op, flags, start, memory),
            Target::Resource(codec) => self.resource(codec, start, expected.unwrap_or(limit), memory)?,
            Target::Storage(kind) => {
                storage::ndr_user_marshal(kind, self.op as u32, flags, start, expected.unwrap_or(limit), memory)
                    .map_err(|code| code as i32)?
            }
            Target::Handle(r) => r.call(self.op, flags, start, memory),
            Target::Guest => {
                // A custom allocator may have reentered and unmapped code.
                if !guest_callback(self.address) {
                    return Err(BAD);
                }
                let (second, third) = if self.op == Op::Free {
                    (memory, 0)
                } else {
                    (start, memory)
                };
                let result = crate::call_guest8(self.address, flags as u64, second as u64, third as u64, 0, 0, 0, 0, 0);
                if self.op == Op::Size {
                    result as u32 as usize
                } else {
                    result as usize
                }
            }
        })
    }
}

pub(in super::super) unsafe fn buffer_size(stub: usize, memory: usize, format: usize) -> Result<()> {
    let fmt = Format::parse(format)?;
    access(stub, POINTER_LENGTH + 4, true)?;
    let previous = read::<u32>(stub, LENGTH)?;
    let mut flat = previous;
    let mut deferred = 0u32;
    if fmt.pointer {
        flat = flat
            .checked_next_multiple_of(4)
            .and_then(|n| n.checked_add(4))
            .ok_or(BAD)?;
        if read::<u32>(stub, IGNORE_POINTERS)? != 0 {
            set(stub, LENGTH, flat);
            return Ok(());
        }
        deferred = read(stub, POINTER_LENGTH)?;
    }
    let start = if deferred != 0 { deferred } else { flat };
    let start = start.checked_next_multiple_of(fmt.align as u32).ok_or(BAD)?;
    let next = if fmt.fixed != 0 {
        start.checked_add(fmt.fixed as u32).ok_or(BAD)?
    } else {
        let mut cb = Callback::resolve(stub, fmt, Op::Size)?;
        let padded = cb.object(fmt, memory)?;
        let expected = cb.expected_end(start as usize, u32::MAX as usize, padded)?;
        // The sizing callback can inspect the current length via pStubMsg.
        set(stub, LENGTH, start);
        if deferred != 0 {
            set(stub, POINTER_LENGTH, 0u32);
        }
        let result = cb.call(fmt, start as usize, memory, u32::MAX as usize, expected);
        access(stub, POINTER_LENGTH + 4, true)?;
        set(stub, LENGTH, previous);
        if deferred != 0 {
            set(stub, POINTER_LENGTH, deferred);
        }
        let next = result?;
        if next < start as usize || expected.is_some_and(|n| n != next) {
            return Err(BAD);
        }
        u32::try_from(next).map_err(|_| BAD)?
    };
    if deferred != 0 {
        set(stub, POINTER_LENGTH, next);
        set(stub, LENGTH, flat);
    } else {
        set(stub, LENGTH, next);
    }
    Ok(())
}

// A pointer contributes a 4-byte aligned "User" prefix to the flat part.
// Its body starts at an 8-byte boundary, possibly in a separate deferred
// area. Padding in the intervening flat fields must never be cleared.
#[derive(PartialEq, Eq)]
struct Wire {
    cursor: usize,
    prefix_end: usize,
    mark: usize,
    body: usize,
    limit: usize,
}

impl Wire {
    unsafe fn plan(stub: usize, fmt: Format, op: Option<Op>) -> Result<Self> {
        let writing = op == Some(Op::Marshal);
        let head = if fmt.pointer {
            window(stub, 4, 4, writing)?
        } else {
            window(stub, 1, 0, writing)?
        };
        let mark = if fmt.pointer && op.is_some() {
            access(stub, POINTER_MARK + 8, true)?;
            read::<usize>(stub, POINTER_MARK)?
        } else {
            0
        };
        let origin = if mark == 0 { head.next } else { mark };
        if origin < head.next {
            return Err(BAD);
        }
        let body = origin.checked_next_multiple_of(fmt.align).ok_or(BAD)?;
        let mut limit = head.limit;
        if op.is_some() {
            // Intersect caller-defined bounds with RPC_MESSAGE when present.
            // User callbacks observe that second range via NdrGetUserMarshalInfo.
            let rpc = read::<usize>(stub, 0)?;
            let base = read::<usize>(rpc, 16)?;
            if base != 0 {
                let size = read::<u32>(rpc, 24)? as usize;
                if head.cursor < base {
                    return Err(BAD);
                }
                limit = limit.min(base.checked_add(size).ok_or(BAD)?);
            }
        }
        // Fixed descriptors supply the complete payload size. A variable
        // guest callback owns its layout and must return a bounded cursor.
        let minimum = body.checked_add(fmt.fixed.max(1)).ok_or(BAD)?;
        if minimum > limit {
            return Err(BAD);
        }
        access(origin, minimum - origin, writing)?;
        Ok(Self {
            cursor: head.cursor,
            prefix_end: head.next,
            mark,
            body,
            limit,
        })
    }

    unsafe fn enter(&self, stub: usize, writing: bool) {
        if writing {
            if self.prefix_end != self.cursor {
                let prefix = self.prefix_end - 4;
                ptr::write_bytes(self.cursor as *mut u8, 0, prefix - self.cursor);
                set(prefix, 0, *b"User");
            }
            let padding = if self.mark == 0 { self.prefix_end } else { self.mark };
            ptr::write_bytes(padding as *mut u8, 0, self.body - padding);
        }
        if self.mark != 0 {
            set(stub, POINTER_MARK, 0usize);
        }
        set(stub, BUFFER, self.body);
    }

    unsafe fn finish(
        &self,
        stub: usize,
        writing: bool,
        result: Result<usize>,
        expected: Option<usize>,
    ) -> Result<*mut u8> {
        access(stub, if self.mark != 0 { POINTER_MARK + 8 } else { BUFFER + 8 }, true)?;
        // The callback may have nested NDR calls. Validate against both
        // the initial limit and the current backing store before advancing.
        let result = result.and_then(|end| {
            if !(self.body..=self.limit).contains(&end) || expected.is_some_and(|n| n != end) {
                return Err(BAD);
            }
            let current = window(stub, 1, 0, writing)?;
            if current.cursor < self.body || current.cursor > end || end > current.limit {
                return Err(BAD);
            }
            access(self.body, end - self.body, writing)?;
            Ok(end)
        });
        match result {
            Ok(end) => {
                if self.mark != 0 {
                    set(stub, POINTER_MARK, end);
                    set(stub, BUFFER, self.prefix_end);
                } else {
                    set(stub, BUFFER, end);
                }
                Ok(ptr::null_mut())
            }
            Err(code) => {
                set(stub, BUFFER, self.cursor);
                if self.mark != 0 {
                    set(stub, POINTER_MARK, self.mark);
                }
                Err(code)
            }
        }
    }
}

pub(in super::super) unsafe fn memory_size(stub: usize, format: usize) -> Result<u32> {
    let fmt = Format::parse(format)?;
    access(stub, MEMORY_SIZE + 4, true)?;
    let total = read::<u32>(stub, MEMORY_SIZE)?
        .checked_add(fmt.native as u32)
        .ok_or(BAD)?;
    let end = if fmt.pointer && read::<u32>(stub, IGNORE_POINTERS)? != 0 {
        window(stub, 4, 4, false)?.next
    } else if fmt.fixed != 0 {
        Wire::plan(stub, fmt, None)?.body.checked_add(fmt.fixed).ok_or(BAD)?
    } else {
        // pfnBufferSize takes a presented object, so it cannot size an
        // arbitrary payload on the wire. The native BSTR and handle codecs
        // have checked wire layouts that can be measured without allocating.
        let cb = Callback::resolve(stub, fmt, Op::Unmarshal)?;
        let wire = Wire::plan(stub, fmt, Some(Op::Unmarshal))?;
        if wire.mark != 0 {
            return Err(UNSUPPORTED);
        }
        cb.expected_end(wire.body, wire.limit, 0)?.ok_or(UNSUPPORTED)?
    };
    set(stub, MEMORY_SIZE, total);
    set(stub, BUFFER, end);
    Ok(total)
}

unsafe fn transfer(stub: usize, value: usize, format: usize, must_allocate: Option<bool>) -> Result<*mut u8> {
    let fmt = Format::parse(format)?;
    let writing = must_allocate.is_none();
    let op = if writing { Op::Marshal } else { Op::Unmarshal };
    let mut cb = Callback::resolve(stub, fmt, op)?;
    let wire = Wire::plan(stub, fmt, Some(op))?;
    let mut memory = match must_allocate {
        None => value,
        Some(force) => {
            access(value, size_of::<usize>(), true)?;
            if force {
                0
            } else {
                read::<usize>(value, 0)?
            }
        }
    };
    let fresh = !writing && memory == 0;
    let padded = if fresh { 0 } else { cb.object(fmt, memory)? };
    let predicted = cb.expected_end(wire.body, wire.limit, padded)?;
    let expected = if fmt.fixed == 0 {
        predicted
    } else {
        let fixed_end = wire.body.checked_add(fmt.fixed).ok_or(BAD)?;
        if predicted.is_some_and(|n| n != fixed_end) {
            return Err(BAD);
        }
        Some(fixed_end)
    };
    if fresh {
        memory = allocate(stub, fmt.native)? as usize;
        // A guest allocator may have reentered. Never use its stale table,
        // descriptor, output slot or buffer bounds for the second callback.
        access(value, size_of::<usize>(), true)?;
        if Format::parse(format)? != fmt
            || fmt.entry(stub, op)? != cb.address
            || Wire::plan(stub, fmt, Some(op))? != wire
        {
            return Err(BAD);
        }
        ptr::write_bytes(memory as *mut u8, 0, fmt.native);
        set(value, 0, memory);
    }
    wire.enter(stub, writing);
    let result = cb.call(fmt, wire.body, memory, wire.limit, expected);
    wire.finish(stub, writing, result, expected)
}

pub(in super::super) unsafe fn marshal(stub: usize, memory: usize, format: usize) -> Result<*mut u8> {
    transfer(stub, memory, format, None)
}

pub(in super::super) unsafe fn unmarshal(stub: usize, slot: usize, format: usize, force: bool) -> Result<*mut u8> {
    transfer(stub, slot, format, Some(force))
}

pub(in super::super) unsafe fn free(stub: usize, memory: usize, format: usize) -> Result<()> {
    let fmt = Format::parse(format)?;
    let mut cb = Callback::resolve(stub, fmt, Op::Free)?;
    cb.object(fmt, memory)?;
    cb.call(fmt, 0, memory, 0, None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::rpcrt4 as rpc;
    const WDT_INPROC64_CALL: u32 = 0x5074_6457;

    // Keep all Win64 objects deliberately odd-addressed. Only the backing
    // wire base is aligned, with the initial cursor one byte past it.
    struct Fixture {
        _data: Box<[u64; 128]>,
        stub: usize,
        msg: usize,
        table: usize,
        format: usize,
        memory: usize,
        slot: usize,
        wire: usize,
    }

    impl Fixture {
        unsafe fn new<T>(routines: &Routines<T>, flags: u8, fixed: u16) -> Self {
            let mut data = Box::new([0u64; 128]);
            let wire = data.as_mut_ptr() as usize;
            let msg = wire + 65;
            let stub = msg + 80;
            let desc = stub + 400;
            let table = desc + 152;
            let format = table + 64;
            let memory = format + 10;
            let slot = memory + 24;
            set(wire, 0, [0xa5u8; 64]);
            set(msg, 8, 0x1234_0010u32);
            set(msg, 16, wire);
            set(msg, 24, 64u32);
            set(stub, 0, [msg, wire + 1, wire, wire + 64]);
            set(stub, 120, rpc::NdrOleAllocate as *const () as usize);
            set(stub, STUB_DESC, desc);
            set(stub, DEST_CONTEXT, 0xabcd_0003u32);
            set(desc, QUADRUPLES, table);
            // Index one proves the code uses a 32-byte stride.
            for op in [Op::Size, Op::Marshal, Op::Unmarshal, Op::Free] {
                set(table, 32 + op as usize * 8, routines.address(op));
            }
            set(format, 0, [0xb4u8, flags, 1, 0, 8, 0]);
            set(format, 6, fixed);
            set(slot, 0, memory);
            Self {
                _data: data,
                stub,
                msg,
                table,
                format,
                memory,
                slot,
                wire,
            }
        }
    }

    #[test]
    fn win64_entries_and_callback_metadata() {
        let _: unsafe extern "win64" fn(*mut u8, *const u8, *const u8) = rpc::NdrUserMarshalBufferSize;
        let _: unsafe extern "win64" fn(*mut u8, *const u8) -> u32 = rpc::NdrUserMarshalMemorySize;
        let _: unsafe extern "win64" fn(*mut u8, *const u8, *const u8) -> *mut u8 = rpc::NdrUserMarshalMarshall;
        let _: unsafe extern "win64" fn(*mut u8, *mut *mut u8, *const u8, u8) -> *mut u8 =
            rpc::NdrUserMarshalUnmarshall;
        let _: unsafe extern "win64" fn(*mut u8, *mut u8, *const u8) = rpc::NdrUserMarshalFree;
        for (name, entry) in [
            ("NdrUserMarshalBufferSize", rpc::NdrUserMarshalBufferSize as *const ()),
            ("NdrUserMarshalMemorySize", rpc::NdrUserMarshalMemorySize as *const ()),
            ("NdrUserMarshalMarshall", rpc::NdrUserMarshalMarshall as *const ()),
            ("NdrUserMarshalUnmarshall", rpc::NdrUserMarshalUnmarshall as *const ()),
            ("NdrUserMarshalFree", rpc::NdrUserMarshalFree as *const ()),
        ] {
            assert_eq!(crate::lookup("rpcrt4.dll", name), Some(entry), "{name}");
        }
        unsafe {
            let f = Fixture::new(&BSTR, 3, 0);
            let fmt = Format::parse(f.format).unwrap();
            for op in [Op::Size, Op::Marshal, Op::Unmarshal, Op::Free] {
                let mut callback = Callback::resolve(f.stub, fmt, op).unwrap();
                let cb = &mut callback.cb;
                assert_eq!((cb.flags, cb.kind, cb.format), (0x0010_0003, op as u32, f.format));
                assert_eq!((cb.stub, cb.reserve, cb.type_format), (f.stub, 0, 0));
                let mut info = [0u64; 11];
                assert_eq!(
                    rpc::NdrGetUserMarshalInfo(ptr::from_mut(cb).cast(), 1, info.as_mut_ptr().cast()),
                    0
                );
                let ranges = if matches!(op, Op::Marshal | Op::Unmarshal) {
                    [f.wire as u64 + 1, 63]
                } else {
                    [0, 0]
                };
                assert_eq!(&info[1..3], &ranges);
            }
        }
    }

    #[test]
    fn compiled_automation_and_ole_callbacks_resolve_in_their_own_slots() {
        unsafe {
            let f = Fixture::new(&BSTR, 3, 0);
            for (dlls, names) in [
                (
                    &["combase.dll", "ole32.dll"][..],
                    &[
                        ("CLIPFORMAT", 2u16),
                        ("HGLOBAL", 8),
                        ("HBITMAP", 8),
                        ("HPALETTE", 8),
                        ("HACCEL", 8),
                        ("HBRUSH", 8),
                        ("HDC", 8),
                        ("HICON", 8),
                        ("HMENU", 8),
                        ("HWND", 8),
                    ][..],
                ),
                (
                    &["ole32.dll"][..],
                    &[("SNB", 8), ("STGMEDIUM", 24), ("HMETAFILE", 8), ("HMETAFILEPICT", 8), ("HENHMETAFILE", 8)][..],
                ),
                (
                    &["oleaut32.dll"][..],
                    &[("BSTR", 8), ("VARIANT", 24), ("LPSAFEARRAY", 8)][..],
                ),
            ] {
                for dll in dlls {
                    for &(ty, native) in names {
                        set(f.format, 4, native);
                        let fmt = Format::parse(f.format).unwrap();
                        for (op, suffix) in [
                            (Op::Size, "Size"),
                            (Op::Marshal, "Marshal"),
                            (Op::Unmarshal, "Unmarshal"),
                            (Op::Free, "Free"),
                        ] {
                            let name = format!("{ty}_User{suffix}");
                            let address = crate::lookup(dll, &name).unwrap() as usize;
                            set(f.table, 32 + op as usize * 8, address);
                            assert!(Callback::resolve(f.stub, fmt, op).is_ok(), "{dll}!{name}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sizing_distinguishes_flat_deferred_and_ignored_pointer_bodies() {
        unsafe {
            let f = Fixture::new(&BSTR, 0x43, 6);
            set(f.stub, STUB_DESC, 0usize); // no callback for a fixed size
            set(f.stub, LENGTH, 5u32);
            buffer_size(f.stub, 0, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(22));
            set(f.stub, LENGTH, 5u32);
            set(f.stub, POINTER_LENGTH, 25u32);
            buffer_size(f.stub, 0, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(12));
            assert_eq!(read::<u32>(f.stub, POINTER_LENGTH), Ok(38));
            set(f.stub, MEMORY_SIZE, 9u32);
            assert_eq!(memory_size(f.stub, f.format), Ok(17));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 14));
            set(f.format, 6, 0u16);
            assert_eq!(memory_size(f.stub, f.format), Err(BAD)); // missing callback table
            set(f.stub, IGNORE_POINTERS, 1u32);
            assert_eq!(memory_size(f.stub, f.format), Ok(25));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 20));
            buffer_size(f.stub, 0, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(16));
            assert_eq!(read::<u32>(f.stub, POINTER_LENGTH), Ok(38));
            set(f.stub, LENGTH, u32::MAX);
            assert_eq!(buffer_size(f.stub, 0, f.format), Err(BAD));
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(u32::MAX));
            set(f.stub, MEMORY_SIZE, u32::MAX);
            assert_eq!(memory_size(f.stub, f.format), Err(BAD));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 20));
        }
    }

    #[test]
    fn variable_bstr_measurement_checks_header_and_rpc_bounds_without_allocating() {
        unsafe {
            let f = Fixture::new(&BSTR, 0x83, 0);
            set(f.stub, MEMORY_SIZE, 12u32);
            set(f.wire, 8, [2u32, 3, 2]);
            set(f.wire, 20, *b"a\0b\0");
            set(f.msg, 24, 23u32);
            assert_eq!(memory_size(f.stub, f.format), Err(BAD));
            set(f.msg, 24, 24u32);
            set(f.wire, 16, 1u32);
            assert_eq!(memory_size(f.stub, f.format), Err(BAD));
            assert_eq!(read::<u32>(f.stub, MEMORY_SIZE), Ok(12));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 1));
            set(f.wire, 16, 2u32);
            assert_eq!(memory_size(f.stub, f.format), Ok(20));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 24));
            set(f.stub, BUFFER, f.wire + 1);
            set(f.wire, 8, [0u32, u32::MAX, 0]);
            assert_eq!(memory_size(f.stub, f.format), Ok(28));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 20));
            assert_eq!(read::<usize>(f.stub, 312), Ok(0));
            let f = Fixture::new(&SAFEARRAY, 3, 0);
            assert_eq!(memory_size(f.stub, f.format), Err(UNSUPPORTED));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 1));
        }
    }

    #[test]
    fn bstr_deferred_round_trip_preserves_flat_bytes_and_obeys_must_alloc() {
        unsafe {
            let f = Fixture::new(&BSTR, 0x83, 0);
            let source = ole::SysAllocStringByteLen(b"a\0b".as_ptr(), 3);
            assert!(!source.is_null());
            set(f.memory, 0, source);
            set(f.stub, LENGTH, 1u32);
            set(f.stub, POINTER_LENGTH, 17u32);
            buffer_size(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(8));
            assert_eq!(read::<u32>(f.stub, POINTER_LENGTH), Ok(40));
            set(f.stub, POINTER_MARK, f.wire + 17);
            assert_eq!(marshal(f.stub, f.memory, f.format), Ok(ptr::null_mut()));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 8));
            assert_eq!(read::<usize>(f.stub, POINTER_MARK), Ok(f.wire + 40));
            assert_eq!(read::<[u8; 8]>(f.wire, 0), Ok(*b"\xa5\0\0\0User"));
            assert_eq!(read::<[u8; 9]>(f.wire, 8), Ok([0xa5; 9]));
            assert_eq!(read::<[u8; 7]>(f.wire, 17), Ok([0; 7]));
            assert_eq!(read::<[u32; 3]>(f.wire, 24), Ok([2, 3, 2]));
            assert_eq!(read::<[u8; 5]>(f.wire, 36), Ok(*b"a\0b\0\xa5"));
            set(f.stub, BUFFER, f.wire + 1);
            set(f.stub, POINTER_MARK, f.wire + 17);
            assert_eq!(unmarshal(f.stub, f.slot, f.format, true), Ok(ptr::null_mut()));
            let object = read::<usize>(f.slot, 0).unwrap();
            assert_ne!(object, f.memory);
            assert_eq!(read::<usize>(f.stub, 312), Ok(object + 8));
            assert_eq!(read::<usize>(f.memory, 0), Ok(source as usize));
            assert_eq!(read::<usize>(f.stub, POINTER_MARK), Ok(f.wire + 40));
            let copy = read::<usize>(object, 0).unwrap();
            assert_eq!(read::<[u8; 4]>(copy, 0), Ok(*b"a\0b\0"));
            free(f.stub, object, f.format).unwrap();
            assert_eq!(read::<usize>(object, 0), Ok(0));
            rpc::NdrOleFree(object as *mut _);
            free(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<usize>(f.memory, 0), Ok(0));
        }
    }

    #[test]
    fn local_handle_callbacks_reuse_the_destination_and_sign_extend_on_win64() {
        unsafe {
            for routines in HANDLES {
                let f = Fixture::new(routines, 3, 0);
                set(f.memory, 0, 0x1234_5678_8000_0042u64);
                set(f.stub, LENGTH, 1u32);
                buffer_size(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<u32>(f.stub, LENGTH), Ok(12));
                marshal(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<[u32; 2]>(f.wire, 4), Ok([0x4874_6457, 0x8000_0042]));
                set(f.stub, BUFFER, f.wire + 1);
                assert_eq!(memory_size(f.stub, f.format), Ok(8));
                assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 12));
                set(f.stub, BUFFER, f.wire + 1);
                set(f.memory, 0, 0u64);
                unmarshal(f.stub, f.slot, f.format, false).unwrap();
                assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 12));
                assert_eq!(read::<usize>(f.slot, 0), Ok(f.memory));
                free(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<u64>(f.memory, 0), Ok(0xffff_ffff_8000_0042));
            }
        }
    }

    #[test]
    fn numeric_clipformat_and_borrowed_global_have_distinct_widths_and_tags() {
        unsafe {
            let f = Fixture::new(&CLIPFORMAT, 3, 0);
            set(f.format, 4, 2u16);
            set(f.memory, 0, 0xbeef_c001u32);
            buffer_size(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(8));
            marshal(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<[u32; 2]>(f.wire, 4), Ok([WDT_INPROC_CALL, 0xc001]));
            set(f.memory, 0, 0u16);
            set(f.stub, BUFFER, f.wire + 1);
            assert_eq!(memory_size(f.stub, f.format), Ok(2));
            set(f.stub, BUFFER, f.wire + 1);
            unmarshal(f.stub, f.slot, f.format, false).unwrap();
            free(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.memory, 0), Ok(0xbeef_c001));
            set(f.stub, DEST_CONTEXT, DIFFERENT_MACHINE as u32);
            assert_eq!(marshal(f.stub, f.memory, f.format), Err(UNSUPPORTED));
            set(f.memory, 0, 13u16); // CF_UNICODETEXT is numeric in every context.
            marshal(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<[u32; 2]>(f.wire, 12), Ok([WDT_INPROC_CALL, 13]));

            use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalSize};
            let f = Fixture::new(&HGLOBAL, 3, 0);
            let handle = GlobalAlloc(0x42, 8);
            assert!(!handle.is_null());
            set(f.memory, 0, handle);
            buffer_size(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(12));
            marshal(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.wire, 4), Ok(WDT_INPROC64_CALL));
            assert_eq!(read::<usize>(f.wire, 8), Ok(handle as usize));
            set(f.memory, 0, 0usize);
            set(f.stub, BUFFER, f.wire + 1);
            set(f.msg, 24, 15u32);
            assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(1734));
            assert_eq!(read::<usize>(f.memory, 0), Ok(0));
            set(f.msg, 24, 16u32);
            assert_eq!(memory_size(f.stub, f.format), Ok(8));
            set(f.stub, BUFFER, f.wire + 1);
            unmarshal(f.stub, f.slot, f.format, false).unwrap();
            free(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<usize>(f.memory, 0), Ok(handle as usize));
            assert_eq!(GlobalSize(handle), 8);
            assert!(GlobalFree(handle).is_null());
        }
    }

    #[test]
    fn global_copy_validates_referents_and_length_before_allocation() {
        use crate::kernel32::memory::{is_global_handle, GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock};
        unsafe {
            let f = Fixture::new(&HGLOBAL, 3, 0);
            let original = GlobalAlloc(2, 7);
            assert!(!original.is_null());
            let bytes = GlobalLock(original);
            assert!(!bytes.is_null());
            set(bytes as usize, 0, *b"storage");
            GlobalUnlock(original);
            set(f.stub, DEST_CONTEXT, 0u32); // MSHCTX_LOCAL, encoded by value
            set(f.memory, 0, original);
            set(f.stub, LENGTH, 1u32);
            buffer_size(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(31));
            marshal(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.wire, 4), Ok(WDT_REMOTE_CALL));
            assert_eq!(read::<[u8; 7]>(f.wire, 24), Ok(*b"storage"));
            assert_eq!(read::<u8>(f.wire, 31), Ok(0xa5));
            set(f.stub, BUFFER, f.wire + 1);
            assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(UNSUPPORTED));
            set(f.memory, 0, 0usize);
            set(f.wire, 20, 6u32);
            assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(BAD));
            set(f.wire, 20, 7u32);
            set(f.msg, 24, 30u32);
            assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(1734));
            assert_eq!(read::<usize>(f.memory, 0), Ok(0));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 1));
            set(f.msg, 24, 31u32);
            assert_eq!(memory_size(f.stub, f.format), Ok(8));
            set(f.stub, BUFFER, f.wire + 1);
            unmarshal(f.stub, f.slot, f.format, false).unwrap();
            let copied = read::<crate::types::HANDLE>(f.memory, 0).unwrap();
            assert!(is_global_handle(copied));
            assert_ne!(copied, original);
            let bytes = GlobalLock(copied);
            assert!(!bytes.is_null());
            assert_eq!(read::<[u8; 7]>(bytes as usize, 0), Ok(*b"storage"));
            GlobalUnlock(copied);
            free(f.stub, f.memory, f.format).unwrap();
            assert!(!is_global_handle(copied));
            assert!(GlobalFree(original).is_null());
        }
    }

    #[test]
    fn gdi_copies_are_validated_before_publication_and_released_once() {
        use crate::misc::gdi32::{
            CreateBitmap, CreatePalette, DeleteObject, GetBitmapBits, GetObjectType, GetPaletteEntries,
        };
        unsafe {
            let pixels = [0x0102_0304u32, 0x5678_9abc, 0x1122_3344, 0x9988_7766];
            let palette = [0x0002_0300u32, 0x0003_0201, 0x0006_0504];
            for (routines, original, kind, size) in [
                (&HBITMAP, CreateBitmap(2, 2, 1, 32, pixels.as_ptr().cast()), 7, 52usize),
                (&HPALETTE, CreatePalette(palette.as_ptr().cast()), 5, 28usize),
            ] {
                assert_ne!(original, 0);
                let f = Fixture::new(routines, 3, 0);
                set(f.stub, DEST_CONTEXT, 0u32);
                set(f.stub, LENGTH, 1u32);
                set(f.memory, 0, original);
                buffer_size(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<u32>(f.stub, LENGTH), Ok(size as u32));
                marshal(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<u32>(f.wire, 4), Ok(WDT_REMOTE_CALL));
                assert_eq!(read::<u8>(f.wire, size), Ok(0xa5));
                set(f.stub, BUFFER, f.wire + 1);
                set(f.memory, 0, 0usize);
                set(f.msg, 24, size as u32 - 1);
                assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(1734));
                assert_eq!(read::<usize>(f.memory, 0), Ok(0));
                set(f.msg, 24, size as u32);
                assert_eq!(memory_size(f.stub, f.format), Ok(8));
                set(f.stub, BUFFER, f.wire + 1);
                unmarshal(f.stub, f.slot, f.format, false).unwrap();
                let copied = read::<usize>(f.memory, 0).unwrap();
                assert_eq!(GetObjectType(copied), kind);
                assert_ne!(copied, original);
                let mut data = [0u32; 4];
                if kind == 7 {
                    assert_eq!(GetBitmapBits(copied, 16, data.as_mut_ptr().cast()), 16);
                    assert_eq!(data, pixels);
                } else {
                    assert_eq!(GetPaletteEntries(copied, 0, 2, data.as_mut_ptr().cast()), 2);
                    assert_eq!(&data[..2], &palette[1..]);
                }
                free(f.stub, f.memory, f.format).unwrap();
                assert_eq!(GetObjectType(copied), 0);
                assert_eq!(GetObjectType(original), kind);
                assert_ne!(DeleteObject(original), 0);
            }
        }
    }

    // A complete, 17-WORD classic metafile including META_SETWINDOWORG
    // and META_EOF. No DWORD padding belongs to the serialized payload.
    const WMF: [u8; 34] = [
        1, 0, 9, 0, 0, 3, 17, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 5, 0, 0, 0, 11, 2, 0xfe, 0xff, 9, 0, 3, 0, 0, 0, 0, 0,
    ];
    const METRICS: [i32; 3] = [7, -256, 320];

    #[test]
    fn metafile_callbacks_require_native_handle_width_and_correct_slot() {
        for (routines, codec) in [
            (&HMETAFILE, &METAFILE),
            (&HMETAFILEPICT, &METAFILE_PICT),
            (&HENHMETAFILE, &ENH_METAFILE),
        ] {
            for op in [Op::Size, Op::Marshal, Op::Unmarshal, Op::Free] {
                let entry = routines.address(op);
                assert!(matches!(Target::resolve(entry, 8, op), Ok(Target::Resource(found)) if ptr::eq(found, codec)));
                assert!(Target::resolve(entry, 4, op).is_err());
                let wrong = if op == Op::Free { Op::Size } else { Op::Free };
                assert!(Target::resolve(entry, 8, wrong).is_err());
            }
        }
    }

    #[test]
    fn metafile_copies_validate_nested_records_before_allocation() {
        use crate::misc::gdi32::{metafile_bits, SetMetaFileBitsEx};
        unsafe {
            for (routines, original, nested) in [
                (&HMETAFILE, SetMetaFileBitsEx(WMF.len() as u32, WMF.as_ptr()), 8usize),
                (
                    &HMETAFILEPICT,
                    storage::create_metafile_pict(METRICS, &WMF).unwrap(),
                    32,
                ),
            ] {
                assert_ne!(original, 0);
                let f = Fixture::new(routines, 0x83, 0);
                let mut buffer = [0xa5a5_a5a5_a5a5_a5a5u64; 12];
                let wire = buffer.as_mut_ptr() as usize;
                let end = nested + 16 + WMF.len();
                set(f.stub, BUFFER, [wire + 1, wire, wire + std::mem::size_of_val(&buffer)]);
                set(f.msg, 16, wire);
                set(f.msg, 24, end as u32 - 1);
                set(f.stub, DEST_CONTEXT, 0u32);
                set(f.stub, LENGTH, 1u32);
                set(f.memory, 0, original);
                buffer_size(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<u32>(f.stub, LENGTH), Ok(end as u32));
                assert_eq!(marshal(f.stub, f.memory, f.format), Err(BAD));
                assert_eq!(buffer, [0xa5a5_a5a5_a5a5_a5a5; 12]);
                set(f.msg, 24, end as u32);
                marshal(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<usize>(f.stub, BUFFER), Ok(wire + end));
                assert_eq!(read::<[u8; 4]>(wire, 4), Ok(*b"User"));
                assert_eq!(read::<u32>(wire, 8), Ok(WDT_REMOTE_CALL));
                if nested == 32 {
                    assert_eq!(read::<[i32; 3]>(wire, 16), Ok(METRICS));
                    assert_eq!(read::<[u8; 4]>(wire, 28), Ok(*b"User"));
                }
                assert_eq!(read::<u32>(wire, nested), Ok(WDT_REMOTE_CALL));
                assert_eq!(read::<[u32; 2]>(wire, nested + 8), Ok([34; 2]));
                assert_eq!(read::<[u8; 34]>(wire, nested + 16), Ok(WMF));
                assert_eq!(read::<u8>(wire, end), Ok(0xa5));

                set(f.stub, BUFFER, wire + 1);
                assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(UNSUPPORTED));
                set(f.memory, 0, 0usize);
                set(f.msg, 24, end as u32 - 1);
                assert_eq!(memory_size(f.stub, f.format), Err(1734));
                assert_eq!(unmarshal(f.stub, f.slot, f.format, true), Err(1734));
                set(f.msg, 24, end as u32);
                if nested == 32 {
                    set(wire, 28, 0u32);
                    assert_eq!(unmarshal(f.stub, f.slot, f.format, true), Err(1733));
                    set(wire, 28, *b"User");
                }
                for offset in [nested + 12, nested + 16] {
                    let saved = read::<u8>(wire, offset).unwrap();
                    set(wire, offset, 0u8);
                    assert_eq!(memory_size(f.stub, f.format), Err(BAD));
                    assert_eq!(unmarshal(f.stub, f.slot, f.format, true), Err(BAD));
                    set(wire, offset, saved);
                }
                assert_eq!(read::<usize>(f.stub, BUFFER), Ok(wire + 1));
                assert_eq!(read::<usize>(f.stub, 312), Ok(0)); // MemoryList
                assert_eq!(read::<usize>(f.slot, 0), Ok(f.memory));
                assert_eq!(read::<usize>(f.memory, 0), Ok(0));
                assert_eq!(memory_size(f.stub, f.format), Ok(8));
                assert_eq!(read::<usize>(f.stub, BUFFER), Ok(wire + end));
                set(f.stub, BUFFER, wire + 1);
                unmarshal(f.stub, f.slot, f.format, false).unwrap();
                assert_eq!(read::<usize>(f.stub, BUFFER), Ok(wire + end));
                let copy = read::<usize>(f.memory, 0).unwrap();
                assert_ne!(copy, original);
                let file = |h| {
                    if nested == 8 {
                        return h;
                    }
                    let (metrics, handle) = storage::read_metafile_pict(h).unwrap();
                    assert_eq!(metrics, METRICS);
                    handle
                };
                let copied_file = file(copy);
                assert_ne!(copied_file, file(original));
                assert_eq!(metafile_bits(copied_file).as_deref(), Some(&WMF[..]));
                free(f.stub, f.memory, f.format).unwrap();
                assert!(metafile_bits(copied_file).is_none());
                assert_eq!(metafile_bits(file(original)).as_deref(), Some(&WMF[..]));
                set(f.memory, 0, original);
                free(f.stub, f.memory, f.format).unwrap();
            }
        }
    }

    #[test]
    fn borrowed_metafiles_survive_free_and_empty_pictures_retain_their_dimensions() {
        use crate::misc::gdi32::SetMetaFileBitsEx;
        unsafe {
            for (routines, original) in [
                (&HMETAFILE, SetMetaFileBitsEx(WMF.len() as u32, WMF.as_ptr())),
                (&HMETAFILEPICT, storage::create_metafile_pict(METRICS, &[]).unwrap()),
            ] {
                assert_ne!(original, 0);
                let f = Fixture::new(routines, 0x83, 0);
                set(f.memory, 0, original);
                marshal(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<u32>(f.wire, 8), Ok(WDT_INPROC64_CALL));
                assert_eq!(read::<usize>(f.wire, 12), Ok(original));
                set(f.stub, BUFFER, f.wire + 1);
                set(f.memory, 0, 0usize);
                unmarshal(f.stub, f.slot, f.format, false).unwrap();
                assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 20));
                assert_eq!(read::<usize>(f.memory, 0), Ok(original));
                free(f.stub, f.memory, f.format).unwrap();
                set(f.stub, DEST_CONTEXT, 0u32);
                set(f.stub, BUFFER, f.wire + 1);
                assert_eq!(memory_size(f.stub, f.format), Err(1733));
                if ptr::eq(routines, &HMETAFILEPICT) {
                    marshal(f.stub, f.memory, f.format).unwrap();
                    assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 40));
                    assert_eq!(read::<[u32; 2]>(f.wire, 32), Ok([WDT_REMOTE_CALL, 0]));
                    set(f.stub, BUFFER, f.wire + 1);
                    set(f.memory, 0, 0usize);
                    unmarshal(f.stub, f.slot, f.format, false).unwrap();
                    let copy = read::<usize>(f.memory, 0).unwrap();
                    assert_ne!(copy, original);
                    assert_eq!(storage::read_metafile_pict(copy), Ok((METRICS, 0)));
                    free(f.stub, f.memory, f.format).unwrap();
                    set(f.memory, 0, original);
                }
                free(f.stub, f.memory, f.format).unwrap();

                // A null outer handle has no dimensions or nested record.
                set(f.memory, 0, 0usize);
                set(f.stub, BUFFER, f.wire + 1);
                marshal(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 16));
                assert_eq!(read::<[u32; 2]>(f.wire, 8), Ok([WDT_REMOTE_CALL, 0]));
                set(f.stub, BUFFER, f.wire + 1);
                unmarshal(f.stub, f.slot, f.format, false).unwrap();
                assert_eq!(read::<usize>(f.memory, 0), Ok(0));
                assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 16));
            }
        }
    }

    #[test]
    fn ole_storage_callbacks_use_the_active_stub_allocator_and_context() {
        use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalSize};
        unsafe {
            let f = Fixture::new(&SNB, 3, 0);
            let mut a = [0x61u16, 0];
            let mut b = [0x62u16, 0x63, 0];
            let mut names = [a.as_mut_ptr(), b.as_mut_ptr(), ptr::null_mut()];
            set(f.memory, 0, names.as_mut_ptr());
            set(f.stub, 128, rpc::NdrOleFree as *const () as usize);
            set(f.stub, LENGTH, 1u32);
            buffer_size(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(26));
            marshal(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<[u32; 3]>(f.wire, 4), Ok([5, 2, 5]));
            set(f.memory, 0, 0usize);
            set(f.stub, BUFFER, f.wire + 1);
            set(f.stub, 24, f.wire + 25);
            assert!(unmarshal(f.stub, f.slot, f.format, false).is_err());
            assert_eq!(read::<usize>(f.memory, 0), Ok(0));
            set(f.stub, 24, f.wire + 26);
            unmarshal(f.stub, f.slot, f.format, false).unwrap();
            let copied = read::<usize>(f.memory, 0).unwrap();
            let [one, two, end] = read::<[usize; 3]>(copied, 0).unwrap();
            assert_eq!(read::<[u16; 2]>(one, 0), Ok(a));
            assert_eq!(read::<[u16; 3]>(two, 0), Ok(b));
            assert_eq!(end, 0);
            free(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<usize>(f.memory, 0), Ok(0));

            let f = Fixture::new(&STGMEDIUM, 3, 0);
            set(f.format, 4, 24u16);
            let handle = GlobalAlloc(0x42, 8);
            assert!(!handle.is_null());
            set(f.memory, 0, 1u32); // TYMED_HGLOBAL
            set(f.memory, 8, handle);
            set(f.stub, LENGTH, 1u32);
            buffer_size(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(28));
            marshal(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.wire, 16), Ok(WDT_INPROC64_CALL));
            set(f.stub, BUFFER, f.wire + 1);
            set(f.memory, 0, [0usize; 3]);
            unmarshal(f.stub, f.slot, f.format, false).unwrap();
            assert_eq!(read::<u32>(f.memory, 0), Ok(1));
            assert_eq!(read::<usize>(f.memory, 8), Ok(handle as usize));
            free(f.stub, f.memory, f.format).unwrap();
            assert_eq!(GlobalSize(handle), 8);
            assert!(GlobalFree(handle).is_null());
        }
    }

    #[test]
    fn automation_callbacks_obey_narrower_stub_bounds() {
        unsafe {
            let f = Fixture::new(&VARIANT, 7, 0);
            set(f.format, 4, 24u16);
            set(f.memory, 0, 3u16); // VT_I4
            set(f.memory, 8, 0x1234_5678u32);
            set(f.stub, LENGTH, 1u32);
            buffer_size(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(32));
            marshal(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 32));
            assert_eq!(read::<u32>(f.wire, 28), Ok(0x1234_5678));
            free(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u16>(f.memory, 0), Ok(0));
            set(f.stub, BUFFER, f.wire + 1);
            set(f.stub, 24, f.wire + 31);
            assert!(unmarshal(f.stub, f.slot, f.format, false).is_err());
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 1));
            assert_eq!(read::<u16>(f.memory, 0), Ok(0));
            set(f.stub, 24, f.wire + 32);
            unmarshal(f.stub, f.slot, f.format, false).unwrap();
            assert_eq!(read::<u16>(f.memory, 0), Ok(3));
            assert_eq!(read::<u32>(f.memory, 8), Ok(0x1234_5678));
            free(f.stub, f.memory, f.format).unwrap();

            let f = Fixture::new(&SAFEARRAY, 3, 0);
            set(f.stub, LENGTH, 1u32);
            buffer_size(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(8));
            marshal(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.wire, 4), Ok(0)); // null array referent
            set(f.stub, BUFFER, f.wire + 1);
            unmarshal(f.stub, f.slot, f.format, false).unwrap();
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 8));
            assert_eq!(read::<usize>(f.memory, 0), Ok(0));
            free(f.stub, f.memory, f.format).unwrap();
        }
    }

    #[test]
    fn malformed_callbacks_and_truncated_wire_fail_before_writes_or_allocation() {
        unsafe {
            let f = Fixture::new(&BSTR, 0x83, 0);
            let original = read::<[u8; 64]>(f.wire, 0).unwrap();
            for target in [0, usize::MAX, f.memory, BSTR.address(Op::Free)] {
                set(f.table, 40, target);
                assert_eq!(marshal(f.stub, f.memory, f.format), Err(BAD));
            }
            set(f.table, 40, BSTR.address(Op::Marshal));
            assert_eq!(marshal(f.stub, 0, f.format), Err(BAD));
            assert_eq!(unmarshal(f.stub, 0, f.format, false), Err(BAD));
            assert_eq!(free(0, f.memory, f.format), Err(BAD));
            assert_eq!(memory_size(f.stub, usize::MAX), Err(BAD));
            set(f.format, 1, 0x82u8);
            assert_eq!(marshal(f.stub, f.memory, f.format), Err(BAD));
            set(f.format, 1, 0x83u8);
            set(f.stub, POINTER_MARK, f.wire + 5);
            assert_eq!(marshal(f.stub, f.memory, f.format), Err(BAD));
            set(f.stub, POINTER_MARK, f.wire + 17);
            set(f.msg, 24, 35u32); // would cut the BSTR header one byte short
            assert_eq!(marshal(f.stub, f.memory, f.format), Err(BAD));
            assert_eq!(unmarshal(f.stub, f.slot, f.format, true), Err(BAD));
            assert_eq!(read::<usize>(f.stub, 312), Ok(0));
            assert_eq!(read::<usize>(f.slot, 0), Ok(f.memory));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 1));
            assert_eq!(read::<usize>(f.stub, POINTER_MARK), Ok(f.wire + 17));
            assert_eq!(read::<[u8; 64]>(f.wire, 0), Ok(original));
        }
    }

    #[test]
    fn inaccessible_page_stops_descriptor_and_body_reads_before_commit() {
        use super::super::{bytecount, xmit};
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS,
            PAGE_READWRITE,
        };
        unsafe {
            let base = VirtualAlloc(ptr::null_mut(), 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!base.is_null());
            let end = base as usize + 0x4000;
            let mut old = 0;
            assert_ne!(VirtualProtect(end as *mut _, 0x4000, PAGE_NOACCESS, &mut old), 0);
            let f = Fixture::new(&BSTR, 3, 0);
            // Caller-provided wire and RPC lengths are long enough, but
            // the last field of the BSTR header is on an inaccessible page.
            set(f.stub, BUFFER, [end - 8, end - 8, end + 8]);
            set(f.msg, 16, end - 8);
            set(f.msg, 24, 16u32);
            set(end - 8, 0, [1u32, 2]);
            assert_eq!(marshal(f.stub, f.memory, f.format), Err(BAD));
            assert_eq!(unmarshal(f.stub, f.slot, f.format, true), Err(BAD));
            assert_eq!(memory_size(f.stub, f.format), Err(BAD));
            assert_eq!(read::<[u32; 2]>(end - 8, 0), Ok([1, 2]));
            assert_eq!(read::<usize>(f.slot, 0), Ok(f.memory));
            assert_eq!(read::<usize>(f.stub, 312), Ok(0));
            // Descriptors and correlation sources also require a full
            // readable extent, even when just the last byte is missing.
            set(end - 9, 0, [0x2du8, 3, 0, 0, 8, 0, 4, 0, 2]);
            assert_eq!(xmit::buffer_size(f.stub, f.memory, end - 9), Err(BAD));
            assert_eq!(buffer_size(f.stub, f.memory, end - 7), Err(BAD));
            set(f.format, 0, [0x2cu8, 8, 0x29, 0, 0, 0]);
            set(f.stub, 136, end - 3);
            assert_eq!(bytecount::buffer_size(f.stub, f.memory, f.format), Err(BAD));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(end - 8));
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(0));
            assert_eq!(read::<u32>(f.stub, MEMORY_SIZE), Ok(0));
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn callback_result_cannot_rewind_or_expand_the_snapshot() {
        unsafe {
            let f = Fixture::new(&BSTR, 0x83, 0);
            set(f.stub, POINTER_MARK, f.wire + 17);
            let fmt = Format::parse(f.format).unwrap();
            let frame = Wire::plan(f.stub, fmt, Some(Op::Unmarshal)).unwrap();
            for cursor in [0, f.wire + 23, f.wire + 65, usize::MAX] {
                frame.enter(f.stub, false);
                assert_eq!(read::<usize>(f.stub, POINTER_MARK), Ok(0));
                set(f.stub, 24, f.wire + 80); // a reentrant callback changes BufferEnd
                assert_eq!(frame.finish(f.stub, false, Ok(cursor), None), Err(BAD));
                assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 1));
                assert_eq!(read::<usize>(f.stub, POINTER_MARK), Ok(f.wire + 17));
            }
        }
    }
}
