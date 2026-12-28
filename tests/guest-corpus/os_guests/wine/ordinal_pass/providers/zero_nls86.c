// Dynamic Win64 guest test for verified Windows 7 SP1 / Win10 x64 kernelbase.dll
// legacy NLS exports:
//   GetCPHashNode          (Win7 ord #190 RVA 0x1bd0;  Win10 ord #469  RVA 0xd800)
//   NlsGetACPFromLocale    (Win7 ord #443 RVA 0x457b0; Win10 ord #1115 RVA 0x13df30)
//   SpecialMBToWC          (Win7 ord #561 RVA 0x2ab0;  kernel32 caller RVA 0x1bf55)
//   NlsIsUserDefaultLocale (Win7 ord #445 RVA 0xcfb0;  Win10 ord #1117 RVA 0x50ca0)
//   NlsWriteEtwEvent       (Win7 ord #449 RVA 0x2e560)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name)

typedef LONG NTSTATUS;
#define STATUS_SUCCESS_VAL           ((NTSTATUS)0x00000000L)
#define STATUS_INVALID_PARAMETER_VAL ((NTSTATUS)0xC000000DL)

#ifndef LOCALE_USE_CP_ACP
#define LOCALE_USE_CP_ACP 0x40000000u
#endif
#ifndef LOCALE_USER_DEFAULT
#define LOCALE_USER_DEFAULT 0x0400u
#endif
#ifndef LOCALE_SYSTEM_DEFAULT
#define LOCALE_SYSTEM_DEFAULT 0x0800u
#endif

typedef struct {
    uint32_t code_page;
    uint32_t pad;
    const void *pfn_cp_proc;
    const uint16_t *p_cp_info;
    const uint16_t *p_mb_tbl;
    const uint16_t *p_glyph_tbl;
    const uint16_t *p_dbcs_ranges;
    const uint16_t *p_dbcs_offsets;
    const void *p_wc;
    const void *h_dll;
    const void *p_next;
} CpHashNode;

typedef struct {
    uint16_t id;
    uint8_t version;
    uint8_t channel;
    uint8_t level;
    uint8_t opcode;
    uint16_t task;
    uint64_t keyword;
} EtwEventDesc;

typedef struct {
    uint64_t ptr;
    uint32_t size;
    uint32_t reserved;
} EtwDataDesc;

typedef NTSTATUS (WINAPI *GetCPHashNodeFn)(UINT, const void **);
typedef const void *(WINAPI *NlsGetACPFromLocaleFn)(LCID, DWORD);
typedef int (WINAPI *SpecialMBToWCFn)(const void *, DWORD, LPCSTR, int, LPWSTR, int);
typedef BOOL (WINAPI *NlsIsUserDefaultLocaleFn)(const void *);
typedef ULONG (WINAPI *NlsWriteEtwEventFn)(uint64_t, const void *, ULONG, const void *);
typedef const void *(WINAPI *NlsValidateLocaleFn)(LCID *, DWORD);
typedef void (WINAPI *NlsEventDataDescCreateFn)(void *, const void *, ULONG);
typedef ULONG (WINAPI *EventRegisterFn)(const GUID *, const void *, void *, uint64_t *);
typedef ULONG (WINAPI *EventUnregisterFn)(uint64_t);

