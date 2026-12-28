#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define NERR_SUCCESS 0u
#define NERR_BUF_TOO_SMALL 2123u
#define NERR_USER_NOT_FOUND 2221u
#define NERR_USER_EXISTS 2224u
#define NERR_INVALID_COMPUTER 2351u
#define MAX_PREFERRED_LEN 0xFFFFFFFFu

#define NAMETYPE_COMPUTER 4u
#define FOREST_TRUST_TOP_LEVEL_NAME 0u
#define FOREST_TRUST_TOP_LEVEL_NAME_EX 1u
#define FOREST_TRUST_DOMAIN_INFO 2u
#define FOREST_TRUST_BINARY_INFO 3u
#define LSA_TLN_DISABLED_NEW 1u
#define LSA_TLN_DISABLED_ADMIN 2u

typedef struct {
    LPWSTR srvai0_alias;
    LPWSTR srvai0_target;
    BYTE srvai0_default;
    DWORD srvai0_reserved;
} TEST_SERVER_ALIAS_INFO_0;

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    PWSTR Buffer;
} TEST_LSA_UNICODE_STRING;

typedef struct {
    BYTE *Sid;
    TEST_LSA_UNICODE_STRING DnsName;
    TEST_LSA_UNICODE_STRING NetbiosName;
} TEST_LSA_FOREST_TRUST_DOMAIN_INFO;

typedef struct {
    ULONG Length;
    BYTE *Buffer;
} TEST_LSA_FOREST_TRUST_BINARY_DATA;

typedef struct {
    ULONG Flags;
    ULONG ForestTrustType;
    int64_t Time;
    union {
        TEST_LSA_UNICODE_STRING TopLevelName;
        TEST_LSA_FOREST_TRUST_DOMAIN_INFO DomainInfo;
        TEST_LSA_FOREST_TRUST_BINARY_DATA Data;
    } ForestTrustData;
} TEST_LSA_FOREST_TRUST_RECORD;

typedef struct {
    ULONG RecordCount;
    TEST_LSA_FOREST_TRUST_RECORD **Entries;
} TEST_LSA_FOREST_TRUST_INFORMATION;

typedef struct {
    LPWSTR usri0_name;
} TEST_USER_INFO_0;

typedef struct {
    LPWSTR usri1_name;
    LPWSTR usri1_password;
    DWORD usri1_password_age;
    DWORD usri1_priv;
    LPWSTR usri1_home_dir;
    LPWSTR usri1_comment;
    DWORD usri1_flags;
    LPWSTR usri1_script_path;
} TEST_USER_INFO_1;

typedef struct {
    LPWSTR usri2_name;
    LPWSTR usri2_password;
    DWORD usri2_password_age;
    DWORD usri2_priv;
    LPWSTR usri2_home_dir;
    LPWSTR usri2_comment;
    DWORD usri2_flags;
    LPWSTR usri2_script_path;
    DWORD usri2_auth_flags;
    LPWSTR usri2_full_name;
    LPWSTR usri2_usr_comment;
    LPWSTR usri2_parms;
    LPWSTR usri2_workstations;
    DWORD usri2_last_logon;
    DWORD usri2_last_logoff;
    DWORD usri2_acct_expires;
    DWORD usri2_max_storage;
    DWORD usri2_units_per_week;
    BYTE *usri2_logon_hours;
    DWORD usri2_bad_pw_count;
    DWORD usri2_num_logons;
    LPWSTR usri2_logon_server;
    DWORD usri2_country_code;
    DWORD usri2_code_page;
} TEST_USER_INFO_2;

typedef struct {
    TEST_USER_INFO_2 base;
    DWORD usri3_user_id;
    DWORD usri3_primary_group_id;
    LPWSTR usri3_profile;
    LPWSTR usri3_home_dir_drive;
    DWORD usri3_password_expired;
} TEST_USER_INFO_3;

