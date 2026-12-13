// Exercise Win64 Perflib V2 via dynamic lookup, including a guest control
// callback that refreshes a live counter while a collection is in progress.
#undef _WIN32_WINNT
#include "check.h"
#include <perflib.h>

#define BIND(module, type, symbol, ...)                                          \
    type(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)

static HANDLE source;
static PERF_COUNTERSET_INSTANCE *instance;
static ULONG(WINAPI *set_dword)(HANDLE, PERF_COUNTERSET_INSTANCE *, ULONG, ULONG);
static unsigned adds, removes, starts, ends;

static ULONG WINAPI control(ULONG code, void *buffer, ULONG bytes) {
    if (code == 1 || code == 2) {
        PERF_COUNTER_IDENTITY *id = buffer;
        if (bytes < sizeof(*id) || id->BufferSize != bytes || id->CounterId < 101 || id->CounterId > 103)
            return ERROR_INVALID_DATA;
        if (code == 1)
            ++adds;
        else
            ++removes;
    } else if (code == 5) {
        ++starts;
        return set_dword(source, instance, 101, 0xabcdef01);
    } else if (code == 6)
        ++ends;
    return ERROR_SUCCESS;
}

static DWORD read32(const void *base, size_t offset) {
    DWORD v;
    memcpy(&v, (const BYTE *)base + offset, sizeof(v));
    return v;
}

