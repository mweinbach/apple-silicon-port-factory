// Verified Win64 dynamic guest test for win32u!NtGdiWaitForTextReady and
// win32u!NtUserLW_LoadFonts backed by win32u/text166.rs + live gdi32 font table
// and guest HKLM/HKCU registry font catalogs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

typedef BOOL     (WINAPI *WaitForTextReadyFn)(void);
typedef BOOL     (WINAPI *LwLoadFontsFn)(BOOL);
typedef DWORD    (WINAPI *QueryAssocFn)(HDC);
typedef uint64_t (WINAPI *FontCookieFn)(void);
typedef LONG     (WINAPI *GetProcessSessionFontsFn)(HANDLE, HANDLE *, ULONG *, WCHAR *, ULONG *);

typedef HDC     (WINAPI *CreateCompatibleDCFn)(HDC);
typedef BOOL    (WINAPI *DeleteDCFn)(HDC);
typedef HFONT   (WINAPI *CreateFontWFn)(int, int, int, int, int, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, LPCWSTR);
typedef HGDIOBJ (WINAPI *SelectObjectFn)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *DeleteObjectFn)(HGDIOBJ);
typedef DWORD   (WINAPI *GetFontDataFn)(HDC, DWORD, DWORD, LPVOID, DWORD);
typedef BOOL    (WINAPI *GetFontResourceInfoWFn)(LPCWSTR, LPDWORD, LPVOID, DWORD);
typedef BOOL    (WINAPI *RemoveFontResourceWFn)(LPCWSTR);

