// USER_INFO layouts follow Wine 12.0-rc2 include/lmaccess.h and the Win64
// SDK. Copyright 2002 Andriy Palamarchuk and the Wine project authors,
// LGPL-2.1-or-later.
//! NetUserGetInfo and NetUserEnum use the same packing code. The projection
//! never includes the account's password or any authentication material.

use super::{
    host_computer_name, make_user_sid, wstr_bytes, NetBufPacker, UserInfo0, UserInfo1, UserInfo10,
    UserInfo11, UserInfo2, UserInfo20, UserInfo23, UserInfo24, UserInfo3, UserInfo4, UserRecord,
    ERROR_INVALID_LEVEL,
};
use crate::types::DWORD;
use std::mem::size_of;
use std::ptr::null_mut;

#[derive(Default)]
pub(super) struct User {
    pub(super) name: String,
    pub(super) full_name: String,
    pub(super) comment: String,
    pub(super) usr_comment: String,
    pub(super) home_dir: String,
    pub(super) script_path: String,
    pub(super) profile: String,
    pub(super) home_drive: String,
    pub(super) priv_level: DWORD,
    pub(super) flags: DWORD,
    pub(super) password_age: DWORD,
    pub(super) rid: DWORD,
    pub(super) primary_group: DWORD,
}

impl From<&UserRecord> for User {
    fn from(record: &UserRecord) -> Self {
        Self {
            name: record.name.clone(),
            full_name: record.full_name.clone(),
            comment: record.comment.clone(),
            usr_comment: record.usr_comment.clone(),
            home_dir: record.home_dir.clone(),
            script_path: record.script_path.clone(),
            profile: record.profile.clone(),
            home_drive: record.home_drive.clone(),
            priv_level: record.priv_level,
            flags: record.flags,
            password_age: record.password_age,
            rid: record.rid,
            primary_group: record.primary_group,
        }
    }
}

pub(super) fn header(level: DWORD, single: bool) -> Result<usize, DWORD> {
    Ok(match level {
        0 => size_of::<UserInfo0>(),
        1 => size_of::<UserInfo1>(),
        2 => size_of::<UserInfo2>(),
        3 => size_of::<UserInfo3>(),
        4 if single => size_of::<UserInfo4>(),
        10 => size_of::<UserInfo10>(),
        11 => size_of::<UserInfo11>(),
        20 => size_of::<UserInfo20>(),
        23 if single => size_of::<UserInfo23>(),
        24 if single => size_of::<UserInfo24>(),
        _ => return Err(ERROR_INVALID_LEVEL),
    })
}

impl User {
    fn string_bytes(&self, level: DWORD, server: &str) -> usize {
        let fields: &[&str] = match level {
            0 => &[&self.name],
            1 => &[&self.name, &self.home_dir, &self.comment, &self.script_path],
            2..=4 => &[
                &self.name,
                &self.home_dir,
                &self.comment,
                &self.script_path,
                &self.full_name,
                &self.usr_comment,
                "",
                "",
                server,
            ],
            10 => &[
                &self.name,
                &self.comment,
                &self.usr_comment,
                &self.full_name,
            ],
            11 => &[
                &self.name,
                &self.comment,
                &self.usr_comment,
                &self.full_name,
                &self.home_dir,
                "",
                server,
                "",
            ],
            20 | 23 => &[&self.name, &self.full_name, &self.comment],
            _ => &[],
        };
        let strings: usize = fields.iter().map(|s| wstr_bytes(s)).sum();
        if matches!(level, 3 | 4) {
            strings + wstr_bytes(&self.profile) + wstr_bytes(&self.home_drive)
        } else {
            strings
        }
    }

