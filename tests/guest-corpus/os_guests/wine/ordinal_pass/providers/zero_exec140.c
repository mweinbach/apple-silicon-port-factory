// Dynamic Win64 positive and negative guest probe for historical shell32.dll:
//   RealShellExecuteA, RealShellExecuteW,
//   RealShellExecuteExA, RealShellExecuteExW.
#include "check.h"

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

typedef HINSTANCE (WINAPI *real_shell_exec_a_fn)(
    HWND, LPCSTR, LPCSTR, LPCSTR, LPCSTR, LPSTR, LPCSTR, LPVOID, INT, HANDLE *);
typedef HINSTANCE (WINAPI *real_shell_exec_w_fn)(
    HWND, LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR, LPWSTR, LPCWSTR, LPVOID, INT, HANDLE *);
typedef HINSTANCE (WINAPI *real_shell_exec_ex_a_fn)(
    HWND, LPCSTR, LPCSTR, LPCSTR, LPCSTR, LPSTR, LPCSTR, LPVOID, INT, HANDLE *, DWORD);
typedef HINSTANCE (WINAPI *real_shell_exec_ex_w_fn)(
    HWND, LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR, LPWSTR, LPCWSTR, LPVOID, INT, HANDLE *, DWORD);

enum {
    EXEC_SE_ERR_FNF = 2,
    EXEC_SE_ERR_PNF = 3,
    EXEC_SE_ERR_ACCESSDENIED = 5,
    EXEC_SE_ERR_BAD_FORMAT = 11,
    EXEC_SE_ERR_NOASSOC = 31,
    EXEC_SE_SUCCESS = 42,
    EXEC_FLAG_SEPVDM = 1,
    EXEC_FLAG_NOCONSOLE = 2,
};

static void wr16(BYTE *p, size_t off, uint16_t v) { memcpy(p + off, &v, sizeof(v)); }
static void wr32(BYTE *p, size_t off, uint32_t v) { memcpy(p + off, &v, sizeof(v)); }