typedef struct {
    DWORD usrmod0_min_passwd_len;
    DWORD usrmod0_max_passwd_age;
    DWORD usrmod0_min_passwd_age;
    DWORD usrmod0_force_logoff;
    DWORD usrmod0_password_hist_len;
} TEST_USER_MODALS_INFO_0;

typedef struct {
    DWORD usrmod3_lockout_duration;
    DWORD usrmod3_lockout_observation_window;
    DWORD usrmod3_lockout_threshold;
} TEST_USER_MODALS_INFO_3;

typedef struct {
    DWORD tod_elapsedt;
    DWORD tod_msecs;
    DWORD tod_hours;
    DWORD tod_mins;
    DWORD tod_secs;
    DWORD tod_hunds;
    LONG tod_timezone;
    DWORD tod_tinterval;
    DWORD tod_day;
    DWORD tod_month;
    DWORD tod_year;
    DWORD tod_weekday;
} TEST_TIME_OF_DAY_INFO;

_Static_assert(sizeof(TEST_SERVER_ALIAS_INFO_0) == 24, "SERVER_ALIAS_INFO_0 size");
_Static_assert(offsetof(TEST_SERVER_ALIAS_INFO_0, srvai0_default) == 16, "srvai0_default offset");
_Static_assert(offsetof(TEST_SERVER_ALIAS_INFO_0, srvai0_reserved) == 20, "srvai0_reserved offset");
_Static_assert(sizeof(TEST_LSA_UNICODE_STRING) == 16, "LSA_UNICODE_STRING size");
_Static_assert(offsetof(TEST_LSA_UNICODE_STRING, Buffer) == 8, "LSA_UNICODE_STRING Buffer");
_Static_assert(sizeof(TEST_LSA_FOREST_TRUST_DOMAIN_INFO) == 40, "DOMAIN_INFO size");
_Static_assert(sizeof(TEST_LSA_FOREST_TRUST_BINARY_DATA) == 16, "BINARY_DATA size");
_Static_assert(sizeof(TEST_LSA_FOREST_TRUST_RECORD) == 56, "FOREST_TRUST_RECORD size");
_Static_assert(offsetof(TEST_LSA_FOREST_TRUST_RECORD, Time) == 8, "FOREST_TRUST_RECORD Time");
_Static_assert(sizeof(TEST_LSA_FOREST_TRUST_INFORMATION) == 16, "FOREST_TRUST_INFORMATION size");
_Static_assert(sizeof(TEST_USER_MODALS_INFO_0) == 20, "USER_MODALS_INFO_0 size");
_Static_assert(sizeof(TEST_USER_MODALS_INFO_3) == 12, "USER_MODALS_INFO_3 size");

typedef BOOL (WINAPI *name_valid_fn)(LPCWSTR);
typedef LPWSTR (WINAPI *list_traverse_fn)(LPCWSTR, LPWSTR *, DWORD);
typedef BOOL (WINAPI *copy_str_buf_fn)(LPCWSTR, DWORD, const BYTE *, LPWSTR *, LPWSTR *);
typedef BOOL (WINAPI *pack_str_fn)(LPWSTR *, const BYTE *, LPWSTR *);
typedef DWORD (WINAPI *nt_to_api_fn)(LONG);
typedef LONG (WINAPI *api_to_nt_fn)(DWORD);
typedef LONG (WINAPI *tz_offset_fn)(void);
typedef DWORD (WINAPI *get_domain_fn)(LPWSTR *);
typedef DWORD (WINAPI *alloc_cfg_fn)(LPCWSTR, LPCWSTR, LPCWSTR, LPWSTR *);
typedef DWORD (WINAPI *str_to_nb_fn)(BYTE *, LPCWSTR, DWORD, DWORD);
typedef DWORD (WINAPI *merge_ft_fn)(LPCWSTR, const TEST_LSA_FOREST_TRUST_INFORMATION *,
                                    const TEST_LSA_FOREST_TRUST_INFORMATION *,
                                    TEST_LSA_FOREST_TRUST_INFORMATION **);
