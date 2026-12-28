/* SHELL32 #63 uses the seven-argument Unicode contract. Deliberately
 * malformed requests exercise stack arguments before any UI can open. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <commdlg.h>
#include <cderr.h>
#include <shlobj.h>

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll"), common = LoadLibraryW(L"comdlg32.dll");
    CHECK(shell && common);
    __typeof__(&GetFileNameFromBrowse) browse = (void *)GetProcAddress(shell, "GetFileNameFromBrowse");
    __typeof__(&GetFileNameFromBrowse) ordinal = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(63));
    __typeof__(&CommDlgExtendedError) error = (void *)GetProcAddress(common, "CommDlgExtendedError");
    CHECK(browse && ordinal && error);
    CHECK(!GetProcAddress(common, "GetFileNameFromBrowse"));
    CHECK(!browse(NULL, NULL, 0, NULL, NULL, NULL, NULL) && error() == CDERR_INITIALIZATION);
    WCHAR buf[16] = L"Existing";
    CHECK(!ordinal(NULL, buf, 1, L"C:\\", L"txt", L"Text\0*.txt\0", L"Select"));
    CHECK(error() == FNERR_INVALIDFILENAME && !wcscmp(buf, L"Existing"));
    CHECK(!browse(NULL, buf, 16, L"C:\\", L"bad/ext", L"Text\0*.txt\0", L"Select"));
    CHECK(error() == FNERR_INVALIDFILENAME && !wcscmp(buf, L"Existing"));
    CHECK(!ordinal(NULL, buf, 16, L"C:\\", L"txt", L"Bad\0\0", L"Select"));
    CHECK(error() == FNERR_INVALIDFILENAME && !wcscmp(buf, L"Existing"));
    CHECK(FreeLibrary(shell) && FreeLibrary(common));
    puts("PASS shell_browse");
    return 0;
}
