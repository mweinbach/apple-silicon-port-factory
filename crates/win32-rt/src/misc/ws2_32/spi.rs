//! Guest Winsock provider *configuration*. Declarations from ws2spi.h in
//! the Windows SDK and Wine 12.0-rc2. Errors and active/catalog distinctions
//! follow the Microsoft Learn WSCInstallProvider, WSCUpdateProvider,
//! WSCEnableNSProvider and WPUCompleteOverlappedRequest contracts.
//!
//! Configuration is process-local. A changed catalog affects administrative
//! queries and change watches. The already-loaded Winsock keeps its active
//! protocol and namespace providers. Never load a DLL supplied to these APIs.

use super::*;
use crate::com::Guid;
use crate::misc::mswsock::storage::{read, readable, string, writable};

type ProtocolInfo = [u8; WSA_PROTOCOL_INFOW_SIZE];

#[derive(Clone, PartialEq)]
struct Provider {
    path: String,
    entries: Vec<ProtocolInfo>,
}

#[derive(PartialEq)]
struct Namespace {
    name: String,
    path: String,
    namespace: u32,
    version: u32,
    enabled: bool,
}

struct Config {
    native: HashMap<Guid, Provider>,
    wow: HashMap<Guid, Provider>,
    namespaces: HashMap<Guid, Namespace>,
}

impl Config {
    fn new() -> Self {
        let mut native = HashMap::new();
        for protocol in SOCKET_PROTOCOLS {
            let provider = native
                .entry(protocol.provider_guid())
                .or_insert_with(|| Provider {
                    path: format!(r"{}\mswsock.dll", crate::kernel32::sysinfo::SYSTEM_DIR),
                    entries: Vec::new(),
                });
            let mut bytes = [0; WSA_PROTOCOL_INFOW_SIZE];
            unsafe { protocol.write_info(bytes.as_mut_ptr(), true) };
            provider.entries.push(bytes);
        }
        let namespaces = [
            (addrinfo::TCPIP, addrinfo::NS_DNS, "Tcpip"),
            (
                addrinfo::NLA,
                addrinfo::NS_NLA,
                "Network Location Awareness",
            ),
        ]
        .into_iter()
        .map(|(id, namespace, name)| {
            (
                Guid::from_bytes(id),
                Namespace {
                    name: name.to_owned(),
                    path: String::new(),
                    namespace,
                    version: 0,
                    enabled: true,
                },
            )
        })
        .collect();
        Self {
            wow: native.clone(),
            native,
            namespaces,
        }
    }

    fn configure(&mut self, id: Guid, provider: Provider, action: Action) -> Result<bool, u32> {
        match action {
            Action::Update => {
                let current = self.native.get_mut(&id).ok_or(WSAEINVAL)?;
                if *current == provider {
                    return Ok(false);
                }
                *current = provider;
            }
            Action::Install | Action::InstallBoth => {
                let both = matches!(action, Action::InstallBoth);
                if self.native.contains_key(&id) || (both && self.wow.contains_key(&id)) {
                    return Err(WSANO_RECOVERY);
                }
                self.native
                    .try_reserve(1)
                    .map_err(|_| WSA_NOT_ENOUGH_MEMORY)?;
                if both {
                    self.wow.try_reserve(1).map_err(|_| WSA_NOT_ENOUGH_MEMORY)?;
                    self.wow.insert(id, provider.clone());
                }
                self.native.insert(id, provider);
            }
        }
        Ok(true)
    }

    fn install_namespace(&mut self, id: Guid, entry: Namespace) -> Result<bool, u32> {
        if self.namespaces.contains_key(&id) {
            return Err(WSANO_RECOVERY);
        }
        self.namespaces
            .try_reserve(1)
            .map_err(|_| WSA_NOT_ENOUGH_MEMORY)?;
        self.namespaces.insert(id, entry);
        Ok(true)
    }
}

static CONFIG: LazyLock<Mutex<Config>> = LazyLock::new(|| Mutex::new(Config::new()));

pub(super) fn configured_path(id: Guid) -> Option<String> {
    CONFIG
        .lock()
        .unwrap()
        .native
        .get(&id)
        .map(|p| p.path.clone())
}

// Both the access check and installation operate exclusively in guest state.
// Drop the config guard before delivering events, including on no-op writes.
fn change(write: impl FnOnce(&mut Config) -> Result<bool, u32>) -> Result<(), u32> {
    if !catalog::can_write() {
        return Err(WSANO_RECOVERY);
    }
    let mut result = Ok(());
    notification::publish(|| match write(&mut CONFIG.lock().unwrap()) {
        Ok(changed) => changed,
        Err(code) => {
            result = Err(code);
            false
        }
    });
    result
}

unsafe fn provider_id(ptr: *const Guid) -> Result<Guid, u32> {
    let id = read(ptr)?;
    if id == Guid::ZERO {
        return Err(WSAEINVAL);
    }
    Ok(id)
}

