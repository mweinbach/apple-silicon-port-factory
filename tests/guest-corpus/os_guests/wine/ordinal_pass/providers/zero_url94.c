// Dynamic Win64 guest test for verified historical XP SP3 / Server 2003 SP2
// shdocvw.dll ordinal-only (-noname) exports backed by shdocvw/url94.rs:
//   #143 ILIsWeb        (XP RVA 0xb6f02, WS2003 RVA 0x21a9b)
//   #153 IsURLChild     (XP RVA 0x1590c, WS2003 RVA 0x181e3)
//   #172 IURLQualify    (XP RVA 0x25ea6, WS2003 RVA 0x17f1e)
//   #183 SHMapNbspToSp  (XP RVA 0xb647b, WS2003 RVA 0xbd4ea)
//   #198 IsErrorUrl     (XP RVA 0x226d0, WS2003 RVA 0x3048d)
//   #210 UrlHitsNetW    (XP RVA 0x32ed9, WS2003 RVA 0x33c01)
//   #226 IEIsLinkSafe   (XP RVA 0xb88bf, WS2003 RVA 0xbed82)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define HR_OK              ((HRESULT)0x00000000L)
#define HR_FALSE           ((HRESULT)0x00000001L)
#define HR_FAIL            ((HRESULT)0x80004005L)
#define HR_POINTER         ((HRESULT)0x80004003L)
#define HR_INVALIDARG      ((HRESULT)0x80070057L)
#define HR_URL_BAD_SYNTAX  ((HRESULT)0x80041001L)

#define UQF_GUESS_PROTOCOL        0x00000001u
#define UQF_USE_DEFAULT_PROTOCOL  0x00000002u
#define UQF_IGNORE_FILEPATHS      0x00000004u
#define UQF_CANONICALIZE          0x00000008u
#define UQF_AUTOCORRECT           0x00000010u

#define URL94_MAX_URL 2084

typedef BOOL    (WINAPI *il_is_web_fn)(const void *);
typedef BOOL    (WINAPI *is_url_child_fn)(const void *, BOOL);
typedef HRESULT (WINAPI *iurl_qualify_fn)(LPCWSTR, DWORD, LPWSTR, BOOL *, BOOL *);
typedef HRESULT (WINAPI *sh_map_nbsp_to_sp_fn)(LPCWSTR, LPSTR, int);
typedef BOOL    (WINAPI *is_error_url_fn)(LPCWSTR);
typedef BOOL    (WINAPI *url_hits_net_w_fn)(LPCWSTR);
typedef BOOL    (WINAPI *ie_is_link_safe_fn)(HWND, const void *, UINT);

typedef void   *(WINAPI *il_create_from_path_w_fn)(LPCWSTR);
typedef void    (WINAPI *il_free_fn)(void *);

typedef LONG    (WINAPI *reg_create_key_ex_w_fn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG    (WINAPI *reg_set_value_ex_w_fn)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *reg_close_key_fn)(HKEY);
typedef LONG    (WINAPI *reg_delete_key_w_fn)(HKEY, LPCWSTR);

static const BYTE CLSID_INTERNET_BYTES[16] = {
    0x80, 0x53, 0x1c, 0x87, 0xa0, 0x42, 0x69, 0x10,
    0xa2, 0xea, 0x08, 0x00, 0x2b, 0x30, 0x30, 0x9d
};

static size_t build_internet_root_pidl(BYTE *buf, size_t cap) {
    if (cap < 0x16) return 0;
    WORD cb0 = 0x0014;
    WORD term = 0;
    memcpy(buf + 0, &cb0, 2);
    buf[2] = 0x1f;
    buf[3] = 0x80;
    memcpy(buf + 4, CLSID_INTERNET_BYTES, 16);
    memcpy(buf + 0x14, &term, 2);
    return 0x16;
}

static size_t build_url_pidl_wide(BYTE *buf, size_t cap, LPCWSTR url) {
    size_t len = wcslen(url) + 1;
    size_t cb1 = 8 + len * 2;
    size_t total = 0x14 + cb1 + 2;
    if (total > cap) return 0;
    WORD cb0 = 0x0014;
    WORD cb1_w = (WORD)cb1;
    WORD term = 0;
    memcpy(buf + 0, &cb0, 2);
    buf[2] = 0x1f;
    buf[3] = 0x80;
    memcpy(buf + 4, CLSID_INTERNET_BYTES, 16);
    memcpy(buf + 0x14, &cb1_w, 2);
    buf[0x16] = 0x61;
    buf[0x17] = 0x80;
    memset(buf + 0x18, 0, 4);
    memcpy(buf + 0x1c, url, len * 2);
    memcpy(buf + 0x14 + cb1, &term, 2);
    return total;
}

