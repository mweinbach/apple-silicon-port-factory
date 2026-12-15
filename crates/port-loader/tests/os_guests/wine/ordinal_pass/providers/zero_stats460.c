// Dynamic Win64 guest test for win32u.dll!NtGdiGetStats (verified against
// Windows 7 RTM 6.1.7600.16385 win32k.sys 0x221060 and Windows 10 TH1/TH2
// 10.0.10240.18158 0x0b6c30 / 10.0.10586.1417 0x0b6770).
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>

#define BIND(mod, ret, name, ...)                                        \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define G_STATUS_SUCCESS          ((LONG)0x00000000L)
#define G_STATUS_NOT_IMPLEMENTED  ((LONG)0xC0000002L)
#define G_STATUS_ACCESS_VIOLATION ((LONG)0xC0000005L)
#define G_STATUS_ACCESS_DENIED    ((LONG)0xC0000022L)
#define G_STATUS_BUFFER_TOO_SMALL ((LONG)0xC0000023L)

#define G_FLG_POOL_ENABLE_TAGGING 0x00000400u
#define G_TEB_OFF_PEB             0x60u
#define G_PEB_OFF_NT_GLOBAL_FLAG  0xBCu

#define G_MAX_TYPE                31u
#define G_STATS_BYTES             0x7Cu

#define G_OBJECT_OWNER_PUBLIC     0
#define G_OBJECT_OWNER_ALL        1
#define G_OBJECT_OWNER_NONE       ((int)0x80000000u)
#define G_OBJECT_OWNER_CURRENT    ((int)0x80000002u)

#define G_OBJT_DC                 1u
#define G_OBJT_RGN                4u
#define G_OBJT_SURF               5u
#define G_OBJT_CLIENTOBJ          6u
#define G_OBJT_PAL                8u
#define G_OBJT_ICMLCS             9u
#define G_OBJT_LFONT              10u
#define G_OBJT_BRUSH              16u
#define G_OBJT_META               21u

#define G_NTGDI_OBJ_METAFILE      0x260000u
#define G_GDITAG_EMF              0x5845464Du

static BYTE *guest_peb(void) {
    BYTE *peb = NULL;
    memcpy(&peb, (const BYTE *)NtCurrentTeb() + G_TEB_OFF_PEB, sizeof(peb));
    return peb;
}

static uint32_t read_nt_global_flag(void) {
    uint32_t v = 0;
    memcpy(&v, guest_peb() + G_PEB_OFF_NT_GLOBAL_FLAG, sizeof(v));
    return v;
}

static void write_nt_global_flag(uint32_t v) {
    memcpy(guest_peb() + G_PEB_OFF_NT_GLOBAL_FLAG, &v, sizeof(v));
}

static void read_u32_array(const BYTE *src, uint32_t *dst, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        memcpy(&dst[i], src + i * 4, 4);
    }
}

