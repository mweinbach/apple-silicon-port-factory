#include "check.h"

// Retail AMD64 ntdll.dll 10.0.26100 RVA 0xe6ec0 (CsrClientCallServer) and
// kernelbase.dll RVAs 0x10ec20/0x10ec4c (SetProcessShutdownParameters) and
// 0x162e70 (GetProcessShutdownParameters):
//   - 0x40-byte CSR_API_MSG header + 8-byte shutdown parameter payload (0x48).
//   - +0x00 u16 DataLength = 0x20 (0x18 + 8), +0x02 u16 TotalLength = 0x48.
//   - +0x28 ptr CaptureBuffer = NULL, +0x30 u32 ApiNumber (0x1000c set /
//     0x1000d get), +0x34 LONG ReturnValue, +0x40 DWORD Level, +0x44 DWORD Flags.
//   - Transport-only PORT_MESSAGE / reserved fields (+0x04..+0x27, +0x38..+0x3f)
//     are intentionally not asserted.
typedef LONG (WINAPI *CsrCall)(void *, void *, ULONG, ULONG);

#define API_SET_SHUTDOWN        0x0001000cu
#define API_GET_SHUTDOWN        0x0001000du
#define API_UPDATE_NLS          0x0001001cu
#define CSR_HEADER_LEN          0x40u
#define CSR_DATA_LEN            0x08u
#define CSR_PACKET_LEN          (CSR_HEADER_LEN + CSR_DATA_LEN)
#define CSR_PORT_DATA_LEN       0x20u
#define CSR_PORT_TOTAL_LEN      0x48u
#define CSR_SHUTDOWN_NORETRY    0x00000001u
#define CSR_PAGE_STRIDE         0x4000u

#define ST_SUCCESS              ((LONG)0x00000000u)
#define ST_INFO_LENGTH_MISMATCH ((LONG)0xc0000004u)
#define ST_ACCESS_VIOLATION     ((LONG)0xc0000005u)
#define ST_SYSTEM_SHUTDOWN      ((LONG)0xc00002ebu)
#define ST_NOT_SUPPORTED        ((LONG)0xc00000bbu)

static uint32_t rd16(const BYTE *p) {
    uint16_t v;
    memcpy(&v, p, sizeof v);
    return v;
}

static uint32_t rd32(const BYTE *p) {
    uint32_t v;
    memcpy(&v, p, sizeof v);
    return v;
}

static uint64_t rd64(const BYTE *p) {
    uint64_t v;
    memcpy(&v, p, sizeof v);
    return v;
}

static LONG rdi32(const BYTE *p) {
    LONG v;
    memcpy(&v, p, sizeof v);
    return v;
}

static void wr32(BYTE *p, uint32_t v) {
    memcpy(p, &v, sizeof v);
}

static int check_header(const BYTE *msg, ULONG expected_api, LONG expected_status) {
    return rd16(msg + 0x00) == CSR_PORT_DATA_LEN &&
           rd16(msg + 0x02) == CSR_PORT_TOTAL_LEN &&
           rd64(msg + 0x28) == 0u &&
           rd32(msg + 0x30) == expected_api &&
           rdi32(msg + 0x34) == expected_status;
}

static int check_state(DWORD expected_level, DWORD expected_flags) {
    DWORD level = 0xdeadbeefu;
    DWORD flags = 0xdeadbeefu;
    return GetProcessShutdownParameters(&level, &flags) != FALSE &&
           level == expected_level &&
           flags == expected_flags;
}

