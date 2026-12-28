// Dynamic Win64 guest test for retail-verified rpcrt4.dll!I_RpcSystemFunction001
// op 20 (g_fSendEEInfo reader backed by extended::PROPAGATE /
// I_RpcTurnOnEEInfoPropagation) implemented in rpcrt4/info170.rs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define RPC_OK_               0L
#define RPC_INVALID_ARG_      87L
#define RPC_ENTRY_NOT_FOUND_  1761L
#define RPC_CANNOT_SUPPORT_   1764L

#define OP_GET_SEND_EE_INFO_  20u

#define EE_INFO_SIZE_         152u
#define EE_STATUS_OFF_        40u

typedef LONG (WINAPI *PFN_I_RpcSystemFunction001)(DWORD, void *, void *);
typedef LONG (WINAPI *PFN_I_RpcTurnOnEEInfoPropagation)(void);
typedef LONG (WINAPI *PFN_I_RpcGetExtendedError)(void);
typedef LONG (WINAPI *PFN_RpcErrorAddRecord)(const void *);
typedef void (WINAPI *PFN_RpcErrorClearInformation)(void);
typedef LONG (WINAPI *PFN_RpcErrorStartEnumeration)(void *);
typedef LONG (WINAPI *PFN_RpcErrorGetNumberOfRecords)(void *, int *);
typedef LONG (WINAPI *PFN_RpcErrorEndEnumeration)(void *);

static void init_ee_record(uint8_t buf[EE_INFO_SIZE_], uint32_t status) {
    uint32_t version = 1u;
    memset(buf, 0, EE_INFO_SIZE_);
    memcpy(buf, &version, sizeof(version));
    memcpy(buf + EE_STATUS_OFF_, &status, sizeof(status));
}

