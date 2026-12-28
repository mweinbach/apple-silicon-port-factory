// 26100 default-clock frames and 19041's explicit discard operation.
#include "check.h"

#define INVALID ((LONG)0xc000000d)
#define FAULT ((LONG)0xc0000005)
#define DENIED ((LONG)0xc0000022)
#define BUSY_FRAME ((LONG)0xc0000708)
#define MISSING ((LONG)0xc0000225)
#define UNSUPPORTED ((LONG)0xc00000bb)

typedef LONG (WINAPI *Connect)(BOOL, HANDLE, HANDLE *);
typedef LONG (WINAPI *Begin)(HANDLE, const void *, UINT64 *);
typedef LONG (WINAPI *Drain)(HANDLE, const UINT64 *, const void **);
typedef LONG (WINAPI *Finish)(HANDLE, const void *);
typedef LONG (WINAPI *Retire)(HANDLE, const UINT64 *, const void *);
typedef LONG (WINAPI *OpenTokens)(HANDLE *, SIZE_T *, HANDLE *, HANDLE *);
typedef LONG (WINAPI *ReadTokens)(const UINT64 *, UINT32 *, BOOL *);
typedef LONG (WINAPI *Latest)(int, UINT64 *);
typedef LONG (WINAPI *Timing)(void *, void *);
typedef LONG (WINAPI *Stats)(const UINT64 *, void *, ULONG, void *, ULONG *);
#define GET(t, name) ((t)(void *)GetProcAddress(u, "NtDComposition" #name))

