#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef struct {
    DWORD count;
    BYTE *data;
    DWORD capacity;
    BYTE step, width, flags;
} Fdsa;

_Static_assert(sizeof(Fdsa) == 24 && offsetof(Fdsa, data) == 8, "Win64 FDSA");
_Static_assert(sizeof(SECURITY_ATTRIBUTES) == 24 && sizeof(SECURITY_DESCRIPTOR) == 40, "Win64 WinNT layout");

int main(void) {
    HMODULE lib = LoadLibraryW(L"shlwapi.dll");
    CHECK(lib);
#define ORD(num) ((void *)GetProcAddress(lib, MAKEINTRESOURCEA(num)))
    BOOL(WINAPI * initialize)(DWORD, DWORD, void *, void *, DWORD) = ORD(208);
    BOOL(WINAPI * destroy)(void *) = ORD(209);
    DWORD(WINAPI * insert)(void *, DWORD, const void *) = ORD(210);
    BOOL(WINAPI * erase)(void *, DWORD) = ORD(211);
    CHECK(initialize && destroy && insert && erase);
    CHECK(!GetProcAddress(lib, "FDSA_Initialize"));
    Fdsa state;
    BYTE original[8], metadata[26];
    memset(original, 0xab, sizeof(original));
    memset(metadata, 0xcc, sizeof(metadata));
    void *slot = metadata + 1;
    CHECK(initialize(3, 2, slot, original + 1, 2));
    memcpy(&state, slot, sizeof(state));
    CHECK(!state.count && state.capacity == 2 && state.width == 3 && state.step == 2 && !state.flags);
    CHECK(state.data == original + 1 && !memcmp(state.data, "\0\0\0\0\0", 6));
    CHECK(insert(slot, 99, "abc") == 0 && insert(slot, 0, "def") == 0);
    CHECK(!memcmp(original + 1, "defabc", 6));
    CHECK(insert(slot, 1, "ghi") == 1);
    memcpy(&state, slot, sizeof(state));
    CHECK(state.count == 3 && state.data != original + 1 && state.capacity == 4 && state.flags == 1);
    CHECK(!memcmp(state.data, "defghiabc\0\0", 12));
    CHECK(insert(slot, 0, state.data + 6) == 0);
    CHECK(insert(slot, 1, state.data + 9) == 1);
    memcpy(&state, slot, sizeof(state));
    CHECK(state.count == 5 && state.capacity == 6 && !memcmp(state.data, "abcabcdefghiabc", 15));
    CHECK(erase(slot, 2) && !erase(slot, 4));
    CHECK(!memcmp(state.data, "abcabcghiabc\0\0", 15));
    CHECK(!destroy(slot) && !memcmp(original + 1, "defabc", 6));
    CHECK(initialize(3, 0, slot, original + 1, 2) && destroy(slot));
    CHECK(metadata[0] == 0xcc && metadata[25] == 0xcc && original[0] == 0xab && original[7] == 0xab);

    SECURITY_ATTRIBUTES *(WINAPI * build)(SECURITY_ATTRIBUTES *, SECURITY_DESCRIPTOR *, DWORD) = ORD(356);
    SECURITY_ATTRIBUTES attrs;
    SECURITY_DESCRIPTOR descriptor;
    CHECK(build && !build(&attrs, NULL, 0));
    CHECK(build(&attrs, &descriptor, 0) == &attrs);
    CHECK(attrs.nLength == sizeof(attrs) && attrs.lpSecurityDescriptor == &descriptor &&
          !attrs.bInheritHandle);
    CHECK(descriptor.Revision == SECURITY_DESCRIPTOR_REVISION && (descriptor.Control & SE_DACL_PRESENT) &&
          !descriptor.Dacl && !descriptor.Sacl);

    HANDLE(WINAPI * by_guid)(const GUID *) = ORD(222);
    LONG(WINAPI * value)(HANDLE) = ORD(223);
    LONG(WINAPI * increment)(HANDLE) = ORD(224);
    HANDLE(WINAPI * create_a)(LPCSTR, DWORD) = ORD(422);
    HANDLE(WINAPI * create_w)(LPCWSTR, DWORD) = ORD(423);
    DWORD(WINAPI * decrement)(HANDLE) = ORD(424);
    CHECK(by_guid && value && increment && create_a && create_w && decrement);
    HANDLE a = create_a("fdsa-guest-test", 2);
    HANDLE b = create_w(L"fdsa-guest-test", 7);
    CHECK(a && b && a != b && GetLastError() == ERROR_ALREADY_EXISTS);
    HANDLE sem = OpenSemaphoreW(SYNCHRONIZE | SEMAPHORE_MODIFY_STATE, FALSE, L"shell.fdsa-guest-test");
    CHECK(sem && value(a) == 2 && increment(b) == 3 && value(sem) == 3);
    CHECK(WaitForSingleObject(sem, 0) == WAIT_OBJECT_0);
    CHECK(decrement(a) == 1 && decrement(b) == 0 && decrement(sem) == 0xffffffffu);
    CHECK(WaitForSingleObject(sem, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(a) && CloseHandle(b) && CloseHandle(sem));
    CHECK(!OpenSemaphoreW(SYNCHRONIZE, FALSE, L"shell.fdsa-guest-test"));

    const GUID id = {0x71722351, 0x0110, 0x0004, {0x55, 0x12, 0x60, 0x50, 0x40, 0x30, 0x20, 0x10}};
    a = by_guid(&id);
    b = create_a("{71722351-0110-0004-5512-605040302010}", 9);
    CHECK(a && b && value(b) == 0 && increment(a) == 1 && value(b) == 1);
    CHECK(CloseHandle(a) && CloseHandle(b));
    puts("PASS shlwapi_alloc");
    return 0;
}
