// Propsys ordinal-only slots #409/#410 decode serialized SPS1 property storage.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef struct object {
    void **vt;
} object;
typedef struct pkey {
    GUID fmtid;
    DWORD pid;
} pkey;
typedef struct pvar {
    WORD vt;
    WORD reserved[3];
    UINT64 value;
    UINT64 extra;
} pvar;
_Static_assert(sizeof(pkey) == 20 && offsetof(pkey, pid) == 16, "Win64 PROPERTYKEY");
_Static_assert(sizeof(pvar) == 24 && offsetof(pvar, value) == 8, "Win64 PROPVARIANT");

typedef HRESULT (WINAPI *qi_fn)(object *, const GUID *, object **);
typedef ULONG (WINAPI *release_fn)(object *);
typedef HRESULT (WINAPI *set_val_fn)(object *, const pkey *, const pvar *);
typedef HRESULT (WINAPI *set_named_fn)(object *, LPCWSTR, const pvar *);
typedef HRESULT (WINAPI *get_storage_fn)(object *, BYTE **, DWORD *);
typedef HRESULT (WINAPI *create_store_fn)(const GUID *, object **);
typedef HRESULT (WINAPI *get_named_storage_fn)(const BYTE *, DWORD, LPCWSTR, pvar *);
typedef HRESULT (WINAPI *get_prop_storage_fn)(const BYTE *, DWORD, const pkey *, pvar *);
typedef HRESULT (WINAPI *clear_pv_fn)(pvar *);
typedef void (WINAPI *free_fn)(void *);