static uint32_t rd_u32_unaligned(const uint8_t *p) {
    uint32_t v = 0u;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u32_unaligned(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

int main(void) {
    HMODULE rpc = LoadLibraryA("rpcrt4.dll");
    CHECK(rpc != NULL);

    GET(rpc, PFN_I_RpcSystemFunction001, I_RpcSystemFunction001);
    GET(rpc, PFN_I_RpcTurnOnEEInfoPropagation, I_RpcTurnOnEEInfoPropagation);
    GET(rpc, PFN_I_RpcGetExtendedError, I_RpcGetExtendedError);
    GET(rpc, PFN_RpcErrorAddRecord, RpcErrorAddRecord);
    GET(rpc, PFN_RpcErrorClearInformation, RpcErrorClearInformation);
    GET(rpc, PFN_RpcErrorStartEnumeration, RpcErrorStartEnumeration);
    GET(rpc, PFN_RpcErrorGetNumberOfRecords, RpcErrorGetNumberOfRecords);
    GET(rpc, PFN_RpcErrorEndEnumeration, RpcErrorEndEnumeration);

    // 1. Positive: op 20 reads initial g_fSendEEInfo == 0 on both aligned and
    //    odd-aligned (+1) output slots, ignores in_data, and preserves LastError.
    SetLastError(0x13572468u);
    uint32_t aligned = 0xDEADBEEFu;
    CHECK(pI_RpcSystemFunction001(OP_GET_SEND_EE_INFO_, NULL, &aligned) == RPC_OK_);
    CHECK(aligned == 0u);
    CHECK(GetLastError() == 0x13572468u);

    uint8_t raw[6] = { 0xA5u, 0xCCu, 0xCCu, 0xCCu, 0xCCu, 0x5Au };
    CHECK(pI_RpcSystemFunction001(
              OP_GET_SEND_EE_INFO_,
              (void *)(uintptr_t)~(uintptr_t)0u,
              raw + 1) == RPC_OK_);
    CHECK(rd_u32_unaligned(raw + 1) == 0u);
    CHECK(raw[0] == 0xA5u && raw[5] == 0x5Au);
    CHECK(GetLastError() == 0x13572468u);

    // 2. Positive: I_RpcTurnOnEEInfoPropagation flips g_fSendEEInfo to 1,
    //    observed immediately by op 20 on aligned and odd-aligned slots.
    CHECK(pI_RpcTurnOnEEInfoPropagation() == RPC_OK_);

    aligned = 0xCAFEBABEu;
    CHECK(pI_RpcSystemFunction001(OP_GET_SEND_EE_INFO_, NULL, &aligned) == RPC_OK_);
    CHECK(aligned == 1u);

    memset(raw + 1, 0xEE, 4);
    CHECK(pI_RpcSystemFunction001(OP_GET_SEND_EE_INFO_, (void *)(uintptr_t)0x1u, raw + 1) == RPC_OK_);
    CHECK(rd_u32_unaligned(raw + 1) == 1u);
    CHECK(raw[0] == 0xA5u && raw[5] == 0x5Au);
    CHECK(GetLastError() == 0x13572468u);

    // Repeated TurnOn stays idempotent.
    CHECK(pI_RpcTurnOnEEInfoPropagation() == RPC_OK_);
    aligned = 0u;
    CHECK(pI_RpcSystemFunction001(OP_GET_SEND_EE_INFO_, NULL, &aligned) == RPC_OK_);
    CHECK(aligned == 1u);

    // 3. Positive: retail entry purge (RpcpPurgeEEInfoFromThreadIfNecessary)
    //    clears the thread chain while leaving already-started snapshots intact.
    pRpcErrorClearInformation();
    uint8_t rec1[EE_INFO_SIZE_];
    uint8_t rec2[EE_INFO_SIZE_];
    init_ee_record(rec1, 0x00000456u);
    init_ee_record(rec2, 0x00000789u);
    CHECK(pRpcErrorAddRecord(rec1) == RPC_OK_);
    CHECK(pI_RpcGetExtendedError() == 0x00000456L);

    uint8_t snap[24];
    memset(snap, 0, sizeof(snap));
    CHECK(pRpcErrorStartEnumeration(snap) == RPC_OK_);
    CHECK(pRpcErrorAddRecord(rec2) == RPC_OK_);
    CHECK(pI_RpcGetExtendedError() == 0x00000789L);

    aligned = 0u;
    CHECK(pI_RpcSystemFunction001(OP_GET_SEND_EE_INFO_, NULL, &aligned) == RPC_OK_);
    CHECK(aligned == 1u);
    CHECK(pI_RpcGetExtendedError() == RPC_OK_);

    uint8_t empty_snap[24];
    memset(empty_snap, 0, sizeof(empty_snap));
    CHECK(pRpcErrorStartEnumeration(empty_snap) == RPC_ENTRY_NOT_FOUND_);

    int count = -1;
    CHECK(pRpcErrorGetNumberOfRecords(snap, &count) == RPC_OK_ && count == 1);
    CHECK(pRpcErrorEndEnumeration(snap) == RPC_OK_);

    // 4. Negative: op 20 rejects NULL, wrapping, undersized heap, read-only,
    //    straddling RW->RO, and NOACCESS output pointers without faulting.
    SetLastError(0x24681357u);
    CHECK(pI_RpcSystemFunction001(OP_GET_SEND_EE_INFO_, NULL, NULL) == RPC_INVALID_ARG_);
    CHECK(pI_RpcSystemFunction001(
              OP_GET_SEND_EE_INFO_,
              NULL,
              (void *)(uintptr_t)~(uintptr_t)0u) == RPC_INVALID_ARG_);

    uint8_t *tiny = (uint8_t *)HeapAlloc(GetProcessHeap(), 0u, 3u);
    CHECK(tiny != NULL);
    tiny[0] = 0x77u;
    tiny[1] = 0x77u;
    tiny[2] = 0x77u;
    CHECK(pI_RpcSystemFunction001(OP_GET_SEND_EE_INFO_, NULL, tiny) == RPC_INVALID_ARG_);
    CHECK(tiny[0] == 0x77u && tiny[1] == 0x77u && tiny[2] == 0x77u);
    CHECK(HeapFree(GetProcessHeap(), 0u, tiny));

    const size_t span = 0x20000u;
    const size_t half = 0x10000u;
    uint8_t *pages = (uint8_t *)VirtualAlloc(NULL, span, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    wr_u32_unaligned(pages + half - 4u, 0x11223344u);
    wr_u32_unaligned(pages + half, 0xDEADBEEFu);

    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pages + half, half, PAGE_READONLY, &old_prot));
    CHECK(pI_RpcSystemFunction001(OP_GET_SEND_EE_INFO_, NULL, pages + half) == RPC_INVALID_ARG_);
    CHECK(rd_u32_unaligned(pages + half) == 0xDEADBEEFu);

    CHECK(pI_RpcSystemFunction001(OP_GET_SEND_EE_INFO_, NULL, pages + half - 2u) == RPC_INVALID_ARG_);
    CHECK(rd_u32_unaligned(pages + half - 4u) == 0x11223344u);

    CHECK(VirtualProtect(pages + half, half, PAGE_NOACCESS, &old_prot));
    CHECK(pI_RpcSystemFunction001(OP_GET_SEND_EE_INFO_, NULL, pages + half) == RPC_INVALID_ARG_);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(GetLastError() == 0x24681357u);

    // 5. Negative: all unsupported ops return RPC_S_CANNOT_SUPPORT (1764)
    //    without modifying out_data or LastError, and purge thread EEInfo.
    SetLastError(0x0BADF00Du);
    const DWORD unsupported_ops[] = {
        0u, 1u, 2u, 3u, 4u, 5u, 6u, 7u, 8u, 9u, 10u,
        11u, 12u, 13u, 14u, 15u, 16u, 17u, 18u, 19u,
        21u, 22u, 0x7FFFFFFFu, 0xFFFFFFFFu
    };
    for (size_t i = 0; i < sizeof(unsupported_ops) / sizeof(unsupported_ops[0]); ++i) {
        uint32_t guard = 0xFEEDFACEu;
        CHECK(pI_RpcSystemFunction001(unsupported_ops[i], NULL, &guard) == RPC_CANNOT_SUPPORT_);
        CHECK(guard == 0xFEEDFACEu);
        CHECK(pI_RpcSystemFunction001(unsupported_ops[i], NULL, NULL) == RPC_CANNOT_SUPPORT_);
    }
    CHECK(GetLastError() == 0x0BADF00Du);

    CHECK(pRpcErrorAddRecord(rec1) == RPC_OK_);
    CHECK(pI_RpcSystemFunction001(99u, NULL, NULL) == RPC_CANNOT_SUPPORT_);
    CHECK(pI_RpcGetExtendedError() == RPC_OK_);

    CHECK(FreeLibrary(rpc));
    puts("PASS zero_info170");
    return 0;
}
