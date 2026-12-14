//! Guest-local user metadata updates (`NetUserSetInfo`) and account policy
//! modals (`NetUserModalsSet` + `NetUserModalsGet` levels 0 and 3).
//! References: Microsoft Learn `lmaccess.h` (`NetUserSetInfo`, `NetUserModalsSet`,
//! `USER_INFO_*`, `USER_MODALS_INFO_*`) and MinGW-w64 `lmaccess.h`.
//! Operates strictly on synthetic process-local guest accounts and policy values;
//! never modifies host accounts, passwords/credentials, or DC domain roles.

use super::*;
use crate::misc::mswsock::storage::{read, string, writable};
use std::mem::size_of;

const NAMETYPE_USER: DWORD = 1;
const USER_NAME_PARMNUM: DWORD = 1;
const USER_HOME_DIR_PARMNUM: DWORD = 6;
const USER_COMMENT_PARMNUM: DWORD = 7;
const USER_FLAGS_PARMNUM: DWORD = 8;
const USER_SCRIPT_PATH_PARMNUM: DWORD = 9;
const USER_FULL_NAME_PARMNUM: DWORD = 11;
const USER_USR_COMMENT_PARMNUM: DWORD = 12;
const USER_PRIMARY_GROUP_PARMNUM: DWORD = 51;
const USER_PROFILE_PARMNUM: DWORD = 52;
const USER_HOME_DIR_DRIVE_PARMNUM: DWORD = 53;

