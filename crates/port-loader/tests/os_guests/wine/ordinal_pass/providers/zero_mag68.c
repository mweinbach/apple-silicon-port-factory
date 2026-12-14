// Verified Win64 dynamic guest test for win32u magnification syscalls backed by
// win32u/mag68.rs:
// - win32u!NtUserMagControl
// - win32u!NtUserMagSetContextInformation
// - win32u!NtUserMagGetContextInformation
// plus SEH verification that DWM-ALPC-only and ICF-folded Wine 12 thunks
// (NtUserSetFullscreenMagnifierOffsetsDWMUpdated and
// NtUserSetMagnificationDesktopMagnifierOffsetsDWMUpdated) remain preserved.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_FILE_NOT_FOUND
#define ERROR_FILE_NOT_FOUND 2u
#endif
#ifndef ERROR_NOT_READY
#define ERROR_NOT_READY 21u
#endif
#ifndef ERROR_BAD_LENGTH
#define ERROR_BAD_LENGTH 24u
#endif
#ifndef ERROR_GEN_FAILURE
#define ERROR_GEN_FAILURE 31u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INVALID_USER_BUFFER
#define ERROR_INVALID_USER_BUFFER 1784u
#endif

#define MAG_FULLSCREEN_HWND ((HWND)(intptr_t)-3)

#define MAG_CTRL_INIT   0u
#define MAG_CTRL_UNINIT 1u
#define MAG_CTRL_NOP2   2u
#define MAG_CTRL_NOP3   3u

#define MAG_INFO_CREATE          0u
#define MAG_INFO_DESTROY         1u
#define MAG_INFO_SOURCE_RECT     2u
#define MAG_INFO_TRANSFORM       3u
#define MAG_INFO_INPUT_TRANSFORM 4u
#define MAG_INFO_COLOR_EFFECT    5u
#define MAG_INFO_FILTER_LIST     6u
#define MAG_INFO_CLIP_LIST       7u
#define MAG_INFO_CAPTURE_IMAGE   8u
#define MAG_INFO_USE_IMG_FILTER  9u
#define MAG_INFO_SMOOTHING       10u

typedef BOOL    (WINAPI *MagControlFn)(UINT, HWND);
typedef BOOL    (WINAPI *MagSetCtxInfoFn)(HWND, UINT, const void *, UINT);
typedef BOOL    (WINAPI *MagGetCtxInfoFn)(HWND, UINT, void *, UINT *);
typedef HRESULT (WINAPI *DwmIsCompEnabledFn)(BOOL *);
typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);

static int (*g_c_handler)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile unsigned  g_stub_seen;
static volatile ULONG_PTR g_stub_mod_arg, g_stub_sym_arg;
static volatile DWORD     g_stub_code, g_stub_flags, g_stub_nparams;
FARPROC mag68_target_stub;

extern int invoke_mag68_stub(void);
__asm__(".text\n.p2align 4\n.globl invoke_mag68_stub\n.seh_proc invoke_mag68_stub\n"
        "invoke_mag68_stub:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler inspect_mag68_stub,@except,@unwind\n.seh_endprologue\n"
        "mag68_begin:\n callq *mag68_target_stub(%rip)\n nop\n"
        "mag68_end:\n xorl %eax,%eax\n jmp mag68_ret\n"
        "mag68_caught:\n movl $1,%eax\n"
        "mag68_ret:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva mag68_begin,mag68_end\n.long 1\n.rva mag68_caught\n"
        ".text\n.seh_endproc\n");

__attribute__((used, noinline)) int inspect_mag68_stub(
    EXCEPTION_RECORD *rec, void *frame, CONTEXT *ctx, DISPATCHER_CONTEXT *dc
) {
    if (!(rec->ExceptionFlags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND))) {
        ++g_stub_seen;
        g_stub_code    = rec->ExceptionCode;
        g_stub_flags   = rec->ExceptionFlags;
        g_stub_nparams = rec->NumberParameters;
        g_stub_mod_arg = rec->ExceptionInformation[0];
        g_stub_sym_arg = rec->ExceptionInformation[1];
    }
    return g_c_handler(rec, frame, ctx, dc);
}