unsafe fn nonempty(ptr: *const u16) -> Result<String, u32> {
    if ptr.is_null() {
        return Err(WSAEFAULT);
    }
    let value = string(ptr.cast(), true)?;
    if value.is_empty() || value.encode_utf16().count() > 32_767 {
        return Err(WSAEINVAL);
    }
    Ok(value)
}

#[derive(Clone, Copy)]
enum Action {
    Install,
    InstallBoth,
    Update,
}

unsafe fn provider(
    ptr: *const Guid,
    path: *const u16,
    info: *const u8,
    count: u32,
    error: *mut i32,
    action: Action,
) -> i32 {
    if writable(error, 1).is_err() {
        return SOCKET_ERROR;
    }
    let result = (|| {
        let id = provider_id(ptr)?;
        let path = nonempty(path)?;
        if count == 0 {
            return Err(WSAEINVAL);
        }
        let records = info.cast::<ProtocolInfo>();
        readable(records, count)?;
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(count as usize)
            .map_err(|_| WSA_NOT_ENOUGH_MEMORY)?;
        for i in 0..count as usize {
            let mut record = records.add(i).read_unaligned();
            let chain = i32::from_le_bytes(record[40..44].try_into().unwrap());
            // ProtocolChain is a count followed by MAX_PROTOCOL_CHAIN (7)
            // DWORDs. szProtocol holds 256 UTF-16 units including its NUL.
            if !(0..=7).contains(&chain)
                || !record[116..].chunks_exact(2).any(|unit| unit == [0, 0])
            {
                return Err(WSAEINVAL);
            }
            record[20..36].copy_from_slice(&id.to_bytes());
            entries.push(record);
        }
        change(move |config| config.configure(id, Provider { path, entries }, action))
    })();
    result.map_or_else(|code| catalog::failure(error, code), |_| 0)
}

pub unsafe extern "win64" fn WSCInstallProvider(
    id: *const Guid,
    path: *const u16,
    info: *const u8,
    count: u32,
    error: *mut i32,
) -> i32 {
    provider(id, path, info, count, error, Action::Install)
}

pub unsafe extern "win64" fn WSCInstallProvider64_32(
    id: *const Guid,
    path: *const u16,
    info: *const u8,
    count: u32,
    error: *mut i32,
) -> i32 {
    provider(id, path, info, count, error, Action::InstallBoth)
}

pub unsafe extern "win64" fn WSCUpdateProvider(
    id: *const Guid,
    path: *const u16,
    info: *const u8,
    count: u32,
    error: *mut i32,
) -> i32 {
    provider(id, path, info, count, error, Action::Update)
}

pub unsafe extern "win64" fn WSCDeinstallProvider(id: *const Guid, error: *mut i32) -> i32 {
    if writable(error, 1).is_err() {
        return SOCKET_ERROR;
    }
    let result = provider_id(id)
        .and_then(|id| change(|config| config.native.remove(&id).map(|_| true).ok_or(WSAEINVAL)));
    result.map_or_else(|code| catalog::failure(error, code), |_| 0)
}

fn ns_result(result: Result<(), u32>) -> i32 {
    result.map_or_else(|code| err(code, SOCKET_ERROR), |_| 0)
}

pub unsafe extern "win64" fn WSCInstallNameSpace(
    name: *const u16,
    path: *const u16,
    namespace: u32,
    version: u32,
    id: *const Guid,
) -> i32 {
    ns_result((|| {
        let id = provider_id(id)?;
        let name = nonempty(name)?;
        let path = nonempty(path)?;
        if namespace == 0 {
            return Err(WSAEINVAL);
        }
        let entry = Namespace {
            name,
            path,
            namespace,
            version,
            enabled: true,
        };
        change(move |config| config.install_namespace(id, entry))
    })())
}

pub unsafe extern "win64" fn WSCUnInstallNameSpace(id: *const Guid) -> i32 {
    ns_result(provider_id(id).and_then(|id| {
        change(|config| config.namespaces.remove(&id).map(|_| true).ok_or(WSAEINVAL))
    }))
}

pub unsafe extern "win64" fn WSCEnableNSProvider(id: *const Guid, enable: BOOL) -> i32 {
    ns_result(provider_id(id).and_then(|id| {
        change(|config| {
            let entry = config.namespaces.get_mut(&id).ok_or(WSAEINVAL)?;
            let enabled = enable != 0;
            let changed = entry.enabled != enabled;
            entry.enabled = enabled;
            Ok(changed)
        })
    }))
}

