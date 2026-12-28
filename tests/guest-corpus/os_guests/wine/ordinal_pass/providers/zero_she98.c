// Dynamic Win64 guest checks for historic NT4/XP/WS03 shell32.dll exports:
//   #525 RealDriveTypeFlags, SheGetPathOffsetW, SheGetCurDrive,
//   SheFullPathA, SheFullPathW, SheGetDirExW,
//   SheShortenPathA, SheShortenPathW, SheConvertPathW.
#include "check.h"

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

typedef int   (WINAPI *real_drive_type_flags_fn)(int, BOOL);
typedef DWORD (WINAPI *she_get_path_offset_w_fn)(LPCWSTR);
typedef DWORD (WINAPI *she_get_cur_drive_fn)(void);
typedef DWORD (WINAPI *she_set_cur_drive_fn)(int);
typedef DWORD (WINAPI *she_full_path_a_fn)(LPSTR, DWORD, LPSTR);
typedef DWORD (WINAPI *she_full_path_w_fn)(LPWSTR, DWORD, LPWSTR);
typedef BOOL  (WINAPI *she_get_dir_ex_w_fn)(LPWSTR, DWORD *, LPWSTR);
typedef BOOL  (WINAPI *she_shorten_path_a_fn)(LPSTR, BOOL);
typedef BOOL  (WINAPI *she_shorten_path_w_fn)(LPWSTR, BOOL);
typedef BOOL  (WINAPI *she_convert_path_w_fn)(LPWSTR, LPWSTR, UINT);

static void wr16(BYTE *p, size_t off, uint16_t v) { memcpy(p + off, &v, sizeof(v)); }
static void wr32(BYTE *p, size_t off, uint32_t v) { memcpy(p + off, &v, sizeof(v)); }

