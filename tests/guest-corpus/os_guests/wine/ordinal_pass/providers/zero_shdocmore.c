// Verified local shdocvw.dll ordinal-only replacements:
// #138 (URLSubLoadString), #150 (_GetStdLocation), #151 (URLSubRegQueryA),
// #160 (SHIsRestricted2W), #165 (URLSubstitution), #173 (SHIsRestricted),
// #189 (IEGetDisplayName alias), #190 (SHRunIndirectRegClientCommandForward).
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *url_sub_load_str_fn)(HINSTANCE, UINT, LPWSTR, DWORD, DWORD);
typedef HRESULT (WINAPI *get_std_loc_fn)(LPWSTR, DWORD, DWORD);
typedef HRESULT (WINAPI *url_sub_reg_a_fn)(LPCSTR, LPCSTR, BOOL, LPSTR, DWORD, DWORD);
typedef BOOL    (WINAPI *sh_is_rest2_w_fn)(HWND, DWORD, LPCWSTR, DWORD);
typedef HRESULT (WINAPI *url_sub_fn)(LPCWSTR, LPWSTR, DWORD, DWORD);
typedef BOOL    (WINAPI *sh_is_rest_fn)(HWND, DWORD);
typedef HRESULT (WINAPI *ie_disp_name_fn)(const void *, LPWSTR, UINT);
typedef HRESULT (WINAPI *run_client_cmd_fn)(HWND, LPCWSTR);
typedef void   *(WINAPI *ie_create_path_w_fn)(UINT, LPCWSTR, void *);
typedef void    (WINAPI *il_free_fn)(void *);
typedef HANDLE  (WINAPI *begin_res_fn)(LPCWSTR, BOOL);
typedef BOOL    (WINAPI *update_res_fn)(HANDLE, LPCWSTR, LPCWSTR, WORD, LPVOID, DWORD);
typedef BOOL    (WINAPI *end_res_fn)(HANDLE, BOOL);

#define URLSUB_CLSID    0x01u
#define URLSUB_PRD      0x02u
#define URLSUB_PVER     0x04u
#define URLSUB_OS       0x08u
#define URLSUB_RFC1766  0x10u
#define URLSUB_OVER     0x20u
#define URLSUB_OLCID    0x40u
#define URLSUB_CLCID    0x80u
#define URLSUB_ALL      0xFFu

#define STDLOC_START_PAGE           0x010Eu
#define STDLOC_SEARCH_PAGE          0x010Fu
#define STDLOC_FIRST_HOME_PAGE_ONCE 0x0110u
#define STDLOC_FIRST_HOME_PAGE      0x0111u
#define SHGDN_FORPARSING            0x8000u

