// Dynamic Win64 guest test for verified srvcli.dll Local* MIDL/NDR wrappers:
// - LocalAliasGet
// - LocalShareAdd, LocalShareDelEx, LocalShareEnum, LocalShareEnumEx,
//   LocalShareGetInfo, LocalShareGetInfoEx, LocalShareSetInfo
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define SRV65_NERR_SUCCESS 0UL
#define SRV65_NERR_USER_NOT_FOUND 2221UL
#define SRV65_NERR_NET_NAME_NOT_FOUND 2310UL
#define SRV65_NERR_CLIENT_NAME_NOT_FOUND 2312UL
#define SRV65_NERR_INVALID_COMPUTER 2351UL
#define SRV65_SHARE_SEC_DESC_PARMNUM 501UL

typedef struct {
    LPWSTR srvai0_alias;
    LPWSTR srvai0_target;
    BYTE srvai0_default;
    DWORD srvai0_reserved;
} SERVER_ALIAS_INFO_0_G;

typedef struct {
    LPWSTR shi503_netname;
    DWORD shi503_type;
    LPWSTR shi503_remark;
    DWORD shi503_permissions;
    DWORD shi503_max_uses;
    DWORD shi503_current_uses;
    LPWSTR shi503_path;
    LPWSTR shi503_passwd;
    LPWSTR shi503_servername;
    DWORD shi503_reserved;
    BYTE *shi503_security_descriptor;
    DWORD share_flags;
    DWORD ca_timeout;
    DWORD ext_flags;
    DWORD caching_mode;
    DWORD qos_flags;
    GUID guid;
} LOCAL_SHARE_INFO_G;

_Static_assert(sizeof(SERVER_ALIAS_INFO_0_G) == 24, "SERVER_ALIAS_INFO_0_G size");
_Static_assert(offsetof(SERVER_ALIAS_INFO_0_G, srvai0_target) == 8, "alias target off");
_Static_assert(offsetof(SERVER_ALIAS_INFO_0_G, srvai0_default) == 16, "alias default off");
_Static_assert(offsetof(SERVER_ALIAS_INFO_0_G, srvai0_reserved) == 20, "alias reserved off");

_Static_assert(sizeof(LOCAL_SHARE_INFO_G) == 120, "LOCAL_SHARE_INFO_G size");
_Static_assert(offsetof(LOCAL_SHARE_INFO_G, shi503_path) == 40, "share path off");
_Static_assert(offsetof(LOCAL_SHARE_INFO_G, shi503_servername) == 56, "share servername off");
_Static_assert(offsetof(LOCAL_SHARE_INFO_G, shi503_reserved) == 64, "share reserved off");
_Static_assert(offsetof(LOCAL_SHARE_INFO_G, shi503_security_descriptor) == 72, "share sd off");
_Static_assert(offsetof(LOCAL_SHARE_INFO_G, share_flags) == 80, "share flags off");
_Static_assert(offsetof(LOCAL_SHARE_INFO_G, guid) == 100, "share guid off");

typedef DWORD (WINAPI *fn_NetApiBufferFree)(LPVOID);
typedef DWORD (WINAPI *fn_NetServerAliasAdd)(LPCWSTR, DWORD, const BYTE *);
typedef DWORD (WINAPI *fn_NetServerAliasDel)(LPCWSTR, DWORD, const BYTE *);
typedef LONG (WINAPI *fn_RtlCreateSecurityDescriptor)(BYTE *, DWORD);