    unsafe fn write(
        &self,
        level: DWORD,
        dest: *mut u8,
        sid: *mut u8,
        server: &str,
        p: &mut NetBufPacker,
    ) {
        match level {
            0 => dest.cast::<UserInfo0>().write_unaligned(UserInfo0 {
                usri0_name: p.push_wstr(&self.name),
            }),
            1 => dest.cast::<UserInfo1>().write_unaligned(UserInfo1 {
                usri1_name: p.push_wstr(&self.name),
                usri1_password: null_mut(),
                usri1_password_age: self.password_age,
                usri1_priv: self.priv_level,
                usri1_home_dir: p.push_wstr(&self.home_dir),
                usri1_comment: p.push_wstr(&self.comment),
                usri1_flags: self.flags,
                usri1_script_path: p.push_wstr(&self.script_path),
            }),
            2..=4 => {
                let base = UserInfo2 {
                    usri2_name: p.push_wstr(&self.name),
                    usri2_password: null_mut(),
                    usri2_password_age: self.password_age,
                    usri2_priv: self.priv_level,
                    usri2_home_dir: p.push_wstr(&self.home_dir),
                    usri2_comment: p.push_wstr(&self.comment),
                    usri2_flags: self.flags,
                    usri2_script_path: p.push_wstr(&self.script_path),
                    usri2_auth_flags: 0,
                    usri2_full_name: p.push_wstr(&self.full_name),
                    usri2_usr_comment: p.push_wstr(&self.usr_comment),
                    usri2_parms: p.push_wstr(""),
                    usri2_workstations: p.push_wstr(""),
                    usri2_last_logon: 0,
                    usri2_last_logoff: 0,
                    usri2_acct_expires: DWORD::MAX,
                    usri2_max_storage: DWORD::MAX,
                    usri2_units_per_week: 168,
                    usri2_logon_hours: null_mut(),
                    // Windows uses -1 for unavailable logon statistics.
                    usri2_bad_pw_count: DWORD::MAX,
                    usri2_num_logons: DWORD::MAX,
                    usri2_logon_server: p.push_wstr(server),
                    usri2_country_code: 0,
                    usri2_code_page: 0,
                };
                match level {
                    2 => dest.cast::<UserInfo2>().write_unaligned(base),
                    3 => dest.cast::<UserInfo3>().write_unaligned(UserInfo3 {
                        base,
                        usri3_user_id: self.rid,
                        usri3_primary_group_id: self.primary_group,
                        usri3_profile: p.push_wstr(&self.profile),
                        usri3_home_dir_drive: p.push_wstr(&self.home_drive),
                        usri3_password_expired: 0,
                    }),
                    _ => dest.cast::<UserInfo4>().write_unaligned(UserInfo4 {
                        base,
                        usri4_user_sid: sid,
                        usri4_primary_group_id: self.primary_group,
                        usri4_profile: p.push_wstr(&self.profile),
                        usri4_home_dir_drive: p.push_wstr(&self.home_drive),
                        usri4_password_expired: 0,
                    }),
                }
            }
            10 => dest.cast::<UserInfo10>().write_unaligned(UserInfo10 {
                usri10_name: p.push_wstr(&self.name),
                usri10_comment: p.push_wstr(&self.comment),
                usri10_usr_comment: p.push_wstr(&self.usr_comment),
                usri10_full_name: p.push_wstr(&self.full_name),
            }),
            11 => dest.cast::<UserInfo11>().write_unaligned(UserInfo11 {
                usri11_name: p.push_wstr(&self.name),
                usri11_comment: p.push_wstr(&self.comment),
                usri11_usr_comment: p.push_wstr(&self.usr_comment),
                usri11_full_name: p.push_wstr(&self.full_name),
                usri11_priv: self.priv_level,
                usri11_auth_flags: 0,
                usri11_password_age: self.password_age,
                usri11_home_dir: p.push_wstr(&self.home_dir),
                usri11_parms: p.push_wstr(""),
                usri11_last_logon: 0,
                usri11_last_logoff: 0,
                usri11_bad_pw_count: DWORD::MAX,
                usri11_num_logons: DWORD::MAX,
                usri11_logon_server: p.push_wstr(server),
                usri11_country_code: 0,
                usri11_workstations: p.push_wstr(""),
                usri11_max_storage: DWORD::MAX,
                usri11_units_per_week: 168,
                usri11_logon_hours: null_mut(),
                usri11_code_page: 0,
            }),
            20 => dest.cast::<UserInfo20>().write_unaligned(UserInfo20 {
                usri20_name: p.push_wstr(&self.name),
                usri20_full_name: p.push_wstr(&self.full_name),
                usri20_comment: p.push_wstr(&self.comment),
                usri20_flags: self.flags,
                usri20_user_id: self.rid,
            }),
            23 => dest.cast::<UserInfo23>().write_unaligned(UserInfo23 {
                usri23_name: p.push_wstr(&self.name),
                usri23_full_name: p.push_wstr(&self.full_name),
                usri23_comment: p.push_wstr(&self.comment),
                usri23_flags: self.flags,
                usri23_user_sid: sid,
            }),
            // These accounts are local to the process. There is no Internet
            // provider association. Windows ignores the remaining members.
            24 => dest.cast::<UserInfo24>().write_unaligned(UserInfo24 {
                usri24_internet_identity: 0,
                usri24_flags: 0,
                usri24_internet_provider_name: null_mut(),
                usri24_internet_principal_name: null_mut(),
                usri24_user_sid: sid,
            }),
            _ => unreachable!(), // checked by header before allocation
        }
    }
}

