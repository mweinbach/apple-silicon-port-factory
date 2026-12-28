#undef _WIN32_WINNT
#include "check.h"
#include <dde.h>
#include <ddeml.h>

#define LOAD(name)                                                                      \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(user, #name); \
    CHECK(p##name != NULL)

struct error_packet {
    DWORD type;
    WORD sense, size;
    MONERRSTRUCT error;
};
_Static_assert(sizeof(struct error_packet) == 32, "Win64 DDE error event");
static __typeof__(&DdeGetData) read_data;
static MONERRSTRUCT observed;
static HDDEDATA transient;
static UINT notifications, bad;
static struct error_packet *original;

static HDDEDATA CALLBACK monitor_error(UINT type, UINT fmt, HCONV h, HSZ a, HSZ b, HDDEDATA d,
                                      ULONG_PTR v1, ULONG_PTR v2) {
    ++notifications;
    if (original) original->error.dwTime = 0;
    transient = d;
    if (type != XTYP_MONITOR || fmt || h || a || b || !d || v1 || v2 != MF_ERRORS ||
        read_data(d, (BYTE *)&observed, sizeof(observed), 0) != sizeof(observed))
        ++bad;
    return NULL;
}

static HDDEDATA CALLBACK idle(UINT type, UINT fmt, HCONV h, HSZ a, HSZ b, HDDEDATA d, ULONG_PTR v1,
                              ULONG_PTR v2) {
    (void)type;
    (void)fmt;
    (void)h;
    (void)a;
    (void)b;
    (void)d;
    (void)v1;
    (void)v2;
    return NULL;
}

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(user);
    LOAD(PackDDElParam);
    LOAD(UnpackDDElParam);
    LOAD(ReuseDDElParam);
    LOAD(FreeDDElParam);
    LOAD(DdeInitializeA);
    LOAD(DdeInitializeW);
    LOAD(DdeUninitialize);
    LOAD(DdeGetLastError);
    LOAD(DdeCreateStringHandleA);
    LOAD(DdeCreateStringHandleW);
    LOAD(DdeCmpStringHandles);
    LOAD(DdeFreeStringHandle);
    LOAD(DdeKeepStringHandle);
    LOAD(DdeQueryStringA);
    LOAD(DdeQueryStringW);
    LOAD(DdeCreateDataHandle);
    LOAD(DdeAddData);
    LOAD(DdeAccessData);
    LOAD(DdeUnaccessData);
    LOAD(DdeGetData);
    LOAD(DdeFreeDataHandle);
    UINT_PTR lo = UINT64_C(0x123456789abcbeef), hi = UINT64_C(0x777777777777cafe);
    LPARAM packed = pPackDDElParam(WM_DDE_POKE, lo, hi);
    CHECK(packed && GlobalSize((HGLOBAL)packed) == sizeof(UINT_PTR) * 2);
    UINT_PTR a = 0, b = 0;
    CHECK(pUnpackDDElParam(WM_DDE_POKE, packed, &a, &b));
    CHECK(a == lo && b == hi);
    CHECK(pReuseDDElParam(packed, WM_DDE_POKE, WM_DDE_ACK, hi, lo) == packed);
    CHECK(pUnpackDDElParam(WM_DDE_ACK, packed, &a, &b));
    CHECK(a == hi && b == lo);
    CHECK(pFreeDDElParam(WM_DDE_ACK, packed));
    CHECK(pPackDDElParam(WM_DDE_INITIATE, lo, hi) == (LPARAM)(LONG)0xcafebeef);
    CHECK(pPackDDElParam(WM_DDE_EXECUTE, lo, hi) == (LPARAM)hi);
    DWORD id = 0, another = 0;
    CHECK(!pDdeInitializeA(&id, idle, APPCMD_CLIENTONLY, 0) && id);
    CHECK(!pDdeInitializeW(&another, idle, 0, 0) && another && another != id);
    HSZ item = pDdeCreateStringHandleA(id, (LPSTR)L"AtomFromDDE", CP_WINUNICODE);
    CHECK(item && (UINT_PTR)item == FindAtomW(L"AtomFromDDE"));
    CHECK(!GlobalFindAtomW(L"AtomFromDDE"));
    CHECK(pDdeKeepStringHandle(id, item));
    HSZ second = pDdeCreateStringHandleW(another, L"atomfromdde", 0);
    CHECK(item == second && !pDdeCmpStringHandles(item, second));
    CHECK(pDdeQueryStringW(id, item, NULL, 0, 0) == 11);
    BYTE buf[32] = {0};
    memset(buf, 0x57, sizeof(buf));
    CHECK(pDdeQueryStringA(id, item, (LPSTR)buf + 1, 5, CP_WINUNICODE) == 4);
    CHECK(buf[0] == 0x57 && !memcmp(buf + 1, L"Atom", 10) && buf[11] == 0x57);
    CHECK(pDdeQueryStringW(id, item, (LPWSTR)(buf + 1), 12, CP_WINANSI) == 11);
    CHECK(!strcmp((const char *)buf + 1, "AtomFromDDE"));
    BYTE seed[] = {0xab, 1, 2, 3, 4};
    HDDEDATA data = pDdeCreateDataHandle(id, seed + 1, 4, 3, item, CF_TEXT, HDATA_APPOWNED);
    CHECK(data && pDdeGetData(data, NULL, 0, 0) == 7);
    CHECK(pDdeFreeStringHandle(id, item) && pDdeFreeStringHandle(id, item));
    CHECK(FindAtomW(L"AtomFromDDE") != 0);
    CHECK(pDdeUninitialize(another) && FindAtomW(L"AtomFromDDE") == 0);
    DWORD n = 0;
    BYTE *payload = pDdeAccessData(data, &n);
    CHECK(n == 7 && payload && !memcmp(payload, "\0\0\0\1\2\3\4", 7));
    payload[4] = 9;
    CHECK(!pDdeFreeDataHandle(data));
    CHECK(pDdeGetLastError(id) == DMLERR_BUSY && !pDdeGetLastError(id));
    CHECK(pDdeUnaccessData(data));
    data = pDdeAddData(data, seed + 1, 4, 7);
    CHECK(data && pDdeGetData(data, NULL, 0, 0) == 11);
    memset(buf, 0x57, sizeof(buf));
    CHECK(pDdeGetData(data, buf + 1, sizeof(buf) - 1, 3) == 8);
    CHECK(buf[0] == 0x57 && !memcmp(buf + 1, "\1\11\3\4\1\2\3\4", 8) && buf[9] == 0x57);
    CHECK(pDdeFreeDataHandle(data));
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u);
    UINT (WINAPI *event)(const void *) = (void *)GetProcAddress(win32u, "NtUserEvent");
    CHECK(event);
    struct error_packet packet = {0};
    packet.type = MF_ERRORS;
    packet.sense = 1;
    packet.size = packet.error.cb = sizeof(packet.error);
    packet.error.wLastError = DMLERR_BUSY;
    packet.error.dwTime = 1234;
    packet.error.hTask = (HANDLE)(LONG_PTR)(LONG)GetCurrentThreadId();
    CHECK(!event(&packet) && !notifications);
    DWORD mon = 0, mon2 = 0;
    read_data = pDdeGetData;
    CHECK(pDdeInitializeW(&mon, monitor_error, APPCLASS_MONITOR | MF_LINKS, 0) && !mon);
    CHECK(!pDdeInitializeW(&mon, monitor_error, APPCLASS_MONITOR | MF_ERRORS, 0) && mon);
    CHECK(!pDdeInitializeA(&mon2, monitor_error, APPCLASS_MONITOR | MF_ERRORS, 0) && mon2);
    CHECK(!event(NULL) && !event((BYTE *)&packet + 1) && !notifications);
    packet.size--;
    CHECK(event(&packet) == DMLERR_INVALIDPARAMETER && !notifications);
    packet.size++;
    packet.error.cb--;
    CHECK(event(&packet) == DMLERR_INVALIDPARAMETER && !notifications);
    packet.error.cb++;
    original = &packet;
    CHECK(!event(&packet) && notifications == 2 && !bad && !packet.error.dwTime);
    original = NULL;
    CHECK(observed.cb == sizeof(observed) && observed.wLastError == DMLERR_BUSY &&
          observed.dwTime == 1234 && observed.hTask == packet.error.hTask);
    CHECK(!pDdeGetLastError(mon) && !pDdeGetLastError(mon2));
    CHECK(!pDdeGetData(transient, NULL, 0, 0));
    CHECK(pDdeGetLastError(id) == DMLERR_INVALIDPARAMETER);
    CHECK(pDdeUninitialize(mon2));
    CHECK(!pDdeCreateDataHandle(id, NULL, 1, UINT32_MAX, NULL, CF_TEXT, 0));
    CHECK(pDdeGetLastError(id) == DMLERR_INVALIDPARAMETER);
    CHECK(notifications == 3 && !bad && observed.cb == sizeof(observed) &&
          observed.wLastError == DMLERR_INVALIDPARAMETER && observed.hTask == packet.error.hTask);
    CHECK(pDdeUninitialize(mon));
    CHECK(!event(&packet) && notifications == 3);
    CHECK(pDdeUninitialize(id));
    CHECK(!pDdeUninitialize(id));
    puts("USER32 DDE Win64 packed messages, HSZ and HDDEDATA ok");
    puts("PASS user32_dde");
    return 0;
}
