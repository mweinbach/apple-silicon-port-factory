// Dynamic Win64 guest test for kernelbase.dll process DLL/EXE search-path
// cache and invalidation exports (Win7 SP1 x64 kernelbase.dll 6.1.7601.17514):
//   BaseGetProcessDllPath                (ord #30, RVA 0xee00)
//   BaseGetProcessExePath                (ord #31, RVA 0x164d0)
//   BaseInvalidateDllSearchPathCache     (ord #32, RVA 0x3f990)
//   BaseInvalidateProcessSearchPathCache (ord #33, RVA 0x3f970)
//   BaseReleaseProcessDllPath            (ord #34, RVA 0xee70)
//   BaseReleaseProcessExePath            (ord #35, RVA 0x16530)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name)

typedef LONG NTSTATUS;
#define STATUS_SUCCESS_VAL           ((NTSTATUS)0x00000000L)
#define STATUS_INVALID_PARAMETER_VAL ((NTSTATUS)0xC000000DL)
#define UNCACHED_COOKIE_VAL          ((ULONG_PTR)(~(ULONG_PTR)0))

typedef LPWSTR   (WINAPI *BaseGetProcessDllPathFn)(LPCWSTR, LPVOID, ULONG_PTR *);
typedef LPWSTR   (WINAPI *BaseGetProcessExePathFn)(LPCWSTR, ULONG_PTR *);
typedef NTSTATUS (WINAPI *BaseReleaseProcessPathFn)(LPWSTR, ULONG_PTR);
typedef NTSTATUS (WINAPI *BaseInvalidateCacheFn)(void);
typedef BOOL     (WINAPI *SetDllDirectoryWFn)(LPCWSTR);

static int pack_odd_wide(unsigned char *raw, size_t cap, const wchar_t *src, LPCWSTR *out_ptr) {
    size_t n = wcslen(src) + 1;
    size_t bytes = n * sizeof(wchar_t);
    CHECK(bytes + 2 <= cap);
    memset(raw, 0xA5, cap);
    memcpy(raw + 1, src, bytes);
    *out_ptr = (LPCWSTR)(const void *)(raw + 1);
    return 0;
}

static int pack_odd_env2(
    unsigned char *raw,
    size_t cap,
    const wchar_t *e1,
    const wchar_t *e2,
    LPVOID *out_ptr
) {
    size_t pos = 1;
    memset(raw, 0x5A, cap);
    if (e1) {
        size_t b1 = (wcslen(e1) + 1) * sizeof(wchar_t);
        CHECK(pos + b1 + 4 <= cap);
        memcpy(raw + pos, e1, b1);
        pos += b1;
    }
    if (e2) {
        size_t b2 = (wcslen(e2) + 1) * sizeof(wchar_t);
        CHECK(pos + b2 + 4 <= cap);
        memcpy(raw + pos, e2, b2);
        pos += b2;
    }
    wchar_t z = 0;
    memcpy(raw + pos, &z, sizeof(z));
    *out_ptr = (LPVOID)(raw + 1);
    return 0;
}

static int extract_exe_dir(wchar_t *out_dir, size_t cap) {
    wchar_t full[512];
    memset(full, 0, sizeof(full));
    DWORD n = GetModuleFileNameW(NULL, full, 512);
    CHECK(n > 0 && n < 512);
    const wchar_t *first = NULL;
    const wchar_t *last = NULL;
    for (DWORD i = 0; i < n; ++i) {
        if (full[i] == L'\\' || full[i] == L'/') {
            if (!first) first = full + i;
            last = full + i;
        }
    }
    CHECK(first != NULL && last != NULL);
    size_t len = (first == last) ? (size_t)(last - full + 1) : (size_t)(last - full);
    CHECK(len + 1 <= cap);
    memcpy(out_dir, full, len * sizeof(wchar_t));
    out_dir[len] = 0;
    return 0;
}

