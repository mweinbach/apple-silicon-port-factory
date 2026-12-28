/* Only for this project's isolated Win64 guest harness. Uses the emulated
 * registry and never requests an interactive message box. Defining
 * WITH_DIALOG_RESOURCE and linking shlwapi_msgbox.rc also checks reentry
 * through a hidden RT_DIALOG closed synchronously in WM_INITDIALOG. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

typedef int(WINAPI *CheckA)(HWND, LPCSTR, LPCSTR, UINT, int, LPCSTR);
typedef int(WINAPI *CheckW)(HWND, LPCWSTR, LPCWSTR, UINT, int, LPCWSTR);
typedef INT_PTR(WINAPI *CheckExA)(HWND, HINSTANCE, LPCSTR, DLGPROC, LPARAM, INT_PTR, LPCSTR);
typedef INT_PTR(WINAPI *CheckExW)(HWND, HINSTANCE, LPCWSTR, DLGPROC, LPARAM, INT_PTR, LPCWSTR);
typedef int(WINAPIV *ShellA)(HINSTANCE, HWND, LPCSTR, LPCSTR, UINT, ...);
typedef int(WINAPIV *ShellW)(HINSTANCE, HWND, LPCWSTR, LPCWSTR, UINT, ...);
typedef LSTATUS(WINAPI *WriteValue)(HKEY, LPCWSTR, LPCWSTR, DWORD, LPCVOID, DWORD);
typedef LSTATUS(WINAPI *DeleteValue)(HKEY, LPCWSTR, LPCWSTR);

#ifdef WITH_DIALOG_RESOURCE
static LONG observed;
static const LPARAM magic = (LPARAM)0x12345678abcdef01ULL;
static INT_PTR CALLBACK close_on_init(HWND dialog, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_INITDIALOG) {
        observed = (lp == magic) ? 1 : -1;
        if (!CheckDlgButton(dialog, 0x1202, BST_CHECKED))
            observed = -2;
        SendMessageW(dialog, WM_COMMAND, IDYES, 0);
        if (observed != 2)
            EndDialog(dialog, -3);
        return TRUE;
    }
    if (msg == WM_COMMAND) {
        observed = (observed == 1 && wp == IDOK) ? 2 : -4;
        EndDialog(dialog, 23);
        return TRUE;
    }
    return FALSE;
}
#endif

int main(void) {
    HMODULE m = LoadLibraryW(L"shlwapi.dll");
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(m && shell);
    CheckA check_a = (void *)GetProcAddress(m, "SHMessageBoxCheckA");
    CheckW check_w = (void *)GetProcAddress(m, "SHMessageBoxCheckW");
    CheckExA check_ex_a = (void *)GetProcAddress(m, MAKEINTRESOURCEA(291));
    CheckExW check_ex_w = (void *)GetProcAddress(m, MAKEINTRESOURCEA(292));
    CHECK(check_a && check_w && check_ex_a && check_ex_w);
    CHECK((void *)check_a == (void *)GetProcAddress(m, MAKEINTRESOURCEA(185)));
    CHECK((void *)check_w == (void *)GetProcAddress(m, MAKEINTRESOURCEA(191)));
    CHECK(!GetProcAddress(m, "SHMessageBoxCheckExA") && !GetProcAddress(m, "SHMessageBoxCheckExW"));
    ShellA shell_a = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(183));
    ShellW shell_w = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(182));
    CHECK(shell_a && shell_w && GetProcAddress(m, "ShellMessageBoxA"));
    CHECK((void *)shell_a == (void *)GetProcAddress(shell, "ShellMessageBoxA"));
    CHECK((void *)shell_w == (void *)GetProcAddress(shell, "ShellMessageBoxW"));
    CHECK(GetProcAddress(m, MAKEINTRESOURCEA(388)) == GetProcAddress(m, "ShellMessageBoxW"));
    HINSTANCE instance = GetModuleHandleW(NULL);
    CHECK(instance);
    CHECK(shell_w(instance, NULL, MAKEINTRESOURCEW(64000), NULL, MB_OKCANCEL) == 0);
    CHECK(GetLastError() == ERROR_RESOURCE_NAME_NOT_FOUND);
    CHECK(shell_a(instance, NULL, MAKEINTRESOURCEA(64000), NULL, MB_OKCANCEL) == 0);
    CHECK(GetLastError() == ERROR_RESOURCE_NAME_NOT_FOUND);

    WriteValue write_value = (void *)GetProcAddress(m, "SHSetValueW");
    DeleteValue delete_value = (void *)GetProcAddress(m, "SHDeleteValueW");
    CHECK(write_value && delete_value);
    const WCHAR key[] =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\LowRegistry\\DontShowMeThisDialogAgain";
    const WCHAR id[] = L"{a50fa3e2-d8ac-4e5f-899b-1ffe77454071}";
    const char id_a[] = "{a50fa3e2-d8ac-4e5f-899b-1ffe77454071}";
    DWORD zero = 0;
    CHECK(write_value(HKEY_CURRENT_USER, key, id, REG_DWORD, &zero, sizeof(zero)) == ERROR_SUCCESS);
    /* Missing text prevents any presentation even if suppression lookup fails. */
    CHECK(check_w(NULL, NULL, NULL, MB_YESNO, IDNO, id) == IDNO);
    CHECK(check_a(NULL, NULL, NULL, MB_OKCANCEL, -11, id_a) == -11);
    CHECK(check_ex_w(NULL, instance, MAKEINTRESOURCEW(64000), NULL, 0, -15, id) == -15);
    CHECK(check_ex_a(NULL, instance, MAKEINTRESOURCEA(64000), NULL, 0, 0x123456789LL, id_a) == 0x123456789LL);
    CHECK(delete_value(HKEY_CURRENT_USER, key, id) == ERROR_SUCCESS);
    CHECK(check_ex_w(NULL, instance, MAKEINTRESOURCEW(64000), NULL, 0, 27, id) == -1);
#ifdef WITH_DIALOG_RESOURCE
    CHECK(check_ex_w(NULL, instance, MAKEINTRESOURCEW(740), close_on_init, magic, 7, id) == 23);
    CHECK(observed == 2);
    CHECK(check_ex_a(NULL, instance, MAKEINTRESOURCEA(64000), NULL, 0, 53, id_a) == 53);
    CHECK(delete_value(HKEY_CURRENT_USER, key, id) == ERROR_SUCCESS);
#endif
    CHECK(FreeLibrary(shell));
    CHECK(FreeLibrary(m));
    puts("PASS shlwapi_msgbox");
    return 0;
}