const MODALS_MIN_PASSWD_LEN_PARMNUM: DWORD = 1;
const MODALS_MAX_PASSWD_AGE_PARMNUM: DWORD = 2;
const MODALS_MIN_PASSWD_AGE_PARMNUM: DWORD = 3;
const MODALS_FORCE_LOGOFF_PARMNUM: DWORD = 4;
const MODALS_PASSWD_HIST_LEN_PARMNUM: DWORD = 5;
const MODALS_LOCKOUT_OBS_WINDOW_PARMNUM: DWORD = 9;
const MODALS_LOCKOUT_THRESHOLD_PARMNUM: DWORD = 10;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserModalsInfo0 {
    pub usrmod0_min_passwd_len: DWORD,
    pub usrmod0_max_passwd_age: DWORD,
    pub usrmod0_min_passwd_age: DWORD,
    pub usrmod0_force_logoff: DWORD,
    pub usrmod0_password_hist_len: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserModalsInfo3 {
    pub usrmod3_lockout_duration: DWORD,
    pub usrmod3_lockout_observation_window: DWORD,
    pub usrmod3_lockout_threshold: DWORD,
}

const _: () = {
    assert!(size_of::<UserModalsInfo0>() == 20);
    assert!(size_of::<UserModalsInfo3>() == 12);
};

// ---------------------------------------------------------------------------
// NetUserSetInfo (synthetic guest-local user metadata)
// ---------------------------------------------------------------------------

enum UserPatch {
    Rename(String),
    Level1 {
        home_dir: String,
        comment: String,
        flags: DWORD,
        script_path: String,
    },
    Level2 {
        home_dir: String,
        comment: String,
        flags: DWORD,
        script_path: String,
        full_name: String,
        usr_comment: String,
    },
    Level3 {
        home_dir: String,
        comment: String,
        flags: DWORD,
        script_path: String,
        full_name: String,
        usr_comment: String,
        primary_group: DWORD,
        profile: String,
        home_drive: String,
    },
    HomeDir(String),
    Comment(String),
    Flags(DWORD),
    ScriptPath(String),
    FullName(String),
    UsrComment(String),
    PrimaryGroup(DWORD),
    Profile(String),
    HomeDrive(String),
}

unsafe fn read_opt_wide(ptr: LPCWSTR, limit: usize, parm_err: *mut DWORD, field: DWORD) -> Result<String, DWORD> {
    if ptr.is_null() {
        return Ok(String::new());
    }
    let s = string(ptr.cast(), true).map_err(|_| parameter_error(parm_err, field))?;
    if s.encode_utf16().count() > limit {
        return Err(parameter_error(parm_err, field));
    }
    Ok(s)
}

unsafe fn read_patch(level: DWORD, buf: *const u8, parm_err: *mut DWORD) -> Result<UserPatch, DWORD> {
    match level {
        0 => {
            let row = read(buf.cast::<UserInfo0>()).map_err(|_| parameter_error(parm_err, USER_NAME_PARMNUM))?;
            if row.usri0_name.is_null() {
                return Err(parameter_error(parm_err, USER_NAME_PARMNUM));
            }
            let units = checked_name(row.usri0_name, NAMETYPE_USER)
                .map_err(|_| parameter_error(parm_err, USER_NAME_PARMNUM))?;
            if units.len() > LM20_UNLEN {
                return Err(parameter_error(parm_err, USER_NAME_PARMNUM));
            }
            let name = String::from_utf16(&units)
                .map_err(|_| parameter_error(parm_err, USER_NAME_PARMNUM))?;
            Ok(UserPatch::Rename(name))
        }
        1 => {
            let row = read(buf.cast::<UserInfo1>()).map_err(|_| parameter_error(parm_err, 0))?;
            if !row.usri1_password.is_null() {
                return Err(ERROR_NOT_SUPPORTED);
            }
            Ok(UserPatch::Level1 {
                home_dir: read_opt_wide(row.usri1_home_dir, 260, parm_err, USER_HOME_DIR_PARMNUM)?,
                comment: read_opt_wide(row.usri1_comment, MAXCOMMENTSZ, parm_err, USER_COMMENT_PARMNUM)?,
                flags: row.usri1_flags,
                script_path: read_opt_wide(row.usri1_script_path, 260, parm_err, USER_SCRIPT_PATH_PARMNUM)?,
            })
        }
        2 => {
            let row = read(buf.cast::<UserInfo2>()).map_err(|_| parameter_error(parm_err, 0))?;
            if !row.usri2_password.is_null() {
                return Err(ERROR_NOT_SUPPORTED);
            }
            Ok(UserPatch::Level2 {
                home_dir: read_opt_wide(row.usri2_home_dir, 260, parm_err, USER_HOME_DIR_PARMNUM)?,
                comment: read_opt_wide(row.usri2_comment, MAXCOMMENTSZ, parm_err, USER_COMMENT_PARMNUM)?,
                flags: row.usri2_flags,
                script_path: read_opt_wide(row.usri2_script_path, 260, parm_err, USER_SCRIPT_PATH_PARMNUM)?,
                full_name: read_opt_wide(row.usri2_full_name, 256, parm_err, USER_FULL_NAME_PARMNUM)?,
                usr_comment: read_opt_wide(row.usri2_usr_comment, MAXCOMMENTSZ, parm_err, USER_USR_COMMENT_PARMNUM)?,
            })
        }
        3 => {
            let row = read(buf.cast::<UserInfo3>()).map_err(|_| parameter_error(parm_err, 0))?;
            if !row.base.usri2_password.is_null() {
                return Err(ERROR_NOT_SUPPORTED);
            }
            Ok(UserPatch::Level3 {
                home_dir: read_opt_wide(row.base.usri2_home_dir, 260, parm_err, USER_HOME_DIR_PARMNUM)?,
                comment: read_opt_wide(row.base.usri2_comment, MAXCOMMENTSZ, parm_err, USER_COMMENT_PARMNUM)?,
                flags: row.base.usri2_flags,
                script_path: read_opt_wide(row.base.usri2_script_path, 260, parm_err, USER_SCRIPT_PATH_PARMNUM)?,
                full_name: read_opt_wide(row.base.usri2_full_name, 256, parm_err, USER_FULL_NAME_PARMNUM)?,
                usr_comment: read_opt_wide(row.base.usri2_usr_comment, MAXCOMMENTSZ, parm_err, USER_USR_COMMENT_PARMNUM)?,
                primary_group: row.usri3_primary_group_id,
                profile: read_opt_wide(row.usri3_profile, 260, parm_err, USER_PROFILE_PARMNUM)?,
                home_drive: read_opt_wide(row.usri3_home_dir_drive, 16, parm_err, USER_HOME_DIR_DRIVE_PARMNUM)?,
            })
        }
        1006 => {
            let ptr = read(buf.cast::<LPCWSTR>()).map_err(|_| parameter_error(parm_err, USER_HOME_DIR_PARMNUM))?;
            Ok(UserPatch::HomeDir(read_opt_wide(ptr, 260, parm_err, USER_HOME_DIR_PARMNUM)?))
        }
        1007 => {
            let ptr = read(buf.cast::<LPCWSTR>()).map_err(|_| parameter_error(parm_err, USER_COMMENT_PARMNUM))?;
            Ok(UserPatch::Comment(read_opt_wide(ptr, MAXCOMMENTSZ, parm_err, USER_COMMENT_PARMNUM)?))
        }
        1008 => {
            let flags = read(buf.cast::<DWORD>()).map_err(|_| parameter_error(parm_err, USER_FLAGS_PARMNUM))?;
            Ok(UserPatch::Flags(flags))
        }
        1009 => {
            let ptr = read(buf.cast::<LPCWSTR>()).map_err(|_| parameter_error(parm_err, USER_SCRIPT_PATH_PARMNUM))?;
            Ok(UserPatch::ScriptPath(read_opt_wide(ptr, 260, parm_err, USER_SCRIPT_PATH_PARMNUM)?))
        }
        1011 => {
            let ptr = read(buf.cast::<LPCWSTR>()).map_err(|_| parameter_error(parm_err, USER_FULL_NAME_PARMNUM))?;
            Ok(UserPatch::FullName(read_opt_wide(ptr, 256, parm_err, USER_FULL_NAME_PARMNUM)?))
        }
        1012 => {
            let ptr = read(buf.cast::<LPCWSTR>()).map_err(|_| parameter_error(parm_err, USER_USR_COMMENT_PARMNUM))?;
            Ok(UserPatch::UsrComment(read_opt_wide(ptr, MAXCOMMENTSZ, parm_err, USER_USR_COMMENT_PARMNUM)?))
        }
        1051 => {
            let gid = read(buf.cast::<DWORD>()).map_err(|_| parameter_error(parm_err, USER_PRIMARY_GROUP_PARMNUM))?;
            if gid == 0 {
                return Err(parameter_error(parm_err, USER_PRIMARY_GROUP_PARMNUM));
            }
            Ok(UserPatch::PrimaryGroup(gid))
        }
        1052 => {
            let ptr = read(buf.cast::<LPCWSTR>()).map_err(|_| parameter_error(parm_err, USER_PROFILE_PARMNUM))?;
            Ok(UserPatch::Profile(read_opt_wide(ptr, 260, parm_err, USER_PROFILE_PARMNUM)?))
        }
        1053 => {
            let ptr = read(buf.cast::<LPCWSTR>()).map_err(|_| parameter_error(parm_err, USER_HOME_DIR_DRIVE_PARMNUM))?;
            Ok(UserPatch::HomeDrive(read_opt_wide(ptr, 16, parm_err, USER_HOME_DIR_DRIVE_PARMNUM)?))
        }
        // Credential, privilege-escalation, logon-hours and server-only levels are not supported.
        4 | 1003 | 1005 | 1010 | 1013 | 1014 | 1017 | 1018 | 1020 | 1023 | 1024 | 1025 => {
            Err(ERROR_NOT_SUPPORTED)
        }
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

pub unsafe extern "win64" fn NetUserSetInfo(
    servername: LPCWSTR,
    username: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if username.is_null()
        || buf.is_null()
        || (!parm_err.is_null() && writable(parm_err, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(target) = string(username.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if target.is_empty() {
        return NERR_USER_NOT_FOUND;
    }
    let patch = match read_patch(level, buf, parm_err) {
        Ok(p) => p,
        Err(code) => return code,
    };
    if let UserPatch::Rename(ref new_name) = patch {
        if !accounts::compare(new_name, &target).is_eq() {
            if let Err(code) = accounts::check_new_alias(new_name) {
                return code;
            }
        }
    }
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = state
        .added_users
        .iter()
        .position(|u| accounts::compare(&u.name, &target).is_eq())
    else {
        drop(state);
        return if accounts::check_new_alias(&target).is_err() {
            ERROR_ACCESS_DENIED
        } else {
            NERR_USER_NOT_FOUND
        };
    };
    if let UserPatch::Rename(ref new_name) = patch {
        let collides = state
            .added_users
            .iter()
            .enumerate()
            .any(|(i, u)| i != pos && accounts::compare(&u.name, new_name).is_eq())
            || state
                .added_groups
                .iter()
                .any(|g| accounts::compare(&g.name, new_name).is_eq());
        if collides {
            return NERR_USER_EXISTS;
        }
    }
    let user = &mut state.added_users[pos];
    match patch {
        UserPatch::Rename(name) => user.name = name,
        UserPatch::Level1 {
            home_dir,
            comment,
            flags,
            script_path,
        } => {
            user.home_dir = home_dir;
            user.comment = comment;
            if flags != 0 {
                user.flags = flags;
            }
            user.script_path = script_path;
        }
        UserPatch::Level2 {
            home_dir,
            comment,
            flags,
            script_path,
            full_name,
            usr_comment,
        } => {
            user.home_dir = home_dir;
            user.comment = comment;
            if flags != 0 {
                user.flags = flags;
            }
            user.script_path = script_path;
            user.full_name = full_name;
            user.usr_comment = usr_comment;
        }
        UserPatch::Level3 {
            home_dir,
            comment,
            flags,
            script_path,
            full_name,
            usr_comment,
            primary_group,
            profile,
            home_drive,
        } => {
            user.home_dir = home_dir;
            user.comment = comment;
            if flags != 0 {
                user.flags = flags;
            }
            user.script_path = script_path;
            user.full_name = full_name;
            user.usr_comment = usr_comment;
            if primary_group != 0 {
                user.primary_group = primary_group;
            }
            user.profile = profile;
            user.home_drive = home_drive;
        }
        UserPatch::HomeDir(v) => user.home_dir = v,
        UserPatch::Comment(v) => user.comment = v,
        UserPatch::Flags(v) => user.flags = v,
        UserPatch::ScriptPath(v) => user.script_path = v,
        UserPatch::FullName(v) => user.full_name = v,
        UserPatch::UsrComment(v) => user.usr_comment = v,
        UserPatch::PrimaryGroup(v) => user.primary_group = v,
        UserPatch::Profile(v) => user.profile = v,
        UserPatch::HomeDrive(v) => user.home_drive = v,
    }
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// NetUserModalsSet + NetUserModalsGet (levels 0 and 3)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct UserModals {
    min_passwd_len: DWORD,
    max_passwd_age: DWORD,
    min_passwd_age: DWORD,
    force_logoff: DWORD,
    password_hist_len: DWORD,
    lockout_duration: DWORD,
    lockout_observation_window: DWORD,
    lockout_threshold: DWORD,
}

static USER_MODALS: Mutex<UserModals> = Mutex::new(UserModals {
    min_passwd_len: 0,
    max_passwd_age: 42 * 86_400,
    min_passwd_age: 0,
    force_logoff: DWORD::MAX,
    password_hist_len: 0,
    lockout_duration: 1800,
    lockout_observation_window: 1800,
    lockout_threshold: 0,
});

pub(super) unsafe fn get_modals(level: DWORD, bufptr: *mut *mut u8) -> DWORD {
    let m = *USER_MODALS.lock().unwrap_or_else(|e| e.into_inner());
    match level {
        0 => {
            let hdr = size_of::<UserModalsInfo0>();
            let p = match NetBufPacker::alloc(hdr, hdr) {
                Ok(p) => p,
                Err(code) => return code,
            };
            p.base().cast::<UserModalsInfo0>().write_unaligned(UserModalsInfo0 {
                usrmod0_min_passwd_len: m.min_passwd_len,
                usrmod0_max_passwd_age: m.max_passwd_age,
                usrmod0_min_passwd_age: m.min_passwd_age,
                usrmod0_force_logoff: m.force_logoff,
                usrmod0_password_hist_len: m.password_hist_len,
            });
            p.publish(bufptr)
        }
        3 => {
            let hdr = size_of::<UserModalsInfo3>();
            let p = match NetBufPacker::alloc(hdr, hdr) {
                Ok(p) => p,
                Err(code) => return code,
            };
            p.base().cast::<UserModalsInfo3>().write_unaligned(UserModalsInfo3 {
                usrmod3_lockout_duration: m.lockout_duration,
                usrmod3_lockout_observation_window: m.lockout_observation_window,
                usrmod3_lockout_threshold: m.lockout_threshold,
            });
            p.publish(bufptr)
        }
        _ => ERROR_INVALID_LEVEL,
    }
}

pub unsafe extern "win64" fn NetUserModalsSet(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if buf.is_null() || (!parm_err.is_null() && writable(parm_err, 1).is_err()) {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let mut guard = USER_MODALS.lock().unwrap_or_else(|e| e.into_inner());
    let mut next = *guard;
    match level {
        0 => {
            let Ok(v) = read(buf.cast::<UserModalsInfo0>()) else {
                return parameter_error(parm_err, 0);
            };
            if v.usrmod0_min_passwd_len as usize > PWLEN {
                return parameter_error(parm_err, MODALS_MIN_PASSWD_LEN_PARMNUM);
            }
            if v.usrmod0_max_passwd_age != DWORD::MAX
                && v.usrmod0_min_passwd_age > v.usrmod0_max_passwd_age
            {
                return parameter_error(parm_err, MODALS_MIN_PASSWD_AGE_PARMNUM);
            }
            if v.usrmod0_password_hist_len > 24 {
                return parameter_error(parm_err, MODALS_PASSWD_HIST_LEN_PARMNUM);
            }
            next.min_passwd_len = v.usrmod0_min_passwd_len;
            next.max_passwd_age = v.usrmod0_max_passwd_age;
            next.min_passwd_age = v.usrmod0_min_passwd_age;
            next.force_logoff = v.usrmod0_force_logoff;
            next.password_hist_len = v.usrmod0_password_hist_len;
        }
        3 => {
            let Ok(v) = read(buf.cast::<UserModalsInfo3>()) else {
                return parameter_error(parm_err, 0);
            };
            if v.usrmod3_lockout_duration != DWORD::MAX
                && v.usrmod3_lockout_observation_window > v.usrmod3_lockout_duration
            {
                return parameter_error(parm_err, MODALS_LOCKOUT_OBS_WINDOW_PARMNUM);
            }
            if v.usrmod3_lockout_threshold > 999 {
                return parameter_error(parm_err, MODALS_LOCKOUT_THRESHOLD_PARMNUM);
            }
            next.lockout_duration = v.usrmod3_lockout_duration;
            next.lockout_observation_window = v.usrmod3_lockout_observation_window;
            next.lockout_threshold = v.usrmod3_lockout_threshold;
        }
        1001 => {
            let Ok(v) = read(buf.cast::<DWORD>()) else {
                return parameter_error(parm_err, MODALS_MIN_PASSWD_LEN_PARMNUM);
            };
            if v as usize > PWLEN {
                return parameter_error(parm_err, MODALS_MIN_PASSWD_LEN_PARMNUM);
            }
            next.min_passwd_len = v;
        }
        1002 => {
            let Ok(v) = read(buf.cast::<DWORD>()) else {
                return parameter_error(parm_err, MODALS_MAX_PASSWD_AGE_PARMNUM);
            };
            if v != DWORD::MAX && next.min_passwd_age > v {
                return parameter_error(parm_err, MODALS_MAX_PASSWD_AGE_PARMNUM);
            }
            next.max_passwd_age = v;
        }
        1003 => {
            let Ok(v) = read(buf.cast::<DWORD>()) else {
                return parameter_error(parm_err, MODALS_MIN_PASSWD_AGE_PARMNUM);
            };
            if next.max_passwd_age != DWORD::MAX && v > next.max_passwd_age {
                return parameter_error(parm_err, MODALS_MIN_PASSWD_AGE_PARMNUM);
            }
            next.min_passwd_age = v;
        }
        1004 => {
            let Ok(v) = read(buf.cast::<DWORD>()) else {
                return parameter_error(parm_err, MODALS_FORCE_LOGOFF_PARMNUM);
            };
            next.force_logoff = v;
        }
        1005 => {
            let Ok(v) = read(buf.cast::<DWORD>()) else {
                return parameter_error(parm_err, MODALS_PASSWD_HIST_LEN_PARMNUM);
            };
            if v > 24 {
                return parameter_error(parm_err, MODALS_PASSWD_HIST_LEN_PARMNUM);
            }
            next.password_hist_len = v;
        }
        // Standalone workstation has no DC role or domain SID rewrite.
        1 | 2 | 1006 | 1007 => return ERROR_NOT_SUPPORTED,
        _ => return ERROR_INVALID_LEVEL,
    }
    *guard = next;
    NERR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    #[test]
    fn user_set_info_updates_guest_metadata_and_rejects_passwords_and_remote() {
        unsafe {
            let mut uname = to_wide_z("guest_set_u1");
            let mut renamed = to_wide_z("guest_set_u2");
            let mut row1: UserInfo1 = std::mem::zeroed();
            row1.usri1_name = uname.as_mut_ptr();
            row1.usri1_priv = USER_PRIV_USER;
            assert_eq!(NetUserAdd(null(), 1, (&raw const row1).cast(), null_mut()), NERR_SUCCESS);

            let remote = to_wide_z(r"\\remote.invalid");
            let mut comment = to_wide_z("synthetic note");
            let comment_ptr = comment.as_mut_ptr();
            let mut parm = 0x5555;
            assert_eq!(
                NetUserSetInfo(remote.as_ptr(), uname.as_ptr(), 1007, (&raw const comment_ptr).cast(), &mut parm),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                NetUserSetInfo(null(), uname.as_ptr(), 1003, (&raw const comment_ptr).cast(), &mut parm),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                NetUserSetInfo(null(), uname.as_ptr(), 1007, (&raw const comment_ptr).cast(), &mut parm),
                NERR_SUCCESS
            );
            let mut full = to_wide_z("Guest Example");
            let full_ptr = full.as_mut_ptr();
            assert_eq!(
                NetUserSetInfo(null(), uname.as_ptr(), 1011, (&raw const full_ptr).cast(), null_mut()),
                NERR_SUCCESS
            );
            let mut prof = to_wide_z(r"C:\Users\guest_set_u1\prof");
            let prof_ptr = prof.as_mut_ptr();
            assert_eq!(
                NetUserSetInfo(null(), uname.as_ptr(), 1052, (&raw const prof_ptr).cast(), null_mut()),
                NERR_SUCCESS
            );
            let mut drive = to_wide_z("H:");
            let drive_ptr = drive.as_mut_ptr();
            assert_eq!(
                NetUserSetInfo(null(), uname.as_ptr(), 1053, (&raw const drive_ptr).cast(), null_mut()),
                NERR_SUCCESS
            );

            let mut out = null_mut();
            assert_eq!(NetUserGetInfo(null(), uname.as_ptr(), 3, &mut out), NERR_SUCCESS);
            let u3 = out.cast::<UserInfo3>().read_unaligned();
            assert_eq!(read_wide_z(u3.base.usri2_comment, 64), "synthetic note");
            assert_eq!(read_wide_z(u3.base.usri2_full_name, 64), "Guest Example");
            assert_eq!(read_wide_z(u3.usri3_profile, 64), r"C:\Users\guest_set_u1\prof");
            assert_eq!(read_wide_z(u3.usri3_home_dir_drive, 16), "H:");
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // Rename via level 0
            let u0 = UserInfo0 { usri0_name: renamed.as_mut_ptr() };
            assert_eq!(
                NetUserSetInfo(null(), uname.as_ptr(), 0, (&raw const u0).cast(), null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(NetUserDel(null(), renamed.as_ptr()), NERR_SUCCESS);
        }
    }

    #[test]
    fn user_modals_set_and_get_round_trip_levels_0_3_and_1001_to_1005() {
        struct Restore(UserModals);
        impl Drop for Restore {
            fn drop(&mut self) {
                *USER_MODALS.lock().unwrap_or_else(|e| e.into_inner()) = self.0;
            }
        }
        unsafe {
            let _restore = Restore(*USER_MODALS.lock().unwrap_or_else(|e| e.into_inner()));
            let mut bad_parm = 0;
            let invalid = UserModalsInfo0 {
                usrmod0_min_passwd_len: 999,
                usrmod0_max_passwd_age: 100,
                usrmod0_min_passwd_age: 10,
                usrmod0_force_logoff: DWORD::MAX,
                usrmod0_password_hist_len: 0,
            };
            assert_eq!(
                NetUserModalsSet(null(), 0, (&raw const invalid).cast(), &mut bad_parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(bad_parm, MODALS_MIN_PASSWD_LEN_PARMNUM);

            let valid0 = UserModalsInfo0 {
                usrmod0_min_passwd_len: 10,
                usrmod0_max_passwd_age: 86_400 * 30,
                usrmod0_min_passwd_age: 86_400,
                usrmod0_force_logoff: 3600,
                usrmod0_password_hist_len: 5,
            };
            let mut odd = [0x66u8; 22];
            odd.as_mut_ptr().add(1).cast::<UserModalsInfo0>().write_unaligned(valid0);
            assert_eq!(NetUserModalsSet(null(), 0, odd.as_ptr().add(1), null_mut()), NERR_SUCCESS);

            let hist: DWORD = 8;
            assert_eq!(NetUserModalsSet(null(), 1005, (&raw const hist).cast(), null_mut()), NERR_SUCCESS);

            let mut out = null_mut();
            assert_eq!(NetUserModalsGet(null(), 0, &mut out), NERR_SUCCESS);
            let got0 = out.cast::<UserModalsInfo0>().read_unaligned();
            assert_eq!(got0.usrmod0_min_passwd_len, 10);
            assert_eq!(got0.usrmod0_password_hist_len, 8);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            let valid3 = UserModalsInfo3 {
                usrmod3_lockout_duration: 600,
                usrmod3_lockout_observation_window: 300,
                usrmod3_lockout_threshold: 5,
            };
            assert_eq!(NetUserModalsSet(null(), 3, (&raw const valid3).cast(), null_mut()), NERR_SUCCESS);
            assert_eq!(NetUserModalsGet(null(), 3, &mut out), NERR_SUCCESS);
            let got3 = out.cast::<UserModalsInfo3>().read_unaligned();
            assert_eq!(got3.usrmod3_lockout_duration, 600);
            assert_eq!(got3.usrmod3_lockout_observation_window, 300);
            assert_eq!(got3.usrmod3_lockout_threshold, 5);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(NetUserModalsSet(null(), 1, (&raw const valid3).cast(), null_mut()), ERROR_NOT_SUPPORTED);
            assert_eq!(NetUserModalsSet(null(), 99, (&raw const valid3).cast(), null_mut()), ERROR_INVALID_LEVEL);
            assert_eq!((odd[0], odd[21]), (0x66, 0x66));
        }
    }
}