static ULONGLONG read64(const void *base, size_t offset) {
    ULONGLONG v;
    memcpy(&v, (const BYTE *)base + offset, sizeof(v));
    return v;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"advapi32.dll");
    CHECK(dll);
    BIND(dll, ULONG, PerfStartProvider, GUID *, PERFLIBREQUEST, HANDLE *);
    BIND(dll, ULONG, PerfStartProviderEx, GUID *, PERF_PROVIDER_CONTEXT *, HANDLE *);
    BIND(dll, ULONG, PerfStopProvider, HANDLE);
    BIND(dll, ULONG, PerfSetCounterSetInfo, HANDLE, void *, ULONG);
    BIND(dll, PERF_COUNTERSET_INSTANCE *, PerfCreateInstance, HANDLE, const GUID *, LPCWSTR, ULONG);
    BIND(dll, ULONG, PerfDeleteInstance, HANDLE, PERF_COUNTERSET_INSTANCE *);
    BIND(dll, ULONG, PerfSetULongCounterValue, HANDLE, PERF_COUNTERSET_INSTANCE *, ULONG, ULONG);
    BIND(dll, ULONG, PerfSetULongLongCounterValue, HANDLE, PERF_COUNTERSET_INSTANCE *, ULONG, ULONGLONG);
    BIND(dll, ULONG, PerfSetCounterRefValue, HANDLE, PERF_COUNTERSET_INSTANCE *, ULONG, void *);
    BIND(dll, ULONG, PerfOpenQueryHandle, LPCWSTR, HANDLE *);
    BIND(dll, ULONG, PerfAddCounters, HANDLE, void *, ULONG);
    BIND(dll, ULONG, PerfQueryCounterData, HANDLE, void *, DWORD, DWORD *);
    BIND(dll, ULONG, PerfCloseQueryHandle, HANDLE);
    set_dword = PerfSetULongCounterValue;
    GUID provider = {0x980eca11, 2, 3, {4, 5, 6, 7, 8, 9, 10, 11}};
    GUID set = {0x980eca12, 2, 3, {4, 5, 6, 7, 8, 9, 10, 11}};
    PERF_PROVIDER_CONTEXT ctx = {0};
    CHECK(PerfStartProviderEx(&provider, &ctx, &source) == ERROR_INVALID_PARAMETER && !source);
    ctx.ContextSize = sizeof(ctx);
    ctx.ControlCallback = control;
    CHECK(!PerfStartProviderEx(&provider, &ctx, &source) && source);
    HANDLE other = NULL;
    CHECK(!PerfStartProvider(&provider, NULL, &other) && other && other != source);
    struct {
        PERF_COUNTERSET_INFO set;
        PERF_COUNTER_INFO values[3];
    } t = {0};
    t.set.CounterSetGuid = set;
    t.set.ProviderGuid = provider;
    t.set.NumCounters = 3;
    for (int i = 0; i < 3; i++) {
        t.values[i].CounterId = 101 + i;
        t.values[i].Type = i ? 0x10100 : 0x10000; // Raw 64-bit or 32-bit integer
        t.values[i].Attrib = i == 2;
        t.values[i].Size = sizeof(t.values[i]);
        t.values[i].Offset = 0xdeadbeef;
    }
    BYTE template_bytes[sizeof(t) + 1];
    memcpy(template_bytes + 1, &t, sizeof(t));
    CHECK(PerfSetCounterSetInfo(source, template_bytes + 1, sizeof(t) - 1) == ERROR_INVALID_PARAMETER);
    CHECK(!PerfSetCounterSetInfo(source, template_bytes + 1, sizeof(t)));
    CHECK(PerfSetCounterSetInfo(source, template_bytes + 1, sizeof(t)) == ERROR_ALREADY_EXISTS);
    CHECK(!PerfCreateInstance(other, &set, L"abc", 9) && GetLastError() == ERROR_NOT_FOUND);
    CHECK(!PerfStopProvider(other));
    instance = PerfCreateInstance(source, &set, L"abc", 9);
    CHECK(instance && instance->InstanceId == 9 && instance->InstanceNameOffset == 56);
    CHECK(instance->dwSize == 64 && !memcmp((BYTE *)instance + 56, L"abc", 8));
    CHECK(!PerfSetULongCounterValue(source, instance, 101, 7) && read32(instance, 32) == 7);
    CHECK(PerfSetULongCounterValue(source, instance, 102, 7) == ERROR_INVALID_PARAMETER);
    CHECK(!PerfSetULongLongCounterValue(source, instance, 102, 0x1122334455667788ULL));
    ULONGLONG v = 0x123456789abcdef0ULL;
    BYTE ref[9];
    memcpy(ref + 1, &v, 8);
    CHECK(!PerfSetCounterRefValue(source, instance, 103, ref + 1));
    CHECK(read64(instance, 48) == (uintptr_t)(ref + 1));
    HANDLE q;
    CHECK(!PerfOpenQueryHandle(NULL, &q));
    struct {
        GUID guid;
        DWORD status, size, counter, instance, index, reserved;
    } ids[3] = {0};
    CHECK(sizeof(ids) == 120);
    for (int i = 0; i < 3; i++) {
        ids[i].guid = set;
        ids[i].size = sizeof(ids[i]);
        ids[i].counter = 101 + i;
        ids[i].instance = 0xffffffff;
    }
    CHECK(!PerfAddCounters(q, ids, sizeof(ids)) && adds == 3);
    CHECK(!ids[0].status && !ids[1].status && !ids[2].status);
    DWORD n;
    CHECK(PerfQueryCounterData(q, NULL, 0, &n) == ERROR_NOT_ENOUGH_MEMORY && n == 144);
    BYTE bytes[146], *data = bytes + 1;
    memset(bytes, 0xee, sizeof(bytes));
    CHECK(!PerfQueryCounterData(q, data, 144, &n) && n == 144);
    CHECK(bytes[0] == 0xee && bytes[145] == 0xee);
    CHECK(read32(data, 0) == n && read32(data, 4) == 3 && read64(data, 24) != 0);
    CHECK(read32(data, 48) == 0 && read32(data, 52) == 1 && read32(data, 56) == 32);
    CHECK(read32(data, 64) == 4 && read32(data, 72) == 0xabcdef01);
    CHECK(read64(data, 104) == 0x1122334455667788ULL && read64(data, 136) == v);
    v = 0x9000000000000001ULL;
    memcpy(ref + 1, &v, 8);
    CHECK(!PerfQueryCounterData(q, data, 144, &n) && read64(data, 136) == v);
    CHECK(starts >= 2 && starts == ends);
    CHECK(!PerfCloseQueryHandle(q) && removes == 3);
    CHECK(!PerfDeleteInstance(source, instance));
    CHECK(!PerfStopProvider(source));
    CHECK(FreeLibrary(dll));
    puts("PASS win32_perflib");
    return 0;
}
