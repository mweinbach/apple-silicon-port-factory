// Isolated guest Temp only. CREATE_NEW and FAIL_IF_EXISTS guard every
// output, and retained files are closed with FILE_FLAG_DELETE_ON_CLOSE.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(result, name, ...)                                                   \
    result(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(kernel, #name); \
    CHECK(p##name)

static BYTE payload[65536 + 9], result[65536 + 9];
static struct {
    DWORD action, calls, bad;
    LONGLONG done;
    BOOL cancel;
} trace;

static DWORD CALLBACK update(LARGE_INTEGER total, LARGE_INTEGER done, LARGE_INTEGER stream_size,
                             LARGE_INTEGER stream_done, DWORD number, DWORD reason, HANDLE src, HANDLE dst,
                             LPVOID ctx) {
    if (ctx != &trace || number != 1 || total.QuadPart != sizeof(payload) ||
        total.QuadPart != stream_size.QuadPart || done.QuadPart != stream_done.QuadPart || src == dst ||
        GetFileType(src) != FILE_TYPE_DISK || GetFileType(dst) != FILE_TYPE_DISK)
        trace.bad++;
    if (++trace.calls == 1) {
        if (reason != CALLBACK_STREAM_SWITCH || done.QuadPart)
            trace.bad++;
        return PROGRESS_CONTINUE;
    }
    if (reason != CALLBACK_CHUNK_FINISHED || done.QuadPart <= trace.done || done.QuadPart > total.QuadPart)
        trace.bad++;
    trace.done = done.QuadPart;
    if (trace.action == 4) {
        trace.cancel = TRUE;
        return PROGRESS_CONTINUE;
    }
    return trace.action;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    CHECK(kernel);
    BIND(BOOL, CopyFileExW, LPCWSTR, LPCWSTR, LPPROGRESS_ROUTINE, LPVOID, LPBOOL, DWORD);
    WCHAR temp[MAX_PATH], src[MAX_PATH], dst[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(temp, L"cps", 0x22ac, src));
    CHECK(GetTempFileNameW(temp, L"cpd", 0x22ac, dst));
    HANDLE owner = CreateFileW(src, GENERIC_READ | GENERIC_WRITE | DELETE, 7, NULL, CREATE_NEW,
                               FILE_FLAG_DELETE_ON_CLOSE, NULL);
    CHECK(owner != INVALID_HANDLE_VALUE);
    for (unsigned i = 0; i < sizeof(payload); ++i)
        payload[i] = (BYTE)(i ^ (i >> 4));
    CHECK(WriteFile(owner, payload, sizeof(payload), &n, NULL) && n == sizeof(payload));
    for (DWORD action = 0; action <= 4; ++action) {
        memset(&trace, 0, sizeof(trace));
        trace.action = action;
        BOOL ok = pCopyFileExW(src, dst, update, &trace, &trace.cancel, COPY_FILE_FAIL_IF_EXISTS);
        DWORD code = GetLastError();
        CHECK(!trace.bad && trace.calls == (action == PROGRESS_CONTINUE ? 3u : 2u));
        if (action == PROGRESS_CONTINUE || action == PROGRESS_QUIET)
            CHECK(ok);
        else
            CHECK(!ok && code == ERROR_REQUEST_ABORTED);
        if (action == PROGRESS_CANCEL || action == 4) {
            CHECK(GetFileAttributesW(dst) == INVALID_FILE_ATTRIBUTES &&
                  GetLastError() == ERROR_FILE_NOT_FOUND);
            continue;
        }
        HANDLE copy =
            CreateFileW(dst, GENERIC_READ | DELETE, 7, NULL, OPEN_EXISTING, FILE_FLAG_DELETE_ON_CLOSE, NULL);
        CHECK(copy != INVALID_HANDLE_VALUE);
        CHECK(ReadFile(copy, result, sizeof(result), &n, NULL));
        CHECK(n == (action == PROGRESS_STOP ? 65536 : sizeof(payload)) && !memcmp(payload, result, n));
        CHECK(CloseHandle(copy));
    }
    CHECK(CloseHandle(owner));
    puts("PASS kernel_copy_progress");
    return 0;
}
