#undef _WIN32_WINNT
#include "check.h"
#include <lmcons.h>
#include <lmerr.h>
#include <lmaccess.h>
#include <lmserver.h>
#include <stddef.h>

typedef struct _SERVER_ALIAS_INFO_0_Z {
    LPWSTR srvai0_alias;
    LPWSTR srvai0_target;
    BOOLEAN srvai0_default;
    ULONG srvai0_reserved;
} SERVER_ALIAS_INFO_0_Z;

_Static_assert(sizeof(ACCESS_INFO_0) == 8, "ACCESS_INFO_0 size");
_Static_assert(offsetof(ACCESS_INFO_0, acc0_resource_name) == 0, "ACCESS_INFO_0 name offset");
_Static_assert(sizeof(ACCESS_INFO_1) == 16, "ACCESS_INFO_1 size");
_Static_assert(offsetof(ACCESS_INFO_1, acc1_attr) == 8, "ACCESS_INFO_1 attr offset");
_Static_assert(offsetof(ACCESS_INFO_1, acc1_count) == 12, "ACCESS_INFO_1 count offset");
_Static_assert(sizeof(ACCESS_INFO_1002) == 4, "ACCESS_INFO_1002 size");
_Static_assert(sizeof(ACCESS_LIST) == 16, "ACCESS_LIST size");
_Static_assert(offsetof(ACCESS_LIST, acl_access) == 8, "ACCESS_LIST access offset");
_Static_assert(sizeof(SERVER_INFO_100) == 16, "SERVER_INFO_100 size");
_Static_assert(sizeof(SERVER_INFO_101) == 40, "SERVER_INFO_101 size");
_Static_assert(sizeof(SERVER_ALIAS_INFO_0_Z) == 24, "SERVER_ALIAS_INFO_0 size");

