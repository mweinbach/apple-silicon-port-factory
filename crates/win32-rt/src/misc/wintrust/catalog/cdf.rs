//! MakeCat definition files. ABI and behavior from the Windows SDK
//! (mscat.h, MakeCat, CryptCATCDFEnumMembersByCDFTagEx and
//! CryptCATCDFEnumAttributesWithCDFTag) and Wine 12.0-rc2
//! dlls/wintrust/{crypt.c,tests/crypt.c}, include/mscat.h.
//! Copyright 2000-2002 Stuart Caie, 2002 Patrik Stridvall, 2003 Greg Turner,
//! 2004 Francois Gouget, 2006 James Hawkins, 2007 Paul Vriens,
//! 2008 Hans Leidekker for CodeWeavers and 2008 Juan Lang.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! Opening parses the header. Enumeration imports only the entries the
//! caller visits. Closing publishes a new unsigned CTL in the guest VFS.
//! A definition file can never replace an existing file, install a catalog
//! into a subsystem or grant trust.

use super::super::{
    guest::{Guest, INVALID},
    Digest,
};
use super::*;
use crate::strings::to_wide_z;
use parse::{Definition, Entry, Item};
use std::sync::{Arc, Mutex};

mod enumerate;
mod hash;
mod parse;
pub use enumerate::{
    CryptCATCDFEnumAttributes, CryptCATCDFEnumAttributesWithCDFTag, CryptCATCDFEnumCatAttributes,
    CryptCATCDFEnumMembers, CryptCATCDFEnumMembersByCDFTag, CryptCATCDFEnumMembersByCDFTagEx,
};

const MEMBER: u32 = 0x10000;
const ATTRIBUTE: u32 = 0x20000;

type Parsed<T> = std::result::Result<T, Fault>;

#[derive(Debug)]
struct Fault {
    area: u32,
    local: u32,
    line: String,
    status: u32,
}

impl From<u32> for Fault {
    fn from(status: u32) -> Self {
        Self::new(0, 0, "", status)
    }
}

impl Fault {
    fn new(area: u32, local: u32, line: &str, status: u32) -> Self {
        Self {
            area,
            local,
            line: line.to_owned(),
            status,
        }
    }
    unsafe fn report(&self, cb: *const c_void) {
        if self.local != 0 && !cb.is_null() && check_callback(cb).is_ok() {
            let mut line = to_wide_z(&self.line);
            crate::call_guest8(
                cb as usize,
                self.area as u64,
                self.local as u64,
                line.as_mut_ptr() as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
        set_last_error(self.status);
    }
}

fn check_callback(cb: *const c_void) -> Result<()> {
    if !cb.is_null()
        && (crate::kernel32::memory::inaccessible(cb as usize, 1, false).is_some()
            || crate::is_unregistered_host_text(cb as usize))
    {
        return Err(INVALID);
    }
    Ok(())
}

#[repr(C)]
struct Info {
    size: u32,
    _padding: u32,
    source: usize,
    position: u32,
    last_member: u32,
    eof: i32,
    _pad_eof: u32,
    directory: usize,
    store: usize,
}

const _: () = {
    assert!(size_of::<Info>() == 48);
    assert!(std::mem::offset_of!(Info, position) == 16);
    assert!(std::mem::offset_of!(Info, store) == 40);
};

struct Source(usize);

impl Drop for Source {
    fn drop(&mut self) {
        crate::handles::close(self.0 as HANDLE);
    }
}

struct State {
    public: Box<UnsafeCell<Info>>,
    _directory: Box<[u16]>,
    source: Source,
    store: usize,
    parent: String,
    length: u32,
    definition: Definition,
}

impl State {
    fn position(&mut self, end: u32, member: Option<u32>, eof: bool) -> Result<()> {
        if unsafe { file::SetFilePointerEx(self.source.0 as HANDLE, end as i64, null_mut(), 0) }
            == 0
        {
            return Err(last_error());
        }
        let info = self.public.get_mut();
        info.position = end;
        if let Some(offset) = member {
            info.last_member = offset;
        }
        info.eof = eof as i32;
        Ok(())
    }

    fn finish(self) -> Result<()> {
        let store = CATALOGS.remove(self.store).ok_or(INVALID)?;
        let bytes = encode::unsigned(&store)?;
        Catalog::parse(&bytes)?;
        publish::store(&self.definition.destination, &bytes, false, false)
    }
}

// Keep blocking filesystem reads local to a single CDF. No locks (including
// this per-definition lock) are held over a caller's parse error callback.
type Instance = Arc<Mutex<Option<State>>>;
static DEFINITIONS: HandleTable<Instance> = HandleTable::new(1, 1);

unsafe fn open(filename: *const u16, cb: *const c_void) -> Parsed<*mut c_void> {
    check_callback(cb)?;
    let name = guest_path(&Guest::new(filename).wide()?)?;
    let (parent, _) = name.rsplit_once('\\').ok_or(INVALID)?;
    if parent.len() > 2 {
        publish::directory(parent, false)?;
    }
    let file = file::create_file(&name, GENERIC_READ, 3, 0)?;
    let source = Source(file as usize);
    let bytes = read_contents(file)?;
    let definition = parse::definition(&bytes, parent)?;
    if definition.destination.eq_ignore_ascii_case(&name) {
        return Err(INVALID.into());
    }
    if definition.directory.len() > 3 {
        publish::directory(&definition.directory, false)?;
    }
    if file::SetFilePointerEx(file, 0, null_mut(), 0) == 0 {
        return Err(last_error().into());
    }
    let mut directory = to_wide_z(&definition.directory).into_boxed_slice();
    let catalog = Catalog::empty(definition.version).bind(definition.destination.clone(), 1, 0);
    let store = CATALOGS.insert(catalog);
    let public = Box::new(UnsafeCell::new(Info {
        size: size_of::<Info>() as u32,
        _padding: 0,
        source: source.0,
        position: 0,
        last_member: 0,
        eof: 0,
        _pad_eof: 0,
        directory: directory.as_mut_ptr() as usize,
        store,
    }));
    let pointer = public.get().cast::<c_void>();
    let state = State {
        public,
        _directory: directory,
        source,
        store,
        parent: parent.to_owned(),
        length: bytes.len() as u32,
        definition,
    };
    DEFINITIONS.insert_at(pointer as usize, Arc::new(Mutex::new(Some(state))));
    Ok(pointer)
}

pub unsafe extern "win64" fn CryptCATCDFOpen(
    filename: *const u16,
    cb: *const c_void,
) -> *mut c_void {
    match open(filename, cb) {
        Ok(ptr) => {
            set_last_error(err::ERROR_SUCCESS);
            ptr
        }
        Err(fault) => {
            fault.report(cb);
            null_mut()
        }
    }
}

pub unsafe extern "win64" fn CryptCATCDFClose(cdf: *mut c_void) -> i32 {
    let result = DEFINITIONS
        .remove(cdf as usize)
        .and_then(|cell| crate::thread::defer_lock(&cell).take())
        .ok_or(INVALID)
        .and_then(State::finish);
    match result {
        Ok(()) => {
            set_last_error(err::ERROR_SUCCESS);
            1
        }
        Err(status) => {
            set_last_error(status);
            0
        }
    }
}

#[cfg(test)]
mod tests;