static void write_u32_array(BYTE *dst, const uint32_t *src, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        memcpy(dst + i * 4, &src[i], 4);
    }
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(w32u && gdi && ntdll);

    BIND(w32u, LONG, NtGdiGetStats, HANDLE, int, int, void *, UINT);
    BIND(w32u, HANDLE, NtGdiCreateClientObj, DWORD);
    BIND(w32u, BOOL, NtGdiDeleteClientObj, HANDLE);
    BIND(w32u, HANDLE, NtGdiCreateServerMetaFile, DWORD, DWORD, const void *, DWORD, DWORD, DWORD);
    BIND(ntdll, ULONG, RtlGetNtGlobalFlags, void);
    BIND(gdi, HDC, CreateCompatibleDC, HDC);
    BIND(gdi, BOOL, DeleteDC, HDC);
    BIND(gdi, HBITMAP, CreateCompatibleBitmap, HDC, int, int);
    BIND(gdi, HBRUSH, CreateSolidBrush, COLORREF);
    BIND(gdi, HPEN, CreatePen, int, int, COLORREF);
    BIND(gdi, HRGN, CreateRectRgn, int, int, int, int);
    BIND(gdi, HPALETTE, CreatePalette, const LOGPALETTE *);
    BIND(gdi, HFONT, CreateFontIndirectW, const LOGFONTW *);
    BIND(gdi, HANDLE, CreateColorSpaceW, const void *);
    BIND(gdi, BOOL, DeleteColorSpace, HANDLE);
    BIND(gdi, BOOL, DeleteObject, HGDIOBJ);

    DWORD pid = GetCurrentProcessId();
    DWORD aligned_owner = pid & ~3u;
    HANDLE pid_with_low = (HANDLE)(ULONG_PTR)(pid | 3u);
    uint32_t saved_flags = read_nt_global_flag();

    // 1. Authority gate OFF (FLG_POOL_ENABLE_TAGGING cleared): check precedence & LastError.
    write_nt_global_flag(saved_flags & ~G_FLG_POOL_ENABLE_TAGGING);
    CHECK((pRtlGetNtGlobalFlags() & G_FLG_POOL_ENABLE_TAGGING) == 0);
    SetLastError(0x460u);

    CHECK(pNtGdiGetStats(pid_with_low, -1, G_OBJECT_OWNER_CURRENT, NULL, 0) == G_STATUS_NOT_IMPLEMENTED);
    CHECK(pNtGdiGetStats(pid_with_low, 5, G_OBJECT_OWNER_CURRENT, NULL, G_STATS_BYTES) == G_STATUS_NOT_IMPLEMENTED);
    CHECK(pNtGdiGetStats(pid_with_low, 0, G_OBJECT_OWNER_CURRENT, NULL, G_STATS_BYTES - 1) == G_STATUS_BUFFER_TOO_SMALL);
    CHECK(pNtGdiGetStats(pid_with_low, 0, G_OBJECT_OWNER_CURRENT, NULL, G_STATS_BYTES) == G_STATUS_ACCESS_DENIED);
    for (int idx = 1; idx <= 4; ++idx) {
        CHECK(pNtGdiGetStats(pid_with_low, idx, G_OBJECT_OWNER_CURRENT, NULL, 16) == G_STATUS_ACCESS_DENIED);
    }
    CHECK(GetLastError() == 0x460u);

    // 2. Authority gate ON (FLG_POOL_ENABLE_TAGGING set).
    write_nt_global_flag(saved_flags | G_FLG_POOL_ENABLE_TAGGING);
    CHECK((pRtlGetNtGlobalFlags() & G_FLG_POOL_ENABLE_TAGGING) != 0);
    SetLastError(0x461u);

    CHECK(pNtGdiGetStats(pid_with_low, -1, G_OBJECT_OWNER_CURRENT, NULL, G_STATS_BYTES) == G_STATUS_NOT_IMPLEMENTED);
    CHECK(pNtGdiGetStats(pid_with_low, 5, G_OBJECT_OWNER_CURRENT, NULL, G_STATS_BYTES) == G_STATUS_NOT_IMPLEMENTED);
    CHECK(pNtGdiGetStats(pid_with_low, 0, G_OBJECT_OWNER_CURRENT, NULL, G_STATS_BYTES - 1) == G_STATUS_BUFFER_TOO_SMALL);
    CHECK(pNtGdiGetStats(pid_with_low, 0, G_OBJECT_OWNER_CURRENT, NULL, G_STATS_BYTES) == G_STATUS_ACCESS_VIOLATION);

    // Selectors 1..=4: zero-length NULL passes, non-zero NULL fails, valid buffer untouched.
    BYTE sentinel[32];
    memset(sentinel, 0xA5, sizeof(sentinel));
    for (int idx = 1; idx <= 4; ++idx) {
        CHECK(pNtGdiGetStats(pid_with_low, idx, G_OBJECT_OWNER_CURRENT, NULL, 0) == G_STATUS_SUCCESS);
        CHECK(pNtGdiGetStats(pid_with_low, idx, G_OBJECT_OWNER_CURRENT, NULL, 4) == G_STATUS_ACCESS_VIOLATION);
        CHECK(pNtGdiGetStats(pid_with_low, idx, G_OBJECT_OWNER_CURRENT, sentinel, sizeof(sentinel)) == G_STATUS_SUCCESS);
        for (size_t i = 0; i < sizeof(sentinel); ++i) {
            CHECK(sentinel[i] == 0xA5);
        }
    }

    // Two-page RW + RO boundary check: spanning ProbeForWrite fails cleanly without mutating page 0.
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    memset(pages, 0x3C, 0x8000);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + 0x4000, 0x4000, PAGE_READONLY, &old_prot));
    CHECK(pNtGdiGetStats(pid_with_low, 0, G_OBJECT_OWNER_CURRENT, pages + 0x4000, G_STATS_BYTES) == G_STATUS_ACCESS_VIOLATION);
    CHECK(pNtGdiGetStats(pid_with_low, 0, G_OBJECT_OWNER_CURRENT, pages, 0x4080) == G_STATUS_ACCESS_VIOLATION);
    for (size_t i = 0; i < G_STATS_BYTES; ++i) {
        CHECK(pages[i] == 0x3C);
    }
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    // 3. Baseline snapshot into unaligned buffer (raw + 1) with guard bytes.
    BYTE raw[140];
    memset(raw, 0x5A, sizeof(raw));
    memset(raw + 1, 0, G_STATS_BYTES);
    CHECK(pNtGdiGetStats(pid_with_low, 0, G_OBJECT_OWNER_CURRENT, raw + 1, G_STATS_BYTES) == G_STATUS_SUCCESS);
    CHECK(raw[0] == 0x5A);
    for (size_t i = 1 + G_STATS_BYTES; i < sizeof(raw); ++i) {
        CHECK(raw[i] == 0x5A);
    }
    uint32_t baseline[G_MAX_TYPE];
    read_u32_array(raw + 1, baseline, G_MAX_TYPE);

    // 4. Create live GDI objects across all tracked _ENTRY.Objt classes.
    HDC dc = pCreateCompatibleDC(NULL);
    CHECK(dc != NULL);
    HRGN rgn = pCreateRectRgn(0, 0, 8, 8);
    CHECK(rgn != NULL);
    HBITMAP bmp = pCreateCompatibleBitmap(dc, 4, 4);
    CHECK(bmp != NULL);
    HANDLE client_obj = pNtGdiCreateClientObj(G_NTGDI_OBJ_METAFILE);
    CHECK(client_obj != NULL);

    LOGPALETTE lp;
    memset(&lp, 0, sizeof(lp));
    lp.palVersion = 0x0300;
    lp.palNumEntries = 1;
    HPALETTE pal = pCreatePalette(&lp);
    CHECK(pal != NULL);

    BYTE lcs[588];
    memset(lcs, 0, sizeof(lcs));
    uint32_t lcs_hdr[5] = { 0x50534F43u, 0x0400u, 588u, 0x73524742u, 4u };
    memcpy(lcs, lcs_hdr, sizeof(lcs_hdr));
    HANDLE cs = pCreateColorSpaceW(lcs);
    CHECK(cs != NULL);

    LOGFONTW lf;
    memset(&lf, 0, sizeof(lf));
    lf.lfHeight = -12;
    HFONT font = pCreateFontIndirectW(&lf);
    CHECK(font != NULL);

    HBRUSH brush = pCreateSolidBrush(0x00112233u);
    CHECK(brush != NULL);
    HPEN pen = pCreatePen(0, 1, 0x00445566u);
    CHECK(pen != NULL);

    static const BYTE meta_bytes[4] = { 1, 2, 3, 4 };
    HANDLE server_meta = pNtGdiCreateServerMetaFile(G_GDITAG_EMF, sizeof(meta_bytes), meta_bytes, 1, 1, 1);
    CHECK(server_meta != NULL);

    // 5. Additive increment into pre-seeded unaligned buffer.
    uint32_t seeds[G_MAX_TYPE];
    for (size_t i = 0; i < G_MAX_TYPE; ++i) {
        seeds[i] = 100u + (uint32_t)i;
    }
    memset(raw, 0x5A, sizeof(raw));
    write_u32_array(raw + 1, seeds, G_MAX_TYPE);
    CHECK(pNtGdiGetStats(pid_with_low, 0, G_OBJECT_OWNER_CURRENT, raw + 1, G_STATS_BYTES) == G_STATUS_SUCCESS);
    CHECK(raw[0] == 0x5A);
    for (size_t i = 1 + G_STATS_BYTES; i < sizeof(raw); ++i) {
        CHECK(raw[i] == 0x5A);
    }

    uint32_t seeded_out[G_MAX_TYPE];
    read_u32_array(raw + 1, seeded_out, G_MAX_TYPE);

    uint32_t expected[G_MAX_TYPE];
    memcpy(expected, baseline, sizeof(expected));
    expected[G_OBJT_DC] += 1u;
    expected[G_OBJT_RGN] += 1u;
    expected[G_OBJT_SURF] += 1u;
    expected[G_OBJT_CLIENTOBJ] += 1u;
    expected[G_OBJT_PAL] += 1u;
    expected[G_OBJT_ICMLCS] += 1u;
    expected[G_OBJT_LFONT] += 1u;
    expected[G_OBJT_BRUSH] += 2u;
    expected[G_OBJT_META] += 1u;
    for (size_t i = 0; i < G_MAX_TYPE; ++i) {
        CHECK(seeded_out[i] == seeds[i] + expected[i]);
    }

    // 6. Direct aligned PID in iPidType matches current process.
    uint32_t direct_out[G_MAX_TYPE];
    memset(direct_out, 0, sizeof(direct_out));
    CHECK(pNtGdiGetStats(NULL, 0, (int)aligned_owner, direct_out, G_STATS_BYTES) == G_STATUS_SUCCESS);
    CHECK(memcmp(direct_out, expected, sizeof(expected)) == 0);

    // 7. Public stock objects via OBJECT_OWNER_PUBLIC (0) and hProcess=1 under OBJECT_OWNER_CURRENT.
    uint32_t pub_expected[G_MAX_TYPE];
    memset(pub_expected, 0, sizeof(pub_expected));
    pub_expected[G_OBJT_SURF] = 1u;
    pub_expected[G_OBJT_PAL] = 1u;
    pub_expected[G_OBJT_ICMLCS] = 1u;
    pub_expected[G_OBJT_LFONT] = 7u;
    pub_expected[G_OBJT_BRUSH] = 11u;

    uint32_t pub_out[G_MAX_TYPE];
    memset(pub_out, 0, sizeof(pub_out));
    CHECK(pNtGdiGetStats(NULL, 0, G_OBJECT_OWNER_PUBLIC, pub_out, G_STATS_BYTES) == G_STATUS_SUCCESS);
    CHECK(memcmp(pub_out, pub_expected, sizeof(pub_expected)) == 0);

    memset(pub_out, 0, sizeof(pub_out));
    CHECK(pNtGdiGetStats((HANDLE)(ULONG_PTR)1u, 0, G_OBJECT_OWNER_CURRENT, pub_out, G_STATS_BYTES) == G_STATUS_SUCCESS);
    CHECK(memcmp(pub_out, pub_expected, sizeof(pub_expected)) == 0);

    // 8. OBJECT_OWNER_ALL (1) returns current + public.
    uint32_t all_out[G_MAX_TYPE];
    memset(all_out, 0, sizeof(all_out));
    CHECK(pNtGdiGetStats(NULL, 0, G_OBJECT_OWNER_ALL, all_out, G_STATS_BYTES) == G_STATUS_SUCCESS);
    for (size_t i = 0; i < G_MAX_TYPE; ++i) {
        CHECK(all_out[i] == expected[i] + pub_expected[i]);
    }

    // 9. Foreign PID, OBJECT_OWNER_NONE, and odd non-1 iPidType produce zero increments.
    uint32_t empty[G_MAX_TYPE];
    uint32_t zeros[G_MAX_TYPE];
    memset(zeros, 0, sizeof(zeros));
    HANDLE foreign_pid = (HANDLE)(ULONG_PTR)(aligned_owner + 4u);

    memset(empty, 0, sizeof(empty));
    CHECK(pNtGdiGetStats(foreign_pid, 0, G_OBJECT_OWNER_CURRENT, empty, G_STATS_BYTES) == G_STATUS_SUCCESS);
    CHECK(memcmp(empty, zeros, sizeof(zeros)) == 0);

    memset(empty, 0, sizeof(empty));
    CHECK(pNtGdiGetStats(NULL, 0, G_OBJECT_OWNER_NONE, empty, G_STATS_BYTES) == G_STATUS_SUCCESS);
    CHECK(memcmp(empty, zeros, sizeof(zeros)) == 0);

    memset(empty, 0, sizeof(empty));
    CHECK(pNtGdiGetStats(NULL, 0, (int)(aligned_owner | 1u), empty, G_STATS_BYTES) == G_STATUS_SUCCESS);
    CHECK(memcmp(empty, zeros, sizeof(zeros)) == 0);

    // 10. Cleanup and verify return to exact baseline.
    CHECK(pDeleteObject((HGDIOBJ)server_meta));
    CHECK(pDeleteObject(pen));
    CHECK(pDeleteObject(brush));
    CHECK(pDeleteObject(font));
    CHECK(pDeleteColorSpace(cs));
    CHECK(pDeleteObject(pal));
    CHECK(pNtGdiDeleteClientObj(client_obj));
    CHECK(pDeleteObject(bmp));
    CHECK(pDeleteObject(rgn));
    CHECK(pDeleteDC(dc));

    uint32_t final_out[G_MAX_TYPE];
    memset(final_out, 0, sizeof(final_out));
    CHECK(pNtGdiGetStats(pid_with_low, 0, G_OBJECT_OWNER_CURRENT, final_out, G_STATS_BYTES) == G_STATUS_SUCCESS);
    CHECK(memcmp(final_out, baseline, sizeof(baseline)) == 0);

    CHECK(GetLastError() == 0x461u);
    write_nt_global_flag(saved_flags);

    puts("PASS zero_stats460");
    return 0;
}
