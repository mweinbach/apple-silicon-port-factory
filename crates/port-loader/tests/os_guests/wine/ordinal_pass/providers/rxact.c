// Win64 guest tests for ntdll Rtl*RXact in-process registry transactions.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG NTSTATUS;

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    WCHAR *Buffer;
} UNICODE_STR;

typedef struct {
    ULONG Length;
    HANDLE RootDirectory;
    UNICODE_STR *ObjectName;
    ULONG Attributes;
    void *SecurityDescriptor;
    void *SecurityQualityOfService;
} OBJ_ATTR;

typedef struct {
    ULONG ActionCount;
    ULONG BufferSize;
    ULONG CurrentSize;
} RXACT_DATA_HDR;

typedef struct {
    HANDLE RootDirectory;
    HANDLE KeyHandle;
    BYTE CanUseHandles;
    BYTE Pad[7];
    RXACT_DATA_HDR *Data;
} RXACT_CTX;

enum {
    RXACT_DELETE_KEY = 1,
    RXACT_SET_VALUE_KEY = 2
};

#define RX_STATUS_SUCCESS                ((NTSTATUS)0x00000000L)
#define RX_STATUS_RXACT_COMMITTED        ((NTSTATUS)0x0000010AL)
#define RX_STATUS_RXACT_STATE_CREATED    ((NTSTATUS)0x40000004L)
#define RX_STATUS_RXACT_COMMIT_NECESSARY ((NTSTATUS)0x80000018L)
#define RX_STATUS_INVALID_HANDLE         ((NTSTATUS)0xC0000008L)
#define RX_STATUS_INVALID_PARAMETER      ((NTSTATUS)0xC000000DL)
#define RX_STATUS_ACCESS_DENIED          ((NTSTATUS)0xC0000022L)
#define RX_STATUS_OBJECT_TYPE_MISMATCH   ((NTSTATUS)0xC0000024L)
#define RX_STATUS_OBJECT_PATH_NOT_FOUND  ((NTSTATUS)0xC000003AL)
#define RX_STATUS_UNKNOWN_REVISION       ((NTSTATUS)0xC0000058L)
#define RX_STATUS_RXACT_INVALID_STATE    ((NTSTATUS)0xC000011CL)
#define RX_STATUS_CANNOT_DELETE          ((NTSTATUS)0xC0000121L)
#define RX_STATUS_CHILD_MUST_BE_VOLATILE ((NTSTATUS)0xC0000181L)

typedef NTSTATUS (WINAPI *fn_RtlInitializeRXact)(HANDLE, BYTE, RXACT_CTX **);
typedef NTSTATUS (WINAPI *fn_RtlStartRXact)(RXACT_CTX *);
typedef NTSTATUS (WINAPI *fn_RtlAbortRXact)(RXACT_CTX *);
typedef NTSTATUS (WINAPI *fn_RtlAddActionToRXact)(RXACT_CTX *, ULONG, const UNICODE_STR *, ULONG, const void *, ULONG);
typedef NTSTATUS (WINAPI *fn_RtlAddAttributeActionToRXact)(RXACT_CTX *, ULONG, const UNICODE_STR *, HANDLE, const UNICODE_STR *, ULONG, const void *, ULONG);
typedef NTSTATUS (WINAPI *fn_RtlApplyRXact)(RXACT_CTX *);
typedef NTSTATUS (WINAPI *fn_RtlApplyRXactNoFlush)(RXACT_CTX *);
typedef NTSTATUS (WINAPI *fn_NtCreateKey)(HANDLE *, ACCESS_MASK, OBJ_ATTR *, ULONG, UNICODE_STR *, ULONG, ULONG *);
typedef NTSTATUS (WINAPI *fn_NtClose)(HANDLE);

static void init_us(UNICODE_STR *us, const WCHAR *s) {
    size_t n = s ? wcslen(s) : 0;
    us->Length = (USHORT)(n * sizeof(WCHAR));
    us->MaximumLength = (USHORT)(n * sizeof(WCHAR));
    us->Buffer = (WCHAR *)s;
}