static BOOL write_all(const wchar_t *path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static void build_minimal_pe64(BYTE img[256]) {
    memset(img, 0, 256);
    img[0] = 'M';
    img[1] = 'Z';
    wr32(img, 60, 64u);       // e_lfanew
    img[64] = 'P';
    img[65] = 'E';
    wr16(img, 68, 0x8664u);   // IMAGE_FILE_MACHINE_AMD64
    wr16(img, 70, 0u);        // NumberOfSections
    wr16(img, 84, 112u);      // SizeOfOptionalHeader
    wr16(img, 86, 0x0002u);   // IMAGE_FILE_EXECUTABLE_IMAGE
    wr16(img, 88, 0x020Bu);   // IMAGE_NT_OPTIONAL_HDR64_MAGIC
    wr32(img, 120, 4096u);    // SectionAlignment
    wr32(img, 144, 4096u);    // SizeOfImage
}

int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(shell != NULL);

    BIND(shell, real_drive_type_flags_fn, RealDriveTypeFlags);
    real_drive_type_flags_fn p_RealDriveTypeFlags_ord =
        (real_drive_type_flags_fn)(void *)GetProcAddress(shell, MAKEINTRESOURCEA(525));
    CHECK(p_RealDriveTypeFlags_ord != NULL);
    CHECK(p_RealDriveTypeFlags_ord == p_RealDriveTypeFlags);

    BIND(shell, she_get_path_offset_w_fn, SheGetPathOffsetW);
    BIND(shell, she_get_cur_drive_fn, SheGetCurDrive);
    BIND(shell, she_set_cur_drive_fn, SheSetCurDrive);
    BIND(shell, she_full_path_a_fn, SheFullPathA);
    BIND(shell, she_full_path_w_fn, SheFullPathW);
    BIND(shell, she_get_dir_ex_w_fn, SheGetDirExW);
    BIND(shell, she_shorten_path_a_fn, SheShortenPathA);
    BIND(shell, she_shorten_path_w_fn, SheShortenPathW);
    BIND(shell, she_convert_path_w_fn, SheConvertPathW);

    // -----------------------------------------------------------------------
    // 1. SheGetPathOffsetW: drive roots, UNC shares, invalid forms, unaligned
    // -----------------------------------------------------------------------
    CHECK(p_SheGetPathOffsetW(NULL) == 0xFFFFFFFFu);
    CHECK(p_SheGetPathOffsetW(L"") == 0xFFFFFFFFu);
    CHECK(p_SheGetPathOffsetW(L"C:") == 2u);
    CHECK(p_SheGetPathOffsetW(L"C:\\") == 2u);
    CHECK(p_SheGetPathOffsetW(L"C:/dir/file") == 2u);
    CHECK(p_SheGetPathOffsetW(L"C:rel.txt") == 0xFFFFFFFFu);
    CHECK(p_SheGetPathOffsetW(L"\\\\srv\\share") == 11u);
    CHECK(p_SheGetPathOffsetW(L"\\\\srv\\share\\dir\\file") == 11u);
    CHECK(p_SheGetPathOffsetW(L"\\\\srv/share/dir") == 11u);
    CHECK(p_SheGetPathOffsetW(L"//srv/share/dir") == 0xFFFFFFFFu);
    CHECK(p_SheGetPathOffsetW(L"\\\\srv") == 0xFFFFFFFFu);
    CHECK(p_SheGetPathOffsetW(L"\\\\") == 0xFFFFFFFFu);
    CHECK(p_SheGetPathOffsetW(L"sub\\file.txt") == 0xFFFFFFFFu);
    {
        const wchar_t *sample = L"\\\\host\\vol\\a";
        BYTE odd_in[64];
        memset(odd_in, 0xCC, sizeof(odd_in));
        memcpy(odd_in + 1, sample, (wcslen(sample) + 1) * sizeof(wchar_t));
        CHECK(p_SheGetPathOffsetW((LPCWSTR)(odd_in + 1)) == 10u);
    }

    // -----------------------------------------------------------------------
    // Set up an actual temporary guest drive + mixed-case directory & files
    // -----------------------------------------------------------------------
    wchar_t orig_cwd[MAX_PATH];
    DWORD orig_len = GetCurrentDirectoryW(MAX_PATH, orig_cwd);
    CHECK(orig_len > 0 && orig_len < MAX_PATH);

    wchar_t temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48);

    wchar_t drv_root[MAX_PATH];
    swprintf(drv_root, MAX_PATH, L"%lszero_she98_drv_%lu", temp_root, GetCurrentProcessId());
    CHECK(CreateDirectoryW(drv_root, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    DWORD drives = GetLogicalDrives();
    int free_drv = -1;
    int absent_drv = -1;
    for (int i = 3; i < 26; ++i) {
        if ((drives & (1u << i)) == 0) {
            if (free_drv < 0) free_drv = i;
            else if (absent_drv < 0) { absent_drv = i; break; }
        }
    }
    CHECK(free_drv >= 3 && absent_drv >= 3);

    wchar_t drv_letter = (wchar_t)(L'A' + free_drv);
    char drv_letter_a = (char)('A' + free_drv);
    char drv_lower_a = (char)('a' + free_drv);
    wchar_t absent_letter = (wchar_t)(L'A' + absent_drv);
    char absent_letter_a = (char)('A' + absent_drv);

    wchar_t dev_name[4] = { drv_letter, L':', 0, 0 };
    CHECK(DefineDosDeviceW(0, dev_name, drv_root) == TRUE);

    wchar_t mixed_dir[MAX_PATH];
    swprintf(mixed_dir, MAX_PATH, L"%lc:\\Mixed Case", drv_letter);
    CHECK(CreateDirectoryW(mixed_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    wchar_t dos_path[MAX_PATH];
    wchar_t pe_path[MAX_PATH];
    wchar_t note_path[MAX_PATH];
    wchar_t autorun_path[MAX_PATH];
    swprintf(dos_path, MAX_PATH, L"%ls\\LegacyApp.com", mixed_dir);
    swprintf(pe_path, MAX_PATH, L"%ls\\ModernApp.exe", mixed_dir);
    swprintf(note_path, MAX_PATH, L"%ls\\Note File.txt", mixed_dir);
    swprintf(autorun_path, MAX_PATH, L"%lc:\\autorun.inf", drv_letter);

    BYTE dos_bytes[64];
    memset(dos_bytes, 0, sizeof(dos_bytes));
    dos_bytes[0] = 'M';
    dos_bytes[1] = 'Z';
    CHECK(write_all(dos_path, dos_bytes, (DWORD)sizeof(dos_bytes)));

    BYTE pe_bytes[256];
    build_minimal_pe64(pe_bytes);
    CHECK(write_all(pe_path, pe_bytes, (DWORD)sizeof(pe_bytes)));
    CHECK(write_all(note_path, "hello", 5u));

    // -----------------------------------------------------------------------
    // 2. RealDriveTypeFlags (#525): invalid, unmounted, local fixed, autorun
    // -----------------------------------------------------------------------
    CHECK(p_RealDriveTypeFlags(-1, FALSE) == DRIVE_NO_ROOT_DIR);
    CHECK(p_RealDriveTypeFlags(26, TRUE) == DRIVE_NO_ROOT_DIR);
    CHECK(p_RealDriveTypeFlags(absent_drv, FALSE) == DRIVE_NO_ROOT_DIR);

    SetLastError(0x1357u);
    int base_flags = p_RealDriveTypeFlags(free_drv, FALSE);
    CHECK(GetLastError() == 0x1357u);
    CHECK((base_flags & 0x000F) == DRIVE_FIXED);
    CHECK(base_flags == (DRIVE_FIXED | 0x0400 | 0x0020 | 0x0800));
    CHECK((base_flags & 0x0140) == 0);

    CHECK(write_all(autorun_path, "[autorun]\r\n", 11u));
    int auto_flags = p_RealDriveTypeFlags(free_drv, TRUE);
    CHECK(auto_flags == (DRIVE_FIXED | 0x0400 | 0x0020 | 0x0800 | 0x0140));
    CHECK(DeleteFileW(autorun_path));
    CHECK(p_RealDriveTypeFlags(free_drv, FALSE) == base_flags);

    // -----------------------------------------------------------------------
    // 3. SheGetCurDrive + SheFullPathW / SheFullPathA
    // -----------------------------------------------------------------------
    CHECK(SetCurrentDirectoryW(mixed_dir) == TRUE);
    CHECK(p_SheGetCurDrive() == (DWORD)free_drv);
    CHECK(p_SheSetCurDrive(2) == ERROR_SUCCESS);
    CHECK(p_SheGetCurDrive() == 2u);
    CHECK(SetCurrentDirectoryW(mixed_dir) == TRUE);
    CHECK(p_SheGetCurDrive() == (DWORD)free_drv);

    {
        wchar_t expected_dir_slash[MAX_PATH];
        wchar_t expected_leaf[MAX_PATH];
        swprintf(expected_dir_slash, MAX_PATH, L"%lc:\\Mixed Case\\", drv_letter);
        swprintf(expected_leaf, MAX_PATH, L"%lc:\\Mixed Case\\leaf.dat", drv_letter);

        BYTE odd_out[MAX_PATH * 2 + 4];
        memset(odd_out, 0xAA, sizeof(odd_out));
        wchar_t aligned_out[MAX_PATH];
        LPWSTR uout = (LPWSTR)(odd_out + 1);

        wchar_t empty_w[2] = { 0, 0 };
        CHECK(p_SheFullPathW(empty_w, MAX_PATH, uout) == 0u);
        memcpy(aligned_out, odd_out + 1, sizeof(aligned_out));
        CHECK(wcscmp(aligned_out, expected_dir_slash) == 0);

        wchar_t drv_only_w[4] = { (wchar_t)(L'a' + free_drv), L':', 0, 0 };
        CHECK(p_SheFullPathW(drv_only_w, MAX_PATH, uout) == 0u);
        memcpy(aligned_out, odd_out + 1, sizeof(aligned_out));
        CHECK(wcscmp(aligned_out, expected_dir_slash) == 0);

        wchar_t rel_w[32];
        wcscpy(rel_w, L"leaf.dat");
        CHECK(p_SheFullPathW(rel_w, MAX_PATH, uout) == 0u);
        memcpy(aligned_out, odd_out + 1, sizeof(aligned_out));
        CHECK(wcscmp(aligned_out, expected_leaf) == 0);

        wchar_t absent_w[4] = { absent_letter, L':', 0, 0 };
        CHECK(p_SheFullPathW(absent_w, MAX_PATH, uout) == 1u);
        CHECK(p_SheFullPathW(rel_w, 4u, uout) == 1u);
        CHECK(p_SheFullPathW(NULL, MAX_PATH, uout) == 1u);

        char expected_dir_a[MAX_PATH];
        char expected_leaf_a[MAX_PATH];
        snprintf(expected_dir_a, sizeof(expected_dir_a), "%c:\\Mixed Case\\", drv_letter_a);
        snprintf(expected_leaf_a, sizeof(expected_leaf_a), "%c:\\Mixed Case\\leaf.dat", drv_letter_a);

        char out_a[MAX_PATH];
        char empty_a[2] = "";
        CHECK(p_SheFullPathA(empty_a, MAX_PATH, out_a) == 0u);
        CHECK(strcmp(out_a, expected_dir_a) == 0);

        char drv_only_a[4] = { drv_lower_a, ':', 0, 0 };
        CHECK(p_SheFullPathA(drv_only_a, MAX_PATH, out_a) == 0u);
        CHECK(strcmp(out_a, expected_dir_a) == 0);

        char rel_a[32] = "leaf.dat";
        CHECK(p_SheFullPathA(rel_a, MAX_PATH, out_a) == 0u);
        CHECK(strcmp(out_a, expected_leaf_a) == 0);

        char absent_a[4] = { absent_letter_a, ':', 0, 0 };
        CHECK(p_SheFullPathA(absent_a, MAX_PATH, out_a) == 1u);
        CHECK(p_SheFullPathA(rel_a, 4u, out_a) == 1u);
        CHECK(p_SheFullPathA(NULL, MAX_PATH, out_a) == 1u);
    }

    // -----------------------------------------------------------------------
    // 4. SheGetDirExW: NULL drive, guest drive, UNC env override & fallback
    // -----------------------------------------------------------------------
    {
        BYTE raw_len[8];
        DWORD v_in = 3u;
        DWORD v_out = 0u;
        wchar_t dir_out[MAX_PATH];

        // NULL drive: too-small cap writes required length (len + 1) and returns TRUE.
        memcpy(raw_len + 1, &v_in, sizeof(v_in));
        CHECK(p_SheGetDirExW(NULL, (DWORD *)(raw_len + 1), dir_out) == TRUE);
        memcpy(&v_out, raw_len + 1, sizeof(v_out));
        CHECK(v_out == (DWORD)(wcslen(mixed_dir) + 1));

        // NULL drive: full cap fills current dir and writes char count.
        v_in = MAX_PATH;
        memcpy(raw_len + 1, &v_in, sizeof(v_in));
        CHECK(p_SheGetDirExW(NULL, (DWORD *)(raw_len + 1), dir_out) == TRUE);
        memcpy(&v_out, raw_len + 1, sizeof(v_out));
        CHECK(v_out == (DWORD)wcslen(mixed_dir));
        CHECK(wcscmp(dir_out, mixed_dir) == 0);

        // Mounted guest drive query reflects live CWD on that drive.
        wchar_t drv_probe[32];
        swprintf(drv_probe, 32, L"%lc:\\anything", drv_letter);
        v_in = MAX_PATH;
        memcpy(raw_len + 1, &v_in, sizeof(v_in));
        CHECK(p_SheGetDirExW(drv_probe, (DWORD *)(raw_len + 1), dir_out) == TRUE);
        CHECK(wcscmp(dir_out, mixed_dir) == 0);

        // Per-UNC hidden environment variable override (=\\srv\share).
        CHECK(SetEnvironmentVariableW(L"=\\\\srv\\share", L"\\\\srv\\share\\Work") == TRUE);
        wchar_t unc_probe[64];
        wcscpy(unc_probe, L"\\\\srv\\share\\other");
        v_in = 4u;
        memcpy(raw_len + 1, &v_in, sizeof(v_in));
        CHECK(p_SheGetDirExW(unc_probe, (DWORD *)(raw_len + 1), dir_out) == FALSE);
        memcpy(&v_out, raw_len + 1, sizeof(v_out));
        CHECK(v_out == 17u);

        v_in = MAX_PATH;
        memcpy(raw_len + 1, &v_in, sizeof(v_in));
        CHECK(p_SheGetDirExW(unc_probe, (DWORD *)(raw_len + 1), dir_out) == TRUE);
        CHECK(wcscmp(dir_out, L"\\\\srv\\share\\Work") == 0);
        CHECK(SetEnvironmentVariableW(L"=\\\\srv\\share", NULL) == TRUE);

        // Unset UNC falls back to \\server\share\.
        wcscpy(unc_probe, L"\\\\srv\\plain\\sub");
        v_in = MAX_PATH;
        memcpy(raw_len + 1, &v_in, sizeof(v_in));
        CHECK(p_SheGetDirExW(unc_probe, (DWORD *)(raw_len + 1), dir_out) == TRUE);
        CHECK(wcscmp(dir_out, L"\\\\srv\\plain\\") == 0);

        // Relative path and NULL length pointer fail.
        wchar_t rel_probe[32];
        wcscpy(rel_probe, L"rel\\path");
        CHECK(p_SheGetDirExW(rel_probe, (DWORD *)(raw_len + 1), dir_out) == FALSE);
        CHECK(p_SheGetDirExW(NULL, NULL, dir_out) == FALSE);
    }

    // -----------------------------------------------------------------------
    // 5. SheShortenPathW / SheShortenPathA
    // -----------------------------------------------------------------------
    {
        wchar_t wpath[MAX_PATH];
        swprintf(wpath, MAX_PATH, L"\"%lc:\\mixed case\\note file.txt\"", drv_letter);
        CHECK(p_SheShortenPathW(wpath, FALSE) == TRUE);
        CHECK(wcscmp(wpath, note_path) == 0);

        swprintf(wpath, MAX_PATH, L"\"%lc:\\Mixed Case\\Note File.txt\"", drv_letter);
        CHECK(p_SheShortenPathW(wpath, TRUE) == TRUE);
        CHECK(wcschr(wpath, L'"') == NULL);

        wcscpy(wpath, L"\"rel\\doc.txt\"");
        CHECK(p_SheShortenPathW(wpath, TRUE) == TRUE);
        CHECK(wcscmp(wpath, L"rel\\doc.txt") == 0);
        CHECK(p_SheShortenPathW(NULL, TRUE) == FALSE);

        char apath[MAX_PATH];
        char expected_a[MAX_PATH];
        snprintf(apath, sizeof(apath), "\"%c:\\mixed case\\note file.txt\"", drv_letter_a);
        snprintf(expected_a, sizeof(expected_a), "%c:\\Mixed Case\\Note File.txt", drv_letter_a);
        CHECK(p_SheShortenPathA(apath, FALSE) == TRUE);
        CHECK(strcmp(apath, expected_a) == 0);
        CHECK(p_SheShortenPathA(NULL, FALSE) == FALSE);
    }

    // -----------------------------------------------------------------------
    // 6. SheConvertPathW: DOS binary, 64-bit PE, CWD qualification, failures
    // -----------------------------------------------------------------------
    {
        wchar_t cmd[MAX_PATH];
        wchar_t arg_file[MAX_PATH];
        wchar_t expect_cmd[MAX_PATH];

        // DOS binary -> TRUE, quotes app, preserves /arg1, unquotes arg_file.
        swprintf(cmd, MAX_PATH, L"\"%ls\" /arg1", dos_path);
        swprintf(arg_file, MAX_PATH, L"\"%ls\"", note_path);
        swprintf(expect_cmd, MAX_PATH, L"\"%ls\" /arg1", dos_path);
        CHECK(p_SheConvertPathW(cmd, arg_file, MAX_PATH) == TRUE);
        CHECK(wcscmp(cmd, expect_cmd) == 0);
        CHECK(wcscmp(arg_file, note_path) == 0);

        // 64-bit PE -> FALSE, leaves arg_file untouched (still quoted).
        swprintf(cmd, MAX_PATH, L"\"%ls\" --flag", pe_path);
        swprintf(arg_file, MAX_PATH, L"\"%ls\"", note_path);
        wchar_t quoted_note[MAX_PATH];
        swprintf(quoted_note, MAX_PATH, L"\"%ls\"", note_path);
        swprintf(expect_cmd, MAX_PATH, L"\"%ls\" --flag", pe_path);
        CHECK(p_SheConvertPathW(cmd, arg_file, MAX_PATH) == FALSE);
        CHECK(wcscmp(cmd, expect_cmd) == 0);
        CHECK(wcscmp(arg_file, quoted_note) == 0);

        // Bare name qualified from CWD (mixed_dir) via SearchPathW.
        wcscpy(cmd, L"LegacyApp.com /go");
        swprintf(expect_cmd, MAX_PATH, L"\"%ls\" /go", dos_path);
        CHECK(p_SheConvertPathW(cmd, NULL, MAX_PATH) == TRUE);
        CHECK(wcscmp(cmd, expect_cmd) == 0);

        // Missing unqualified app -> FALSE, leaves buffer unchanged.
        wcscpy(cmd, L"no_such_she98.exe /x");
        CHECK(p_SheConvertPathW(cmd, NULL, MAX_PATH) == FALSE);
        CHECK(wcscmp(cmd, L"no_such_she98.exe /x") == 0);

        // Insufficient buffer capacity (both unterminated input & post-qualify overflow) -> FALSE.
        swprintf(cmd, MAX_PATH, L"\"%ls\" /arg1", dos_path);
        CHECK(p_SheConvertPathW(cmd, NULL, 20u) == FALSE);
        wcscpy(cmd, L"LegacyApp.com /go");
        CHECK(p_SheConvertPathW(cmd, NULL, 25u) == FALSE);
        CHECK(p_SheConvertPathW(NULL, NULL, MAX_PATH) == FALSE);
        CHECK(p_SheConvertPathW(cmd, NULL, 0u) == FALSE);
    }

    // Cleanup temporary guest state cleanly.
    CHECK(SetCurrentDirectoryW(orig_cwd) == TRUE);
    CHECK(DeleteFileW(dos_path));
    CHECK(DeleteFileW(pe_path));
    CHECK(DeleteFileW(note_path));
    CHECK(RemoveDirectoryW(mixed_dir));
    CHECK(DefineDosDeviceW(DDD_REMOVE_DEFINITION, dev_name, NULL) == TRUE);
    CHECK(RemoveDirectoryW(drv_root));

    puts("PASS zero_she98");
    return 0;
}
