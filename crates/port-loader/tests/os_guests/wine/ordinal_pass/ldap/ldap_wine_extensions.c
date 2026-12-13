// Feature only. Run with the Port Factory wine-extensions feature enabled.
// All paths are names under guest Temp. No files are created.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, convention, ret, name, ...)                                 \
    ret(convention *call_##name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(call_##name)

#define STATUS_BAD_PARAMETER ((LONG)0xc000000d)
#define STATUS_DENIED ((LONG)0xc0000022)
#define STATUS_UNAVAILABLE ((LONG)0xc00000bb)
#define STATUS_BAD_HANDLE ((LONG)0xc0000008)

struct debug_channel {
    unsigned char flags;
    char name[15];
};

static LONG (WINAPI *control)(void *);
static volatile LONG control_calls;
static BOOL WINAPI receive_control(DWORD event) {
    if (event != CTRL_BREAK_EVENT)
        return FALSE;
    InterlockedIncrement(&control_calls);
    return TRUE;
}

static DWORD WINAPI control_thread(void *arg) {
    control(arg);
    return 0xbeef; // Reaching this instruction would miss RtlExitUserThread semantics.
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE kernel = LoadLibraryW(L"kernel32.dll");
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(kernel && nt);
    BIND(nt, __cdecl, const char *, wine_get_version, void);
    BIND(nt, __cdecl, const char *, wine_get_build_id, void);
    BIND(nt, __cdecl, void, wine_get_host_version, const char **, const char **);
    CHECK(strstr(call_wine_get_version(), "Port Factory"));
    CHECK(strstr(call_wine_get_build_id(), "Port Factory win32-rt"));
    CHECK(call_wine_get_version() == call_wine_get_version());
    CHECK(call_wine_get_build_id() == call_wine_get_build_id());

    BIND(kernel, __cdecl, char *, wine_get_unix_file_name, const WCHAR *);
    BIND(kernel, __cdecl, WCHAR *, wine_get_dos_file_name, const char *);
    BIND(nt, __cdecl, unsigned, wine_server_call, void *);
    BIND(nt, __cdecl, LONG, wine_server_fd_to_handle, int, unsigned, unsigned, HANDLE *);
    BIND(nt, __cdecl, LONG, wine_server_handle_to_fd, HANDLE, unsigned, int *, unsigned *);
    BIND(nt, WINAPI, LONG, __wine_unix_spawnvp, const char *const *, int);
    BIND(nt, WINAPI, LONG, __wine_ctrl_routine, void *);
    BIND(nt, WINAPI, int, __wine_dbg_write, const char *, unsigned);
    BIND(nt, __cdecl, unsigned char, __wine_dbg_get_channel_flags, struct debug_channel *);
    BIND(nt, __cdecl, int, __wine_dbg_header, int, struct debug_channel *, const char *);
    BIND(nt, __cdecl, int, __wine_dbg_output, const char *);
    BIND(nt, __cdecl, const char *, __wine_dbg_strdup, const char *);

    unsigned char slots[18];
    memset(slots, 0xcc, sizeof(slots));
    const char *sysname, *release;
    SetLastError(0x1234);
    call_wine_get_host_version((const char **)(void *)(slots + 1), (const char **)(void *)(slots + 9));
    call_wine_get_host_version(NULL, NULL);
    CHECK(GetLastError() == 0x1234);
    memcpy(&sysname, slots + 1, 8);
    memcpy(&release, slots + 9, 8);
    CHECK(slots[0] == 0xcc && slots[17] == 0xcc);
    CHECK(sysname && !strcmp(sysname, "Darwin") && release);

    WCHAR guest[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, guest);
    static const WCHAR leaf[] = L"portfactory-\x03bb-fixture";
    CHECK(n && n + sizeof(leaf) / sizeof(WCHAR) < MAX_PATH);
    memcpy(guest + n, leaf, sizeof(leaf));
    char *host = call_wine_get_unix_file_name(guest);
    CHECK(host && host[0] == '/');
    WCHAR *back = call_wine_get_dos_file_name(host);
    CHECK(back && wcsstr(back, leaf));
    char *again = call_wine_get_unix_file_name(back);
    CHECK(again && !strcmp(host, again));
    CHECK(HeapFree(GetProcessHeap(), 0, host));
    CHECK(HeapFree(GetProcessHeap(), 0, back));
    CHECK(HeapFree(GetProcessHeap(), 0, again));
    CHECK(!call_wine_get_dos_file_name("/../outside") && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!call_wine_get_unix_file_name(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);

    struct debug_channel channel = {0x80, "probe"};
    CHECK(call___wine_dbg_get_channel_flags(&channel) == 3 && channel.flags == 3);
    CHECK(call___wine_dbg_header(3, &channel, "probe") == -1);
    CHECK(call___wine_dbg_header(1, &channel, "fixture") > 0);
    CHECK(call___wine_dbg_header(1, &channel, "fixture") == 0);
    CHECK(call___wine_dbg_output("line\npart") == 9);
    CHECK(call___wine_dbg_header(1, &channel, "fixture") == 0);
    CHECK(call___wine_dbg_output("\n") == 1);
    CHECK(call___wine_dbg_write("A\0B", 3) == 3);
    CHECK(call___wine_dbg_write(NULL, 0) == 0);
    CHECK(call___wine_dbg_write(NULL, 0xffffffffu) == -1);
    char original[] = "temporary";
    const char *copy = call___wine_dbg_strdup(original);
    original[0] = 'x';
    CHECK(copy && !strcmp(copy, "temporary"));
    char long_text[1021];
    memset(long_text, 'x', sizeof(long_text) - 1);
    long_text[1020] = 0;
    CHECK(!call___wine_dbg_strdup(long_text));
    CHECK(!strcmp(copy, "temporary"));

    unsigned char request[162] = {0};
    SetLastError(0x5432);
    CHECK(call_wine_server_call(request + 1) == 0xc0000037u);
    request[65] = 6;
    CHECK(call_wine_server_call(request + 1) == (unsigned)STATUS_BAD_PARAMETER);
    CHECK(request[0] == 0 && request[1] == 0 && request[65] == 6 && request[161] == 0);
    HANDLE out = (HANDLE)(uintptr_t)0x12345678;
    CHECK(call_wine_server_fd_to_handle(-1, 0, 0, &out) == STATUS_BAD_HANDLE && !out);
    CHECK(call_wine_server_fd_to_handle(0x7fffffff, 0, 0, &out) == STATUS_UNAVAILABLE && !out);
    int fd = -99;
    unsigned options = 0x12345678;
    CHECK(call_wine_server_handle_to_fd(NULL, 0, &fd, &options) == STATUS_BAD_HANDLE);
    CHECK(fd == -99 && options == 0x12345678);
    const char *argv[] = {"port-factory-disabled-fixture", NULL};
    CHECK(call___wine_unix_spawnvp(NULL, 0) == STATUS_BAD_PARAMETER);
    CHECK(call___wine_unix_spawnvp(argv, 1) == STATUS_DENIED);
    CHECK(GetLastError() == 0x5432);
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(event);
    CHECK(call_wine_server_handle_to_fd(event, 0, &fd, &options) == STATUS_UNAVAILABLE);
    CHECK(fd == -99 && options == 0x12345678);
    CHECK(CloseHandle(event));

    // Only the synthetic Windows worker receives this callback. No host signal is sent.
    CHECK(SetConsoleCtrlHandler(receive_control, TRUE));
    control = call___wine_ctrl_routine;
    HANDLE thread = CreateThread(NULL, 0, control_thread, (void *)(uintptr_t)CTRL_BREAK_EVENT, 0, NULL);
    CHECK(thread && WaitForSingleObject(thread, 10000) == WAIT_OBJECT_0);
    DWORD code = 0;
    CHECK(GetExitCodeThread(thread, &code) && code == 1 && control_calls == 1);
    CHECK(CloseHandle(thread));
    CHECK(SetConsoleCtrlHandler(receive_control, FALSE));
    CHECK(FreeLibrary(nt));
    CHECK(FreeLibrary(kernel));
    puts("PASS ldap_wine_extensions");
    return 0;
}
