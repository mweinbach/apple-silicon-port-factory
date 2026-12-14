//! CRYPT_PROVIDER_FUNCTIONS allocation and collection callbacks.
//! Based on Wine 12.0-rc2 dlls/wintrust/{wintrust_main.c,register.c,
//! tests/softpub.c}, Copyright 2001 Rein Klazes, 2006 Paul Vriens,
//! 2007, 2010 Juan Lang, 2010 Andrey Turkin, 2016 Mark Jansen.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

// Keep pointer identity, extents, and retained handles outside the writable
// ABI records. Cleanup must never free a guest-injected address or close an
// arbitrary handle from a modified record.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Allocation {
    Buffer,
    Stores,
    Signers,
    Certificates,
    Private,
    SignerInfo,
    Signature,
}

pub(super) enum Reference {
    Store(Guest),
    Certificate(Guest, Vec<u8>),
    Chain(Guest, Arc<chain::Binding>),
    Message(Guest),
}

impl Reference {
    unsafe fn release(self) {
        match self {
            Self::Store(handle) => {
                crypt32::CertCloseStore(handle.ptr(), 0);
            }
            Self::Certificate(context, _) => {
                crypt32::CertFreeCertificateContext(context.ptr());
            }
            Self::Chain(chain, _) => crypt32::CertFreeCertificateChain(chain.ptr()),
            Self::Message(message) => {
                crypt32::CryptMsgClose(message.ptr());
            }
        }
    }
}

struct Block {
    owner: Guest,
    kind: Allocation,
    len: usize,
    _words: Box<[u64]>,
    retained: Vec<Reference>,
}

static MEMORY: LazyLock<Mutex<HashMap<usize, Block>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn allocate(owner: Guest, kind: Allocation, len: usize) -> Result<Guest> {
    if len > 64 * 1024 * 1024 {
        return Err(err::ERROR_OUTOFMEMORY);
    }
    let words = len.max(1).div_ceil(8);
    let mut storage = Vec::<u64>::new();
    storage
        .try_reserve_exact(words)
        .map_err(|_| err::ERROR_OUTOFMEMORY)?;
    storage.resize(words, 0);
    let mut storage = storage.into_boxed_slice();
    let address = storage.as_mut_ptr() as usize;
    MEMORY.lock().unwrap().insert(
        address,
        Block {
            owner,
            kind,
            len,
            _words: storage,
            retained: Vec::new(),
        },
    );
    Ok(Guest(address))
}

pub(super) fn owned(owner: Guest, address: Guest, kind: Allocation, len: usize) -> bool {
    MEMORY
        .lock()
        .unwrap()
        .get(&address.0)
        .is_some_and(|block| block.owner == owner && block.kind == kind && block.len >= len)
}

pub(super) unsafe fn attach(owner: Guest, address: Guest, item: Reference) -> Result<()> {
    let mut blocks = MEMORY.lock().unwrap();
    if let Some(block) = blocks.get_mut(&address.0).filter(|b| b.owner == owner) {
        block.retained.push(item);
        Ok(())
    } else {
        drop(blocks);
        item.release();
        Err(INVALID)
    }
}

pub(super) unsafe fn discard(address: Guest) {
    let old = MEMORY.lock().unwrap().remove(&address.0);
    if let Some(block) = old {
        for item in block.retained {
            item.release();
        }
    }
}

unsafe extern "win64" fn alloc(size: u32) -> *mut c_void {
    match allocate(Guest(0), Allocation::Buffer, size as usize) {
        Ok(address) => address.ptr(),
        Err(error) => {
            set_last_error(error);
            null_mut()
        }
    }
}

unsafe extern "win64" fn free(address: *mut c_void) {
    // The raw deallocator has no provider context. A caller directly freeing
    // an array is responsible for closing its individual handles first.
    if !address.is_null() && MEMORY.lock().unwrap().remove(&(address as usize)).is_none() {
        set_last_error(INVALID);
    }
}

