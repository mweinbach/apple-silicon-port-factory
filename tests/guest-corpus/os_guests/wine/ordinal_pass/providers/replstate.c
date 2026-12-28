#undef _WIN32_WINNT
#include "check.h"
#include <lmcons.h>
#include <lmerr.h>
#include <lmrepl.h>
#include <stddef.h>

_Static_assert(sizeof(REPL_INFO_0) == 64, "REPL_INFO_0 size");
_Static_assert(offsetof(REPL_INFO_0, rp0_role) == 0, "rp0_role offset");
_Static_assert(offsetof(REPL_INFO_0, rp0_exportpath) == 8, "rp0_exportpath offset");
_Static_assert(offsetof(REPL_INFO_0, rp0_exportlist) == 16, "rp0_exportlist offset");
_Static_assert(offsetof(REPL_INFO_0, rp0_importpath) == 24, "rp0_importpath offset");
_Static_assert(offsetof(REPL_INFO_0, rp0_importlist) == 32, "rp0_importlist offset");
_Static_assert(offsetof(REPL_INFO_0, rp0_logonusername) == 40, "rp0_logonusername offset");
_Static_assert(offsetof(REPL_INFO_0, rp0_interval) == 48, "rp0_interval offset");
_Static_assert(offsetof(REPL_INFO_0, rp0_pulse) == 52, "rp0_pulse offset");
_Static_assert(offsetof(REPL_INFO_0, rp0_guardtime) == 56, "rp0_guardtime offset");
_Static_assert(offsetof(REPL_INFO_0, rp0_random) == 60, "rp0_random offset");

_Static_assert(sizeof(REPL_INFO_1000) == 4, "REPL_INFO_1000 size");
_Static_assert(sizeof(REPL_INFO_1001) == 4, "REPL_INFO_1001 size");
_Static_assert(sizeof(REPL_INFO_1002) == 4, "REPL_INFO_1002 size");
_Static_assert(sizeof(REPL_INFO_1003) == 4, "REPL_INFO_1003 size");

_Static_assert(sizeof(REPL_EDIR_INFO_0) == 8, "REPL_EDIR_INFO_0 size");
_Static_assert(sizeof(REPL_EDIR_INFO_1) == 16, "REPL_EDIR_INFO_1 size");
_Static_assert(offsetof(REPL_EDIR_INFO_1, rped1_integrity) == 8, "rped1_integrity offset");
_Static_assert(offsetof(REPL_EDIR_INFO_1, rped1_extent) == 12, "rped1_extent offset");
_Static_assert(sizeof(REPL_EDIR_INFO_2) == 24, "REPL_EDIR_INFO_2 size");
_Static_assert(offsetof(REPL_EDIR_INFO_2, rped2_lockcount) == 16, "rped2_lockcount offset");
_Static_assert(offsetof(REPL_EDIR_INFO_2, rped2_locktime) == 20, "rped2_locktime offset");
_Static_assert(sizeof(REPL_EDIR_INFO_1000) == 4, "REPL_EDIR_INFO_1000 size");
_Static_assert(sizeof(REPL_EDIR_INFO_1001) == 4, "REPL_EDIR_INFO_1001 size");

_Static_assert(sizeof(REPL_IDIR_INFO_0) == 8, "REPL_IDIR_INFO_0 size");
_Static_assert(sizeof(REPL_IDIR_INFO_1) == 40, "REPL_IDIR_INFO_1 size");
_Static_assert(offsetof(REPL_IDIR_INFO_1, rpid1_state) == 8, "rpid1_state offset");
_Static_assert(offsetof(REPL_IDIR_INFO_1, rpid1_mastername) == 16, "rpid1_mastername offset");
_Static_assert(offsetof(REPL_IDIR_INFO_1, rpid1_last_update_time) == 24, "rpid1_last_update_time offset");
_Static_assert(offsetof(REPL_IDIR_INFO_1, rpid1_lockcount) == 28, "rpid1_lockcount offset");
_Static_assert(offsetof(REPL_IDIR_INFO_1, rpid1_locktime) == 32, "rpid1_locktime offset");

