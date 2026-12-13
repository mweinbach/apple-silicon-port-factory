// Guest-only class image probe. All class metadata lives under a private
// volatile root. The referenced icon resources are the existing shell groups.
#undef _WIN32_WINNT
#include "check.h"
#include <commctrl.h>
#include <setupapi.h>
#include <stddef.h>

_Static_assert(sizeof(SP_CLASSIMAGELIST_DATA) == 24, "SP_CLASSIMAGELIST_DATA x64 size");
_Static_assert(offsetof(SP_CLASSIMAGELIST_DATA, ImageList) == 8, "ImageList offset");
_Static_assert(offsetof(SP_CLASSIMAGELIST_DATA, Reserved) == 16, "Reserved offset");

#define LOAD(mod, fn)                                         \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(mod, #fn); \
    CHECK(p##fn != NULL)

static int check_icon(HICON icon, int side) {
    HMODULE user = LoadLibraryA("user32.dll"), gdi = LoadLibraryA("gdi32.dll");
    CHECK(user && gdi && icon);
    LOAD(user, GetIconInfo);
    LOAD(user, DestroyIcon);
    LOAD(gdi, GetObjectW);
    LOAD(gdi, DeleteObject);
    ICONINFO info = {0};
    BITMAP image = {0};
    CHECK(pGetIconInfo(icon, &info));
    CHECK(info.fIcon && info.hbmColor && info.hbmMask);
    CHECK(pGetObjectW(info.hbmColor, sizeof(image), &image) == sizeof(image));
    CHECK(image.bmWidth == side && image.bmHeight == side);
    CHECK(pDeleteObject(info.hbmColor));
    CHECK(pDeleteObject(info.hbmMask));
    CHECK(pDestroyIcon(icon));
    return 0;
}

static int run(HMODULE adv, HMODULE setup, HMODULE common) {
    const GUID display = {0x4d36e968, 0xe325, 0x11ce, {0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18}};
    const GUID hid = {0x745a17a0, 0x74d3, 0x11d0, {0xb6, 0xfe, 0x00, 0xa0, 0xc9, 0x0f, 0x57, 0xda}};
    const GUID missing = {0};
    LOAD(adv, RegCreateKeyExW);
    LOAD(adv, RegSetValueExW);
    LOAD(adv, RegCloseKey);
    LOAD(setup, SetupDiGetClassBitmapIndex);
    LOAD(setup, SetupDiLoadClassIcon);
    LOAD(setup, SetupDiGetClassImageList);
    LOAD(setup, SetupDiGetClassImageListExA);
    LOAD(setup, SetupDiGetClassImageListExW);
    LOAD(setup, SetupDiGetClassImageIndex);
    LOAD(setup, SetupDiDestroyClassImageList);
    LOAD(common, ImageList_GetImageCount);
    LOAD(common, ImageList_GetIcon);

    int mini = -1;
    CHECK(!pSetupDiGetClassBitmapIndex(NULL, &mini));
    CHECK(GetLastError() == (DWORD)ERROR_NO_DEVICE_ICON && mini == 18);
    CHECK(pSetupDiGetClassBitmapIndex(&display, &mini) && mini == 2);
    SP_CLASSIMAGELIST_DATA list = {0};
    CHECK(!pSetupDiGetClassImageList(&list));
    CHECK(GetLastError() == ERROR_INVALID_USER_BUFFER);
    list.cbSize = sizeof(list);
    CHECK(!pSetupDiGetClassImageList(&list));
    CHECK(GetLastError() == (DWORD)ERROR_NO_DEVICE_ICON && !list.ImageList);

    const WCHAR unknown_key[] =
        L"SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e97e-e325-11ce-bfc1-08002be10318}";
    const WCHAR display_key[] =
        L"SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";
    const WCHAR hid_key[] =
        L"SYSTEM\\CurrentControlSet\\Control\\Class\\{745a17a0-74d3-11d0-b6fe-00a0c90f57da}";
    const WCHAR fallback[] = L"%SystemRoot%\\System32\\shell32.dll,-2\0";
    const WCHAR source[] = L"%windir%\\system32\\shell32.dll,-8\0";
    const WCHAR id[] = L"7", installer[] = L"shell32.dll,UnusedEntry";
    HKEY cls;
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, unknown_key, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS,
                            NULL, &cls, NULL));
    CHECK(!pRegSetValueExW(cls, L"IconPath", 0, REG_MULTI_SZ, (BYTE *)fallback, sizeof fallback));
    CHECK(!pRegCloseKey(cls));
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, display_key, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS,
                            NULL, &cls, NULL));
    CHECK(!pRegSetValueExW(cls, L"Icon", 0, REG_SZ, (BYTE *)id, sizeof id));
    CHECK(!pRegSetValueExW(cls, L"Installer32", 0, REG_SZ, (BYTE *)installer, sizeof installer));
    CHECK(!pRegCloseKey(cls));
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, hid_key, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &cls, NULL));
    CHECK(!pRegSetValueExW(cls, L"IconPath", 0, REG_MULTI_SZ, (BYTE *)source, sizeof source));
    CHECK(!pRegCloseKey(cls));

    HICON large = NULL;
    CHECK(pSetupDiLoadClassIcon(&display, &large, &mini));
    CHECK(mini == 2 && !check_icon(large, 32));
    CHECK(pSetupDiLoadClassIcon(&missing, &large, &mini));
    CHECK(mini == 18 && !check_icon(large, 32));
    CHECK(pSetupDiLoadClassIcon(&hid, NULL, &mini));
    int found = -1;
    CHECK(pSetupDiGetClassBitmapIndex(&hid, &found) && found == mini && found != 18);

    CHECK(!pSetupDiGetClassImageListExA(&list, "remote", NULL));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(pSetupDiGetClassImageListExW(&list, NULL, NULL));
    CHECK(list.ImageList && pImageList_GetImageCount(list.ImageList) == 3);
    int a, b, c;
    CHECK(pSetupDiGetClassImageIndex(&list, &missing, &a));
    CHECK(pSetupDiGetClassImageIndex(&list, &display, &b));
    CHECK(pSetupDiGetClassImageIndex(&list, &hid, &c));
    CHECK(a != b && a != c && b != c);
    CHECK(!check_icon(pImageList_GetIcon(list.ImageList, b, ILD_NORMAL), 16));
    SP_CLASSIMAGELIST_DATA stale = list;
    CHECK(pSetupDiDestroyClassImageList(&list));
    CHECK(!pSetupDiGetClassImageIndex(&stale, &display, &b) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pSetupDiDestroyClassImageList(&list));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryA("advapi32.dll"), setup = LoadLibraryA("setupapi.dll"),
            common = LoadLibraryA("comctl32.dll");
    CHECK(adv && setup && common);
    LOAD(adv, RegCreateKeyExW);
    LOAD(adv, RegOverridePredefKey);
    LOAD(adv, RegCloseKey);
    LOAD(adv, RegDeleteTreeW);
    const WCHAR fixture[] = L"Software\\SetupClassIconsProbe_fea26091";
    HKEY root;
    DWORD disposition = 0;
    CHECK(!pRegCreateKeyExW(HKEY_CURRENT_USER, fixture, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &root, &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(!pRegOverridePredefKey(HKEY_LOCAL_MACHINE, root));
    int result = run(adv, setup, common);
    CHECK(!pRegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL));
    CHECK(!pRegCloseKey(root));
    CHECK(!pRegDeleteTreeW(HKEY_CURRENT_USER, fixture));
    CHECK(!result);
    puts("setup icons ok");
    puts("PASS setup_icons");
    return 0;
}
