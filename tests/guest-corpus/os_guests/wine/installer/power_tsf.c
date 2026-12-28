// Isolated Win64 checks for policy reads and guest TSF callbacks. No hardware I/O.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)

static int power_queries(void) {
    HMODULE p = LoadLibraryW(L"powrprof.dll");
    CHECK(p);
    BIND(p, BOOLEAN, GetPwrDiskSpindownRange, ULONG *, ULONG *);
    BIND(p, BOOLEAN, GetActivePwrScheme, UINT *);
    BIND(p, BOOLEAN, GetCurrentPowerPolicies, void *, void *);
    BIND(p, DWORD, PowerEnumerate, HKEY, const GUID *, const GUID *, DWORD, ULONG, BYTE *, DWORD *);
    BIND(p, DWORD, PowerReadFriendlyName, HKEY, const GUID *, const GUID *, const GUID *, BYTE *, DWORD *);
    BIND(p, DWORD, PowerReadDCValue, HKEY, const GUID *, const GUID *, const GUID *, DWORD *, BYTE *,
         DWORD *);
    BIND(p, DWORD, PowerReadACValue, HKEY, const GUID *, const GUID *, const GUID *, DWORD *, BYTE *,
         DWORD *);
    BIND(p, BOOLEAN, ReadGlobalPwrPolicy, void *);
    BIND(p, BOOLEAN, ReadPwrScheme, UINT, void *);
    BIND(p, BOOLEAN, ReadProcessorPwrScheme, UINT, void *);
    CHECK(!ReadGlobalPwrPolicy(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!ReadPwrScheme(0, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!ReadProcessorPwrScheme(0, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    unsigned char bounds[12];
    memset(bounds, 0xde, sizeof(bounds));
    CHECK(!GetPwrDiskSpindownRange(NULL, (ULONG *)(bounds + 7)));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && bounds[7] == 0xde);
    CHECK(GetPwrDiskSpindownRange((ULONG *)(bounds + 1), (ULONG *)(bounds + 7)));
    ULONG high, low;
    memcpy(&high, bounds + 1, 4);
    memcpy(&low, bounds + 7, 4);
    CHECK(high == 3600 && low == 3);
    CHECK(bounds[0] == 0xde && bounds[5] == 0xde && bounds[6] == 0xde && bounds[11] == 0xde);
    CHECK(!GetActivePwrScheme(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!GetCurrentPowerPolicies(NULL, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    const GUID balanced = {0x381b4222, 0xf694, 0x41f0, {0x96, 0x85, 0xff, 0x5b, 0xb2, 0x60, 0xdf, 0x2e}};
    BYTE bytes[32];
    memset(bytes, 0x7b, sizeof(bytes));
    DWORD size = 0, type = 0x76543210;
    CHECK(PowerEnumerate(NULL, NULL, NULL, 16, 0, NULL, &size) == ERROR_MORE_DATA && size == 16);
    --size;
    CHECK(PowerEnumerate(NULL, NULL, NULL, 16, 0, bytes + 1, &size) == ERROR_MORE_DATA);
    CHECK(size == 16 && bytes[1] == 0x7b);
    CHECK(!PowerEnumerate(NULL, NULL, NULL, 16, 0, bytes + 1, &size));
    CHECK(!memcmp(bytes + 1, &balanced, 16) && bytes[0] == 0x7b && bytes[17] == 0x7b);
    CHECK(PowerEnumerate(NULL, NULL, NULL, 16, 1, bytes + 1, &size) == ERROR_NO_MORE_ITEMS);
    CHECK(!PowerReadFriendlyName(NULL, &balanced, NULL, NULL, NULL, &size));
    CHECK(size == sizeof(L"Balanced"));
    CHECK(!PowerReadFriendlyName(NULL, &balanced, NULL, NULL, bytes + 1, &size));
    CHECK(!memcmp(bytes + 1, L"Balanced", sizeof(L"Balanced")) && bytes[19] == 0x7b);
    CHECK(PowerReadDCValue(NULL, &balanced, NULL, NULL, &type, bytes + 1, &size) == ERROR_INVALID_PARAMETER);
    CHECK(PowerReadACValue(NULL, &balanced, NULL, NULL, &type, bytes + 1, &size) == ERROR_INVALID_PARAMETER);
    CHECK(type == 0x76543210 && size == sizeof(L"Balanced"));
    CHECK(FreeLibrary(p));
    return 0;
}

struct item_info {
    GUID service, id;
    DWORD style;
    ULONG sort;
    WCHAR description[32];
};
_Static_assert(sizeof(struct item_info) == 104, "TF_LANGBARITEMINFO");
struct item;
struct item_vtbl {
    HRESULT(WINAPI *query)(struct item *, const GUID *, void **);
    ULONG(WINAPI *addref)(struct item *);
    ULONG(WINAPI *release)(struct item *);
    HRESULT(WINAPI *info)(struct item *, struct item_info *);
    HRESULT(WINAPI *status)(struct item *, DWORD *);
};
struct item {
    const struct item_vtbl *v;
    ULONG refs;
    DWORD status;
};
static HRESULT WINAPI no_iface(struct item *self, const GUID *iid, void **out) {
    (void)self;
    (void)iid;
    *out = NULL;
    return E_NOINTERFACE;
}
static ULONG WINAPI retain(struct item *self) {
    return ++self->refs;
}
static ULONG WINAPI drop_ref(struct item *self) {
    return --self->refs;
}
static HRESULT WINAPI info(struct item *self, struct item_info *out) {
    (void)self;
    memset(out, 0, sizeof(*out));
    out->id.Data1 = 0x7135aa01;
    out->description[0] = 'X';
    out->sort = 901;
    return S_OK;
}
static HRESULT WINAPI status(struct item *self, DWORD *out) {
    *out = self->status;
    return S_OK;
}
static const struct item_vtbl callbacks = {no_iface, retain, drop_ref, info, status};

struct items_enum;
struct items_enum_vtbl {
    void *query, *addref;
    ULONG(WINAPI *release)(struct items_enum *);
    void *clone;
    HRESULT(WINAPI *next)(struct items_enum *, ULONG, struct item **, ULONG *);
};
struct items_enum {
    const struct items_enum_vtbl *v;
};
struct manager;
struct manager_vtbl {
    void *query, *addref;
    ULONG(WINAPI *release)(struct manager *);
    HRESULT(WINAPI *enumerate)(struct manager *, struct items_enum **);
    HRESULT(WINAPI *get)(struct manager *, const GUID *, struct item **);
    HRESULT(WINAPI *add)(struct manager *, struct item *);
    HRESULT(WINAPI *remove)(struct manager *, struct item *);
    void *advise, *unadvise;
    HRESULT(WINAPI *rect)(struct manager *, DWORD, const GUID *, RECT *);
    HRESULT(WINAPI *statuses)(struct manager *, ULONG, const GUID *, DWORD *);
    HRESULT(WINAPI *count)(struct manager *, ULONG *);
    HRESULT(WINAPI *items)(struct manager *, ULONG, struct item **, struct item_info *, DWORD *, ULONG *);
};
struct manager {
    const struct manager_vtbl *v;
};

static int tsf_callbacks(void) {
    HMODULE m = LoadLibraryW(L"msctf.dll");
    CHECK(m);
    BIND(m, HRESULT, TF_CreateLangBarItemMgr, struct manager **);
    struct manager *mgr = NULL, *same = NULL;
    CHECK(TF_CreateLangBarItemMgr(NULL) == E_INVALIDARG);
    CHECK(TF_CreateLangBarItemMgr(&mgr) == S_OK && mgr);
    CHECK(TF_CreateLangBarItemMgr(&same) == S_OK && mgr == same);
    struct item item = {&callbacks, 1, 0x1421}, *copy = NULL;
    struct item_info row;
    ULONG n = 0;
    DWORD flags = 0;
    CHECK(mgr->v->add(mgr, &item) == S_OK && item.refs == 2);
    CHECK(same->v->count(same, &n) == S_OK && n == 1);
    CHECK(FAILED(mgr->v->add(mgr, &item)) && item.refs == 2);
    n = 0;
    CHECK(mgr->v->items(mgr, 1, &copy, &row, &flags, &n) == S_OK);
    CHECK(n == 1 && flags == 0x1421 && row.sort == 901 && row.description[0] == 'X');
    CHECK(row.id.Data1 == 0x7135aa01 && copy == &item && item.refs == 3);
    CHECK(copy->v->release(copy) == 2);
    copy = NULL;
    CHECK(mgr->v->get(mgr, &row.id, &copy) == S_OK && copy == &item);
    CHECK(copy->v->release(copy) == 2);
    item.status = 0x22;
    CHECK(mgr->v->statuses(mgr, 1, &row.id, &flags) == S_OK && flags == 0x22);
    RECT rect = {7, 8, 9, 10};
    CHECK(mgr->v->rect(mgr, 1, &row.id, &rect) == E_INVALIDARG);
    CHECK(mgr->v->rect(mgr, 0, &row.id, &rect) == E_FAIL);
    CHECK(rect.left == 7 && rect.top == 8 && rect.right == 9 && rect.bottom == 10);
    struct items_enum *enumerator = NULL;
    CHECK(mgr->v->enumerate(mgr, &enumerator) == S_OK && enumerator);
    CHECK(mgr->v->remove(mgr, &item) == S_OK && item.refs == 2);
    struct item *batch[2] = {NULL, NULL};
    CHECK(enumerator->v->next(enumerator, 2, batch, NULL) == S_FALSE);
    CHECK(batch[0] == &item && !batch[1]);
    CHECK(batch[0]->v->release(batch[0]) == 2);
    CHECK(enumerator->v->release(enumerator) == 0 && item.refs == 1);
    CHECK(same->v->count(same, &n) == S_OK && n == 0);
    CHECK(mgr->v->get(mgr, &row.id, &copy) == S_FALSE && !copy);
    same->v->release(same);
    mgr->v->release(mgr);
    CHECK(FreeLibrary(m));
    return 0;
}

static int hid_invalid_handle(void) {
    HMODULE h = LoadLibraryW(L"hid.dll");
    CHECK(h);
    BIND(h, BOOLEAN, HidD_GetPhysicalDescriptor, HANDLE, void *, ULONG);
    BYTE bytes[5] = {1, 2, 3, 4, 5};
    CHECK(!HidD_GetPhysicalDescriptor(INVALID_HANDLE_VALUE, bytes + 1, 3));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE && bytes[1] == 2 && bytes[3] == 4);
    CHECK(FreeLibrary(h));
    return 0;
}

int main(void) {
    CHECK(!hid_invalid_handle());
    CHECK(!power_queries());
    CHECK(!tsf_callbacks());
    puts("PASS power_tsf");
    return 0;
}
