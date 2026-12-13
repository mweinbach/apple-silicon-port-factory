//! Process-local Winsock provider metadata. ABI and error handling follow
//! Wine 12.0-rc2 include/ws2spi.h and dlls/ws2_32/{protocol,tests/protocol}.c.
//! Copyright (C) 1993-1997 John Brezak, Erik Bos, Alex Korobka, 2001 Patrik
//! Stridvall, Stefan Leichter, 2004 Hans Leidekker, 2005 Marcus Meissner,
//! 2006-2008 Kai Blin. LGPL-2.1-or-later.
//!
//! Changes apply only to this guest process. There is no host provider
//! installation or system-wide Winsock catalog.
use super::*;
use crate::com::Guid;
use crate::misc::mswsock::storage::{read, readable, writable};

const COUNT: usize = SOCKET_PROTOCOLS.len();
const WSAEINVALIDPROVIDER: u32 = 10105;

/// WSCWriteProviderOrder and WSCSetApplicationCategory require membership
/// in BUILTIN\Administrators. Consult the guest's token, never host credentials.
pub(super) fn can_write() -> bool {
    // S-1-5-32-544
    let administrators = [1u8, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
    let mut member = FALSE;
    unsafe {
        crate::advapi32::CheckTokenMembership(
            std::ptr::null_mut(),
            administrators.as_ptr().cast(),
            &mut member,
        ) != FALSE
            && member != FALSE
    }
}

static ORDER: LazyLock<Mutex<[usize; COUNT]>> =
    LazyLock::new(|| Mutex::new(std::array::from_fn(|i| i)));

pub(super) fn protocols() -> [&'static SocketProtocol; COUNT] {
    let indices = *ORDER.lock().unwrap();
    indices.map(|i| &SOCKET_PROTOCOLS[i])
}

/// The ordering APIs return a Winsock error code directly. Validate a full
/// permutation before publishing it. Never inspect entries beyond count.
pub(super) unsafe fn reorder(entries: *const u32, count: u32) -> i32 {
    if entries.is_null() || count as usize != COUNT {
        return WSAEINVAL as i32;
    }
    if readable(entries, count).is_err() {
        return WSAEFAULT as i32;
    }
    let mut indices = [0; COUNT];
    let mut seen = [false; COUNT];
    for (i, index) in indices.iter_mut().enumerate() {
        let id = entries.add(i).read_unaligned();
        let Some(position) = SOCKET_PROTOCOLS.iter().position(|p| p.catalog == id) else {
            return WSAEINVAL as i32;
        };
        if seen[position] {
            return WSAEINVAL as i32;
        }
        seen[position] = true;
        *index = position;
    }
    if !can_write() {
        return WSANO_RECOVERY as i32;
    }
    publish_order(indices);
    0
}

fn publish_order(indices: [usize; COUNT]) {
    notification::publish(|| {
        let mut order = ORDER.lock().unwrap();
        let changed = *order != indices;
        *order = indices;
        changed
    });
}

// SPI calls report errors through lpErrno, independently of thread LastError.
pub(super) unsafe fn failure(error: *mut i32, code: u32) -> i32 {
    if writable(error, 1).is_ok() {
        error.write_unaligned(code as i32);
    }
    SOCKET_ERROR
}

pub(super) unsafe fn path(
    provider: *const Guid,
    output: *mut u16,
    len: *mut i32,
    error: *mut i32,
) -> i32 {
    let Ok(id) = read(provider) else {
        return failure(error, WSAEFAULT);
    };
    if writable(error, 1).is_err() || writable(len, 1).is_err() {
        return failure(error, WSAEFAULT);
    }
    let capacity = len.read_unaligned();
    if capacity <= 0 || !SOCKET_PROTOCOLS.iter().any(|p| p.provider_guid() == id) {
        return failure(error, WSAEINVAL);
    }
    // Both base providers expose their extensions through the guest's
    // MSWSOCK module. Return the same Windows directory as GetSystemDirectoryW.
    let name = format!(r"{}\mswsock.dll", crate::kernel32::sysinfo::SYSTEM_DIR);
    let needed = name.encode_utf16().count() + 1;
    if (capacity as usize) < needed || writable(output, needed).is_err() {
        len.write_unaligned(needed as i32);
        return failure(error, WSAEFAULT);
    }
    crate::strings::write_wide_z(output, needed, &name);
    len.write_unaligned(needed as i32);
    0
}

pub(super) unsafe fn info(
    provider: *const Guid,
    kind: i32,
    output: *mut u8,
    size: *mut usize,
    flags: u32,
    error: *mut i32,
) -> i32 {
    if writable(error, 1).is_err() {
        return SOCKET_ERROR;
    }
    let Ok(id) = read(provider) else {
        return failure(error, WSAEFAULT);
    };
    // Wine's Windows conformance test observes WSANO_RECOVERY for GUID_NULL
    // before the information type or output buffer is inspected.
    if id == Guid::default() {
        return failure(error, WSANO_RECOVERY);
    }
    if !SOCKET_PROTOCOLS.iter().any(|p| p.provider_guid() == id) {
        return failure(error, WSAEINVALIDPROVIDER);
    }
    // ProviderInfoLspCategories is a DWORD. ProviderInfoAudit is reserved.
    if kind == 1 {
        return failure(error, err::ERROR_CALL_NOT_IMPLEMENTED);
    }
    if kind != 0 || flags != 0 {
        return failure(error, WSAEINVAL);
    }
    if writable(size, 1).is_err() {
        return failure(error, WSAEFAULT);
    }
    let capacity = size.read_unaligned();
    size.write_unaligned(4);
    if capacity < 4 || writable(output, 4).is_err() {
        return failure(error, WSAEFAULT);
    }
    // Every provider advertised by write_info is a BASE_PROTOCOL (chain
    // length 1). None contributes a layered service provider category.
    output.cast::<u32>().write_unaligned(0);
    0
}

#[derive(Hash, PartialEq, Eq)]
pub(super) struct Application {
    image: Vec<u16>,
    extra: Vec<u16>,
}

static CATEGORIES: LazyLock<Mutex<HashMap<Application, u32>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

unsafe fn counted_identity(ptr: *const u16, len: u32, image: bool) -> Result<Vec<u16>, u32> {
    // Lengths exclude the NUL. A path is required, the extra command
    // line discriminator is optional. Never read past the counted input.
    if len > 32_767 || (len != 0 && ptr.is_null()) || (image && len == 0) {
        return Err(WSAEINVAL);
    }
    readable(ptr, len)?;
    let mut units = Vec::with_capacity(len as usize);
    for i in 0..len as usize {
        let ch = ptr.add(i).read_unaligned();
        if ch == 0 {
            return Err(WSAEINVAL);
        }
        units.push(ch);
    }
    if image {
        let image = String::from_utf16(&units).map_err(|_| WSAEINVAL)?;
        units = crate::path::absolute(&image)
            .encode_utf16()
            .map(crate::strings::wupper)
            .collect();
    }
    Ok(units)
}

impl Application {
    pub(super) unsafe fn new(
        image: *const u16,
        image_len: u32,
        extra: *const u16,
        extra_len: u32,
    ) -> Result<Self, u32> {
        Ok(Self {
            image: counted_identity(image, image_len, true)?,
            extra: counted_identity(extra, extra_len, false)?,
        })
    }

    pub(super) fn categories(&self) -> Option<u32> {
        CATEGORIES.lock().unwrap().get(self).copied()
    }

    pub(super) fn set_categories(self, mask: u32) -> Option<u32> {
        // WSCSetApplicationCategory adds permissions to an existing entry.
        let mut categories = CATEGORIES.lock().unwrap();
        let previous = categories.get(&self).copied();
        categories.insert(self, previous.unwrap_or(0) | mask);
        previous
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn spi_path_and_lsp_queries_use_the_enumerated_base_provider_ids() {
        unsafe {
            let _: unsafe extern "win64" fn(*const Guid, *mut u16, *mut i32, *mut i32) -> i32 =
                WSCGetProviderPath;
            let _: unsafe extern "win64" fn(
                *const Guid,
                i32,
                *mut u8,
                *mut usize,
                u32,
                *mut i32,
            ) -> i32 = WSCGetProviderInfo;
            let mut storage = [0xa5u8; 18];
            let error = storage.as_mut_ptr().add(1).cast::<i32>();
            let len = storage.as_mut_ptr().add(5).cast::<i32>();
            let size = storage.as_mut_ptr().add(9).cast::<usize>();
            let mut out = [0xddu8; 258];
            let output = out.as_mut_ptr().add(1);
            WSASetLastError(37);
            assert_eq!(
                WSCGetProviderPath(null(), null_mut(), null_mut(), error),
                SOCKET_ERROR
            );
            assert_eq!(error.read_unaligned(), WSAEFAULT as i32);
            let unknown = Guid::default();
            len.write_unaligned(128);
            assert_eq!(
                WSCGetProviderPath(&unknown, output.cast(), len, error),
                SOCKET_ERROR
            );
            assert_eq!(
                (error.read_unaligned(), len.read_unaligned()),
                (WSAEINVAL as i32, 128)
            );
            assert_eq!(
                WSCGetProviderInfo(&unknown, -1, null_mut(), null_mut(), 0, error),
                SOCKET_ERROR
            );
            assert_eq!(error.read_unaligned(), WSANO_RECOVERY as i32);
            assert_eq!(
                WSCGetProviderInfo(null(), 0, null_mut(), null_mut(), 0, error),
                SOCKET_ERROR
            );
            assert_eq!(error.read_unaligned(), WSAEFAULT as i32);
            assert_eq!(WSAGetLastError(), 37);

            let mut catalog = [0xa5u8; COUNT * 628 + 2];
            let mut capacity = (COUNT * 628) as u32;
            let start = catalog.as_mut_ptr().add(1);
            assert_eq!(
                WSCEnumProtocols(null(), start, &mut capacity, error),
                COUNT as i32
            );
            for index in 0..COUNT {
                let id = start.add(index * 628 + 20).cast::<Guid>();
                len.write_unaligned(1);
                out.fill(0xdd);
                assert_eq!(
                    WSCGetProviderPath(id, output.cast(), len, error),
                    SOCKET_ERROR
                );
                assert_eq!(error.read_unaligned(), WSAEFAULT as i32);
                let required = len.read_unaligned() as usize;
                assert!((2..=128).contains(&required));
                assert_eq!(out, [0xdd; 258]);
                assert_eq!(WSCGetProviderPath(id, output.cast(), len, error), 0);
                let name = crate::strings::from_wide(output.cast());
                assert_eq!(
                    name,
                    format!(r"{}\mswsock.dll", crate::kernel32::sysinfo::SYSTEM_DIR)
                );
                assert_eq!(required, name.encode_utf16().count() + 1);
                assert_eq!((out[0], out[1 + required * 2]), (0xdd, 0xdd));

                out.fill(0xdd);
                size.write_unaligned(3);
                assert_eq!(
                    WSCGetProviderInfo(id, 0, output, size, 0, error),
                    SOCKET_ERROR
                );
                assert_eq!(
                    (error.read_unaligned(), size.read_unaligned()),
                    (WSAEFAULT as i32, 4)
                );
                assert_eq!(out, [0xdd; 258]);
                assert_eq!(
                    WSCGetProviderInfo(id, 0, output, size, 1, error),
                    SOCKET_ERROR
                );
                assert_eq!(error.read_unaligned(), WSAEINVAL as i32);
                assert_eq!(WSCGetProviderInfo(id, 0, output, size, 0, error), 0);
                assert_eq!(&out[..6], &[0xdd, 0, 0, 0, 0, 0xdd]);
            }
            assert_eq!((storage[0], storage[17]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn catalog_reordering_commits_only_a_full_permutation() {
        struct Restore([usize; COUNT]);
        impl Drop for Restore {
            fn drop(&mut self) {
                *ORDER.lock().unwrap() = self.0;
            }
        }
        unsafe {
            let _: unsafe extern "win64" fn(*const u32, u32) -> i32 = WSCWriteProviderOrder;
            let _restore = Restore(*ORDER.lock().unwrap());
            let mut expected = protocols().map(|p| p.catalog);
            expected.reverse();
            let mut bytes = [0u8; COUNT * 4 + 1];
            let ids = bytes.as_mut_ptr().add(1).cast::<u32>();
            for (i, id) in expected.into_iter().enumerate() {
                ids.add(i).write_unaligned(id);
            }
            let count = COUNT as u32;
            let before = protocols().map(|p| p.catalog);
            let mut data = [0; 408];
            assert_eq!(WSAStartup(0x0202, data.as_mut_ptr()), 0);
            let mut h = null_mut();
            let mut ov: OVERLAPPED = std::mem::zeroed();
            assert_eq!(WSAProviderConfigChange(&mut h, null_mut(), 0), 0);
            assert_eq!(WSAProviderConfigChange(&mut h, &mut ov, 0), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            if can_write() {
                assert_eq!(WSCWriteProviderOrder(ids, count), 0);
            } else {
                assert_eq!(WSCWriteProviderOrder(ids, count), WSANO_RECOVERY as i32);
                assert_eq!(protocols().map(|p| p.catalog), before);
                assert_eq!(load_ov_internal(&mut ov), STATUS_PENDING);
                // Exercise publication separately without changing the token.
                let mut order = *ORDER.lock().unwrap();
                order.reverse();
                publish_order(order);
            }
            assert_eq!(load_ov_internal(&mut ov), STATUS_SUCCESS);
            assert_eq!(crate::kernel32::threads::CloseHandle(h), TRUE);
            assert_eq!(WSACleanup(), 0);
            assert_eq!(ordered_protocols().map(|p| p.catalog), expected);
            assert_eq!(find_socket_protocol(0, 0, 0).unwrap().catalog, expected[0]);
            ids.write_unaligned(expected[1]);
            assert_eq!(WSCWriteProviderOrder(ids, count), WSAEINVAL as i32);
            ids.write_unaligned(0xffff);
            assert_eq!(WSCWriteProviderOrder(ids, count), WSAEINVAL as i32);
            assert_eq!(WSCWriteProviderOrder(null(), count), WSAEINVAL as i32);
            assert_eq!(WSCWriteProviderOrder(ids, count - 1), WSAEINVAL as i32);
            let mut catalog = [0u8; COUNT * 372];
            let mut capacity = catalog.len() as u32;
            assert_eq!(
                WSAEnumProtocolsA(null(), catalog.as_mut_ptr(), &mut capacity),
                COUNT as i32
            );
            for (row, id) in catalog.chunks_exact(372).zip(expected) {
                assert_eq!(row.as_ptr().add(36).cast::<u32>().read_unaligned(), id);
            }
            // MSWSOCK exposes the same order in legacy PROTOCOL_INFO
            // records, where the family and protocol live at +4 and +20.
            let mut legacy = [0xa5u8; COUNT * 96 + 2];
            let out = legacy.as_mut_ptr().add(1);
            capacity = (legacy.len() - 2) as u32;
            assert_eq!(
                crate::misc::mswsock::EnumProtocolsW(null(), out, &mut capacity),
                COUNT as i32
            );
            for (index, id) in expected.into_iter().enumerate() {
                let protocol = SOCKET_PROTOCOLS.iter().find(|p| p.catalog == id).unwrap();
                let row = out.add(index * 40);
                assert_eq!(row.add(4).cast::<i32>().read_unaligned(), protocol.family);
                assert_eq!(
                    row.add(20).cast::<i32>().read_unaligned(),
                    protocol.protocol
                );
                let name = row.add(32).cast::<*const u16>().read_unaligned();
                assert_eq!(crate::strings::from_wide(name), protocol.name);
            }
            assert_eq!((legacy[0], legacy[legacy.len() - 1]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn application_categories_key_on_counted_path_and_extra() {
        unsafe {
            let _: unsafe extern "win64" fn(
                *const u16,
                u32,
                *const u16,
                u32,
                *mut u32,
                *mut i32,
            ) -> i32 = WSCGetApplicationCategory;
            let _: unsafe extern "win64" fn(
                *const u16,
                u32,
                *const u16,
                u32,
                u32,
                *mut u32,
                *mut i32,
            ) -> i32 = WSCSetApplicationCategory;
            let mut bytes = [0xa5u8; 56];
            let image = bytes.as_mut_ptr().add(1).cast::<u16>();
            let output = bytes.as_mut_ptr().add(47).cast::<u32>();
            let error = bytes.as_mut_ptr().add(51).cast::<i32>();
            let n = crate::strings::write_wide_z(image, 23, r"C:\bin\spi-test.exe") as u32;
            let key = [b'x' as u16];
            let signature = || Application::new(image, n, key.as_ptr(), 1).unwrap();
            let old = CATEGORIES.lock().unwrap().remove(&signature());
            assert_eq!(
                WSCGetApplicationCategory(image, 0, null(), 0, output, error),
                SOCKET_ERROR
            );
            assert_eq!(error.read_unaligned(), WSAEINVAL as i32);
            assert_eq!(
                WSCSetApplicationCategory(image, n, null(), 1, 0x80, output, error),
                SOCKET_ERROR
            );
            assert_eq!(error.read_unaligned(), WSAEINVAL as i32);
            assert_eq!(
                WSCGetApplicationCategory(image, n, key.as_ptr(), 1, output, error),
                SOCKET_ERROR
            );
            assert_eq!(error.read_unaligned(), WSASERVICE_NOT_FOUND as i32);
            assert_eq!(output.read_unaligned(), 0xa5a5_a5a5);
            let rc = WSCSetApplicationCategory(image, n, key.as_ptr(), 1, 0x80, output, error);
            if can_write() {
                assert_eq!(rc, 0);
                assert_eq!(output.read_unaligned(), 0);
            } else {
                assert_eq!(
                    (rc, error.read_unaligned()),
                    (SOCKET_ERROR, WSANO_RECOVERY as i32)
                );
                assert_eq!(output.read_unaligned(), 0xa5a5_a5a5);
                assert_eq!(signature().categories(), None);
                assert_eq!(signature().set_categories(0x80), None);
            }
            image.write_unaligned(b'c' as u16);
            assert_eq!(signature().set_categories(0x12), Some(0x80));
            assert_eq!(
                WSCGetApplicationCategory(image, n, key.as_ptr(), 1, output, error),
                0
            );
            assert_eq!(output.read_unaligned(), 0x92);
            let mut categories = CATEGORIES.lock().unwrap();
            categories.remove(&signature());
            if let Some(mask) = old {
                categories.insert(signature(), mask);
            }
            assert_eq!((bytes[0], bytes[55]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn protocol_enumeration_validates_each_span_before_output() {
        unsafe {
            let mut bytes = [0xa5u8; 2 * 372 + 2];
            let out = bytes.as_mut_ptr().add(1);
            let mut len = 2 * 372;
            let mut error = -1;
            let mut filter = [0xa5u8; 10];
            let input = filter.as_mut_ptr().add(1).cast::<i32>();
            input.write_unaligned(libc::IPPROTO_TCP);
            input.add(1).write_unaligned(0);
            assert_eq!(
                WSAEnumProtocolsA(1usize as *const _, out, &mut len),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(
                WSAEnumProtocolsA(input, 1usize as *mut _, &mut len),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(
                WSAEnumProtocolsA(input, out, 1usize as *mut _),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(
                WSCEnumProtocols(input, out, &mut len, 1usize as *mut _),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(
                WSCEnumProtocols32(1usize as *const _, out, &mut len, &mut error),
                SOCKET_ERROR
            );
            assert_eq!(error, WSAEFAULT as i32);
            assert_eq!(len, 2 * 372);
            assert_eq!(bytes, [0xa5; 2 * 372 + 2]);
            assert_eq!(WSAEnumProtocolsA(input, out, &mut len), 2);
            for offset in [0, 372] {
                assert_eq!(
                    out.add(offset + 92).cast::<i32>().read_unaligned(),
                    libc::IPPROTO_TCP
                );
            }
            assert_eq!(
                (bytes[0], bytes[745], filter[0], filter[9]),
                (0xa5, 0xa5, 0xa5, 0xa5)
            );
        }
    }
}
