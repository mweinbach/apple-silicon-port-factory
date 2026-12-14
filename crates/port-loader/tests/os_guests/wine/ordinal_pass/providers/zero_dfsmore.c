#undef _WIN32_WINNT
#include "check.h"
#include <lmcons.h>
#include <lmerr.h>
#include <lmdfs.h>
#include <stddef.h>

typedef struct _NET_DFS_ENTRY_ID_Z {
    GUID Uid;
    LPWSTR Prefix;
} NET_DFS_ENTRY_ID_Z, *LPNET_DFS_ENTRY_ID_Z;

typedef struct _NET_DFS_ENTRY_ID_CONTAINER_Z {
    DWORD Count;
    LPNET_DFS_ENTRY_ID_Z Buffer;
} NET_DFS_ENTRY_ID_CONTAINER_Z, *LPNET_DFS_ENTRY_ID_CONTAINER_Z;

typedef struct _DFSM_ENTRY_ID_Z {
    GUID idSubordinate;
    LPWSTR wszSubordinate;
} DFSM_ENTRY_ID_Z, *LPDFSM_ENTRY_ID_Z;

typedef struct _DFSM_RELATION_INFO_Z {
    ULONG cSubordinates;
    DFSM_ENTRY_ID_Z eid[1];
} DFSM_RELATION_INFO_Z, *LPDFSM_RELATION_INFO_Z;

_Static_assert(sizeof(NET_DFS_ENTRY_ID_Z) == 24, "NET_DFS_ENTRY_ID size");
_Static_assert(offsetof(NET_DFS_ENTRY_ID_Z, Uid) == 0, "NET_DFS_ENTRY_ID Uid offset");
_Static_assert(offsetof(NET_DFS_ENTRY_ID_Z, Prefix) == 16, "NET_DFS_ENTRY_ID Prefix offset");
_Static_assert(sizeof(NET_DFS_ENTRY_ID_CONTAINER_Z) == 16, "NET_DFS_ENTRY_ID_CONTAINER size");
_Static_assert(offsetof(NET_DFS_ENTRY_ID_CONTAINER_Z, Count) == 0, "container Count offset");
_Static_assert(offsetof(NET_DFS_ENTRY_ID_CONTAINER_Z, Buffer) == 8, "container Buffer offset");
_Static_assert(sizeof(DFSM_ENTRY_ID_Z) == 24, "DFSM_ENTRY_ID size");
_Static_assert(offsetof(DFSM_ENTRY_ID_Z, idSubordinate) == 0, "DFSM_ENTRY_ID id offset");
_Static_assert(offsetof(DFSM_ENTRY_ID_Z, wszSubordinate) == 16, "DFSM_ENTRY_ID wsz offset");
_Static_assert(sizeof(DFSM_RELATION_INFO_Z) == 32, "DFSM_RELATION_INFO size");
_Static_assert(offsetof(DFSM_RELATION_INFO_Z, cSubordinates) == 0, "DFSM_RELATION_INFO count offset");
_Static_assert(offsetof(DFSM_RELATION_INFO_Z, eid) == 8, "DFSM_RELATION_INFO eid offset");