static size_t build_url_pidl_ansi(BYTE *buf, size_t cap, const char *url) {
    size_t len = strlen(url) + 1;
    size_t cb1 = 8 + len;
    size_t total = 0x14 + cb1 + 2;
    if (total > cap) return 0;
    WORD cb0 = 0x0014;
    WORD cb1_w = (WORD)cb1;
    WORD term = 0;
    memcpy(buf + 0, &cb0, 2);
    buf[2] = 0x1f;
    buf[3] = 0x80;
    memcpy(buf + 4, CLSID_INTERNET_BYTES, 16);
    memcpy(buf + 0x14, &cb1_w, 2);
    buf[0x16] = 0x61;
    buf[0x17] = 0x00;
    memset(buf + 0x18, 0, 4);
    memcpy(buf + 0x1c, url, len);
    memcpy(buf + 0x14 + cb1, &term, 2);
    return total;
}

static size_t build_url_pidl_delegate(BYTE *buf, size_t cap) {
    if (cap < 0x26) return 0;
    WORD cb0 = 0x0014;
    WORD cb1 = 0x0010;
    WORD term = 0;
    memcpy(buf + 0, &cb0, 2);
    buf[2] = 0x1f;
    buf[3] = 0x80;
    memcpy(buf + 4, CLSID_INTERNET_BYTES, 16);
    memcpy(buf + 0x14, &cb1, 2);
    buf[0x16] = 0x61;
    buf[0x17] = 0x03;
    memset(buf + 0x18, 0, 12);
    memcpy(buf + 0x24, &term, 2);
    return 0x26;
}