int main(void) {
    HMODULE kb  = LoadLibraryA("kernelbase.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(kb && adv && is_port_builtin(kb) && is_port_builtin(adv));

    BIND(kb,  GetCPHashNode,          GetCPHashNodeFn);
    BIND(kb,  NlsGetACPFromLocale,    NlsGetACPFromLocaleFn);
    BIND(kb,  SpecialMBToWC,          SpecialMBToWCFn);
    BIND(kb,  NlsIsUserDefaultLocale, NlsIsUserDefaultLocaleFn);
    BIND(kb,  NlsWriteEtwEvent,       NlsWriteEtwEventFn);
    BIND(kb,  NlsValidateLocale,      NlsValidateLocaleFn);
    BIND(kb,  NlsEventDataDescCreate, NlsEventDataDescCreateFn);
    BIND(adv, EventRegister,          EventRegisterFn);
    BIND(adv, EventUnregister,        EventUnregisterFn);

    /* 1. GetCPHashNode: SBCS, DBCS, alias remapping, CP_THREAD_ACP, unaligned out, negatives */
    SetLastError(0x1357u);
    unsigned char out_raw[10];
    memset(out_raw, 0xA5, sizeof(out_raw));
    const void **out_odd = (const void **)(void *)(out_raw + 1);
    CHECK(pGetCPHashNode(1252, out_odd) == STATUS_SUCCESS_VAL);
    CHECK(GetLastError() == 0x1357u);
    CHECK(out_raw[0] == 0xA5 && out_raw[9] == 0xA5);

    const CpHashNode *node_1252 = NULL;
    memcpy(&node_1252, out_raw + 1, sizeof(node_1252));
    CHECK(node_1252 != NULL);
    CHECK(node_1252->code_page == 1252u);
    CHECK(node_1252->pfn_cp_proc == NULL);
    CHECK(node_1252->p_cp_info != NULL);
    CHECK(node_1252->p_cp_info[1] == 1u); /* MaxCharSize == 1 */
    CHECK(node_1252->p_mb_tbl != NULL);
    CHECK(node_1252->p_dbcs_ranges != NULL);
    CHECK(node_1252->p_dbcs_offsets == NULL);
    CHECK(node_1252->p_wc != NULL);
    CHECK(node_1252->h_dll == NULL && node_1252->p_next == NULL);

    const void *again_1252 = NULL;
    CHECK(pGetCPHashNode(1252, &again_1252) == STATUS_SUCCESS_VAL);
    CHECK(again_1252 == (const void *)node_1252);

    const void *raw_932 = NULL;
    CHECK(pGetCPHashNode(932, &raw_932) == STATUS_SUCCESS_VAL);
    CHECK(raw_932 != NULL);
    const CpHashNode *node_932 = (const CpHashNode *)raw_932;
    CHECK(node_932->code_page == 932u);
    CHECK(node_932->p_cp_info != NULL && node_932->p_cp_info[1] == 2u);
    CHECK(node_932->p_dbcs_offsets != NULL);

    const void *raw_heb = NULL;
    CHECK(pGetCPHashNode(38598, &raw_heb) == STATUS_SUCCESS_VAL);
    CHECK(raw_heb != NULL && ((const CpHashNode *)raw_heb)->code_page == 28598u);

    const void *raw_kr = NULL;
    CHECK(pGetCPHashNode(51949, &raw_kr) == STATUS_SUCCESS_VAL);
    CHECK(raw_kr != NULL && ((const CpHashNode *)raw_kr)->code_page == 20949u);

    const void *raw_thread = NULL;
    CHECK(pGetCPHashNode(3, &raw_thread) == STATUS_SUCCESS_VAL);
    CHECK(raw_thread != NULL);

    CHECK(pGetCPHashNode(1252, NULL) == STATUS_INVALID_PARAMETER_VAL);
    const void *bad_node = (const void *)(uintptr_t)0x1234;
    CHECK(pGetCPHashNode(0, &bad_node) != STATUS_SUCCESS_VAL);
    CHECK(bad_node == NULL);
    bad_node = (const void *)(uintptr_t)0x1234;
    CHECK(pGetCPHashNode(65001, &bad_node) != STATUS_SUCCESS_VAL);
    CHECK(bad_node == NULL);
    bad_node = (const void *)(uintptr_t)0x1234;
    CHECK(pGetCPHashNode(999999, &bad_node) != STATUS_SUCCESS_VAL);
    CHECK(bad_node == NULL);
    CHECK(GetLastError() == 0x1357u);

    /* 2. NlsGetACPFromLocale: en-US, ja-JP, LOCALE_USE_CP_ACP, system default, hi-IN, invalid */
    UINT acp = GetACP();
    SetLastError(0x2468u);
    const CpHashNode *acp_en = (const CpHashNode *)pNlsGetACPFromLocale(0x0409u, 0);
    CHECK(acp_en == node_1252);
    CHECK(GetLastError() == 0x2468u);

    const CpHashNode *acp_ja = (const CpHashNode *)pNlsGetACPFromLocale(0x0411u, 0);
    CHECK(acp_ja == node_932);

    const CpHashNode *acp_override =
        (const CpHashNode *)pNlsGetACPFromLocale(0x0411u, LOCALE_USE_CP_ACP);
    CHECK(acp == CP_UTF8 ? acp_override == NULL : acp_override && acp_override->code_page == acp);

    const CpHashNode *acp_sys =
        (const CpHashNode *)pNlsGetACPFromLocale(LOCALE_SYSTEM_DEFAULT, 0);
    CHECK(acp == CP_UTF8 ? acp_sys == NULL : acp_sys && acp_sys->code_page == acp);

    const CpHashNode *acp_hi = (const CpHashNode *)pNlsGetACPFromLocale(0x0439u, 0);
    CHECK(acp == CP_UTF8 ? acp_hi == NULL : acp_hi && acp_hi->code_page == acp);
    CHECK(GetLastError() == 0x2468u);

    CHECK(pNlsGetACPFromLocale(0xDEADu, 0) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    /* 3. SpecialMBToWC: SBCS, DBCS, size query, flag 0x8, odd output, negatives */
    const unsigned char sbcs_in[2] = { 0x41u, 0x80u }; /* 'A', U+20AC in CP 1252 */
    CHECK(pSpecialMBToWC(node_1252, 0, (LPCSTR)sbcs_in, 2, NULL, 0) == 2);
    unsigned char wraw[10];
    memset(wraw, 0xCC, sizeof(wraw));
    LPWSTR wodd = (LPWSTR)(void *)(wraw + 1);
    CHECK(pSpecialMBToWC(node_1252, 0, (LPCSTR)sbcs_in, 2, wodd, 4) == 2);
    uint16_t u0 = 0, u1 = 0;
    memcpy(&u0, wraw + 1, 2);
    memcpy(&u1, wraw + 3, 2);
    CHECK(u0 == (uint16_t)'A' && u1 == 0x20ACu);
    CHECK(wraw[0] == 0xCC && wraw[9] == 0xCC);

    CHECK(pSpecialMBToWC(node_1252, 0, (LPCSTR)sbcs_in, 2, wodd, 1) == 0);
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);

    const unsigned char dbcs_in[3] = { 0x82u, 0xA0u, 0x41u }; /* U+3042, 'A' in CP 932 */
    CHECK(pSpecialMBToWC(node_932, 0, (LPCSTR)dbcs_in, 3, NULL, 0) == 2);
    uint16_t w932[4] = { 0, 0, 0, 0 };
    CHECK(pSpecialMBToWC(node_932, 0, (LPCSTR)dbcs_in, 3, (LPWSTR)w932, 4) == 2);
    CHECK(w932[0] == 0x3042u && w932[1] == (uint16_t)'A');

    /* Truncated DBCS lead byte: flags 0 -> uni_default, flag 0x8 -> 0xFFFF */
    const unsigned char lone_lead[1] = { 0x82u };
    uint16_t w_trunc = 0;
    CHECK(pSpecialMBToWC(node_932, 0, (LPCSTR)lone_lead, 1, (LPWSTR)&w_trunc, 1) == 1);
    CHECK(w_trunc == node_932->p_cp_info[3]);
    CHECK(pSpecialMBToWC(node_932, 0x8u, (LPCSTR)lone_lead, 1, (LPWSTR)&w_trunc, 1) == 1);
    CHECK(w_trunc == 0xFFFFu);

    /* Custom SBCS CP_HASH verifying flag 0x8 PUA and default-collision semantics */
    uint16_t custom_info[6] = { 1252u, 1u, (uint16_t)'?', (uint16_t)'?', (uint16_t)'?', (uint16_t)'?' };
    uint16_t custom_mb[256];
    for (int i = 0; i < 256; ++i) custom_mb[i] = (uint16_t)i;
    custom_mb[0x90] = (uint16_t)'?'; /* unmapped collision with uni_default */
    custom_mb[0x91] = 0xE001u;       /* PUA code point */
    CpHashNode custom_node;
    memset(&custom_node, 0, sizeof(custom_node));
    custom_node.code_page = 1252u;
    custom_node.p_cp_info = custom_info;
    custom_node.p_mb_tbl = custom_mb;
    const unsigned char custom_in[3] = { (unsigned char)'?', 0x90u, 0x91u };
    uint16_t custom_out[3] = { 0, 0, 0 };
    CHECK(pSpecialMBToWC(&custom_node, 0x8u, (LPCSTR)custom_in, 3, (LPWSTR)custom_out, 3) == 3);
    CHECK(custom_out[0] == (uint16_t)'?');
    CHECK(custom_out[1] == 0xFFFFu);
    CHECK(custom_out[2] == 0xFFFFu);

    CHECK(pSpecialMBToWC(node_1252, 0, (LPCSTR)sbcs_in, 0, (LPWSTR)w932, 4) == 0);
    CHECK(pSpecialMBToWC(NULL, 0, (LPCSTR)sbcs_in, 2, (LPWSTR)w932, 4) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pSpecialMBToWC(node_1252, 0, (LPCSTR)sbcs_in, -1, (LPWSTR)w932, 4) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pSpecialMBToWC(node_1252, 0, (LPCSTR)sbcs_in, 2, (LPWSTR)w932, -1) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pSpecialMBToWC(node_1252, 0, NULL, 2, (LPWSTR)w932, 4) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    /* 4. NlsIsUserDefaultLocale: reconciles with NlsValidateLocale, preserves LastError */
    SetLastError(0x3579u);
    LCID def_lcid = LOCALE_USER_DEFAULT;
    const void *def_tok = pNlsValidateLocale(&def_lcid, 0);
    CHECK(def_tok != NULL);
    CHECK(pNlsIsUserDefaultLocale(def_tok) == TRUE);
    CHECK(GetLastError() == 0x3579u);

    LCID user_lcid = GetUserDefaultLCID();
    const void *user_tok = pNlsValidateLocale(&user_lcid, 0);
    CHECK(user_tok == def_tok);
    CHECK(pNlsIsUserDefaultLocale(user_tok) == TRUE);

    LCID other_lcid = (user_lcid == 0x0411u) ? 0x0407u : 0x0411u;
    const void *other_tok = pNlsValidateLocale(&other_lcid, 0);
    CHECK(other_tok != NULL && other_tok != def_tok);
    CHECK(pNlsIsUserDefaultLocale(other_tok) == FALSE);
    CHECK(pNlsIsUserDefaultLocale(NULL) == FALSE);
    CHECK(pNlsIsUserDefaultLocale((const void *)(uintptr_t)0x1000) == FALSE);
    CHECK(GetLastError() == 0x3579u);

    /* 5. NlsWriteEtwEvent: RegHandle == 0 temp provider, explicit handle, negatives */
    EtwEventDesc desc;
    memset(&desc, 0, sizeof(desc));
    desc.id = 1;
    desc.level = 4;
    uint32_t payload = 1252u;
    EtwDataDesc data_desc;
    pNlsEventDataDescCreate(&data_desc, &payload, sizeof(payload));
    CHECK(data_desc.ptr == (uint64_t)(uintptr_t)&payload && data_desc.size == sizeof(payload));

    CHECK(pNlsWriteEtwEvent(0, &desc, 0, NULL) == ERROR_SUCCESS);
    CHECK(pNlsWriteEtwEvent(0, &desc, 1, &data_desc) == ERROR_SUCCESS);

    static const GUID nls_guid = {
        0x3aa52b8bu, 0x6357u, 0x4c18u, { 0xa9, 0x2e, 0xb5, 0x3f, 0xb1, 0x77, 0x85, 0x3b }
    };
    uint64_t reg_handle = 0;
    CHECK(pEventRegister(&nls_guid, NULL, NULL, &reg_handle) == ERROR_SUCCESS);
    CHECK(reg_handle != 0);
    CHECK(pNlsWriteEtwEvent(reg_handle, &desc, 1, &data_desc) == ERROR_SUCCESS);
    CHECK(pEventUnregister(reg_handle) == ERROR_SUCCESS);

    CHECK(pNlsWriteEtwEvent(0, NULL, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNlsWriteEtwEvent(0, &desc, 1, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNlsWriteEtwEvent(0, &desc, 129, &data_desc) == ERROR_INVALID_PARAMETER);
    CHECK(pNlsWriteEtwEvent(0xDEADBEEFull, &desc, 0, NULL) == ERROR_INVALID_HANDLE);

    puts("PASS zero_nls86");
    return 0;
}