static int verify_preserved_thunk(HMODULE mod, const char *export_key,
                                  const char *expected_mod, const char *expected_sym) {
    unsigned before = g_stub_seen;
    mag68_target_stub = GetProcAddress(mod, export_key);
    CHECK(mag68_target_stub && invoke_mag68_stub() == 1);
    CHECK(g_stub_seen == before + 1);
    CHECK(g_stub_code == 0x80000100u && g_stub_flags == EXCEPTION_NONCONTINUABLE && g_stub_nparams == 2);
    CHECK(!IS_INTRESOURCE(g_stub_mod_arg) && !strcmp((const char *)g_stub_mod_arg, expected_mod));
    CHECK(!IS_INTRESOURCE(g_stub_sym_arg) && !strcmp((const char *)g_stub_sym_arg, expected_sym));
    return 0;
}

static DefWinProcWFn g_def_proc = NULL;

static LRESULT CALLBACK mag68_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_proc(hwnd, msg, wp, lp);
}

static void fill_identity_color(float m[25]) {
    memset(m, 0, 25 * sizeof(float));
    m[0] = 1.0f;
    m[6] = 1.0f;
    m[12] = 1.0f;
    m[18] = 1.0f;
    m[24] = 1.0f;
}

typedef struct {
    RECT src;
    RECT dst;
    UINT op;
} MagInputTransform;

typedef struct {
    MagControlFn    ctrl;
    MagSetCtxInfoFn set_info;
    MagGetCtxInfoFn get_info;
    double          expected_tr[4];
    float           expected_col[25];
    int             ok;
} WorkerArgs;