static int all_bytes(const BYTE *p, size_t len, BYTE value) {
    for (size_t i = 0; i < len; ++i) {
        if (p[i] != value) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt != NULL);
    CsrCall csr_call = (CsrCall)(void *)GetProcAddress(nt, "CsrClientCallServer");
    CHECK(csr_call != NULL);

    DWORD orig_level = 0u;
    DWORD orig_flags = 0u;
    CHECK(GetProcessShutdownParameters(&orig_level, &orig_flags) != FALSE);
    CHECK((orig_flags & ~CSR_SHUTDOWN_NORETRY) == 0u);

    // 1. Aligned GET cross-checks against initial GetProcessShutdownParameters.
    BYTE aligned[CSR_PACKET_LEN];
    memset(aligned, 0xa5, sizeof aligned);
    SetLastError(536u);
    CHECK(csr_call(aligned, NULL, API_GET_SHUTDOWN, CSR_DATA_LEN) == ST_SUCCESS);
    CHECK(GetLastError() == 536u);
    CHECK(check_header(aligned, API_GET_SHUTDOWN, ST_SUCCESS));
    CHECK(rd32(aligned + 0x40) == orig_level && rd32(aligned + 0x44) == orig_flags);

    // 2. SetProcessShutdownParameters -> CsrClientCallServer GET cross-check.
    DWORD level1 = (orig_level == 0x150u) ? 0x240u : 0x150u;
    DWORD flags1 = orig_flags ^ CSR_SHUTDOWN_NORETRY;
    CHECK(SetProcessShutdownParameters(level1, flags1) != FALSE);
    memset(aligned, 0x5a, sizeof aligned);
    SetLastError(537u);
    CHECK(csr_call(aligned, NULL, API_GET_SHUTDOWN, CSR_DATA_LEN) == ST_SUCCESS);
    CHECK(GetLastError() == 537u);
    CHECK(check_header(aligned, API_GET_SHUTDOWN, ST_SUCCESS));
    CHECK(rd32(aligned + 0x40) == level1 && rd32(aligned + 0x44) == flags1);

    // 3. Unaligned packet SET/GET cross-check across valid range boundaries.
    BYTE raw[CSR_PACKET_LEN + 2];
    BYTE *unaligned = raw + 1;
    const DWORD valid_cases[][2] = {
        { 0x321u, CSR_SHUTDOWN_NORETRY },
        { 0x000u, 0u },
        { 0x4ffu, CSR_SHUTDOWN_NORETRY },
        { 0x500u, 0u },
        { 0xffffffffu, CSR_SHUTDOWN_NORETRY },
        { 0x222u, CSR_SHUTDOWN_NORETRY },
    };
    for (size_t i = 0; i < sizeof(valid_cases) / sizeof(valid_cases[0]); ++i) {
        DWORD lv = valid_cases[i][0];
        DWORD fl = valid_cases[i][1];
        memset(raw, 0x5a, sizeof raw);
        wr32(unaligned + 0x40, lv);
        wr32(unaligned + 0x44, fl);
        SetLastError(538u);
        CHECK(csr_call(unaligned, NULL, API_SET_SHUTDOWN, CSR_DATA_LEN) == ST_SUCCESS);
        CHECK(GetLastError() == 538u);
        CHECK(check_header(unaligned, API_SET_SHUTDOWN, ST_SUCCESS));
        CHECK(rd32(unaligned + 0x40) == lv && rd32(unaligned + 0x44) == fl);
        CHECK(raw[0] == 0x5a && raw[CSR_PACKET_LEN + 1] == 0x5a);
        CHECK(check_state(lv, fl));

        memset(raw, 0xa5, sizeof raw);
        SetLastError(539u);
        CHECK(csr_call(unaligned, NULL, API_GET_SHUTDOWN | 0x10000000u, CSR_DATA_LEN) == ST_SUCCESS);
        CHECK(GetLastError() == 539u);
        CHECK(check_header(unaligned, API_GET_SHUTDOWN, ST_SUCCESS));
        CHECK(rd32(unaligned + 0x40) == lv && rd32(unaligned + 0x44) == fl);
        CHECK(raw[0] == 0xa5 && raw[CSR_PACKET_LEN + 1] == 0xa5);
    }

    // Current state is now (0x222, SHUTDOWN_NORETRY).
    const DWORD cur_level = 0x222u;
    const DWORD cur_flags = CSR_SHUTDOWN_NORETRY;

    // 4. BaseSrv 26100.268 RVA 6770 checks only the flag word.
    const DWORD invalid_cases[][2] = {
        { 0x100u, 0x00000002u },
        { 0x100u, 0x00000003u },
        { 0x000u, 0x80000000u },
    };
    for (size_t i = 0; i < sizeof(invalid_cases) / sizeof(invalid_cases[0]); ++i) {
        memset(raw, 0xc3, sizeof raw);
        wr32(unaligned + 0x40, invalid_cases[i][0]);
        wr32(unaligned + 0x44, invalid_cases[i][1]);
        SetLastError(540u);
        CHECK(csr_call(unaligned, NULL, API_SET_SHUTDOWN, CSR_DATA_LEN) == ST_SYSTEM_SHUTDOWN);
        CHECK(GetLastError() == 540u);
        CHECK(check_header(unaligned, API_SET_SHUTDOWN, ST_SYSTEM_SHUTDOWN));
        CHECK(raw[0] == 0xc3 && raw[CSR_PACKET_LEN + 1] == 0xc3);
        CHECK(check_state(cur_level, cur_flags));
    }
    SetLastError(0u);
    CHECK(SetProcessShutdownParameters(0x100u, 2u) == FALSE &&
          GetLastError() == ERROR_SYSTEM_SHUTDOWN);
    CHECK(check_state(cur_level, cur_flags));

    // 5. NULL message pointer fails without state mutation.
    SetLastError(541u);
    CHECK(csr_call(NULL, NULL, API_GET_SHUTDOWN, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(csr_call(NULL, NULL, API_SET_SHUTDOWN, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(csr_call(NULL, NULL, 0x10000u, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(csr_call(NULL, NULL, API_SET_SHUTDOWN, 4u) == ST_ACCESS_VIOLATION);
    CHECK(GetLastError() == 541u);
    CHECK(check_state(cur_level, cur_flags));

    // 6. Bad data_length values (short, long, negative-signed) fail without state mutation.
    const ULONG bad_lengths[] = { 0u, 4u, 7u, 9u, 0x10u, 0xfffffff8u, 0xffffffffu };
    for (size_t i = 0; i < sizeof(bad_lengths) / sizeof(bad_lengths[0]); ++i) {
        memset(raw, 0x3c, sizeof raw);
        wr32(unaligned + 0x40, 0x111u);
        wr32(unaligned + 0x44, 0u);
        SetLastError(542u);
        CHECK(csr_call(unaligned, NULL, API_SET_SHUTDOWN, bad_lengths[i]) == ST_INFO_LENGTH_MISMATCH);
        CHECK(rdi32(unaligned + 0x34) == ST_INFO_LENGTH_MISMATCH);
        CHECK(GetLastError() == 542u);
        CHECK(raw[0] == 0x3c && raw[CSR_PACKET_LEN + 1] == 0x3c);
        CHECK(check_state(cur_level, cur_flags));

        memset(raw, 0x3c, sizeof raw);
        CHECK(csr_call(unaligned, NULL, API_GET_SHUTDOWN, bad_lengths[i]) == ST_INFO_LENGTH_MISMATCH);
        CHECK(rdi32(unaligned + 0x34) == ST_INFO_LENGTH_MISMATCH);
        CHECK(rd32(unaligned + 0x40) == 0x3c3c3c3cu && rd32(unaligned + 0x44) == 0x3c3c3c3cu);
        CHECK(raw[0] == 0x3c && raw[CSR_PACKET_LEN + 1] == 0x3c);
    }

    // 7. Non-NULL capture buffer fails without touching capture or state.
    BYTE dummy_capture[64];
    memset(dummy_capture, 0x77, sizeof dummy_capture);
    memset(raw, 0x69, sizeof raw);
    wr32(unaligned + 0x40, 0x123u);
    wr32(unaligned + 0x44, 0u);
    SetLastError(543u);
    CHECK(csr_call(unaligned, dummy_capture, API_SET_SHUTDOWN, CSR_DATA_LEN) == ST_NOT_SUPPORTED);
    CHECK(rdi32(unaligned + 0x34) == ST_NOT_SUPPORTED);
    CHECK(all_bytes(dummy_capture, sizeof dummy_capture, 0x77));
    CHECK(csr_call(unaligned, (void *)(uintptr_t)0x1000, API_GET_SHUTDOWN, CSR_DATA_LEN) ==
          ST_NOT_SUPPORTED);
    CHECK(rdi32(unaligned + 0x34) == ST_NOT_SUPPORTED);
    CHECK(GetLastError() == 543u);
    CHECK(raw[0] == 0x69 && raw[CSR_PACKET_LEN + 1] == 0x69);
    CHECK(check_state(cur_level, cur_flags));

    // 8. Unknown API numbers fail without state mutation.
    const ULONG unknown_apis[] = { 0u, 0x10000u, 0x1000bu, 0x1000eu, 0x20000u, 0xffffffffu };
    for (size_t i = 0; i < sizeof(unknown_apis) / sizeof(unknown_apis[0]); ++i) {
        memset(raw, 0x96, sizeof raw);
        wr32(unaligned + 0x40, 0x144u);
        wr32(unaligned + 0x44, 0u);
        SetLastError(544u);
        CHECK(csr_call(unaligned, NULL, unknown_apis[i], CSR_DATA_LEN) == ST_NOT_SUPPORTED);
        CHECK(rdi32(unaligned + 0x34) == ST_NOT_SUPPORTED);
        CHECK(GetLastError() == 544u);
        CHECK(raw[0] == 0x96 && raw[CSR_PACKET_LEN + 1] == 0x96);
        CHECK(check_state(cur_level, cur_flags));
    }

    // 9. Guarded message tail (0x4000-byte stride PAGE_NOACCESS) and PAGE_READONLY.
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, CSR_PAGE_STRIDE * 2u,
                                       MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pages + CSR_PAGE_STRIDE, CSR_PAGE_STRIDE,
                         PAGE_NOACCESS, &old_prot) != FALSE);

    // 9a. Exact 0x48-byte message flush against PAGE_NOACCESS succeeds.
    BYTE *flush = pages + CSR_PAGE_STRIDE - CSR_PACKET_LEN;
    memset(flush, 0x44, CSR_PACKET_LEN);
    wr32(flush + 0x40, 0x333u);
    wr32(flush + 0x44, 0u);
    SetLastError(545u);
    CHECK(csr_call(flush, NULL, API_SET_SHUTDOWN, CSR_DATA_LEN) == ST_SUCCESS);
    CHECK(GetLastError() == 545u);
    CHECK(check_header(flush, API_SET_SHUTDOWN, ST_SUCCESS));
    CHECK(check_state(0x333u, 0u));

    memset(flush, 0x44, CSR_PACKET_LEN);
    CHECK(csr_call(flush, NULL, API_GET_SHUTDOWN, CSR_DATA_LEN) == ST_SUCCESS);
    CHECK(check_header(flush, API_GET_SHUTDOWN, ST_SUCCESS));
    CHECK(rd32(flush + 0x40) == 0x333u && rd32(flush + 0x44) == 0u);

    // 9b. Last byte of payload (+0x47) in PAGE_NOACCESS fails without state mutation.
    BYTE *tail1 = pages + CSR_PAGE_STRIDE - (CSR_PACKET_LEN - 1u);
    memset(tail1, 0xee, CSR_PACKET_LEN - 1u);
    wr32(tail1 + 0x40, 0x111u);
    SetLastError(546u);
    CHECK(csr_call(tail1, NULL, API_SET_SHUTDOWN, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(csr_call(tail1, NULL, API_GET_SHUTDOWN, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(GetLastError() == 546u);
    CHECK(all_bytes(tail1, CSR_HEADER_LEN, 0xee));
    CHECK(check_state(0x333u, 0u));

    // 9c. Entire 8-byte payload (+0x40..+0x47) in PAGE_NOACCESS fails cleanly.
    BYTE *tail_payload = pages + CSR_PAGE_STRIDE - CSR_HEADER_LEN;
    memset(tail_payload, 0xdd, CSR_HEADER_LEN);
    CHECK(csr_call(tail_payload, NULL, API_SET_SHUTDOWN, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(csr_call(tail_payload, NULL, API_GET_SHUTDOWN, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(all_bytes(tail_payload, CSR_HEADER_LEN, 0xdd));
    CHECK(check_state(0x333u, 0u));

    // 9d. Header tail (+0x38..+0x3f) in PAGE_NOACCESS fails even on unknown API.
    BYTE *tail_hdr = pages + CSR_PAGE_STRIDE - 0x38u;
    memset(tail_hdr, 0xcc, 0x38u);
    CHECK(csr_call(tail_hdr, NULL, API_SET_SHUTDOWN, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(csr_call(tail_hdr, NULL, API_GET_SHUTDOWN, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(csr_call(tail_hdr, NULL, 0x10000u, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(all_bytes(tail_hdr, 0x38u, 0xcc));
    CHECK(check_state(0x333u, 0u));

    // 9e. Wholly PAGE_NOACCESS message fails cleanly.
    CHECK(csr_call(pages + CSR_PAGE_STRIDE, NULL, API_GET_SHUTDOWN, CSR_DATA_LEN) ==
          ST_ACCESS_VIOLATION);
    CHECK(csr_call(pages + CSR_PAGE_STRIDE, NULL, API_SET_SHUTDOWN, CSR_DATA_LEN) ==
          ST_ACCESS_VIOLATION);
    CHECK(check_state(0x333u, 0u));

    // 9f. PAGE_READONLY message cannot be written and must not mutate state.
    memset(pages, 0x11, CSR_PACKET_LEN);
    wr32(pages + 0x40, 0x144u);
    wr32(pages + 0x44, CSR_SHUTDOWN_NORETRY);
    CHECK(VirtualProtect(pages, CSR_PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);
    CHECK(csr_call(pages, NULL, API_SET_SHUTDOWN, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(csr_call(pages, NULL, API_GET_SHUTDOWN, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(csr_call(pages, NULL, 0x10000u, CSR_DATA_LEN) == ST_ACCESS_VIOLATION);
    CHECK(check_state(0x333u, 0u));

    // BaseSrvNlsUpdateCacheCount takes four reserved bytes, not eight.
    typedef ULONG (WINAPI *CacheCount)(void);
    CacheCount count = (CacheCount)(void *)GetProcAddress(
        LoadLibraryW(L"kernelbase.dll"), "NlsGetCacheUpdateCount");
    CHECK(count != NULL);
    ULONG before = count();
    CHECK(csr_call(pages, NULL, API_UPDATE_NLS, 4) == ST_ACCESS_VIOLATION);
    CHECK(csr_call(unaligned, NULL, API_UPDATE_NLS, 8) == ST_INFO_LENGTH_MISMATCH);
    CHECK(count() == before);
    memset(raw, 0, sizeof raw);
    CHECK(csr_call(unaligned, NULL, API_UPDATE_NLS, 4) == ST_SUCCESS);
    CHECK(rd16(unaligned) == 0x1c && rd16(unaligned + 2) == 0x44);
    CHECK(rd32(unaligned + 0x30) == API_UPDATE_NLS && rdi32(unaligned + 0x34) == ST_SUCCESS);
    CHECK(count() == before + 1 && check_state(0x333u, 0u));
    CHECK(VirtualFree(pages, 0, MEM_RELEASE) != FALSE);

    // 10. Restore original shutdown parameters and verify via both APIs.
    memset(raw, 0x2b, sizeof raw);
    wr32(unaligned + 0x40, orig_level);
    wr32(unaligned + 0x44, orig_flags);
    CHECK(csr_call(unaligned, NULL, API_SET_SHUTDOWN, CSR_DATA_LEN) == ST_SUCCESS);
    CHECK(check_header(unaligned, API_SET_SHUTDOWN, ST_SUCCESS));
    CHECK(raw[0] == 0x2b && raw[CSR_PACKET_LEN + 1] == 0x2b);
    CHECK(check_state(orig_level, orig_flags));

    memset(raw, 0x7e, sizeof raw);
    CHECK(csr_call(unaligned, NULL, API_GET_SHUTDOWN, CSR_DATA_LEN) == ST_SUCCESS);
    CHECK(check_header(unaligned, API_GET_SHUTDOWN, ST_SUCCESS));
    CHECK(rd32(unaligned + 0x40) == orig_level && rd32(unaligned + 0x44) == orig_flags);
    CHECK(raw[0] == 0x7e && raw[CSR_PACKET_LEN + 1] == 0x7e);

    puts("PASS zero_csr536");
    return 0;
}
