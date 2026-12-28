// Read-only volume information for a file in the private guest VFS.
#undef _WIN32_WINNT
#include "check.h"
static ULONG u32at(const BYTE *data) {
    ULONG n;
    memcpy(&n, data, 4);
    return n;
}
static ULONGLONG u64at(const BYTE *data) {
    ULONGLONG n;
    memcpy(&n, data, 8);
    return n;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    LONG(WINAPI * query)(HANDLE, BYTE *, BYTE *, ULONG, ULONG) =
        (void *)GetProcAddress(nt, "NtQueryVolumeInformationFile");
    CHECK(query);
    WCHAR temp[MAX_PATH], name[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(temp, L"nfs", 0, name));
    HANDLE file = CreateFileW(name, GENERIC_READ, 7, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    ULARGE_INTEGER capacity;
    DWORD sectors, unit;
    CHECK(GetDiskFreeSpaceExW(temp, NULL, &capacity, NULL));
    CHECK(GetDiskFreeSpaceW(temp, &sectors, &unit, NULL, NULL));
    CHECK(sectors && unit);
    BYTE io_raw[18], storage[98], *io = io_raw + 1, *out = storage + 1;
    memset(io_raw, 0x6d, sizeof(io_raw));
    ULONG classes[] = {3, 4, 7, 14}, lengths[] = {24, 8, 32, 96};
    SetLastError(0x2345);
    for (ULONG i = 0; i < 4; i++) {
        ULONG cl = classes[i], len = lengths[i];
        memset(storage, 0x55, sizeof(storage));
        CHECK(query(file, io, out, len - 1, cl) == (LONG)0xc0000023);
        CHECK(u32at(io) == 0xc0000023 && !u64at(io + 8));
        CHECK(u64at(out) == 0x5555555555555555ull);
        CHECK(!query(file, io, out, 96, cl));
        CHECK(!u32at(io) && u64at(io + 8) == len);
        CHECK(u32at(io + 4) == 0x6d6d6d6d && io_raw[0] == 0x6d && io_raw[17] == 0x6d);
        CHECK(storage[0] == 0x55 && out[len] == 0x55);
        if (cl == 4) {
            CHECK(u32at(out) == 8 && (u32at(out + 4) & 0x20));
        } else {
            CHECK(u64at(out) == capacity.QuadPart / (sectors * unit));
            CHECK(u64at(out + 8) <= u64at(out));
            CHECK(u32at(out + len - 8) == sectors && u32at(out + len - 4) == unit);
            if (cl == 7)
                CHECK(u64at(out + 8) <= u64at(out + 16));
            if (cl == 14) {
                CHECK(u64at(out) == u64at(out + 8) + u64at(out + 48));
                CHECK(u64at(out + 24) == u64at(out + 32) + u64at(out + 48));
            }
        }
    }
    CHECK(query(file, io, out, 96, 0) == (LONG)0xc000000d);
    CHECK(query(file, io, out, 96, 1) == (LONG)0xc00000bb);
    CHECK(query(file, io, (BYTE *)1, 96, 3) == (LONG)0xc0000005);
    CHECK(query(file, (BYTE *)1, out, 96, 3) == (LONG)0xc0000005);
    CHECK(GetLastError() == 0x2345);
    CHECK(CloseHandle(file));
    CHECK(query(file, io, out, 96, 3) == (LONG)0xc0000008);
    CHECK(DeleteFileW(name));
    puts("PASS ntdll_volume");
    return 0;
}
