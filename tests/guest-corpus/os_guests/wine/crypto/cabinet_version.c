#undef _WIN32_WINNT
#include "check.h"

/* Microsoft Learn /windows/win32/devnotes/{getdllversion,dllgetversion}. */
typedef LPCSTR(WINAPI *version_text_fn)(void);
typedef VOID(WINAPI *version_info_fn)(void *);

int main(void) {
    HMODULE dll = LoadLibraryW(L"cabinet.dll");
    CHECK(dll);
    FARPROC first = GetProcAddress(dll, MAKEINTRESOURCEA(1));
    FARPROC second = GetProcAddress(dll, MAKEINTRESOURCEA(2));
    CHECK(first && second);
    CHECK(first == GetProcAddress(dll, "GetDllVersion"));
    CHECK(second == GetProcAddress(dll, "DllGetVersion"));
    CHECK(first != second);
    version_text_fn text = (version_text_fn)(void *)first;
    version_info_fn info = (version_info_fn)(void *)second;
    LPCSTR result = text();
    CHECK(result && result == text());
    CHECK(!strcmp(result, "10.0.19041.1"));
    BYTE buf[22];
    DWORD size = 19, version[2] = {0};
    memset(buf, 0xa5, sizeof(buf));
    memcpy(buf + 1, &size, 4);
    info(buf + 1);
    CHECK(buf[13] == 0xa5 && buf[20] == 0xa5);
    size++;
    memcpy(buf + 1, &size, 4);
    info(buf + 1);
    memcpy(version, buf + 13, sizeof(version));
    CHECK(version[0] == (10u << 16) && version[1] == ((19041u << 16) | 1u));
    CHECK(buf[0] == 0xa5 && buf[5] == 0xa5 && buf[12] == 0xa5 && buf[21] == 0xa5);
    puts("PASS cabinet_version");
    return 0;
}