// Replace only our own arrays. Keep the previous array live until all guest
// input has been copied and both header fields can be committed.
pub(super) unsafe fn replace(
    owner: Guest,
    base: Guest,
    count_offset: usize,
    ptr_offset: usize,
    kind: Allocation,
    stride: usize,
    bytes: &[u8],
) -> Result<Guest> {
    let count = base.u32(count_offset)? as usize;
    let old = base.pointer(ptr_offset)?;
    if (old.0 == 0 && count != 0) || (old.0 != 0 && !owned(owner, old, kind, count * stride)) {
        return Err(INVALID);
    }
    base.span(ptr_offset + 8, true)?;
    let new = allocate(owner, kind, bytes.len())?;
    if let Err(error) = new
        .write(0, bytes)
        .and_then(|()| base.put_ptr(ptr_offset, new))
        .and_then(|()| base.put_u32(count_offset, (bytes.len() / stride) as u32))
    {
        let _ = base.put_ptr(ptr_offset, old);
        discard(new);
        return Err(error);
    }
    if old.0 != 0 {
        let mut blocks = MEMORY.lock().unwrap();
        if let Some(prior) = blocks.remove(&old.0) {
            if let Some(next) = blocks.get_mut(&new.0) {
                next.retained = prior.retained;
            }
        }
    }
    Ok(new)
}

unsafe fn append(
    data: Guest,
    base: Guest,
    offset: usize,
    kind: Allocation,
    limit: usize,
    value: &[u8],
) -> Result<Guest> {
    let count_offset = offset
        - if kind == Allocation::Certificates {
            4
        } else {
            8
        };
    let count = base.u32(count_offset)? as usize;
    let previous = base.pointer(offset)?;
    let stride = value.len();
    if count >= limit || (count > 0 && !owned(data, previous, kind, count * stride)) {
        return Err(INVALID);
    }
    let mut bytes = previous.bytes(count * stride, limit * stride)?;
    bytes.extend_from_slice(value);
    replace(data, base, count_offset, offset, kind, stride, &bytes)
}

