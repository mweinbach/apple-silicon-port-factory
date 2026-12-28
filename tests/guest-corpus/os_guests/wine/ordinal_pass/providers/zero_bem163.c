// Dynamic Win64 guest test for retail-verified kernelbase.dll BEM contract exports:
//   - BemCreateContractFrom (Win7 SP1 ord #38 RVA 0x40630; Win8.1 ord #83 RVA 0x8b1c8)
//   - BemFreeContract       (Win7 SP1 ord #40 RVA 0x3da00; Win8.1 ord #85 RVA 0xcbb80)
//
// This executable exports DllGetContractDescription directly so BemCreateContractFrom
// retains the already loaded guest image,
// resolves DllGetContractDescription, executes guest contract create/free callbacks,
// and tears down the contract wrapper.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define HR_OK                  ((HRESULT)0x00000000L)
#define HR_FALSE               ((HRESULT)0x00000001L)
#define HR_POINTER             ((HRESULT)0x80004003L)
#define HR_FAIL                ((HRESULT)0x80004005L)
#define HR_CLASS_NOTAVAIL      ((HRESULT)0x80040111L)
#define HR_OUTOFMEMORY         ((HRESULT)0x8007000EL)
#define HR_INVALIDARG          ((HRESULT)0x80070057L)
#define HR_MOD_NOT_FOUND       ((HRESULT)0x8007007EL)
#define HR_PROC_NOT_FOUND      ((HRESULT)0x8007007FL)

typedef struct _TEST_CONTRACT_DESCRIPTION TEST_CONTRACT_DESCRIPTION;
typedef HRESULT (WINAPI *BemCreateWithHostFn)(const GUID *extension_id, void *host_contract, void *contract);
typedef HRESULT (WINAPI *BemCreateWithoutHostFn)(const GUID *extension_id, void *contract);
typedef void    (WINAPI *BemFreeContractCb)(void *contract);

struct _TEST_CONTRACT_DESCRIPTION {
    const GUID *contract_id;
    const TEST_CONTRACT_DESCRIPTION *host_contract_description;
    BemCreateWithHostFn create_with_host;
    BemCreateWithoutHostFn create_without_host;
    BemFreeContractCb free_contract;
    uint32_t interface_count;
    uint32_t reserved_pad;
};

_Static_assert(sizeof(TEST_CONTRACT_DESCRIPTION) == 48, "CONTRACT_DESCRIPTION size");
_Static_assert(offsetof(TEST_CONTRACT_DESCRIPTION, contract_id) == 0x00, "offset 0x00");
_Static_assert(offsetof(TEST_CONTRACT_DESCRIPTION, host_contract_description) == 0x08, "offset 0x08");
_Static_assert(offsetof(TEST_CONTRACT_DESCRIPTION, create_with_host) == 0x10, "offset 0x10");
_Static_assert(offsetof(TEST_CONTRACT_DESCRIPTION, create_without_host) == 0x18, "offset 0x18");
_Static_assert(offsetof(TEST_CONTRACT_DESCRIPTION, free_contract) == 0x20, "offset 0x20");
_Static_assert(offsetof(TEST_CONTRACT_DESCRIPTION, interface_count) == 0x28, "offset 0x28");

typedef HRESULT (WINAPI *BemCreateContractFromFn)(
    LPCWSTR dll_path,
    const GUID *extension_id,
    const TEST_CONTRACT_DESCRIPTION *contract_description,
    void *host_contract,
    void **contract
);
typedef void (WINAPI *BemFreeContractFn)(void *contract);

static const GUID kCidNoHost        = { 0x10010001u, 0x0001u, 0x4000u, { 0x80, 0x01, 0, 0, 0, 0, 0, 1 } };
static const GUID kCidWithHost      = { 0x10010002u, 0x0002u, 0x4000u, { 0x80, 0x02, 0, 0, 0, 0, 0, 2 } };
static const GUID kCidZeroSlots     = { 0x10010003u, 0x0003u, 0x4000u, { 0x80, 0x03, 0, 0, 0, 0, 0, 3 } };
static const GUID kCidUnalignedDesc = { 0x10010004u, 0x0004u, 0x4000u, { 0x80, 0x04, 0, 0, 0, 0, 0, 4 } };
static const GUID kCidMissingCreate = { 0x10010005u, 0x0005u, 0x4000u, { 0x80, 0x05, 0, 0, 0, 0, 0, 5 } };
static const GUID kCidCreateFail    = { 0x10010006u, 0x0006u, 0x4000u, { 0x80, 0x06, 0, 0, 0, 0, 0, 6 } };
static const GUID kCidDescFail      = { 0x10010007u, 0x0007u, 0x4000u, { 0x80, 0x07, 0, 0, 0, 0, 0, 7 } };
static const GUID kCidNullDesc      = { 0x10010008u, 0x0008u, 0x4000u, { 0x80, 0x08, 0, 0, 0, 0, 0, 8 } };
static const GUID kCidBadCallback   = { 0x10010009u, 0x0009u, 0x4000u, { 0x80, 0x09, 0, 0, 0, 0, 0, 9 } };
static const GUID kCidHugeCount     = { 0x1001000Au, 0x000Au, 0x4000u, { 0x80, 0x0A, 0, 0, 0, 0, 0, 10 } };

