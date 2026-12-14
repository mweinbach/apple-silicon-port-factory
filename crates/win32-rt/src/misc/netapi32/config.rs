//! Process-local LAN Manager configuration. MS-SRVS 2.2.4 (SERVER_INFO_103)
//! and NetrServerSetInfo describe the mutable subset of SERVER_INFO_101/102.
//! MS-WKST 3.2.3 and 3.2.4.2 define the four stored WKSTA_INFO_502 settings.
//! This is the configuration visible through NetAPI, independent of host
//! service settings or persistent policy.

use super::*;
use crate::misc::iphlpapi::admin::can_write;
use crate::misc::mswsock::storage::{read, string, writable};

pub(super) fn server_operator() -> bool {
    // S-1-5-32-549 (BUILTIN\Server Operators) or Administrators.
    let group = [1u8, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 37, 2, 0, 0];
    let mut member = 0;
    can_write()
        || unsafe {
            crate::advapi32::CheckTokenMembership(
                std::ptr::null_mut(),
                group.as_ptr().cast(),
                &mut member,
            ) != 0
                && member != 0
        }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Server {
    pub(super) comment: String,
    pub(super) users: DWORD,
    pub(super) disc: LONG,
    pub(super) hidden: BOOL,
    pub(super) announce: DWORD,
    pub(super) anndelta: DWORD,
    pub(super) userpath: String,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            comment: String::new(),
            users: 20,
            disc: 15,
            hidden: 0,
            announce: 240,
            anndelta: 3000,
            userpath: r"C:\Users".into(),
        }
    }
}

fn settings() -> &'static Mutex<Server> {
    static SETTINGS: OnceLock<Mutex<Server>> = OnceLock::new();
    SETTINGS.get_or_init(|| Mutex::new(Server::default()))
}

pub(super) fn server() -> Server {
    settings().lock().unwrap().clone()
}

impl Server {
    unsafe fn update(&mut self, level: DWORD, buf: *const u8) -> Result<(), DWORD> {
        // Copy and validate before publishing any member of a multi-field write.
        let mut next = self.clone();
        match level {
            101 => {
                let row = read(buf.cast::<ServerInfo101>()).map_err(|_| 0u32)?;
                next.comment = string(row.sv101_comment.cast(), true).map_err(|_| 5u32)?;
            }
            102 => {
                let row = read(buf.cast::<ServerInfo102>()).map_err(|_| 0u32)?;
                next.comment = string(row.sv102_comment.cast(), true).map_err(|_| 5u32)?;
                next.users = row.sv102_users;
                next.disc = row.sv102_disc;
                next.hidden = row.sv102_hidden;
                next.announce = row.sv102_announce;
                next.anndelta = row.sv102_anndelta;
                next.userpath = string(row.sv102_userpath.cast(), true).map_err(|_| 112u32)?;
            }
            1005 => {
                let value = read(buf.cast::<LPCWSTR>()).map_err(|_| 5u32)?;
                next.comment = string(value.cast(), true).map_err(|_| 5u32)?;
            }
            1107 => next.users = read(buf.cast()).map_err(|_| 107u32)?,
            1010 => next.disc = read(buf.cast()).map_err(|_| 10u32)?,
            1016 => next.hidden = read(buf.cast()).map_err(|_| 16u32)?,
            1017 => next.announce = read(buf.cast()).map_err(|_| 17u32)?,
            1018 => next.anndelta = read(buf.cast()).map_err(|_| 18u32)?,
            _ => return Err(0),
        }
        if next.users == 0 {
            return Err(107);
        }
        if next.disc == 0 {
            return Err(10);
        }
        if !matches!(next.hidden, 0 | 1) {
            return Err(16);
        }
        if !(1..=65535).contains(&next.announce) {
            return Err(17);
        }
        if next.anndelta > 65535 {
            return Err(18);
        }
        // Client SKU connection ceiling. This does not start a server.
        next.users = next.users.min(20);
        *self = next;
        Ok(())
    }
}