typedef NET_API_STATUS (WINAPI *repl_get_info_fn)(LPCWSTR, DWORD, LPBYTE *);
typedef NET_API_STATUS (WINAPI *repl_set_info_fn)(LPCWSTR, DWORD, const LPBYTE, LPDWORD);
typedef NET_API_STATUS (WINAPI *repl_dir_add_fn)(LPCWSTR, DWORD, const LPBYTE, LPDWORD);
typedef NET_API_STATUS (WINAPI *repl_dir_del_fn)(LPCWSTR, LPCWSTR);
typedef NET_API_STATUS (WINAPI *repl_dir_enum_fn)(LPCWSTR, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD, LPDWORD);
typedef NET_API_STATUS (WINAPI *repl_dir_get_fn)(LPCWSTR, LPCWSTR, DWORD, LPBYTE *);
typedef NET_API_STATUS (WINAPI *repl_edir_set_fn)(LPCWSTR, LPCWSTR, DWORD, const LPBYTE, LPDWORD);
typedef NET_API_STATUS (WINAPI *repl_dir_lock_fn)(LPCWSTR, LPCWSTR);
typedef NET_API_STATUS (WINAPI *repl_dir_unlock_fn)(LPCWSTR, LPCWSTR, DWORD);
typedef NET_API_STATUS (WINAPI *buf_free_fn)(LPVOID);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE net = LoadLibraryW(L"netapi32.dll");
    CHECK(net != NULL);

    GET(net, buf_free_fn, net_free, NetApiBufferFree);
    GET(net, repl_get_info_fn, repl_get, NetReplGetInfo);
    GET(net, repl_set_info_fn, repl_set, NetReplSetInfo);
    GET(net, repl_dir_add_fn, edir_add, NetReplExportDirAdd);
    GET(net, repl_dir_del_fn, edir_del, NetReplExportDirDel);
    GET(net, repl_dir_enum_fn, edir_enum, NetReplExportDirEnum);
    GET(net, repl_dir_get_fn, edir_get, NetReplExportDirGetInfo);
    GET(net, repl_edir_set_fn, edir_set, NetReplExportDirSetInfo);
    GET(net, repl_dir_lock_fn, edir_lock, NetReplExportDirLock);
    GET(net, repl_dir_unlock_fn, edir_unlock, NetReplExportDirUnlock);
    GET(net, repl_dir_add_fn, idir_add, NetReplImportDirAdd);
    GET(net, repl_dir_del_fn, idir_del, NetReplImportDirDel);
    GET(net, repl_dir_enum_fn, idir_enum, NetReplImportDirEnum);
    GET(net, repl_dir_get_fn, idir_get, NetReplImportDirGetInfo);
    GET(net, repl_dir_lock_fn, idir_lock, NetReplImportDirLock);
    GET(net, repl_dir_unlock_fn, idir_unlock, NetReplImportDirUnlock);

    /* 1. Global configuration: defaults, negative checks, unaligned atomic SetInfo, sub-levels */
    LPBYTE buf = (LPBYTE)(uintptr_t)0x1;
    CHECK(repl_get(NULL, 1, &buf) == ERROR_INVALID_LEVEL);
    CHECK(buf == NULL);
    CHECK(repl_get(L"\\\\remote-node", 0, &buf) == NERR_InvalidComputer);
    CHECK(buf == NULL);
    CHECK(repl_get(NULL, 0, NULL) == ERROR_INVALID_PARAMETER);

    CHECK(repl_get(NULL, 0, &buf) == NERR_Success);
    CHECK(buf != NULL);
    REPL_INFO_0 *init0 = (REPL_INFO_0 *)buf;
    CHECK(init0->rp0_role == REPL_ROLE_IMPORT);
    CHECK(init0->rp0_interval == 5 && init0->rp0_pulse == 3);
    CHECK(init0->rp0_guardtime == 2 && init0->rp0_random == 60);
    CHECK(init0->rp0_exportpath && init0->rp0_importpath);
    CHECK(net_free(buf) == NERR_Success);

    WCHAR exp_path[] = L"C:\\GuestRepl\\Export";
    WCHAR exp_list[] = L"NODEA;NODEB";
    WCHAR imp_path[] = L"C:\\GuestRepl\\Import";
    WCHAR imp_list[] = L"MASTERA";
    WCHAR logon_user[] = L"guest_repl";

    REPL_INFO_0 cfg;
    cfg.rp0_role = REPL_ROLE_BOTH;
    cfg.rp0_exportpath = exp_path;
    cfg.rp0_exportlist = exp_list;
    cfg.rp0_importpath = imp_path;
    cfg.rp0_importlist = imp_list;
    cfg.rp0_logonusername = logon_user;
    cfg.rp0_interval = 10;
    cfg.rp0_pulse = 4;
    cfg.rp0_guardtime = 6; /* invalid: exceeds interval / 2 */
    cfg.rp0_random = 45;

    BYTE odd_cfg[sizeof(REPL_INFO_0) + 2];
    odd_cfg[0] = 0xAA;
    odd_cfg[sizeof(odd_cfg) - 1] = 0xAA;
    memcpy(odd_cfg + 1, &cfg, sizeof(cfg));

    DWORD parm = 0x12345678u;
    CHECK(repl_set(NULL, 0, odd_cfg + 1, &parm) == ERROR_INVALID_PARAMETER);
    CHECK(parm == 9u);
    CHECK(odd_cfg[0] == 0xAA && odd_cfg[sizeof(odd_cfg) - 1] == 0xAA);

    /* Ensure failed write did not mutate stored role */
    CHECK(repl_get(NULL, 0, &buf) == NERR_Success);
    CHECK(((REPL_INFO_0 *)buf)->rp0_role == REPL_ROLE_IMPORT);
    CHECK(net_free(buf) == NERR_Success);

    cfg.rp0_guardtime = 4;
    memcpy(odd_cfg + 1, &cfg, sizeof(cfg));
    parm = 0x99999999u;
    CHECK(repl_set(NULL, 55, odd_cfg + 1, &parm) == ERROR_INVALID_LEVEL);
    CHECK(parm == 0x99999999u);
    CHECK(repl_set(L"\\\\remote-node", 0, odd_cfg + 1, &parm) == NERR_InvalidComputer);
    CHECK(parm == 0x99999999u);
    CHECK(repl_set(NULL, 0, odd_cfg + 1, &parm) == NERR_Success);
    CHECK(parm == 0x99999999u);

    /* Mutate caller buffer after commit to prove deep copy */
    exp_path[0] = L'Z';

    REPL_INFO_1000 set_iv = { 6 }; /* invalid because guardtime is 4 > 6/2 */
    CHECK(repl_set(NULL, REPL_INTERVAL_INFOLEVEL, (LPBYTE)&set_iv, &parm) == ERROR_INVALID_PARAMETER);
    CHECK(parm == 7u);
    set_iv.rp1000_interval = 12;
    CHECK(repl_set(NULL, REPL_INTERVAL_INFOLEVEL, (LPBYTE)&set_iv, &parm) == NERR_Success);

    REPL_INFO_1001 set_pulse = { 11 };
    CHECK(repl_set(NULL, REPL_PULSE_INFOLEVEL, (LPBYTE)&set_pulse, &parm) == ERROR_INVALID_PARAMETER);
    CHECK(parm == 8u);
    set_pulse.rp1001_pulse = 6;
    CHECK(repl_set(NULL, REPL_PULSE_INFOLEVEL, (LPBYTE)&set_pulse, NULL) == NERR_Success);

    REPL_INFO_1002 set_gt = { 7 };
    CHECK(repl_set(NULL, REPL_GUARDTIME_INFOLEVEL, (LPBYTE)&set_gt, &parm) == ERROR_INVALID_PARAMETER);
    CHECK(parm == 9u);
    set_gt.rp1002_guardtime = 3;
    CHECK(repl_set(NULL, REPL_GUARDTIME_INFOLEVEL, (LPBYTE)&set_gt, NULL) == NERR_Success);

    REPL_INFO_1003 set_rnd = { 121 };
    CHECK(repl_set(NULL, REPL_RANDOM_INFOLEVEL, (LPBYTE)&set_rnd, &parm) == ERROR_INVALID_PARAMETER);
    CHECK(parm == 10u);
    set_rnd.rp1003_random = 75;
    CHECK(repl_set(NULL, REPL_RANDOM_INFOLEVEL, (LPBYTE)&set_rnd, NULL) == NERR_Success);

    CHECK(repl_get(NULL, 0, &buf) == NERR_Success);
    REPL_INFO_0 *got0 = (REPL_INFO_0 *)buf;
    CHECK(got0->rp0_role == REPL_ROLE_BOTH);
    CHECK(wcscmp(got0->rp0_exportpath, L"C:\\GuestRepl\\Export") == 0);
    CHECK(wcscmp(got0->rp0_exportlist, L"NODEA;NODEB") == 0);
    CHECK(wcscmp(got0->rp0_importpath, L"C:\\GuestRepl\\Import") == 0);
    CHECK(wcscmp(got0->rp0_importlist, L"MASTERA") == 0);
    CHECK(wcscmp(got0->rp0_logonusername, L"guest_repl") == 0);
    CHECK(got0->rp0_interval == 12 && got0->rp0_pulse == 6);
    CHECK(got0->rp0_guardtime == 3 && got0->rp0_random == 75);
    CHECK(net_free(buf) == NERR_Success);

    /* 2. Export directories: Add, duplicate, SetInfo, Lock/Unlock, Enum paging, Del */
    WCHAR e1_name[] = L"Scripts";
    WCHAR e1_upper[] = L"SCRIPTS";
    WCHAR e2_name[] = L"Policies";
    WCHAR bad_dir[] = L"nested\\bad";

    REPL_EDIR_INFO_1 e_add;
    e_add.rped1_dirname = bad_dir;
    e_add.rped1_integrity = REPL_INTEGRITY_FILE;
    e_add.rped1_extent = REPL_EXTENT_TREE;
    CHECK(edir_add(NULL, 0, (LPBYTE)&e_add, &parm) == ERROR_INVALID_LEVEL);
    CHECK(edir_add(NULL, 1, (LPBYTE)&e_add, &parm) == ERROR_INVALID_PARAMETER);
    CHECK(parm == 1u);

    e_add.rped1_dirname = e1_name;
    e_add.rped1_integrity = 3;
    CHECK(edir_add(NULL, 1, (LPBYTE)&e_add, &parm) == ERROR_INVALID_PARAMETER);
    CHECK(parm == 2u);

    e_add.rped1_integrity = REPL_INTEGRITY_FILE;
    e_add.rped1_extent = 0;
    CHECK(edir_add(NULL, 1, (LPBYTE)&e_add, &parm) == ERROR_INVALID_PARAMETER);
    CHECK(parm == 3u);

    e_add.rped1_extent = REPL_EXTENT_TREE;
    BYTE odd_edir[sizeof(REPL_EDIR_INFO_1) + 2];
    memcpy(odd_edir + 1, &e_add, sizeof(e_add));
    CHECK(edir_add(NULL, 1, odd_edir + 1, &parm) == NERR_Success);

    e_add.rped1_dirname = e1_upper;
    CHECK(edir_add(NULL, 1, (LPBYTE)&e_add, &parm) == ERROR_ALREADY_EXISTS);

    e_add.rped1_dirname = e2_name;
    e_add.rped1_integrity = REPL_INTEGRITY_TREE;
    e_add.rped1_extent = REPL_EXTENT_FILE;
    CHECK(edir_add(NULL, 1, (LPBYTE)&e_add, NULL) == NERR_Success);

    CHECK(edir_unlock(NULL, e1_name, REPL_UNLOCK_NOFORCE) == ERROR_NOT_LOCKED);
    CHECK(edir_unlock(NULL, e1_name, 7) == ERROR_INVALID_PARAMETER);
    CHECK(edir_lock(NULL, L"NoSuchDir") == NERR_UnknownDevDir);
    CHECK(edir_lock(NULL, e1_upper) == NERR_Success);
    CHECK(edir_lock(NULL, e1_name) == NERR_Success);

    REPL_EDIR_INFO_1000 set_int = { REPL_INTEGRITY_TREE };
    REPL_EDIR_INFO_1001 set_ext = { REPL_EXTENT_FILE };
    CHECK(edir_set(NULL, e1_name, 0, (LPBYTE)&set_int, &parm) == ERROR_INVALID_LEVEL);
    CHECK(edir_set(NULL, e1_name, REPL_EXPORT_INTEGRITY_INFOLEVEL, (LPBYTE)&set_int, &parm) == NERR_Success);
    CHECK(edir_set(NULL, e1_name, REPL_EXPORT_EXTENT_INFOLEVEL, (LPBYTE)&set_ext, &parm) == NERR_Success);

    CHECK(edir_get(NULL, e1_name, 2, &buf) == NERR_Success);
    REPL_EDIR_INFO_2 *eg2 = (REPL_EDIR_INFO_2 *)buf;
    CHECK(wcscmp(eg2->rped2_dirname, L"Scripts") == 0);
    CHECK(eg2->rped2_integrity == REPL_INTEGRITY_TREE);
    CHECK(eg2->rped2_extent == REPL_EXTENT_FILE);
    CHECK(eg2->rped2_lockcount == 2u);
    CHECK(eg2->rped2_locktime != 0u);
    DWORD first_lock_time = eg2->rped2_locktime;
    CHECK(net_free(buf) == NERR_Success);

    CHECK(edir_unlock(NULL, e1_name, REPL_UNLOCK_NOFORCE) == NERR_Success);
    CHECK(edir_get(NULL, e1_name, 2, &buf) == NERR_Success);
    CHECK(((REPL_EDIR_INFO_2 *)buf)->rped2_lockcount == 1u);
    CHECK(((REPL_EDIR_INFO_2 *)buf)->rped2_locktime == first_lock_time);
    CHECK(net_free(buf) == NERR_Success);

    CHECK(edir_lock(NULL, e1_name) == NERR_Success);
    CHECK(edir_unlock(NULL, e1_name, REPL_UNLOCK_FORCE) == NERR_Success);
    CHECK(edir_get(NULL, e1_name, 2, &buf) == NERR_Success);
    CHECK(((REPL_EDIR_INFO_2 *)buf)->rped2_lockcount == 0u);
    CHECK(((REPL_EDIR_INFO_2 *)buf)->rped2_locktime == 0u);
    CHECK(net_free(buf) == NERR_Success);

    DWORD entries = 99, total = 99, resume = 0;
    CHECK(edir_enum(NULL, 3, &buf, MAX_PREFERRED_LENGTH, &entries, &total, &resume) == ERROR_INVALID_LEVEL);
    CHECK(edir_enum(NULL, 2, &buf, 1, &entries, &total, &resume) == ERROR_MORE_DATA);
    CHECK(buf == NULL && entries == 0u && total == 2u && resume == 0u);

    DWORD one_export = (DWORD)(sizeof(REPL_EDIR_INFO_2) + (wcslen(e1_name) + 1) * sizeof(WCHAR));
    CHECK(edir_enum(NULL, 2, &buf, one_export, &entries, &total, &resume) == ERROR_MORE_DATA);
    CHECK(buf != NULL && entries == 1u && total == 2u && resume == 1u);
    CHECK(wcscmp(((REPL_EDIR_INFO_2 *)buf)->rped2_dirname, L"Scripts") == 0);
    CHECK(net_free(buf) == NERR_Success);

    CHECK(edir_enum(NULL, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, &resume) == NERR_Success);
    CHECK(buf != NULL && entries == 1u && total == 1u && resume == 0u);
    CHECK(wcscmp(((REPL_EDIR_INFO_0 *)buf)->rped0_dirname, L"Policies") == 0);
    CHECK(net_free(buf) == NERR_Success);

    CHECK(edir_del(NULL, e1_upper) == NERR_Success);
    CHECK(edir_del(NULL, e1_name) == NERR_UnknownDevDir);
    CHECK(edir_del(NULL, e2_name) == NERR_Success);

    /* 3. Import directories: never claim replication, lock/unlock, enum, del */
    WCHAR i1_name[] = L"LoginScripts";
    WCHAR i2_name[] = L"Netlogon";

    REPL_IDIR_INFO_0 i_add;
    i_add.rpid0_dirname = i1_name;
    CHECK(idir_add(NULL, 1, (LPBYTE)&i_add, &parm) == ERROR_INVALID_LEVEL);

    BYTE odd_idir[sizeof(REPL_IDIR_INFO_0) + 2];
    memcpy(odd_idir + 1, &i_add, sizeof(i_add));
    CHECK(idir_add(NULL, 0, odd_idir + 1, &parm) == NERR_Success);
    CHECK(idir_add(NULL, 0, odd_idir + 1, &parm) == ERROR_ALREADY_EXISTS);

    i_add.rpid0_dirname = i2_name;
    CHECK(idir_add(NULL, 0, (LPBYTE)&i_add, NULL) == NERR_Success);

    CHECK(idir_unlock(NULL, i1_name, REPL_UNLOCK_NOFORCE) == ERROR_NOT_LOCKED);
    CHECK(idir_lock(NULL, i1_name) == NERR_Success);
    CHECK(idir_lock(NULL, i1_name) == NERR_Success);

    CHECK(idir_get(NULL, i1_name, 2, &buf) == ERROR_INVALID_LEVEL);
    CHECK(idir_get(NULL, i1_name, 1, &buf) == NERR_Success);
    REPL_IDIR_INFO_1 *ig1 = (REPL_IDIR_INFO_1 *)buf;
    CHECK(wcscmp(ig1->rpid1_dirname, L"LoginScripts") == 0);
    CHECK(ig1->rpid1_state == REPL_STATE_NEVER_REPLICATED);
    CHECK(ig1->rpid1_state != REPL_STATE_OK);
    CHECK(ig1->rpid1_mastername == NULL);
    CHECK(ig1->rpid1_last_update_time == 0u);
    CHECK(ig1->rpid1_lockcount == 2u);
    CHECK(ig1->rpid1_locktime != 0u);
    CHECK(net_free(buf) == NERR_Success);

    CHECK(idir_unlock(NULL, i1_name, REPL_UNLOCK_FORCE) == NERR_Success);

    resume = 0;
    CHECK(idir_enum(NULL, 1, &buf, MAX_PREFERRED_LENGTH, &entries, &total, &resume) == NERR_Success);
    CHECK(buf != NULL && entries == 2u && total == 2u && resume == 0u);
    REPL_IDIR_INFO_1 *rows = (REPL_IDIR_INFO_1 *)buf;
    for (DWORD i = 0; i < entries; ++i) {
        CHECK(rows[i].rpid1_state == REPL_STATE_NEVER_REPLICATED);
        CHECK(rows[i].rpid1_mastername == NULL);
        CHECK(rows[i].rpid1_last_update_time == 0u);
        CHECK(rows[i].rpid1_lockcount == 0u);
        CHECK(rows[i].rpid1_locktime == 0u);
    }
    CHECK(net_free(buf) == NERR_Success);

    CHECK(idir_del(NULL, i1_name) == NERR_Success);
    CHECK(idir_del(NULL, i1_name) == NERR_UnknownDevDir);
    CHECK(idir_get(NULL, i1_name, 0, &buf) == NERR_UnknownDevDir);
    CHECK(buf == NULL);
    CHECK(idir_del(NULL, i2_name) == NERR_Success);

    puts("PASS replstate");
    return 0;
}