static DWORD WINAPI rival_mag_worker(LPVOID arg) {
    WorkerArgs *w = (WorkerArgs *)arg;
    w->ok = 0;

    if (!w->ctrl(MAG_CTRL_INIT, NULL)) return 1;
    if (!w->set_info(MAG_FULLSCREEN_HWND, MAG_INFO_CREATE, NULL, 0)) {
        w->ctrl(MAG_CTRL_UNINIT, NULL);
        return 2;
    }

    // Observe main thread's active fullscreen transform & color effect via desktop owners.
    double got_tr[4] = { 0 };
    UINT sz = (UINT)sizeof(got_tr);
    if (!w->get_info(MAG_FULLSCREEN_HWND, MAG_INFO_TRANSFORM, got_tr, &sz) ||
        sz != sizeof(got_tr) || memcmp(got_tr, w->expected_tr, sizeof(got_tr)) != 0) {
        w->ctrl(MAG_CTRL_UNINIT, NULL);
        return 3;
    }

    float got_col[25] = { 0 };
    sz = (UINT)sizeof(got_col);
    if (!w->get_info(MAG_FULLSCREEN_HWND, MAG_INFO_COLOR_EFFECT, got_col, &sz) ||
        sz != sizeof(got_col) || memcmp(got_col, w->expected_col, sizeof(got_col)) != 0) {
        w->ctrl(MAG_CTRL_UNINIT, NULL);
        return 4;
    }

    // Rival thread cannot hijack active desktop fullscreen transform or color effect.
    double rival_tr[4] = { 3.0, 3.0, 10.0, 20.0 };
    SetLastError(0);
    if (w->set_info(MAG_FULLSCREEN_HWND, MAG_INFO_TRANSFORM, rival_tr, sizeof(rival_tr)) ||
        GetLastError() != ERROR_INVALID_PARAMETER) {
        w->ctrl(MAG_CTRL_UNINIT, NULL);
        return 5;
    }

    float rival_col[25];
    fill_identity_color(rival_col);
    rival_col[0] = 0.25f;
    SetLastError(0);
    if (w->set_info(MAG_FULLSCREEN_HWND, MAG_INFO_COLOR_EFFECT, rival_col, sizeof(rival_col)) ||
        GetLastError() != ERROR_INVALID_PARAMETER) {
        w->ctrl(MAG_CTRL_UNINIT, NULL);
        return 6;
    }

    // Rival thread can observe desktop input transform, but cannot revoke it.
    MagInputTransform it_got;
    memset(&it_got, 0xFF, sizeof(it_got));
    sz = (UINT)sizeof(it_got);
    if (!w->get_info(NULL, MAG_INFO_INPUT_TRANSFORM, &it_got, &sz) ||
        sz != sizeof(it_got) || it_got.op != 0u ||
        it_got.src.left != 10 || it_got.dst.right != 800) {
        w->ctrl(MAG_CTRL_UNINIT, NULL);
        return 7;
    }

    MagInputTransform it_revoke;
    memset(&it_revoke, 0, sizeof(it_revoke));
    it_revoke.op = 3u;
    SetLastError(0);
    if (w->set_info(NULL, MAG_INFO_INPUT_TRANSFORM, &it_revoke, sizeof(it_revoke)) ||
        GetLastError() != ERROR_GEN_FAILURE) {
        w->ctrl(MAG_CTRL_UNINIT, NULL);
        return 8;
    }

    if (!w->ctrl(MAG_CTRL_UNINIT, NULL)) return 9;
    w->ok = 1;
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE dwm  = LoadLibraryA("dwmapi.dll");
    HMODULE vc   = LoadLibraryA("vcruntime140.dll");
    CHECK(w32u && u32 && dwm && vc);
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32));
    CHECK(is_port_builtin(dwm) && is_port_builtin(vc));

    g_c_handler = (int (*)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *))(void *)
        GetProcAddress(vc, "__C_specific_handler");
    CHECK(g_c_handler);

    BIND(w32u, NtUserMagControl, MagControlFn);
    BIND(w32u, NtUserMagSetContextInformation, MagSetCtxInfoFn);
    BIND(w32u, NtUserMagGetContextInformation, MagGetCtxInfoFn);
    BIND(dwm,  DwmIsCompositionEnabled, DwmIsCompEnabledFn);
    BIND(u32,  RegisterClassExW, RegClassExWFn);
    BIND(u32,  UnregisterClassW, UnregClassWFn);
    BIND(u32,  CreateWindowExW, CreateWinExWFn);
    BIND(u32,  DestroyWindow, DestroyWinFn);
    BIND(u32,  DefWindowProcW, DefWinProcWFn);
    g_def_proc = DefWindowProcW;

    BOOL dwm_on = FALSE;
    CHECK(DwmIsCompositionEnabled(&dwm_on) == S_OK && dwm_on);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = mag68_wndproc;
    wc.hInstance     = GetModuleHandleW(NULL);
    wc.lpszClassName = L"mag68_guest_cls";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND w1 = CreateWindowExW(
        0, wc.lpszClassName, L"mag68_w1", WS_POPUP,
        16, 16, 200, 120, NULL, NULL, wc.hInstance, NULL
    );
    HWND w2 = CreateWindowExW(
        0, wc.lpszClassName, L"mag68_w2", WS_POPUP,
        40, 40, 200, 120, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(w1 && w2);

    // ------------------------------------------------------------------
    // 1. NtUserMagControl lifecycle & validation
    // ------------------------------------------------------------------
    SetLastError(0);
    CHECK(!NtUserMagControl(MAG_CTRL_UNINIT, NULL));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);

    SetLastError(0);
    CHECK(!NtUserMagControl(MAG_CTRL_INIT, (HWND)(uintptr_t)0x00099990u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!NtUserMagControl(MAG_CTRL_INIT, MAG_FULLSCREEN_HWND));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!NtUserMagControl(4u, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Before init, Set/Get fail with ERROR_NOT_READY.
    SetLastError(0);
    CHECK(!NtUserMagSetContextInformation(w1, MAG_INFO_CREATE, NULL, 0));
    CHECK(GetLastError() == ERROR_NOT_READY);

    // Success preserves LastError; refcount increments & decrements cleanly.
    SetLastError(0x13572468u);
    CHECK(NtUserMagControl(MAG_CTRL_NOP2, NULL));
    CHECK(NtUserMagControl(MAG_CTRL_NOP3, w1));
    CHECK(NtUserMagControl(MAG_CTRL_INIT, w1));
    CHECK(NtUserMagControl(MAG_CTRL_INIT, NULL));
    CHECK(GetLastError() == 0x13572468u);

    // ------------------------------------------------------------------
    // 2. Window magnifier info classes (0, 2, 3, 5, 6, 7, 8, 9, 10, 1)
    // ------------------------------------------------------------------
    CHECK(NtUserMagSetContextInformation(w1, MAG_INFO_CREATE, NULL, 0));
    SetLastError(0);
    CHECK(!NtUserMagSetContextInformation(w1, MAG_INFO_CREATE, NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Default identity transform & color effect (using unaligned output buffer).
    unsigned char unaligned_tr[34];
    memset(unaligned_tr, 0xA5, sizeof(unaligned_tr));
    UINT sz = 32u;
    CHECK(NtUserMagGetContextInformation(w1, MAG_INFO_TRANSFORM, unaligned_tr + 1, &sz));
    CHECK(sz == 32u && unaligned_tr[0] == 0xA5 && unaligned_tr[33] == 0xA5);
    double id_tr[4] = { 1.0, 1.0, 0.0, 0.0 };
    CHECK(memcmp(unaligned_tr + 1, id_tr, 32) == 0);

    float id_col[25];
    fill_identity_color(id_col);
    float col_out[25];
    sz = (UINT)sizeof(col_out);
    CHECK(NtUserMagGetContextInformation(w1, MAG_INFO_COLOR_EFFECT, col_out, &sz));
    CHECK(sz == sizeof(col_out) && memcmp(col_out, id_col, sizeof(col_out)) == 0);

    // Class 2: source rect.
    RECT src_in = { 12, 34, 412, 334 };
    RECT src_out = { 0, 0, 0, 0 };
    CHECK(NtUserMagSetContextInformation(w1, MAG_INFO_SOURCE_RECT, &src_in, sizeof(src_in)));
    sz = (UINT)sizeof(src_out);
    CHECK(NtUserMagGetContextInformation(w1, MAG_INFO_SOURCE_RECT, &src_out, &sz));
    CHECK(sz == sizeof(src_out) && memcmp(&src_out, &src_in, sizeof(src_in)) == 0);

    // Class 3: anisotropic window transform.
    double win_tr[4] = { 2.25, 1.5, -16.0, 24.0 };
    double win_tr_out[4] = { 0 };
    CHECK(NtUserMagSetContextInformation(w1, MAG_INFO_TRANSFORM, win_tr, sizeof(win_tr)));
    sz = (UINT)sizeof(win_tr_out);
    CHECK(NtUserMagGetContextInformation(w1, MAG_INFO_TRANSFORM, win_tr_out, &sz));
    CHECK(sz == sizeof(win_tr_out) && memcmp(win_tr_out, win_tr, sizeof(win_tr)) == 0);

    // Class 5: window color effect.
    float win_col[25];
    fill_identity_color(win_col);
    win_col[0] = -1.0f;
    win_col[20] = 1.0f;
    CHECK(NtUserMagSetContextInformation(w1, MAG_INFO_COLOR_EFFECT, win_col, sizeof(win_col)));
    sz = (UINT)sizeof(col_out);
    CHECK(NtUserMagGetContextInformation(w1, MAG_INFO_COLOR_EFFECT, col_out, &sz));
    CHECK(sz == sizeof(col_out) && memcmp(col_out, win_col, sizeof(win_col)) == 0);

    // Class 6: filter list (2 HWNDs = 24 bytes).
    struct { UINT c1; UINT c2; uint64_t hwnds[2]; } fl_in, fl_out;
    fl_in.c1 = 1u;
    fl_in.c2 = 1u;
    fl_in.hwnds[0] = (uint64_t)(uintptr_t)w1;
    fl_in.hwnds[1] = (uint64_t)(uintptr_t)w2;
    CHECK(NtUserMagSetContextInformation(w1, MAG_INFO_FILTER_LIST, &fl_in, sizeof(fl_in)));
    sz = 16u;
    SetLastError(0);
    CHECK(!NtUserMagGetContextInformation(w1, MAG_INFO_FILTER_LIST, &fl_out, &sz));
    CHECK(GetLastError() == ERROR_BAD_LENGTH);
    sz = (UINT)sizeof(fl_out);
    CHECK(NtUserMagGetContextInformation(w1, MAG_INFO_FILTER_LIST, &fl_out, &sz));
    CHECK(sz == sizeof(fl_in) && memcmp(&fl_out, &fl_in, sizeof(fl_in)) == 0);

    // Class 7 & Class 8: clip list + capture image header & no-DWM-capture path.
    struct { UINT count; UINT f1; UINT f2; UINT f3; unsigned char entry[24]; } cl_in, cl_out;
    memset(&cl_in, 0, sizeof(cl_in));
    cl_in.count = 0u;
    cl_in.f1 = 0x101u;
    cl_in.f2 = 0x202u;
    cl_in.f3 = 0x303u;
    CHECK(NtUserMagSetContextInformation(w1, MAG_INFO_CLIP_LIST, &cl_in, 16u));

    unsigned char cap[48];
    memset(cap, 0xCC, sizeof(cap));
    sz = 48u;
    CHECK(NtUserMagGetContextInformation(w1, MAG_INFO_CAPTURE_IMAGE, cap, &sz));
    CHECK(sz == 48u);
    UINT cap_u32[6];
    memcpy(cap_u32, cap, sizeof(cap_u32));
    uint64_t cap_sec = 0;
    memcpy(&cap_sec, cap + 40, sizeof(cap_sec));
    CHECK(cap_u32[0] == 0u && cap_u32[1] == 0u && cap_u32[2] == 0u);
    CHECK(cap_u32[3] == 0x101u && cap_u32[4] == 0x202u && cap_u32[5] == 0x303u);
    CHECK(cap_sec == 0u);

    cl_in.count = 1u;
    for (int i = 0; i < 24; ++i) cl_in.entry[i] = (unsigned char)(0x50 + i);
    CHECK(NtUserMagSetContextInformation(w1, MAG_INFO_CLIP_LIST, &cl_in, sizeof(cl_in)));
    sz = 20u;
    SetLastError(0);
    CHECK(!NtUserMagGetContextInformation(w1, MAG_INFO_CLIP_LIST, &cl_out, &sz));
    CHECK(GetLastError() == ERROR_BAD_LENGTH);
    sz = (UINT)sizeof(cl_out);
    CHECK(NtUserMagGetContextInformation(w1, MAG_INFO_CLIP_LIST, &cl_out, &sz));
    CHECK(sz == sizeof(cl_in) && memcmp(&cl_out, &cl_in, sizeof(cl_in)) == 0);

    sz = 48u;
    SetLastError(0);
    CHECK(!NtUserMagGetContextInformation(w1, MAG_INFO_CAPTURE_IMAGE, cap, &sz));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);

    // Class 9 (0|1 only) & Class 10 (smoothing u32).
    UINT flag = 2u;
    SetLastError(0);
    CHECK(!NtUserMagSetContextInformation(w1, MAG_INFO_USE_IMG_FILTER, &flag, 4u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    flag = 1u;
    CHECK(NtUserMagSetContextInformation(w1, MAG_INFO_USE_IMG_FILTER, &flag, 4u));
    UINT got_u32 = 0u;
    sz = 4u;
    CHECK(NtUserMagGetContextInformation(w1, MAG_INFO_USE_IMG_FILTER, &got_u32, &sz));
    CHECK(sz == 4u && got_u32 == 1u);

    UINT smooth = 5u;
    CHECK(NtUserMagSetContextInformation(w1, MAG_INFO_SMOOTHING, &smooth, 4u));
    sz = 4u;
    CHECK(NtUserMagGetContextInformation(w1, MAG_INFO_SMOOTHING, &got_u32, &sz));
    CHECK(sz == 4u && got_u32 == 5u);

    // Negative size / info-class / read-only page checks.
    SetLastError(0);
    CHECK(!NtUserMagSetContextInformation(w1, MAG_INFO_SOURCE_RECT, &src_in, 8u));
    CHECK(GetLastError() == ERROR_INVALID_USER_BUFFER);
    SetLastError(0);
    CHECK(!NtUserMagGetContextInformation(w1, 11u, &got_u32, &sz));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    sz = (UINT)sizeof(src_out);
    SetLastError(0);
    CHECK(!NtUserMagGetContextInformation(w1, MAG_INFO_SOURCE_RECT, ro_page, &sz));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // Destroy window magnifier (class 1).
    CHECK(NtUserMagSetContextInformation(w1, MAG_INFO_DESTROY, NULL, 0u));
    sz = 4u;
    SetLastError(0);
    CHECK(!NtUserMagGetContextInformation(w1, MAG_INFO_SMOOTHING, &got_u32, &sz));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // ------------------------------------------------------------------
    // 3. Fullscreen magnifier (-3), input transform (class 4) & worker thread
    // ------------------------------------------------------------------
    CHECK(NtUserMagSetContextInformation(MAG_FULLSCREEN_HWND, MAG_INFO_CREATE, NULL, 0u));
    double aniso[4] = { 2.0, 3.0, 0.0, 0.0 };
    SetLastError(0);
    CHECK(!NtUserMagSetContextInformation(MAG_FULLSCREEN_HWND, MAG_INFO_TRANSFORM, aniso, sizeof(aniso)));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    double fs_tr[4] = { 2.0, 2.0, 120.0, 60.0 };
    CHECK(NtUserMagSetContextInformation(MAG_FULLSCREEN_HWND, MAG_INFO_TRANSFORM, fs_tr, sizeof(fs_tr)));
    float fs_col[25];
    fill_identity_color(fs_col);
    fs_col[0] = 0.75f;
    CHECK(NtUserMagSetContextInformation(MAG_FULLSCREEN_HWND, MAG_INFO_COLOR_EFFECT, fs_col, sizeof(fs_col)));

    MagInputTransform it;
    it.src = (RECT){ 0, 0, 400, 300 };
    it.dst = (RECT){ 0, 0, 800, 600 };
    it.op  = 0u;
    CHECK(NtUserMagSetContextInformation(NULL, MAG_INFO_INPUT_TRANSFORM, &it, sizeof(it)));
    // op=2 updates src only while keeping original dst.
    it.src = (RECT){ 10, 20, 410, 320 };
    it.dst = (RECT){ 1, 2, 3, 4 };
    it.op  = 2u;
    CHECK(NtUserMagSetContextInformation(NULL, MAG_INFO_INPUT_TRANSFORM, &it, sizeof(it)));

    WorkerArgs wargs;
    memset(&wargs, 0, sizeof(wargs));
    wargs.ctrl     = NtUserMagControl;
    wargs.set_info = NtUserMagSetContextInformation;
    wargs.get_info = NtUserMagGetContextInformation;
    memcpy(wargs.expected_tr, fs_tr, sizeof(fs_tr));
    memcpy(wargs.expected_col, fs_col, sizeof(fs_col));
    HANDLE th = CreateThread(NULL, 0, rival_mag_worker, &wargs, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    DWORD exit_code = 0xFFFFFFFFu;
    CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u && wargs.ok == 1);
    CHECK(CloseHandle(th));

    // Destroying fullscreen magnifier revokes input transform & clears fullscreen owners.
    CHECK(NtUserMagSetContextInformation(MAG_FULLSCREEN_HWND, MAG_INFO_DESTROY, NULL, 0u));
    MagInputTransform it_after;
    sz = (UINT)sizeof(it_after);
    SetLastError(0);
    CHECK(!NtUserMagGetContextInformation(NULL, MAG_INFO_INPUT_TRANSFORM, &it_after, &sz));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);

    // Drop refcount 2 -> 1 -> 0.
    CHECK(NtUserMagControl(MAG_CTRL_UNINIT, NULL));
    CHECK(NtUserMagControl(MAG_CTRL_UNINIT, NULL));
    SetLastError(0);
    CHECK(!NtUserMagControl(MAG_CTRL_UNINIT, NULL));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);

    CHECK(DestroyWindow(w2));
    CHECK(DestroyWindow(w1));
    CHECK(UnregisterClassW(wc.lpszClassName, wc.hInstance));

    // ------------------------------------------------------------------
    // 4. Preserved unresolved Wine 12 thunks
    // ------------------------------------------------------------------
    static const char *const preserved[] = {
        "NtUserSetFullscreenMagnifierOffsetsDWMUpdated",
        "NtUserSetMagnificationDesktopMagnifierOffsetsDWMUpdated",
    };
    for (size_t i = 0; i < sizeof(preserved) / sizeof(preserved[0]); ++i) {
        CHECK(verify_preserved_thunk(w32u, preserved[i], "win32u", preserved[i]) == 0);
    }

    puts("PASS zero_mag68");
    return 0;
}