static const GUID kExtA = { 0xA1B2C3D4u, 0x1234u, 0x5678u, { 0x9A, 0xBC, 0xDE, 0xF0, 1, 2, 3, 4 } };
static const GUID kExtB = { 0x55667788u, 0x4321u, 0x8765u, { 0x11, 0x22, 0x33, 0x44, 5, 6, 7, 8 } };

static volatile LONG g_no_host_calls = 0;
static volatile LONG g_with_host_calls = 0;
static volatile LONG g_zero_slot_calls = 0;
static volatile LONG g_free_calls = 0;
static volatile LONG g_trap_calls = 0;
static void *g_last_host_contract = NULL;
static void *g_last_freed_contract = NULL;
static uint32_t g_last_ext_data1 = 0;
static uint8_t g_non_exec_data[16] = { 0xC3, 0x90, 0x90, 0x90 };
static uint8_t g_unaligned_desc_storage[sizeof(TEST_CONTRACT_DESCRIPTION) + 8];

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT WINAPI cb_create_no_host(const GUID *extension_id, void *contract) {
    uintptr_t *slots = (uintptr_t *)contract;
    if (!extension_id || !slots) return HR_INVALIDARG;
    if (slots[0] != 0 || slots[1] != 0 || slots[2] != 0) return HR_FAIL;
    GUID g;
    memcpy(&g, extension_id, sizeof(g));
    g_last_ext_data1 = g.Data1;
    InterlockedIncrement(&g_no_host_calls);
    slots[0] = (uintptr_t)g.Data1;
    slots[1] = (uintptr_t)0xB3163001u;
    slots[2] = (uintptr_t)g_no_host_calls;
    return HR_OK;
}

static HRESULT WINAPI cb_create_with_host(
    const GUID *extension_id,
    void *host_contract,
    void *contract
) {
    uintptr_t *slots = (uintptr_t *)contract;
    if (!extension_id || !slots) return HR_INVALIDARG;
    if (slots[0] != 0 || slots[1] != 0) return HR_FAIL;
    GUID g;
    memcpy(&g, extension_id, sizeof(g));
    g_last_ext_data1 = g.Data1;
    g_last_host_contract = host_contract;
    InterlockedIncrement(&g_with_host_calls);
    slots[0] = (uintptr_t)host_contract;
    slots[1] = (uintptr_t)g.Data1;
    return HR_OK;
}

static HRESULT WINAPI cb_create_zero_slots(const GUID *extension_id, void *contract) {
    if (!extension_id || !contract) return HR_INVALIDARG;
    InterlockedIncrement(&g_zero_slot_calls);
    return HR_FALSE;
}

static HRESULT WINAPI cb_create_fail(const GUID *extension_id, void *contract) {
    uintptr_t *slots = (uintptr_t *)contract;
    if (!extension_id || !slots) return HR_INVALIDARG;
    slots[0] = (uintptr_t)0xDEADu;
    return HR_FAIL;
}

static void WINAPI cb_free_contract(void *contract) {
    g_last_freed_contract = contract;
    InterlockedIncrement(&g_free_calls);
}

static void WINAPI cb_trap_free(void *contract) {
    (void)contract;
    InterlockedIncrement(&g_trap_calls);
}

static const TEST_CONTRACT_DESCRIPTION g_desc_no_host = {
    &kCidNoHost, NULL, NULL, cb_create_no_host, cb_free_contract, 3u, 0u
};
static const TEST_CONTRACT_DESCRIPTION g_desc_with_host = {
    &kCidWithHost, &g_desc_no_host, cb_create_with_host, NULL, cb_free_contract, 2u, 0u
};
static const TEST_CONTRACT_DESCRIPTION g_desc_zero_slots = {
    &kCidZeroSlots, NULL, NULL, cb_create_zero_slots, cb_free_contract, 0u, 0u
};
static const TEST_CONTRACT_DESCRIPTION g_desc_missing_create = {
    &kCidMissingCreate, NULL, NULL, NULL, cb_free_contract, 1u, 0u
};
static const TEST_CONTRACT_DESCRIPTION g_desc_create_fail = {
    &kCidCreateFail, NULL, NULL, cb_create_fail, cb_free_contract, 1u, 0u
};
static const TEST_CONTRACT_DESCRIPTION g_desc_huge_count = {
    &kCidHugeCount, NULL, NULL, cb_create_no_host, cb_free_contract, 65536u, 0u
};
static TEST_CONTRACT_DESCRIPTION g_desc_bad_cb;