#define SLOT(type, var, ord, hidden) \
    type var = (type)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(ord)); \
    CHECK(var && !GetProcAddress(shdocvw, hidden) && !GetProcAddress(shdocvw, "#" #ord))

static void put16(BYTE *p, WORD w) { memcpy(p, &w, 2); }
static void put32(BYTE *p, DWORD d) { memcpy(p, &d, 4); }

static DWORD build_str_block(BYTE *out, int slot, LPCWSTR text) {
    DWORD off = 0;
    size_t len = wcslen(text);
    for (int i = 0; i < 16; ++i) {
        if (i == slot) {
            put16(out + off, (WORD)len);
            off += 2;
            memcpy(out + off, text, len * 2);
            off += (DWORD)(len * 2);
        } else {
            put16(out + off, 0);
            off += 2;
        }
    }
    return off;
}

static void set_reg_sz(HKEY root, LPCWSTR subkey, LPCWSTR name, LPCWSTR value) {
    HKEY hkey = NULL;
    LONG rc = RegCreateKeyExW(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hkey, NULL);
    if (rc == ERROR_SUCCESS && hkey) {
        DWORD cb = (DWORD)((wcslen(value) + 1) * sizeof(WCHAR));
        RegSetValueExW(hkey, name, 0, REG_SZ, (const BYTE *)value, cb);
        RegCloseKey(hkey);
    }
}

static void set_reg_dw(HKEY root, LPCWSTR subkey, LPCWSTR name, DWORD value) {
    HKEY hkey = NULL;
    LONG rc = RegCreateKeyExW(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hkey, NULL);
    if (rc == ERROR_SUCCESS && hkey) {
        RegSetValueExW(hkey, name, 0, REG_DWORD, (const BYTE *)&value, sizeof(value));
        RegCloseKey(hkey);
    }
}

static void del_reg_val(HKEY root, LPCWSTR subkey, LPCWSTR name) {
    HKEY hkey = NULL;
    if (RegOpenKeyExW(root, subkey, 0, KEY_WRITE, &hkey) == ERROR_SUCCESS && hkey) {
        RegDeleteValueW(hkey, name);
        RegCloseKey(hkey);
    }
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE shdocvw = LoadLibraryW(L"shdocvw.dll");
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    CHECK(shdocvw && shell32 && shlwapi && k32);
    CHECK(is_port_builtin(shdocvw) && is_port_builtin(shell32) && is_port_builtin(shlwapi));

    // Verify ordinal-only visibility for all 8 replacements.
    SLOT(url_sub_load_str_fn, p_load_str, 138, "URLSubLoadString");
    SLOT(get_std_loc_fn, p_std_loc, 150, "_GetStdLocation");
    SLOT(url_sub_reg_a_fn, p_reg_a, 151, "URLSubRegQueryA");
    SLOT(sh_is_rest2_w_fn, p_is_rest2, 160, "SHIsRestricted2W");
    SLOT(url_sub_fn, p_url_sub, 165, "URLSubstitution");
    SLOT(sh_is_rest_fn, p_is_rest, 173, "SHIsRestricted");
    SLOT(ie_disp_name_fn, p_disp2, 189, "IEGetDisplayName");
    SLOT(run_client_cmd_fn, p_run_client, 190, "SHRunIndirectRegClientCommandForward");

    ie_create_path_w_fn p_ie_path_w = (void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(222));
    il_free_fn p_il_free = (void *)GetProcAddress(shell32, "ILFree");
    begin_res_fn p_begin_res = (void *)GetProcAddress(k32, "BeginUpdateResourceW");
    update_res_fn p_update_res = (void *)GetProcAddress(k32, "UpdateResourceW");
    end_res_fn p_end_res = (void *)GetProcAddress(k32, "EndUpdateResourceW");
    CHECK(p_ie_path_w && p_il_free && p_begin_res && p_update_res && p_end_res);

    // 1. #165 URLSubstitution: negative args, selective/first-occurrence, RFC1766, unaligned, overlap.
    WCHAR wbuf[256];
    wbuf[0] = 0x5555;
    CHECK(p_url_sub(NULL, wbuf, 256, URLSUB_ALL) == E_INVALIDARG);
    CHECK(p_url_sub(L"https://example.invalid/", NULL, 256, URLSUB_ALL) == E_INVALIDARG);
    CHECK(p_url_sub(L"https://example.invalid/", wbuf, 0, URLSUB_ALL) == E_INVALIDARG);
    CHECK(wbuf[0] == 0x5555);
    CHECK((void *)p_disp2 == (void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(148)));
    // Separate PE images can have distinct entry thunks for the same host implementation.
    run_client_cmd_fn direct = (void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(467));
    CHECK(direct && direct(NULL, NULL) == p_run_client(NULL, NULL));

    const WCHAR *intl_key = L"Software\\Microsoft\\Internet Explorer\\International";
    set_reg_sz(HKEY_CURRENT_USER, intl_key, L"AcceptLanguage", L"fr-FR,en-US;q=0.5");

    BYTE unaligned_raw[600];
    memset(unaligned_raw, 0x5a, sizeof(unaligned_raw));
    CHECK(p_url_sub(
              L"https://example.invalid/?a={SUB_PRD}&b={SUB_PRD}&v={SUB_PVER}&os={SUB_OS}&ov={SUB_OVER}&l={SUB_RFC1766}",
              (LPWSTR)(unaligned_raw + 1), 260,
              URLSUB_PRD | URLSUB_PVER | URLSUB_OS | URLSUB_OVER | URLSUB_RFC1766) == S_OK);
    WCHAR aligned_out[260];
    memcpy(aligned_out, unaligned_raw + 1, sizeof(aligned_out));
    CHECK(wcscmp(aligned_out,
                 L"https://example.invalid/?a=ie&b={SUB_PRD}&v=6.0&os=N6&ov=5.1&l=fr-FR") == 0);
    CHECK(unaligned_raw[0] == 0x5a);

    WCHAR lcid_expected[128];
    swprintf(lcid_expected, 128, L"u=0x%04x&s=0x%04x&a=0x%04x",
             (unsigned)(GetUserDefaultLCID() & 0xFFFFu),
             (unsigned)(GetSystemDefaultLCID() & 0xFFFFu),
             (unsigned)(GetUserDefaultLCID() & 0xFFFFu));
    CHECK(p_url_sub(L"u={SUB_CLCID}&s={SUB_OLCID}&a={SUB_CLSID}", wbuf, 256,
                    URLSUB_CLCID | URLSUB_OLCID | URLSUB_CLSID) == S_OK);
    CHECK(wcscmp(wbuf, lcid_expected) == 0);
    del_reg_val(HKEY_CURRENT_USER, intl_key, L"AcceptLanguage");

    // In-place overlapping input/output and truncation guard.
    wcscpy(wbuf, L"https://example.invalid/{SUB_PRD}/{SUB_PVER}");
    CHECK(p_url_sub(wbuf, wbuf, 256, URLSUB_PRD | URLSUB_PVER) == S_OK);
    CHECK(wcscmp(wbuf, L"https://example.invalid/ie/6.0") == 0);

    WCHAR trunc_buf[12];
    trunc_buf[11] = 0x7777;
    CHECK(p_url_sub(L"https://example.invalid/{SUB_PRD}", trunc_buf, 11, URLSUB_PRD) == S_OK);
    CHECK(wcscmp(trunc_buf, L"https://ex") == 0 && trunc_buf[11] == 0x7777);

    // 2. #138 URLSubLoadString: build minimal PE datafile with RT_STRING block 2, slot 1 (uID 17).
    WCHAR temp[MAX_PATH], pe_path[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp);
    CHECK(tlen && tlen < MAX_PATH - 48 && GetTempFileNameW(temp, L"sdv", 0, pe_path));
    BYTE pe[1024];
    memset(pe, 0, sizeof(pe));
    pe[0] = 'M'; pe[1] = 'Z';
    put32(pe + 60, 0x80);
    BYTE *hdr = pe + 0x80;
    hdr[0] = 'P'; hdr[1] = 'E';
    put16(hdr + 4, 0x8664); put16(hdr + 6, 1);
    put16(hdr + 20, 240); put16(hdr + 22, 0x2002); put16(hdr + 24, 0x020b);
    put32(hdr + 32, 512); put32(hdr + 56, 4096); put32(hdr + 60, 512);
    put32(hdr + 80, 8192); put32(hdr + 84, 512); put32(hdr + 132, 16);
    BYTE *sec = hdr + 264;
    memcpy(sec, ".data", 5);
    put32(sec + 8, 512); put32(sec + 12, 4096);
    put32(sec + 16, 512); put32(sec + 20, 512); put32(sec + 36, 0x40000040);
    HANDLE fh = CreateFileW(pe_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD written = 0;
    CHECK(fh != INVALID_HANDLE_VALUE && WriteFile(fh, pe, sizeof(pe), &written, NULL) &&
          written == sizeof(pe) && CloseHandle(fh));

    BYTE str_blk[256];
    memset(str_blk, 0, sizeof(str_blk));
    DWORD blk_sz = build_str_block(str_blk, 1, L"https://res.invalid/{SUB_PRD}/{SUB_OS}");
    HANDLE upd = p_begin_res(pe_path, TRUE);
    CHECK(upd && p_update_res(upd, MAKEINTRESOURCEW(6), MAKEINTRESOURCEW(2), 0x0409, str_blk, blk_sz));
    CHECK(p_end_res(upd, FALSE));

    HMODULE res_mod = LoadLibraryExW(pe_path, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(res_mod != NULL);
    wbuf[0] = 0x6666;
    CHECK(p_load_str(res_mod, 17, NULL, 128, URLSUB_ALL) == E_INVALIDARG);
    CHECK(p_load_str(res_mod, 17, wbuf, 0, URLSUB_ALL) == E_INVALIDARG);
    CHECK(p_load_str(res_mod, 18, wbuf, 128, URLSUB_ALL) == E_FAIL);
    CHECK(p_load_str(NULL, 17, wbuf, 128, URLSUB_ALL) == E_FAIL);
    CHECK(wbuf[0] == 0x6666);

    memset(unaligned_raw, 0xa5, sizeof(unaligned_raw));
    CHECK(p_load_str(res_mod, 17, (LPWSTR)(unaligned_raw + 1), 128, URLSUB_PRD | URLSUB_OS) == S_OK);
    memcpy(aligned_out, unaligned_raw + 1, 128 * sizeof(WCHAR));
    CHECK(wcscmp(aligned_out, L"https://res.invalid/ie/N6") == 0 && unaligned_raw[0] == 0xa5);
    CHECK(FreeLibrary(res_mod));
    CHECK(DeleteFileW(pe_path));

    // 3. #151 URLSubRegQueryA: HKCU/HKLM precedence, REG_DWORD rejection, unaligned ANSI output.
    const WCHAR *reg_sub_w = L"Software\\PortFactoryGuest\\ShdocMore";
    const char *reg_sub_a = "Software\\PortFactoryGuest\\ShdocMore";
    del_reg_val(HKEY_CURRENT_USER, reg_sub_w, L"Tmpl");
    del_reg_val(HKEY_LOCAL_MACHINE, reg_sub_w, L"Tmpl");
    del_reg_val(HKEY_CURRENT_USER, reg_sub_w, L"BadType");

    char abuf[160];
    memset(abuf, 0x33, sizeof(abuf));
    CHECK(p_reg_a(NULL, "Tmpl", TRUE, abuf, 160, URLSUB_ALL) == E_INVALIDARG);
    CHECK(p_reg_a(reg_sub_a, "Tmpl", TRUE, NULL, 160, URLSUB_ALL) == E_INVALIDARG);
    CHECK(p_reg_a(reg_sub_a, "Tmpl", TRUE, abuf, 0, URLSUB_ALL) == E_INVALIDARG);
    CHECK(p_reg_a(reg_sub_a, "Tmpl", TRUE, abuf, 160, URLSUB_ALL) == E_FAIL);
    CHECK((BYTE)abuf[0] == 0x33);

    set_reg_dw(HKEY_CURRENT_USER, reg_sub_w, L"BadType", 99);
    CHECK(p_reg_a(reg_sub_a, "BadType", TRUE, abuf, 160, URLSUB_ALL) == E_FAIL);
    del_reg_val(HKEY_CURRENT_USER, reg_sub_w, L"BadType");

    set_reg_sz(HKEY_LOCAL_MACHINE, reg_sub_w, L"Tmpl", L"https://lm.invalid/{SUB_PRD}/{SUB_PVER}");
    set_reg_sz(HKEY_CURRENT_USER, reg_sub_w, L"Tmpl", L"https://cu.invalid/{SUB_PRD}/{SUB_OS}");
    CHECK(p_reg_a(reg_sub_a, "Tmpl", TRUE, abuf + 1, 150, URLSUB_PRD | URLSUB_OS) == S_OK);
    CHECK(strcmp(abuf + 1, "https://cu.invalid/ie/N6") == 0 && (BYTE)abuf[0] == 0x33);
    CHECK(p_reg_a(reg_sub_a, "Tmpl", FALSE, abuf, 160, URLSUB_PRD | URLSUB_PVER) == S_OK);
    CHECK(strcmp(abuf, "https://lm.invalid/ie/6.0") == 0);
    del_reg_val(HKEY_CURRENT_USER, reg_sub_w, L"Tmpl");
    del_reg_val(HKEY_LOCAL_MACHINE, reg_sub_w, L"Tmpl");

    // 4. #150 _GetStdLocation: Start Page precedence, about:home guard, First Home Page once.
    const WCHAR *ie_main = L"Software\\Microsoft\\Internet Explorer\\Main";
    const WCHAR *ie_pol_main = L"Software\\Policies\\Microsoft\\Internet Explorer\\Main";
    del_reg_val(HKEY_LOCAL_MACHINE, ie_pol_main, L"Start Page");
    del_reg_val(HKEY_CURRENT_USER, ie_pol_main, L"Start Page");
    del_reg_val(HKEY_CURRENT_USER, ie_main, L"Start Page");
    del_reg_val(HKEY_LOCAL_MACHINE, ie_main, L"Start Page");
    del_reg_val(HKEY_CURRENT_USER, ie_main, L"First Home Page");
    del_reg_val(HKEY_LOCAL_MACHINE, ie_main, L"First Home Page");
    del_reg_val(HKEY_CURRENT_USER, ie_main, L"Search Page");

    wbuf[0] = 0x4444;
    CHECK(p_std_loc(NULL, 256, STDLOC_START_PAGE) == E_INVALIDARG);
    CHECK(p_std_loc(wbuf, 0, STDLOC_START_PAGE) == E_INVALIDARG);
    CHECK(p_std_loc(wbuf, 256, STDLOC_START_PAGE) == E_FAIL);
    CHECK(wbuf[0] == 0x4444);

    set_reg_sz(HKEY_CURRENT_USER, ie_main, L"Start Page", L"about:home");
    CHECK(p_std_loc(wbuf, 256, STDLOC_START_PAGE) == S_OK);
    CHECK(wcscmp(wbuf, L"about:blank") == 0);
    CHECK(p_std_loc(wbuf, 4, STDLOC_START_PAGE) == E_FAIL);

    set_reg_sz(HKEY_LOCAL_MACHINE, ie_pol_main, L"Start Page", L"policy.invalid/{SUB_PRD}/{SUB_PVER}");
    CHECK(p_std_loc(wbuf, 256, STDLOC_START_PAGE) == S_OK);
    CHECK(wcscmp(wbuf, L"http://policy.invalid/ie/6.0") == 0);

    set_reg_sz(HKEY_CURRENT_USER, ie_main, L"First Home Page", L"https://first-cu.invalid/{SUB_OS}");
    set_reg_sz(HKEY_LOCAL_MACHINE, ie_main, L"First Home Page", L"https://first-lm.invalid/{SUB_OVER}");
    CHECK(p_std_loc(wbuf, 256, STDLOC_FIRST_HOME_PAGE) == S_OK);
    CHECK(wcscmp(wbuf, L"https://first-cu.invalid/N6") == 0);
    // 0x0110 consumes HKCU once, then HKLM once, then falls back to Start Page.
    CHECK(p_std_loc(wbuf, 256, STDLOC_FIRST_HOME_PAGE_ONCE) == S_OK);
    CHECK(wcscmp(wbuf, L"https://first-cu.invalid/N6") == 0);
    CHECK(p_std_loc(wbuf, 256, STDLOC_FIRST_HOME_PAGE_ONCE) == S_OK);
    CHECK(wcscmp(wbuf, L"https://first-lm.invalid/5.1") == 0);
    CHECK(p_std_loc(wbuf, 256, STDLOC_FIRST_HOME_PAGE_ONCE) == S_OK);
    CHECK(wcscmp(wbuf, L"http://policy.invalid/ie/6.0") == 0);

    set_reg_sz(HKEY_CURRENT_USER, ie_main, L"Search Page", L"https://search.invalid/{SUB_PRD}");
    memset(unaligned_raw, 0x77, sizeof(unaligned_raw));
    CHECK(p_std_loc((LPWSTR)(unaligned_raw + 1), 128, STDLOC_SEARCH_PAGE) == S_OK);
    memcpy(aligned_out, unaligned_raw + 1, 128 * sizeof(WCHAR));
    CHECK(wcscmp(aligned_out, L"https://search.invalid/ie") == 0 && unaligned_raw[0] == 0x77);

    del_reg_val(HKEY_LOCAL_MACHINE, ie_pol_main, L"Start Page");
    del_reg_val(HKEY_CURRENT_USER, ie_main, L"Start Page");
    del_reg_val(HKEY_CURRENT_USER, ie_main, L"Search Page");

    // 5. #160 SHIsRestricted2W & #173 SHIsRestricted: registry precedence, zone override, bad args.
    const WCHAR *ie_rest = L"Software\\Policies\\Microsoft\\Internet Explorer\\Restrictions";
    const WCHAR *zone3 = L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\\Zones\\3";
    const WCHAR *exp_pol = L"Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer";
    del_reg_val(HKEY_LOCAL_MACHINE, ie_rest, L"NoFileOpen");
    del_reg_val(HKEY_CURRENT_USER, ie_rest, L"NoFileOpen");
    del_reg_val(HKEY_CURRENT_USER, zone3, L"1D00");
    del_reg_val(HKEY_CURRENT_USER, exp_pol, L"NoHardwareTab");

    CHECK(!p_is_rest2(NULL, 0x7FFFFFFFu, NULL, 0));
    CHECK(!p_is_rest2(NULL, 0x60000001u, NULL, 0));
    set_reg_dw(HKEY_CURRENT_USER, ie_rest, L"NoFileOpen", 1);
    CHECK(p_is_rest2(NULL, 0x60000001u, NULL, 0) == TRUE);
    CHECK(p_is_rest2(NULL, 0x60000001u, NULL, 1) == FALSE);
    set_reg_dw(HKEY_LOCAL_MACHINE, ie_rest, L"NoFileOpen", 0);
    CHECK(p_is_rest2(NULL, 0x60000001u, NULL, 0) == FALSE);
    del_reg_val(HKEY_LOCAL_MACHINE, ie_rest, L"NoFileOpen");
    del_reg_val(HKEY_CURRENT_USER, ie_rest, L"NoFileOpen");

    // Unaligned URL for zone-evaluated infodelivery restriction 0x50000002.
    const WCHAR *ch_url = L"https://example.invalid/ch";
    BYTE url_raw[80];
    memset(url_raw, 0x22, sizeof(url_raw));
    memcpy(url_raw + 1, ch_url, (wcslen(ch_url) + 1) * sizeof(WCHAR));
    set_reg_dw(HKEY_CURRENT_USER, zone3, L"1D00", 3);
    CHECK(p_is_rest2(NULL, 0x50000002u, (LPCWSTR)(url_raw + 1), 0) == TRUE);
    set_reg_dw(HKEY_CURRENT_USER, zone3, L"1D00", 0);
    CHECK(p_is_rest2(NULL, 0x50000002u, (LPCWSTR)(url_raw + 1), 0) == FALSE);
    del_reg_val(HKEY_CURRENT_USER, zone3, L"1D00");

    // #173 SHIsRestricted delegates to shell32!SHRestricted.
    CHECK(p_is_rest(NULL, 0x12345678u) == FALSE);
    CHECK(p_is_rest(NULL, 0x40000039u) == FALSE);
    set_reg_dw(HKEY_CURRENT_USER, exp_pol, L"NoHardwareTab", 1);
    CHECK(p_is_rest(NULL, 0x40000039u) == TRUE);
    del_reg_val(HKEY_CURRENT_USER, exp_pol, L"NoHardwareTab");

    // 6. #189 IEGetDisplayName (alias of #148): positive + negative + unaligned output.
    WCHAR dir[MAX_PATH];
    CHECK(GetTempFileNameW(temp, L"sdd", 0, dir));
    CHECK(DeleteFileW(dir) && CreateDirectoryW(dir, NULL));
    void *pidl = p_ie_path_w(CP_UTF8, dir, NULL);
    CHECK(pidl != NULL);
    CHECK(p_disp2(NULL, wbuf, SHGDN_FORPARSING) == E_INVALIDARG);
    CHECK(p_disp2(pidl, NULL, SHGDN_FORPARSING) == E_INVALIDARG);
    memset(unaligned_raw, 0xc3, sizeof(unaligned_raw));
    CHECK(p_disp2(pidl, (LPWSTR)(unaligned_raw + 1), SHGDN_FORPARSING) == S_OK);
    memcpy(aligned_out, unaligned_raw + 1, MAX_PATH * sizeof(WCHAR));
    CHECK(_wcsicmp(aligned_out, dir) == 0 && unaligned_raw[0] == 0xc3);
    p_il_free(pidl);
    CHECK(RemoveDirectoryW(dir));

    // 7. #190 SHRunIndirectRegClientCommandForward: error parity & guest isolation (no host launch).
    CHECK(p_run_client(NULL, NULL) == E_INVALIDARG);
    CHECK(p_run_client(NULL, L"MissingGuestClient-918273") == (HRESULT)0x80070002u);
    WCHAR oversized[260];
    for (int i = 0; i < 251; ++i) {
        oversized[i] = L'k';
    }
    oversized[251] = 0;
    CHECK(p_run_client(NULL, oversized) == (HRESULT)0x8007007Au);

    puts("PASS zero_shdocmore");
    return 0;
}