static void free_ctx(fn_NtClose pNtClose, RXACT_CTX *ctx) {
    if (!ctx) return;
    if (ctx->KeyHandle) pNtClose(ctx->KeyHandle);
    HeapFree(GetProcessHeap(), 0, ctx);
}

int main(void) {
    CHECK(sizeof(RXACT_CTX) == 32);
    CHECK(offsetof(RXACT_CTX, RootDirectory) == 0);
    CHECK(offsetof(RXACT_CTX, KeyHandle) == 8);
    CHECK(offsetof(RXACT_CTX, CanUseHandles) == 16);
    CHECK(offsetof(RXACT_CTX, Data) == 24);
    CHECK(sizeof(RXACT_DATA_HDR) == 12);

    HMODULE ntdll = LoadLibraryA("ntdll.dll");
    CHECK(ntdll != NULL);

    fn_RtlInitializeRXact pInit = (fn_RtlInitializeRXact)GetProcAddress(ntdll, "RtlInitializeRXact");
    fn_RtlStartRXact pStart = (fn_RtlStartRXact)GetProcAddress(ntdll, "RtlStartRXact");
    fn_RtlAbortRXact pAbort = (fn_RtlAbortRXact)GetProcAddress(ntdll, "RtlAbortRXact");
    fn_RtlAddActionToRXact pAdd = (fn_RtlAddActionToRXact)GetProcAddress(ntdll, "RtlAddActionToRXact");
    fn_RtlAddAttributeActionToRXact pAddAttr = (fn_RtlAddAttributeActionToRXact)GetProcAddress(ntdll, "RtlAddAttributeActionToRXact");
    fn_RtlApplyRXact pApply = (fn_RtlApplyRXact)GetProcAddress(ntdll, "RtlApplyRXact");
    fn_RtlApplyRXactNoFlush pApplyNoFlush = (fn_RtlApplyRXactNoFlush)GetProcAddress(ntdll, "RtlApplyRXactNoFlush");
    fn_NtCreateKey pNtCreateKey = (fn_NtCreateKey)GetProcAddress(ntdll, "NtCreateKey");
    fn_NtClose pNtClose = (fn_NtClose)GetProcAddress(ntdll, "NtClose");

    CHECK(pInit && pStart && pAbort && pAdd && pAddAttr && pApply && pApplyNoFlush && pNtCreateKey && pNtClose);

    const WCHAR *root_name = L"Software\\PortFactoryGuestRxactTestV1";
    const WCHAR *vol_name = L"Software\\PortFactoryGuestRxactVolatileV1";
    RegDeleteTreeW(HKEY_CURRENT_USER, root_name);
    RegDeleteTreeW(HKEY_CURRENT_USER, vol_name);

    HKEY hroot = NULL;
    DWORD disp = 0;
    CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, root_name, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hroot, &disp) == ERROR_SUCCESS);
    CHECK(hroot != NULL);

    /* 1. RtlInitializeRXact validation & initial state creation */
    CHECK(pInit(hroot, 0, NULL) == RX_STATUS_INVALID_PARAMETER);

    RXACT_CTX *ctx = (RXACT_CTX *)(ULONG_PTR)1;
    CHECK(pInit(NULL, 0, &ctx) == RX_STATUS_INVALID_HANDLE);
    CHECK(ctx == NULL);

    HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(ev != NULL);
    ctx = (RXACT_CTX *)(ULONG_PTR)1;
    CHECK(pInit(ev, 0, &ctx) == RX_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(ctx == NULL);
    CloseHandle(ev);

    /* Volatile root refuses non-volatile RXACT subkey */
    HKEY hvol = NULL;
    CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, vol_name, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &hvol, &disp) == ERROR_SUCCESS);
    ctx = (RXACT_CTX *)(ULONG_PTR)1;
    CHECK(pInit(hvol, 0, &ctx) == RX_STATUS_CHILD_MUST_BE_VOLATILE);
    CHECK(ctx == NULL);
    RegCloseKey(hvol);
    RegDeleteTreeW(HKEY_CURRENT_USER, vol_name);

    /* Fresh initialization creates RXACT subkey with Revision = 1 */
    CHECK(pInit(hroot, 0, &ctx) == RX_STATUS_RXACT_STATE_CREATED);
    CHECK(ctx != NULL);
    CHECK(ctx->RootDirectory == hroot);
    CHECK(ctx->KeyHandle != NULL);
    CHECK(ctx->CanUseHandles == 1);
    CHECK(ctx->Data == NULL);

    BYTE rev_buf[16];
    DWORD rev_type = 99;
    DWORD rev_len = sizeof(rev_buf);
    CHECK(RegQueryValueExW((HKEY)ctx->KeyHandle, L"", NULL, &rev_type, rev_buf, &rev_len) == ERROR_SUCCESS);
    CHECK(rev_type == REG_NONE && rev_len == 12);
    DWORD rev_num = 0;
    memcpy(&rev_num, rev_buf, 4);
    CHECK(rev_num == 1);

    /* Second initialization opens existing RXACT key */
    RXACT_CTX *ctx2 = NULL;
    CHECK(pInit(hroot, 0, &ctx2) == RX_STATUS_SUCCESS);
    CHECK(ctx2 != NULL);
    free_ctx(pNtClose, ctx2);

    /* Unknown revision rejected */
    BYTE bad_rev[12] = { 2, 0, 0, 0 };
    CHECK(RegSetValueExW((HKEY)ctx->KeyHandle, L"", 0, REG_NONE, bad_rev, sizeof(bad_rev)) == ERROR_SUCCESS);
    ctx2 = (RXACT_CTX *)(ULONG_PTR)1;
    CHECK(pInit(hroot, 0, &ctx2) == RX_STATUS_UNKNOWN_REVISION);
    CHECK(ctx2 == NULL);
    CHECK(RegSetValueExW((HKEY)ctx->KeyHandle, L"", 0, REG_NONE, rev_buf, 12) == ERROR_SUCCESS);

    /* 2. State machine & abort */
    UNICODE_STR k_suba, k_child, v_attr, k_missing;
    init_us(&k_suba, L"SubA");
    init_us(&k_child, L"SubA\\Child");
    init_us(&v_attr, L"Attr");
    init_us(&k_missing, L"NoSuchKey");

    DWORD d_val = 0x11223344u;
    CHECK(pAbort(ctx) == RX_STATUS_RXACT_INVALID_STATE);
    CHECK(pApply(ctx) == RX_STATUS_RXACT_INVALID_STATE);
    CHECK(pApplyNoFlush(ctx) == RX_STATUS_RXACT_INVALID_STATE);
    CHECK(pAdd(ctx, RXACT_SET_VALUE_KEY, &k_suba, REG_DWORD, &d_val, sizeof(d_val)) == RX_STATUS_RXACT_INVALID_STATE);

    CHECK(pStart(ctx) == RX_STATUS_SUCCESS);
    CHECK(ctx->Data != NULL);
    CHECK(ctx->Data->ActionCount == 0);
    CHECK(ctx->Data->BufferSize == 16384);
    CHECK(ctx->Data->CurrentSize == 12);
    CHECK(pStart(ctx) == RX_STATUS_RXACT_INVALID_STATE);

    /* Queue action then abort -> must not touch guest registry */
    CHECK(pAdd(ctx, RXACT_SET_VALUE_KEY, &k_suba, REG_DWORD, &d_val, sizeof(d_val)) == RX_STATUS_SUCCESS);
    CHECK(ctx->Data->ActionCount == 1);
    CHECK(pAbort(ctx) == RX_STATUS_SUCCESS);
    CHECK(ctx->Data == NULL);
    HKEY hprobe = NULL;
    CHECK(RegOpenKeyExW(hroot, L"SubA", 0, KEY_READ, &hprobe) != ERROR_SUCCESS);

    /* 3. Apply with flush: create SubA default value + SubA\Child named value */
    const BYTE bin_payload[] = { 0xDE, 0xAD, 0xBE, 0xEF, 0x42 };
    CHECK(pStart(ctx) == RX_STATUS_SUCCESS);
    CHECK(pAdd(ctx, RXACT_SET_VALUE_KEY, &k_suba, REG_DWORD, &d_val, sizeof(d_val)) == RX_STATUS_SUCCESS);
    CHECK(pAddAttr(ctx, RXACT_SET_VALUE_KEY, &k_child, INVALID_HANDLE_VALUE, &v_attr, REG_BINARY, bin_payload, sizeof(bin_payload)) == RX_STATUS_SUCCESS);
    /* Still invisible before apply */
    CHECK(RegOpenKeyExW(hroot, L"SubA", 0, KEY_READ, &hprobe) != ERROR_SUCCESS);
    CHECK(pApply(ctx) == RX_STATUS_SUCCESS);
    CHECK(ctx->Data == NULL);

    /* Verify 'Log' cleaned up and values committed */
    DWORD tmp_len = 0;
    CHECK(RegQueryValueExW((HKEY)ctx->KeyHandle, L"Log", NULL, NULL, NULL, &tmp_len) == ERROR_FILE_NOT_FOUND);

    HKEY hsuba = NULL;
    CHECK(RegOpenKeyExW(hroot, L"SubA", 0, KEY_ALL_ACCESS, &hsuba) == ERROR_SUCCESS);
    DWORD got_dw = 0, got_ty = 0, got_sz = sizeof(got_dw);
    CHECK(RegQueryValueExW(hsuba, L"", NULL, &got_ty, (BYTE *)&got_dw, &got_sz) == ERROR_SUCCESS);
    CHECK(got_ty == REG_DWORD && got_sz == 4 && got_dw == d_val);

    HKEY hchild = NULL;
    CHECK(RegOpenKeyExW(hroot, L"SubA\\Child", 0, KEY_ALL_ACCESS, &hchild) == ERROR_SUCCESS);
    BYTE got_bin[16];
    got_sz = sizeof(got_bin);
    CHECK(RegQueryValueExW(hchild, L"Attr", NULL, &got_ty, got_bin, &got_sz) == ERROR_SUCCESS);
    CHECK(got_ty == REG_BINARY && got_sz == sizeof(bin_payload) && memcmp(got_bin, bin_payload, sizeof(bin_payload)) == 0);

    /* 4. Handle-based set + delete + idempotent missing delete via RtlApplyRXactNoFlush */
    UNICODE_STR v_byh;
    init_us(&v_byh, L"ByHandle");
    DWORD d_handle = 0xCAFEBABEu;
    CHECK(pStart(ctx) == RX_STATUS_SUCCESS);
    CHECK(pAddAttr(ctx, RXACT_SET_VALUE_KEY, &k_suba, hsuba, &v_byh, REG_DWORD, &d_handle, sizeof(d_handle)) == RX_STATUS_SUCCESS);
    CHECK(pAddAttr(ctx, RXACT_DELETE_KEY, &k_child, hchild, NULL, 0, NULL, 0) == RX_STATUS_SUCCESS);
    CHECK(pAdd(ctx, RXACT_DELETE_KEY, &k_missing, 0, NULL, 0) == RX_STATUS_SUCCESS);
    CHECK(pApplyNoFlush(ctx) == RX_STATUS_SUCCESS);

    got_dw = 0; got_sz = sizeof(got_dw);
    CHECK(RegQueryValueExW(hsuba, L"ByHandle", NULL, &got_ty, (BYTE *)&got_dw, &got_sz) == ERROR_SUCCESS);
    CHECK(got_ty == REG_DWORD && got_dw == d_handle);
    CHECK(RegOpenKeyExW(hroot, L"SubA\\Child", 0, KEY_READ, &hprobe) != ERROR_SUCCESS);
    RegCloseKey(hchild);

    /* 5. Failure validation, handle access check, and atomic rollback */
    HKEY hro = NULL;
    CHECK(RegOpenKeyExW(hroot, L"SubA", 0, KEY_READ, &hro) == ERROR_SUCCESS);
    CHECK(pStart(ctx) == RX_STATUS_SUCCESS);
    CHECK(pAdd(ctx, 0, &k_suba, REG_DWORD, &d_val, 4) == RX_STATUS_INVALID_PARAMETER);
    CHECK(pAdd(ctx, 3, &k_suba, REG_DWORD, &d_val, 4) == RX_STATUS_INVALID_PARAMETER);
    CHECK(pAdd(ctx, RXACT_SET_VALUE_KEY, &k_suba, REG_DWORD, NULL, 4) == RX_STATUS_INVALID_PARAMETER);
    CHECK(pAddAttr(ctx, RXACT_SET_VALUE_KEY, &k_suba, hro, &v_attr, REG_DWORD, &d_val, 4) == RX_STATUS_SUCCESS);
    CHECK(pApply(ctx) == RX_STATUS_ACCESS_DENIED);
    CHECK(pAbort(ctx) == RX_STATUS_SUCCESS);
    RegCloseKey(hro);

    /* Re-create SubA\Child so SubA is non-empty, then verify atomic rollback */
    CHECK(pStart(ctx) == RX_STATUS_SUCCESS);
    CHECK(pAdd(ctx, RXACT_SET_VALUE_KEY, &k_child, REG_NONE, NULL, 0) == RX_STATUS_SUCCESS);
    CHECK(pApplyNoFlush(ctx) == RX_STATUS_SUCCESS);

    UNICODE_STR k_rollback, k_no_parent;
    init_us(&k_rollback, L"ShouldRollback");
    init_us(&k_no_parent, L"MissingParent\\Leaf");

    CHECK(pStart(ctx) == RX_STATUS_SUCCESS);
    CHECK(pAdd(ctx, RXACT_SET_VALUE_KEY, &k_rollback, REG_DWORD, &d_val, 4) == RX_STATUS_SUCCESS);
    CHECK(pAdd(ctx, RXACT_DELETE_KEY, &k_suba, 0, NULL, 0) == RX_STATUS_SUCCESS);
    CHECK(pApply(ctx) == RX_STATUS_CANNOT_DELETE);
    CHECK(RegOpenKeyExW(hroot, L"ShouldRollback", 0, KEY_READ, &hprobe) != ERROR_SUCCESS);
    CHECK(pAbort(ctx) == RX_STATUS_SUCCESS);

    CHECK(pStart(ctx) == RX_STATUS_SUCCESS);
    CHECK(pAdd(ctx, RXACT_SET_VALUE_KEY, &k_rollback, REG_DWORD, &d_val, 4) == RX_STATUS_SUCCESS);
    CHECK(pAdd(ctx, RXACT_SET_VALUE_KEY, &k_no_parent, REG_DWORD, &d_val, 4) == RX_STATUS_SUCCESS);
    CHECK(pApplyNoFlush(ctx) == RX_STATUS_OBJECT_PATH_NOT_FOUND);
    CHECK(RegOpenKeyExW(hroot, L"ShouldRollback", 0, KEY_READ, &hprobe) != ERROR_SUCCESS);
    CHECK(pAbort(ctx) == RX_STATUS_SUCCESS);

    /* 6. Buffer growth (> 16 KiB) + pending 'Log' crash recovery ignoring stale handle */
    BYTE big_blob[24576];
    for (size_t i = 0; i < sizeof(big_blob); i++) big_blob[i] = (BYTE)((i * 13 + 7) & 0xFF);
    UNICODE_STR k_rec, v_big;
    init_us(&k_rec, L"RecoveredKey");
    init_us(&v_big, L"BigBlob");

    CHECK(pStart(ctx) == RX_STATUS_SUCCESS);
    CHECK(pAddAttr(ctx, RXACT_SET_VALUE_KEY, &k_rec, (HANDLE)(ULONG_PTR)0xDEAD, &v_big, REG_BINARY, big_blob, sizeof(big_blob)) == RX_STATUS_SUCCESS);
    CHECK(ctx->Data->BufferSize >= 32768);
    CHECK(ctx->Data->ActionCount == 1);

    /* Persist serialized RXACT_DATA to RXACT\Log and abort to simulate interrupted commit */
    CHECK(RegSetValueExW((HKEY)ctx->KeyHandle, L"Log", 0, REG_BINARY, (const BYTE *)ctx->Data, ctx->Data->CurrentSize) == ERROR_SUCCESS);
    CHECK(pAbort(ctx) == RX_STATUS_SUCCESS);
    CHECK(RegOpenKeyExW(hroot, L"RecoveredKey", 0, KEY_READ, &hprobe) != ERROR_SUCCESS);

    RXACT_CTX *probe_ctx = (RXACT_CTX *)(ULONG_PTR)1;
    CHECK(pInit(hroot, 0, &probe_ctx) == RX_STATUS_RXACT_COMMIT_NECESSARY);
    CHECK(probe_ctx == NULL);

    RXACT_CTX *rec_ctx = NULL;
    CHECK(pInit(hroot, 1, &rec_ctx) == RX_STATUS_RXACT_COMMITTED);
    CHECK(rec_ctx != NULL);
    CHECK(rec_ctx->CanUseHandles == 1 && rec_ctx->Data == NULL);
    CHECK(RegQueryValueExW((HKEY)ctx->KeyHandle, L"Log", NULL, NULL, NULL, &tmp_len) == ERROR_FILE_NOT_FOUND);

    HKEY hrec = NULL;
    CHECK(RegOpenKeyExW(hroot, L"RecoveredKey", 0, KEY_READ, &hrec) == ERROR_SUCCESS);
    BYTE got_big[24576];
    got_sz = sizeof(got_big);
    CHECK(RegQueryValueExW(hrec, L"BigBlob", NULL, &got_ty, got_big, &got_sz) == ERROR_SUCCESS);
    CHECK(got_ty == REG_BINARY && got_sz == sizeof(big_blob) && memcmp(got_big, big_blob, sizeof(big_blob)) == 0);
    RegCloseKey(hrec);
    free_ctx(pNtClose, rec_ctx);

    /* Corrupt Log rejected cleanly */
    BYTE bad_log[4] = { 1, 0, 0, 0 };
    CHECK(RegSetValueExW((HKEY)ctx->KeyHandle, L"Log", 0, REG_BINARY, bad_log, sizeof(bad_log)) == ERROR_SUCCESS);
    probe_ctx = (RXACT_CTX *)(ULONG_PTR)1;
    CHECK(pInit(hroot, 1, &probe_ctx) == RX_STATUS_RXACT_INVALID_STATE);
    CHECK(probe_ctx == NULL);
    CHECK(RegDeleteValueW((HKEY)ctx->KeyHandle, L"Log") == ERROR_SUCCESS);

    /* 7. Unaligned OutContext + unaligned UNICODE_STR descriptor */
    BYTE unaligned_out[16];
    memset(unaligned_out, 0, sizeof(unaligned_out));
    RXACT_CTX **odd_out = (RXACT_CTX **)(unaligned_out + 1);
    CHECK(pInit(hroot, 0, odd_out) == RX_STATUS_SUCCESS);
    RXACT_CTX *uctx = NULL;
    memcpy(&uctx, odd_out, sizeof(uctx));
    CHECK(uctx != NULL);

    BYTE unaligned_us[32];
    UNICODE_STR tmp_us;
    init_us(&tmp_us, L"UnalignedKey");
    memcpy(unaligned_us + 1, &tmp_us, sizeof(tmp_us));
    CHECK(pStart(uctx) == RX_STATUS_SUCCESS);
    CHECK(pAdd(uctx, RXACT_SET_VALUE_KEY, (const UNICODE_STR *)(unaligned_us + 1), REG_DWORD, &d_val, 4) == RX_STATUS_SUCCESS);
    CHECK(pApplyNoFlush(uctx) == RX_STATUS_SUCCESS);
    HKEY hun = NULL;
    CHECK(RegOpenKeyExW(hroot, L"UnalignedKey", 0, KEY_READ, &hun) == ERROR_SUCCESS);
    RegCloseKey(hun);
    free_ctx(pNtClose, uctx);

    RegCloseKey(hsuba);
    free_ctx(pNtClose, ctx);
    RegCloseKey(hroot);
    RegDeleteTreeW(HKEY_CURRENT_USER, root_name);

    puts("PASS rxact");
    return 0;
}
