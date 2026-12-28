// Guest-local WebDAV Network Provider (davclnt.dll NP*) verification.
// Strictly guest-local: uses synthetic WebDAV URL/UNC paths and local mpr.dll
// connections without any network communication.
#undef _WIN32_WINNT
#include "check.h"
#include <winnetwk.h>
#include <npapi.h>

#ifndef WNNC_NET_DAV
#define WNNC_NET_DAV 0x002E0000u
#endif

#ifndef WNFMT_MULTILINE
#define WNFMT_MULTILINE 0x01u
#define WNFMT_ABBREVIATED 0x02u
#endif

typedef DWORD (WINAPI *wnet_add2_w_fn)(LPNETRESOURCEW, LPCWSTR, LPCWSTR, DWORD);
typedef DWORD (WINAPI *wnet_cancel2_w_fn)(LPCWSTR, DWORD, BOOL);
typedef DWORD (WINAPI *cancel_server_fn)(LPWSTR, BOOL);

int main(void) {
    HMODULE dav = LoadLibraryW(L"davclnt.dll");
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(dav != NULL && mpr != NULL);

    PF_NPGetCaps p_get_caps = (PF_NPGetCaps)(void *)GetProcAddress(dav, "NPGetCaps");
    PF_NPAddConnection p_alias = (PF_NPAddConnection)(void *)GetProcAddress(dav, "NPAddConnection");
    PF_NPAddConnection3 p_alias3 = (PF_NPAddConnection3)(void *)GetProcAddress(dav, "NPAddConnection3");
    cancel_server_fn p_disconnect = (cancel_server_fn)(void *)GetProcAddress(dav, "DavCancelConnectionsToServer");
    CHECK(p_alias && p_alias3 && p_disconnect);
    PF_NPFormatNetworkName p_format =
        (PF_NPFormatNetworkName)(void *)GetProcAddress(dav, "NPFormatNetworkName");
    PF_NPGetResourceInformation p_res_info =
        (PF_NPGetResourceInformation)(void *)GetProcAddress(dav, "NPGetResourceInformation");
    PF_NPGetResourceParent p_res_parent =
        (PF_NPGetResourceParent)(void *)GetProcAddress(dav, "NPGetResourceParent");
    PF_NPGetUniversalName p_get_univ =
        (PF_NPGetUniversalName)(void *)GetProcAddress(dav, "NPGetUniversalName");
    PF_NPGetConnection p_get_conn =
        (PF_NPGetConnection)(void *)GetProcAddress(dav, "NPGetConnection");
    PF_NPGetUser p_get_user = (PF_NPGetUser)(void *)GetProcAddress(dav, "NPGetUser");
    PF_NPCancelConnection p_cancel =
        (PF_NPCancelConnection)(void *)GetProcAddress(dav, "NPCancelConnection");
    PF_NPOpenEnum p_open_enum = (PF_NPOpenEnum)(void *)GetProcAddress(dav, "NPOpenEnum");
    PF_NPEnumResource p_enum_res =
        (PF_NPEnumResource)(void *)GetProcAddress(dav, "NPEnumResource");
    PF_NPCloseEnum p_close_enum = (PF_NPCloseEnum)(void *)GetProcAddress(dav, "NPCloseEnum");

    wnet_add2_w_fn p_add2 = (wnet_add2_w_fn)(void *)GetProcAddress(mpr, "WNetAddConnection2W");
    wnet_cancel2_w_fn p_cancel2 =
        (wnet_cancel2_w_fn)(void *)GetProcAddress(mpr, "WNetCancelConnection2W");

    CHECK(p_get_caps && p_format && p_res_info && p_res_parent && p_get_univ && p_get_conn);
    CHECK(p_get_user && p_cancel && p_open_enum && p_enum_res && p_close_enum);
    CHECK(p_add2 && p_cancel2);

    /* 1. NPGetCaps */
    CHECK(p_get_caps(WNNC_SPEC_VERSION) == WNNC_SPEC_VERSION51);
    CHECK(p_get_caps(WNNC_NET_TYPE) == WNNC_NET_DAV);
    CHECK(p_get_caps(WNNC_DRIVER_VERSION) == 0x00010000u);
    CHECK(p_get_caps(WNNC_USER) == WNNC_USR_GETUSER);
    CHECK(p_get_caps(WNNC_CONNECTION) == (WNNC_CON_CANCELCONNECTION | WNNC_CON_GETCONNECTIONS |
          WNNC_CON_ADDCONNECTION | WNNC_CON_ADDCONNECTION3));
    CHECK(p_get_caps(WNNC_DIALOG) ==
          (WNNC_DLG_FORMATNETWORKNAME | WNNC_DLG_GETRESOURCEPARENT |
           WNNC_DLG_GETRESOURCEINFORMATION));
    CHECK(p_get_caps(WNNC_ADMIN) == 0u);
    CHECK(p_get_caps(WNNC_ENUMERATION) == WNNC_ENUM_LOCAL);
    CHECK(p_get_caps(WNNC_START) == WNNC_WAIT_FOR_START);
    CHECK(p_get_caps(0xFFFFu) == 0u);

    /* 2. NPFormatNetworkName (including unaligned output/length buffers) */
    WCHAR unc_path[] = L"\\\\dav.example@SSL@8443\\DavWWWRoot\\docs";
    WCHAR url_path[] = L"https://dav.example:8443/team/specs";
    WCHAR smb_path[] = L"\\\\filesrv\\smbshare";
    WCHAR bad_path[] = L"ftp://dav.example/docs";

    BYTE len_raw[8];
    memset(len_raw, 0xA5, sizeof(len_raw));
    DWORD zero = 0;
    memcpy(len_raw + 1, &zero, sizeof(zero));
    DWORD *odd_len = (DWORD *)(len_raw + 1);

    CHECK(p_format(unc_path, NULL, odd_len, 0x8000u, 20) == WN_BAD_VALUE);
    CHECK(p_format(smb_path, NULL, odd_len, WNFMT_ABBREVIATED, 40) == WN_BAD_NETNAME);
    CHECK(p_format(bad_path, NULL, odd_len, 0, 0) == WN_BAD_NETNAME);
    CHECK(p_format(unc_path, NULL, odd_len, WNFMT_ABBREVIATED, 40) == WN_MORE_DATA);

    DWORD needed_chars = 0;
    memcpy(&needed_chars, odd_len, sizeof(needed_chars));
    CHECK(needed_chars == 27u);

    BYTE fmt_raw[160];
    memset(fmt_raw, 0x5A, sizeof(fmt_raw));
    WCHAR *odd_fmt = (WCHAR *)(fmt_raw + 1);
    CHECK(p_format(unc_path, odd_fmt, odd_len, WNFMT_ABBREVIATED, 40) == WN_SUCCESS);
    CHECK(fmt_raw[0] == 0x5Au);
    WCHAR fmt_copy[80];
    memcpy(fmt_copy, odd_fmt, needed_chars * sizeof(WCHAR));
    CHECK(wcscmp(fmt_copy, L"docs on 'dav.example:8443'") == 0);

    DWORD cap64 = 64u;
    memcpy(odd_len, &cap64, sizeof(cap64));
    CHECK(p_format(unc_path, odd_fmt, odd_len, WNFMT_ABBREVIATED | WNFMT_MULTILINE, 12) ==
          WN_SUCCESS);
    memcpy(fmt_copy, odd_fmt, 32 * sizeof(WCHAR));
    CHECK(wcscmp(fmt_copy, L"docs\non 'dav.example:8443'") == 0);

    memcpy(odd_len, &cap64, sizeof(cap64));
    CHECK(p_format(url_path, odd_fmt, odd_len, WNFMT_ABBREVIATED, 60) == WN_SUCCESS);
    memcpy(fmt_copy, odd_fmt, 40 * sizeof(WCHAR));
    CHECK(wcscmp(fmt_copy, L"team/specs on 'dav.example:8443'") == 0);

    DWORD cap8 = 8u;
    memcpy(odd_len, &cap8, sizeof(cap8));
    CHECK(p_format(unc_path, NULL, odd_len, 0, 0) == WN_BAD_POINTER);

    /* 3. NPGetResourceInformation & NPGetResourceParent */
    WCHAR res_url[] = L"https://dav.example/docs/q1.txt";
    WCHAR wrong_prov[] = L"Microsoft Windows Network";
    WCHAR dav_prov[] = L"Web Client Network";

    NETRESOURCEW in_nr;
    memset(&in_nr, 0, sizeof(in_nr));
    in_nr.dwType = RESOURCETYPE_DISK;
    in_nr.lpRemoteName = res_url;

    DWORD res_sz = 0;
    LPWSTR sys_part = NULL;
    CHECK(p_res_info(&in_nr, NULL, &res_sz, &sys_part) == WN_MORE_DATA);
    CHECK(res_sz > sizeof(NETRESOURCEW) && res_sz < 512u);

    BYTE res_raw[520];
    memset(res_raw, 0xCC, sizeof(res_raw));
    CHECK(p_res_info(&in_nr, res_raw + 1, &res_sz, &sys_part) == WN_SUCCESS);
    CHECK(res_raw[0] == 0xCCu);

    NETRESOURCEW out_nr;
    memcpy(&out_nr, res_raw + 1, sizeof(out_nr));
    CHECK(out_nr.dwType == RESOURCETYPE_DISK);
    CHECK(out_nr.dwDisplayType == RESOURCEDISPLAYTYPE_SHARE);
    CHECK(out_nr.dwUsage == RESOURCEUSAGE_CONNECTABLE);
    CHECK(out_nr.lpRemoteName != NULL);
    CHECK(out_nr.lpProvider != NULL);
    CHECK(sys_part != NULL);

    WCHAR tmp_str[128];
    memcpy(tmp_str, out_nr.lpRemoteName, 30 * sizeof(WCHAR));
    CHECK(wcscmp(tmp_str, L"\\\\dav.example@SSL\\DavWWWRoot") == 0);
    memcpy(tmp_str, out_nr.lpProvider, 20 * sizeof(WCHAR));
    CHECK(wcscmp(tmp_str, L"Web Client Network") == 0);
    memcpy(tmp_str, sys_part, 14 * sizeof(WCHAR));
    CHECK(wcscmp(tmp_str, L"\\docs\\q1.txt") == 0);

    NETRESOURCEW bad_nr = in_nr;
    bad_nr.lpRemoteName = smb_path;
    BYTE scratch[512];
    DWORD scratch_sz = sizeof(scratch);
    CHECK(p_res_info(&bad_nr, scratch, &scratch_sz, &sys_part) == WN_BAD_NETNAME);

    bad_nr = in_nr;
    bad_nr.lpProvider = wrong_prov;
    CHECK(p_res_info(&bad_nr, scratch, &scratch_sz, &sys_part) == WN_BAD_PROVIDER);

    bad_nr = in_nr;
    bad_nr.dwType = RESOURCETYPE_PRINT;
    CHECK(p_res_info(&bad_nr, scratch, &scratch_sz, &sys_part) == WN_BAD_DEV_TYPE);

    /* Parent hierarchy: share -> server -> network root (NULL remote) */
    CHECK(p_res_parent(&in_nr, scratch, &scratch_sz) == WN_BAD_PROVIDER);

    DWORD p_sz = 0;
    CHECK(p_res_parent(&out_nr, NULL, &p_sz) == WN_MORE_DATA);
    CHECK(p_sz > sizeof(NETRESOURCEW) && p_sz <= sizeof(scratch));
    CHECK(p_res_parent(&out_nr, scratch, &p_sz) == WN_SUCCESS);
    NETRESOURCEW srv_nr;
    memcpy(&srv_nr, scratch, sizeof(srv_nr));
    CHECK(srv_nr.dwDisplayType == RESOURCEDISPLAYTYPE_SERVER);
    CHECK(srv_nr.dwUsage == RESOURCEUSAGE_CONTAINER);
    CHECK(srv_nr.lpRemoteName != NULL && wcscmp(srv_nr.lpRemoteName, L"\\\\dav.example@SSL") == 0);

    NETRESOURCEW srv_in = srv_nr;
    srv_in.lpProvider = dav_prov;
    BYTE root_buf[512];
    DWORD root_sz = sizeof(root_buf);
    CHECK(p_res_parent(&srv_in, root_buf, &root_sz) == WN_SUCCESS);
    NETRESOURCEW root_nr;
    memcpy(&root_nr, root_buf, sizeof(root_nr));
    CHECK(root_nr.dwDisplayType == RESOURCEDISPLAYTYPE_NETWORK);
    CHECK(root_nr.lpRemoteName == NULL);
    CHECK(root_nr.lpProvider != NULL && wcscmp(root_nr.lpProvider, L"Web Client Network") == 0);

    /* 4. Guest-local connection operations backed by mpr.dll mappings */
    WCHAR dav_drive[] = L"W:";
    WCHAR dav_remote[] = L"\\\\dav.example@SSL\\DavWWWRoot\\docs";
    WCHAR dav_user[] = L"CORP\\davuser";
    WCHAR smb_drive[] = L"V:";
    WCHAR same_host_smb[] = L"\\\\dav.example\\smbshare";

    NETRESOURCEW add_dav;
    memset(&add_dav, 0, sizeof(add_dav));
    add_dav.dwType = RESOURCETYPE_DISK;
    add_dav.lpLocalName = dav_drive;
    add_dav.lpRemoteName = dav_remote;
    CHECK(p_add2(&add_dav, NULL, dav_user, 0) == WN_SUCCESS);

    NETRESOURCEW add_smb;
    memset(&add_smb, 0, sizeof(add_smb));
    add_smb.dwType = RESOURCETYPE_DISK;
    add_smb.lpLocalName = smb_drive;
    add_smb.lpRemoteName = same_host_smb;
    CHECK(p_add2(&add_smb, NULL, NULL, 0) == WN_SUCCESS);

    /* NPGetConnection */
    DWORD conn_len = 0;
    WCHAR conn_out[128];
    CHECK(p_get_conn(dav_drive, NULL, &conn_len) == WN_MORE_DATA);
    CHECK(conn_len == 34u);
    CHECK(p_get_conn(dav_drive, conn_out, &conn_len) == WN_SUCCESS);
    CHECK(wcscmp(conn_out, dav_remote) == 0);
    CHECK(p_get_conn(smb_drive, conn_out, &conn_len) == WN_NOT_CONNECTED);
    WCHAR invalid_local[] = L"not-a-drive";
    CHECK(p_get_conn(invalid_local, conn_out, &conn_len) == WN_BAD_LOCALNAME);

    /* NPGetUniversalName (levels 1 & 2) */
    WCHAR local_file[] = L"W:\\reports\\q1.txt";
    WCHAR smb_file[] = L"V:\\reports\\q1.txt";
    DWORD u_sz = 0;
    CHECK(p_get_univ(local_file, UNIVERSAL_NAME_INFO_LEVEL, NULL, &u_sz) == WN_MORE_DATA);
    BYTE u_buf[512];
    CHECK(u_sz <= sizeof(u_buf));
    CHECK(p_get_univ(local_file, UNIVERSAL_NAME_INFO_LEVEL, u_buf, &u_sz) == WN_SUCCESS);
    UNIVERSAL_NAME_INFOW u_info;
    memcpy(&u_info, u_buf, sizeof(u_info));
    CHECK(wcscmp(u_info.lpUniversalName, L"\\\\dav.example@SSL\\DavWWWRoot\\docs\\reports\\q1.txt") ==
          0);

    DWORD r_sz = sizeof(u_buf);
    CHECK(p_get_univ(local_file, REMOTE_NAME_INFO_LEVEL, u_buf, &r_sz) == WN_SUCCESS);
    REMOTE_NAME_INFOW r_info;
    memcpy(&r_info, u_buf, sizeof(r_info));
    CHECK(wcscmp(r_info.lpConnectionName, dav_remote) == 0);
    CHECK(wcscmp(r_info.lpRemainingPath, L"\\reports\\q1.txt") == 0);
    CHECK(p_get_univ(smb_file, UNIVERSAL_NAME_INFO_LEVEL, u_buf, &r_sz) == WN_NOT_CONNECTED);
    CHECK(p_get_univ(invalid_local, UNIVERSAL_NAME_INFO_LEVEL, u_buf, &r_sz) == WN_BAD_LOCALNAME);
    CHECK(p_get_univ(local_file, 99u, u_buf, &r_sz) == WN_BAD_LEVEL);

    /* NPGetUser (by drive, by equivalent HTTPS URL, and default NULL) */
    WCHAR url_alias[] = L"https://dav.example/docs";
    WCHAR user_out[128];
    DWORD user_len = 0;
    CHECK(p_get_user(url_alias, NULL, &user_len) == WN_MORE_DATA);
    CHECK(user_len == 13u);
    CHECK(p_get_user(url_alias, user_out, &user_len) == WN_SUCCESS);
    CHECK(wcscmp(user_out, dav_user) == 0);
    CHECK(p_get_user(smb_drive, user_out, &user_len) == WN_NOT_CONNECTED);
    user_len = 128u;
    CHECK(p_get_user(NULL, user_out, &user_len) == WN_SUCCESS && user_out[0] != 0);

    /* NPOpenEnum / NPEnumResource / NPCloseEnum */
    HANDLE h_enum = NULL;
    CHECK(p_open_enum(RESOURCE_GLOBALNET, RESOURCETYPE_DISK, 0, NULL, &h_enum) == WN_NOT_SUPPORTED);
    CHECK(p_open_enum(RESOURCE_CONNECTED, RESOURCETYPE_DISK, 0, NULL, &h_enum) == WN_SUCCESS);
    CHECK(h_enum != NULL);

    BYTE enum_buf[512];
    DWORD cnt = 0xFFFFFFFFu;
    DWORD enum_sz = 16u;
    CHECK(p_enum_res(h_enum, &cnt, enum_buf, &enum_sz) == WN_MORE_DATA);
    CHECK(cnt == 0u && enum_sz <= sizeof(enum_buf));

    cnt = 0xFFFFFFFFu;
    CHECK(p_enum_res(h_enum, &cnt, enum_buf, &enum_sz) == WN_SUCCESS);
    CHECK(cnt >= 1u);
    int saw_w = 0;
    for (DWORD i = 0; i < cnt; ++i) {
        NETRESOURCEW row;
        memcpy(&row, enum_buf + i * sizeof(row), sizeof(row));
        CHECK(row.lpProvider != NULL && wcscmp(row.lpProvider, L"Web Client Network") == 0);
        CHECK(row.lpRemoteName != NULL && wcscmp(row.lpRemoteName, same_host_smb) != 0);
        if (row.lpLocalName && wcscmp(row.lpLocalName, L"W:") == 0 &&
            wcscmp(row.lpRemoteName, dav_remote) == 0) {
            saw_w = 1;
        }
    }
    CHECK(saw_w);
    cnt = 0xFFFFFFFFu;
    CHECK(p_enum_res(h_enum, &cnt, enum_buf, &enum_sz) == WN_NO_MORE_ENTRIES);
    CHECK(p_close_enum(h_enum) == WN_SUCCESS);
    CHECK(p_close_enum(h_enum) == WN_BAD_HANDLE);

    WCHAR alias_drive[] = L"T:", alias2_drive[] = L"U:";
    NETRESOURCEW alias = add_dav;
    alias.lpLocalName = alias_drive;
    alias.lpRemoteName = L"https://dav.example/unknown";
    CHECK(p_alias(&alias, NULL, dav_user) == WN_BAD_NETNAME);
    alias.lpRemoteName = L"https://dav.example/docs";
    CHECK(p_alias(&alias, NULL, dav_user) == WN_SUCCESS);
    CHECK(p_alias(&alias, NULL, dav_user) == WN_ALREADY_CONNECTED);
    alias.lpLocalName = alias2_drive;
    CHECK(p_alias3(NULL, &alias, NULL, dav_user, CONNECT_INTERACTIVE) == WN_NOT_SUPPORTED);
    CHECK(p_alias3(NULL, &alias, NULL, dav_user, CONNECT_TEMPORARY) == WN_SUCCESS);
    conn_len = 128;
    CHECK(p_get_conn(alias2_drive, conn_out, &conn_len) == WN_SUCCESS && wcscmp(conn_out, dav_remote) == 0);
    /* NPCancelConnection refuses SMB V: and cancels WebDAV W: */
    CHECK(p_cancel(smb_drive, TRUE) == WN_NOT_CONNECTED);
    CHECK(p_cancel(dav_drive, FALSE) == WN_SUCCESS);
    CHECK(p_cancel(dav_drive, FALSE) == WN_NOT_CONNECTED);
    conn_len = 128u;
    CHECK(p_get_conn(dav_drive, conn_out, &conn_len) == WN_NOT_CONNECTED);
    CHECK(p_disconnect(NULL, FALSE) == ERROR_INVALID_PARAMETER);
    CHECK(p_disconnect(L"https://dav.example/unknown", FALSE) == WN_NOT_CONNECTED);
    CHECK(p_disconnect(L"DAV.example", FALSE) == WN_SUCCESS);
    CHECK(p_get_conn(alias_drive, conn_out, &conn_len) == WN_NOT_CONNECTED);
    CHECK(p_get_conn(alias2_drive, conn_out, &conn_len) == WN_NOT_CONNECTED);
    CHECK(p_disconnect(L"dav.example", TRUE) == WN_NOT_CONNECTED);

    /* Clean up SMB test drive V: (verifies NPCancelConnection did not disturb it) */
    CHECK(p_cancel2(smb_drive, 0, TRUE) == WN_SUCCESS);

    puts("PASS next_webdav");
    return 0;
}