static const GUID iid_store = {0x886d8eeb, 0x8cf2, 0x4446, {0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99}};
static const GUID iid_named = {0x71604b0f, 0x97b0, 0x4764, {0x85, 0x77, 0x2f, 0x13, 0xe9, 0x8a, 0x14, 0x22}};
static const GUID iid_persist = {0xe318ad57, 0x0aa0, 0x450f, {0xac, 0xa5, 0x6f, 0xab, 0x71, 0x03, 0xd9, 0x17}};
static const GUID fmtid_storage = {0xb725f130, 0x47ef, 0x101a, {0xa5, 0xf1, 0x02, 0x60, 0x8c, 0x9e, 0xeb, 0xac}};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE ps = LoadLibraryW(L"propsys.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(ps && ole && is_port_builtin(ps));

    create_store_fn create_store = (create_store_fn)GetProcAddress(ps, "PSCreateMemoryPropertyStore");
    get_named_storage_fn named_by_name = (get_named_storage_fn)GetProcAddress(ps, "PSGetNamedPropertyFromPropertyStorage");
    get_prop_storage_fn prop_by_name = (get_prop_storage_fn)GetProcAddress(ps, "PSGetPropertyFromPropertyStorage");
    get_named_storage_fn named_ord = (get_named_storage_fn)GetProcAddress(ps, MAKEINTRESOURCEA(409));
    get_prop_storage_fn prop_ord = (get_prop_storage_fn)GetProcAddress(ps, MAKEINTRESOURCEA(410));
    clear_pv_fn pv_clear = (clear_pv_fn)GetProcAddress(ole, "PropVariantClear");
    free_fn task_free = (free_fn)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(create_store && named_by_name && prop_by_name && named_ord && prop_ord && pv_clear && task_free);
    CHECK((void *)named_ord != (void *)prop_ord);
    CHECK(!GetProcAddress(ps, "#409") && !GetProcAddress(ps, "#410"));

    object *persist = NULL, *store = NULL, *named = NULL;
    CHECK(create_store(&iid_persist, &persist) == S_OK && persist);
    CHECK(((qi_fn)persist->vt[0])(persist, &iid_store, &store) == S_OK && store);
    CHECK(((qi_fn)persist->vt[0])(persist, &iid_named, &named) == S_OK && named);

    pkey key = {fmtid_storage, 5}, missing_key = {fmtid_storage, 6};
    pvar in_num = {19, {0}, 0x12345678u, 0};
    pvar in_str = {31, {0}, (UINT64)(uintptr_t)L"Keeper", 0};
    CHECK(((set_val_fn)store->vt[6])(store, &key, &in_num) == S_OK);
    CHECK(((set_named_fn)named->vt[4])(named, L"SampleName", &in_str) == S_OK);

    BYTE *packet = NULL;
    DWORD len = 0;
    CHECK(((get_storage_fn)persist->vt[5])(persist, &packet, &len) == S_OK && packet && len > 40 && len < 1024);

    BYTE unaligned_pkt[1025];
    unaligned_pkt[0] = 0xa5;
    memcpy(unaligned_pkt + 1, packet, len);
    BYTE unaligned_key[sizeof(pkey) + 1];
    unaligned_key[0] = 0x5a;
    memcpy(unaligned_key + 1, &key, sizeof(key));
    BYTE unaligned_out[sizeof(pvar) + 2];
    memset(unaligned_out, 0xcc, sizeof(unaligned_out));
    pvar *out = (pvar *)(unaligned_out + 1);

    CHECK(named_ord(unaligned_pkt + 1, len, L"SAMPLENAME", out) == S_OK);
    pvar snap;
    memcpy(&snap, out, sizeof(snap));
    CHECK(snap.vt == 31 && snap.value && !wcscmp((const WCHAR *)(uintptr_t)snap.value, L"Keeper"));
    CHECK(unaligned_out[0] == 0xcc && unaligned_out[sizeof(pvar) + 1] == 0xcc);
    CHECK(pv_clear(out) == S_OK);
    CHECK(named_ord(unaligned_pkt + 1, len, L"Absent", out) == (HRESULT)0x8002802B);
    memcpy(&snap, out, sizeof(snap));
    CHECK(snap.vt == 0);
    CHECK(named_ord(NULL, len, L"SampleName", out) == E_POINTER);
    CHECK(named_ord(unaligned_pkt + 1, len, NULL, out) == E_POINTER);
    CHECK(named_ord(unaligned_pkt + 1, len, L"SampleName", NULL) == E_POINTER);
    CHECK(FAILED(named_ord(unaligned_pkt + 1, len - 1, L"SampleName", out)));

    CHECK(prop_ord(unaligned_pkt + 1, len, (const pkey *)(unaligned_key + 1), out) == S_OK);
    memcpy(&snap, out, sizeof(snap));
    CHECK(snap.vt == 19 && (DWORD)snap.value == 0x12345678u);
    CHECK(pv_clear(out) == S_OK);
    memcpy(unaligned_key + 1, &missing_key, sizeof(missing_key));
    CHECK(prop_ord(unaligned_pkt + 1, len, (const pkey *)(unaligned_key + 1), out) == (HRESULT)0x8002802B);
    memcpy(&snap, out, sizeof(snap));
    CHECK(snap.vt == 0);
    CHECK(prop_ord(NULL, len, &key, out) == E_POINTER);
    CHECK(prop_ord(unaligned_pkt + 1, len, NULL, out) == E_POINTER);
    CHECK(prop_ord(unaligned_pkt + 1, len, &key, NULL) == E_POINTER);
    CHECK(FAILED(prop_ord(unaligned_pkt + 1, len - 1, &key, out)));

    // Named exports decode the same packet identically.
    pvar check = {0};
    CHECK(named_by_name(packet, len, L"samplename", &check) == S_OK && check.vt == 31);
    CHECK(!wcscmp((const WCHAR *)(uintptr_t)check.value, L"Keeper") && pv_clear(&check) == S_OK);
    CHECK(prop_by_name(packet, len, &key, &check) == S_OK && check.vt == 19 && (DWORD)check.value == 0x12345678u);
    CHECK(pv_clear(&check) == S_OK);

    task_free(packet);
    CHECK(((release_fn)named->vt[2])(named) == 2);
    CHECK(((release_fn)store->vt[2])(store) == 1);
    CHECK(((release_fn)persist->vt[2])(persist) == 0);
    CHECK(FreeLibrary(ole) && FreeLibrary(ps));
    puts("PASS shell_propsys_more");
    return 0;
}