static int join2_w(wchar_t *dst, size_t cap, const wchar_t *a, const wchar_t *b) {
    size_t la = wcslen(a);
    size_t lb = wcslen(b);
    CHECK(la + lb + 1 <= cap);
    memcpy(dst, a, la * sizeof(wchar_t));
    memcpy(dst + la, b, (lb + 1) * sizeof(wchar_t));
    return 0;
}

static BOOL starts_with_w(const wchar_t *s, const wchar_t *prefix) {
    size_t n = wcslen(prefix);
    return wcsncmp(s, prefix, n) == 0;
}

static BOOL ends_with_w(const wchar_t *s, const wchar_t *suffix) {
    size_t sl = wcslen(s);
    size_t fl = wcslen(suffix);
    return sl >= fl && wcscmp(s + sl - fl, suffix) == 0;
}

int main(void) {
    HMODULE kb  = LoadLibraryA("kernelbase.dll");
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    CHECK(kb && k32 && is_port_builtin(kb) && is_port_builtin(k32));

    BIND(kb,  BaseGetProcessDllPath,                BaseGetProcessDllPathFn);
    BIND(kb,  BaseGetProcessExePath,                BaseGetProcessExePathFn);
    BIND(kb,  BaseReleaseProcessDllPath,            BaseReleaseProcessPathFn);
    BIND(kb,  BaseReleaseProcessExePath,            BaseReleaseProcessPathFn);
    BIND(kb,  BaseInvalidateDllSearchPathCache,     BaseInvalidateCacheFn);
    BIND(kb,  BaseInvalidateProcessSearchPathCache, BaseInvalidateCacheFn);
    BIND(k32, SetDllDirectoryW,                     SetDllDirectoryWFn);

    wchar_t exe_dir[512];
    CHECK(extract_exe_dir(exe_dir, 512) == 0);

    wchar_t orig_path[2048];
    DWORD orig_path_len = GetEnvironmentVariableW(L"PATH", orig_path, 2048);
    BOOL had_orig_path = (orig_path_len > 0 && orig_path_len < 2048);

    wchar_t orig_no_cwd[64];
    DWORD orig_no_cwd_len = GetEnvironmentVariableW(L"NoDefaultCurrentDirectoryInExePath", orig_no_cwd, 64);
    BOOL had_orig_no_cwd = (orig_no_cwd_len > 0 && orig_no_cwd_len < 64);

    CHECK(SetEnvironmentVariableW(L"PATH", L"C:\\Local71PathA;C:\\Local71PathB"));
    CHECK(SetEnvironmentVariableW(L"NoDefaultCurrentDirectoryInExePath", NULL));
    CHECK(pSetDllDirectoryW(NULL));

    // Allocate RW + RO adjacent pages for pointer-validation checks.
    unsigned char *pages = (unsigned char *)VirtualAlloc(
        NULL, 32768, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + 16384, 16384, PAGE_READONLY, &old_prot));

    // ------------------------------------------------------------------
    // 1. Pointer validation (NULL, unmapped, RO, straddling RW->RO)
    // ------------------------------------------------------------------
    {
        ULONG_PTR sentinel = (ULONG_PTR)0x1122334455667788ULL;
        SetLastError(0x13572468u);

        CHECK(pBaseGetProcessDllPath(NULL, NULL, NULL) == NULL);
        CHECK(pBaseGetProcessDllPath(NULL, NULL, (ULONG_PTR *)(uintptr_t)0x1000u) == NULL);
        CHECK(pBaseGetProcessDllPath(NULL, NULL, (ULONG_PTR *)(void *)(pages + 16384)) == NULL);
        CHECK(pBaseGetProcessDllPath(NULL, NULL, (ULONG_PTR *)(void *)(pages + 16380)) == NULL);
        CHECK(pBaseGetProcessDllPath((LPCWSTR)(uintptr_t)0x1000u, NULL, &sentinel) == NULL);
        CHECK(sentinel == (ULONG_PTR)0x1122334455667788ULL);
        CHECK(pBaseGetProcessDllPath(NULL, (LPVOID)(uintptr_t)0x1000u, &sentinel) == NULL);
        CHECK(sentinel == (ULONG_PTR)0x1122334455667788ULL);

        CHECK(pBaseGetProcessExePath(NULL, NULL) == NULL);
        CHECK(pBaseGetProcessExePath(NULL, (ULONG_PTR *)(uintptr_t)0x1000u) == NULL);
        CHECK(pBaseGetProcessExePath(NULL, (ULONG_PTR *)(void *)(pages + 16384)) == NULL);
        CHECK(pBaseGetProcessExePath(NULL, (ULONG_PTR *)(void *)(pages + 16380)) == NULL);
        CHECK(pBaseGetProcessExePath((LPCWSTR)(uintptr_t)0x1000u, &sentinel) == NULL);
        CHECK(sentinel == (ULONG_PTR)0x1122334455667788ULL);

        CHECK(GetLastError() == 0x13572468u);
    }

    // ------------------------------------------------------------------
    // 2. BaseGetProcessDllPath caching, unaligned cookie, invalidation,
    //    refcounted retirement, SetDllDirectoryW, custom module & env
    // ------------------------------------------------------------------
    {
        SetLastError(0xCAFE0071u);
        CHECK(pBaseInvalidateDllSearchPathCache() == STATUS_SUCCESS_VAL);

        unsigned char raw_cookie[10];
        memset(raw_cookie, 0xCC, sizeof(raw_cookie));
        LPWSTR p1 = pBaseGetProcessDllPath(NULL, NULL, (ULONG_PTR *)(void *)(raw_cookie + 1));
        CHECK(p1 != NULL);
        CHECK(raw_cookie[0] == 0xCC && raw_cookie[9] == 0xCC);
        ULONG_PTR c1 = 0;
        memcpy(&c1, raw_cookie + 1, sizeof(c1));
        CHECK(c1 != 0 && c1 != UNCACHED_COOKIE_VAL);

        wchar_t expected_prefix[640];
        CHECK(join2_w(
            expected_prefix, 640, exe_dir,
            L";C:\\Windows\\system32;C:\\Windows\\system;C:\\Windows;.;C:\\Local71PathA;C:\\Local71PathB"
        ) == 0);
        CHECK(wcscmp(p1, expected_prefix) == 0);

        // Cache hit returns identical buffer pointer and cookie.
        ULONG_PTR c2 = 0;
        LPWSTR p2 = pBaseGetProcessDllPath(NULL, NULL, &c2);
        CHECK(p2 == p1 && c2 == c1);

        // Invalidate while 2 readers are active: old buffer stays alive, new call rebuilds.
        CHECK(pBaseInvalidateDllSearchPathCache() == STATUS_SUCCESS_VAL);
        CHECK(wcscmp(p1, expected_prefix) == 0);

        ULONG_PTR c3 = 0;
        LPWSTR p3 = pBaseGetProcessDllPath(NULL, NULL, &c3);
        CHECK(p3 != NULL && p3 != p1 && c3 != c1 && c3 != UNCACHED_COOKIE_VAL);
        CHECK(wcscmp(p3, expected_prefix) == 0);

        // Releasing reader 1 leaves reader 2 alive; double-release fails with STATUS_INVALID_PARAMETER.
        CHECK(pBaseReleaseProcessDllPath(p1, c1) == STATUS_SUCCESS_VAL);
        CHECK(wcscmp(p2, expected_prefix) == 0);
        CHECK(pBaseReleaseProcessDllPath(p2, c2) == STATUS_SUCCESS_VAL);
        CHECK(pBaseReleaseProcessDllPath(p2, c2) == STATUS_INVALID_PARAMETER_VAL);
        CHECK(pBaseReleaseProcessDllPath(p3, c3) == STATUS_SUCCESS_VAL);
        CHECK(pBaseReleaseProcessDllPath(NULL, 0) == STATUS_SUCCESS_VAL);
        CHECK(pBaseReleaseProcessDllPath((LPWSTR)(void *)pages, UNCACHED_COOKIE_VAL) == STATUS_INVALID_PARAMETER_VAL);
        CHECK(GetLastError() == 0xCAFE0071u);

        // SetDllDirectoryW non-empty places dir right after exe_dir and removes '.'.
        CHECK(pSetDllDirectoryW(L"C:\\Local71DllDir"));
        SetLastError(0xCAFE0072u);
        ULONG_PTR c_dir = 0;
        LPWSTR p_dir = pBaseGetProcessDllPath(NULL, NULL, &c_dir);
        CHECK(p_dir != NULL && c_dir != 0 && c_dir != UNCACHED_COOKIE_VAL);
        wchar_t expected_dir[640];
        CHECK(join2_w(
            expected_dir, 640, exe_dir,
            L";C:\\Local71DllDir;C:\\Windows\\system32;C:\\Windows\\system;C:\\Windows;C:\\Local71PathA;C:\\Local71PathB"
        ) == 0);
        CHECK(wcscmp(p_dir, expected_dir) == 0);
        CHECK(pBaseReleaseProcessDllPath(p_dir, c_dir) == STATUS_SUCCESS_VAL);
        CHECK(GetLastError() == 0xCAFE0072u);

        // SetDllDirectoryW("") removes '.' without inserting an empty segment.
        CHECK(pSetDllDirectoryW(L""));
        ULONG_PTR c_empty = 0;
        LPWSTR p_empty = pBaseGetProcessDllPath(NULL, NULL, &c_empty);
        CHECK(p_empty != NULL && c_empty != 0 && c_empty != UNCACHED_COOKIE_VAL);
        wchar_t expected_empty[640];
        CHECK(join2_w(
            expected_empty, 640, exe_dir,
            L";C:\\Windows\\system32;C:\\Windows\\system;C:\\Windows;C:\\Local71PathA;C:\\Local71PathB"
        ) == 0);
        CHECK(wcscmp(p_empty, expected_empty) == 0);
        CHECK(pBaseReleaseProcessDllPath(p_empty, c_empty) == STATUS_SUCCESS_VAL);
        CHECK(pSetDllDirectoryW(NULL));

        // Unaligned custom module paths: nested strips '\', root keeps '\', bare uses exe_dir.
        unsigned char mod_raw[128];
        LPCWSTR mod_odd = NULL;
        CHECK(pack_odd_wide(mod_raw, sizeof(mod_raw), L"C:\\Local71Mod\\Sub\\plug.dll", &mod_odd) == 0);
        ULONG_PTR c_mod = 0;
        LPWSTR p_mod = pBaseGetProcessDllPath(mod_odd, NULL, &c_mod);
        CHECK(p_mod != NULL && c_mod == UNCACHED_COOKIE_VAL);
        CHECK(starts_with_w(p_mod, L"C:\\Local71Mod\\Sub;C:\\Windows\\system32;"));
        CHECK(pBaseReleaseProcessDllPath(p_mod, c_mod) == STATUS_SUCCESS_VAL);
        CHECK(pBaseReleaseProcessDllPath(p_mod, c_mod) == STATUS_INVALID_PARAMETER_VAL);

        CHECK(pack_odd_wide(mod_raw, sizeof(mod_raw), L"D:\\rootmod.dll", &mod_odd) == 0);
        ULONG_PTR c_root = 0;
        LPWSTR p_root = pBaseGetProcessDllPath(mod_odd, NULL, &c_root);
        CHECK(p_root != NULL && c_root == UNCACHED_COOKIE_VAL);
        CHECK(starts_with_w(p_root, L"D:\\;C:\\Windows\\system32;"));
        CHECK(pBaseReleaseProcessDllPath(p_root, c_root) == STATUS_SUCCESS_VAL);

        CHECK(pack_odd_wide(mod_raw, sizeof(mod_raw), L"nobackslash.dll", &mod_odd) == 0);
        ULONG_PTR c_bare = 0;
        LPWSTR p_bare = pBaseGetProcessDllPath(mod_odd, NULL, &c_bare);
        CHECK(p_bare != NULL && c_bare != 0 && c_bare != UNCACHED_COOKIE_VAL);
        CHECK(wcscmp(p_bare, expected_prefix) == 0);
        CHECK(pBaseReleaseProcessDllPath(p_bare, c_bare) == STATUS_SUCCESS_VAL);

        // Unaligned custom UTF-16 environment blocks (with PATH and without PATH).
        unsigned char env_raw[256];
        LPVOID env_odd = NULL;
        CHECK(pack_odd_env2(env_raw, sizeof(env_raw), L"ALPHA=1", L"pAtH=E:\\Local71Env", &env_odd) == 0);
        ULONG_PTR c_env = 0;
        LPWSTR p_env = pBaseGetProcessDllPath(NULL, env_odd, &c_env);
        CHECK(p_env != NULL && c_env == UNCACHED_COOKIE_VAL);
        CHECK(ends_with_w(p_env, L";.;E:\\Local71Env"));
        CHECK(pBaseReleaseProcessDllPath(p_env, c_env) == STATUS_SUCCESS_VAL);

        CHECK(pack_odd_env2(env_raw, sizeof(env_raw), L"ONLYKEY=9", NULL, &env_odd) == 0);
        ULONG_PTR c_nopath = 0;
        LPWSTR p_nopath = pBaseGetProcessDllPath(NULL, env_odd, &c_nopath);
        CHECK(p_nopath != NULL && c_nopath == UNCACHED_COOKIE_VAL);
        CHECK(ends_with_w(p_nopath, L";."));
        CHECK(pBaseReleaseProcessDllPath(p_nopath, c_nopath) == STATUS_SUCCESS_VAL);
    }

    // ------------------------------------------------------------------
    // 3. BaseGetProcessExePath, NoDefaultCurrentDirectoryInExePath,
    //    cross-domain release rejection, and ProcessSearchPath invalidation
    // ------------------------------------------------------------------
    {
        SetLastError(0xBEEF0071u);
        CHECK(pBaseInvalidateProcessSearchPathCache() == STATUS_SUCCESS_VAL);

        unsigned char raw_cookie[10];
        memset(raw_cookie, 0x33, sizeof(raw_cookie));
        LPWSTR pe1 = pBaseGetProcessExePath(L"cmd.exe", (ULONG_PTR *)(void *)(raw_cookie + 1));
        CHECK(pe1 != NULL);
        CHECK(raw_cookie[0] == 0x33 && raw_cookie[9] == 0x33);
        ULONG_PTR ce1 = 0;
        memcpy(&ce1, raw_cookie + 1, sizeof(ce1));
        CHECK(ce1 != 0 && ce1 != UNCACHED_COOKIE_VAL);

        wchar_t expected_exe_cwd[640];
        CHECK(join2_w(
            expected_exe_cwd, 640, exe_dir,
            L";.;C:\\Windows\\system32;C:\\Windows\\system;C:\\Windows;C:\\Local71PathA;C:\\Local71PathB"
        ) == 0);
        CHECK(wcscmp(pe1, expected_exe_cwd) == 0);

        // Cross-domain release must be rejected without touching the Exe entry.
        CHECK(pBaseReleaseProcessDllPath(pe1, ce1) == STATUS_INVALID_PARAMETER_VAL);
        CHECK(pBaseReleaseProcessExePath(pe1, ce1) == STATUS_SUCCESS_VAL);
        CHECK(pBaseReleaseProcessExePath(pe1, ce1) == STATUS_INVALID_PARAMETER_VAL);
        CHECK(pBaseReleaseProcessExePath(NULL, 0) == STATUS_SUCCESS_VAL);
        CHECK(GetLastError() == 0xBEEF0071u);

        // Enable NoDefaultCurrentDirectoryInExePath: bare omits '.', qualified keeps '.'.
        CHECK(SetEnvironmentVariableW(L"NoDefaultCurrentDirectoryInExePath", L"1"));
        SetLastError(0xBEEF0072u);

        unsigned char exe_raw[128];
        LPCWSTR bare_odd = NULL;
        CHECK(pack_odd_wide(exe_raw, sizeof(exe_raw), L"tool.exe", &bare_odd) == 0);
        ULONG_PTR c_bare = 0;
        LPWSTR p_bare = pBaseGetProcessExePath(bare_odd, &c_bare);
        CHECK(p_bare != NULL && c_bare != 0 && c_bare != UNCACHED_COOKIE_VAL);
        wchar_t expected_exe_nocwd[640];
        CHECK(join2_w(
            expected_exe_nocwd, 640, exe_dir,
            L";C:\\Windows\\system32;C:\\Windows\\system;C:\\Windows;C:\\Local71PathA;C:\\Local71PathB"
        ) == 0);
        CHECK(wcscmp(p_bare, expected_exe_nocwd) == 0);

        unsigned char qual_raw[128];
        LPCWSTR qual_odd = NULL;
        CHECK(pack_odd_wide(qual_raw, sizeof(qual_raw), L"sub\\tool.exe", &qual_odd) == 0);
        ULONG_PTR c_qual = 0;
        LPWSTR p_qual = pBaseGetProcessExePath(qual_odd, &c_qual);
        CHECK(p_qual != NULL && c_qual == UNCACHED_COOKIE_VAL);
        CHECK(wcscmp(p_qual, expected_exe_cwd) == 0);

        ULONG_PTR c_null = 0;
        LPWSTR p_null = pBaseGetProcessExePath(NULL, &c_null);
        CHECK(p_null != NULL && c_null == UNCACHED_COOKIE_VAL);
        CHECK(wcscmp(p_null, expected_exe_cwd) == 0);

        // BaseInvalidateProcessSearchPathCache retires Exe cache without disturbing Dll cache.
        ULONG_PTR c_dll1 = 0, c_dll2 = 0;
        LPWSTR p_dll1 = pBaseGetProcessDllPath(NULL, NULL, &c_dll1);
        CHECK(p_dll1 != NULL && c_dll1 != 0 && c_dll1 != UNCACHED_COOKIE_VAL);

        CHECK(pBaseInvalidateProcessSearchPathCache() == STATUS_SUCCESS_VAL);

        LPWSTR p_dll2 = pBaseGetProcessDllPath(NULL, NULL, &c_dll2);
        CHECK(p_dll2 == p_dll1 && c_dll2 == c_dll1);

        ULONG_PTR c_bare2 = 0;
        LPWSTR p_bare2 = pBaseGetProcessExePath(bare_odd, &c_bare2);
        CHECK(p_bare2 != NULL && p_bare2 != p_bare && c_bare2 != c_bare && c_bare2 != UNCACHED_COOKIE_VAL);
        CHECK(wcscmp(p_bare2, expected_exe_nocwd) == 0);

        CHECK(pBaseReleaseProcessExePath(p_bare, c_bare) == STATUS_SUCCESS_VAL);
        CHECK(pBaseReleaseProcessExePath(p_qual, c_qual) == STATUS_SUCCESS_VAL);
        CHECK(pBaseReleaseProcessExePath(p_null, c_null) == STATUS_SUCCESS_VAL);
        CHECK(pBaseReleaseProcessExePath(p_bare2, c_bare2) == STATUS_SUCCESS_VAL);
        CHECK(pBaseReleaseProcessDllPath(p_dll1, c_dll1) == STATUS_SUCCESS_VAL);
        CHECK(pBaseReleaseProcessDllPath(p_dll2, c_dll2) == STATUS_SUCCESS_VAL);
        CHECK(GetLastError() == 0xBEEF0072u);
    }

    // Restore guest environment and release test pages.
    CHECK(pSetDllDirectoryW(NULL));
    CHECK(SetEnvironmentVariableW(L"PATH", had_orig_path ? orig_path : NULL));
    CHECK(SetEnvironmentVariableW(L"NoDefaultCurrentDirectoryInExePath", had_orig_no_cwd ? orig_no_cwd : NULL));
    CHECK(pBaseInvalidateDllSearchPathCache() == STATUS_SUCCESS_VAL);
    CHECK(pBaseInvalidateProcessSearchPathCache() == STATUS_SUCCESS_VAL);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    puts("PASS zero_local71");
    return 0;
}
