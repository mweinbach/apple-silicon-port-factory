#undef _WIN32_WINNT
#include "check.h"
#include <lmcons.h>
#include <lmerr.h>
#include <lmserver.h>
#include <lmwksta.h>
#include <lmuseflg.h>
#include <lmdfs.h>
#include <stddef.h>

#ifndef SVTI2_SCOPED_NAME
#define SVTI2_SCOPED_NAME 0x00000004
#endif

_Static_assert(sizeof(SERVER_TRANSPORT_INFO_0) == 40, "SERVER_TRANSPORT_INFO_0 size");
_Static_assert(offsetof(SERVER_TRANSPORT_INFO_0, svti0_transportname) == 8, "svti0_transportname offset");
_Static_assert(offsetof(SERVER_TRANSPORT_INFO_0, svti0_transportaddress) == 16, "svti0_transportaddress offset");
_Static_assert(offsetof(SERVER_TRANSPORT_INFO_0, svti0_transportaddresslength) == 24, "svti0_transportaddresslength offset");
_Static_assert(offsetof(SERVER_TRANSPORT_INFO_0, svti0_networkaddress) == 32, "svti0_networkaddress offset");
_Static_assert(sizeof(SERVER_TRANSPORT_INFO_1) == 48, "SERVER_TRANSPORT_INFO_1 size");
_Static_assert(offsetof(SERVER_TRANSPORT_INFO_1, svti1_domain) == 40, "svti1_domain offset");
_Static_assert(sizeof(SERVER_TRANSPORT_INFO_2) == 56, "SERVER_TRANSPORT_INFO_2 size");
_Static_assert(offsetof(SERVER_TRANSPORT_INFO_2, svti2_flags) == 48, "svti2_flags offset");
_Static_assert(sizeof(SERVER_TRANSPORT_INFO_3) == 312, "SERVER_TRANSPORT_INFO_3 size");
_Static_assert(offsetof(SERVER_TRANSPORT_INFO_3, svti3_passwordlength) == 52, "svti3_passwordlength offset");
_Static_assert(offsetof(SERVER_TRANSPORT_INFO_3, svti3_password) == 56, "svti3_password offset");

_Static_assert(sizeof(WKSTA_TRANSPORT_INFO_0) == 32, "WKSTA_TRANSPORT_INFO_0 size");
_Static_assert(offsetof(WKSTA_TRANSPORT_INFO_0, wkti0_number_of_vcs) == 4, "wkti0_number_of_vcs offset");
_Static_assert(offsetof(WKSTA_TRANSPORT_INFO_0, wkti0_transport_name) == 8, "wkti0_transport_name offset");
_Static_assert(offsetof(WKSTA_TRANSPORT_INFO_0, wkti0_transport_address) == 16, "wkti0_transport_address offset");
_Static_assert(offsetof(WKSTA_TRANSPORT_INFO_0, wkti0_wan_ish) == 24, "wkti0_wan_ish offset");

_Static_assert(sizeof(DFS_TARGET_PRIORITY) == 8, "DFS_TARGET_PRIORITY size");
_Static_assert(sizeof(DFS_STORAGE_INFO) == 24, "DFS_STORAGE_INFO size");
_Static_assert(sizeof(DFS_STORAGE_INFO_1) == 32, "DFS_STORAGE_INFO_1 size");
_Static_assert(sizeof(DFS_INFO_1) == 8, "DFS_INFO_1 size");
_Static_assert(sizeof(DFS_INFO_2) == 24, "DFS_INFO_2 size");
_Static_assert(sizeof(DFS_INFO_3) == 32, "DFS_INFO_3 size");
_Static_assert(sizeof(DFS_INFO_4) == 56, "DFS_INFO_4 size");
_Static_assert(offsetof(DFS_INFO_4, Guid) == 24, "DFS_INFO_4 Guid offset");
_Static_assert(offsetof(DFS_INFO_4, Storage) == 48, "DFS_INFO_4 Storage offset");
_Static_assert(sizeof(DFS_INFO_5) == 56, "DFS_INFO_5 size");
_Static_assert(sizeof(DFS_INFO_6) == 64, "DFS_INFO_6 size");
_Static_assert(offsetof(DFS_INFO_6, Storage) == 56, "DFS_INFO_6 Storage offset");
_Static_assert(sizeof(DFS_INFO_7) == 16, "DFS_INFO_7 size");
_Static_assert(sizeof(DFS_INFO_100) == 8, "DFS_INFO_100 size");
_Static_assert(sizeof(DFS_INFO_103) == 8, "DFS_INFO_103 size");
_Static_assert(sizeof(DFS_INFO_105) == 24, "DFS_INFO_105 size");
_Static_assert(sizeof(DFS_INFO_106) == 12, "DFS_INFO_106 size");
_Static_assert(sizeof(DFS_INFO_300) == 16, "DFS_INFO_300 size");

