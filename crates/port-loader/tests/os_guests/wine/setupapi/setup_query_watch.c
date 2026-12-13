// Offline Win64 query callback and lifetime probe. No guest or host writes.
// ABI declarations adapted from Wine 12.0-rc2 include/devquery*.h,
// Copyright (C) 2023 Mohamad Al-Jaf and 2025 Vibhav Pant. LGPL-2.1-or-later.
#undef _WIN32_WINNT
#include "check.h"
#include <setupapi.h>
#include <devpropdef.h>
#include <stddef.h>

typedef struct {
    DEVPROPKEY key;
    ULONG store;
    PCWSTR locale;
} Comp;
typedef struct {
    Comp key;
    ULONG type, size;
    const void *data;
} Property;
typedef struct {
    ULONG type;
    PCWSTR id;
    ULONG n;
    const Property *props;
} Object;
typedef struct {
    ULONG action;
    union {
        ULONG state;
        Object object;
    } data;
} Action;
typedef void(WINAPI *Callback)(HANDLE, void *, const Action *);
typedef HRESULT(WINAPI *Create)(ULONG, PCWSTR, ULONG, ULONG, const Comp *, ULONG, const void *, ULONG,
                                const void *, Callback, void *, HANDLE *);
typedef void(WINAPI *Close)(HANDLE);
typedef const Property *(WINAPI *Find)(const DEVPROPKEY *, ULONG, PCWSTR, ULONG, const Property *);
_Static_assert(sizeof(Action) == 40 && offsetof(Action, data) == 8, "DEV_QUERY_RESULT_ACTION_DATA");

static const GUID display = {0x4d36e968, 0xe325, 0x11ce, {0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18}};
static const DEVPROPKEY instance = {
    {0x78c34fc8, 0x104a, 0x4aca, {0x9e, 0xa4, 0x52, 0x4d, 0x52, 0x99, 0x6e, 0x57}}, 256};
static struct {
    HANDLE done, query;
    WCHAR id[201];
    DWORD caller;
    volatile LONG failed, added, closed;
    Close close;
    Find find;
} state;

static void WINAPI receive(HANDLE h, void *ctx, const Action *message) {
    if (ctx != &state || !h || h != state.query || GetCurrentThreadId() == state.caller || !message) {
        state.failed = 1;
        SetEvent(state.done);
        return;
    }
    if (message->action == 1) {
        const Object *obj = &message->data.object;
        const Property *prop = state.find(&instance, 0, NULL, obj->n, obj->props);
        if (obj->type != 3 || !obj->id || wcscmp(obj->id, state.id) || obj->n != 1 || !prop ||
            prop->type != DEVPROP_TYPE_STRING || !prop->data || wcscmp(prop->data, state.id))
            state.failed = 2;
        ++state.added;
        state.close(h); // DevQueryFlagAsyncClose permits self-close.
        return;
    }
    if (message->action == 0 && message->data.state == 3) {
        ++state.closed;
        SetEvent(state.done);
        return;
    }
    state.failed = 3;
    SetEvent(state.done);
}

#define LOAD(fn)                                                \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(setup, #fn); \
    CHECK(p##fn)

int main(void) {
    HMODULE cm = LoadLibraryA("cfgmgr32.dll");
    HMODULE setup = LoadLibraryA("setupapi.dll");
    CHECK(cm && setup);
    LOAD(SetupDiGetClassDevsW);
    LOAD(SetupDiEnumDeviceInfo);
    LOAD(SetupDiGetDeviceInstanceIdW);
    LOAD(SetupDiDestroyDeviceInfoList);
    Create create = (void *)GetProcAddress(cm, "DevCreateObjectQueryFromIdsEx");
    state.close = (void *)GetProcAddress(cm, "DevCloseObjectQuery");
    state.find = (void *)GetProcAddress(cm, "DevFindProperty");
    CHECK(create && state.close && state.find);
    HDEVINFO set = pSetupDiGetClassDevsW(&display, NULL, NULL, DIGCF_PRESENT);
    CHECK(set != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA device = {0};
    device.cbSize = sizeof device;
    CHECK(pSetupDiEnumDeviceInfo(set, 0, &device));
    CHECK(pSetupDiGetDeviceInstanceIdW(set, &device, state.id, 200, NULL));
    CHECK(pSetupDiDestroyDeviceInfoList(set));
    state.caller = GetCurrentThreadId();
    state.done = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(state.done);
    const Comp keys[] = {{instance, 0, NULL}};
    // Static zero-fill supplies the second MULTI_SZ terminator.
    CHECK(create(3, state.id, 8, 1, keys, 0, NULL, 0, NULL, receive, &state, &state.query) == S_OK);
    CHECK(state.query);
    CHECK(WaitForSingleObject(state.done, 10000) == WAIT_OBJECT_0);
    CHECK(!state.failed && state.added == 1 && state.closed == 1);
    CHECK(CloseHandle(state.done));
    puts("setup query watch ok");
    puts("PASS setup_query_watch");
    return 0;
}
