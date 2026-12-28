#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *priv_copy_fn)(LPCWSTR,LPCWSTR,LPVOID,LPVOID,LPBOOL,DWORD);
typedef BOOL (WINAPI *valid_rel_sd_fn)(PSECURITY_DESCRIPTOR,ULONG,SECURITY_INFORMATION);
typedef BOOL (WINAPI *make_abs_sd2_fn)(PSECURITY_DESCRIPTOR,LPDWORD);
typedef BOOL (WINAPI *ac_result_list_fn)(
    PSECURITY_DESCRIPTOR,PSID,HANDLE,DWORD,POBJECT_TYPE_LIST,DWORD,
    PGENERIC_MAPPING,PPRIVILEGE_SET,LPDWORD,LPDWORD,LPDWORD);
typedef BOOL (WINAPI *ac_audit_fn)(
    LPCWSTR,LPVOID,LPCWSTR,LPCWSTR,PSECURITY_DESCRIPTOR,PSID,DWORD,DWORD,DWORD,
    POBJECT_TYPE_LIST,DWORD,PGENERIC_MAPPING,BOOL,LPDWORD,LPBOOL,LPBOOL);
typedef BOOL (WINAPI *ac_list_audit_fn)(
    LPCWSTR,LPVOID,LPCWSTR,LPCWSTR,PSECURITY_DESCRIPTOR,PSID,DWORD,DWORD,DWORD,
    POBJECT_TYPE_LIST,DWORD,PGENERIC_MAPPING,BOOL,LPDWORD,LPDWORD,LPBOOL);
typedef BOOL (WINAPI *ac_list_audit_handle_fn)(
    LPCWSTR,LPVOID,HANDLE,LPCWSTR,LPCWSTR,PSECURITY_DESCRIPTOR,PSID,DWORD,DWORD,DWORD,
    POBJECT_TYPE_LIST,DWORD,PGENERIC_MAPPING,BOOL,LPDWORD,LPDWORD,LPBOOL);
typedef BOOL (WINAPI *ui_lang_info_fn)(DWORD,LPCWSTR,LPWSTR,PDWORD,PDWORD);
typedef int  (WINAPI *load_str_ex_fn)(HINSTANCE,UINT,LPWSTR,int,WORD);
typedef BOOL (WINAPI *load_str_ref_fn)(DWORD,LPCWSTR,LPCWSTR,LPWSTR,ULONG,LPCWSTR,PULONG);
typedef BOOL (WINAPI *pipe_attr_fn)(HANDLE,DWORD,LPCSTR,PVOID,SIZE_T *);

typedef BOOL (WINAPI *init_sd_fn)(PSECURITY_DESCRIPTOR,DWORD);
typedef BOOL (WINAPI *set_sd_sid_fn)(PSECURITY_DESCRIPTOR,PSID,BOOL);
typedef BOOL (WINAPI *set_sd_dacl_fn)(PSECURITY_DESCRIPTOR,BOOL,PACL,BOOL);
typedef BOOL (WINAPI *make_rel_sd_fn)(PSECURITY_DESCRIPTOR,PSECURITY_DESCRIPTOR,LPDWORD);
typedef BOOL (WINAPI *valid_sd_fn)(PSECURITY_DESCRIPTOR);
typedef BOOL (WINAPI *dup_tok_ex_fn)(HANDLE,DWORD,LPSECURITY_ATTRIBUTES,DWORD,DWORD,PHANDLE);
typedef BOOL (WINAPI *imp_user_fn)(HANDLE);
typedef BOOL (WINAPI *revert_fn)(void);
typedef HANDLE (WINAPI *begin_res_fn)(LPCWSTR,BOOL);
typedef BOOL (WINAPI *update_res_fn)(HANDLE,LPCWSTR,LPCWSTR,WORD,LPVOID,DWORD);
typedef BOOL (WINAPI *end_res_fn)(HANDLE,BOOL);

static void put16(BYTE *p, WORD w) { memcpy(p, &w, 2); }
static void put32(BYTE *p, DWORD d) { memcpy(p, &d, 4); }

static LPCWSTR path_leaf(LPCWSTR p) {
    LPCWSTR leaf = p;
    for (; *p; p++) if (*p == L'\\' || *p == L'/') leaf = p + 1;
    return leaf;
}