typedef DWORD (WINAPI *net_free_fn)(LPVOID);
typedef DWORD (WINAPI *dfs_get_ver_fn)(LPCWSTR, LPDWORD);
typedef DWORD (WINAPI *dfs_create_part_fn)(LPCWSTR, LPCWSTR, const GUID *, LPCWSTR, LPCWSTR, const NET_DFS_ENTRY_ID_CONTAINER_Z *, BOOL);
typedef DWORD (WINAPI *dfs_delete_part_fn)(LPCWSTR, const GUID *, LPCWSTR);
typedef DWORD (WINAPI *dfs_set_state_fn)(LPCWSTR, const GUID *, LPCWSTR, DWORD);
typedef DWORD (WINAPI *dfs_create_xp_fn)(LPCWSTR, const GUID *, LPCWSTR, DWORD, DWORD, LPWSTR);
typedef DWORD (WINAPI *dfs_delete_xp_fn)(LPCWSTR, const GUID *, LPCWSTR, DWORD);
typedef DWORD (WINAPI *dfs_modify_prefix_fn)(LPCWSTR, const GUID *, LPCWSTR);
typedef DWORD (WINAPI *dfs_fix_vol_fn)(LPCWSTR, LPCWSTR, DWORD, DWORD, LPCWSTR, const GUID *, LPCWSTR, const NET_DFS_ENTRY_ID_CONTAINER_Z *, DWORD);
typedef DWORD (WINAPI *dfs_mgr_get_cfg_fn)(LPCWSTR, LPCWSTR, GUID, LPDFSM_RELATION_INFO_Z *);
typedef DWORD (WINAPI *dfs_add_fn)(LPWSTR, LPWSTR, LPWSTR, LPWSTR, DWORD);
typedef DWORD (WINAPI *dfs_get_info_fn)(LPWSTR, LPWSTR, LPWSTR, DWORD, LPBYTE *);
typedef DWORD (WINAPI *dfs_enum_fn)(LPWSTR, DWORD, DWORD, LPBYTE *, LPDWORD, LPDWORD);
typedef DWORD (WINAPI *dfs_remove_fn)(LPWSTR, LPWSTR, LPWSTR);

#define BIND(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

static GUID make_guid(DWORD tail) {
    GUID g;
    g.Data1 = 0xDF520000u + tail;
    g.Data2 = 0x2026u;
    g.Data3 = 0x4DF5u;
    g.Data4[0] = 0x80;
    g.Data4[1] = 0x11;
    g.Data4[2] = 0x22;
    g.Data4[3] = 0x33;
    g.Data4[4] = 0x44;
    g.Data4[5] = 0x55;
    g.Data4[6] = 0x66;
    g.Data4[7] = (BYTE)tail;
    return g;
}

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