typedef DWORD (WINAPI *fn_LocalAliasGet)(LPCWSTR, BYTE **);
typedef DWORD (WINAPI *fn_LocalShareAdd)(BYTE *, DWORD, DWORD, BYTE **, DWORD *);
typedef DWORD (WINAPI *fn_LocalShareDelEx)(LPCWSTR, LPCWSTR);
typedef DWORD (WINAPI *fn_LocalShareEnum)(BYTE **, DWORD *, DWORD *, DWORD *);
typedef DWORD (WINAPI *fn_LocalShareEnumEx)(DWORD, BYTE **, DWORD *, DWORD *, DWORD *);
typedef DWORD (WINAPI *fn_LocalShareGetInfo)(LPCWSTR, LPCWSTR, DWORD, BYTE **);
typedef DWORD (WINAPI *fn_LocalShareGetInfoEx)(DWORD, LPCWSTR, LPCWSTR, DWORD, BYTE **);
typedef DWORD (WINAPI *fn_LocalShareSetInfo)(BYTE *, DWORD *);

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    HMODULE netapi = LoadLibraryA("netapi32.dll");
    HMODULE srvcli = LoadLibraryA("srvcli.dll");
    CHECK(k32 && ntdll && netapi && srvcli);
    CHECK(is_port_builtin(k32) && is_port_builtin(ntdll));
    CHECK(is_port_builtin(netapi) && is_port_builtin(srvcli));

    fn_NetApiBufferFree pNetApiBufferFree =
        (fn_NetApiBufferFree)(void *)GetProcAddress(netapi, "NetApiBufferFree");
    fn_NetServerAliasAdd pNetServerAliasAdd =
        (fn_NetServerAliasAdd)(void *)GetProcAddress(srvcli, "NetServerAliasAdd");
    fn_NetServerAliasDel pNetServerAliasDel =
        (fn_NetServerAliasDel)(void *)GetProcAddress(srvcli, "NetServerAliasDel");
    fn_RtlCreateSecurityDescriptor pRtlCreateSD =
        (fn_RtlCreateSecurityDescriptor)(void *)GetProcAddress(ntdll, "RtlCreateSecurityDescriptor");
    CHECK(pNetApiBufferFree && pNetServerAliasAdd && pNetServerAliasDel && pRtlCreateSD);

    fn_LocalAliasGet pLocalAliasGet =
        (fn_LocalAliasGet)(void *)GetProcAddress(srvcli, "LocalAliasGet");
    fn_LocalShareAdd pLocalShareAdd =
        (fn_LocalShareAdd)(void *)GetProcAddress(srvcli, "LocalShareAdd");
    fn_LocalShareDelEx pLocalShareDelEx =
        (fn_LocalShareDelEx)(void *)GetProcAddress(srvcli, "LocalShareDelEx");
    fn_LocalShareEnum pLocalShareEnum =
        (fn_LocalShareEnum)(void *)GetProcAddress(srvcli, "LocalShareEnum");
    fn_LocalShareEnumEx pLocalShareEnumEx =
        (fn_LocalShareEnumEx)(void *)GetProcAddress(srvcli, "LocalShareEnumEx");
    fn_LocalShareGetInfo pLocalShareGetInfo =
        (fn_LocalShareGetInfo)(void *)GetProcAddress(srvcli, "LocalShareGetInfo");
    fn_LocalShareGetInfoEx pLocalShareGetInfoEx =
        (fn_LocalShareGetInfoEx)(void *)GetProcAddress(srvcli, "LocalShareGetInfoEx");
    fn_LocalShareSetInfo pLocalShareSetInfo =
        (fn_LocalShareSetInfo)(void *)GetProcAddress(srvcli, "LocalShareSetInfo");

    void *exports[8] = {
        (void *)pLocalAliasGet,
        (void *)pLocalShareAdd,
        (void *)pLocalShareDelEx,
        (void *)pLocalShareEnum,
        (void *)pLocalShareEnumEx,
        (void *)pLocalShareGetInfo,
        (void *)pLocalShareGetInfoEx,
        (void *)pLocalShareSetInfo,
    };
    for (int i = 0; i < 8; ++i) {
        CHECK(exports[i] != NULL);
        for (int j = i + 1; j < 8; ++j) {
            CHECK(exports[i] != exports[j]);
        }
    }

    const DWORD sentinel_le = 0x13572468UL;
    SetLastError(sentinel_le);

    /* 1. LocalAliasGet against live NetServerAliasAdd / NetServerAliasDel state. */
    {
        WCHAR alias_name[] = L"guest-srv65.local";
        WCHAR target_name[] = L"guest-target65";
        SERVER_ALIAS_INFO_0_G in_alias;
        in_alias.srvai0_alias = alias_name;
        in_alias.srvai0_target = target_name;
        in_alias.srvai0_default = 1;
        in_alias.srvai0_reserved = 0;

        CHECK(pNetServerAliasAdd(NULL, 0, (const BYTE *)&in_alias) == SRV65_NERR_SUCCESS);

        BYTE *out = (BYTE *)(uintptr_t)0xDEAD;
        CHECK(pLocalAliasGet(NULL, &out) == ERROR_INVALID_PARAMETER);
        CHECK(out == NULL);
        CHECK(pLocalAliasGet(L"GUEST-SRV65.LOCAL", NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pLocalAliasGet(L"missing-srv65.local", &out) == ERROR_NOT_FOUND);
        CHECK(out == NULL);

        CHECK(pLocalAliasGet(L"GUEST-SRV65.LOCAL", &out) == SRV65_NERR_SUCCESS);
        CHECK(out != NULL);
        SERVER_ALIAS_INFO_0_G got;
        memcpy(&got, out, sizeof(got));
        CHECK(got.srvai0_alias && wcscmp(got.srvai0_alias, L"guest-srv65.local") == 0);
        CHECK(got.srvai0_target && wcscmp(got.srvai0_target, L"guest-target65") == 0);
        CHECK(got.srvai0_default == 1 && got.srvai0_reserved == 0);
        CHECK(LocalFree(out) == NULL);

        /* Verify NetApiBufferFree compatibility on LocalAlloc(LPTR) output. */
        out = NULL;
        CHECK(pLocalAliasGet(alias_name, &out) == SRV65_NERR_SUCCESS && out != NULL);
        CHECK(pNetApiBufferFree(out) == SRV65_NERR_SUCCESS);

        CHECK(pNetServerAliasDel(NULL, 0, (const BYTE *)&in_alias) == SRV65_NERR_SUCCESS);
        CHECK(pLocalAliasGet(alias_name, &out) == ERROR_NOT_FOUND && out == NULL);
        CHECK(GetLastError() == sentinel_le);
    }

    /* 2. LocalShareAdd / GetInfo / SetInfo / Enum / DelEx (120-byte struct, unaligned + SD). */
    {
        WCHAR sname[] = L"srv65_guest_share";
        WCHAR sremark1[] = L"remark-v1";
        WCHAR sremark2[] = L"remark-v2";
        WCHAR spath[] = L"C:\\srv65_guest";
        WCHAR star[] = L"*";

        LOCAL_SHARE_INFO_G share_in;
        memset(&share_in, 0, sizeof(share_in));
        share_in.shi503_netname = sname;
        share_in.shi503_type = 0; /* STYPE_DISKTREE */
        share_in.shi503_remark = sremark1;
        share_in.shi503_max_uses = 7;
        share_in.shi503_path = spath;
        share_in.shi503_servername = star;
        share_in.shi503_reserved = 0xDEADBEEFUL;

        BYTE odd_storage[sizeof(LOCAL_SHARE_INFO_G) + 2];
        memset(odd_storage, 0xA5, sizeof(odd_storage));
        BYTE *odd_share = odd_storage + 1;
        memcpy(odd_share, &share_in, sizeof(share_in));

        BYTE *created_raw = NULL;
        DWORD parm_err = 99;
        CHECK(pLocalShareAdd(odd_share, 0, 0, &created_raw, &parm_err) == SRV65_NERR_SUCCESS);
        CHECK(parm_err == 0);
        CHECK(odd_storage[0] == 0xA5 && odd_storage[sizeof(LOCAL_SHARE_INFO_G) + 1] == 0xA5);

        /* Client stub clears shi503_reserved (+0x40) when SD is NULL. */
        LOCAL_SHARE_INFO_G after_add;
        memcpy(&after_add, odd_share, sizeof(after_add));
        CHECK(after_add.shi503_reserved == 0);

        CHECK(created_raw != NULL);
        LOCAL_SHARE_INFO_G created;
        memcpy(&created, created_raw, sizeof(created));
        CHECK(created.shi503_netname && wcscmp(created.shi503_netname, sname) == 0);
        CHECK(created.shi503_remark && wcscmp(created.shi503_remark, sremark1) == 0);
        CHECK(created.shi503_path && wcscmp(created.shi503_path, spath) == 0);
        CHECK(created.shi503_servername && wcscmp(created.shi503_servername, L"*") == 0);
        CHECK(created.shi503_max_uses == 7 && created.shi503_current_uses == 0);
        CHECK(created.shi503_reserved == 0 && created.shi503_security_descriptor == NULL);
        CHECK(created.share_flags == 0 && created.ca_timeout == 0 && created.ext_flags == 0);
        CHECK(LocalFree(created_raw) == NULL);

        /* LocalShareGetInfo / LocalShareGetInfoEx */
        BYTE *got_raw = NULL;
        CHECK(pLocalShareGetInfo(L"named-scope", sname, 0, &got_raw) == SRV65_NERR_NET_NAME_NOT_FOUND);
        CHECK(got_raw == NULL);
        CHECK(pLocalShareGetInfoEx(1, star, sname, 0, &got_raw) == ERROR_NOT_SUPPORTED);
        CHECK(pLocalShareGetInfo(star, sname, 1, &got_raw) == ERROR_NOT_SUPPORTED);
        CHECK(pLocalShareGetInfo(star, sname, 0, &got_raw) == SRV65_NERR_SUCCESS && got_raw != NULL);
        CHECK(pNetApiBufferFree(got_raw) == SRV65_NERR_SUCCESS);
        CHECK(pLocalShareGetInfoEx(0, NULL, sname, 0, &got_raw) == SRV65_NERR_SUCCESS && got_raw != NULL);
        CHECK(LocalFree(got_raw) == NULL);

        /* LocalShareSetInfo: invalid SD -> parm_err=501 + ERROR_INVALID_PARAMETER. */
        BYTE bad_sd[40];
        memset(bad_sd, 0xFF, sizeof(bad_sd));
        share_in.shi503_remark = sremark2;
        share_in.shi503_max_uses = 12;
        share_in.shi503_security_descriptor = bad_sd;
        memcpy(odd_share, &share_in, sizeof(share_in));
        parm_err = 0;
        CHECK(pLocalShareSetInfo(odd_share, &parm_err) == ERROR_INVALID_PARAMETER);
        CHECK(parm_err == SRV65_SHARE_SEC_DESC_PARMNUM);

        /* Valid SD -> ERROR_NOT_SUPPORTED with +0x48 restored and +0x40 set to SD length. */
        BYTE valid_sd[64];
        memset(valid_sd, 0, sizeof(valid_sd));
        CHECK(pRtlCreateSD(valid_sd, 1) == 0);
        share_in.shi503_security_descriptor = valid_sd;
        memcpy(odd_share, &share_in, sizeof(share_in));
        CHECK(pLocalShareSetInfo(odd_share, &parm_err) == ERROR_NOT_SUPPORTED);
        LOCAL_SHARE_INFO_G after_sd;
        memcpy(&after_sd, odd_share, sizeof(after_sd));
        CHECK(after_sd.shi503_security_descriptor == valid_sd);
        CHECK(after_sd.shi503_reserved >= 20);

        /* Unsupported extended property flags -> ERROR_NOT_SUPPORTED. */
        share_in.shi503_security_descriptor = NULL;
        share_in.share_flags = 1;
        memcpy(odd_share, &share_in, sizeof(share_in));
        CHECK(pLocalShareSetInfo(odd_share, &parm_err) == ERROR_NOT_SUPPORTED);
        share_in.share_flags = 0;

        /* Valid LocalShareSetInfo update. */
        memcpy(odd_share, &share_in, sizeof(share_in));
        CHECK(pLocalShareSetInfo(odd_share, &parm_err) == SRV65_NERR_SUCCESS);

        /* LocalShareEnum / LocalShareEnumEx */
        BYTE *list_raw = NULL;
        DWORD entries_read = 0, total_entries = 0, resume = 0;
        CHECK(pLocalShareEnum(&list_raw, &entries_read, &total_entries, &resume) == SRV65_NERR_SUCCESS);
        CHECK(list_raw != NULL && entries_read >= 1 && entries_read == total_entries && resume == 0);
        int found = 0;
        for (DWORD i = 0; i < entries_read; ++i) {
            LOCAL_SHARE_INFO_G item;
            memcpy(&item, list_raw + (size_t)i * sizeof(item), sizeof(item));
            if (item.shi503_netname && wcscmp(item.shi503_netname, sname) == 0) {
                CHECK(item.shi503_remark && wcscmp(item.shi503_remark, sremark2) == 0);
                CHECK(item.shi503_max_uses == 12);
                found = 1;
            }
        }
        CHECK(found);
        CHECK(LocalFree(list_raw) == NULL);

        /* Past-end resume on LocalShareEnumEx yields empty success and resets resume to 0. */
        resume = total_entries;
        CHECK(pLocalShareEnumEx(0, &list_raw, &entries_read, &total_entries, &resume) == SRV65_NERR_SUCCESS);
        CHECK(list_raw == NULL && entries_read == 0 && total_entries == 0 && resume == 0);
        CHECK(pLocalShareEnumEx(1, &list_raw, &entries_read, &total_entries, &resume) == ERROR_NOT_SUPPORTED);

        /* LocalShareDelEx */
        CHECK(pLocalShareDelEx(L"named-scope", sname) == SRV65_NERR_NET_NAME_NOT_FOUND);
        CHECK(pLocalShareDelEx(NULL, L"IPC$") == ERROR_ACCESS_DENIED);
        CHECK(pLocalShareDelEx(star, sname) == SRV65_NERR_SUCCESS);
        CHECK(pLocalShareDelEx(NULL, sname) == SRV65_NERR_NET_NAME_NOT_FOUND);
        CHECK(GetLastError() == sentinel_le);
    }

    /* 5. Negative: unreadable/unwritable guest pointers return ERROR_NOACCESS safely. */
    {
        LPCWSTR bad_str = (LPCWSTR)(uintptr_t)0x1000u;
        BYTE **bad_out = (BYTE **)(uintptr_t)0x1000u;
        BYTE *out = NULL;
        DWORD cnt = 0, tot = 0;

        CHECK(pLocalAliasGet(bad_str, &out) == ERROR_NOACCESS);
        CHECK(pLocalAliasGet(L"x", bad_out) == ERROR_NOACCESS);
        CHECK(pLocalShareAdd((BYTE *)(uintptr_t)0x1000u, 0, 0, NULL, NULL) == ERROR_NOACCESS);
        CHECK(pLocalShareSetInfo((BYTE *)(uintptr_t)0x1000u, NULL) == ERROR_NOACCESS);
        CHECK(pLocalShareDelEx(NULL, bad_str) == ERROR_NOACCESS);
        CHECK(pLocalShareEnum(bad_out, &cnt, &tot, NULL) == ERROR_NOACCESS);
        CHECK(GetLastError() == sentinel_le);
    }

    CHECK(FreeLibrary(srvcli));
    CHECK(FreeLibrary(netapi));
    puts("PASS zero_srv65");
    return 0;
}