typedef DWORD (WINAPI *user_add_fn)(LPCWSTR, DWORD, const BYTE *, DWORD *);
typedef DWORD (WINAPI *user_get_fn)(LPCWSTR, LPCWSTR, DWORD, BYTE **);
typedef DWORD (WINAPI *user_set_fn)(LPCWSTR, LPCWSTR, DWORD, const BYTE *, DWORD *);
typedef DWORD (WINAPI *user_del_fn)(LPCWSTR, LPCWSTR);
typedef DWORD (WINAPI *modals_get_fn)(LPCWSTR, DWORD, BYTE **);
typedef DWORD (WINAPI *modals_set_fn)(LPCWSTR, DWORD, const BYTE *, DWORD *);
typedef DWORD (WINAPI *alias_mut_fn)(LPCWSTR, DWORD, const BYTE *);
typedef DWORD (WINAPI *alias_enum_fn)(LPCWSTR, DWORD, BYTE **, DWORD, DWORD *, DWORD *, DWORD *);
typedef DWORD (WINAPI *tod_fn)(LPCWSTR, BYTE **);
typedef DWORD (WINAPI *buf_free_fn)(void *);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

static TEST_LSA_UNICODE_STRING make_ustr(WCHAR *s) {
    TEST_LSA_UNICODE_STRING u;
    USHORT bytes = (USHORT)(wcslen(s) * sizeof(WCHAR));
    u.Length = bytes;
    u.MaximumLength = bytes;
    u.Buffer = s;
    return u;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE utl = LoadLibraryW(L"netutils.dll");
    HMODULE srv = LoadLibraryW(L"srvcli.dll");
    CHECK(net && utl && srv);

    GET(net, buf_free_fn, net_free, NetApiBufferFree);
    GET(net, tod_fn, remote_tod, NetRemoteTOD);

    /* 1. netutils.dll name validators + double-NUL list traversal */
    GET(utl, name_valid_fn, valid_comp, NetpIsComputerNameValid);
    GET(utl, name_valid_fn, valid_dom, NetpIsDomainNameValid);
    GET(utl, name_valid_fn, valid_grp, NetpIsGroupNameValid);
    GET(utl, name_valid_fn, valid_rem, NetpIsRemoteNameValid);
    GET(utl, name_valid_fn, valid_shr, NetpIsShareNameValid);
    GET(utl, name_valid_fn, valid_usr, NetpIsUserNameValid);
    GET(utl, list_traverse_fn, utl_trav, NetpwListTraverse);
    GET(net, list_traverse_fn, net_trav, I_NetListTraverse);

    CHECK(valid_comp(L"GUESTNODE01") == TRUE);
    CHECK(valid_comp(L"BAD*NAME") == FALSE);
    CHECK(valid_comp(NULL) == FALSE);
    CHECK(valid_dom(L"WORKGROUP") == TRUE);
    CHECK(valid_dom(L"TOO_LONG_DOMAIN_NAME") == FALSE);
    CHECK(valid_grp(L"Operators") == TRUE);
    CHECK(valid_grp(L"bad/group") == FALSE);
    CHECK(valid_shr(L"SharedDocs") == TRUE);
    CHECK(valid_shr(L"bad:share") == FALSE);
    CHECK(valid_usr(L"alice") == TRUE);
    CHECK(valid_usr(L"...") == FALSE);
    CHECK(valid_rem(L"\\\\host01\\public") == TRUE);
    CHECK(valid_rem(L"\\\\host01") == FALSE);
    CHECK(valid_rem(L"C:\\local") == FALSE);

    WCHAR list_buf[] = L"one\0two\0three\0";
    BYTE odd_cursor[10];
    memset(odd_cursor, 0xAA, sizeof(odd_cursor));
    LPWSTR start = list_buf;
    memcpy(odd_cursor + 1, &start, sizeof(start));
    LPWSTR item = utl_trav(NULL, (LPWSTR *)(odd_cursor + 1), 0);
    CHECK(item && wcscmp(item, L"one") == 0);
    item = net_trav(NULL, (LPWSTR *)(odd_cursor + 1), 0);
    CHECK(item && wcscmp(item, L"two") == 0);
    item = utl_trav(NULL, (LPWSTR *)(odd_cursor + 1), 0);
    CHECK(item && wcscmp(item, L"three") == 0);
    CHECK(net_trav(NULL, (LPWSTR *)(odd_cursor + 1), 0) == NULL);
    CHECK(utl_trav(L"bad", (LPWSTR *)(odd_cursor + 1), 0) == NULL);
    CHECK(odd_cursor[0] == 0xAA && odd_cursor[9] == 0xAA);

    /* 2. In-memory buffer packers */
    GET(net, copy_str_buf_fn, copy_str, NetpCopyStringToBuffer);
    GET(net, pack_str_fn, pack_str, NetpPackString);
    BYTE scratch[64];
    LPWSTR var_end = (LPWSTR)(scratch + sizeof(scratch));
    BYTE odd_out[10];
    memset(odd_out, 0xBB, sizeof(odd_out));
    CHECK(copy_str(L"hello", 5, scratch + 16, &var_end, (LPWSTR *)(odd_out + 1)) == TRUE);
    LPWSTR p1 = NULL;
    memcpy(&p1, odd_out + 1, sizeof(p1));
    CHECK(p1 == var_end && wcscmp(p1, L"hello") == 0);
    LPWSTR src2 = L"world";
    memcpy(odd_out + 1, &src2, sizeof(src2));
    CHECK(pack_str((LPWSTR *)(odd_out + 1), scratch + 16, &var_end) == TRUE);
    LPWSTR p2 = NULL;
    memcpy(&p2, odd_out + 1, sizeof(p2));
    CHECK(p2 == var_end && p2 < p1 && wcscmp(p2, L"world") == 0);
    LPWSTR saved_end = var_end;
    CHECK(copy_str(L"0123456789abcdef0123456789", 26, scratch + 16, &var_end, (LPWSTR *)(odd_out + 1)) == FALSE);
    memcpy(&p2, odd_out + 1, sizeof(p2));
    CHECK(p2 == NULL && var_end == saved_end);
    CHECK(odd_out[0] == 0xBB && odd_out[9] == 0xBB);

    /* 3. Status translation, timezone offset, domain name, config path, NetBIOS name */
    GET(net, nt_to_api_fn, nt_to_api, NetpNtStatusToApiStatus);
    GET(net, api_to_nt_fn, api_to_nt, NetpApiStatusToNtStatus);
    GET(net, tz_offset_fn, tz_offset, NetpLocalTimeZoneOffset);
    GET(net, get_domain_fn, get_domain, NetpGetDomainName);
    GET(net, alloc_cfg_fn, alloc_cfg, NetpAllocConfigName);
    GET(net, str_to_nb_fn, str_to_nb, NetpStringToNetBiosName);

    CHECK(nt_to_api(0) == NERR_SUCCESS);
    CHECK(api_to_nt(NERR_SUCCESS) == 0);
    CHECK(nt_to_api((LONG)0xC0000064u) == NERR_USER_NOT_FOUND);
    CHECK((DWORD)api_to_nt(NERR_USER_NOT_FOUND) == 0xC0000064u);
    CHECK(nt_to_api((LONG)0xC0000023u) == NERR_BUF_TOO_SMALL);
    CHECK((DWORD)api_to_nt(NERR_BUF_TOO_SMALL) == 0xC0000023u);

    LONG off = tz_offset();
    CHECK(off >= -14 * 3600 && off <= 14 * 3600 && (off % 60) == 0);
    BYTE *tod_raw = NULL;
    CHECK(remote_tod(NULL, &tod_raw) == NERR_SUCCESS && tod_raw);
    TEST_TIME_OF_DAY_INFO tod;
    memcpy(&tod, tod_raw, sizeof(tod));
    if (tod.tod_timezone != -1) {
        CHECK(off == tod.tod_timezone * 60);
    }
    CHECK(net_free(tod_raw) == NERR_SUCCESS);

    LPWSTR dom_name = NULL;
    CHECK(get_domain(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(get_domain(&dom_name) == NERR_SUCCESS && dom_name && wcslen(dom_name) > 0);
    CHECK(net_free(dom_name) == NERR_SUCCESS);

    LPWSTR cfg = NULL;
    CHECK(alloc_cfg(NULL, L"LanmanServer", NULL, &cfg) == NERR_SUCCESS && cfg);
    CHECK(wcscmp(cfg, L"System\\CurrentControlSet\\Services\\LanmanServer\\Parameters") == 0);
    CHECK(net_free(cfg) == NERR_SUCCESS);
    CHECK(alloc_cfg(L"BadDatabase", L"LanmanServer", NULL, &cfg) == ERROR_INVALID_PARAMETER && !cfg);

    BYTE nb_buf[18];
    memset(nb_buf, 0xCC, sizeof(nb_buf));
    CHECK(str_to_nb(nb_buf + 1, L"host01", NAMETYPE_COMPUTER, 0x20) == NERR_SUCCESS);
    CHECK(memcmp(nb_buf + 1, "HOST01         \x20", 16) == 0);
    CHECK(nb_buf[0] == 0xCC && nb_buf[17] == 0xCC);
    CHECK(str_to_nb(nb_buf + 1, L"TOO_LONG_NETBIOS_NAME", NAMETYPE_COMPUTER, 0x00) == ERROR_INVALID_NAME);

    /* 4. DsMergeForestTrustInformationW */
    GET(net, merge_ft_fn, merge_ft, DsMergeForestTrustInformationW);
    WCHAR corp[] = L"corp.invalid";
    WCHAR added[] = L"added.invalid";
    WCHAR excl[] = L"sub.corp.invalid";
    WCHAR nb_corp[] = L"CORP";
    BYTE sid[24] = {1, 4, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0};
    BYTE blob[3] = {1, 2, 3};

    TEST_LSA_FOREST_TRUST_RECORD old0 = {0}, old1 = {0};
    old0.Flags = LSA_TLN_DISABLED_ADMIN;
    old0.ForestTrustType = FOREST_TRUST_TOP_LEVEL_NAME;
    old0.Time = 1234;
    old0.ForestTrustData.TopLevelName = make_ustr(corp);
    old1.ForestTrustType = FOREST_TRUST_TOP_LEVEL_NAME_EX;
    old1.Time = 5678;
    old1.ForestTrustData.TopLevelName = make_ustr(excl);
    TEST_LSA_FOREST_TRUST_RECORD *old_list[2] = {&old0, &old1};
    TEST_LSA_FOREST_TRUST_INFORMATION old_ft = {2, old_list};

    TEST_LSA_FOREST_TRUST_RECORD new0 = {0}, new1 = {0}, new2 = {0}, new3 = {0};
    new0.ForestTrustType = FOREST_TRUST_TOP_LEVEL_NAME;
    new0.ForestTrustData.TopLevelName = make_ustr(corp);
    new1.ForestTrustType = FOREST_TRUST_TOP_LEVEL_NAME;
    new1.ForestTrustData.TopLevelName = make_ustr(added);
    new2.ForestTrustType = FOREST_TRUST_DOMAIN_INFO;
    new2.ForestTrustData.DomainInfo.Sid = sid;
    new2.ForestTrustData.DomainInfo.DnsName = make_ustr(corp);
    new2.ForestTrustData.DomainInfo.NetbiosName = make_ustr(nb_corp);
    new3.ForestTrustType = FOREST_TRUST_BINARY_INFO;
    new3.ForestTrustData.Data.Length = sizeof(blob);
    new3.ForestTrustData.Data.Buffer = blob;
    TEST_LSA_FOREST_TRUST_RECORD *new_list[4] = {&new0, &new1, &new2, &new3};
    TEST_LSA_FOREST_TRUST_INFORMATION new_ft = {4, new_list};

    TEST_LSA_FOREST_TRUST_INFORMATION *merged = NULL;
    CHECK(merge_ft(NULL, &new_ft, &old_ft, &merged) == ERROR_INVALID_PARAMETER && !merged);
    CHECK(merge_ft(L"corp.invalid", &new_ft, &old_ft, &merged) == NERR_SUCCESS && merged);
    CHECK(merged->RecordCount == 5);
    CHECK(merged->Entries[0]->Flags == LSA_TLN_DISABLED_ADMIN && merged->Entries[0]->Time == 1234);
    CHECK(merged->Entries[1]->Flags == LSA_TLN_DISABLED_NEW);
    CHECK(merged->Entries[4]->ForestTrustType == FOREST_TRUST_TOP_LEVEL_NAME_EX);
    CHECK(wcscmp(merged->Entries[4]->ForestTrustData.TopLevelName.Buffer, L"sub.corp.invalid") == 0);
    CHECK(net_free(merged) == NERR_SUCCESS);

    /* 5. NetUserSetInfo + NetUserModalsSet */
    GET(net, user_add_fn, user_add, NetUserAdd);
    GET(net, user_get_fn, user_get, NetUserGetInfo);
    GET(net, user_set_fn, user_set, NetUserSetInfo);
    GET(net, user_del_fn, user_del, NetUserDel);
    GET(net, modals_get_fn, modals_get, NetUserModalsGet);
    GET(net, modals_set_fn, modals_set, NetUserModalsSet);

    TEST_USER_INFO_1 u1 = {0};
    u1.usri1_name = L"synth_user1";
    u1.usri1_priv = 1;
    CHECK(user_add(NULL, 1, (const BYTE *)&u1, NULL) == NERR_SUCCESS);
    LPWSTR note = L"guest metadata";
    CHECK(user_set(L"\\\\remote.invalid", L"synth_user1", 1007, (const BYTE *)&note, NULL) == NERR_INVALID_COMPUTER);
    CHECK(user_set(NULL, L"synth_user1", 1003, (const BYTE *)&note, NULL) == ERROR_NOT_SUPPORTED);
    CHECK(user_set(NULL, L"synth_user1", 1007, (const BYTE *)&note, NULL) == NERR_SUCCESS);
    LPWSTR prof = L"C:\\Users\\synth_user1\\prof";
    CHECK(user_set(NULL, L"synth_user1", 1052, (const BYTE *)&prof, NULL) == NERR_SUCCESS);
    BYTE *u3_raw = NULL;
    CHECK(user_get(NULL, L"synth_user1", 3, &u3_raw) == NERR_SUCCESS && u3_raw);
    TEST_USER_INFO_3 u3;
    memcpy(&u3, u3_raw, sizeof(u3));
    CHECK(wcscmp(u3.base.usri2_comment, L"guest metadata") == 0);
    CHECK(wcscmp(u3.usri3_profile, L"C:\\Users\\synth_user1\\prof") == 0);
    CHECK(net_free(u3_raw) == NERR_SUCCESS);
    TEST_USER_INFO_0 rename0 = { L"synth_user2" };
    CHECK(user_set(NULL, L"synth_user1", 0, (const BYTE *)&rename0, NULL) == NERR_SUCCESS);
    CHECK(user_del(NULL, L"synth_user2") == NERR_SUCCESS);

    BYTE *mod0_orig_raw = NULL, *mod3_orig_raw = NULL;
    CHECK(modals_get(NULL, 0, &mod0_orig_raw) == NERR_SUCCESS && mod0_orig_raw);
    CHECK(modals_get(NULL, 3, &mod3_orig_raw) == NERR_SUCCESS && mod3_orig_raw);
    TEST_USER_MODALS_INFO_0 mod0_orig, mod0_set = {10, 86400u * 30u, 86400u, 3600u, 6};
    TEST_USER_MODALS_INFO_3 mod3_orig, mod3_set = {600, 300, 5};
    memcpy(&mod0_orig, mod0_orig_raw, sizeof(mod0_orig));
    memcpy(&mod3_orig, mod3_orig_raw, sizeof(mod3_orig));
    CHECK(net_free(mod0_orig_raw) == NERR_SUCCESS);
    CHECK(net_free(mod3_orig_raw) == NERR_SUCCESS);

    BYTE odd_mod[22];
    memset(odd_mod, 0x77, sizeof(odd_mod));
    memcpy(odd_mod + 1, &mod0_set, sizeof(mod0_set));
    CHECK(modals_set(NULL, 0, odd_mod + 1, NULL) == NERR_SUCCESS);
    CHECK(modals_set(NULL, 3, (const BYTE *)&mod3_set, NULL) == NERR_SUCCESS);
    CHECK(modals_set(NULL, 1, (const BYTE *)&mod3_set, NULL) == ERROR_NOT_SUPPORTED);
    BYTE *mod_chk = NULL;
    CHECK(modals_get(NULL, 0, &mod_chk) == NERR_SUCCESS && mod_chk);
    TEST_USER_MODALS_INFO_0 got0;
    memcpy(&got0, mod_chk, sizeof(got0));
    CHECK(got0.usrmod0_min_passwd_len == 10 && got0.usrmod0_password_hist_len == 6);
    CHECK(net_free(mod_chk) == NERR_SUCCESS);
    CHECK(modals_set(NULL, 0, (const BYTE *)&mod0_orig, NULL) == NERR_SUCCESS);
    CHECK(modals_set(NULL, 3, (const BYTE *)&mod3_orig, NULL) == NERR_SUCCESS);
    CHECK(odd_mod[0] == 0x77 && odd_mod[21] == 0x77);

    /* 6. srvcli.dll NetServerAliasAdd / Enum / Del */
    GET(srv, alias_mut_fn, alias_add, NetServerAliasAdd);
    GET(srv, alias_mut_fn, alias_del, NetServerAliasDel);
    GET(srv, alias_enum_fn, alias_enum, NetServerAliasEnum);

    TEST_SERVER_ALIAS_INFO_0 a0 = { L"srv-alias.local", L"guest-node", 1, 0 };
    BYTE odd_alias[26];
    memset(odd_alias, 0x55, sizeof(odd_alias));
    memcpy(odd_alias + 1, &a0, sizeof(a0));
    CHECK(alias_add(L"\\\\remote.invalid", 0, odd_alias + 1) == NERR_INVALID_COMPUTER);
    CHECK(alias_add(NULL, 0, odd_alias + 1) == NERR_SUCCESS);
    CHECK(alias_add(NULL, 0, odd_alias + 1) == ERROR_ALREADY_EXISTS);

    BYTE *aliases_buf = NULL;
    DWORD entries = 0, total = 0, resume = 0;
    CHECK(alias_enum(NULL, 0, &aliases_buf, 8, &entries, &total, &resume) == ERROR_MORE_DATA);
    CHECK(!aliases_buf && entries == 0 && total >= 1);
    CHECK(alias_enum(NULL, 0, &aliases_buf, MAX_PREFERRED_LEN, &entries, &total, &resume) == NERR_SUCCESS);
    CHECK(aliases_buf && entries == total && entries >= 1);
    int found = 0;
    for (DWORD i = 0; i < entries; ++i) {
        TEST_SERVER_ALIAS_INFO_0 row;
        memcpy(&row, aliases_buf + i * sizeof(row), sizeof(row));
        if (wcscmp(row.srvai0_alias, L"srv-alias.local") == 0 &&
            wcscmp(row.srvai0_target, L"guest-node") == 0 &&
            row.srvai0_default == 1) {
            found = 1;
        }
    }
    CHECK(found);
    CHECK(net_free(aliases_buf) == NERR_SUCCESS);
    CHECK(alias_del(NULL, 0, odd_alias + 1) == NERR_SUCCESS);
    CHECK(alias_del(NULL, 0, odd_alias + 1) == ERROR_NOT_FOUND);
    CHECK(odd_alias[0] == 0x55 && odd_alias[25] == 0x55);

    puts("PASS network");
    return 0;
}