#define BIND(mod, ret, sym, ...) \
    ret (WINAPI *p##sym)(__VA_ARGS__) = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)

static void pack_acl1(BYTE *dst, LPWSTR res, DWORD attr, DWORD count, const ACCESS_LIST *list) {
    ACCESS_INFO_1 hdr;
    hdr.acc1_resource_name = res;
    hdr.acc1_attr = attr;
    hdr.acc1_count = count;
    memcpy(dst, &hdr, sizeof(hdr));
    if (count > 0 && list) {
        memcpy(dst + sizeof(hdr), list, count * sizeof(ACCESS_LIST));
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE srv = LoadLibraryW(L"srvcli.dll");
    CHECK(k32 && net && srv && is_port_builtin(k32) && is_port_builtin(net) && is_port_builtin(srv));

    BIND(net, DWORD, NetApiBufferFree, LPVOID);
    BIND(net, DWORD, NetUserAdd, LPCWSTR, DWORD, LPBYTE, LPDWORD);
    BIND(net, DWORD, NetUserDel, LPCWSTR, LPCWSTR);
    BIND(net, DWORD, NetGroupAdd, LPCWSTR, DWORD, LPBYTE, LPDWORD);
    BIND(net, DWORD, NetGroupDel, LPCWSTR, LPCWSTR);
    BIND(net, DWORD, NetGroupAddUser, LPCWSTR, LPCWSTR, LPCWSTR);
    BIND(net, DWORD, NetGroupDelUser, LPCWSTR, LPCWSTR, LPCWSTR);
    BIND(net, DWORD, NetLocalGroupAdd, LPCWSTR, DWORD, LPBYTE, LPDWORD);
    BIND(net, DWORD, NetLocalGroupDel, LPCWSTR, LPCWSTR);
    BIND(net, DWORD, NetLocalGroupAddMembers, LPCWSTR, LPCWSTR, DWORD, LPBYTE, DWORD);
    BIND(net, DWORD, NetServerTransportAddEx, LPCWSTR, DWORD, LPBYTE);
    BIND(net, DWORD, NetServerTransportDel, LPCWSTR, DWORD, LPBYTE);
    BIND(srv, DWORD, NetServerAliasAdd, LPCWSTR, DWORD, LPBYTE);
    BIND(srv, DWORD, NetServerAliasDel, LPCWSTR, DWORD, LPBYTE);

    BIND(net, DWORD, RxNetAccessAdd, LPCWSTR, DWORD, LPBYTE, LPDWORD);
    BIND(net, DWORD, RxNetAccessDel, LPCWSTR, LPCWSTR);
    BIND(net, DWORD, RxNetAccessEnum, LPCWSTR, LPCWSTR, DWORD, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD, LPDWORD);
    BIND(net, DWORD, RxNetAccessGetInfo, LPCWSTR, LPCWSTR, DWORD, LPBYTE *);
    BIND(net, DWORD, RxNetAccessGetUserPerms, LPCWSTR, LPCWSTR, LPCWSTR, LPDWORD);
    BIND(net, DWORD, RxNetAccessSetInfo, LPCWSTR, LPCWSTR, DWORD, LPBYTE, LPDWORD);
    BIND(net, DWORD, RxNetServerEnum, LPCWSTR, LPCWSTR, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD, DWORD, LPCWSTR, LPCWSTR);

    WCHAR remote[] = L"\\\\remote.invalid";
    WCHAR bad_srv[] = L"\\badserver";
    WCHAR user_name[] = L"rxzero_user";
    WCHAR grp_name[] = L"rxzero_grp";
    WCHAR lgrp_name[] = L"rxzero_lgrp";
    WCHAR bogus_name[] = L"rxzero_missing";

    /* ------------------------------------------------------------------
     * 1. Seed live SAM accounts (user, global group, local group)
     * ------------------------------------------------------------------ */
    USER_INFO_1 ui1;
    memset(&ui1, 0, sizeof(ui1));
    ui1.usri1_name = user_name;
    ui1.usri1_priv = USER_PRIV_USER;
    CHECK(pNetUserAdd(NULL, 1, (LPBYTE)&ui1, NULL) == NERR_Success);

    GROUP_INFO_0 gi0;
    gi0.grpi0_name = grp_name;
    CHECK(pNetGroupAdd(NULL, 0, (LPBYTE)&gi0, NULL) == NERR_Success);
    CHECK(pNetGroupAddUser(NULL, grp_name, user_name) == NERR_Success);

    LOCALGROUP_INFO_0 lgi0;
    lgi0.lgrpi0_name = lgrp_name;
    CHECK(pNetLocalGroupAdd(NULL, 0, (LPBYTE)&lgi0, NULL) == NERR_Success);

    LOCALGROUP_MEMBERS_INFO_3 lgm3;
    lgm3.lgrmi3_domainandname = user_name;
    CHECK(pNetLocalGroupAddMembers(NULL, lgrp_name, 3, (LPBYTE)&lgm3, 1) == NERR_Success);

    /* ------------------------------------------------------------------
     * 2. RxNetAccessAdd negative & positive checks
     * ------------------------------------------------------------------ */
    WCHAR root_res[] = L"C:\\RxZeroRoot";
    WCHAR child_res[] = L"C:\\RxZeroRoot\\Child";
    WCHAR grand_res[] = L"C:\\RxZeroRoot\\Child\\Grand";
    WCHAR sibling_res[] = L"C:\\RxZeroRoot2";
    WCHAR wild_res[] = L"C:\\RxZeroRoot\\*";

    ACCESS_LIST root_list[2];
    root_list[0].acl_ugname = grp_name;
    root_list[0].acl_access = ACCESS_READ | ACCESS_EXEC | ACCESS_GROUP;
    root_list[1].acl_ugname = lgrp_name;
    root_list[1].acl_access = ACCESS_WRITE | ACCESS_GROUP;

    BYTE acl_buf[sizeof(ACCESS_INFO_1) + 2 * sizeof(ACCESS_LIST)];
    pack_acl1(acl_buf, root_res, ACCESS_AUDIT, 2, root_list);

    DWORD parm = 99;
    SetLastError(0x5152);
    CHECK(pRxNetAccessAdd(NULL, 0, acl_buf, &parm) == ERROR_INVALID_LEVEL);
    CHECK(pRxNetAccessAdd(remote, 1, acl_buf, &parm) == NERR_InvalidComputer);
    CHECK(pRxNetAccessAdd(bad_srv, 1, acl_buf, &parm) == ERROR_INVALID_NAME);
    CHECK(pRxNetAccessAdd(NULL, 1, NULL, &parm) == ERROR_INVALID_PARAMETER);

    BYTE bad_buf[sizeof(ACCESS_INFO_1) + 2 * sizeof(ACCESS_LIST)];
    pack_acl1(bad_buf, wild_res, 0, 0, NULL);
    CHECK(pRxNetAccessAdd(NULL, 1, bad_buf, &parm) == ERROR_INVALID_PARAMETER && parm == ACCESS_RESOURCE_NAME_PARMNUM);

    pack_acl1(bad_buf, root_res, 0x8000, 0, NULL);
    CHECK(pRxNetAccessAdd(NULL, 1, bad_buf, &parm) == ERROR_INVALID_PARAMETER && parm == ACCESS_ATTR_PARMNUM);

    ACCESS_INFO_1 too_many;
    too_many.acc1_resource_name = root_res;
    too_many.acc1_attr = 0;
    too_many.acc1_count = MAXPERMENTRIES + 1;
    CHECK(pRxNetAccessAdd(NULL, 1, (LPBYTE)&too_many, &parm) == NERR_ACFTooManyLists && parm == ACCESS_COUNT_PARMNUM);

    ACCESS_LIST bad_mask_item = { user_name, 0x1000 };
    pack_acl1(bad_buf, root_res, 0, 1, &bad_mask_item);
    CHECK(pRxNetAccessAdd(NULL, 1, bad_buf, &parm) == ERROR_INVALID_PARAMETER && parm == ACCESS_ACCESS_LIST_PARMNUM);

    ACCESS_LIST dup_list[2] = {
        { user_name, ACCESS_READ },
        { user_name, ACCESS_WRITE },
    };
    pack_acl1(bad_buf, root_res, 0, 2, dup_list);
    CHECK(pRxNetAccessAdd(NULL, 1, bad_buf, &parm) == ERROR_INVALID_PARAMETER && parm == ACCESS_ACCESS_LIST_PARMNUM);

    ACCESS_LIST missing_u = { bogus_name, ACCESS_READ };
    pack_acl1(bad_buf, root_res, 0, 1, &missing_u);
    CHECK(pRxNetAccessAdd(NULL, 1, bad_buf, &parm) == NERR_UserNotFound);

    ACCESS_LIST missing_g = { bogus_name, ACCESS_READ | ACCESS_GROUP };
    pack_acl1(bad_buf, root_res, 0, 1, &missing_g);
    CHECK(pRxNetAccessAdd(NULL, 1, bad_buf, &parm) == NERR_GroupNotFound);

    CHECK(pRxNetAccessAdd(NULL, 1, acl_buf, &parm) == NERR_Success && parm == 0);
    CHECK(pRxNetAccessAdd(NULL, 1, acl_buf, &parm) == NERR_ResourceExists);
    CHECK(GetLastError() == 0x5152);

    BYTE empty_acl[sizeof(ACCESS_INFO_1)];
    pack_acl1(empty_acl, child_res, 0, 0, NULL);
    CHECK(pRxNetAccessAdd(NULL, 1, empty_acl, NULL) == NERR_Success);
    pack_acl1(empty_acl, grand_res, 0, 0, NULL);
    CHECK(pRxNetAccessAdd(NULL, 1, empty_acl, NULL) == NERR_Success);
    pack_acl1(empty_acl, sibling_res, 0, 0, NULL);
    CHECK(pRxNetAccessAdd(NULL, 1, empty_acl, NULL) == NERR_Success);

    /* ------------------------------------------------------------------
     * 3. RxNetAccessGetInfo (level 0/1, case-insensitive, odd-aligned out)
     * ------------------------------------------------------------------ */
    LPBYTE raw = (LPBYTE)(uintptr_t)0x1234;
    CHECK(pRxNetAccessGetInfo(NULL, root_res, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pRxNetAccessGetInfo(NULL, root_res, 2, &raw) == ERROR_INVALID_LEVEL && raw == NULL);
    CHECK(pRxNetAccessGetInfo(remote, root_res, 1, &raw) == NERR_InvalidComputer && raw == NULL);
    CHECK(pRxNetAccessGetInfo(NULL, L"C:\\NoSuchRxZero", 1, &raw) == NERR_ResourceNotFound && raw == NULL);

    BYTE odd_ptr[sizeof(LPBYTE) + 2];
    memset(odd_ptr, 0xA5, sizeof(odd_ptr));
    CHECK(pRxNetAccessGetInfo(NULL, L"c:\\rxzeroroot\\", 0, (LPBYTE *)(odd_ptr + 1)) == NERR_Success);
    CHECK(odd_ptr[0] == 0xA5 && odd_ptr[sizeof(odd_ptr) - 1] == 0xA5);
    memcpy(&raw, odd_ptr + 1, sizeof(raw));
    CHECK(raw != NULL);
    CHECK(wcscmp(((ACCESS_INFO_0 *)raw)->acc0_resource_name, L"C:\\RxZeroRoot") == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    CHECK(pRxNetAccessGetInfo(NULL, L"c:\\rxzeroroot\\", 1, &raw) == NERR_Success && raw != NULL);
    ACCESS_INFO_1 *ai1 = (ACCESS_INFO_1 *)raw;
    CHECK(wcscmp(ai1->acc1_resource_name, L"C:\\RxZeroRoot") == 0);
    CHECK(ai1->acc1_attr == ACCESS_AUDIT && ai1->acc1_count == 2);
    ACCESS_LIST *al = (ACCESS_LIST *)(raw + sizeof(ACCESS_INFO_1));
    CHECK(wcscmp(al[0].acl_ugname, grp_name) == 0 && al[0].acl_access == (ACCESS_READ | ACCESS_EXEC | ACCESS_GROUP));
    CHECK(wcscmp(al[1].acl_ugname, lgrp_name) == 0 && al[1].acl_access == (ACCESS_WRITE | ACCESS_GROUP));
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* ------------------------------------------------------------------
     * 4. RxNetAccessGetUserPerms (ancestor inheritance + live SAM groups)
     * ------------------------------------------------------------------ */
    BYTE odd_perms[sizeof(DWORD) + 2];
    memset(odd_perms, 0x5A, sizeof(odd_perms));
    DWORD perms = 0xDEADBEEF;

    CHECK(pRxNetAccessGetUserPerms(NULL, user_name, root_res, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pRxNetAccessGetUserPerms(remote, user_name, root_res, &perms) == NERR_InvalidComputer && perms == 0);
    CHECK(pRxNetAccessGetUserPerms(NULL, bogus_name, root_res, &perms) == NERR_UserNotFound && perms == 0);
    CHECK(pRxNetAccessGetUserPerms(NULL, user_name, L"D:\\MissingTree\\f.txt", &perms) == NERR_ResourceNotFound && perms == 0);

    CHECK(pRxNetAccessGetUserPerms(NULL, user_name, L"C:\\RxZeroRoot\\Sub\\Leaf\\file.bin",
                                   (LPDWORD)(odd_perms + 1)) == NERR_Success);
    CHECK(odd_perms[0] == 0x5A && odd_perms[sizeof(odd_perms) - 1] == 0x5A);
    memcpy(&perms, odd_perms + 1, sizeof(perms));
    CHECK(perms == (ACCESS_READ | ACCESS_EXEC | ACCESS_WRITE));

    CHECK(pRxNetAccessGetUserPerms(NULL, grp_name, root_res, &perms) == NERR_Success);
    CHECK(perms == (ACCESS_READ | ACCESS_EXEC));

    /* Live SAM group removal takes effect immediately */
    CHECK(pNetGroupDelUser(NULL, grp_name, user_name) == NERR_Success);
    CHECK(pRxNetAccessGetUserPerms(NULL, user_name, L"C:\\RxZeroRoot\\Sub\\Leaf\\file.bin", &perms) == NERR_Success);
    CHECK(perms == ACCESS_WRITE);
    CHECK(GetLastError() == 0x5152);

    /* ------------------------------------------------------------------
     * 5. RxNetAccessSetInfo (level 1002 attr + level 1 explicit override)
     * ------------------------------------------------------------------ */
    ACCESS_INFO_1002 ai1002;
    ai1002.acc1002_attr = ACCESS_AUDIT | ACCESS_SUCCESS_OPEN;
    CHECK(pRxNetAccessSetInfo(NULL, root_res, 1004, (LPBYTE)&ai1002, &parm) == ERROR_INVALID_LEVEL);
    CHECK(pRxNetAccessSetInfo(remote, root_res, ACCESS_ATTR_INFOLEVEL, (LPBYTE)&ai1002, &parm) == NERR_InvalidComputer);
    CHECK(pRxNetAccessSetInfo(NULL, L"C:\\NoSuchRxZero", ACCESS_ATTR_INFOLEVEL, (LPBYTE)&ai1002, &parm) == NERR_ResourceNotFound);

    ACCESS_INFO_1002 bad1002;
    bad1002.acc1002_attr = 0x8000;
    CHECK(pRxNetAccessSetInfo(NULL, root_res, ACCESS_ATTR_INFOLEVEL, (LPBYTE)&bad1002, &parm) == ERROR_INVALID_PARAMETER && parm == ACCESS_ATTR_PARMNUM);

    CHECK(pRxNetAccessSetInfo(NULL, root_res, ACCESS_ATTR_INFOLEVEL, (LPBYTE)&ai1002, &parm) == NERR_Success);
    CHECK(pRxNetAccessGetInfo(NULL, root_res, 1, &raw) == NERR_Success && raw != NULL);
    CHECK(((ACCESS_INFO_1 *)raw)->acc1_attr == (ACCESS_AUDIT | ACCESS_SUCCESS_OPEN));
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    ACCESS_LIST override_list[2] = {
        { lgrp_name, ACCESS_WRITE | ACCESS_GROUP },
        { user_name, ACCESS_READ },
    };
    BYTE ov_buf[sizeof(ACCESS_INFO_1) + 2 * sizeof(ACCESS_LIST)];
    pack_acl1(ov_buf, NULL, ACCESS_AUDIT | ACCESS_FAIL_OPEN, 2, override_list);
    CHECK(pRxNetAccessSetInfo(NULL, root_res, 1, ov_buf, &parm) == NERR_Success);

    /* Explicit user entry overrides group permissions */
    CHECK(pRxNetAccessGetUserPerms(NULL, user_name, L"C:\\RxZeroRoot\\Sub\\file.bin", &perms) == NERR_Success);
    CHECK(perms == ACCESS_READ);

    /* ------------------------------------------------------------------
     * 6. RxNetAccessEnum (Recursive=0 vs 1, level 1 stepping, paging)
     * ------------------------------------------------------------------ */
    DWORD read_cnt = 99, total_cnt = 99, resume = 0;
    CHECK(pRxNetAccessEnum(NULL, root_res, 0, 2, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, &resume) == ERROR_INVALID_LEVEL);
    CHECK(pRxNetAccessEnum(remote, root_res, 0, 0, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, &resume) == NERR_InvalidComputer);

    /* Recursive=0 returns root + immediate child only (excludes Grand and Sibling) */
    CHECK(pRxNetAccessEnum(NULL, root_res, 0, 0, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, &resume) == NERR_Success);
    CHECK(raw != NULL && read_cnt == 2 && total_cnt == 2 && resume == 0);
    ACCESS_INFO_0 *e0 = (ACCESS_INFO_0 *)raw;
    CHECK(wcscmp(e0[0].acc0_resource_name, root_res) == 0);
    CHECK(wcscmp(e0[1].acc0_resource_name, child_res) == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* Recursive=1 level 1 walks variable-length ACCESS_INFO_1 + ACCESS_LIST records */
    CHECK(pRxNetAccessEnum(NULL, root_res, 1, 1, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, &resume) == NERR_Success);
    CHECK(raw != NULL && read_cnt == 3 && total_cnt == 3 && resume == 0);
    BYTE *cur = raw;
    ACCESS_INFO_1 *r0 = (ACCESS_INFO_1 *)cur;
    CHECK(wcscmp(r0->acc1_resource_name, root_res) == 0 && r0->acc1_count == 2);
    cur += sizeof(ACCESS_INFO_1) + r0->acc1_count * sizeof(ACCESS_LIST);
    ACCESS_INFO_1 *r1 = (ACCESS_INFO_1 *)cur;
    CHECK(wcscmp(r1->acc1_resource_name, child_res) == 0 && r1->acc1_count == 0);
    cur += sizeof(ACCESS_INFO_1);
    ACCESS_INFO_1 *r2 = (ACCESS_INFO_1 *)cur;
    CHECK(wcscmp(r2->acc1_resource_name, grand_res) == 0 && r2->acc1_count == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* Tight buffer -> NERR_BufTooSmall, then paged ERROR_MORE_DATA -> NERR_Success */
    CHECK(pRxNetAccessEnum(NULL, root_res, 1, 0, &raw, 8,
                           &read_cnt, &total_cnt, &resume) == NERR_BufTooSmall);
    CHECK(raw == NULL && read_cnt == 0 && total_cnt == 3 && resume == 0);

    CHECK(pRxNetAccessEnum(NULL, root_res, 1, 0, &raw, 48,
                           &read_cnt, &total_cnt, &resume) == ERROR_MORE_DATA);
    CHECK(raw != NULL && read_cnt >= 1 && read_cnt < 3 && total_cnt == 3 && resume == read_cnt);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    DWORD seen_total = read_cnt;
    CHECK(pRxNetAccessEnum(NULL, root_res, 1, 0, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, &resume) == NERR_Success);
    CHECK(raw != NULL && seen_total + read_cnt == 3 && resume == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* ------------------------------------------------------------------
     * 7. RxNetAccessDel & cleanup
     * ------------------------------------------------------------------ */
    CHECK(pRxNetAccessDel(remote, root_res) == NERR_InvalidComputer);
    CHECK(pRxNetAccessDel(NULL, L"C:\\NoSuchRxZero") == NERR_ResourceNotFound);
    CHECK(pRxNetAccessDel(NULL, root_res) == NERR_Success);
    CHECK(pRxNetAccessDel(NULL, child_res) == NERR_Success);
    CHECK(pRxNetAccessDel(NULL, grand_res) == NERR_Success);
    CHECK(pRxNetAccessDel(NULL, sibling_res) == NERR_Success);
    CHECK(pRxNetAccessDel(NULL, root_res) == NERR_ResourceNotFound);

    CHECK(pNetLocalGroupDel(NULL, lgrp_name) == NERR_Success);
    CHECK(pNetGroupDel(NULL, grp_name) == NERR_Success);
    CHECK(pNetUserDel(NULL, user_name) == NERR_Success);

    /* ------------------------------------------------------------------
     * 8. RxNetServerEnum (live guest metadata, transport, FirstNameToReturn)
     * ------------------------------------------------------------------ */
    CHECK(pRxNetServerEnum(NULL, NULL, 100, NULL, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, SV_TYPE_ALL, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pRxNetServerEnum(NULL, NULL, 102, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, SV_TYPE_ALL, NULL, NULL) == ERROR_INVALID_LEVEL && raw == NULL);
    CHECK(pRxNetServerEnum(remote, NULL, 100, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, SV_TYPE_ALL, NULL, NULL) == NERR_InvalidComputer && raw == NULL);
    CHECK(pRxNetServerEnum(NULL, NULL, 100, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, 0, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pRxNetServerEnum(NULL, NULL, 100, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, SV_TYPE_DOMAIN_ENUM, L"WORKGROUP", NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pRxNetServerEnum(NULL, L"\\Device\\NoSuchRxZeroTransport", 100, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, SV_TYPE_ALL, NULL, NULL) == NERR_NetNameNotFound);

    WCHAR alias_a[] = L"RXZERO_A";
    WCHAR alias_z[] = L"RXZERO_Z";
    SERVER_ALIAS_INFO_0_Z sa_a = { alias_a, NULL, FALSE, 0 };
    SERVER_ALIAS_INFO_0_Z sa_z = { alias_z, NULL, FALSE, 0 };
    CHECK(pNetServerAliasAdd(NULL, 0, (LPBYTE)&sa_a) == NERR_Success);
    CHECK(pNetServerAliasAdd(NULL, 0, (LPBYTE)&sa_z) == NERR_Success);

    BYTE nb_addr[16];
    memset(nb_addr, ' ', sizeof(nb_addr));
    memcpy(nb_addr, "RXZEROXPT", 9);
    WCHAR xport_name[] = L"\\Device\\NetBT_RxZero";
    WCHAR xport_dom[] = L"RXZERODOM";
    SERVER_TRANSPORT_INFO_1 xti1;
    memset(&xti1, 0, sizeof(xti1));
    xti1.svti1_transportname = xport_name;
    xti1.svti1_transportaddress = nb_addr;
    xti1.svti1_transportaddresslength = sizeof(nb_addr);
    xti1.svti1_domain = xport_dom;
    CHECK(pNetServerTransportAddEx(NULL, 1, (LPBYTE)&xti1) == NERR_Success);

    /* Transport-scoped domain enum */
    CHECK(pRxNetServerEnum(NULL, xport_name, 101, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, SV_TYPE_DOMAIN_ENUM, NULL, NULL) == NERR_Success);
    CHECK(raw != NULL && read_cnt == 1 && total_cnt == 1);
    SERVER_INFO_101 *dom101 = (SERVER_INFO_101 *)raw;
    CHECK(dom101[0].sv101_platform_id == PLATFORM_ID_NT);
    CHECK(wcscmp(dom101[0].sv101_name, xport_dom) == 0);
    CHECK((dom101[0].sv101_type & SV_TYPE_DOMAIN_ENUM) != 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* Transport-scoped server enum */
    CHECK(pRxNetServerEnum(NULL, xport_name, 100, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, SV_TYPE_ALL, xport_dom, NULL) == NERR_Success);
    CHECK(raw != NULL && read_cnt == 1 && total_cnt == 1);
    CHECK(wcscmp(((SERVER_INFO_100 *)raw)->sv100_name, L"RXZEROXPT") == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* FirstNameToReturn >= L"RXZERO_M" excludes RXZERO_A and includes RXZERO_Z */
    CHECK(pRxNetServerEnum(NULL, NULL, 100, &raw, MAX_PREFERRED_LENGTH,
                           &read_cnt, &total_cnt, SV_TYPE_ALL, NULL, L"RXZERO_M") == NERR_Success);
    CHECK(raw != NULL && read_cnt >= 1 && read_cnt == total_cnt);
    SERVER_INFO_100 *srv100 = (SERVER_INFO_100 *)raw;
    int saw_a = 0, saw_z = 0;
    for (DWORD i = 0; i < read_cnt; ++i) {
        if (_wcsicmp(srv100[i].sv100_name, alias_a) == 0) saw_a = 1;
        if (_wcsicmp(srv100[i].sv100_name, alias_z) == 0) saw_z = 1;
    }
    CHECK(!saw_a && saw_z);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* Tight PrefMaxSize -> NERR_BufTooSmall; partial page -> ERROR_MORE_DATA with odd-aligned outputs */
    CHECK(pRxNetServerEnum(NULL, NULL, 100, &raw, 4,
                           &read_cnt, &total_cnt, SV_TYPE_ALL, NULL, alias_a) == NERR_BufTooSmall);
    CHECK(raw == NULL && read_cnt == 0 && total_cnt >= 2);

    BYTE odd_sbuf[sizeof(LPBYTE) + 2];
    BYTE odd_sread[sizeof(DWORD) + 2];
    BYTE odd_stotal[sizeof(DWORD) + 2];
    memset(odd_sbuf, 0xCC, sizeof(odd_sbuf));
    memset(odd_sread, 0x33, sizeof(odd_sread));
    memset(odd_stotal, 0x77, sizeof(odd_stotal));
    CHECK(pRxNetServerEnum(NULL, NULL, 100,
                           (LPBYTE *)(odd_sbuf + 1),
                           48,
                           (LPDWORD)(odd_sread + 1),
                           (LPDWORD)(odd_stotal + 1),
                           SV_TYPE_ALL, NULL, alias_a) == ERROR_MORE_DATA);
    CHECK(odd_sbuf[0] == 0xCC && odd_sbuf[sizeof(odd_sbuf) - 1] == 0xCC);
    CHECK(odd_sread[0] == 0x33 && odd_sread[sizeof(odd_sread) - 1] == 0x33);
    CHECK(odd_stotal[0] == 0x77 && odd_stotal[sizeof(odd_stotal) - 1] == 0x77);
    memcpy(&raw, odd_sbuf + 1, sizeof(raw));
    memcpy(&read_cnt, odd_sread + 1, sizeof(read_cnt));
    memcpy(&total_cnt, odd_stotal + 1, sizeof(total_cnt));
    CHECK(raw != NULL && read_cnt == 1 && total_cnt >= 2);
    CHECK(wcscmp(((SERVER_INFO_100 *)raw)->sv100_name, alias_a) == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    SERVER_TRANSPORT_INFO_0 xti0;
    memset(&xti0, 0, sizeof(xti0));
    xti0.svti0_transportname = xport_name;
    xti0.svti0_transportaddress = nb_addr;
    xti0.svti0_transportaddresslength = sizeof(nb_addr);
    CHECK(pNetServerTransportDel(NULL, 0, (LPBYTE)&xti0) == NERR_Success);
    CHECK(pNetServerAliasDel(NULL, 0, (LPBYTE)&sa_a) == NERR_Success);
    CHECK(pNetServerAliasDel(NULL, 0, (LPBYTE)&sa_z) == NERR_Success);

    CHECK(FreeLibrary(srv) && FreeLibrary(net));
    puts("PASS zero_rxlocal");
    return 0;
}