typedef DWORD (WINAPI *net_free_fn)(LPVOID);
typedef DWORD (WINAPI *srv_xport_op_fn)(LPWSTR, DWORD, LPBYTE);
typedef DWORD (WINAPI *srv_xport_enum_fn)(LPWSTR, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD, LPDWORD);
typedef DWORD (WINAPI *srv_cname_add_fn)(LPWSTR, LPWSTR, LPWSTR);
typedef DWORD (WINAPI *srv_cname_del_fn)(LPWSTR, LPWSTR);
typedef DWORD (WINAPI *wksta_xport_add_fn)(LPWSTR, DWORD, LPBYTE, LPDWORD);
typedef DWORD (WINAPI *wksta_xport_del_fn)(LPWSTR, LPWSTR, DWORD);
typedef DWORD (WINAPI *wksta_xport_enum_fn)(LPWSTR, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD, LPDWORD);
typedef DWORD (WINAPI *dfs_add_fn)(LPWSTR, LPWSTR, LPWSTR, LPWSTR, DWORD);
typedef DWORD (WINAPI *dfs_remove_fn)(LPWSTR, LPWSTR, LPWSTR);
typedef DWORD (WINAPI *dfs_enum_fn)(LPWSTR, DWORD, DWORD, LPBYTE *, LPDWORD, LPDWORD);
typedef DWORD (WINAPI *dfs_get_info_fn)(LPWSTR, LPWSTR, LPWSTR, DWORD, LPBYTE *);
typedef DWORD (WINAPI *dfs_set_info_fn)(LPWSTR, LPWSTR, LPWSTR, DWORD, LPBYTE);
typedef DWORD (WINAPI *dfs_move_fn)(LPWSTR, LPWSTR, ULONG);
typedef DWORD (WINAPI *dfs_rename_fn)(LPWSTR, LPWSTR);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE srv = LoadLibraryW(L"srvcli.dll");
    HMODULE wks = LoadLibraryW(L"wkscli.dll");
    HMODULE svc = LoadLibraryW(L"srvsvc.dll");
    CHECK(net && srv && wks && svc);
    GET(svc, srv_cname_add_fn, pSvcAddName, NetServerComputerNameAdd);
    GET(svc, srv_cname_del_fn, pSvcDelName, NetServerComputerNameDel);
    GET(svc, srv_xport_enum_fn, pSvcEnum, NetServerTransportEnum);

    GET(net, net_free_fn, pNetApiBufferFree, NetApiBufferFree);

    GET(net, srv_xport_op_fn, pNetSrvAdd, NetServerTransportAdd);
    GET(net, srv_xport_op_fn, pNetSrvAddEx, NetServerTransportAddEx);
    GET(net, srv_xport_op_fn, pNetSrvDel, NetServerTransportDel);
    GET(net, srv_xport_enum_fn, pNetSrvEnum, NetServerTransportEnum);
    GET(net, srv_cname_add_fn, pNetCNameAdd, NetServerComputerNameAdd);
    GET(net, srv_cname_del_fn, pNetCNameDel, NetServerComputerNameDel);

    GET(srv, srv_xport_op_fn, pSrvAdd, NetServerTransportAdd);
    GET(srv, srv_xport_op_fn, pSrvAddEx, NetServerTransportAddEx);
    GET(srv, srv_xport_op_fn, pSrvDel, NetServerTransportDel);
    GET(srv, srv_xport_enum_fn, pSrvEnum, NetServerTransportEnum);
    GET(srv, srv_cname_add_fn, pSrvCNameAdd, NetServerComputerNameAdd);
    GET(srv, srv_cname_del_fn, pSrvCNameDel, NetServerComputerNameDel);

    GET(net, wksta_xport_add_fn, pNetWkstaAdd, NetWkstaTransportAdd);
    GET(net, wksta_xport_del_fn, pNetWkstaDel, NetWkstaTransportDel);
    GET(net, wksta_xport_enum_fn, pNetWkstaEnum, NetWkstaTransportEnum);

    GET(wks, wksta_xport_add_fn, pWksAdd, NetWkstaTransportAdd);
    GET(wks, wksta_xport_del_fn, pWksDel, NetWkstaTransportDel);
    GET(wks, wksta_xport_enum_fn, pWksEnum, NetWkstaTransportEnum);

    GET(net, dfs_add_fn, pNetDfsAdd, NetDfsAdd);
    GET(net, dfs_remove_fn, pNetDfsRemove, NetDfsRemove);
    GET(net, dfs_enum_fn, pNetDfsEnum, NetDfsEnum);
    GET(net, dfs_get_info_fn, pNetDfsGetInfo, NetDfsGetInfo);
    GET(net, dfs_set_info_fn, pNetDfsSetInfo, NetDfsSetInfo);
    GET(net, dfs_move_fn, pNetDfsMove, NetDfsMove);
    GET(net, dfs_rename_fn, pNetDfsRename, NetDfsRename);

    /* 1. Server Transports + Emulated Computer Names across netapi32 & srvcli */
    WCHAR remote_srv[] = L"\\\\remote.invalid";
    WCHAR st1_name[] = L"\\Device\\NetBT_Tcpip_{NEXT-SRV-1}";
    WCHAR st2_name[] = L"\\Device\\NetBT_Tcpip_{NEXT-SRV-2}";
    WCHAR st1_net[] = L"020000000101";
    WCHAR st2_net[] = L"020000000102";
    WCHAR st_dom[] = L"GUESTDOM";
    WCHAR emu_name[] = L"EMUHOST1";
    BYTE st1_addr[16];
    memcpy(st1_addr, "PRIMARY1        ", 16);

    CHECK(pNetCNameAdd(NULL, NULL, emu_name) == NERR_NetNameNotFound);

    SERVER_TRANSPORT_INFO_0 ti0;
    ti0.svti0_numberofvcs = 12;
    ti0.svti0_transportname = st1_name;
    ti0.svti0_transportaddress = st1_addr;
    ti0.svti0_transportaddresslength = sizeof(st1_addr);
    ti0.svti0_networkaddress = st1_net;

    BYTE odd_ti0[sizeof(SERVER_TRANSPORT_INFO_0) + 2];
    memset(odd_ti0, 0x5A, sizeof(odd_ti0));
    memcpy(odd_ti0 + 1, &ti0, sizeof(ti0));

    CHECK(pNetSrvAdd(remote_srv, 0, odd_ti0 + 1) == NERR_InvalidComputer);
    CHECK(pNetSrvAdd(NULL, 1, odd_ti0 + 1) == ERROR_INVALID_LEVEL);
    CHECK(pNetSrvAdd(NULL, 0, odd_ti0 + 1) == NERR_Success);
    CHECK(pSrvAdd(NULL, 0, odd_ti0 + 1) == NERR_DuplicateName);
    CHECK(odd_ti0[0] == 0x5A && odd_ti0[sizeof(odd_ti0) - 1] == 0x5A);

    SERVER_TRANSPORT_INFO_2 ti2;
    memset(&ti2, 0, sizeof(ti2));
    ti2.svti2_transportname = st2_name;
    ti2.svti2_networkaddress = st2_net;
    ti2.svti2_domain = st_dom;
    ti2.svti2_flags = SVTI2_SCOPED_NAME | SVTI2_REMAP_PIPE_NAMES;
    CHECK(pSrvAddEx(NULL, 2, (LPBYTE)&ti2) == NERR_Success);

    SERVER_TRANSPORT_INFO_3 ti3;
    memset(&ti3, 0, sizeof(ti3));
    ti3.svti3_transportname = st2_name;
    ti3.svti3_passwordlength = 6;
    CHECK(pNetSrvAddEx(NULL, 3, (LPBYTE)&ti3) == ERROR_NOT_SUPPORTED);

    CHECK(pSrvCNameAdd(remote_srv, st_dom, emu_name) == NERR_InvalidComputer);
    CHECK(pSrvCNameAdd(NULL, st_dom, emu_name) == NERR_Success);
    CHECK(pNetCNameAdd(NULL, st_dom, emu_name) == NERR_DuplicateName);

    LPBYTE buf = (LPBYTE)(uintptr_t)0xdead;
    DWORD entries = 0, total = 0;
    BYTE odd_resume[6];
    memset(odd_resume, 0xCC, sizeof(odd_resume));
    DWORD zero = 0;
    memcpy(odd_resume + 1, &zero, sizeof(zero));

    CHECK(pSrvEnum(NULL, 2, &buf, MAX_PREFERRED_LENGTH, &entries, &total, (LPDWORD)(odd_resume + 1)) == ERROR_INVALID_LEVEL && buf == NULL);
    CHECK(pSrvEnum(NULL, 1, &buf, 16, &entries, &total, (LPDWORD)(odd_resume + 1)) == NERR_BufTooSmall && buf == NULL && total == 4);
    CHECK(pNetSrvEnum(NULL, 1, &buf, MAX_PREFERRED_LENGTH, &entries, &total, (LPDWORD)(odd_resume + 1)) == NERR_Success && buf);
    CHECK(entries == 4 && total == 4);
    int emu_seen = 0;
    for (DWORD i = 0; i < entries; ++i) {
        SERVER_TRANSPORT_INFO_1 row;
        memcpy(&row, buf + i * sizeof(row), sizeof(row));
        CHECK(row.svti1_numberofvcs == 0);
        if (row.svti1_transportaddresslength == 16 &&
            memcmp(row.svti1_transportaddress, "EMUHOST1        ", 16) == 0) {
            CHECK(wcscmp(row.svti1_domain, L"GUESTDOM") == 0);
            emu_seen++;
        }
    }
    CHECK(emu_seen == 2);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pNetCNameDel(NULL, emu_name) == NERR_Success);
    CHECK(pSrvCNameDel(NULL, emu_name) == NERR_NetNameNotFound);
    CHECK(pSvcAddName(NULL, st_dom, emu_name) == NERR_Success);
    CHECK(pSvcEnum(NULL, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 4 && total == 4 && buf);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(pSvcDelName(NULL, emu_name) == NERR_Success);

    SERVER_TRANSPORT_INFO_1 del1;
    memset(&del1, 0, sizeof(del1));
    del1.svti1_transportname = st2_name;
    del1.svti1_domain = st_dom;
    CHECK(pSrvDel(NULL, 1, (LPBYTE)&del1) == NERR_Success);
    CHECK(pNetSrvDel(NULL, 0, odd_ti0 + 1) == NERR_Success);
    CHECK(pSrvDel(NULL, 0, odd_ti0 + 1) == NERR_NetNameNotFound);

    /* 2. Workstation Transports across netapi32 & wkscli */
    WCHAR wt1_name[] = L"\\Device\\NetBT_Tcpip_{NEXT-WKS-1}";
    WCHAR wt1_addr[] = L"020000000201";
    WCHAR wt2_name[] = L"\\Device\\NetBT_Tcpip_{NEXT-WKS-2}";
    WCHAR wt2_addr[] = L"020000000202";

    WKSTA_TRANSPORT_INFO_0 wbad;
    memset(&wbad, 0, sizeof(wbad));
    DWORD parm_err = 0;
    CHECK(pWksAdd(NULL, 0, (LPBYTE)&wbad, &parm_err) == ERROR_INVALID_PARAMETER);
    CHECK(parm_err == TRANSPORT_NAME_PARMNUM);

    WKSTA_TRANSPORT_INFO_0 wt1 = { 4, 99, wt1_name, wt1_addr, TRUE };
    WKSTA_TRANSPORT_INFO_0 wt2 = { 8, 0, wt2_name, wt2_addr, FALSE };
    BYTE odd_wt1[sizeof(WKSTA_TRANSPORT_INFO_0) + 2];
    memset(odd_wt1, 0x6B, sizeof(odd_wt1));
    memcpy(odd_wt1 + 1, &wt1, sizeof(wt1));

    CHECK(pWksAdd(remote_srv, 0, odd_wt1 + 1, NULL) == NERR_InvalidComputer);
    CHECK(pWksAdd(NULL, 1, odd_wt1 + 1, NULL) == ERROR_INVALID_LEVEL);
    CHECK(pWksAdd(NULL, 0, odd_wt1 + 1, NULL) == NERR_Success);
    CHECK(pNetWkstaAdd(NULL, 0, odd_wt1 + 1, NULL) == ERROR_ALREADY_EXISTS);
    CHECK(pNetWkstaAdd(NULL, 0, (LPBYTE)&wt2, NULL) == NERR_Success);
    CHECK(odd_wt1[0] == 0x6B && odd_wt1[sizeof(odd_wt1) - 1] == 0x6B);

    DWORD page_cap = (DWORD)(sizeof(WKSTA_TRANSPORT_INFO_0) +
        (wcslen(wt1_name) + 1) * sizeof(WCHAR) +
        (wcslen(wt1_addr) + 1) * sizeof(WCHAR));
    memcpy(odd_resume + 1, &zero, sizeof(zero));
    CHECK(pWksEnum(NULL, 0, &buf, page_cap, &entries, &total, (LPDWORD)(odd_resume + 1)) == ERROR_MORE_DATA && buf);
    CHECK(entries == 1 && total == 2);
    WKSTA_TRANSPORT_INFO_0 got_wt;
    memcpy(&got_wt, buf, sizeof(got_wt));
    CHECK(got_wt.wkti0_quality_of_service == 4);
    CHECK(got_wt.wkti0_number_of_vcs == 0);
    CHECK(got_wt.wkti0_wan_ish == TRUE);
    CHECK(wcscmp(got_wt.wkti0_transport_name, wt1_name) == 0);
    CHECK(wcscmp(got_wt.wkti0_transport_address, wt1_addr) == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pNetWkstaEnum(NULL, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, (LPDWORD)(odd_resume + 1)) == NERR_Success && buf);
    CHECK(entries == 1 && total == 1);
    memcpy(&got_wt, buf, sizeof(got_wt));
    CHECK(wcscmp(got_wt.wkti0_transport_name, wt2_name) == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(odd_resume[0] == 0xCC && odd_resume[5] == 0xCC);

    CHECK(pWksDel(NULL, wt1_name, 7) == ERROR_INVALID_PARAMETER);
    CHECK(pWksDel(NULL, wt1_name, USE_NOFORCE) == NERR_Success);
    CHECK(pNetWkstaDel(NULL, wt1_name, USE_FORCE) == NERR_UseNotFound);
    CHECK(pNetWkstaDel(NULL, wt2_name, USE_LOTS_OF_FORCE) == NERR_Success);

    /* 3. Standalone guest-local DFS link catalog (netapi32.dll) */
    WCHAR host[64];
    DWORD host_len = 64;
    CHECK(GetComputerNameW(host, &host_len));

    WCHAR dfs_root[128], dfs_a[128], dfs_b[128], dfs_moved[128], dfs_sub[128];
    swprintf(dfs_root, 128, L"\\\\%ls\\GuestDfsRoot", host);
    swprintf(dfs_a, 128, L"\\\\%ls\\GuestDfsRoot\\Docs", host);
    swprintf(dfs_b, 128, L"\\\\%ls\\GuestDfsRoot\\Media", host);
    swprintf(dfs_moved, 128, L"\\\\%ls\\GuestDfsRoot\\Archive", host);
    swprintf(dfs_sub, 128, L"\\\\%ls\\GuestDfsRoot\\Docs\\Nested", host);

    WCHAR dfs_remote[] = L"\\\\remote.invalid\\GuestDfsRoot\\Docs";
    WCHAR target_srv1[] = L"filesrv1";
    WCHAR target_shr1[] = L"docs";
    WCHAR target_srv2[] = L"filesrv2";
    WCHAR target_shr2[] = L"docs_replica";
    WCHAR dfs_comment1[] = L"Initial guest DFS link";
    WCHAR dfs_comment2[] = L"Updated guest DFS link";

    CHECK(pNetDfsAdd(dfs_remote, target_srv1, target_shr1, dfs_comment1, DFS_ADD_VOLUME) == NERR_InvalidComputer);
    CHECK(pNetDfsAdd(dfs_a, target_srv1, target_shr1, dfs_comment1, DFS_ADD_VOLUME) == NERR_Success);
    CHECK(pNetDfsAdd(dfs_a, target_srv2, target_shr2, NULL, DFS_ADD_VOLUME) == ERROR_FILE_EXISTS);
    CHECK(pNetDfsAdd(dfs_a, target_srv2, target_shr2, NULL, 0) == NERR_Success);
    CHECK(pNetDfsAdd(dfs_a, target_srv2, target_shr2, NULL, 0) == ERROR_ALREADY_EXISTS);
    CHECK(pNetDfsAdd(dfs_sub, target_srv1, target_shr1, NULL, DFS_ADD_VOLUME) == NERR_DfsChildOrParentInDfs);
    CHECK(pNetDfsAdd(dfs_b, target_srv1, target_shr1, NULL, DFS_ADD_VOLUME) == NERR_Success);

    DFS_INFO_105 d105;
    d105.Comment = dfs_comment2;
    d105.State = DFS_VOLUME_STATE_ONLINE;
    d105.Timeout = 450;
    d105.PropertyFlagMask = 0x05;
    d105.PropertyFlags = 0x01;
    BYTE odd_d105[sizeof(DFS_INFO_105) + 2];
    memset(odd_d105, 0x33, sizeof(odd_d105));
    memcpy(odd_d105 + 1, &d105, sizeof(d105));
    CHECK(pNetDfsSetInfo(dfs_a, NULL, NULL, 105, odd_d105 + 1) == NERR_Success);
    CHECK(odd_d105[0] == 0x33 && odd_d105[sizeof(odd_d105) - 1] == 0x33);

    DFS_INFO_106 d106;
    d106.State = DFS_STORAGE_STATE_OFFLINE;
    d106.TargetPriority.TargetPriorityClass = DfsGlobalHighPriorityClass;
    d106.TargetPriority.TargetPriorityRank = 3;
    d106.TargetPriority.Reserved = 0;
    CHECK(pNetDfsSetInfo(dfs_a, target_srv2, target_shr2, 106, (LPBYTE)&d106) == NERR_Success);

    CHECK(pNetDfsGetInfo(dfs_a, NULL, NULL, 6, &buf) == NERR_Success && buf);
    DFS_INFO_6 d6;
    memcpy(&d6, buf, sizeof(d6));
    CHECK(wcscmp(d6.Comment, dfs_comment2) == 0);
    CHECK(d6.Timeout == 450);
    CHECK(d6.PropertyFlags == 0x01);
    CHECK(d6.NumberOfStorages == 2);
    DFS_STORAGE_INFO_1 stg;
    memcpy(&stg, d6.Storage + 1, sizeof(stg));
    CHECK(stg.State == DFS_STORAGE_STATE_OFFLINE);
    CHECK(wcscmp(stg.ServerName, target_srv2) == 0);
    CHECK(wcscmp(stg.ShareName, target_shr2) == 0);
    CHECK(stg.TargetPriority.TargetPriorityClass == DfsGlobalHighPriorityClass);
    CHECK(stg.TargetPriority.TargetPriorityRank == 3);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pNetDfsGetInfo(dfs_root, NULL, NULL, 7, &buf) == NERR_Success && buf);
    DFS_INFO_7 d7;
    memcpy(&d7, buf, sizeof(d7));
    CHECK(d7.GenerationGuid.Data1 != 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    DWORD dfs_resume = 0;
    CHECK(pNetDfsEnum(NULL, 300, MAX_PREFERRED_LENGTH, &buf, &entries, &dfs_resume) == NERR_Success && buf);
    CHECK(entries >= 1);
    int found_root = 0;
    for (DWORD i = 0; i < entries; ++i) {
        DFS_INFO_300 r300;
        memcpy(&r300, buf + i * sizeof(r300), sizeof(r300));
        if (wcscmp(r300.DfsName, L"GuestDfsRoot") == 0 && r300.Flags == DFS_VOLUME_FLAVOR_STANDALONE) {
            found_root = 1;
        }
    }
    CHECK(found_root);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(pNetDfsEnum(NULL, 300, MAX_PREFERRED_LENGTH, &buf, &entries, &dfs_resume) == ERROR_NO_MORE_ITEMS);

    CHECK(pNetDfsRename(dfs_a, dfs_b) == ERROR_ALREADY_EXISTS);
    CHECK(pNetDfsRename(dfs_a, dfs_moved) == NERR_Success);
    CHECK(pNetDfsMove(dfs_moved, dfs_b, DFS_MOVE_FLAG_REPLACE_IF_EXISTS) == NERR_Success);

    dfs_resume = 0;
    CHECK(pNetDfsEnum(dfs_root, 3, MAX_PREFERRED_LENGTH, &buf, &entries, &dfs_resume) == NERR_Success && buf);
    CHECK(entries == 1);
    DFS_INFO_3 d3;
    memcpy(&d3, buf, sizeof(d3));
    CHECK(wcscmp(d3.EntryPath, dfs_b) == 0 && d3.NumberOfStorages == 2);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(pNetDfsEnum(dfs_root, 3, MAX_PREFERRED_LENGTH, &buf, &entries, &dfs_resume) == ERROR_NO_MORE_ITEMS);

    CHECK(pNetDfsRemove(dfs_b, target_srv1, target_shr1) == NERR_Success);
    CHECK(pNetDfsRemove(dfs_b, target_srv2, target_shr2) == NERR_Success);
    CHECK(pNetDfsRemove(dfs_b, NULL, NULL) == ERROR_NOT_FOUND);

    puts("PASS next_netconfig");
    return 0;
}