__declspec(dllexport) HRESULT WINAPI DllGetContractDescription(
    const GUID *contract_id,
    const TEST_CONTRACT_DESCRIPTION **desc_out
) {
    if (!desc_out) return HR_POINTER;
    *desc_out = NULL;
    if (!contract_id) return HR_INVALIDARG;
    if (guid_eq(contract_id, &kCidNoHost)) {
        *desc_out = &g_desc_no_host;
        return HR_OK;
    }
    if (guid_eq(contract_id, &kCidWithHost)) {
        *desc_out = &g_desc_with_host;
        return HR_OK;
    }
    if (guid_eq(contract_id, &kCidZeroSlots)) {
        *desc_out = &g_desc_zero_slots;
        return HR_OK;
    }
    if (guid_eq(contract_id, &kCidUnalignedDesc)) {
        memset(g_unaligned_desc_storage, 0xCC, sizeof(g_unaligned_desc_storage));
        memcpy(g_unaligned_desc_storage + 1, &g_desc_no_host, sizeof(g_desc_no_host));
        *desc_out = (const TEST_CONTRACT_DESCRIPTION *)(const void *)(g_unaligned_desc_storage + 1);
        return HR_OK;
    }
    if (guid_eq(contract_id, &kCidMissingCreate)) {
        *desc_out = &g_desc_missing_create;
        return HR_OK;
    }
    if (guid_eq(contract_id, &kCidCreateFail)) {
        *desc_out = &g_desc_create_fail;
        return HR_OK;
    }
    if (guid_eq(contract_id, &kCidDescFail)) {
        return HR_CLASS_NOTAVAIL;
    }
    if (guid_eq(contract_id, &kCidNullDesc)) {
        *desc_out = NULL;
        return HR_OK;
    }
    if (guid_eq(contract_id, &kCidBadCallback)) {
        g_desc_bad_cb.contract_id = &kCidBadCallback;
        g_desc_bad_cb.host_contract_description = NULL;
        g_desc_bad_cb.create_with_host = NULL;
        g_desc_bad_cb.create_without_host = (BemCreateWithoutHostFn)(void *)g_non_exec_data;
        g_desc_bad_cb.free_contract = cb_free_contract;
        g_desc_bad_cb.interface_count = 1u;
        g_desc_bad_cb.reserved_pad = 0u;
        *desc_out = &g_desc_bad_cb;
        return HR_OK;
    }
    if (guid_eq(contract_id, &kCidHugeCount)) {
        *desc_out = &g_desc_huge_count;
        return HR_OK;
    }
    return HR_CLASS_NOTAVAIL;
}