pub unsafe extern "win64" fn NetServerSetInfo(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !matches!(level, 101 | 102 | 1005 | 1107 | 1010 | 1016..=1018) {
        return ERROR_INVALID_LEVEL;
    }
    if buf.is_null() || (!parm_err.is_null() && writable(parm_err, 1).is_err()) {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = local_request(servername) {
        return e;
    }
    if !server_operator() {
        crate::advapi32::guest_server_run(true);
        return ERROR_ACCESS_DENIED;
    }
    let result = settings().lock().unwrap().update(level, buf);
    match result {
        Err(field) => parameter_error(parm_err, field),
        Ok(()) => NERR_SUCCESS,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Workstation {
    keep: DWORD,
    commands: DWORD,
    timeout: DWORD,
    dormant: DWORD,
}

// Windows defaults from MS-WKST Appendix B, notes 15, 16, 17 and 19.
static WORKSTATION: Mutex<Workstation> = Mutex::new(Workstation {
    keep: 600,
    commands: 50,
    timeout: 60,
    dormant: 1023,
});

// The 35 members of WKSTA_INFO_502 are all 32-bit DWORD/BOOL fields.
type Wksta502 = [DWORD; 35];

impl Workstation {
    unsafe fn update(&mut self, level: DWORD, buf: *const u8) -> Result<(), DWORD> {
        let mut next = *self;
        match level {
            502 => {
                let values = read(buf.cast::<Wksta502>()).map_err(|_| 0u32)?;
                next.keep = values[3];
                next.commands = values[4];
                next.timeout = values[5];
                next.dormant = values[14];
            }
            1013 => next.keep = read(buf.cast()).map_err(|_| 13u32)?,
            1018 => next.timeout = read(buf.cast()).map_err(|_| 18u32)?,
            1046 => next.dormant = read(buf.cast()).map_err(|_| 46u32)?,
            _ => return Err(0),
        }
        if !(1..=65535).contains(&next.keep) {
            return Err(13);
        }
        if !(50..=65535).contains(&next.commands) {
            return Err(0);
        }
        if !(60..=65535).contains(&next.timeout) {
            return Err(18);
        }
        if next.dormant == 0 {
            return Err(46);
        }
        *self = next;
        Ok(())
    }

    fn query(&self) -> Wksta502 {
        // Other fields are obsolete. Windows returns zero for dormant_file_limit
        // even when the service retains a value (MS-WKST Appendix B note 30).
        let mut values = [0; 35];
        values[3] = self.keep;
        values[4] = self.commands;
        values[5] = self.timeout;
        values
    }
}

pub(super) unsafe fn workstation(out: *mut *mut u8) -> DWORD {
    if !can_write() {
        return ERROR_ACCESS_DENIED;
    }
    let values = WORKSTATION.lock().unwrap().query();
    let bytes = std::mem::size_of::<Wksta502>();
    let record = match NetBufPacker::alloc(bytes, bytes) {
        Ok(record) => record,
        Err(e) => return e,
    };
    record.base().cast::<Wksta502>().write_unaligned(values);
    record.publish(out)
}

pub unsafe extern "win64" fn NetWkstaSetInfo(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    // MS-WKST Appendix B note 31 specifies ERROR_INVALID_PARAMETER on Windows.
    if !matches!(level, 502 | 1013 | 1018 | 1046)
        || buf.is_null()
        || (!parm_err.is_null() && writable(parm_err, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = local_request(servername) {
        return e;
    }
    if !can_write() {
        return ERROR_ACCESS_DENIED;
    }
    let result = WORKSTATION.lock().unwrap().update(level, buf);
    match result {
        Err(field) => parameter_error(parm_err, field),
        Ok(()) => NERR_SUCCESS,
    }
}

static DOMAINS: Mutex<String> = Mutex::new(String::new());

pub(super) fn domains() -> String {
    DOMAINS.lock().unwrap().clone()
}

unsafe fn normalize_domains(names: &str) -> Result<String, DWORD> {
    let mut domains = Vec::new();
    for name in names.split(' ').filter(|s| !s.is_empty()) {
        let text = crate::strings::to_wide_z(name);
        checked_name(text.as_ptr(), NAMETYPE_DOMAIN)?;
        domains.push(name);
    }
    Ok(domains.join(" "))
}

pub unsafe extern "win64" fn NetWkstaUserSetInfo(
    reserved: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !reserved.is_null()
        || buf.is_null()
        || (!parm_err.is_null() && writable(parm_err, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let domains = match level {
        1 => read(buf.cast::<WkstaUserInfo1>()).map(|v| v.wkui1_oth_domains),
        1101 => read(buf.cast::<WkstaUserInfo1101>()).map(|v| v.wkui1101_oth_domains),
        _ => return ERROR_INVALID_LEVEL,
    };
    let Ok(domains) = domains else {
        return ERROR_INVALID_PARAMETER;
    };
    if !can_write() {
        return ERROR_ACCESS_DENIED;
    }
    // NULL leaves the list in place. An empty string clears it.
    if !domains.is_null() {
        match string(domains.cast(), true).and_then(|v| normalize_domains(&v)) {
            Ok(list) => *DOMAINS.lock().unwrap() = list,
            Err(_) => return parameter_error(parm_err, 101),
        }
    }
    NERR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn server_updates_copy_strings_and_fail_atomically_on_invalid_announcement() {
        unsafe {
            let mut comment = crate::strings::to_wide_z("Guest metadata");
            let mut path = crate::strings::to_wide_z("D:\\Users");
            let mut input: ServerInfo102 = std::mem::zeroed();
            input.sv102_comment = comment.as_mut_ptr();
            input.sv102_userpath = path.as_mut_ptr();
            input.sv102_users = 100;
            input.sv102_disc = -1;
            input.sv102_hidden = 1;
            input.sv102_announce = 65536;
            input.sv102_anndelta = 65535;
            let mut record = [0u8; 73];
            let odd = record.as_mut_ptr().add(1);
            odd.cast::<ServerInfo102>().write_unaligned(input);
            let mut state = Server::default();
            assert_eq!(state.update(102, odd), Err(17));
            assert_eq!(state, Server::default());
            input.sv102_announce = 1;
            odd.cast::<ServerInfo102>().write_unaligned(input);
            state.update(102, odd).unwrap();
            comment[1] = 0;
            path[1] = 0;
            assert_eq!(state.comment, "Guest metadata");
            assert_eq!(state.userpath, "D:\\Users");
            assert_eq!(state.users, 20);
            assert_eq!(state.disc, -1);
            assert_eq!(state.anndelta, 65535);
            assert_eq!(state.update(1016, (&2u32 as *const u32).cast()), Err(16));
            assert_eq!(state.hidden, 1);
            let mut field = 444;
            assert_eq!(
                NetServerSetInfo(null(), 103, odd, &mut field),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(field, 444);
            if !server_operator() {
                assert_eq!(
                    NetServerSetInfo(null(), 102, odd, &mut field),
                    ERROR_ACCESS_DENIED
                );
                assert_eq!(field, 444);
            }
        }
    }

    #[test]
    fn workstation_limits_and_domain_lists_obey_windows_rules() {
        unsafe {
            let mut config = *WORKSTATION.lock().unwrap();
            let mut words = config.query();
            assert_eq!(words[14], 0);
            let set =
                |config: &mut Workstation, row: &Wksta502| config.update(502, row.as_ptr().cast());
            words[3] = 58;
            words[4] = 49;
            assert_eq!(set(&mut config, &words), Err(0));
            assert_ne!(config.keep, 58);
            words[4] = 50;
            assert_eq!(set(&mut config, &words), Err(46));
            words[14] = u32::MAX;
            set(&mut config, &words).unwrap();
            assert_eq!(config.keep, 58);
            assert_eq!(config.dormant, u32::MAX);
            assert_eq!(config.query()[14], 0);
            assert_eq!(normalize_domains(" ONE  TWO ").unwrap(), "ONE TWO");
            assert_eq!(normalize_domains("").unwrap(), "");
            assert!(normalize_domains("TOO_LONG_FOR_LM_NAME").is_err());
            assert!(normalize_domains("ONE?").is_err());
            let param = WkstaUserInfo1101 {
                wkui1101_oth_domains: null_mut(),
            };
            let arg = std::ptr::addr_of!(param).cast();
            assert_eq!(
                NetWkstaUserSetInfo(null(), 0, arg, null_mut()),
                ERROR_INVALID_LEVEL
            );
            if !can_write() {
                assert_eq!(
                    NetWkstaUserSetInfo(null(), 1101, arg, null_mut()),
                    ERROR_ACCESS_DENIED
                );
                assert_eq!(
                    NetWkstaSetInfo(null(), 502, words.as_ptr().cast(), null_mut()),
                    ERROR_ACCESS_DENIED
                );
            }
        }
    }
}
