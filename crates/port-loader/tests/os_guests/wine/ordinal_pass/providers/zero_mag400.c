// Verified Win64 dynamic guest test for ordinal-only user32.dll magnification
// input-transform wrappers (retail Windows 11 26100.712 user32.dll):
// - #2001 (RVA 0x663e0): 40-byte wrapper -> NtUserMagSetContextInformation(NULL, 4, buf+4, 36)
// - #2002 (RVA 0x62880): 40-byte wrapper -> NtUserMagGetContextInformation(NULL, 4, buf+4, &36)
// Cross-checked against live win32u!NtUserMagControl / NtUserMagSet/GetContextInformation
// state with unaligned, cross-thread, and protected guest memory coverage.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#ifndef ERROR_NOT_READY
#define ERROR_NOT_READY 21u
#endif
#ifndef ERROR_GEN_FAILURE
#define ERROR_GEN_FAILURE 31u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif

#define MAG_CTRL_INIT            0u
#define MAG_CTRL_UNINIT          1u
#define MAG_INFO_INPUT_TRANSFORM 4u
#define MAG_WRAPPER_SIZE         40u
#define MAG_RAW_SIZE             36u

typedef BOOL    (WINAPI *Ord2001Fn)(const void *);
typedef BOOL    (WINAPI *Ord2002Fn)(void *);
typedef BOOL    (WINAPI *MagControlFn)(UINT, HWND);
typedef BOOL    (WINAPI *MagSetCtxInfoFn)(HWND, UINT, const void *, UINT);
typedef BOOL    (WINAPI *MagGetCtxInfoFn)(HWND, UINT, void *, UINT *);
typedef HRESULT (WINAPI *DwmIsCompEnabledFn)(BOOL *);

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static int32_t rd_i32(const unsigned char *p, size_t off) {
    int32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_rect(unsigned char *p, size_t off, int32_t l, int32_t t, int32_t r, int32_t b) {
    wr_i32(p, off + 0, l);
    wr_i32(p, off + 4, t);
    wr_i32(p, off + 8, r);
    wr_i32(p, off + 12, b);
}

static int eq_rect(const unsigned char *p, size_t off, int32_t l, int32_t t, int32_t r, int32_t b) {
    return rd_i32(p, off + 0) == l && rd_i32(p, off + 4) == t &&
           rd_i32(p, off + 8) == r && rd_i32(p, off + 12) == b;
}

static void fill_wrap(unsigned char *p, uint32_t cb,
                      int32_t sl, int32_t st, int32_t sr, int32_t sb,
                      int32_t dl, int32_t dt, int32_t dr, int32_t db,
                      uint32_t op) {
    wr_u32(p, 0, cb);
    wr_rect(p, 4, sl, st, sr, sb);
    wr_rect(p, 20, dl, dt, dr, db);
    wr_u32(p, 36, op);
}

typedef struct {
    MagControlFn ctrl;
    Ord2001Fn    set_wrap;
    Ord2002Fn    get_wrap;
    int          ok;
} RivalArgs;

static DWORD WINAPI rival_worker(LPVOID arg) {
    RivalArgs *r = (RivalArgs *)arg;
    r->ok = 0;
    if (!r->ctrl(MAG_CTRL_INIT, NULL)) return 1;

    unsigned char buf[MAG_WRAPPER_SIZE];
    memset(buf, 0xEE, sizeof(buf));
    wr_u32(buf, 0, MAG_WRAPPER_SIZE);
    if (!r->get_wrap(buf) || rd_u32(buf, 0) != MAG_WRAPPER_SIZE ||
        !eq_rect(buf, 4, 16, 24, 336, 264) ||
        !eq_rect(buf, 20, 32, 48, 672, 528) ||
        rd_u32(buf, 36) != 0u) {
        r->ctrl(MAG_CTRL_UNINIT, NULL);
        return 2;
    }

    // Rival thread cannot revoke owner's input transform.
    fill_wrap(buf, MAG_WRAPPER_SIZE, 0, 0, 0, 0, 0, 0, 0, 0, 3u);
    SetLastError(0);
    if (r->set_wrap(buf) || GetLastError() != ERROR_GEN_FAILURE) {
        r->ctrl(MAG_CTRL_UNINIT, NULL);
        return 3;
    }

    if (!r->ctrl(MAG_CTRL_UNINIT, NULL)) return 4;
    r->ok = 1;
    return 0;
}

int main(void) {
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE dwm  = LoadLibraryA("dwmapi.dll");
    CHECK(u32 && w32u && dwm);
    CHECK(is_port_builtin(u32) && is_port_builtin(w32u) && is_port_builtin(dwm));

    // Strictly ordinal-only exports in user32.dll.
    BIND_ORD(u32, 2001, pOrd2001, Ord2001Fn);
    BIND_ORD(u32, 2002, pOrd2002, Ord2002Fn);
    CHECK(!GetProcAddress(u32, "#2001"));
    CHECK(!GetProcAddress(u32, "#2002"));

    BIND(w32u, NtUserMagControl, MagControlFn);
    BIND(w32u, NtUserMagSetContextInformation, MagSetCtxInfoFn);
    BIND(w32u, NtUserMagGetContextInformation, MagGetCtxInfoFn);
    BIND(dwm,  DwmIsCompositionEnabled, DwmIsCompEnabledFn);

    BOOL dwm_on = FALSE;
    CHECK(pDwmIsCompositionEnabled(&dwm_on) == S_OK && dwm_on);

    // ------------------------------------------------------------------
    // 1. Pre-init parameter checks (NULL, bad cbSize, uninitialized ctx)
    // ------------------------------------------------------------------
    unsigned char in_guard[42], out_guard[42];
    memset(in_guard, 0xA5, sizeof(in_guard));
    memset(out_guard, 0x5A, sizeof(out_guard));

    SetLastError(0);
    CHECK(!pOrd2001(NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!pOrd2002(NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    static const uint32_t bad_sizes[4] = { 0u, 36u, 39u, 41u };
    for (size_t i = 0; i < 4; ++i) {
        fill_wrap(in_guard + 1, bad_sizes[i], 0, 0, 400, 300, 0, 0, 800, 600, 0u);
        SetLastError(0);
        CHECK(!pOrd2001(in_guard + 1));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        memset(out_guard + 1, 0xCC, MAG_WRAPPER_SIZE);
        wr_u32(out_guard + 1, 0, bad_sizes[i]);
        SetLastError(0);
        CHECK(!pOrd2002(out_guard + 1));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(out_guard[5] == 0xCC && out_guard[40] == 0xCC);
    }

    // Valid 40-byte wrapper before NtUserMagControl(INIT) -> ERROR_NOT_READY.
    fill_wrap(in_guard + 1, MAG_WRAPPER_SIZE, 0, 0, 400, 300, 0, 0, 800, 600, 0u);
    SetLastError(0);
    CHECK(!pOrd2001(in_guard + 1));
    CHECK(GetLastError() == ERROR_NOT_READY);

    memset(out_guard + 1, 0xCC, MAG_WRAPPER_SIZE);
    wr_u32(out_guard + 1, 0, MAG_WRAPPER_SIZE);
    SetLastError(0);
    CHECK(!pOrd2002(out_guard + 1));
    CHECK(GetLastError() == ERROR_NOT_READY);

    // ------------------------------------------------------------------
    // 2. Live state lifecycle, unaligned I/O, and win32u cross-checks
    // ------------------------------------------------------------------
    CHECK(pNtUserMagControl(MAG_CTRL_INIT, NULL));

    // Before install, #2002 returns ERROR_GEN_FAILURE and leaves payload untouched.
    memset(out_guard + 1, 0xDD, MAG_WRAPPER_SIZE);
    wr_u32(out_guard + 1, 0, MAG_WRAPPER_SIZE);
    SetLastError(0);
    CHECK(!pOrd2002(out_guard + 1));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);
    CHECK(out_guard[5] == 0xDD && out_guard[40] == 0xDD);

    // Install (op=0) via #2001 using unaligned buffer; preserves LastError.
    fill_wrap(in_guard + 1, MAG_WRAPPER_SIZE, 0, 0, 400, 300, 0, 0, 800, 600, 0u);
    SetLastError(0x40020001u);
    CHECK(pOrd2001(in_guard + 1));
    CHECK(GetLastError() == 0x40020001u);
    CHECK(in_guard[0] == 0xA5 && in_guard[41] == 0xA5);

    // Read back via #2002 (unaligned); verifies cbSize preserved and op cleared to 0.
    memset(out_guard + 1, 0xCC, MAG_WRAPPER_SIZE);
    wr_u32(out_guard + 1, 0, MAG_WRAPPER_SIZE);
    CHECK(pOrd2002(out_guard + 1));
    CHECK(GetLastError() == 0x40020001u);
    CHECK(out_guard[0] == 0x5A && out_guard[41] == 0x5A);
    CHECK(rd_u32(out_guard + 1, 0) == MAG_WRAPPER_SIZE);
    CHECK(eq_rect(out_guard + 1, 4, 0, 0, 400, 300));
    CHECK(eq_rect(out_guard + 1, 20, 0, 0, 800, 600));
    CHECK(rd_u32(out_guard + 1, 36) == 0u);

    // Direct win32u class 4 cross-check.
    unsigned char raw36[MAG_RAW_SIZE];
    memset(raw36, 0xFF, sizeof(raw36));
    UINT sz = MAG_RAW_SIZE;
    CHECK(pNtUserMagGetContextInformation(NULL, MAG_INFO_INPUT_TRANSFORM, raw36, &sz));
    CHECK(sz == MAG_RAW_SIZE);
    CHECK(eq_rect(raw36, 0, 0, 0, 400, 300));
    CHECK(eq_rect(raw36, 16, 0, 0, 800, 600));
    CHECK(rd_u32(raw36, 32) == 0u);

    // Duplicate op=0 fails; op=1 updates both rects; op=2 updates src only.
    SetLastError(0);
    CHECK(!pOrd2001(in_guard + 1));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);

    fill_wrap(in_guard + 1, MAG_WRAPPER_SIZE, 5, 10, 305, 210, 20, 30, 620, 430, 1u);
    CHECK(pOrd2001(in_guard + 1));
    fill_wrap(in_guard + 1, MAG_WRAPPER_SIZE, 10, 20, 410, 320, 1, 2, 3, 4, 2u);
    CHECK(pOrd2001(in_guard + 1));

    wr_u32(out_guard + 1, 0, MAG_WRAPPER_SIZE);
    CHECK(pOrd2002(out_guard + 1));
    CHECK(eq_rect(out_guard + 1, 4, 10, 20, 410, 320));
    CHECK(eq_rect(out_guard + 1, 20, 20, 30, 620, 430));
    CHECK(rd_u32(out_guard + 1, 36) == 0u);

    // Reverse cross-check: mutate via win32u, observe via #2002.
    wr_rect(raw36, 0, 16, 24, 336, 264);
    wr_rect(raw36, 16, 32, 48, 672, 528);
    wr_u32(raw36, 32, 1u);
    CHECK(pNtUserMagSetContextInformation(NULL, MAG_INFO_INPUT_TRANSFORM, raw36, MAG_RAW_SIZE));

    wr_u32(out_guard + 1, 0, MAG_WRAPPER_SIZE);
    CHECK(pOrd2002(out_guard + 1));
    CHECK(eq_rect(out_guard + 1, 4, 16, 24, 336, 264));
    CHECK(eq_rect(out_guard + 1, 20, 32, 48, 672, 528));

    // Empty rect and invalid op fail without clobbering live state.
    fill_wrap(in_guard + 1, MAG_WRAPPER_SIZE, 50, 10, 50, 100, 0, 0, 200, 200, 1u);
    SetLastError(0);
    CHECK(!pOrd2001(in_guard + 1));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);

    fill_wrap(in_guard + 1, MAG_WRAPPER_SIZE, 1, 2, 101, 102, 3, 4, 203, 204, 4u);
    SetLastError(0);
    CHECK(!pOrd2001(in_guard + 1));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);

    // ------------------------------------------------------------------
    // 3. Cross-thread observation & ownership enforcement
    // ------------------------------------------------------------------
    RivalArgs rargs = { pNtUserMagControl, pOrd2001, pOrd2002, 0 };
    HANDLE th = CreateThread(NULL, 0, rival_worker, &rargs, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    DWORD exit_code = 0xFFFFFFFFu;
    CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u && rargs.ok == 1);
    CHECK(CloseHandle(th));

    // ------------------------------------------------------------------
    // 4. Bounded checked guest memory (PAGE_READONLY, RW->RO, NOACCESS)
    // ------------------------------------------------------------------
    unsigned char *pages = (unsigned char *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    unsigned char *ro_page = pages + 0x4000;
    fill_wrap(ro_page, MAG_WRAPPER_SIZE, 1, 1, 101, 101, 2, 2, 202, 202, 1u);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x4000, PAGE_READONLY, &old_prot));

    // #2001 reads from PAGE_READONLY cleanly and updates live state.
    CHECK(pOrd2001(ro_page));
    wr_u32(out_guard + 1, 0, MAG_WRAPPER_SIZE);
    CHECK(pOrd2002(out_guard + 1));
    CHECK(eq_rect(out_guard + 1, 4, 1, 1, 101, 101));
    CHECK(eq_rect(out_guard + 1, 20, 2, 2, 202, 202));

    // #2002 into PAGE_READONLY or straddling RW->RO fails without partial writes.
    CHECK(!pOrd2002(ro_page));
    memset(ro_page - 20, 0xB7, 20);
    wr_u32(ro_page - 20, 0, MAG_WRAPPER_SIZE);
    CHECK(!pOrd2002(ro_page - 20));
    for (size_t i = 4; i < 20; ++i) CHECK((ro_page - 20)[i] == 0xB7);

    // PAGE_NOACCESS rejects both #2001 and #2002 cleanly (including straddle).
    CHECK(VirtualProtect(ro_page, 0x4000, PAGE_NOACCESS, &old_prot));
    CHECK(!pOrd2001(ro_page));
    CHECK(!pOrd2001(ro_page - 20));
    CHECK(!pOrd2002(ro_page));
    CHECK(!pOrd2002(ro_page - 20));
    for (size_t i = 4; i < 20; ++i) CHECK((ro_page - 20)[i] == 0xB7);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    // ------------------------------------------------------------------
    // 5. Revoke (op=3) + uninit lifecycle
    // ------------------------------------------------------------------
    fill_wrap(in_guard + 1, MAG_WRAPPER_SIZE, 0, 0, 0, 0, 0, 0, 0, 0, 3u);
    CHECK(pOrd2001(in_guard + 1));

    wr_u32(out_guard + 1, 0, MAG_WRAPPER_SIZE);
    SetLastError(0);
    CHECK(!pOrd2002(out_guard + 1));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);
    sz = MAG_RAW_SIZE;
    SetLastError(0);
    CHECK(!pNtUserMagGetContextInformation(NULL, MAG_INFO_INPUT_TRANSFORM, raw36, &sz));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);

    SetLastError(0);
    CHECK(!pOrd2001(in_guard + 1));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);

    CHECK(pNtUserMagControl(MAG_CTRL_UNINIT, NULL));
    wr_u32(out_guard + 1, 0, MAG_WRAPPER_SIZE);
    SetLastError(0);
    CHECK(!pOrd2002(out_guard + 1));
    CHECK(GetLastError() == ERROR_NOT_READY);

    puts("PASS zero_mag400");
    return 0;
}
