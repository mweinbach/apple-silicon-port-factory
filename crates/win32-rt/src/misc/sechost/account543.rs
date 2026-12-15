//! AMD64 `sechost!LsaLookupUserAccountType` (sechost.dll 26100.863 RVA 24130,
//! effective-token SID helper RVA 25af8) and `lsasrv!LsapLookupUserAccountType`
//! (lsasrv.dll 19041.84 RVA 1c5e0, cold 8a030..8a2bc; `LsapSidBelongsToDomain`
//! 1c81c; `LsapIsDomainUser` 1c900; `LsapSidBelongsToIdProv` 3440;
//! `LsapDefAppsSid` init 54f3b / string 143f20).
//!
//! Standalone guest semantics: uses only guest token state and guest LSA policy
//! (`PolicyAccountDomainInformation` / `PolicyPrimaryDomainInformation`).
//! No credentials, external services, or host policy are accessed.

use crate::advapi32;
use crate::kernel32::guest::{RecordInput, WatchedDword};
use crate::ntdll::{STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::types::NTSTATUS;

const SID_REVISION: u8 = 1;
const MAX_SUB_AUTHORITIES: usize = 15;
const MAX_SID_BYTES: usize = 8 + MAX_SUB_AUTHORITIES * 4; // 68 (0x44)
const UNKNOWN_USER_ACCOUNT: u32 = 0;
const LOCAL_USER_ACCOUNT: u32 = 1;
const EXTERNAL_DOMAIN_USER_ACCOUNT: u32 = 3;
const AAD_USER_ACCOUNT: u32 = 5;

const NT_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 5];
const AAD_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 12];
const SECURITY_NT_NON_UNIQUE: u32 = 21;
const SECURITY_BUILTIN_DOMAIN_RID: u32 = 32;

// lsasrv.dll 19041.84 RVA 54f3b / 143f20:
// L"S-1-5-21-2702878673-795188819-444038987-2781"
const DEF_APPS_SUBS: [u32; 5] = [21, 2_702_878_673, 795_188_819, 444_038_987, 2781];

struct Sid {
    authority: [u8; 6],
    subs: [u32; MAX_SUB_AUTHORITIES],
    count: usize,
}

impl Sid {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let count = usize::from(*bytes.get(1)?);
        if bytes[0] != SID_REVISION || count > MAX_SUB_AUTHORITIES || bytes.len() != 8 + count * 4 {
            return None;
        }
        let mut subs = [0; MAX_SUB_AUTHORITIES];
        for (slot, raw) in subs.iter_mut().zip(bytes[8..].chunks_exact(4)) {
            *slot = u32::from_le_bytes(raw.try_into().unwrap());
        }
        Some(Self {
            authority: bytes[2..8].try_into().unwrap(),
            subs,
            count,
        })
    }

    fn account_type(&self) -> u32 {
        let subs = &self.subs[..self.count];
        match self.authority {
            AAD_AUTHORITY => AAD_USER_ACCOUNT,
            NT_AUTHORITY if subs.first() == Some(&SECURITY_BUILTIN_DOMAIN_RID) => {
                LOCAL_USER_ACCOUNT
            }
            NT_AUTHORITY if subs.len() > 1 && subs[0] == SECURITY_NT_NON_UNIQUE => {
                // LsapIsDomainUser (1c900) precedes the domain-prefix test.
                // RtlEqualPrefixSid compares equal counts, including one RID
                // beyond the domain. The standalone primary domain has no SID.
                if subs == DEF_APPS_SUBS {
                    UNKNOWN_USER_ACCOUNT
                } else if subs[..subs.len() - 1] == advapi32::ACCOUNT_DOMAIN_SUBS {
                    LOCAL_USER_ACCOUNT
                } else {
                    EXTERNAL_DOMAIN_USER_ACCOUNT
                }
            }
            _ => UNKNOWN_USER_ACCOUNT,
        }
    }
}