static void build_path(WCHAR *dst, const WCHAR *prefix, const WCHAR *host, const WCHAR *suffix) {
    wcscpy(dst, prefix);
    wcscat(dst, host);
    wcscat(dst, suffix);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE srv = LoadLibraryW(L"srvcli.dll");
    CHECK(k32 && net && srv);
    CHECK(is_port_builtin(k32) && is_port_builtin(net) && is_port_builtin(srv));

    BIND(net, net_free_fn, pNetApiBufferFree, NetApiBufferFree);
    BIND(net, dfs_get_ver_fn, pNetGetVer, I_NetDfsGetVersion);
    BIND(srv, dfs_get_ver_fn, pSrvGetVer, I_NetDfsGetVersion);
    BIND(net, dfs_create_part_fn, pCreatePart, I_NetDfsCreateLocalPartition);
    BIND(net, dfs_delete_part_fn, pDeletePart, I_NetDfsDeleteLocalPartition);
    BIND(net, dfs_set_state_fn, pSetState, I_NetDfsSetLocalVolumeState);
    BIND(net, dfs_create_xp_fn, pCreateXp, I_NetDfsCreateExitPoint);
    BIND(net, dfs_delete_xp_fn, pDeleteXp, I_NetDfsDeleteExitPoint);
    BIND(net, dfs_modify_prefix_fn, pModifyPrefix, I_NetDfsModifyPrefix);
    BIND(net, dfs_fix_vol_fn, pFixVol, I_NetDfsFixLocalVolume);
    BIND(net, dfs_mgr_get_cfg_fn, pMgrGetCfg, NetDfsManagerGetConfigInfo);
    BIND(net, dfs_add_fn, pDfsAdd, NetDfsAdd);
    BIND(net, dfs_get_info_fn, pDfsGetInfo, NetDfsGetInfo);
    BIND(net, dfs_enum_fn, pDfsEnum, NetDfsEnum);
    BIND(net, dfs_remove_fn, pDfsRemove, NetDfsRemove);

    WCHAR host[MAX_COMPUTERNAME_LENGTH + 1];
    DWORD host_len = MAX_COMPUTERNAME_LENGTH + 1;
    CHECK(GetComputerNameW(host, &host_len) && host_len > 0);

    WCHAR local_srv[128];
    WCHAR root_pkt[160], root_unc[160], root_b_unc[160];
    WCHAR sub1_unc[200], sub2_unc[200], sub2_ren[200], sub3_unc[200], sub1_rebased[200];
    build_path(local_srv, L"\\\\", host, L"");
    build_path(root_pkt, L"\\", host, L"\\ZeroDfsRoot");
    build_path(root_unc, L"\\\\", host, L"\\ZeroDfsRoot");
    build_path(root_b_unc, L"\\\\", host, L"\\ZeroDfsRootB");
    build_path(sub1_unc, L"\\\\", host, L"\\ZeroDfsRoot\\Docs");
    build_path(sub2_unc, L"\\\\", host, L"\\ZeroDfsRoot\\Media");
    build_path(sub2_ren, L"\\\\", host, L"\\ZeroDfsRoot\\Archive");
    build_path(sub3_unc, L"\\\\", host, L"\\ZeroDfsRoot\\Extra");
    build_path(sub1_rebased, L"\\\\", host, L"\\ZeroDfsRootB\\Docs");

    SetLastError(0x5152u);

    // 1. I_NetDfsGetVersion via netapi32.dll and srvcli.dll (odd-aligned out ptr + guard bytes).
    BYTE ver_raw[6];
    memset(ver_raw, 0xA5, sizeof(ver_raw));
    LPDWORD ver_odd = (LPDWORD)(void *)(ver_raw + 1);
    DWORD ver = 0;

    CHECK(pNetGetVer(NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNetGetVer(L"\\\\remote.invalid", ver_odd) == NERR_InvalidComputer);
    memcpy(&ver, ver_raw + 1, sizeof(DWORD));
    CHECK(ver == 0);
    CHECK(pNetGetVer(L"\\badhost", ver_odd) == ERROR_INVALID_NAME);
    CHECK(pNetGetVer(local_srv, ver_odd) == NERR_Success);
    memcpy(&ver, ver_raw + 1, sizeof(DWORD));
    CHECK(ver == 4);
    CHECK(ver_raw[0] == 0xA5 && ver_raw[5] == 0xA5);

    ver = 0;
    CHECK(pSrvGetVer(NULL, &ver) == NERR_Success && ver == 4);
    CHECK(pSrvGetVer(L"\\\\remote.invalid", &ver) == NERR_InvalidComputer && ver == 0);
    CHECK(GetLastError() == 0x5152u);

    // 2. I_NetDfsCreateLocalPartition positive, negative, duplicate/Force, and shared DFS visibility.
    GUID zero_uid;
    memset(&zero_uid, 0, sizeof(zero_uid));
    GUID root_uid = make_guid(1);
    GUID sub1_uid = make_guid(2);
    GUID sub2_uid = make_guid(3);
    GUID fix_uid = make_guid(4);

    NET_DFS_ENTRY_ID_Z init_entry;
    init_entry.Uid = sub1_uid;
    init_entry.Prefix = sub1_unc;
    NET_DFS_ENTRY_ID_CONTAINER_Z init_rel;
    init_rel.Count = 1;
    init_rel.Buffer = &init_entry;

    CHECK(pCreatePart(NULL, L"Bad\\Share", &root_uid, root_unc, L"ZeroDfsRoot", NULL, FALSE) == ERROR_INVALID_PARAMETER);
    CHECK(pCreatePart(NULL, L"RootShare", &zero_uid, root_unc, L"ZeroDfsRoot", NULL, FALSE) == ERROR_INVALID_PARAMETER);
    CHECK(pCreatePart(NULL, L"RootShare", &root_uid, L"\\\\remote.invalid\\ZeroDfsRoot", L"ZeroDfsRoot", NULL, FALSE) == NERR_InvalidComputer);
    CHECK(pCreatePart(NULL, L"RootShare", &root_uid, root_pkt, L"ZeroDfsRoot", &init_rel, FALSE) == NERR_Success);
    CHECK(pCreatePart(NULL, L"RootShare", &root_uid, root_unc, L"ZeroDfsRoot", &init_rel, FALSE) == NERR_DfsVolumeAlreadyExists);
    CHECK(pCreatePart(NULL, L"RootShare", &root_uid, root_unc, L"ZeroDfsRoot", &init_rel, TRUE) == NERR_Success);

    LPBYTE info_buf = NULL;
    CHECK(pDfsGetInfo(sub1_unc, NULL, NULL, 4, &info_buf) == NERR_Success && info_buf != NULL);
    DFS_INFO_4 *i4 = (DFS_INFO_4 *)(void *)info_buf;
    CHECK(guid_eq(&i4->Guid, &sub1_uid));
    CHECK(i4->NumberOfStorages == 1);
    CHECK(pNetApiBufferFree(info_buf) == NERR_Success);

    DWORD entries = 0, resume = 0;
    info_buf = NULL;
    CHECK(pDfsEnum(NULL, 300, MAX_PREFERRED_LENGTH, &info_buf, &entries, &resume) == NERR_Success);
    CHECK(entries >= 1 && info_buf != NULL);
    int saw_root = 0;
    for (DWORD i = 0; i < entries; ++i) {
        DFS_INFO_300 *r300 = ((DFS_INFO_300 *)(void *)info_buf) + i;
        if (r300->DfsName && _wcsicmp(r300->DfsName, L"ZeroDfsRoot") == 0) {
            saw_root = 1;
        }
    }
    CHECK(saw_root);
    CHECK(pNetApiBufferFree(info_buf) == NERR_Success);

    // 3. I_NetDfsCreateExitPoint negative (short buffer, bad type) + positive (odd-aligned out buf).
    WCHAR tiny[3] = {0};
    CHECK(pCreateXp(NULL, &sub2_uid, sub2_unc, 0x80000000u, 32, tiny) == ERROR_INVALID_PARAMETER);
    CHECK(pCreateXp(NULL, &sub2_uid, sub2_unc, 0x0808u, 0, tiny) == ERROR_INVALID_PARAMETER);
    CHECK(pCreateXp(NULL, &sub2_uid, sub2_unc, 0x0808u, 3, tiny) == ERROR_INSUFFICIENT_BUFFER);

    BYTE short_raw[66];
    memset(short_raw, 0x5A, sizeof(short_raw));
    LPWSTR short_odd = (LPWSTR)(void *)(short_raw + 1);
    CHECK(pCreateXp(NULL, &sub2_uid, sub2_unc, 0x0828u, 32, short_odd) == NERR_Success);
    WCHAR short_copy[32];
    memcpy(short_copy, short_raw + 1, sizeof(short_copy));
    CHECK(wcscmp(short_copy, L"Media") == 0);
    CHECK(short_raw[0] == 0x5A && short_raw[65] == 0x5A);

    // 4. I_NetDfsSetLocalVolumeState negative + positive observable via NetDfsGetInfo level 6.
    CHECK(pSetState(NULL, &sub2_uid, sub2_unc, 99u) == ERROR_INVALID_PARAMETER);
    CHECK(pSetState(NULL, &fix_uid, sub2_unc, DFS_VOLUME_STATE_OFFLINE) == NERR_DfsNoSuchVolume);
    CHECK(pSetState(NULL, &sub2_uid, sub2_unc, DFS_VOLUME_STATE_OFFLINE) == NERR_Success);

    info_buf = NULL;
    CHECK(pDfsGetInfo(sub2_unc, NULL, NULL, 6, &info_buf) == NERR_Success && info_buf != NULL);
    DFS_INFO_6 *i6 = (DFS_INFO_6 *)(void *)info_buf;
    CHECK(i6->State == (DFS_VOLUME_STATE_OFFLINE | DFS_VOLUME_FLAVOR_STANDALONE));
    CHECK(i6->PropertyFlags == DFS_PROPERTY_FLAG_INSITE_REFERRALS);
    CHECK(pNetApiBufferFree(info_buf) == NERR_Success);

    // 5. NetDfsAdd shares catalog with NetDfsManagerGetConfigInfo (GUID by value, odd out ptr).
    CHECK(pDfsAdd(sub3_unc, L"filesrv1", L"extra", NULL, DFS_ADD_VOLUME) == NERR_Success);

    BYTE rel_raw[10];
    memset(rel_raw, 0x6C, sizeof(rel_raw));
    LPDFSM_RELATION_INFO_Z *rel_odd = (LPDFSM_RELATION_INFO_Z *)(void *)(rel_raw + 1);
    LPDFSM_RELATION_INFO_Z rel_out = NULL;

    CHECK(pMgrGetCfg(NULL, root_unc, root_uid, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMgrGetCfg(L"\\\\remote.invalid", root_unc, root_uid, rel_odd) == NERR_InvalidComputer);
    CHECK(pMgrGetCfg(NULL, root_unc, fix_uid, rel_odd) == NERR_DfsNoSuchVolume);
    CHECK(pMgrGetCfg(local_srv, root_unc, root_uid, rel_odd) == NERR_Success);
    memcpy(&rel_out, rel_raw + 1, sizeof(rel_out));
    CHECK(rel_out != NULL && rel_out->cSubordinates == 3);
    CHECK(guid_eq(&rel_out->eid[0].idSubordinate, &sub1_uid));
    CHECK(_wcsicmp(rel_out->eid[0].wszSubordinate, sub1_unc) == 0);
    CHECK(guid_eq(&rel_out->eid[1].idSubordinate, &sub2_uid));
    CHECK(_wcsicmp(rel_out->eid[1].wszSubordinate, sub2_unc) == 0);
    CHECK(_wcsicmp(rel_out->eid[2].wszSubordinate, sub3_unc) == 0);
    CHECK(rel_raw[0] == 0x6C && rel_raw[9] == 0x6C);
    CHECK(pNetApiBufferFree(rel_out) == NERR_Success);

    // 6. I_NetDfsModifyPrefix renames exit point, then I_NetDfsDeleteExitPoint removes it.
    CHECK(pModifyPrefix(NULL, &fix_uid, sub2_ren) == NERR_DfsNoSuchVolume);
    CHECK(pModifyPrefix(NULL, &sub2_uid, sub2_ren) == NERR_Success);
    CHECK(pDfsGetInfo(sub2_unc, NULL, NULL, 4, &info_buf) == ERROR_NOT_FOUND);
    CHECK(pDfsGetInfo(sub2_ren, NULL, NULL, 4, &info_buf) == NERR_Success && info_buf != NULL);
    CHECK(pNetApiBufferFree(info_buf) == NERR_Success);

    CHECK(pDeleteXp(NULL, &sub2_uid, sub2_ren, 0x80000000u) == ERROR_INVALID_PARAMETER);
    CHECK(pDeleteXp(NULL, &sub2_uid, sub2_ren, 0x0808u) == NERR_Success);
    CHECK(pDeleteXp(NULL, &sub2_uid, sub2_ren, 0x0808u) == NERR_DfsNoSuchVolume);
    CHECK(pDfsGetInfo(sub2_ren, NULL, NULL, 4, &info_buf) == ERROR_NOT_FOUND);

    // 7. I_NetDfsFixLocalVolume disposition checks and subordinate preservation.
    CHECK(pFixVol(NULL, L"\\??\\C:\\ZeroDfsRoot", 0x0480u, 0u, L"FixedShare", &root_uid, root_unc, NULL, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pFixVol(NULL, L"\\??\\C:\\ZeroDfsRoot", 0x0480u, 1u, L"FixedShare", &root_uid, root_unc, NULL, 99u) == ERROR_INVALID_PARAMETER);
    CHECK(pFixVol(NULL, L"\\??\\C:\\ZeroDfsRoot", 0x0480u, 1u, L"FixedShare", &root_uid, root_unc, NULL, 2u /* FILE_CREATE */) == NERR_DfsVolumeAlreadyExists);
    CHECK(pFixVol(NULL, L"\\??\\C:\\ZeroDfsRoot", 0x0480u, 1u, L"FixedShare", &fix_uid, root_b_unc, NULL, 1u /* FILE_OPEN */) == NERR_DfsNoSuchVolume);
    CHECK(pFixVol(NULL, L"\\??\\C:\\ZeroDfsRoot", 0x2480u, 1u, L"FixedShare", &root_uid, root_unc, NULL, 1u /* FILE_OPEN */) == NERR_Success);

    info_buf = NULL;
    CHECK(pDfsGetInfo(sub1_unc, NULL, NULL, 4, &info_buf) == NERR_Success && info_buf != NULL);
    i4 = (DFS_INFO_4 *)(void *)info_buf;
    CHECK(i4->State == (DFS_VOLUME_STATE_OFFLINE | DFS_VOLUME_FLAVOR_STANDALONE));
    CHECK(pNetApiBufferFree(info_buf) == NERR_Success);

    // 8. Rebase partition root -> ZeroDfsRootB via I_NetDfsModifyPrefix and verify subordinate rebase.
    CHECK(pModifyPrefix(NULL, &root_uid, root_b_unc) == NERR_Success);
    CHECK(pDfsGetInfo(sub1_unc, NULL, NULL, 4, &info_buf) == ERROR_NOT_FOUND);
    CHECK(pDfsGetInfo(sub1_rebased, NULL, NULL, 4, &info_buf) == NERR_Success && info_buf != NULL);
    CHECK(pNetApiBufferFree(info_buf) == NERR_Success);

    rel_out = NULL;
    CHECK(pMgrGetCfg(NULL, root_b_unc, root_uid, &rel_out) == NERR_Success && rel_out != NULL);
    CHECK(rel_out->cSubordinates == 1);
    CHECK(guid_eq(&rel_out->eid[0].idSubordinate, &sub1_uid));
    CHECK(_wcsicmp(rel_out->eid[0].wszSubordinate, sub1_rebased) == 0);
    CHECK(pNetApiBufferFree(rel_out) == NERR_Success);

    // 9. Create fresh partition via FILE_SUPERSEDE, then delete both partitions + Extra link.
    CHECK(pFixVol(NULL, L"\\??\\C:\\ZeroDfsRoot", 0x0480u, 1u, L"FreshShare", &fix_uid, root_unc, NULL, 0u /* FILE_SUPERSEDE */) == NERR_Success);
    CHECK(pDfsRemove(sub3_unc, NULL, NULL) == NERR_Success);
    CHECK(pDeletePart(NULL, &fix_uid, root_unc) == NERR_Success);
    CHECK(pDeletePart(NULL, &root_uid, root_b_unc) == NERR_Success);
    CHECK(pDeletePart(NULL, &root_uid, root_b_unc) == NERR_DfsNoSuchVolume);
    CHECK(pMgrGetCfg(NULL, root_b_unc, root_uid, &rel_out) == NERR_DfsNoSuchVolume && rel_out == NULL);
    CHECK(GetLastError() == 0x5152u);

    puts("PASS zero_dfsmore");
    return 0;
}