int main(void) {
    HMODULE kb = LoadLibraryW(L"kernelbase.dll");
    HMODULE self = GetModuleHandleW(NULL);
    CHECK(kb != NULL && self != NULL);
    CHECK(is_port_builtin(kb));

    BemCreateContractFromFn pCreate =
        (BemCreateContractFromFn)(void *)GetProcAddress(kb, "BemCreateContractFrom");
    BemFreeContractFn pFree =
        (BemFreeContractFn)(void *)GetProcAddress(kb, "BemFreeContract");
    CHECK(pCreate != NULL && pFree != NULL);

    /* Confirm our own PE exports DllGetContractDescription. */
    CHECK(GetProcAddress(self, "DllGetContractDescription") != NULL);

    wchar_t self_path[MAX_PATH];
    DWORD path_len = GetModuleFileNameW(NULL, self_path, MAX_PATH);
    CHECK(path_len > 0 && path_len < MAX_PATH);

    TEST_CONTRACT_DESCRIPTION caller_no_host;
    memset(&caller_no_host, 0, sizeof(caller_no_host));
    caller_no_host.contract_id = &kCidNoHost;
    caller_no_host.host_contract_description = NULL;

    /* 1. Positive without-host contract creation, wrapper verification, and free. */
    void *c1 = NULL;
    CHECK(pCreate(self_path, &kExtA, &caller_no_host, (void *)(uintptr_t)0xDEADu, &c1) == HR_OK);
    CHECK(c1 != NULL);
    CHECK(g_no_host_calls == 1);
    CHECK(g_last_ext_data1 == kExtA.Data1);

    const uintptr_t *slots1 = (const uintptr_t *)c1;
    CHECK(slots1[0] == (uintptr_t)kExtA.Data1);
    CHECK(slots1[1] == (uintptr_t)0xB3163001u);
    CHECK(slots1[2] == 1u);

    /* Verify retail CONTRACT_WRAPPER header immediately preceding contract. */
    const uintptr_t *hdr1 = slots1 - 2;
    CHECK(hdr1[0] == (uintptr_t)(void *)cb_free_contract);
    CHECK(hdr1[1] == (uintptr_t)self);
    CHECK(!HeapFree(GetProcessHeap(), 0, (void *)hdr1));
    CHECK(HeapReAlloc(GetProcessHeap(), 0, (void *)hdr1, 128) == NULL);
    memset((void *)hdr1, 0, 2 * sizeof(uintptr_t));

    pFree(c1);
    CHECK(g_free_calls == 1);
    CHECK(g_last_freed_contract == c1);

    /* Double-free must be a safe no-op. */
    pFree(c1);
    CHECK(g_free_calls == 1);

    /* 2. Positive with-host contract creation and free. */
    int host_cookie = 0x12345678;
    TEST_CONTRACT_DESCRIPTION caller_with_host;
    memset(&caller_with_host, 0, sizeof(caller_with_host));
    caller_with_host.contract_id = &kCidWithHost;
    caller_with_host.host_contract_description = &caller_no_host;

    void *c2 = NULL;
    CHECK(pCreate(self_path, &kExtB, &caller_with_host, &host_cookie, &c2) == HR_OK);
    CHECK(c2 != NULL);
    CHECK(g_with_host_calls == 1);
    CHECK(g_last_host_contract == &host_cookie);
    const uintptr_t *slots2 = (const uintptr_t *)c2;
    CHECK(slots2[0] == (uintptr_t)&host_cookie);
    CHECK(slots2[1] == (uintptr_t)kExtB.Data1);

    pFree(c2);
    CHECK(g_free_calls == 2);
    CHECK(g_last_freed_contract == c2);

    /* 3. Positive zero-slot contract propagating S_FALSE. */
    TEST_CONTRACT_DESCRIPTION caller_zero;
    memset(&caller_zero, 0, sizeof(caller_zero));
    caller_zero.contract_id = &kCidZeroSlots;
    void *c3 = NULL;
    CHECK(pCreate(self_path, &kExtA, &caller_zero, NULL, &c3) == HR_FALSE);
    CHECK(c3 != NULL);
    CHECK(g_zero_slot_calls == 1);
    pFree(c3);
    CHECK(g_free_calls == 3);

    /* 4. Positive unaligned inputs, unaligned dll_desc, and odd-aligned output with sentinels. */
    uint8_t raw_path[(MAX_PATH + 2) * sizeof(wchar_t)];
    memset(raw_path, 0xAA, sizeof(raw_path));
    memcpy(raw_path + 1, self_path, (path_len + 1) * sizeof(wchar_t));

    uint8_t raw_ext[sizeof(GUID) + 2];
    memset(raw_ext, 0xBB, sizeof(raw_ext));
    memcpy(raw_ext + 1, &kExtA, sizeof(kExtA));

    TEST_CONTRACT_DESCRIPTION caller_unaligned;
    memset(&caller_unaligned, 0, sizeof(caller_unaligned));
    caller_unaligned.contract_id = &kCidUnalignedDesc;
    uint8_t raw_caller[sizeof(TEST_CONTRACT_DESCRIPTION) + 2];
    memset(raw_caller, 0xCC, sizeof(raw_caller));
    memcpy(raw_caller + 1, &caller_unaligned, sizeof(caller_unaligned));

    uint8_t raw_out[sizeof(void *) + 2];
    memset(raw_out, 0xEE, sizeof(raw_out));
    void *c4 = NULL;
    CHECK(pCreate(
        (LPCWSTR)(const void *)(raw_path + 1),
        (const GUID *)(const void *)(raw_ext + 1),
        (const TEST_CONTRACT_DESCRIPTION *)(const void *)(raw_caller + 1),
        NULL,
        (void **)(void *)(raw_out + 1)
    ) == HR_OK);
    CHECK(raw_out[0] == 0xEEu && raw_out[sizeof(void *) + 1] == 0xEEu);
    memcpy(&c4, raw_out + 1, sizeof(c4));
    CHECK(c4 != NULL);
    CHECK(((const uintptr_t *)c4)[1] == (uintptr_t)0xB3163001u);
    pFree(c4);
    CHECK(g_free_calls == 4);

    /* 5. Negative pointer / argument / loader / provider checks. */
    void *out = (void *)(uintptr_t)0x1234u;
    CHECK(pCreate(self_path, &kExtA, &caller_no_host, NULL, NULL) == HR_POINTER);

    CHECK(pCreate(NULL, &kExtA, &caller_no_host, NULL, &out) == HR_INVALIDARG);
    CHECK(out == NULL);

    out = (void *)(uintptr_t)0x1234u;
    CHECK(pCreate(self_path, NULL, &caller_no_host, NULL, &out) == HR_INVALIDARG);
    CHECK(out == NULL);

    out = (void *)(uintptr_t)0x1234u;
    CHECK(pCreate(self_path, &kExtA, NULL, NULL, &out) == HR_INVALIDARG);
    CHECK(out == NULL);

    out = (void *)(uintptr_t)0x1234u;
    CHECK(pCreate(L"", &kExtA, &caller_no_host, NULL, &out) == HR_MOD_NOT_FOUND);
    CHECK(out == NULL);

    out = (void *)(uintptr_t)0x1234u;
    CHECK(pCreate(L"C:\\missing_bem163_provider.dll", &kExtA, &caller_no_host, NULL, &out) == HR_MOD_NOT_FOUND);
    CHECK(out == NULL);

    out = (void *)(uintptr_t)0x1234u;
    CHECK(pCreate(L"kernel32.dll", &kExtA, &caller_no_host, NULL, &out) == HR_PROC_NOT_FOUND);
    CHECK(out == NULL);

    /* Protected page boundary checks (NOACCESS & READONLY). */
    SIZE_T page = 0x4000u;
    uint8_t *pages = (uint8_t *)VirtualAlloc(NULL, page * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    uint8_t *second = pages + page;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(second, page, PAGE_NOACCESS, &old_prot));

    CHECK(pCreate(self_path, &kExtA, &caller_no_host, NULL, (void **)(void *)second) == HR_POINTER);
    CHECK(pCreate((LPCWSTR)(const void *)second, &kExtA, &caller_no_host, NULL, &out) == HR_POINTER);
    CHECK(pCreate(self_path, (const GUID *)(const void *)(second - 4), &caller_no_host, NULL, &out) == HR_POINTER);
    CHECK(pCreate(self_path, &kExtA, (const TEST_CONTRACT_DESCRIPTION *)(const void *)(second - 8), NULL, &out) == HR_POINTER);

    CHECK(VirtualProtect(second, page, PAGE_READONLY, &old_prot));
    CHECK(pCreate(self_path, &kExtA, &caller_no_host, NULL, (void **)(void *)second) == HR_POINTER);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    /* Provider error propagation and safety checks. */
    TEST_CONTRACT_DESCRIPTION caller_err;
    memset(&caller_err, 0, sizeof(caller_err));

    caller_err.contract_id = &kCidMissingCreate;
    CHECK(pCreate(self_path, &kExtA, &caller_err, NULL, &out) == HR_INVALIDARG);
    CHECK(out == NULL);

    LONG free_before_fail = g_free_calls;
    caller_err.contract_id = &kCidCreateFail;
    CHECK(pCreate(self_path, &kExtA, &caller_err, NULL, &out) == HR_FAIL);
    CHECK(out == NULL);
    CHECK(g_free_calls == free_before_fail);

    caller_err.contract_id = &kCidDescFail;
    CHECK(pCreate(self_path, &kExtA, &caller_err, NULL, &out) == HR_CLASS_NOTAVAIL);
    CHECK(out == NULL);

    caller_err.contract_id = &kCidNullDesc;
    CHECK(pCreate(self_path, &kExtA, &caller_err, NULL, &out) == HR_POINTER);
    CHECK(out == NULL);

    caller_err.contract_id = &kCidBadCallback;
    CHECK(pCreate(self_path, &kExtA, &caller_err, NULL, &out) == HR_INVALIDARG);
    CHECK(out == NULL);

    caller_err.contract_id = &kCidHugeCount;
    CHECK(pCreate(self_path, &kExtA, &caller_err, NULL, &out) == HR_OUTOFMEMORY);
    CHECK(out == NULL);

    /* BemFreeContract must ignore NULL and forged wrapper pointers safely. */
    pFree(NULL);
    uintptr_t forged[4];
    forged[0] = (uintptr_t)(void *)cb_trap_free;
    forged[1] = (uintptr_t)self;
    forged[2] = 0;
    forged[3] = 0;
    pFree(&forged[2]);
    CHECK(g_trap_calls == 0);

    puts("PASS zero_bem163");
    return 0;
}