static BOOL write_all_w(const wchar_t *path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static BOOL read_marker_a(const char *path, char *out, DWORD cap, DWORD *out_len) {
    HANDLE h = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD got = 0;
    BOOL ok = ReadFile(h, out, cap - 1, &got, NULL);
    CloseHandle(h);
    if (!ok) return FALSE;
    out[got] = '\0';
    if (out_len) *out_len = got;
    return TRUE;
}

static BOOL eq_ascii_ci(const char *a, const char *b) {
    while (*a && *b) {
        unsigned char ca = (unsigned char)*a++;
        unsigned char cb = (unsigned char)*b++;
        if (ca >= 'A' && ca <= 'Z') ca = (unsigned char)(ca - 'A' + 'a');
        if (cb >= 'A' && cb <= 'Z') cb = (unsigned char)(cb - 'A' + 'a');
        if (ca != cb) return FALSE;
    }
    return *a == '\0' && *b == '\0';
}

static BOOL to_utf8(const wchar_t *w, char *out, int cap) {
    int n = WideCharToMultiByte(CP_UTF8, 0, w, -1, out, cap, NULL, NULL);
    return n > 0 && n <= cap;
}

static void build_pe_stub(BYTE img[256], uint16_t machine, uint16_t chars, uint16_t magic) {
    memset(img, 0, 256);
    img[0] = 'M';
    img[1] = 'Z';
    wr32(img, 0x3C, 0x40u);
    img[0x40] = 'P';
    img[0x41] = 'E';
    wr16(img, 0x44, machine);
    wr16(img, 0x54, 0x70u);
    wr16(img, 0x56, chars);
    wr16(img, 0x58, magic);
}

static unsigned parse_uint(const char *s) {
    unsigned v = 0;
    if (!s || !*s) return 99u;
    while (*s) {
        if (*s < '0' || *s > '9') return 99u;
        v = v * 10u + (unsigned)(*s - '0');
        ++s;
    }
    return v;
}

static int run_child(const char *marker_path, const char *exit_str, const char *token) {
    char cwd[MAX_PATH * 2];
    DWORD n = GetCurrentDirectoryA((DWORD)sizeof(cwd), cwd);
    if (n == 0 || n >= (DWORD)sizeof(cwd)) return 97;

    char line[MAX_PATH * 3];
    int len = snprintf(line, sizeof(line), "%s|%s\n", cwd, token);
    if (len <= 0 || (size_t)len >= sizeof(line)) return 98;

    HANDLE h = CreateFileA(marker_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 96;
    DWORD written = 0;
    BOOL ok = WriteFile(h, line, (DWORD)len, &written, NULL) && written == (DWORD)len;
    CloseHandle(h);
    if (!ok) return 95;
    return (int)parse_uint(exit_str);
}

int main(int argc, char **argv) {
    if (argc >= 5 && strcmp(argv[1], "--child-exec140") == 0) {
        return run_child(argv[2], argv[3], argv[4]);
    }

    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(shell != NULL);
    CHECK(is_port_builtin(shell));

    BIND(shell, real_shell_exec_a_fn, RealShellExecuteA);
    BIND(shell, real_shell_exec_w_fn, RealShellExecuteW);
    BIND(shell, real_shell_exec_ex_a_fn, RealShellExecuteExA);
    BIND(shell, real_shell_exec_ex_w_fn, RealShellExecuteExW);

    wchar_t self_exe[MAX_PATH];
    DWORD self_len = GetModuleFileNameW(NULL, self_exe, MAX_PATH);
    CHECK(self_len > 0 && self_len < MAX_PATH);

    wchar_t temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96);

    DWORD pid = GetCurrentProcessId();
    wchar_t work_root[MAX_PATH];
    wchar_t sub_dir[MAX_PATH];
    wchar_t bare_dir[MAX_PATH];
    wchar_t cwd_dir[MAX_PATH];
    swprintf(work_root, MAX_PATH, L"%lszero_exec140_%lu", temp_root, pid);
    swprintf(sub_dir, MAX_PATH, L"%ls\\sub dir", work_root);
    swprintf(bare_dir, MAX_PATH, L"%ls\\bare", work_root);
    swprintf(cwd_dir, MAX_PATH, L"%ls\\work cwd", work_root);
    CHECK(CreateDirectoryW(work_root, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(sub_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(bare_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(cwd_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    wchar_t child_spaced[MAX_PATH];
    wchar_t child_bare[MAX_PATH];
    swprintf(child_spaced, MAX_PATH, L"%ls\\child tool.exe", sub_dir);
    swprintf(child_bare, MAX_PATH, L"%ls\\bare_child.exe", bare_dir);
    CHECK(CopyFileW(self_exe, child_spaced, FALSE));
    CHECK(CopyFileW(self_exe, child_bare, FALSE));

    wchar_t note_txt[MAX_PATH];
    wchar_t script_bat[MAX_PATH];
    wchar_t bad_exe[MAX_PATH];
    wchar_t pe32_exe[MAX_PATH];
    wchar_t fake_dll[MAX_PATH];
    swprintf(note_txt, MAX_PATH, L"%ls\\note.txt", work_root);
    swprintf(script_bat, MAX_PATH, L"%ls\\script.bat", work_root);
    swprintf(bad_exe, MAX_PATH, L"%ls\\bad.exe", work_root);
    swprintf(pe32_exe, MAX_PATH, L"%ls\\pe32.exe", work_root);
    swprintf(fake_dll, MAX_PATH, L"%ls\\fake_dll.exe", work_root);

    CHECK(write_all_w(note_txt, "plain text\n", 11));
    CHECK(write_all_w(script_bat, "@echo off\r\n", 11));
    CHECK(write_all_w(bad_exe, "#!/bin/sh\necho nope\n", 20));
    {
        BYTE pe32[256];
        build_pe_stub(pe32, 0x014Cu, 0x0002u, 0x010Bu);
        CHECK(write_all_w(pe32_exe, pe32, sizeof(pe32)));

        BYTE dll64[256];
        build_pe_stub(dll64, 0x8664u, 0x2002u, 0x020Bu);
        CHECK(write_all_w(fake_dll, dll64, sizeof(dll64)));
    }

    char work_root_a[MAX_PATH * 2];
    char cwd_dir_a[MAX_PATH * 2];
    char bare_dir_a[MAX_PATH * 2];
    char child_spaced_a[MAX_PATH * 2];
    CHECK(to_utf8(work_root, work_root_a, (int)sizeof(work_root_a)));
    CHECK(to_utf8(cwd_dir, cwd_dir_a, (int)sizeof(cwd_dir_a)));
    CHECK(to_utf8(bare_dir, bare_dir_a, (int)sizeof(bare_dir_a)));
    CHECK(to_utf8(child_spaced, child_spaced_a, (int)sizeof(child_spaced_a)));

    wchar_t m1_w[MAX_PATH], m2_w[MAX_PATH], m3_w[MAX_PATH], m4_w[MAX_PATH];
    char m1_a[MAX_PATH * 2], m2_a[MAX_PATH * 2], m3_a[MAX_PATH * 2], m4_a[MAX_PATH * 2];
    swprintf(m1_w, MAX_PATH, L"%ls\\m1.txt", work_root);
    swprintf(m2_w, MAX_PATH, L"%ls\\m2.txt", work_root);
    swprintf(m3_w, MAX_PATH, L"%ls\\m3.txt", work_root);
    swprintf(m4_w, MAX_PATH, L"%ls\\m4.txt", work_root);
    CHECK(to_utf8(m1_w, m1_a, (int)sizeof(m1_a)));
    CHECK(to_utf8(m2_w, m2_a, (int)sizeof(m2_a)));
    CHECK(to_utf8(m3_w, m3_a, (int)sizeof(m3_a)));
    CHECK(to_utf8(m4_w, m4_a, (int)sizeof(m4_a)));

    // -----------------------------------------------------------------------
    // 1. Positive: RealShellExecuteW (quoted path with spaces, SW_HIDE, handle)
    // -----------------------------------------------------------------------
    {
        wchar_t quoted_exe[MAX_PATH + 4];
        wchar_t params_w[MAX_PATH * 2];
        wchar_t ret_w[16] = L"KEEP_W";
        swprintf(quoted_exe, MAX_PATH + 4, L"\"%ls\"", child_spaced);
        swprintf(params_w, MAX_PATH * 2, L"--child-exec140 \"%ls\" 41 w_open", m1_w);

        HANDLE h_proc = (HANDLE)(uintptr_t)0xDEAD;
        HINSTANCE hi = p_RealShellExecuteW(
            NULL, L"open", quoted_exe, params_w, cwd_dir, ret_w,
            L"Exec140 W", NULL, SW_HIDE, &h_proc);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_SUCCESS);
        CHECK(h_proc != NULL && h_proc != (HANDLE)(uintptr_t)0xDEAD && h_proc != INVALID_HANDLE_VALUE);
        CHECK(WaitForSingleObject(h_proc, 20000) == WAIT_OBJECT_0);
        DWORD code = 0;
        CHECK(GetExitCodeProcess(h_proc, &code) && code == 41u);
        CHECK(CloseHandle(h_proc));
        CHECK(wcscmp(ret_w, L"KEEP_W") == 0);

        char got[MAX_PATH * 3], expect[MAX_PATH * 3];
        DWORD got_len = 0;
        CHECK(read_marker_a(m1_a, got, (DWORD)sizeof(got), &got_len));
        snprintf(expect, sizeof(expect), "%s|w_open\n", cwd_dir_a);
        CHECK(eq_ascii_ci(got, expect));
    }

    // -----------------------------------------------------------------------
    // 2. Positive: RealShellExecuteA (NULL verb, unaligned lphProcess, spaces)
    // -----------------------------------------------------------------------
    {
        char params_a[MAX_PATH * 3];
        char ret_a[16] = "KEEP_A";
        snprintf(params_a, sizeof(params_a), "--child-exec140 \"%s\" 42 a_default", m2_a);

        BYTE raw_slot[16];
        memset(raw_slot, 0xA5, sizeof(raw_slot));
        HANDLE *unaligned_out = (HANDLE *)(void *)(raw_slot + 1);
        HINSTANCE hi = p_RealShellExecuteA(
            NULL, NULL, child_spaced_a, params_a, cwd_dir_a, ret_a,
            "Exec140 A", NULL, SW_SHOWNORMAL, unaligned_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_SUCCESS);
        CHECK(raw_slot[0] == 0xA5 && raw_slot[9] == 0xA5);

        HANDLE h_proc = NULL;
        memcpy(&h_proc, raw_slot + 1, sizeof(h_proc));
        CHECK(h_proc != NULL && h_proc != INVALID_HANDLE_VALUE);
        CHECK(WaitForSingleObject(h_proc, 20000) == WAIT_OBJECT_0);
        DWORD code = 0;
        CHECK(GetExitCodeProcess(h_proc, &code) && code == 42u);
        CHECK(CloseHandle(h_proc));
        CHECK(strcmp(ret_a, "KEEP_A") == 0);

        char got[MAX_PATH * 3], expect[MAX_PATH * 3];
        DWORD got_len = 0;
        CHECK(read_marker_a(m2_a, got, (DWORD)sizeof(got), &got_len));
        snprintf(expect, sizeof(expect), "%s|a_default\n", cwd_dir_a);
        CHECK(eq_ascii_ci(got, expect));
    }

    // -----------------------------------------------------------------------
    // 3. Positive: RealShellExecuteExW (bare name without .exe, EXEC_NO_CONSOLE)
    // -----------------------------------------------------------------------
    {
        wchar_t params_w[MAX_PATH * 2];
        swprintf(params_w, MAX_PATH * 2, L"--child-exec140 \"%ls\" 43 exw_bare", m3_w);

        HANDLE h_proc = (HANDLE)(uintptr_t)0xBEEF;
        HINSTANCE hi = p_RealShellExecuteExW(
            NULL, L"", L"bare_child", params_w, bare_dir, NULL,
            L"Exec140 ExW", NULL, SW_SHOWNORMAL, &h_proc, EXEC_FLAG_NOCONSOLE);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_SUCCESS);
        CHECK(h_proc != NULL && h_proc != (HANDLE)(uintptr_t)0xBEEF && h_proc != INVALID_HANDLE_VALUE);
        CHECK(WaitForSingleObject(h_proc, 20000) == WAIT_OBJECT_0);
        DWORD code = 0;
        CHECK(GetExitCodeProcess(h_proc, &code) && code == 43u);
        CHECK(CloseHandle(h_proc));

        char got[MAX_PATH * 3], expect[MAX_PATH * 3];
        DWORD got_len = 0;
        CHECK(read_marker_a(m3_a, got, (DWORD)sizeof(got), &got_len));
        snprintf(expect, sizeof(expect), "%s|exw_bare\n", bare_dir_a);
        CHECK(eq_ascii_ci(got, expect));
    }

    // -----------------------------------------------------------------------
    // 4. Positive: RealShellExecuteExA (relative path, "OPEN", lphProcess=NULL)
    // -----------------------------------------------------------------------
    {
        char params_a[MAX_PATH * 3];
        snprintf(params_a, sizeof(params_a), "--child-exec140 \"%s\" 44 exa_null_proc", m4_a);

        HINSTANCE hi = p_RealShellExecuteExA(
            NULL, "OPEN", "sub dir\\child tool.exe", params_a, work_root_a, NULL,
            "Exec140 ExA", NULL, SW_HIDE, NULL, EXEC_FLAG_SEPVDM | EXEC_FLAG_NOCONSOLE);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_SUCCESS);

        char got[MAX_PATH * 3], expect[MAX_PATH * 3];
        DWORD got_len = 0;
        BOOL seen = FALSE;
        for (int attempt = 0; attempt < 750; ++attempt) {
            if (read_marker_a(m4_a, got, (DWORD)sizeof(got), &got_len)
                && got_len > 0 && got[got_len - 1] == '\n') {
                seen = TRUE;
                break;
            }
            Sleep(20);
        }
        CHECK(seen);
        snprintf(expect, sizeof(expect), "%s|exa_null_proc\n", work_root_a);
        CHECK(eq_ascii_ci(got, expect));
    }

    // -----------------------------------------------------------------------
    // 5. Negative: contract, verb, flag, security, non-local, bad-PE, memory
    // -----------------------------------------------------------------------
    {
        HANDLE sentinel = (HANDLE)(uintptr_t)0x55AA;
        HANDLE h_out = sentinel;
        HINSTANCE hi;

        // NULL / empty target
        h_out = sentinel;
        hi = p_RealShellExecuteW(NULL, NULL, NULL, NULL, work_root, NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_FNF && GetLastError() == ERROR_FILE_NOT_FOUND && h_out == NULL);

        h_out = sentinel;
        hi = p_RealShellExecuteA(NULL, NULL, "", NULL, work_root_a, NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_FNF && GetLastError() == ERROR_FILE_NOT_FOUND && h_out == NULL);

        // Invalid HWND
        h_out = sentinel;
        hi = p_RealShellExecuteW((HWND)(uintptr_t)0x12345, NULL, child_spaced, NULL, work_root,
                                 NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_ACCESSDENIED
              && GetLastError() == ERROR_INVALID_WINDOW_HANDLE && h_out == NULL);

        // Unknown dwFlags bits
        h_out = sentinel;
        hi = p_RealShellExecuteExW(NULL, NULL, child_spaced, NULL, work_root,
                                   NULL, NULL, NULL, SW_HIDE, &h_out, 0x4u);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_ACCESSDENIED
              && GetLastError() == ERROR_INVALID_FLAGS && h_out == NULL);

        h_out = sentinel;
        hi = p_RealShellExecuteExA(NULL, NULL, child_spaced_a, NULL, work_root_a,
                                   NULL, NULL, NULL, SW_HIDE, &h_out, 0x80000000u);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_ACCESSDENIED
              && GetLastError() == ERROR_INVALID_FLAGS && h_out == NULL);

        // Elevation / unsupported verbs
        h_out = sentinel;
        hi = p_RealShellExecuteW(NULL, L"runas", child_spaced, NULL, work_root,
                                 NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_ACCESSDENIED
              && GetLastError() == ERROR_ACCESS_DENIED && h_out == NULL);

        h_out = sentinel;
        hi = p_RealShellExecuteW(NULL, L"print", child_spaced, NULL, work_root,
                                 NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_NOASSOC
              && GetLastError() == ERROR_NO_ASSOCIATION && h_out == NULL);

        h_out = sentinel;
        hi = p_RealShellExecuteA(NULL, "explore", child_spaced_a, NULL, work_root_a,
                                 NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_NOASSOC
              && GetLastError() == ERROR_NO_ASSOCIATION && h_out == NULL);

        // URI schemes and shell namespace paths
        const wchar_t *uri_targets[] = {
            L"https://example.com/app.exe",
            L"file:///bin/sh",
            L"mailto:test@example.com",
            L"ms-settings:display",
            L"::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        };
        for (size_t i = 0; i < sizeof(uri_targets) / sizeof(uri_targets[0]); ++i) {
            h_out = sentinel;
            hi = p_RealShellExecuteW(NULL, L"open", uri_targets[i], NULL, work_root,
                                     NULL, NULL, NULL, SW_HIDE, &h_out);
            CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_NOASSOC
                  && GetLastError() == ERROR_NO_ASSOCIATION && h_out == NULL);
        }

        // UNC, device prefixes, host root Z:\, and directory target
        const wchar_t *denied_targets[] = {
            L"\\\\server\\share\\app.exe",
            L"//server/share/app.exe",
            L"\\\\?\\C:\\Windows\\notepad.exe",
            L"\\??\\C:\\Windows\\notepad.exe",
            L"Z:\\bin\\sh",
            cwd_dir,
        };
        for (size_t i = 0; i < sizeof(denied_targets) / sizeof(denied_targets[0]); ++i) {
            h_out = sentinel;
            hi = p_RealShellExecuteW(NULL, L"open", denied_targets[i], NULL, work_root,
                                     NULL, NULL, NULL, SW_HIDE, &h_out);
            CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_ACCESSDENIED
                  && GetLastError() == ERROR_ACCESS_DENIED && h_out == NULL);
        }

        // Non-exe local files (documents / scripts)
        const wchar_t *non_exe_targets[] = { note_txt, script_bat };
        for (size_t i = 0; i < sizeof(non_exe_targets) / sizeof(non_exe_targets[0]); ++i) {
            h_out = sentinel;
            hi = p_RealShellExecuteW(NULL, L"open", non_exe_targets[i], NULL, work_root,
                                     NULL, NULL, NULL, SW_HIDE, &h_out);
            CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_NOASSOC
                  && GetLastError() == ERROR_NO_ASSOCIATION && h_out == NULL);
        }

        // Invalid PE formats renamed .exe (script, PE32, PE64 DLL)
        const wchar_t *bad_pe_targets[] = { bad_exe, pe32_exe, fake_dll };
        for (size_t i = 0; i < sizeof(bad_pe_targets) / sizeof(bad_pe_targets[0]); ++i) {
            h_out = sentinel;
            hi = p_RealShellExecuteW(NULL, L"open", bad_pe_targets[i], NULL, work_root,
                                     NULL, NULL, NULL, SW_HIDE, &h_out);
            CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_BAD_FORMAT
                  && GetLastError() == ERROR_BAD_EXE_FORMAT && h_out == NULL);
        }

        // Argument smuggling in lpFile and ADS stream syntax
        wchar_t smuggle[MAX_PATH + 32];
        wchar_t ads[MAX_PATH + 16];
        swprintf(smuggle, MAX_PATH + 32, L"\"%ls\" --extra", child_spaced);
        swprintf(ads, MAX_PATH + 16, L"%ls:stream", child_spaced);
        h_out = sentinel;
        hi = p_RealShellExecuteW(NULL, NULL, smuggle, NULL, work_root, NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_PNF
              && GetLastError() == ERROR_INVALID_NAME && h_out == NULL);

        h_out = sentinel;
        hi = p_RealShellExecuteW(NULL, NULL, ads, NULL, work_root, NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_PNF
              && GetLastError() == ERROR_INVALID_NAME && h_out == NULL);

        // Missing working directory & missing executable
        wchar_t missing_dir[MAX_PATH];
        wchar_t missing_exe[MAX_PATH];
        swprintf(missing_dir, MAX_PATH, L"%ls\\no_such_dir", work_root);
        swprintf(missing_exe, MAX_PATH, L"%ls\\no_such_app.exe", work_root);

        h_out = sentinel;
        hi = p_RealShellExecuteW(NULL, NULL, child_spaced, NULL, missing_dir, NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_PNF
              && GetLastError() == ERROR_DIRECTORY && h_out == NULL);

        h_out = sentinel;
        hi = p_RealShellExecuteW(NULL, NULL, missing_exe, NULL, work_root, NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_FNF
              && GetLastError() == ERROR_FILE_NOT_FOUND && h_out == NULL);

        // Invalid UTF-8 (A) and lone UTF-16 surrogate (W)
        const char bad_utf8[] = { (char)0xFF, (char)0xFE, '.', 'e', 'x', 'e', '\0' };
        h_out = sentinel;
        hi = p_RealShellExecuteExA(NULL, NULL, bad_utf8, NULL, work_root_a,
                                   NULL, NULL, NULL, SW_HIDE, &h_out, 0u);
        CHECK((uintptr_t)hi <= 32u && GetLastError() == ERROR_NO_UNICODE_TRANSLATION && h_out == NULL);

        const wchar_t bad_utf16[] = { (wchar_t)0xD800, L'.', L'e', L'x', L'e', 0 };
        h_out = sentinel;
        hi = p_RealShellExecuteExW(NULL, NULL, bad_utf16, NULL, work_root,
                                   NULL, NULL, NULL, SW_HIDE, &h_out, 0u);
        CHECK((uintptr_t)hi <= 32u && GetLastError() == ERROR_NO_UNICODE_TRANSLATION && h_out == NULL);

        // Unwritable lphProcess and unreadable lpFile
        void *page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(page != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(page, 4096, PAGE_READONLY, &old_prot));
        hi = p_RealShellExecuteW(NULL, NULL, child_spaced, NULL, work_root,
                                 NULL, NULL, NULL, SW_HIDE, (HANDLE *)page);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_ACCESSDENIED && GetLastError() == ERROR_NOACCESS);

        CHECK(VirtualProtect(page, 4096, PAGE_NOACCESS, &old_prot));
        h_out = sentinel;
        hi = p_RealShellExecuteW(NULL, NULL, (LPCWSTR)page, NULL, work_root,
                                 NULL, NULL, NULL, SW_HIDE, &h_out);
        CHECK((uintptr_t)hi == (uintptr_t)EXEC_SE_ERR_ACCESSDENIED
              && GetLastError() == ERROR_NOACCESS && h_out == NULL);
        CHECK(VirtualFree(page, 0, MEM_RELEASE));
    }

    // Best-effort cleanup of temporary guest directory tree.
    DeleteFileW(m1_w);
    DeleteFileW(m2_w);
    DeleteFileW(m3_w);
    DeleteFileW(m4_w);
    DeleteFileW(note_txt);
    DeleteFileW(script_bat);
    DeleteFileW(bad_exe);
    DeleteFileW(pe32_exe);
    DeleteFileW(fake_dll);
    DeleteFileW(child_spaced);
    DeleteFileW(child_bare);
    RemoveDirectoryW(sub_dir);
    RemoveDirectoryW(bare_dir);
    RemoveDirectoryW(cwd_dir);
    RemoveDirectoryW(work_root);

    puts("PASS zero_exec140");
    return 0;
}
