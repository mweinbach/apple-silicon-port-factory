#undef _WIN32_WINNT
// SFC forwards and USERENV's 12-argument private export. No target activation.
#include "check.h"

typedef DWORD (WINAPI *connect_fn)(DWORD);
typedef BOOL (WINAPI *restore_fn)(const void *, void *);
typedef BOOL (WINAPI *verify_fn)(LPCSTR, LPSTR, DWORD);
typedef BOOL (WINAPI *link_fn)(int, LPCSTR, LPCSTR, LPCSTR, LPCSTR,
                               DWORD, LPCSTR, WORD, DWORD, LPCSTR, LPCSTR, DWORD);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE s = LoadLibraryA("sfc.dll"), p = LoadLibraryA("sfc_os.dll");
    HMODULE u = LoadLibraryA("userenv.dll");
    CHECK(s && p && u && s != p);
    connect_fn slot = (void *)GetProcAddress(s, MAKEINTRESOURCEA(3));
    connect_fn named = (void *)GetProcAddress(p, "SfcConnectToServer");
    CHECK(slot && named && !GetProcAddress(s, "SfcConnectToServer"));
    CHECK(!GetProcAddress(s, "#3") && !GetProcAddress(p, MAKEINTRESOURCEA(3)));
    SetLastError(0x4422);
    CHECK(!slot(0xffffffff) && !named(0) && GetLastError() == 0x4422);
    for (int i = 0; i < 2; i++) {
        HMODULE module = i ? p : s;
        verify_fn verify = (void *)GetProcAddress(module, "SfpVerifyFile");
        char msg[] = "sentinel";
        CHECK(verify && !verify("local.txt", msg, sizeof(msg)));
        CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED && !strcmp(msg, "sentinel"));
        static const char *names[] = {"SRSetRestorePointA", "SRSetRestorePointW", "SRSetRestorePoint"};
        for (unsigned j = 0; j < (i ? 2u : 3u); j++) {
            restore_fn restore = (void *)GetProcAddress(module, names[j]);
            BYTE input[530] = {0, 100}, output[14];
            memset(output, 0xa5, sizeof(output));
            CHECK(restore && !restore(input + 1, output + 1));
            DWORD code;
            memcpy(&code, output + 1, 4);
            CHECK(code == ERROR_SERVICE_DISABLED && output[0] == 0xa5);
            for (size_t k = 5; k < sizeof(output); k++) CHECK(output[k] == 0xa5);
            CHECK(!restore(NULL, output + 1) && GetLastError() == ERROR_INVALID_PARAMETER);
        }
    }
    link_fn link = (void *)GetProcAddress(u, MAKEINTRESOURCEA(138));
    CHECK(link && !GetProcAddress(u, "#138") && !GetProcAddress(u, "USERENV_138"));
    CHECK(!link(5, "..", "Manual", "C:\\Manual.txt", NULL, 0, NULL, 0, 1, NULL, NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_NAME);
    CHECK(!link(5, NULL, "Manual", "C:\\Manual.txt", NULL, 0, NULL, 0, 1, NULL, NULL, 5));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    puts("PASS services_ordinals");
    return 0;
}