/// Microsoft ws2spi.h returns int, not the WSAEVENT used by Wine's stub.
/// Only a socket created by the non-IFS WPUCreateSocketHandle upcall can be
/// completed this way. All current sockets are IFS base sockets. Completing a
/// guest-provided OVERLAPPED for any of them would corrupt another I/O owner.
pub unsafe extern "win64" fn WPUCompleteOverlappedRequest(
    _socket: usize,
    _overlapped: *mut OVERLAPPED,
    _status: u32,
    _bytes: u32,
    error: *mut i32,
) -> i32 {
    catalog::failure(error, WSAEINVAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn installing_both_catalogs_is_atomic_and_updates_keep_the_other_copy() {
        let id = crate::com::guid("b70e9041-858e-49d5-b9fb-543d073d45b0");
        let mut config = Config::new();
        let mut item = config.native.values().next().unwrap().clone();
        item.path = r"C:\guest\provider.dll".into();
        assert_eq!(
            config.configure(id, item.clone(), Action::Update),
            Err(WSAEINVAL)
        );
        assert_eq!(
            config.configure(id, item.clone(), Action::InstallBoth),
            Ok(true)
        );
        assert_eq!(
            config.configure(id, item.clone(), Action::Install),
            Err(WSANO_RECOVERY)
        );
        assert_eq!(
            config.configure(id, item.clone(), Action::Update),
            Ok(false)
        );
        let old = item.clone();
        item.path = r"C:\guest\revised.dll".into();
        assert_eq!(config.configure(id, item.clone(), Action::Update), Ok(true));
        assert!(config.native[&id] == item && config.wow[&id] == old);
        config.native.remove(&id);
        assert_eq!(
            config.configure(id, item, Action::InstallBoth),
            Err(WSANO_RECOVERY)
        );
        assert!(!config.native.contains_key(&id));
        let namespace = || Namespace {
            name: "Local test".into(),
            path: "guest.dll".into(),
            namespace: 12,
            version: 1,
            enabled: true,
        };
        assert_eq!(config.install_namespace(id, namespace()), Ok(true));
        assert_eq!(
            config.install_namespace(id, namespace()),
            Err(WSANO_RECOVERY)
        );
        assert!(config.namespaces[&id].enabled);
    }

    #[test]
    fn spi_admin_checks_validate_odd_guest_input_without_loading_a_dll() {
        unsafe {
            let id = crate::com::guid("3fb38169-c827-4624-ba0d-f979e2ba394c");
            let mut storage = [0xa5u8; 22];
            let ptr = storage.as_mut_ptr().add(1);
            let guid = ptr.cast::<Guid>();
            guid.write_unaligned(id);
            let error = ptr.add(16).cast::<i32>();
            let path = crate::strings::to_wide_z(r"C:\Local\provider.dll");
            let name = crate::strings::to_wide_z("local-test");
            let mut bytes = [0u8; WSA_PROTOCOL_INFOW_SIZE + 1];
            let entry = bytes.as_mut_ptr().add(1);
            SOCKET_PROTOCOLS[0].write_info(entry, true);
            WSASetLastError(1234);
            for install in [
                WSCInstallProvider,
                WSCInstallProvider64_32,
                WSCUpdateProvider,
            ] {
                assert_eq!(
                    install(null(), path.as_ptr(), entry, 1, error),
                    SOCKET_ERROR
                );
                assert_eq!(error.read_unaligned(), WSAEFAULT as i32);
                assert_eq!(install(guid, path.as_ptr(), entry, 0, error), SOCKET_ERROR);
                assert_eq!(error.read_unaligned(), WSAEINVAL as i32);
                entry.add(40).cast::<u32>().write_unaligned(8);
                assert_eq!(install(guid, path.as_ptr(), entry, 1, error), SOCKET_ERROR);
                assert_eq!(error.read_unaligned(), WSAEINVAL as i32);
                entry.add(40).cast::<u32>().write_unaligned(1);
            }
            assert_eq!(WSAGetLastError(), 1234);
            let mut ov = [0x5au8; 32];
            assert_eq!(
                WPUCompleteOverlappedRequest(INVALID_SOCKET, ov.as_mut_ptr().cast(), 0, 100, error),
                SOCKET_ERROR
            );
            assert_eq!(error.read_unaligned(), WSAEINVAL as i32);
            assert_eq!(ov, [0x5a; 32]);
            assert_eq!(WSCDeinstallProvider(null(), null_mut()), SOCKET_ERROR);
            assert_eq!(WSCEnableNSProvider(null(), TRUE), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(WSCUnInstallNameSpace(&Guid::ZERO), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            let installed = WSCInstallProvider(guid, path.as_ptr(), entry, 1, error);
            let ns = WSCInstallNameSpace(name.as_ptr(), path.as_ptr(), 12, 1, guid);
            if catalog::can_write() {
                assert_eq!((installed, ns), (0, 0));
                assert_eq!(configured_path(id).unwrap(), r"C:\Local\provider.dll");
                assert_eq!(WSCEnableNSProvider(guid, FALSE), 0);
                assert!(!CONFIG.lock().unwrap().namespaces[&id].enabled);
                assert_eq!(WSCUnInstallNameSpace(guid), 0);
                assert_eq!(WSCDeinstallProvider(guid, error), 0);
            } else {
                assert_eq!((installed, ns), (SOCKET_ERROR, SOCKET_ERROR));
                assert_eq!(error.read_unaligned(), WSANO_RECOVERY as i32);
                assert_eq!(WSAGetLastError(), WSANO_RECOVERY as i32);
            }
            assert!(configured_path(id).is_none());
            assert_eq!((storage[0], storage[21]), (0xa5, 0xa5));
        }
    }
}