typedef LSTATUS (WINAPI *RegCreateKeyExWFn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, const LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegDeleteKeyWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

typedef struct {
    WaitForTextReadyFn wait_fn;
    DWORD              sentinel_err;
    volatile BOOL      ok;
} WaitWorkerCtx;

static DWORD WINAPI wait_worker_proc(LPVOID arg) {
    WaitWorkerCtx *ctx = (WaitWorkerCtx *)arg;
    SetLastError(ctx->sentinel_err);
    BOOL res = ctx->wait_fn();
    DWORD after = GetLastError();
    ctx->ok = (res == TRUE && after == ctx->sentinel_err);
    return ctx->ok ? 0u : 1u;
}

static void join_w(WCHAR *dst, const WCHAR *prefix, const WCHAR *suffix) {
    wcscpy(dst, prefix);
    wcscat(dst, suffix);
}

static BOOL write_all_bytes(const WCHAR *path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static BOOL set_reg_sz_val(
    RegCreateKeyExWFn create_fn,
    RegSetValueExWFn set_fn,
    RegCloseKeyFn close_fn,
    HKEY root,
    const WCHAR *subkey,
    const WCHAR *name,
    const WCHAR *value
) {
    HKEY hk = NULL;
    if (create_fn(root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk, NULL) != ERROR_SUCCESS || !hk) {
        return FALSE;
    }
    DWORD cb = (DWORD)((wcslen(value) + 1u) * sizeof(WCHAR));
    LSTATUS rc = set_fn(hk, name, 0, REG_SZ, (const BYTE *)value, cb);
    close_fn(hk);
    return rc == ERROR_SUCCESS;
}

static BOOL set_reg_dword_val(
    RegCreateKeyExWFn create_fn,
    RegSetValueExWFn set_fn,
    RegCloseKeyFn close_fn,
    HKEY root,
    const WCHAR *subkey,
    const WCHAR *name,
    DWORD value
) {
    HKEY hk = NULL;
    if (create_fn(root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk, NULL) != ERROR_SUCCESS || !hk) {
        return FALSE;
    }
    LSTATUS rc = set_fn(hk, name, 0, REG_DWORD, (const BYTE *)&value, sizeof(value));
    close_fn(hk);
    return rc == ERROR_SUCCESS;
}

static void del_reg_val(
    RegOpenKeyExWFn open_fn,
    RegDeleteValueWFn del_fn,
    RegCloseKeyFn close_fn,
    HKEY root,
    const WCHAR *subkey,
    const WCHAR *name
) {
    HKEY hk = NULL;
    if (open_fn(root, subkey, 0, KEY_ALL_ACCESS, &hk) == ERROR_SUCCESS && hk) {
        del_fn(hk, name);
        close_fn(hk);
    }
}

static BOOL is_font_loaded(GetFontResourceInfoWFn info_fn, const WCHAR *path) {
    DWORD sz = 0;
    return info_fn(path, &sz, NULL, 0) != FALSE;
}

static WCHAR ascii_lower_w(WCHAR c) {
    return (c >= L'A' && c <= L'Z') ? (WCHAR)(c + (L'a' - L'A')) : c;
}

static BOOL wcs_contains_ci(const WCHAR *haystack, const WCHAR *needle) {
    size_t nlen = wcslen(needle);
    if (nlen == 0) {
        return TRUE;
    }
    for (const WCHAR *p = haystack; *p != 0; p++) {
        size_t i = 0;
        while (i < nlen && p[i] != 0 && ascii_lower_w(p[i]) == ascii_lower_w(needle[i])) {
            i++;
        }
        if (i == nlen) {
            return TRUE;
        }
    }
    return FALSE;
}

static BOOL session_fonts_contain(GetProcessSessionFontsFn fn, const WCHAR *needle) {
    ULONG n_files = 0;
    ULONG n_wchars = 0;
    LONG st = fn(GetCurrentProcess(), NULL, &n_files, NULL, &n_wchars);
    // A zero-capacity sizing query succeeds. Only a short fill fails.
    if (st != 0 || n_files == 0 || n_wchars == 0) {
        return FALSE;
    }
    HANDLE *handles = (HANDLE *)calloc(n_files, sizeof(HANDLE));
    WCHAR *paths = (WCHAR *)calloc(n_wchars + 1u, sizeof(WCHAR));
    if (!handles || !paths) {
        free(handles);
        free(paths);
        return FALSE;
    }
    ULONG out_files = n_files;
    ULONG out_wchars = n_wchars;
    st = fn(GetCurrentProcess(), handles, &out_files, paths, &out_wchars);
    BOOL found = FALSE;
    if (st == 0) {
        ULONG pos = 0;
        for (ULONG i = 0; i < out_files; i++) {
            if (handles[i] && handles[i] != INVALID_HANDLE_VALUE) {
                CloseHandle(handles[i]);
            }
        }
        while (pos < out_wchars) {
            const WCHAR *entry = paths + pos;
            size_t elen = wcslen(entry);
            if (elen > 0 && wcs_contains_ci(entry, needle)) {
                found = TRUE;
                break;
            }
            pos += (ULONG)(elen + 1u);
        }
    }
    free(handles);
    free(paths);
    return found;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE gdi  = LoadLibraryA("gdi32.dll");
    HMODULE adv  = LoadLibraryA("advapi32.dll");
    CHECK(w32u && gdi && adv);
    CHECK(is_port_builtin(w32u) && is_port_builtin(gdi) && is_port_builtin(adv));

    BIND(w32u, NtGdiWaitForTextReady, WaitForTextReadyFn);
    BIND(w32u, NtUserLW_LoadFonts, LwLoadFontsFn);
    BIND(w32u, NtGdiQueryFontAssocInfo, QueryAssocFn);
    BIND(gdi, EnableEUDC, LwLoadFontsFn);
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(user && is_port_builtin(user));
    BIND(user, LoadRemoteFonts, WaitForTextReadyFn);
    BIND(w32u, NtGdiGetPublicFontTableChangeCookie, FontCookieFn);
    BIND(w32u, NtGdiGetProcessSessionFonts, GetProcessSessionFontsFn);

    BIND(gdi, CreateCompatibleDC, CreateCompatibleDCFn);
    BIND(gdi, DeleteDC, DeleteDCFn);
    BIND(gdi, CreateFontW, CreateFontWFn);
    BIND(gdi, SelectObject, SelectObjectFn);
    BIND(gdi, DeleteObject, DeleteObjectFn);
    BIND(gdi, GetFontData, GetFontDataFn);
    BIND(gdi, GetFontResourceInfoW, GetFontResourceInfoWFn);
    BIND(gdi, RemoveFontResourceW, RemoveFontResourceWFn);

    BIND(adv, RegCreateKeyExW, RegCreateKeyExWFn);
    BIND(adv, RegOpenKeyExW, RegOpenKeyExWFn);
    BIND(adv, RegSetValueExW, RegSetValueExWFn);
    BIND(adv, RegDeleteValueW, RegDeleteValueWFn);
    BIND(adv, RegDeleteKeyW, RegDeleteKeyWFn);
    BIND(adv, RegCloseKey, RegCloseKeyFn);

    // 1. Extract a real TrueType SFNT payload from a live GDI font.
    HDC dc = CreateCompatibleDC(NULL);
    CHECK(dc != NULL);
    HFONT font = CreateFontW(-24, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, L"Arial");
    CHECK(font != NULL);
    HGDIOBJ prev = SelectObject(dc, font);
    CHECK(prev != NULL);
    DWORD sfnt_len = GetFontData(dc, 0, 0, NULL, 0);
    CHECK(sfnt_len > 128u && sfnt_len != 0xFFFFFFFFu);
    BYTE *sfnt = (BYTE *)malloc(sfnt_len);
    CHECK(sfnt != NULL);
    CHECK(GetFontData(dc, 0, 0, sfnt, sfnt_len) == sfnt_len);
    SelectObject(dc, prev);
    DeleteObject(font);
    DeleteDC(dc);

    // 2. Stage real font files and guest registry entries before text startup.
    WCHAR tmp_dir[MAX_PATH];
    DWORD dlen = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(dlen > 0 && dlen < MAX_PATH - 48);

    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(L"C:\\Windows\\Fonts", NULL);

    WCHAR p_hklm_root[MAX_PATH], p_hklm_sub[MAX_PATH], p_hklm_con[MAX_PATH];
    WCHAR p_hklm_late[MAX_PATH], p_hkcu_root[MAX_PATH], p_corrupt[MAX_PATH], p_missing[MAX_PATH];
    const WCHAR *p_marlett = L"C:\\Windows\\Fonts\\marlett.ttf";
    const WCHAR *p_noext_fon = L"C:\\Windows\\Fonts\\text166_noext.FON";

    join_w(p_hklm_root, tmp_dir, L"text166_hklm_root.ttf");
    join_w(p_hklm_sub,  tmp_dir, L"text166_hklm_sub.ttf");
    join_w(p_hklm_con,  tmp_dir, L"text166_hklm_con.ttf");
    join_w(p_hklm_late, tmp_dir, L"text166_hklm_late.ttf");
    join_w(p_hkcu_root, tmp_dir, L"text166_hkcu_root.ttf");
    join_w(p_corrupt,   tmp_dir, L"text166_corrupt.ttf");
    join_w(p_missing,   tmp_dir, L"text166_missing.ttf");

    CHECK(write_all_bytes(p_hklm_root, sfnt, sfnt_len));
    CHECK(write_all_bytes(p_hklm_sub,  sfnt, sfnt_len));
    CHECK(write_all_bytes(p_hklm_con,  sfnt, sfnt_len));
    CHECK(write_all_bytes(p_hklm_late, sfnt, sfnt_len));
    CHECK(write_all_bytes(p_hkcu_root, sfnt, sfnt_len));
    CHECK(write_all_bytes(p_noext_fon, sfnt, sfnt_len));
    static const BYTE bad_bytes[] = "not-a-font";
    CHECK(write_all_bytes(p_corrupt, bad_bytes, (DWORD)(sizeof(bad_bytes) - 1u)));
    DeleteFileW(p_missing);

    static const WCHAR kFonts[] = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts";
    static const WCHAR kFontsSub[] = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts\\Text166Sub";
    static const WCHAR kConsoleFonts[] = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\Console\\RasterFonts";
    static const WCHAR kUserFontsSub[] = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts\\Text166UserSub";

    CHECK(set_reg_sz_val(RegCreateKeyExW, RegSetValueExW, RegCloseKey, HKEY_LOCAL_MACHINE, kFonts,        L"T166Root",    p_hklm_root));
    CHECK(set_reg_sz_val(RegCreateKeyExW, RegSetValueExW, RegCloseKey, HKEY_LOCAL_MACHINE, kFontsSub,     L"T166Sub",     p_hklm_sub));
    CHECK(set_reg_sz_val(RegCreateKeyExW, RegSetValueExW, RegCloseKey, HKEY_LOCAL_MACHINE, kConsoleFonts, L"T166Con",     p_hklm_con));
    CHECK(set_reg_dword_val(RegCreateKeyExW, RegSetValueExW, RegCloseKey, HKEY_LOCAL_MACHINE, kFonts,     L"T166Dword",   0x12345678u));
    CHECK(set_reg_sz_val(RegCreateKeyExW, RegSetValueExW, RegCloseKey, HKEY_LOCAL_MACHINE, kFonts,        L"T166Corrupt", p_corrupt));
    CHECK(set_reg_sz_val(RegCreateKeyExW, RegSetValueExW, RegCloseKey, HKEY_LOCAL_MACHINE, kFonts,        L"T166Missing", p_missing));
    CHECK(set_reg_sz_val(RegCreateKeyExW, RegSetValueExW, RegCloseKey, HKEY_CURRENT_USER,  kFonts,        L"T166User",    p_hkcu_root));
    CHECK(set_reg_sz_val(RegCreateKeyExW, RegSetValueExW, RegCloseKey, HKEY_CURRENT_USER,  kUserFontsSub, L"T166NoExt",   L"text166_noext"));

    CHECK(!is_font_loaded(GetFontResourceInfoW, p_hklm_root));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_hklm_sub));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_hklm_con));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_hkcu_root));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_noext_fon));

    // 3. NtGdiWaitForTextReady drives session startup (initial fonts + local
    //    permanent HKLM fonts) and preserves LastError across main and workers.
    uint64_t c0 = NtGdiGetPublicFontTableChangeCookie();
    SetLastError(0x16601111u);
    CHECK(NtGdiWaitForTextReady() == TRUE);
    CHECK(GetLastError() == 0x16601111u);

    WaitWorkerCtx w1 = { NtGdiWaitForTextReady, 0x1660AAA1u, FALSE };
    WaitWorkerCtx w2 = { NtGdiWaitForTextReady, 0x1660AAA2u, FALSE };
    HANDLE th1 = CreateThread(NULL, 0, wait_worker_proc, &w1, 0, NULL);
    HANDLE th2 = CreateThread(NULL, 0, wait_worker_proc, &w2, 0, NULL);
    CHECK(th1 != NULL && th2 != NULL);
    CHECK(WaitForSingleObject(th1, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(th2, 5000) == WAIT_OBJECT_0);
    CHECK(w1.ok && w2.ok);
    CloseHandle(th1);
    CloseHandle(th2);

    uint64_t c1 = NtGdiGetPublicFontTableChangeCookie();
    CHECK(c1 > c0);
    CHECK(is_font_loaded(GetFontResourceInfoW, p_hklm_root));
    CHECK(is_font_loaded(GetFontResourceInfoW, p_hklm_sub));
    CHECK(is_font_loaded(GetFontResourceInfoW, p_hklm_con));
    CHECK(session_fonts_contain(NtGdiGetProcessSessionFonts, L"text166_hklm_root.ttf"));
    CHECK(session_fonts_contain(NtGdiGetProcessSessionFonts, L"text166_hklm_sub.ttf"));
    CHECK(session_fonts_contain(NtGdiGetProcessSessionFonts, L"text166_hklm_con.ttf"));

    // Negative: HKCU fonts and invalid entries are NOT loaded by local phase.
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_hkcu_root));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_noext_fon));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_corrupt));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_missing));

    // 4. Local NtUserLW_LoadFonts(FALSE) after latch: still loads marlett.ttf
    //    if newly present, but does NOT re-enumerate HKLM permanent fonts.
    CHECK(set_reg_sz_val(RegCreateKeyExW, RegSetValueExW, RegCloseKey, HKEY_LOCAL_MACHINE, kFonts, L"T166Late", p_hklm_late));
    BOOL created_marlett = FALSE;
    if (!is_font_loaded(GetFontResourceInfoW, L"marlett.ttf") &&
        GetFileAttributesW(p_marlett) == INVALID_FILE_ATTRIBUTES) {
        CHECK(write_all_bytes(p_marlett, sfnt, sfnt_len));
        created_marlett = TRUE;
    }

    SetLastError(0x16602222u);
    CHECK(NtUserLW_LoadFonts(FALSE) == TRUE);
    CHECK(GetLastError() == 0x16602222u);
    if (created_marlett) {
        CHECK(is_font_loaded(GetFontResourceInfoW, L"marlett.ttf"));
    }
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_hklm_late));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_hkcu_root));

    // 5. Remote / per-user NtUserLW_LoadFonts(TRUE) enumerates HKCU\...\Fonts
    //    (+ immediate subkeys with .FON fallback) and HKLM\...\Fonts.
    uint64_t c2 = NtGdiGetPublicFontTableChangeCookie();
    SetLastError(0x16603333u);
    CHECK(NtUserLW_LoadFonts(TRUE) == TRUE);
    CHECK(GetLastError() == 0x16603333u);
    uint64_t c3 = NtGdiGetPublicFontTableChangeCookie();
    CHECK(c3 > c2);
    CHECK(is_font_loaded(GetFontResourceInfoW, p_hkcu_root));
    CHECK(is_font_loaded(GetFontResourceInfoW, p_noext_fon));
    CHECK(is_font_loaded(GetFontResourceInfoW, p_hklm_late));
    CHECK(session_fonts_contain(NtGdiGetProcessSessionFonts, L"text166_hkcu_root.ttf"));
    CHECK(session_fonts_contain(NtGdiGetProcessSessionFonts, L"text166_noext.FON"));
    CHECK(session_fonts_contain(NtGdiGetProcessSessionFonts, L"text166_hklm_late.ttf"));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_corrupt));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_missing));

    // Any non-zero BOOL selects remote phase and deduplicates already-live fonts.
    SetLastError(0x16604444u);
    CHECK(NtUserLW_LoadFonts(2) == TRUE);
    CHECK(GetLastError() == 0x16604444u);
    CHECK(NtGdiGetPublicFontTableChangeCookie() == c3);

    // USER32 repeats per-user discovery and enables character associations.
    CHECK(RemoveFontResourceW(p_hkcu_root));
    CHECK(!is_font_loaded(GetFontResourceInfoW, p_hkcu_root));
    dc = CreateCompatibleDC(NULL);
    CHECK(dc != NULL && EnableEUDC(FALSE));
    CHECK(NtGdiQueryFontAssocInfo(dc) == 0);
    CHECK(LoadRemoteFonts());
    CHECK(NtGdiQueryFontAssocInfo(dc) != 0);
    CHECK(is_font_loaded(GetFontResourceInfoW, p_hkcu_root));
    CHECK(DeleteDC(dc));

    // 6. Clean up font registrations, registry entries, and temp files.
    RemoveFontResourceW(p_hklm_root);
    RemoveFontResourceW(p_hklm_sub);
    RemoveFontResourceW(p_hklm_con);
    RemoveFontResourceW(p_hklm_late);
    RemoveFontResourceW(p_hkcu_root);
    RemoveFontResourceW(p_noext_fon);
    if (created_marlett) {
        RemoveFontResourceW(L"marlett.ttf");
        DeleteFileW(p_marlett);
    }

    del_reg_val(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, HKEY_LOCAL_MACHINE, kFonts,        L"T166Root");
    del_reg_val(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, HKEY_LOCAL_MACHINE, kFonts,        L"T166Late");
    del_reg_val(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, HKEY_LOCAL_MACHINE, kFonts,        L"T166Dword");
    del_reg_val(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, HKEY_LOCAL_MACHINE, kFonts,        L"T166Corrupt");
    del_reg_val(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, HKEY_LOCAL_MACHINE, kFonts,        L"T166Missing");
    del_reg_val(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, HKEY_LOCAL_MACHINE, kConsoleFonts, L"T166Con");
    del_reg_val(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, HKEY_CURRENT_USER,  kFonts,        L"T166User");
    del_reg_val(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, HKEY_LOCAL_MACHINE, kFontsSub,     L"T166Sub");
    del_reg_val(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, HKEY_CURRENT_USER,  kUserFontsSub, L"T166NoExt");
    RegDeleteKeyW(HKEY_LOCAL_MACHINE, kFontsSub);
    RegDeleteKeyW(HKEY_CURRENT_USER, kUserFontsSub);

    DeleteFileW(p_hklm_root);
    DeleteFileW(p_hklm_sub);
    DeleteFileW(p_hklm_con);
    DeleteFileW(p_hklm_late);
    DeleteFileW(p_hkcu_root);
    DeleteFileW(p_noext_fon);
    DeleteFileW(p_corrupt);
    free(sfnt);

    puts("PASS zero_text166");
    return 0;
}
