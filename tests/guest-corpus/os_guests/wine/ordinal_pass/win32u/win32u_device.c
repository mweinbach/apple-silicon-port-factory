// Device handles, per-device present limits and logical VidPN ownership.
#undef _WIN32_WINNT
#include "check.h"

typedef LONG (WINAPI *Kmt)(void *);
#define BIND(name) Kmt name = (Kmt)(void *)GetProcAddress(nt, "NtGdiDdDDI" #name); CHECK(name)
#define INVALID ((LONG)0xc000000d)
typedef struct { UINT handle; LUID luid; UINT sources; BOOL precise; } Info;
typedef struct { UINT count; Info *items; } List;
typedef struct {
    union { UINT adapter; void *pointer; };
    UINT flags, device;
    void *commands;
    UINT size;
    void *allocations;
    UINT count;
    void *patches;
    UINT entries;
} Create;
typedef struct { UINT device; UINT *types, *sources; UINT count; } Owner;
typedef struct {
    HANDLE process;
    UINT adapter, group;
    UINT64 budget, used, reserved, available;
    UINT index;
} Memory;

_Static_assert(sizeof(Create) == 64 && sizeof(Owner) == 32 && sizeof(Memory) == 56, "x64 KMT");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"win32u.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(nt && gdi);
    BIND(EnumAdapters2);
    BIND(CloseAdapter);
    BIND(CreateDevice);
    BIND(DestroyDevice);
    BIND(SetQueuedLimit);
    BIND(GetDeviceState);
    BIND(MarkDeviceAsError);
    BIND(SetVidPnSourceOwner);
    BIND(CheckVidPnExclusiveOwnership);
    BIND(QueryVideoMemoryInfo);
    BIND(QueryStatistics);
    Kmt create_alias = (Kmt)(void *)GetProcAddress(gdi, "D3DKMTCreateDevice");
    Kmt destroy_alias = (Kmt)(void *)GetProcAddress(gdi, "D3DKMTDestroyDevice");
    CHECK(create_alias && destroy_alias);
    CHECK(CreateDevice(NULL) == INVALID && DestroyDevice(NULL) == INVALID);
    CHECK(QueryStatistics(NULL) == INVALID && GetDeviceState(NULL) == INVALID);
    Info info = {0};
    List list = {1, &info};
    CHECK(EnumAdapters2(&list) == 0 && list.count <= 1);
    Create desc = {0};
    desc.device = 0xdead1234;
    CHECK(create_alias(&desc) == INVALID && desc.device == 0xdead1234);
    if (list.count) {
        BYTE raw[66];
        memset(raw, 0x7b, sizeof(raw));
        desc.adapter = info.handle;
        memcpy(raw + 1, &desc, sizeof(desc));
        CHECK(CreateDevice(raw + 1) == 0);
        memcpy(&desc, raw + 1, sizeof(desc));
        CHECK(raw[0] == 0x7b && raw[65] == 0x7b);
        CHECK(desc.device && desc.device != 0xdead1234 && desc.device != info.handle);
        UINT first = desc.device;
        CHECK(create_alias(&desc) == 0 && desc.device && desc.device != first);
        UINT limit[4] = { first, 2, 0xabcdef, 0xcab };
        CHECK(SetQueuedLimit(limit) == 0 && limit[2] == 3 && limit[3] == 0xcab);
        limit[1] = 1; limit[2] = 5;
        CHECK(SetQueuedLimit(limit) == 0);
        limit[1] = 2; limit[2] = 0;
        CHECK(SetQueuedLimit(limit) == 0 && limit[2] == 5);
        limit[0] = desc.device;
        CHECK(SetQueuedLimit(limit) == 0 && limit[2] == 3);
        UINT type = 2, source = 0, check[2] = { info.handle, 0 };
        Owner owner = {first, &type, &source, 1};
        CHECK(info.sources > 0 && SetVidPnSourceOwner(&owner) == 0);
        CHECK(CheckVidPnExclusiveOwnership(check) == (LONG)0xc01e0006);
        owner.device = desc.device;
        CHECK(SetVidPnSourceOwner(&owner) == (LONG)0xc01e0342);
        CHECK(destroy_alias(&first) == 0 && DestroyDevice(&first) == INVALID);
        CHECK(CheckVidPnExclusiveOwnership(check) == 0);
        Memory mem = {0};
        mem.adapter = info.handle;
        mem.group = 2; mem.budget = 0xcabba9e;
        CHECK(QueryVideoMemoryInfo(&mem) == INVALID && mem.budget == 0xcabba9e);
        mem.group = 0;
        CHECK(QueryVideoMemoryInfo(&mem) == 0 && mem.used <= mem.budget);
        CHECK(!mem.reserved && mem.available == mem.budget / 2);
        BYTE stats[810];
        memset(stats, 0xbe, sizeof(stats));
        memset(stats + 1, 0, 24);
        memcpy(stats + 5, &info.luid, sizeof(info.luid));
        CHECK(QueryStatistics(stats + 1) == 0 && stats[25] == 1 && stats[29] == 1);
        CHECK(stats[0] == 0xbe && stats[801] == 0xbe && stats[809] == 0xbe);
        UINT state[3] = {desc.device, 1, 0};
        CHECK(GetDeviceState(state) == 0 && state[2] == 1);
        UINT reason[2] = {desc.device, 0x80000006};
        CHECK(MarkDeviceAsError(reason) == 0);
        CHECK(GetDeviceState(state) == 0 && state[2] == 4);
        CHECK(DestroyDevice(&desc.device) == 0);
        CHECK(CloseAdapter(&info.handle) == 0);
        CHECK(QueryVideoMemoryInfo(&mem) == INVALID);
    }
    puts("PASS win32u_device");
    return 0;
}