unsafe fn read_guest_sid(sid: *const u8) -> Result<Sid, NTSTATUS> {
    let input = RecordInput::new(sid as usize, 8).ok_or(STATUS_ACCESS_VIOLATION)?;
    let mut header = [0u8; 8];
    if !input.copy(sid, &mut header) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    if header[0] != SID_REVISION || usize::from(header[1]) > MAX_SUB_AUTHORITIES {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let len = 8 + usize::from(header[1]) * 4;
    if len == 8 {
        return Sid::parse(&header).ok_or(STATUS_INVALID_PARAMETER);
    }
    let mut bytes = [0u8; MAX_SID_BYTES];
    if !input.copy(sid, &mut bytes[..len]) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    if bytes[..8] != header {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Sid::parse(&bytes[..len]).ok_or(STATUS_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn LsaLookupUserAccountType(
    sid: *const u8,
    account_type: *mut u32,
) -> NTSTATUS {
    // sechost.dll 26100.863 RVA 24157 zeroes *AccountType before resolving SID.
    let Some(out) = WatchedDword::capture(account_type) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if !out.write(UNKNOWN_USER_ACCOUNT) {
        return STATUS_ACCESS_VIOLATION;
    }

    let target = if sid.is_null() {
        advapi32::effective_user_sid()
            .and_then(|bytes| Sid::parse(&bytes).ok_or(STATUS_INVALID_PARAMETER))
    } else {
        read_guest_sid(sid)
    };
    let kind = match target {
        Ok(sid) => sid.account_type(),
        Err(status) => return status,
    };
    if !out.write(kind) {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use crate::kernel32::memory;
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        MEM_WRITE_WATCH, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::teb;
    use std::ffi::c_void;

    use std::ptr::{null, null_mut};
    const CURRENT_THREAD: crate::types::HANDLE = (-2isize) as crate::types::HANDLE;
    const STATUS_CANT_OPEN_ANONYMOUS: NTSTATUS = 0xc000_00a6u32 as i32;

    fn sid_bytes(authority: u8, subs: &[u32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + subs.len() * 4);
        out.push(SID_REVISION);
        out.push(subs.len() as u8);
        out.extend_from_slice(&[0, 0, 0, 0, 0, authority]);
        for &sub in subs {
            out.extend_from_slice(&sub.to_le_bytes());
        }
        out
    }

    struct RevertGuard;

    impl Drop for RevertGuard {
        fn drop(&mut self) {
            unsafe {
                advapi32::RevertToSelf();
            }
        }
    }

    struct AllocGuard(*mut c_void);

    impl Drop for AllocGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    VirtualFree(self.0, 0, MEM_RELEASE);
                }
            }
        }
    }

    #[test]
    fn null_sid_uses_effective_guest_token_and_respects_impersonation() {
        unsafe {
            let _revert = RevertGuard;
            let saved_err = teb::last_error();
            teb::set_last_error(0x1357_2468);

            let mut out = 0xdead_beefu32;
            assert_eq!(LsaLookupUserAccountType(null(), &mut out), STATUS_SUCCESS);
            assert_eq!(out, UNKNOWN_USER_ACCOUNT);
            assert_eq!(teb::last_error(), 0x1357_2468);

            assert_ne!(advapi32::ImpersonateSelf(2), 0);
            teb::set_last_error(0x1357_2468);
            out = 0xdead_beef;
            assert_eq!(LsaLookupUserAccountType(null(), &mut out), STATUS_SUCCESS);
            assert_eq!(out, UNKNOWN_USER_ACCOUNT);
            assert_eq!(teb::last_error(), 0x1357_2468);

            assert_ne!(advapi32::ImpersonateAnonymousToken(CURRENT_THREAD), 0);
            teb::set_last_error(0x1357_2468);
            out = 0xdead_beef;
            assert_eq!(
                LsaLookupUserAccountType(null(), &mut out),
                STATUS_CANT_OPEN_ANONYMOUS
            );
            assert_eq!(out, UNKNOWN_USER_ACCOUNT);
            assert_eq!(teb::last_error(), 0x1357_2468);

            assert_ne!(advapi32::ImpersonateSelf(0), 0);
            teb::set_last_error(0x1357_2468);
            out = 0xdead_beef;
            assert_eq!(
                LsaLookupUserAccountType(null(), &mut out),
                STATUS_CANT_OPEN_ANONYMOUS
            );
            assert_eq!(out, UNKNOWN_USER_ACCOUNT);
            assert_eq!(teb::last_error(), 0x1357_2468);

            assert_ne!(advapi32::RevertToSelf(), 0);
            teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn standalone_guest_policy_classification_matches_lsasrv() {
        unsafe {
            let account = &advapi32::ACCOUNT_DOMAIN_SUBS;
            let mut local_user_subs = account.to_vec();
            local_user_subs.push(1001);
            let mut local_admin_subs = account.to_vec();
            local_admin_subs.push(500);
            let mut local_grandchild_subs = local_user_subs.clone();
            local_grandchild_subs.push(1);

            let cases: &[(Vec<u8>, u32)] = &[
                (sid_bytes(5, &local_user_subs), LOCAL_USER_ACCOUNT),
                (sid_bytes(5, &local_admin_subs), LOCAL_USER_ACCOUNT),
                // Bare account domain and grandchild fail RtlEqualPrefixSid(member, sid).
                (sid_bytes(5, account), EXTERNAL_DOMAIN_USER_ACCOUNT),
                (
                    sid_bytes(5, &local_grandchild_subs),
                    EXTERNAL_DOMAIN_USER_ACCOUNT,
                ),
                // BUILTIN domain and its child SIDs match LsapSidBelongsToDomain.
                (sid_bytes(5, &[32]), LOCAL_USER_ACCOUNT),
                (sid_bytes(5, &[32, 544]), LOCAL_USER_ACCOUNT),
                (sid_bytes(5, &[32, 545]), LOCAL_USER_ACCOUNT),
                // External NT 21 domain SIDs (sub_count > 1), excluding DefApps SID.
                (
                    sid_bytes(5, &[21, 9, 8, 7, 1001]),
                    EXTERNAL_DOMAIN_USER_ACCOUNT,
                ),
                (sid_bytes(5, &[21, 1]), EXTERNAL_DOMAIN_USER_ACCOUNT),
                (sid_bytes(5, &DEF_APPS_SUBS), UNKNOWN_USER_ACCOUNT),
                (
                    sid_bytes(5, &[21, 2_702_878_673, 795_188_819, 444_038_987, 2782]),
                    EXTERNAL_DOMAIN_USER_ACCOUNT,
                ),
                (sid_bytes(5, &[21]), UNKNOWN_USER_ACCOUNT),
                // Authority 12 (Azure AD).
                (sid_bytes(12, &[1, 111, 222, 333, 444]), AAD_USER_ACCOUNT),
                (sid_bytes(12, &[]), AAD_USER_ACCOUNT),
                // Other well-known / default guest user SIDs -> unknown (0).
                (sid_bytes(5, &[1000]), UNKNOWN_USER_ACCOUNT),
                (sid_bytes(5, &[18]), UNKNOWN_USER_ACCOUNT),
                (sid_bytes(1, &[0]), UNKNOWN_USER_ACCOUNT),
            ];

            for (raw, expected) in cases {
                let mut out = 0xdead_beefu32;
                assert_eq!(
                    LsaLookupUserAccountType(raw.as_ptr(), &mut out),
                    STATUS_SUCCESS
                );
                assert_eq!(out, *expected);
            }
        }
    }

    #[test]
    fn unaligned_invalid_and_protected_buffers_are_handled_safely() {
        unsafe {
            // Unaligned SID input (+1) and unaligned output (+1) with guard canaries.
            let raw = sid_bytes(5, &[32, 544]);
            let mut unaligned_sid = vec![0xa5u8];
            unaligned_sid.extend_from_slice(&raw);
            unaligned_sid.push(0x5a);
            let mut unaligned_out = [0xc3u8, 0xff, 0xff, 0xff, 0xff, 0x3c];
            assert_eq!(
                LsaLookupUserAccountType(
                    unaligned_sid.as_ptr().add(1),
                    unaligned_out.as_mut_ptr().add(1).cast(),
                ),
                STATUS_SUCCESS
            );
            assert_eq!(unaligned_out[0], 0xc3);
            assert_eq!(unaligned_out[5], 0x3c);
            assert_eq!(
                u32::from_le_bytes(unaligned_out[1..5].try_into().unwrap()),
                LOCAL_USER_ACCOUNT
            );

            // Null output -> STATUS_ACCESS_VIOLATION.
            assert_eq!(
                LsaLookupUserAccountType(raw.as_ptr(), null_mut()),
                STATUS_ACCESS_VIOLATION
            );

            // Invalid revision and >15 sub-authorities zero output first and return STATUS_INVALID_PARAMETER.
            let mut bad_rev = raw.clone();
            bad_rev[0] = 2;
            let mut out = 0xdead_beefu32;
            assert_eq!(
                LsaLookupUserAccountType(bad_rev.as_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, UNKNOWN_USER_ACCOUNT);

            let mut too_many = vec![0u8; 8 + 16 * 4];
            too_many[0] = 1;
            too_many[1] = 16;
            too_many[7] = 5;
            out = 0xdead_beef;
            assert_eq!(
                LsaLookupUserAccountType(too_many.as_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, UNKNOWN_USER_ACCOUNT);

            // Unreadable input zeroes output first and returns STATUS_ACCESS_VIOLATION.
            out = 0xdead_beef;
            assert_eq!(
                LsaLookupUserAccountType(0x1000usize as *const u8, &mut out),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(out, UNKNOWN_USER_ACCOUNT);

            // One 16 KiB host page of four 4 KiB guest pages: page 0 RW, page 1 NOACCESS
            // (tests subpage staging + straddle into NOACCESS).
            let two_pages = AllocGuard(VirtualAlloc(
                null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ));
            assert!(!two_pages.0.is_null());
            let base = two_pages.0.cast::<u8>();
            // Place a 16-byte BUILTIN child SID inside page 0, and a 16-byte SID straddling into page 1.
            let subpage_sid = base.add(0x0fe0);
            std::ptr::copy_nonoverlapping(raw.as_ptr(), subpage_sid, raw.len());
            let straddle_sid = base.add(0x0ff8);
            std::ptr::copy_nonoverlapping(raw.as_ptr(), straddle_sid, 8);
            let subpage_out = base.add(0x0fd1).cast::<u32>();
            subpage_out.write_unaligned(0xdead_beef);
            let mut old = 0u32;
            assert_ne!(
                VirtualProtect(base.add(0x1000).cast(), 0x1000, PAGE_NOACCESS, &mut old),
                0
            );

            assert_eq!(
                LsaLookupUserAccountType(subpage_sid, subpage_out),
                STATUS_SUCCESS
            );
            let mut staged = [0u8; 4];
            assert_eq!(
                memory::read_guest_io_bytes(subpage_out.cast(), &mut staged),
                Ok(())
            );
            assert_eq!(u32::from_le_bytes(staged), LOCAL_USER_ACCOUNT);

            assert_eq!(
                memory::write_guest_io_bytes(subpage_out.cast(), &0xdead_beefu32.to_le_bytes()),
                Ok(())
            );
            assert_eq!(
                LsaLookupUserAccountType(straddle_sid, subpage_out),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                memory::read_guest_io_bytes(subpage_out.cast(), &mut staged),
                Ok(())
            );
            assert_eq!(u32::from_le_bytes(staged), UNKNOWN_USER_ACCOUNT);

            // Read-only page: allowed as SID input, rejected as output without mutation.
            let ro_page = AllocGuard(VirtualAlloc(
                null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ));
            assert!(!ro_page.0.is_null());
            let ro = ro_page.0.cast::<u8>();
            std::ptr::copy_nonoverlapping(raw.as_ptr(), ro, raw.len());
            ro.add(32).cast::<u32>().write_unaligned(0x1234_5678);
            assert_ne!(
                VirtualProtect(ro_page.0, 0x4000, PAGE_READONLY, &mut old),
                0
            );

            out = 0xdead_beef;
            assert_eq!(LsaLookupUserAccountType(ro, &mut out), STATUS_SUCCESS);
            assert_eq!(out, LOCAL_USER_ACCOUNT);
            assert_eq!(
                LsaLookupUserAccountType(ro, ro.add(32).cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(memory::read_guest_io_bytes(ro.add(32), &mut staged), Ok(()));
            assert_eq!(u32::from_le_bytes(staged), 0x1234_5678);

            // MEM_WRITE_WATCH output page works cleanly via staged watched write.
            let ww_page = AllocGuard(VirtualAlloc(
                null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            ));
            assert!(!ww_page.0.is_null());
            let aad_sid = sid_bytes(12, &[1, 7, 8]);
            let ww_out = ww_page.0.cast::<u8>().add(3).cast::<u32>();
            assert_eq!(
                LsaLookupUserAccountType(aad_sid.as_ptr(), ww_out),
                STATUS_SUCCESS
            );
            assert_eq!(
                memory::read_guest_io_bytes(ww_out.cast(), &mut staged),
                Ok(())
            );
            assert_eq!(u32::from_le_bytes(staged), AAD_USER_ACCOUNT);
            assert_eq!(
                LsaLookupUserAccountType(raw.as_ptr(), ww_out),
                STATUS_SUCCESS
            );
            assert_eq!(
                memory::read_guest_io_bytes(ww_out.cast(), &mut staged),
                Ok(())
            );
            assert_eq!(u32::from_le_bytes(staged), LOCAL_USER_ACCOUNT);

            // Generation-watch rejects writes after VirtualFree + same-address VirtualAlloc.
            for flags in [0, MEM_WRITE_WATCH] {
                let gen_base = VirtualAlloc(
                    null_mut(),
                    0x10000,
                    MEM_RESERVE | MEM_COMMIT | flags,
                    PAGE_READWRITE,
                );
                assert!(!gen_base.is_null());
                let gen_ptr = gen_base.cast::<u8>().add(5).cast::<u32>();
                let watched = WatchedDword::capture(gen_ptr).unwrap();
                let generation = memory::allocation_generation(gen_ptr as usize).unwrap();
                assert_ne!(VirtualFree(gen_base, 0, MEM_RELEASE), 0);
                let recycled = AllocGuard(VirtualAlloc(
                    gen_base,
                    0x10000,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_READWRITE,
                ));
                assert_eq!(recycled.0, gen_base);
                gen_ptr.write_unaligned(0x55aa_55aa);
                assert!(!watched.write(LOCAL_USER_ACCOUNT));
                assert_eq!(gen_ptr.read_unaligned(), 0x55aa_55aa);
                assert!(
                    memory::read_guest_io_generation(gen_ptr.cast(), &mut staged, generation)
                        .is_err()
                );
            }
        }
    }
}