pub(super) unsafe fn pack(
    users: &[User],
    level: DWORD,
    max_bytes: DWORD,
) -> Result<(*mut u8, usize), DWORD> {
    let record_size = header(level, true)?;
    let sid_size = if matches!(level, 4 | 23 | 24) { 28 } else { 0 };
    let server = format!("\\\\{}", host_computer_name());
    let (mut bytes, mut count) = (0usize, 0usize);
    for user in users {
        let size = record_size + sid_size + user.string_bytes(level, &server);
        if size > max_bytes as usize - bytes {
            break;
        }
        bytes += size;
        count += 1;
    }
    if count == 0 {
        return Ok((null_mut(), 0));
    }

    // Put all DWORD-aligned SIDs before the strings. Every user belongs to
    // the same single allocation and the caller frees just its base.
    let headers = count * record_size;
    let mut packed = NetBufPacker::alloc(bytes, headers + count * sid_size)?;
    for (i, user) in users[..count].iter().enumerate() {
        let dest = packed.base().add(i * record_size);
        let sid = if sid_size != 0 {
            let addr = packed.base().add(headers + i * sid_size);
            addr.cast::<[u8; 28]>()
                .write_unaligned(make_user_sid(user.rid));
            addr
        } else {
            null_mut()
        };
        user.write(level, dest, sid, &server, &mut packed);
    }
    Ok((packed.finish()?, count))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::read_wide_z;

    #[test]
    fn exact_page_sizes_include_variable_profile_strings_and_aligned_sids() {
        unsafe {
            let rows = [
                User {
                    name: "A".into(),
                    full_name: "A person".into(),
                    comment: "非 ASCII 名".into(),
                    usr_comment: "public".into(),
                    home_dir: r"C:\Users\A".into(),
                    script_path: r"C:\Scripts\local.cmd".into(),
                    profile: r"C:\Users\A\profile".into(),
                    home_drive: "C:".into(),
                    rid: 1234,
                    ..User::default()
                },
                User {
                    name: "🦊".into(),
                    rid: 1235,
                    ..User::default()
                },
            ];
            let server = format!("\\\\{}", host_computer_name());
            for level in [0, 1, 2, 3, 4, 10, 11, 20, 23, 24] {
                let fixed = header(level, true).unwrap();
                let sid_size = if matches!(level, 4 | 23 | 24) { 28 } else { 0 };
                let total = (fixed + sid_size + rows[0].string_bytes(level, &server)) as DWORD;
                assert_eq!(pack(&rows, level, total - 1), Ok((null_mut(), 0)));
                let (buf, count) = pack(&rows, level, total).unwrap();
                assert_eq!(count, 1);
                if level == 3 {
                    let user = buf.cast::<UserInfo3>().read_unaligned();
                    assert_eq!(read_wide_z(user.usri3_profile, 64), rows[0].profile);
                    assert_eq!(
                        read_wide_z(user.usri3_home_dir_drive, 64),
                        rows[0].home_drive
                    );
                }
                if sid_size != 0 {
                    let sid = buf.add(fixed);
                    assert_eq!(sid as usize & 3, 0);
                    assert_eq!(sid.cast::<[u8; 28]>().read_unaligned(), make_user_sid(1234));
                }
                assert_eq!(super::super::NetApiBufferFree(buf.cast()), 0);
                let (buf, count) = pack(&rows, level, DWORD::MAX).unwrap();
                assert_eq!(count, 2);
                if level != 24 {
                    let name = buf.add(fixed).cast::<*mut u16>().read_unaligned();
                    assert_eq!(read_wide_z(name, 8), rows[1].name);
                }
                assert_eq!(super::super::NetApiBufferFree(buf.cast()), 0);
            }
        }
    }
}