int main(void) {
    HMODULE u = LoadLibraryW(L"win32u.dll");
    CHECK(u);
    Connect connect_peer = GET(Connect, CreateConnection);
    Begin begin = GET(Begin, BeginFrame);
    Drain drain = GET(Drain, GetConnectionBatch);
    Finish confirm = GET(Finish, ConfirmFrame);
    Finish discard = GET(Finish, DiscardFrame);
    Retire retire = GET(Retire, RetireFrame);
    OpenTokens open = (OpenTokens)(void *)GetProcAddress(u, "NtTokenManagerOpenSectionAndEvents");
    ReadTokens read[] = {GET(ReadTokens, GetFrameLegacyTokens), GET(ReadTokens, GetFrameSurfaceUpdates)};
    CHECK(retire && open && read[0] && read[1]);
    Latest latest = GET(Latest, GetFrameId);
    Timing timing = GET(Timing, GetFrameStatistics);
    Stats stats = GET(Stats, GetStatistics);
    CHECK(connect_peer && begin && drain && confirm && discard && latest && timing && stats);
    HANDLE h, section, ready, start, other, ready2, start2;
    SIZE_T size = 0xaa;
    CHECK(open(&section, &size, &ready, &start) == DENIED);
    CHECK(!size && section == INVALID_HANDLE_VALUE && ready == section && start == section);
    BOOL (WINAPI *desktop)(DWORD, UINT64 *) = (void *)GetProcAddress(u, "NtUserGetDesktopID");
    BOOL (WINAPI *session)(DWORD) = (void *)GetProcAddress(u, "NtUserCheckProcessSession");
    CHECK(desktop && session);
    CHECK(!desktop(1, (void *)1) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!session(GetCurrentProcessId()) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(connect_peer(1, NULL, &h) == 0);
    BYTE raw[10] = {0};
    UINT64 desk = 0;
    SetLastError(0x519);
    CHECK(session(GetCurrentProcessId()) && GetLastError() == 0x519);
    CHECK(!desktop(0, &desk) && !desktop(1, (void *)1) && !desk);
    CHECK(desktop(1, (UINT64 *)(raw + 1)) && !raw[0] && !raw[9]);
    CHECK(desktop(1, &desk) && desk && !memcmp(&desk, raw + 1, 8));
    CHECK(GetLastError() == 0x519);
    CHECK(!session(0xffffffff) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(open(NULL, &size, &ready, &start) == INVALID);
    CHECK(open(&section, &size, &ready, &ready) == FAULT);
    CHECK(open(&section, &size, &ready, &start) == 0 && size == 4096);
    CHECK(open(&other, &size, &ready2, &start2) == 0 && size == 4096);
    CHECK(section != other && ready != ready2 && start != start2);
    CHECK(!MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, size));
    const BYTE *view = MapViewOfFile(section, FILE_MAP_READ, 0, 0, size);
    CHECK(view && !view[0] && !view[size-1]);
    CHECK(!SetEvent(ready) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(WaitForSingleObject(ready2, 0) == WAIT_TIMEOUT);
    CHECK(SetEvent(start) && WaitForSingleObject(start2, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(start, 0) == WAIT_TIMEOUT);
    LARGE_INTEGER now, freq;
    CHECK(QueryPerformanceCounter(&now) && QueryPerformanceFrequency(&freq));
    UINT64 period = freq.QuadPart / 60;
    UINT64 clock[17] = {0, now.QuadPart, period, now.QuadPart + period / 2};
    const ULONG caps[5] = {0x9100, 0x9100, 1, 0, 0};
    memcpy(clock + 14, caps, sizeof(caps));
    BYTE wire[138] = {0}, id_buf[10], out[10];
    memcpy(wire + 1, clock, 136);
    memset(id_buf, 0x55, sizeof(id_buf));
    memset(out, 0xaa, sizeof(out));
    UINT64 *idp = (UINT64 *)(id_buf + 1);
    const void **head = (const void **)(out + 1);
    UINT64 zero = 0, id = 9, current = 0, before = 0;
    SetLastError(0x1567);
    CHECK(latest(1, &before) == 0);
    CHECK(begin(h, NULL, &id) == INVALID && !id);
    CHECK(begin(h, (void *)1, &id) == FAULT);
    CHECK(begin(NULL, wire + 1, &id) == DENIED);
    CHECK(begin(h, wire + 1, (UINT64 *)1) == FAULT);
    wire[129] = 1;
    CHECK(begin(h, wire + 1, &id) == UNSUPPORTED);
    wire[129] = 0;
    CHECK(drain(h, &zero, head) == 0);
    CHECK(begin(h, wire + 1, idp) == 0);
    memcpy(&id, idp, 8);
    CHECK(id && id_buf[0] == 0x55 && id_buf[9] == 0x55);
    CHECK(latest(0, &current) == 0 && current == id);
    CHECK(latest(1, &current) == 0 && current == before);
    CHECK(begin(h, wire + 1, &current) == BUSY_FRAME && !current);
    CHECK(UnmapViewOfFile(view));
    HANDLE alias;
    CHECK(DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &alias, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(CloseHandle(h));
    CHECK(drain(h, idp, head) == DENIED);
    h = alias;
    CHECK(session(GetCurrentProcessId()) && desktop(1, &desk) && !memcmp(&desk, raw + 1, 8));
    SetLastError(0x1567);
    for (int i = 0; i < 2; ++i) {
        UINT32 count = 7;
        BOOL more = TRUE;
        CHECK(read[i](idp, &count, &more) == (LONG)0xc0000001 && !count && !more);
    }
    view = MapViewOfFile(other, FILE_MAP_READ, 0, 0, size);
    CHECK(view);
    for (int i = 0; i < 2; ++i) {
        UINT32 count = 7;
        BOOL more = TRUE;
        CHECK(read[i](&zero, &count, &more) == INVALID && !count && !more);
        CHECK(read[i]((void *)1, &count, &more) == FAULT);
        CHECK(read[i](idp, NULL, &more) == FAULT);
        count = 5;
        more = TRUE;
        CHECK(read[i](idp, &count, &more) == 0 && !count && !more);
    }
    UINT64 times[5] = {0};
    ULONG features[5];
    CHECK(timing(times, features) == 0 && !memcmp(features, caps, sizeof(caps)));
    CHECK(times[0] == clock[1] && (times[1] >> 32) == period);
    CHECK((ULONG)times[1] == freq.QuadPart && times[3] == (UINT64)freq.QuadPart);
    CHECK(times[4] == clock[1] + ((times[2] - clock[1]) / period + 2) * period);
    UINT64 info[6] = {id, clock[1] - period, clock[1], period, 0, 0};
    ULONG n = 13;
    UINT64 recorded[3];
    CHECK(stats(idp, recorded, 0, NULL, &n) == MISSING && n == 13);
    CHECK(drain(h, NULL, head) == INVALID && drain(h, idp, NULL) == INVALID);
    CHECK(drain(h, (void *)1, head) == FAULT);
    CHECK(drain(NULL, idp, head) == DENIED);
    memset(out, 0xaa, sizeof(out));
    CHECK(drain(h, idp, head) == 0);
    CHECK(!memcmp(out + 1, &zero, 8) && out[0] == 0xaa && out[9] == 0xaa);
    CHECK(drain(h, idp, head) == BUSY_FRAME);
    info[4] = 1;
    CHECK(confirm(h, info) == FAULT);
    BYTE target[120] = {0};
    info[5] = (UINT64)target;
    CHECK(confirm(h, info) == UNSUPPORTED);
    info[5] = 0;
    info[4] = 0;
    CHECK(confirm(h, info) == 0);
    CHECK(latest(1, &current) == 0 && current == id);
    CHECK(latest(2, &current) == 0 && current == id);
    CHECK(stats(idp, recorded, 0, NULL, &n) == 0 && !n && !memcmp(recorded, info + 1, 24));
    CHECK(confirm(h, info) == MISSING && discard(h, idp) == MISSING);
    UINT32 count = 6;
    BOOL more = TRUE;
    CHECK(read[1](idp, &count, &more) == MISSING && !count && !more);
    CHECK(begin(h, wire + 1, &current) == 0 && current > id);
    CHECK(drain(h, &current, (const void **)1) == FAULT);
    CHECK(drain(h, &current, head) == BUSY_FRAME);
    CHECK(discard(h, &current) == 0 && discard(h, &current) == MISSING);
    CHECK(stats(&current, recorded, 0, NULL, &n) == MISSING);
    CHECK(latest(2, &current) == 0 && current == id);
    UINT64 prior, dxgi[4] = {0};
    CHECK(begin(h, wire + 1, &prior) == 0 && drain(h, &prior, head) == 0);
    CHECK(begin(h, wire + 1, &current) == 0 && drain(h, &current, head) == 0);
    CHECK(retire(h, &current, NULL) == INVALID && retire(h, &current, (void *)1) == FAULT);
    CHECK(read[0](&prior, &count, &more) == 0);
    CHECK(retire(h, &current, dxgi) == 0);
    CHECK(retire(h, &current, dxgi) == MISSING && discard(h, &prior) == MISSING);
    CHECK(GetLastError() == 0x1567);
    CHECK(SetEvent(start2));
    CHECK(CloseHandle(h));
    CHECK(!desktop(1, &desk) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!session(0) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(read[0](&current, &count, &more) == DENIED);
    CHECK(connect_peer(1, NULL, &h) == 0);
    HANDLE s3, r3, now3;
    CHECK(open(&s3, &size, &r3, &now3) == 0 && WaitForSingleObject(now3, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(s3) && CloseHandle(r3) && CloseHandle(now3));
    CHECK(CloseHandle(section) && CloseHandle(ready) && CloseHandle(start));
    CHECK(CloseHandle(other) && CloseHandle(ready2) && CloseHandle(start2));
    CHECK(!view[size-1] && UnmapViewOfFile(view));
    CHECK(CloseHandle(h));
    puts("PASS zero_transport651");
    return 0;
}