static DWORD build_str_block(BYTE *out, int slot, LPCWSTR text) {
    DWORD off = 0;
    size_t len = wcslen(text);
    for (int i = 0; i < 16; i++) {
        if (i == slot) {
            put16(out + off, (WORD)len); off += 2;
            memcpy(out + off, text, len * 2); off += (DWORD)(len * 2);
        } else {
            put16(out + off, 0); off += 2;
        }
    }
    return off;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE k = LoadLibraryA("kernel32.dll");
    HMODULE kb = LoadLibraryA("kernelbase.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k && kb && adv);

    priv_copy_fn priv_copy_k = (priv_copy_fn)(void *)GetProcAddress(k, "PrivCopyFileExW");
    priv_copy_fn priv_copy_kb = (priv_copy_fn)(void *)GetProcAddress(kb, "PrivCopyFileExW");
    valid_rel_sd_fn valid_rel_sd = (valid_rel_sd_fn)(void *)GetProcAddress(kb, "IsValidRelativeSecurityDescriptor");
    make_abs_sd2_fn make_abs_sd2 = (make_abs_sd2_fn)(void *)GetProcAddress(kb, "MakeAbsoluteSD2");
    ac_result_list_fn ac_list = (ac_result_list_fn)(void *)GetProcAddress(kb, "AccessCheckByTypeResultList");
    ac_audit_fn ac_audit = (ac_audit_fn)(void *)GetProcAddress(kb, "AccessCheckByTypeAndAuditAlarmW");
    ac_list_audit_fn ac_list_audit = (ac_list_audit_fn)(void *)GetProcAddress(kb, "AccessCheckByTypeResultListAndAuditAlarmW");
    ac_list_audit_handle_fn ac_list_audit_h = (ac_list_audit_handle_fn)(void *)GetProcAddress(kb, "AccessCheckByTypeResultListAndAuditAlarmByHandleW");
    ui_lang_info_fn ui_lang_info = (ui_lang_info_fn)(void *)GetProcAddress(kb, "GetUILanguageInfo");
    load_str_ex_fn load_str_ex = (load_str_ex_fn)(void *)GetProcAddress(kb, "LoadStringBaseExW");
    load_str_ref_fn load_str_ref = (load_str_ref_fn)(void *)GetProcAddress(kb, "LoadStringByReference");
    pipe_attr_fn pipe_attr = (pipe_attr_fn)(void *)GetProcAddress(kb, "GetNamedPipeAttribute");
    /* Separate synthetic PEs own separate entry thunks. Native tests
       check provider identity. Exercise both guest entry points below. */
    CHECK(priv_copy_k && priv_copy_kb);
    CHECK(valid_rel_sd && make_abs_sd2 && ac_list && ac_audit && ac_list_audit && ac_list_audit_h);
    CHECK(ui_lang_info && load_str_ex && load_str_ref && pipe_attr);

    init_sd_fn init_sd = (init_sd_fn)(void *)GetProcAddress(kb, "InitializeSecurityDescriptor");
    set_sd_sid_fn set_owner = (set_sd_sid_fn)(void *)GetProcAddress(kb, "SetSecurityDescriptorOwner");
    set_sd_sid_fn set_group = (set_sd_sid_fn)(void *)GetProcAddress(kb, "SetSecurityDescriptorGroup");
    set_sd_dacl_fn set_dacl = (set_sd_dacl_fn)(void *)GetProcAddress(kb, "SetSecurityDescriptorDacl");
    make_rel_sd_fn make_rel_sd = (make_rel_sd_fn)(void *)GetProcAddress(kb, "MakeSelfRelativeSD");
    valid_sd_fn valid_sd = (valid_sd_fn)(void *)GetProcAddress(kb, "IsValidSecurityDescriptor");
    dup_tok_ex_fn dup_tok_ex = (dup_tok_ex_fn)(void *)GetProcAddress(adv, "DuplicateTokenEx");
    imp_user_fn imp_user = (imp_user_fn)(void *)GetProcAddress(adv, "ImpersonateLoggedOnUser");
    revert_fn revert = (revert_fn)(void *)GetProcAddress(adv, "RevertToSelf");
    begin_res_fn begin_res = (begin_res_fn)(void *)GetProcAddress(k, "BeginUpdateResourceW");
    update_res_fn update_res = (update_res_fn)(void *)GetProcAddress(k, "UpdateResourceW");
    end_res_fn end_res = (end_res_fn)(void *)GetProcAddress(k, "EndUpdateResourceW");
    CHECK(init_sd && set_owner && set_group && set_dacl && make_rel_sd && valid_sd);
    CHECK(dup_tok_ex && imp_user && revert && begin_res && update_res && end_res);

    /* 1. PrivCopyFileExW */
    WCHAR dir[MAX_PATH], src[MAX_PATH], dst[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir) && GetTempFileNameW(dir, L"pcp", 0, src));
    CHECK(GetTempFileNameW(dir, L"pcd", 0, dst) && DeleteFileW(dst));
    HANDLE f = CreateFileW(src, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD io = 0;
    CHECK(f != INVALID_HANDLE_VALUE && WriteFile(f, "privcopy-ok", 11, &io, NULL) && io == 11 && CloseHandle(f));
    CHECK(!priv_copy_k(src, dst, NULL, NULL, NULL, 0x20) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(priv_copy_kb(src, dst, NULL, NULL, NULL, 1));
    CHECK(!priv_copy_k(src, dst, NULL, NULL, NULL, 1) && GetLastError() == ERROR_FILE_EXISTS);
    char check_buf[16] = {0};
    f = CreateFileW(dst, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(f != INVALID_HANDLE_VALUE && ReadFile(f, check_buf, 11, &io, NULL) && io == 11 && CloseHandle(f));
    CHECK(memcmp(check_buf, "privcopy-ok", 11) == 0);
    CHECK(DeleteFileW(src) && DeleteFileW(dst));

    /* 2. IsValidRelativeSecurityDescriptor + MakeAbsoluteSD2 */
    BYTE everyone[12] = {1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0};
    GUID g_root = {1, 0, 0, {1, 0, 0, 0, 0, 0, 0, 1}};
    GUID g_allow = {2, 0, 0, {2, 0, 0, 0, 0, 0, 0, 2}};
    GUID g_deny = {3, 0, 0, {3, 0, 0, 0, 0, 0, 0, 3}};
    BYTE acl[128] = {0};
    acl[0] = 4; put16(acl + 2, 8 + 40 + 40); put16(acl + 4, 2);
    /* ACE 0: ACCESS_DENIED_OBJECT_ACE (type 6) on g_deny for Everyone, mask 0x10 */
    acl[8] = 6; put16(acl + 10, 40); put32(acl + 12, 0x10); put32(acl + 16, 1);
    memcpy(acl + 20, &g_deny, 16); memcpy(acl + 36, everyone, 12);
    /* ACE 1: ACCESS_ALLOWED_OBJECT_ACE (type 5) on g_root for Everyone, mask 0x10 */
    acl[48] = 5; put16(acl + 50, 40); put32(acl + 52, 0x10); put32(acl + 56, 1);
    memcpy(acl + 60, &g_root, 16); memcpy(acl + 76, everyone, 12);

    BYTE abs_sd[64] = {0};
    CHECK(init_sd(abs_sd, 1));
    CHECK(set_owner(abs_sd, everyone, FALSE));
    CHECK(set_group(abs_sd, everyone, FALSE));
    CHECK(set_dacl(abs_sd, TRUE, (PACL)acl, FALSE));
    DWORD rel_len = 0;
    CHECK(!make_rel_sd(abs_sd, NULL, &rel_len) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    BYTE sd_buf[256] = {0};
    CHECK(rel_len + 20 <= sizeof(sd_buf));
    CHECK(make_rel_sd(abs_sd, sd_buf, &rel_len));
    CHECK(valid_rel_sd(sd_buf, rel_len, 3));
    CHECK(!valid_rel_sd(sd_buf, rel_len - 1, 0) && GetLastError() == 1338);

    BYTE inplace[256] = {0};
    memcpy(inplace, sd_buf, rel_len);
    DWORD sz = rel_len;
    CHECK(!make_abs_sd2(inplace, &sz) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && sz == rel_len + 20);
    CHECK(make_abs_sd2(inplace, &sz) && valid_sd(inplace));
    CHECK(!valid_rel_sd(inplace, sz, 0));
    CHECK(!make_abs_sd2(inplace, &sz) && GetLastError() == 1361);

    /* 3. AccessCheckByTypeResultList + AuditAlarmW (16/17 Win64 args) */
    HANDLE tok = NULL, process_token = NULL;
    typedef BOOL (WINAPI *open_token_fn)(HANDLE,DWORD,PHANDLE);
    open_token_fn open_token = (void *)GetProcAddress(adv, "OpenProcessToken");
    CHECK(open_token && open_token(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY, &process_token));
    CHECK(dup_tok_ex(process_token, TOKEN_IMPERSONATE | TOKEN_QUERY, NULL, 2, 2, &tok) && tok);
    CHECK(CloseHandle(process_token));
    OBJECT_TYPE_LIST otl[3] = {
        {0, 0, &g_root},
        {1, 0, &g_allow},
        {1, 0, &g_deny},
    };
    GENERIC_MAPPING gm = {1, 2, 4, 7};
    BYTE priv[20] = {0};
    DWORD priv_len = sizeof(priv);
    DWORD granted[3] = {9, 9, 9}, statuses[3] = {9, 9, 9};
    CHECK(ac_list(sd_buf, NULL, tok, 0x10, otl, 3, &gm, (PPRIVILEGE_SET)priv, &priv_len, granted, statuses));
    CHECK(granted[0] == 0 && statuses[0] == ERROR_ACCESS_DENIED);
    CHECK(granted[1] == 0x10 && statuses[1] == ERROR_SUCCESS);
    CHECK(granted[2] == 0 && statuses[2] == ERROR_ACCESS_DENIED);

    BOOL on_close = 77;
    DWORD g1 = 88, s1 = 99;
    /* Only the seventeenth argument changes. Its address must come from
       the guest frame, even when the host forwards just sixteen slots. */
    CHECK(!ac_list_audit_h(L"Sub", NULL, tok, L"Obj", L"Item", sd_buf, NULL, 0x10, 0, 0,
        otl, 3, &gm, FALSE, granted, statuses, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!ac_list_audit_h(L"Sub", NULL, tok, L"Obj", L"Item", sd_buf, NULL, 0x10, 0, 0,
        otl, 3, &gm, FALSE, granted, statuses, (LPBOOL)(ULONG_PTR)1) && GetLastError() == ERROR_NOACCESS);
    CHECK(!ac_list_audit_h(L"Sub", NULL, tok, L"Obj", L"Item", sd_buf, NULL, 0x10, 0, 0,
        otl, 3, &gm, FALSE, granted, statuses, &on_close) && GetLastError() == ERROR_PRIVILEGE_NOT_HELD);
    CHECK(on_close == 77 && granted[1] == 0x10 && statuses[2] == ERROR_ACCESS_DENIED);
    CHECK(!ac_list_audit_h(L"Sub", NULL, tok, L"Obj", NULL, sd_buf, NULL, 0x10, 0, 1,
        otl, 3, &gm, FALSE, granted, statuses, &on_close) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!ac_audit(L"Sub", NULL, L"Obj", L"Item", sd_buf, NULL, 0x10, 0, 0,
        NULL, 0, &gm, FALSE, &g1, (LPBOOL)&s1, &on_close) && GetLastError() == 1309);
    CHECK(imp_user(tok));
    BOOL audit_ok = ac_list_audit(L"Sub", NULL, L"Obj", L"Item", sd_buf, NULL, 0x10, 0, 0,
        otl, 3, &gm, FALSE, granted, statuses, &on_close);
    DWORD audit_err = GetLastError();
    CHECK(revert());
    CHECK(!audit_ok && audit_err == ERROR_PRIVILEGE_NOT_HELD);
    CHECK(CloseHandle(tok));

    /* 4. GetUILanguageInfo */
    WCHAR en_msz[] = L"en-US\0";
    WCHAR id_msz[] = L"0409\0";
    WCHAR fb[4] = {1, 1, 1, 1};
    DWORD fb_len = 0, attrs = 0;
    CHECK(ui_lang_info(8, en_msz, NULL, &fb_len, &attrs) && fb_len == 2 && attrs == 0x61);
    fb_len = 4;
    CHECK(ui_lang_info(4, id_msz, fb, &fb_len, &attrs) && fb_len == 2 && fb[0] == 0 && fb[1] == 0);
    CHECK(!ui_lang_info(12, en_msz, NULL, NULL, &attrs) && GetLastError() == ERROR_INVALID_FLAGS);

    /* 5. LoadStringBaseExW + LoadStringByReference */
    BYTE pe[1024] = {0};
    pe[0] = 'M'; pe[1] = 'Z';
    /* Leave a DOS stub between IMAGE_DOS_HEADER and IMAGE_NT_HEADERS64. */
    put32(pe + 60, 0x80);
    BYTE *headers = pe + 0x80;
    headers[0] = 'P'; headers[1] = 'E';
    put16(headers + 4, 0x8664); put16(headers + 6, 1);
    put16(headers + 20, 240); put16(headers + 22, 0x2002); put16(headers + 24, 0x20b);
    put32(headers + 32, 512); put32(headers + 56, 4096); put32(headers + 60, 512);
    put32(headers + 80, 8192); put32(headers + 84, 512); put32(headers + 132, 16);
    BYTE *section = headers + 264;
    memcpy(section, ".data", 5); put32(section + 8, 512); put32(section + 12, 4096);
    put32(section + 16, 512); put32(section + 20, 512); put32(section + 36, 0x40000040);
    WCHAR pe_path[MAX_PATH];
    CHECK(GetTempFileNameW(dir, L"mui", 0, pe_path));
    f = CreateFileW(pe_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(f != INVALID_HANDLE_VALUE && WriteFile(f, pe, sizeof(pe), &io, NULL) && io == sizeof(pe) && CloseHandle(f));
    BYTE en_blk[64] = {0}, fr_blk[64] = {0};
    DWORD en_sz = build_str_block(en_blk, 1, L"Hello");
    DWORD fr_sz = build_str_block(fr_blk, 1, L"Bonjour");
    HANDLE upd = begin_res(pe_path, TRUE);
    CHECK(upd && update_res(upd, MAKEINTRESOURCEW(6), MAKEINTRESOURCEW(2), 0x0409, en_blk, en_sz));
    CHECK(update_res(upd, MAKEINTRESOURCEW(6), MAKEINTRESOURCEW(2), 0x040c, fr_blk, fr_sz));
    CHECK(end_res(upd, FALSE));

    HMODULE res_mod = LoadLibraryExW(pe_path, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(res_mod);
    WCHAR wbuf[32] = {0};
    CHECK(load_str_ex(res_mod, 17, wbuf, 32, 0x0409) == 5 && wcscmp(wbuf, L"Hello") == 0);
    CHECK(load_str_ex(res_mod, 17, wbuf, 32, 0x040c) == 7 && wcscmp(wbuf, L"Bonjour") == 0);
    LPCWSTR raw_ptr = NULL;
    CHECK(load_str_ex(res_mod, 17, (LPWSTR)&raw_ptr, 0, 0x040c) == 7 && raw_ptr && wcsncmp(raw_ptr, L"Bonjour", 7) == 0);
    CHECK(FreeLibrary(res_mod));

    WCHAR ref_str[MAX_PATH + 32];
    wcscpy(ref_str, L"@");
    wcscat(ref_str, path_leaf(pe_path));
    wcscat(ref_str, L",-17");
    ULONG out_cch = 0;
    CHECK(load_str_ref(4, L"fr-FR", ref_str, NULL, 0, dir, &out_cch) && out_cch == 8);
    memset(wbuf, 0, sizeof(wbuf));
    CHECK(load_str_ref(4, L"fr-FR", ref_str, wbuf, 32, dir, &out_cch) && out_cch == 8 && wcscmp(wbuf, L"Bonjour") == 0);
    CHECK(DeleteFileW(pe_path));

    /* 6. GetNamedPipeAttribute */
    WCHAR pipe_name[128];
    wcscpy(pipe_name, L"\\\\.\\pipe\\port-extra-local-");
    {
        WCHAR digits[16];
        int d = 0;
        DWORD v = GetCurrentProcessId();
        do { digits[d++] = (WCHAR)(L'0' + (v % 10)); v /= 10; } while (v && d < 15);
        size_t base = wcslen(pipe_name);
        for (int i = 0; i < d; i++) pipe_name[base + i] = digits[d - 1 - i];
        pipe_name[base + d] = 0;
    }
    HANDLE srv = CreateNamedPipeW(pipe_name, PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE | PIPE_WAIT, 1, 4096, 4096, 0, NULL);
    CHECK(srv != INVALID_HANDLE_VALUE);
    HANDLE cli = CreateFileW(pipe_name, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(cli != INVALID_HANDLE_VALUE);
    DWORD pid = 0;
    SIZE_T plen = 2;
    CHECK(!pipe_attr(srv, 0, "ServerProcessId", &pid, &plen) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && plen == 4);
    CHECK(pipe_attr(srv, 0, "ServerProcessId", &pid, &plen) && plen == 4 && pid == GetCurrentProcessId());
    pid = 0; plen = 4;
    CHECK(pipe_attr(srv, 1, "ClientProcessId", &pid, &plen) && plen == 4 && pid == GetCurrentProcessId());
    WCHAR cname[256] = {0};
    SIZE_T clen = sizeof(cname);
    CHECK(pipe_attr(srv, 1, "ClientComputerName", cname, &clen) && clen >= 4 && (clen % 2) == 0);
    plen = 4;
    CHECK(!pipe_attr(srv, 2, "UnknownAttr", &pid, &plen) && GetLastError() == ERROR_NOT_FOUND);
    CHECK(CloseHandle(cli) && CloseHandle(srv));

    puts("PASS kernel_extra_local");
    return 0;
}
