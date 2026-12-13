#undef _WIN32_WINNT
#include "check.h"

/* Exercise every A/W directory call on the guest's mapped letters only.
 * No file enumeration or guest cwd change. */
#define LOAD(module, name)                                                                \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE kernel = LoadLibraryW(L"kernel32.dll");
    CHECK(user && kernel);
    LOAD(kernel, GetLogicalDrives);
    LOAD(user, CreateWindowExW);
    LOAD(user, DestroyWindow);
    LOAD(user, SendMessageW);
    LOAD(user, DlgDirListA);
    LOAD(user, DlgDirListW);
    LOAD(user, DlgDirListComboBoxA);
    LOAD(user, DlgDirListComboBoxW);
    LOAD(user, DlgDirSelectExA);
    LOAD(user, DlgDirSelectExW);
    LOAD(user, DlgDirSelectComboBoxExA);
    LOAD(user, DlgDirSelectComboBoxExW);
    LOAD(user, GetCaretBlinkTime);
    LOAD(user, SetCaretBlinkTime);

    HWND parent = pCreateWindowExW(0, L"Static", NULL, WS_POPUP, 0, 0, 210, 140, NULL, NULL, NULL, NULL);
    CHECK(parent);
    HWND list = pCreateWindowExW(0, L"ListBox", NULL, WS_CHILD, 0, 0, 95, 80, parent, (HMENU)5, NULL, NULL);
    HWND combo = pCreateWindowExW(0, L"ComboBox", NULL, WS_CHILD | CBS_DROPDOWNLIST, 101, 0, 95, 80, parent,
                                  (HMENU)6, NULL, NULL);
    CHECK(list && combo);
    const DWORD mapped = pGetLogicalDrives() & 0x03ffffffu;
    CHECK(mapped);
    int count = 0;
    for (unsigned i = 0; i < 26; ++i)
        if (mapped & (1u << i))
            ++count;
    char mask_a[MAX_PATH] = "*.tmp";
    WCHAR mask_w[MAX_PATH] = L"*.tmp";
    CHECK(pDlgDirListA(parent, mask_a, 5, 0, DDL_DRIVES));
    CHECK(!strcmp(mask_a, "*.TMP"));
    CHECK(pDlgDirListComboBoxW(parent, mask_w, 6, 0, DDL_DRIVES));
    CHECK(!wcscmp(mask_w, L"*.TMP"));
    CHECK(pSendMessageW(list, LB_GETCOUNT, 0, 0) == count);
    CHECK(pSendMessageW(combo, CB_GETCOUNT, 0, 0) == count);
    DWORD listed = 0, combined = 0;
    for (int i = 0; i < count; ++i) {
        CHECK(pSendMessageW(list, LB_SETCURSEL, i, 0) == i);
        CHECK(pSendMessageW(combo, CB_SETCURSEL, i, 0) == i);
        CHECK(pDlgDirSelectExA(parent, mask_a, MAX_PATH, 5));
        CHECK(mask_a[0] >= 'a' && mask_a[0] <= 'z' && mask_a[1] == ':' && mask_a[2] == 0);
        listed |= 1u << (mask_a[0] - 'a');
        CHECK(pDlgDirSelectComboBoxExW(parent, mask_w, MAX_PATH, 6));
        CHECK(mask_w[0] >= 'a' && mask_w[0] <= 'z' && mask_w[1] == ':' && mask_w[2] == 0);
        combined |= 1u << (mask_w[0] - 'a');
    }
    CHECK(listed == mapped && combined == mapped);
    CHECK(pDlgDirListW(parent, NULL, 5, 0, DDL_DRIVES));
    CHECK(pDlgDirListComboBoxA(parent, NULL, 6, 0, DDL_DRIVES));
    CHECK(!pDlgDirSelectExW(parent, mask_w, MAX_PATH, 5));
    CHECK(!pDlgDirSelectComboBoxExA(parent, mask_a, MAX_PATH, 6));
    CHECK(pSendMessageW(list, LB_SETCURSEL, 0, 0) == 0);
    CHECK(pSendMessageW(combo, CB_SETCURSEL, 0, 0) == 0);
    CHECK(pDlgDirSelectExW(parent, mask_w, 2, 5) && mask_w[1] == 0);
    CHECK(pDlgDirSelectComboBoxExA(parent, mask_a, 2, 6) && mask_a[1] == 0);
    CHECK(!pDlgDirSelectComboBoxExW(parent, mask_w, 0, 6));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    const UINT previous = pGetCaretBlinkTime();
    CHECK(pSetCaretBlinkTime(INFINITE) && pGetCaretBlinkTime() == INFINITE);
    CHECK(pSetCaretBlinkTime(313) && pGetCaretBlinkTime() == 313);
    CHECK(pSetCaretBlinkTime(previous) && pGetCaretBlinkTime() == previous);
    CHECK(pDestroyWindow(parent));
    puts("PASS user32_directory");
    return 0;
}