static BOOL write_temp_file(LPCWSTR path, const char *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static BOOL set_hkcr_content_type(
    reg_create_key_ex_w_fn p_create,
    reg_set_value_ex_w_fn p_set,
    reg_close_key_fn p_close,
    LPCWSTR ext,
    LPCWSTR mime
) {
    HKEY hk = NULL;
    if (p_create(HKEY_CLASSES_ROOT, ext, 0, NULL, 0, KEY_SET_VALUE, NULL, &hk, NULL) != ERROR_SUCCESS) {
        return FALSE;
    }
    DWORD bytes = (DWORD)((wcslen(mime) + 1) * sizeof(WCHAR));
    LONG rc = p_set(hk, L"Content Type", 0, REG_SZ, (const BYTE *)mime, bytes);
    p_close(hk);
    return rc == ERROR_SUCCESS;
}

int main(void) {
    HMODULE shdocvw = LoadLibraryA("shdocvw.dll");
    HMODULE shell32 = LoadLibraryA("shell32.dll");
    HMODULE advapi32 = LoadLibraryA("advapi32.dll");
    CHECK(shdocvw != NULL);
    CHECK(shell32 != NULL);
    CHECK(advapi32 != NULL);

    il_is_web_fn        p_il_is_web       = (il_is_web_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)143);
    is_url_child_fn     p_is_url_child    = (is_url_child_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)153);
    iurl_qualify_fn     p_iurl_qualify    = (iurl_qualify_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)172);
    sh_map_nbsp_to_sp_fn p_map_nbsp       = (sh_map_nbsp_to_sp_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)183);
    is_error_url_fn     p_is_error_url    = (is_error_url_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)198);
    url_hits_net_w_fn   p_url_hits_net_w  = (url_hits_net_w_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)210);
    ie_is_link_safe_fn  p_ie_is_link_safe = (ie_is_link_safe_fn)(void *)GetProcAddress(shdocvw, (LPCSTR)(ULONG_PTR)226);

    CHECK(p_il_is_web != NULL);
    CHECK(p_is_url_child != NULL);
    CHECK(p_iurl_qualify != NULL);
    CHECK(p_map_nbsp != NULL);
    CHECK(p_is_error_url != NULL);
    CHECK(p_url_hits_net_w != NULL);
    CHECK(p_ie_is_link_safe != NULL);

    il_create_from_path_w_fn p_il_create = (il_create_from_path_w_fn)(void *)GetProcAddress(shell32, "ILCreateFromPathW");
    il_free_fn               p_il_free   = (il_free_fn)(void *)GetProcAddress(shell32, "ILFree");
    CHECK(p_il_create != NULL && p_il_free != NULL);

    reg_create_key_ex_w_fn p_reg_create = (reg_create_key_ex_w_fn)(void *)GetProcAddress(advapi32, "RegCreateKeyExW");
    reg_set_value_ex_w_fn  p_reg_set    = (reg_set_value_ex_w_fn)(void *)GetProcAddress(advapi32, "RegSetValueExW");
    reg_close_key_fn       p_reg_close  = (reg_close_key_fn)(void *)GetProcAddress(advapi32, "RegCloseKey");
    reg_delete_key_w_fn    p_reg_delete = (reg_delete_key_w_fn)(void *)GetProcAddress(advapi32, "RegDeleteKeyW");
    CHECK(p_reg_create != NULL && p_reg_set != NULL && p_reg_close != NULL && p_reg_delete != NULL);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));

    // -----------------------------------------------------------------------
    // 1. #153 IsURLChild
    // -----------------------------------------------------------------------
    BYTE pidl_root[64];
    BYTE pidl_wide[512];
    BYTE pidl_ansi[512];
    BYTE pidl_del[64];
    BYTE pidl_unaligned[520];

    CHECK(build_internet_root_pidl(pidl_root, sizeof(pidl_root)) > 0);
    size_t wide_sz = build_url_pidl_wide(pidl_wide, sizeof(pidl_wide), L"https://example.invalid/docs");
    CHECK(wide_sz > 0);
    CHECK(build_url_pidl_ansi(pidl_ansi, sizeof(pidl_ansi), "http://example.invalid/") > 0);
    CHECK(build_url_pidl_delegate(pidl_del, sizeof(pidl_del)) > 0);

    CHECK(p_is_url_child(NULL, FALSE) == FALSE);
    CHECK(p_is_url_child(NULL, TRUE) == FALSE);
    CHECK(p_is_url_child((const void *)(uintptr_t)0x1234, TRUE) == FALSE);

    CHECK(p_is_url_child(pidl_root, FALSE) == FALSE);
    CHECK(p_is_url_child(pidl_root, TRUE) == TRUE);

    CHECK(p_is_url_child(pidl_wide, FALSE) == TRUE);
    CHECK(p_is_url_child(pidl_wide, TRUE) == TRUE);
    CHECK(p_is_url_child(pidl_ansi, FALSE) == TRUE);
    CHECK(p_is_url_child(pidl_ansi, TRUE) == TRUE);
    CHECK(p_is_url_child(pidl_del, FALSE) == TRUE);
    CHECK(p_is_url_child(pidl_del, TRUE) == TRUE);

    memset(pidl_unaligned, 0xA5, sizeof(pidl_unaligned));
    memcpy(pidl_unaligned + 1, pidl_wide, wide_sz);
    CHECK(p_is_url_child(pidl_unaligned + 1, FALSE) == TRUE);
    CHECK(p_is_url_child(pidl_unaligned + 1, TRUE) == TRUE);

    BYTE pidl_bad[512];
    memcpy(pidl_bad, pidl_wide, wide_sz);
    pidl_bad[0x17] = 0x01; // invalid URLID flags
    CHECK(p_is_url_child(pidl_bad, FALSE) == FALSE);
    CHECK(p_is_url_child(pidl_bad, TRUE) == FALSE);

    memcpy(pidl_bad, pidl_wide, wide_sz);
    WORD short_cb = 0x000a;
    memcpy(pidl_bad + 0x14, &short_cb, 2);
    CHECK(p_is_url_child(pidl_bad, FALSE) == FALSE);
    CHECK(p_is_url_child(pidl_bad, TRUE) == FALSE);

    // -----------------------------------------------------------------------
    // 2. #143 ILIsWeb
    // -----------------------------------------------------------------------
    CHECK(p_il_is_web(NULL) == FALSE);
    CHECK(p_il_is_web((const void *)(uintptr_t)0x1234) == FALSE);
    CHECK(p_il_is_web(pidl_root) == TRUE);
    CHECK(p_il_is_web(pidl_wide) == TRUE);
    CHECK(p_il_is_web(pidl_unaligned + 1) == TRUE);

    BYTE pidl_rooted[32];
    memset(pidl_rooted, 0, sizeof(pidl_rooted));
    WORD rooted_cb = 0x0018;
    memcpy(pidl_rooted, &rooted_cb, 2);
    pidl_rooted[2] = 0x1e; // SHID_ROOTEDREGITEM
    CHECK(p_il_is_web(pidl_rooted) == FALSE);

    WCHAR temp_root[MAX_PATH];
    WCHAR seed_file[MAX_PATH];
    WCHAR work_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);
    CHECK(GetTempFileNameW(temp_root, L"u94", 0, seed_file));
    CHECK(DeleteFileW(seed_file));
    wcscpy(work_dir, seed_file);
    wcscat(work_dir, L"_d");
    CHECK(CreateDirectoryW(work_dir, NULL));

    WCHAR path_htm[MAX_PATH];
    WCHAR path_xml[MAX_PATH];
    WCHAR path_txt[MAX_PATH];
    wcscpy(path_htm, work_dir);
    wcscat(path_htm, L"\\page.url94htm");
    wcscpy(path_xml, work_dir);
    wcscat(path_xml, L"\\feed.url94xml");
    wcscpy(path_txt, work_dir);
    wcscat(path_txt, L"\\note.url94txt");
    CHECK(write_temp_file(path_htm, "<html></html>", 13));
    CHECK(write_temp_file(path_xml, "<root/>", 7));
    CHECK(write_temp_file(path_txt, "plain", 5));

    CHECK(set_hkcr_content_type(p_reg_create, p_reg_set, p_reg_close, L".url94htm", L"text/html"));
    CHECK(set_hkcr_content_type(p_reg_create, p_reg_set, p_reg_close, L".url94xml", L"text/xml"));
    CHECK(set_hkcr_content_type(p_reg_create, p_reg_set, p_reg_close, L".url94txt", L"text/plain"));

    void *fs_htm = p_il_create(path_htm);
    void *fs_xml = p_il_create(path_xml);
    void *fs_txt = p_il_create(path_txt);
    CHECK(fs_htm != NULL && fs_xml != NULL && fs_txt != NULL);

    CHECK(p_il_is_web(fs_htm) == TRUE);
    CHECK(p_il_is_web(fs_xml) == TRUE);
    CHECK(p_il_is_web(fs_txt) == FALSE);

    // -----------------------------------------------------------------------
    // 3. #172 IURLQualify
    // -----------------------------------------------------------------------
    WCHAR qout[URL94_MAX_URL];
    BOOL was_search = TRUE;
    BOOL was_corrected = TRUE;

    CHECK(p_iurl_qualify(NULL, 0, qout, &was_search, &was_corrected) == HR_INVALIDARG);
    CHECK(was_search == FALSE && was_corrected == FALSE);
    CHECK(p_iurl_qualify(L"https://example.invalid", 0, NULL, NULL, NULL) == HR_INVALIDARG);
    CHECK(p_iurl_qualify((LPCWSTR)(uintptr_t)0x1234, 0, qout, NULL, NULL) == HR_POINTER);
    CHECK(p_iurl_qualify(L"https://example.invalid", 0, (LPWSTR)ro_page, NULL, NULL) == HR_POINTER);
    CHECK(p_iurl_qualify(L"https://example.invalid", 0, qout, (BOOL *)ro_page, NULL) == HR_POINTER);
    CHECK(p_iurl_qualify(L"https://example.invalid", 0, qout, NULL, (BOOL *)ro_page) == HR_POINTER);

    // Autocorrect + canonicalize + unaligned BOOL outputs.
    BYTE search_raw[8];
    BYTE corr_raw[8];
    memset(search_raw, 0x5A, sizeof(search_raw));
    memset(corr_raw, 0x5A, sizeof(corr_raw));
    BOOL *unaligned_search = (BOOL *)(void *)(search_raw + 1);
    BOOL *unaligned_corr = (BOOL *)(void *)(corr_raw + 1);

    memset(qout, 0, sizeof(qout));
    CHECK(p_iurl_qualify(
        L"htp://example.invalid/a/../b",
        UQF_AUTOCORRECT | UQF_CANONICALIZE,
        qout,
        unaligned_search,
        unaligned_corr) == HR_OK);
    CHECK(wcscmp(qout, L"http://example.invalid/b") == 0);
    BOOL got_search = TRUE;
    BOOL got_corr = FALSE;
    memcpy(&got_search, search_raw + 1, sizeof(BOOL));
    memcpy(&got_corr, corr_raw + 1, sizeof(BOOL));
    CHECK(got_search == FALSE && got_corr == TRUE);
    CHECK(search_raw[0] == 0x5A && search_raw[5] == 0x5A);
    CHECK(corr_raw[0] == 0x5A && corr_raw[5] == 0x5A);

    // In-place aliasing (dst == src).
    WCHAR inplace[128];
    wcscpy(inplace, L"https://example.invalid/same");
    CHECK(p_iurl_qualify(inplace, 0, inplace, NULL, NULL) == HR_OK);
    CHECK(wcscmp(inplace, L"https://example.invalid/same") == 0);

    // Local drive path -> file:/// URL.
    memset(qout, 0, sizeof(qout));
    CHECK(p_iurl_qualify(L"C:\\Temp\\demo.txt", 0, qout, &was_search, &was_corrected) == HR_OK);
    CHECK(wcscmp(qout, L"file:///C:/Temp/demo.txt") == 0);
    CHECK(was_search == FALSE && was_corrected == FALSE);

    // UQF_IGNORE_FILEPATHS prevents file:/// conversion.
    CHECK(p_iurl_qualify(
        L"C:\\Temp\\demo.txt",
        UQF_IGNORE_FILEPATHS | UQF_GUESS_PROTOCOL,
        qout,
        NULL,
        NULL) == HR_URL_BAD_SYNTAX);

    // Scheme guessing + canonicalize.
    memset(qout, 0, sizeof(qout));
    CHECK(p_iurl_qualify(
        L"www.example.invalid/x/../y",
        UQF_GUESS_PROTOCOL | UQF_CANONICALIZE,
        qout,
        NULL,
        NULL) == HR_OK);
    CHECK(wcscmp(qout, L"http://www.example.invalid/y") == 0);

    memset(qout, 0, sizeof(qout));
    CHECK(p_iurl_qualify(L"ftp.example.invalid", UQF_GUESS_PROTOCOL, qout, NULL, NULL) == HR_OK);
    CHECK(wcscmp(qout, L"ftp://ftp.example.invalid") == 0);

    // Unknown prefix: UQF_GUESS_PROTOCOL alone fails; with UQF_USE_DEFAULT_PROTOCOL applies http://.
    CHECK(p_iurl_qualify(L"example.invalid", UQF_GUESS_PROTOCOL, qout, NULL, NULL) == HR_URL_BAD_SYNTAX);
    memset(qout, 0, sizeof(qout));
    CHECK(p_iurl_qualify(
        L"example.invalid",
        UQF_GUESS_PROTOCOL | UQF_USE_DEFAULT_PROTOCOL,
        qout,
        &was_search,
        &was_corrected) == HR_OK);
    CHECK(wcscmp(qout, L"http://example.invalid") == 0);
    CHECK(was_search == FALSE && was_corrected == FALSE);

    // -----------------------------------------------------------------------
    // 4. #183 SHMapNbspToSp
    // -----------------------------------------------------------------------
    char ansi_buf[32];
    memset(ansi_buf, 0x5A, sizeof(ansi_buf));
    WCHAR nbsp_str[] = { L'o', L'n', L'e', 0x00a0, L't', L'w', L'o', 0x00a0, L'3', 0 };
    CHECK(p_map_nbsp(NULL, ansi_buf, sizeof(ansi_buf)) == HR_FAIL);
    CHECK(p_map_nbsp(nbsp_str, NULL, sizeof(ansi_buf)) == HR_FAIL);
    CHECK(p_map_nbsp(nbsp_str, ansi_buf, 0) == HR_FAIL);
    CHECK(p_map_nbsp((LPCWSTR)(uintptr_t)0x1234, ansi_buf, sizeof(ansi_buf)) == HR_FAIL);
    CHECK(p_map_nbsp(nbsp_str, (LPSTR)ro_page, 16) == HR_FAIL);

    // No NBSP -> S_FALSE and buffer untouched.
    CHECK(p_map_nbsp(L"plain text", ansi_buf, sizeof(ansi_buf)) == HR_FALSE);
    CHECK((BYTE)ansi_buf[0] == 0x5A && (BYTE)ansi_buf[15] == 0x5A);
    CHECK(p_map_nbsp(L"", ansi_buf, sizeof(ansi_buf)) == HR_FALSE);
    CHECK((BYTE)ansi_buf[0] == 0x5A);

    // Negative cbsz -> S_FALSE and buffer untouched.
    CHECK(p_map_nbsp(nbsp_str, ansi_buf, -1) == HR_FALSE);
    CHECK((BYTE)ansi_buf[0] == 0x5A);

    // Positive NBSP mapping into unaligned buffer + unaligned wide input.
    BYTE unaligned_wide_in[64];
    memset(unaligned_wide_in, 0xA5, sizeof(unaligned_wide_in));
    memcpy(unaligned_wide_in + 1, nbsp_str, sizeof(nbsp_str));
    BYTE unaligned_ansi_out[32];
    memset(unaligned_ansi_out, 0x5A, sizeof(unaligned_ansi_out));
    CHECK(p_map_nbsp(
        (LPCWSTR)(const void *)(unaligned_wide_in + 1),
        (LPSTR)(unaligned_ansi_out + 1),
        24) == HR_OK);
    CHECK(unaligned_ansi_out[0] == 0x5A);
    CHECK(strcmp((const char *)(unaligned_ansi_out + 1), "one two 3") == 0);

    // Truncation writes NUL at lpbuf[cbsz - 1] and returns S_OK.
    WCHAR tight_in[] = { L'a', L'l', L'p', L'h', L'a', 0x00a0, L'b', L'e', L't', L'a', 0 };
    BYTE tight_out[12];
    memset(tight_out, 0x5A, sizeof(tight_out));
    CHECK(p_map_nbsp(tight_in, (LPSTR)tight_out, 8) == HR_OK);
    CHECK(memcmp(tight_out, "alpha b\0", 8) == 0);
    CHECK(tight_out[8] == 0x5A);

    // Lone UTF-16 surrogate triggers default char -> returns S_FALSE.
    WCHAR lone_surr[] = { L'a', 0x00a0, 0xd800, 0 };
    char surr_out[16];
    CHECK(p_map_nbsp(lone_surr, surr_out, sizeof(surr_out)) == HR_FALSE);

    // -----------------------------------------------------------------------
    // 5. #198 IsErrorUrl
    // -----------------------------------------------------------------------
    CHECK(p_is_error_url(NULL) == FALSE);
    CHECK(p_is_error_url((LPCWSTR)(uintptr_t)0x1234) == FALSE);
    CHECK(p_is_error_url(L"") == FALSE);
    CHECK(p_is_error_url(L"res://shdoclc.dll") == FALSE);
    CHECK(p_is_error_url(L"http://example.invalid/http_404.htm") == FALSE);
    CHECK(p_is_error_url(L"RES://shdoclc.dll/http_404.htm") == FALSE);
    CHECK(p_is_error_url(L"res://shdoclc.dll/HTTP_404.HTM") == FALSE);
    CHECK(p_is_error_url(L"res://shdoclc.dll/other.htm") == FALSE);
    CHECK(p_is_error_url(L"res://shdoclc.dll/23/http_404.htm") == FALSE);

    static const WCHAR *const error_pages[] = {
        L"http_404.htm", L"dnserror.htm", L"navcancl.htm", L"syntax.htm",
        L"http_400.htm", L"http_403.htm", L"http_gen.htm", L"http_406.htm",
        L"servbusy.htm", L"http_410.htm", L"http_500.htm", L"http_501.htm",
        L"offcancl.htm", L"cacheerr.htm"
    };
    for (size_t i = 0; i < sizeof(error_pages) / sizeof(error_pages[0]); ++i) {
        WCHAR err_url[128];
        wcscpy(err_url, L"res://shdoclc.dll/");
        wcscat(err_url, error_pages[i]);
        wcscat(err_url, L"#http://example.invalid/");
        BYTE raw_err[260];
        memset(raw_err, 0x5A, sizeof(raw_err));
        memcpy(raw_err + 1, err_url, (wcslen(err_url) + 1) * sizeof(WCHAR));
        CHECK(p_is_error_url((LPCWSTR)(const void *)(raw_err + 1)) == TRUE);
    }

    // -----------------------------------------------------------------------
    // 6. #210 UrlHitsNetW
    // -----------------------------------------------------------------------
    CHECK(p_url_hits_net_w(NULL) == FALSE);
    CHECK(p_url_hits_net_w((LPCWSTR)(uintptr_t)0x1234) == FALSE);
    CHECK(p_url_hits_net_w(L"") == FALSE);

    static const WCHAR *const net_urls[] = {
        L"http://example.invalid/",
        L"HTTPS://example.invalid/secure",
        L"ftp://example.invalid/pub",
        L"gopher://example.invalid/",
        L"telnet://example.invalid/",
        L"wais://example.invalid/db"
    };
    for (size_t i = 0; i < sizeof(net_urls) / sizeof(net_urls[0]); ++i) {
        BYTE raw_net[128];
        memset(raw_net, 0xA5, sizeof(raw_net));
        memcpy(raw_net + 1, net_urls[i], (wcslen(net_urls[i]) + 1) * sizeof(WCHAR));
        CHECK(p_url_hits_net_w((LPCWSTR)(const void *)(raw_net + 1)) == TRUE);
    }

    static const WCHAR *const local_urls[] = {
        L"file:///C:/Temp/doc.txt",
        L"res://shdoclc.dll/http_404.htm",
        L"about:blank",
        L"javascript:void(0)",
        L"vbscript:MsgBox(1)",
        L"mailto:user@example.invalid",
        L"customproto://local/item"
    };
    for (size_t i = 0; i < sizeof(local_urls) / sizeof(local_urls[0]); ++i) {
        CHECK(p_url_hits_net_w(local_urls[i]) == FALSE);
    }

    // -----------------------------------------------------------------------
    // 7. #226 IEIsLinkSafe
    // -----------------------------------------------------------------------
    CHECK(p_ie_is_link_safe(NULL, NULL, 0) == TRUE);
    CHECK(p_ie_is_link_safe(NULL, (const void *)(uintptr_t)0x1234, 0) == TRUE);
    CHECK(p_ie_is_link_safe(NULL, fs_htm, 0) == TRUE);
    CHECK(p_ie_is_link_safe(NULL, pidl_root, 0) == TRUE);
    CHECK(p_ie_is_link_safe(NULL, pidl_wide, 0) == TRUE);
    CHECK(p_ie_is_link_safe(NULL, pidl_ansi, 1) == TRUE);

    BYTE pidl_js_w[256];
    BYTE pidl_js_a[256];
    BYTE pidl_vb_w[256];
    BYTE pidl_vb_a[256];
    size_t js_w_sz = build_url_pidl_wide(pidl_js_w, sizeof(pidl_js_w), L"JavaScript:alert(1)");
    CHECK(js_w_sz > 0);
    CHECK(build_url_pidl_ansi(pidl_js_a, sizeof(pidl_js_a), "javascript:void(0)") > 0);
    CHECK(build_url_pidl_wide(pidl_vb_w, sizeof(pidl_vb_w), L"VBScript:MsgBox(1)") > 0);
    CHECK(build_url_pidl_ansi(pidl_vb_a, sizeof(pidl_vb_a), "vbscript:window.close()") > 0);

    CHECK(p_ie_is_link_safe(NULL, pidl_js_w, 0) == FALSE);
    CHECK(p_ie_is_link_safe(NULL, pidl_js_a, 1) == FALSE);
    CHECK(p_ie_is_link_safe(NULL, pidl_vb_w, 0) == FALSE);
    CHECK(p_ie_is_link_safe(NULL, pidl_vb_a, 2) == FALSE);

    memset(pidl_unaligned, 0x5A, sizeof(pidl_unaligned));
    memcpy(pidl_unaligned + 1, pidl_js_w, js_w_sz);
    CHECK(p_ie_is_link_safe(NULL, pidl_unaligned + 1, 0) == FALSE);

    // Cleanup guest resources.
    p_il_free(fs_htm);
    p_il_free(fs_xml);
    p_il_free(fs_txt);
    p_reg_delete(HKEY_CLASSES_ROOT, L".url94htm");
    p_reg_delete(HKEY_CLASSES_ROOT, L".url94xml");
    p_reg_delete(HKEY_CLASSES_ROOT, L".url94txt");
    CHECK(DeleteFileW(path_htm));
    CHECK(DeleteFileW(path_xml));
    CHECK(DeleteFileW(path_txt));
    CHECK(RemoveDirectoryW(work_dir));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(FreeLibrary(advapi32));
    CHECK(FreeLibrary(shell32));
    CHECK(FreeLibrary(shdocvw));

    puts("PASS zero_url94");
    return 0;
}