pub(in crate::misc::wintrust) unsafe fn add_store(data: Guest, store: Guest) -> Result<()> {
    provider(data)?;
    let mut size = 0;
    if crypt32::CertGetStoreProperty(store.ptr(), 14, null_mut(), &mut size) == 0 {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let array = append(
        data,
        data,
        STORES,
        Allocation::Stores,
        MAX_CMS_CERTS,
        &store.0.to_le_bytes(),
    )?;
    let duplicate = Guest::new(crypt32::CertDuplicateStore(store.ptr()));
    attach(data, array, Reference::Store(duplicate))
}

unsafe extern "win64" fn add_store_callback(data: *mut c_void, store: *mut c_void) -> i32 {
    boolean(add_store(Guest::new(data), Guest::new(store)))
}

pub(super) unsafe fn add_signer(data: Guest, index: u32, entry: Guest) -> Result<()> {
    provider(data)?;
    let count = data.u32(SIGNERS - 8)?;
    if index > count {
        return Err(INVALID);
    }
    let cb = entry.u32(0)? as usize;
    if cb > SIGNER_SIZE || (cb != 0 && cb < 4) {
        return Err(INVALID);
    }
    let mut record = [0u8; SIGNER_SIZE];
    record[..cb].copy_from_slice(&entry.bytes(cb, SIGNER_SIZE)?);
    // Nested caller arrays have no associated retained handles. Reject
    // that ownership transfer instead of accepting an unusable signer.
    if record[12..24].iter().chain(&record[44..]).any(|&b| b != 0) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    append(
        data,
        data,
        SIGNERS,
        Allocation::Signers,
        MAX_CMS_SIGNERS,
        &record,
    )?;
    Ok(())
}

unsafe extern "win64" fn add_signer_callback(
    data: *mut c_void,
    counter: i32,
    index: u32,
    input: *const c_void,
) -> i32 {
    if counter != 0 {
        return boolean(Err(INVALID));
    }
    boolean(add_signer(Guest::new(data), index, Guest::new(input)))
}

pub(super) unsafe fn add_cert(data: Guest, index: u32, context: Guest) -> Result<()> {
    provider(data)?;
    let current = signer(data, index as usize)?;
    if !owned(
        data,
        data.pointer(SIGNERS)?,
        Allocation::Signers,
        (index as usize + 1) * SIGNER_SIZE,
    ) || current.pointer(CHAIN)?.0 != 0
    {
        return Err(INVALID);
    }
    let digest = super::super::Digest::Sha256.hash(&cert_der(context)?);
    let mut record = [0u8; CERT_SIZE];
    record[..4].copy_from_slice(&(CERT_SIZE as u32).to_le_bytes());
    record[8..16].copy_from_slice(&context.0.to_le_bytes());
    let array = append(
        data,
        current,
        CERTS,
        Allocation::Certificates,
        MAX_CMS_CERTS,
        &record,
    )?;
    let duplicate = Guest::new(crypt32::CertDuplicateCertificateContext(context.ptr()));
    attach(data, array, Reference::Certificate(duplicate, digest))
}

unsafe extern "win64" fn add_cert_callback(
    data: *mut c_void,
    index: u32,
    counter: i32,
    _counter_index: u32,
    cert: *const c_void,
) -> i32 {
    if counter != 0 {
        return boolean(Err(INVALID));
    }
    boolean(add_cert(Guest::new(data), index, Guest::new(cert)))
}

unsafe fn add_private(data: Guest, input: Guest) -> Result<()> {
    provider(data)?;
    const SIZE: usize = size_of::<CryptProviderPrivData>();
    if input.u32(0)? != SIZE as u32 {
        return Err(INVALID);
    }
    let entry = input.read::<SIZE>(0)?;
    let count = data.u32(PRIVATE - 8)? as usize;
    let entries = data.pointer(PRIVATE)?;
    if count > MAX_CMS_CERTS
        || (count != 0 && !owned(data, entries, Allocation::Private, count * SIZE))
    {
        return Err(INVALID);
    }
    for i in 0..count {
        if entries.read::<16>(i * SIZE + 4)? == entry[4..20] {
            return entries.write(i * SIZE, &entry);
        }
    }
    append(
        data,
        data,
        PRIVATE,
        Allocation::Private,
        MAX_CMS_CERTS,
        &entry,
    )?;
    Ok(())
}

unsafe extern "win64" fn add_private_callback(data: *mut c_void, input: *const c_void) -> i32 {
    boolean(add_private(Guest::new(data), Guest::new(input)))
}

pub(in crate::misc::wintrust) fn utility_functions() -> [usize; 6] {
    [
        alloc as *const () as usize,
        free as *const () as usize,
        add_store_callback as *const () as usize,
        add_signer_callback as *const () as usize,
        add_cert_callback as *const () as usize,
        add_private_callback as *const () as usize,
    ]
}

pub(super) unsafe fn cleanup(data: Guest) -> Result<()> {
    data.span(PROVIDER_SIZE, true)?;
    for (offset, kind) in [
        (STORES, Allocation::Stores),
        (SIGNERS, Allocation::Signers),
        (PRIVATE, Allocation::Private),
    ] {
        let array = data.pointer(offset)?;
        if (array.0 != 0 && !owned(data, array, kind, 0))
            || (array.0 == 0 && data.u32(offset - 8)? != 0)
        {
            return Err(INVALID);
        }
    }
    if data.u32(offset_of!(CryptProviderData, f_opened_file))? != 0 {
        // A caller-owned file or an opaque WVT state must not be closed here.
        return Err(INVALID);
    }
    let extended = data.u32(0)? as usize >= PROVIDER_SIZE + 8;
    if extended && data.pointer(PROVIDER_SIZE)?.0 != 0 {
        let state = data.pointer(PROVIDER_SIZE)?;
        if !owned(data, state, Allocation::Signature, 0) {
            return Err(INVALID);
        }
        data.span(PROVIDER_SIZE + 8, true)?;
    }
    messages::remove(data)?;
    for offset in [STORES, SIGNERS, PRIVATE] {
        data.put_ptr(offset, Guest(0))?;
        data.put_u32(offset - 8, 0)?;
    }
    if extended {
        data.put_ptr(PROVIDER_SIZE, Guest(0))?;
    }
    let blocks: Vec<_> = {
        let mut memory = MEMORY.lock().unwrap();
        let keys: Vec<_> = memory
            .iter()
            .filter(|(_, block)| block.owner == data)
            .map(|(&address, _)| address)
            .collect();
        keys.into_iter()
            .filter_map(|address| memory.remove(&address))
            .collect()
    };
    for block in blocks {
        for reference in block.retained {
            reference.release();
        }
    }
    Ok(())
}

pub(super) fn binding(owner: Guest, certs: Guest, chain: Guest) -> Option<Arc<chain::Binding>> {
    let memory = MEMORY.lock().unwrap();
    let block = memory.get(&certs.0)?;
    if block.owner != owner || block.kind != Allocation::Certificates {
        return None;
    }
    block.retained.iter().find_map(|item| match item {
        Reference::Chain(handle, binding) if *handle == chain => Some(binding.clone()),
        _ => None,
    })
}

pub(super) unsafe fn check_leaf(owner: Guest, certs: Guest, leaf: Guest) -> Result<()> {
    let digest = {
        let memory = MEMORY.lock().unwrap();
        let block = memory
            .get(&certs.0)
            .filter(|block| block.owner == owner && block.kind == Allocation::Certificates)
            .ok_or(INVALID)?;
        match block.retained.first() {
            Some(Reference::Certificate(original, digest)) if *original == leaf => digest.clone(),
            _ => return Err(BAD_DIGEST),
        }
    };
    // The underlying Crypt32 API can also be called with a raw context.
    // Check that both the header and DER are directly readable before it
    // accesses them. Retain the original context for stored EKU policy.
    let size = leaf.u32(offset_of!(CertContext, cb_cert_encoded))? as usize;
    let encoded = leaf.pointer(offset_of!(CertContext, pb_cert_encoded))?;
    if size > 4 * 1024 * 1024
        || crate::kernel32::memory::inaccessible(leaf.0, size_of::<CertContext>(), false).is_some()
        || crate::kernel32::memory::inaccessible(encoded.0, size, false).is_some()
    {
        return Err(INVALID);
    }
    if super::super::Digest::Sha256.hash(&cert_der(leaf)?) != digest {
        return Err(BAD_DIGEST);
    }
    Ok(())
}

pub(super) unsafe fn store_list(owner: Guest) -> Result<Vec<Guest>> {
    let count = owner.u32(STORES - 8)? as usize;
    let array = owner.pointer(STORES)?;
    if count == 0 && array.0 == 0 {
        return Ok(Vec::new());
    }
    if count > MAX_CMS_CERTS {
        return Err(INVALID);
    }
    let handles = {
        let memory = MEMORY.lock().unwrap();
        let block = memory
            .get(&array.0)
            .filter(|b| b.owner == owner && b.kind == Allocation::Stores && b.len == count * 8)
            .ok_or(INVALID)?;
        block
            .retained
            .iter()
            .map(|item| match item {
                Reference::Store(handle) => Ok(*handle),
                _ => Err(INVALID),
            })
            .collect::<Result<Vec<_>>>()?
    };
    if handles.len() != count {
        return Err(INVALID);
    }
    for (i, handle) in handles.iter().enumerate() {
        if array.pointer(i * 8)? != *handle {
            return Err(BAD_DIGEST);
        }
    }
    Ok(handles)
}
