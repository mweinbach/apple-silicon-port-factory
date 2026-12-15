// Dynamic Win64 guest test for retail-verified ordinal-only user32.dll
// synchronous touch and gesture dispatch exports (Windows 11 26100.712 x64
// user32.dll, ImageBase 0x180000000):
//   - #1502 SendTouchFrame (RVA 0x2b3f0, -noname):
//       BOOL WINAPI SendTouchFrame(HWND hwnd, UINT cInputs, const TOUCHINPUT *pInputs)
//   - #2506 SendGesture (RVA 0x2b0c0, -noname):
//       BOOL WINAPI SendGesture(HWND hwnd, const GESTUREINFO *pGestureInfo, const BYTE *pExtraArgs)
//
// Retail x64 ABI & behavioral contract verified from user32.dll 10.0.26100.712:
// - Both exports are strictly ordinal-only (-noname); name lookups return NULL.
// - Both validate hwnd via ValidateHwnd and require owner thread == current
//   thread; invalid, destroyed, desktop, broadcast, or cross-thread HWNDs fail
//   BEFORE parameter checks with ERROR_ACCESS_DENIED (5) and return FALSE (0).
// - #1502 SendTouchFrame:
//   * Rejects cInputs == 0 or cInputs * 48 > 0xFFFFFFFF (cInputs >= 0x05555556)
//     with ERROR_INVALID_PARAMETER (87), returning FALSE (0).
//   * Copies cInputs * 48 bytes from unaligned/read-only pInputs into a new
//     HTOUCHINPUT handle, releases its handle table lock BEFORE dispatching
//     SendMessageW(hwnd, WM_TOUCH (0x0240), (WPARAM)cInputs, (LPARAM)hTouch),
//     and returns TRUE (1) regardless of WndProc's LRESULT without closing the
//     handle itself (receiver owns lifetime via CloseTouchInputHandle or
//     DefWindowProcW).
// - #2506 SendGesture:
//   * Validates pGestureInfo->hwndTarget == hwnd, dwID in 1..=256 (0x01..=0x100),
//     (dwFlags & ~7) == 0, and (cbExtraArgs == 0) == (pExtraArgs == NULL);
//     mismatches fail with ERROR_INVALID_PARAMETER (87), returning FALSE (0).
//   * Rejects cbExtraArgs + 0x40 u32 wrap (cbExtraArgs >= 0xFFFFFFC0) with
//     ERROR_OUTOFMEMORY (14), returning FALSE (0).
//   * Copies 56-byte GESTUREINFO + cbExtraArgs raw bytes from unaligned/read-only
//     inputs into a new HGESTUREINFO handle, releases its handle table lock
//     BEFORE dispatching SendMessageW(hwnd, WM_GESTURE (0x0119),
//     (WPARAM)dwID, (LPARAM)hGesture), and returns TRUE (1) regardless of
//     WndProc's LRESULT without closing the handle itself (receiver owns
//     lifetime via CloseGestureInfoHandle or DefWindowProcW).
// - Checked guest memory rejects NULL / PAGE_NOACCESS / page-straddling input
//   buffers cleanly without invoking WndProc or faulting.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress((mod), MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_OUTOFMEMORY
#define ERROR_OUTOFMEMORY 14u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER 122u
#endif
#ifndef ERROR_NO_DATA
#define ERROR_NO_DATA 232u
#endif
#ifndef ERROR_INVALID_ADDRESS
#define ERROR_INVALID_ADDRESS 487u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef HWND_BROADCAST
#define HWND_BROADCAST ((HWND)(uintptr_t)0xFFFFu)
#endif

#define Z405_PAGE_STRIDE         0x4000u
#define Z405_WM_GESTURE          0x0119u
#define Z405_WM_TOUCH            0x0240u
#define Z405_TOUCHINPUT_SIZE     0x30u
#define Z405_GESTUREINFO_SIZE    0x38u

#define Z405_GID_BEGIN           1u
#define Z405_GID_END             2u
#define Z405_GID_ZOOM            3u
#define Z405_GID_PAN             4u
#define Z405_GID_MAX_RETAIL      0x100u

#define Z405_GF_BEGIN            1u
#define Z405_GF_INERTIA          2u
#define Z405_GF_END              4u

#define Z405_TOUCHEVENTF_MOVE    0x0001u
#define Z405_TOUCHEVENTF_DOWN    0x0002u
#define Z405_TOUCHEVENTF_UP      0x0004u
#define Z405_TOUCHEVENTF_INRANGE 0x0008u
#define Z405_TOUCHEVENTF_PRIMARY 0x0010u

typedef struct Z405_TOUCHINPUT {
    LONG      x;
    LONG      y;
    HANDLE    hSource;
    DWORD     dwID;
    DWORD     dwFlags;
    DWORD     dwMask;
    DWORD     dwTime;
    ULONG_PTR dwExtraInfo;
    DWORD     cxContact;
    DWORD     cyContact;
} Z405_TOUCHINPUT;

typedef struct Z405_GESTUREINFO {
    UINT      cbSize;
    DWORD     dwFlags;
    DWORD     dwID;
    DWORD     reserved;
    HWND      hwndTarget;
    SHORT     ptX;
    SHORT     ptY;
    DWORD     dwInstanceID;
    DWORD     dwSequenceID;
    DWORD     pad1;
    ULONGLONG ullArguments;
    UINT      cbExtraArgs;
    DWORD     pad2;
} Z405_GESTUREINFO;

_Static_assert(sizeof(Z405_TOUCHINPUT) == Z405_TOUCHINPUT_SIZE, "TOUCHINPUT size must be 48");
_Static_assert(offsetof(Z405_TOUCHINPUT, hSource) == 0x08u, "TOUCHINPUT.hSource offset");
_Static_assert(offsetof(Z405_TOUCHINPUT, dwID) == 0x10u, "TOUCHINPUT.dwID offset");
_Static_assert(offsetof(Z405_TOUCHINPUT, dwExtraInfo) == 0x20u, "TOUCHINPUT.dwExtraInfo offset");
_Static_assert(offsetof(Z405_TOUCHINPUT, cxContact) == 0x28u, "TOUCHINPUT.cxContact offset");

_Static_assert(sizeof(Z405_GESTUREINFO) == Z405_GESTUREINFO_SIZE, "GESTUREINFO size must be 56");
_Static_assert(offsetof(Z405_GESTUREINFO, dwFlags) == 0x04u, "GESTUREINFO.dwFlags offset");
_Static_assert(offsetof(Z405_GESTUREINFO, dwID) == 0x08u, "GESTUREINFO.dwID offset");
_Static_assert(offsetof(Z405_GESTUREINFO, hwndTarget) == 0x10u, "GESTUREINFO.hwndTarget offset");
_Static_assert(offsetof(Z405_GESTUREINFO, ptX) == 0x18u, "GESTUREINFO.ptsLocation.x offset");
_Static_assert(offsetof(Z405_GESTUREINFO, ptY) == 0x1Au, "GESTUREINFO.ptsLocation.y offset");
_Static_assert(offsetof(Z405_GESTUREINFO, dwInstanceID) == 0x1Cu, "GESTUREINFO.dwInstanceID offset");
_Static_assert(offsetof(Z405_GESTUREINFO, dwSequenceID) == 0x20u, "GESTUREINFO.dwSequenceID offset");
_Static_assert(offsetof(Z405_GESTUREINFO, ullArguments) == 0x28u, "GESTUREINFO.ullArguments offset");
_Static_assert(offsetof(Z405_GESTUREINFO, cbExtraArgs) == 0x30u, "GESTUREINFO.cbExtraArgs offset");

typedef BOOL    (WINAPI *SendTouchFrameFn)(HWND, UINT, const void *);
typedef BOOL    (WINAPI *SendGestureFn)(HWND, const void *, const BYTE *);
typedef BOOL    (WINAPI *GetTouchInputInfoFn)(HANDLE, UINT, void *, int);
typedef BOOL    (WINAPI *CloseTouchInputHandleFn)(HANDLE);
typedef BOOL    (WINAPI *GetGestureInfoFn)(HANDLE, void *);
typedef BOOL    (WINAPI *GetGestureExtraArgsFn)(HANDLE, UINT, BYTE *);
typedef BOOL    (WINAPI *CloseGestureInfoHandleFn)(HANDLE);

typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PeekMsgWFn)(LPMSG, HWND, UINT, UINT, UINT);
typedef HWND    (WINAPI *GetDesktopWinFn)(void);

static void wr_i16(unsigned char *p, size_t off, int16_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void fill_touch(
    unsigned char out[Z405_TOUCHINPUT_SIZE],
    int32_t x,
    int32_t y,
    uint64_t source,
    uint32_t id,
    uint32_t flags,
    uint32_t mask,
    uint32_t time_ms,
    uint64_t extra_info,
    uint32_t cx,
    uint32_t cy
) {
    memset(out, 0, Z405_TOUCHINPUT_SIZE);
    wr_i32(out, 0x00, x);
    wr_i32(out, 0x04, y);
    wr_u64(out, 0x08, source);
    wr_u32(out, 0x10, id);
    wr_u32(out, 0x14, flags);
    wr_u32(out, 0x18, mask);
    wr_u32(out, 0x1C, time_ms);
    wr_u64(out, 0x20, extra_info);
    wr_u32(out, 0x28, cx);
    wr_u32(out, 0x2C, cy);
}

static void fill_gesture(
    unsigned char out[Z405_GESTUREINFO_SIZE],
    uint32_t cb_size,
    uint32_t flags,
    uint32_t id,
    HWND target,
    int16_t x,
    int16_t y,
    uint32_t instance_id,
    uint32_t sequence_id,
    uint64_t args,
    uint32_t cb_extra
) {
    memset(out, 0, Z405_GESTUREINFO_SIZE);
    wr_u32(out, 0x00, cb_size);
    wr_u32(out, 0x04, flags);
    wr_u32(out, 0x08, id);
    wr_u64(out, 0x10, (uint64_t)(uintptr_t)target);
    wr_i16(out, 0x18, x);
    wr_i16(out, 0x1A, y);
    wr_u32(out, 0x1C, instance_id);
    wr_u32(out, 0x20, sequence_id);
    wr_u64(out, 0x28, args);
    wr_u32(out, 0x30, cb_extra);
}

static int is_mem_or_param_error(DWORD err) {
    return err == ERROR_INVALID_PARAMETER ||
           err == ERROR_NOACCESS ||
           err == ERROR_INVALID_ADDRESS;
}

typedef enum TouchCbMode {
    TOUCH_MODE_REJECT = 0,
    TOUCH_MODE_MULTI_INSPECT_CLOSE,
    TOUCH_MODE_DEFPROC,
    TOUCH_MODE_KEEP_OPEN,
    TOUCH_MODE_RO_SINGLE_CLOSE,
    TOUCH_MODE_REENTRANT_OUTER,
    TOUCH_MODE_REENTRANT_INNER,
    TOUCH_MODE_CHURN_CLOSE,
    TOUCH_MODE_CHURN_DEFPROC
} TouchCbMode;

typedef enum GestureCbMode {
    GESTURE_MODE_REJECT = 0,
    GESTURE_MODE_ZERO_EXTRA_DEFPROC,
    GESTURE_MODE_WITH_EXTRA_CLOSE,
    GESTURE_MODE_KEEP_OPEN,
    GESTURE_MODE_REENTRANT_MIDDLE,
    GESTURE_MODE_CHURN_CLOSE,
    GESTURE_MODE_CHURN_DEFPROC
} GestureCbMode;

typedef struct MainCbState {
    SendTouchFrameFn          send_touch;
    SendGestureFn             send_gesture;
    GetTouchInputInfoFn       get_touch;
    CloseTouchInputHandleFn   close_touch;
    GetGestureInfoFn          get_gesture;
    GetGestureExtraArgsFn     get_extra;
    CloseGestureInfoHandleFn  close_gesture;
    DefWinProcWFn             def_proc;

    HWND                      hwnd_main;
    HWND                      hwnd_aux;
    unsigned char            *ro_page;

    TouchCbMode               touch_mode;
    GestureCbMode             gesture_mode;

    int                       touch_calls;
    int                       gesture_calls;
    int                       cb_failed;
    int                       cb_fail_line;
    WPARAM                    last_touch_wp;
    HANDLE                    saved_touch_handle;
    WPARAM                    last_gesture_wp;
    HANDLE                    saved_gesture_handle;

    unsigned char             expect_touch[3 * Z405_TOUCHINPUT_SIZE];
    unsigned char             expect_touch_inner[Z405_TOUCHINPUT_SIZE];
    unsigned char             expect_gesture[Z405_GESTUREINFO_SIZE];
    unsigned char             expect_gesture_inner[Z405_GESTUREINFO_SIZE];
    unsigned char             expect_extra[16];
    UINT                      expect_extra_len;
    unsigned char             expect_extra_inner[7];
    int                       reentrant_seq;
} MainCbState;

static MainCbState g_cb;

#define CB_ASSERT(expr) do { \
    if (!(expr)) { \
        if (!g_cb.cb_failed) { \
            g_cb.cb_failed = 1; \
            g_cb.cb_fail_line = __LINE__; \
            fprintf(stderr, "CB FAIL: line %d: %s (last error %lu)\n", \
                    __LINE__, #expr, GetLastError()); \
        } \
        return 0; \
    } \
} while (0)

static LRESULT CALLBACK main_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == Z405_WM_TOUCH) {
        g_cb.touch_calls++;
        g_cb.last_touch_wp = wp;
        HANDLE ht = (HANDLE)(uintptr_t)lp;

        if (g_cb.touch_mode == TOUCH_MODE_MULTI_INSPECT_CLOSE) {
            CB_ASSERT(hwnd == g_cb.hwnd_main);
            CB_ASSERT(wp == 3u);
            CB_ASSERT(ht != NULL);

            // Cross-type handle queries/closes must fail with ERROR_INVALID_HANDLE.
            unsigned char probe_gi[Z405_GESTUREINFO_SIZE];
            memset(probe_gi, 0, sizeof(probe_gi));
            wr_u32(probe_gi, 0, Z405_GESTUREINFO_SIZE);
            CB_ASSERT(!g_cb.get_gesture(ht, probe_gi) && GetLastError() == ERROR_INVALID_HANDLE);
            CB_ASSERT(!g_cb.get_extra(ht, 0u, NULL) && GetLastError() == ERROR_INVALID_HANDLE);
            CB_ASSERT(!g_cb.close_gesture(ht) && GetLastError() == ERROR_INVALID_HANDLE);

            // Parameter errors on GetTouchInputInfo must not consume the handle.
            unsigned char out_raw[4 * Z405_TOUCHINPUT_SIZE + 2];
            memset(out_raw, 0x5Au, sizeof(out_raw));
            CB_ASSERT(!g_cb.get_touch(ht, 0u, out_raw + 1, (int)Z405_TOUCHINPUT_SIZE) &&
                      GetLastError() == ERROR_INVALID_PARAMETER);
            CB_ASSERT(!g_cb.get_touch(ht, 3u, out_raw + 1, 44) &&
                      GetLastError() == ERROR_INVALID_PARAMETER);
            CB_ASSERT(!g_cb.get_touch(ht, 3u, out_raw + 1, 52) &&
                      GetLastError() == ERROR_INVALID_PARAMETER);
            CB_ASSERT(!g_cb.get_touch(ht, 3u, NULL, (int)Z405_TOUCHINPUT_SIZE) &&
                      GetLastError() == ERROR_INVALID_PARAMETER);
            CB_ASSERT(!g_cb.get_touch(ht, 1u, g_cb.ro_page, (int)Z405_TOUCHINPUT_SIZE) &&
                      GetLastError() != 0u);

            // Partial read (2 of 3 contacts) into unaligned buffer leaves trailing bytes untouched.
            CB_ASSERT(g_cb.get_touch(ht, 2u, out_raw + 1, (int)Z405_TOUCHINPUT_SIZE));
            CB_ASSERT(out_raw[0] == 0x5Au);
            CB_ASSERT(memcmp(out_raw + 1, g_cb.expect_touch, 2u * Z405_TOUCHINPUT_SIZE) == 0);
            for (size_t i = 1u + 2u * Z405_TOUCHINPUT_SIZE; i < sizeof(out_raw); ++i) {
                CB_ASSERT(out_raw[i] == 0x5Au);
            }

            // Over-sized read (4 requested for 3 stored) copies exact 3 contacts and preserves 4th slot.
            memset(out_raw, 0xA5u, sizeof(out_raw));
            CB_ASSERT(g_cb.get_touch(ht, 4u, out_raw + 1, (int)Z405_TOUCHINPUT_SIZE));
            CB_ASSERT(out_raw[0] == 0xA5u);
            CB_ASSERT(memcmp(out_raw + 1, g_cb.expect_touch, 3u * Z405_TOUCHINPUT_SIZE) == 0);
            for (size_t i = 1u + 3u * Z405_TOUCHINPUT_SIZE; i < sizeof(out_raw); ++i) {
                CB_ASSERT(out_raw[i] == 0xA5u);
            }

            // Explicit close retires the handle; subsequent read and close fail ERROR_INVALID_HANDLE.
            CB_ASSERT(g_cb.close_touch(ht));
            CB_ASSERT(!g_cb.close_touch(ht) && GetLastError() == ERROR_INVALID_HANDLE);
            CB_ASSERT(!g_cb.get_touch(ht, 3u, out_raw + 1, (int)Z405_TOUCHINPUT_SIZE) &&
                      GetLastError() == ERROR_INVALID_HANDLE);
            return (LRESULT)0x4051;
        }

        if (g_cb.touch_mode == TOUCH_MODE_DEFPROC) {
            CB_ASSERT(hwnd == g_cb.hwnd_main);
            CB_ASSERT(wp == 1u);
            CB_ASSERT(ht != NULL);
            unsigned char out[Z405_TOUCHINPUT_SIZE];
            memset(out, 0, sizeof(out));
            CB_ASSERT(g_cb.get_touch(ht, 1u, out, (int)Z405_TOUCHINPUT_SIZE));
            CB_ASSERT(memcmp(out, g_cb.expect_touch, Z405_TOUCHINPUT_SIZE) == 0);
            LRESULT lr = g_cb.def_proc(hwnd, msg, wp, lp);
            CB_ASSERT(lr == 0);
            CB_ASSERT(!g_cb.get_touch(ht, 1u, out, (int)Z405_TOUCHINPUT_SIZE) &&
                      GetLastError() == ERROR_INVALID_HANDLE);
            CB_ASSERT(!g_cb.close_touch(ht) && GetLastError() == ERROR_INVALID_HANDLE);
            return lr;
        }

        if (g_cb.touch_mode == TOUCH_MODE_KEEP_OPEN) {
            CB_ASSERT(hwnd == g_cb.hwnd_main);
            CB_ASSERT(wp == 1u);
            CB_ASSERT(ht != NULL);
            g_cb.saved_touch_handle = ht;
            return (LRESULT)0x4052;
        }

        if (g_cb.touch_mode == TOUCH_MODE_RO_SINGLE_CLOSE) {
            CB_ASSERT(hwnd == g_cb.hwnd_main);
            CB_ASSERT(wp == 1u);
            CB_ASSERT(ht != NULL);
            unsigned char out[Z405_TOUCHINPUT_SIZE];
            memset(out, 0, sizeof(out));
            CB_ASSERT(g_cb.get_touch(ht, 1u, out, (int)Z405_TOUCHINPUT_SIZE));
            CB_ASSERT(memcmp(out, g_cb.expect_touch, Z405_TOUCHINPUT_SIZE) == 0);
            CB_ASSERT(g_cb.close_touch(ht));
            return 0;
        }

        if (g_cb.touch_mode == TOUCH_MODE_REENTRANT_OUTER && hwnd == g_cb.hwnd_main) {
            CB_ASSERT(wp == 1u);
            CB_ASSERT(ht != NULL);
            CB_ASSERT(g_cb.reentrant_seq == 0);
            g_cb.reentrant_seq = 1;

            // Invoke SendGesture synchronously while outer HTOUCHINPUT is still live.
            g_cb.gesture_mode = GESTURE_MODE_REENTRANT_MIDDLE;
            CB_ASSERT(g_cb.send_gesture(
                g_cb.hwnd_aux, g_cb.expect_gesture_inner, g_cb.expect_extra_inner) == TRUE);
            CB_ASSERT(g_cb.reentrant_seq == 4);

            // Outer HTOUCHINPUT must remain completely intact after nested dispatches.
            unsigned char out[Z405_TOUCHINPUT_SIZE];
            memset(out, 0, sizeof(out));
            CB_ASSERT(g_cb.get_touch(ht, 1u, out, (int)Z405_TOUCHINPUT_SIZE));
            CB_ASSERT(memcmp(out, g_cb.expect_touch, Z405_TOUCHINPUT_SIZE) == 0);
            CB_ASSERT(g_cb.close_touch(ht));
            g_cb.reentrant_seq = 5;
            return 0;
        }

        if (g_cb.touch_mode == TOUCH_MODE_REENTRANT_INNER && hwnd == g_cb.hwnd_aux) {
            CB_ASSERT(wp == 1u);
            CB_ASSERT(ht != NULL);
            CB_ASSERT(g_cb.reentrant_seq == 2);
            unsigned char out[Z405_TOUCHINPUT_SIZE];
            memset(out, 0, sizeof(out));
            CB_ASSERT(g_cb.get_touch(ht, 1u, out, (int)Z405_TOUCHINPUT_SIZE));
            CB_ASSERT(memcmp(out, g_cb.expect_touch_inner, Z405_TOUCHINPUT_SIZE) == 0);
            CB_ASSERT(g_cb.def_proc(hwnd, msg, wp, lp) == 0);
            CB_ASSERT(!g_cb.close_touch(ht) && GetLastError() == ERROR_INVALID_HANDLE);
            g_cb.reentrant_seq = 3;
            return 0;
        }

        if (g_cb.touch_mode == TOUCH_MODE_CHURN_CLOSE || g_cb.touch_mode == TOUCH_MODE_CHURN_DEFPROC) {
            CB_ASSERT(wp == 1u && ht != NULL);
            unsigned char out[Z405_TOUCHINPUT_SIZE];
            memset(out, 0, sizeof(out));
            CB_ASSERT(g_cb.get_touch(ht, 1u, out, (int)Z405_TOUCHINPUT_SIZE));
            CB_ASSERT(memcmp(out, g_cb.expect_touch, Z405_TOUCHINPUT_SIZE) == 0);
            if (g_cb.touch_mode == TOUCH_MODE_CHURN_CLOSE) {
                CB_ASSERT(g_cb.close_touch(ht));
                return 0;
            }
            return g_cb.def_proc(hwnd, msg, wp, lp);
        }

        CB_ASSERT(0 && "unexpected WM_TOUCH delivery");
        return 0;
    }

    if (msg == Z405_WM_GESTURE) {
        g_cb.gesture_calls++;
        g_cb.last_gesture_wp = wp;
        HANDLE hg = (HANDLE)(uintptr_t)lp;

        if (g_cb.gesture_mode == GESTURE_MODE_ZERO_EXTRA_DEFPROC) {
            CB_ASSERT(hwnd == g_cb.hwnd_main);
            CB_ASSERT(wp == Z405_GID_PAN);
            CB_ASSERT(hg != NULL);

            // Cross-type handle operations must fail with ERROR_INVALID_HANDLE.
            unsigned char probe_ti[Z405_TOUCHINPUT_SIZE];
            CB_ASSERT(!g_cb.get_touch(hg, 1u, probe_ti, (int)Z405_TOUCHINPUT_SIZE) &&
                      GetLastError() == ERROR_INVALID_HANDLE);
            CB_ASSERT(!g_cb.close_touch(hg) && GetLastError() == ERROR_INVALID_HANDLE);

            // GetGestureInfo parameter validation must not consume the handle.
            unsigned char out_raw[Z405_GESTUREINFO_SIZE + 2];
            memset(out_raw, 0x6Bu, sizeof(out_raw));
            CB_ASSERT(!g_cb.get_gesture(hg, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
            wr_u32(out_raw, 1, 52u);
            CB_ASSERT(!g_cb.get_gesture(hg, out_raw + 1) && GetLastError() == ERROR_INVALID_PARAMETER);
            wr_u32(out_raw, 1, 60u);
            CB_ASSERT(!g_cb.get_gesture(hg, out_raw + 1) && GetLastError() == ERROR_INVALID_PARAMETER);
            CB_ASSERT(!g_cb.get_gesture(hg, g_cb.ro_page) && GetLastError() != 0u);

            // Unaligned GetGestureInfo read returns exact 56-byte snapshot.
            memset(out_raw, 0x6Bu, sizeof(out_raw));
            wr_u32(out_raw, 1, Z405_GESTUREINFO_SIZE);
            CB_ASSERT(g_cb.get_gesture(hg, out_raw + 1));
            CB_ASSERT(out_raw[0] == 0x6Bu && out_raw[Z405_GESTUREINFO_SIZE + 1] == 0x6Bu);
            CB_ASSERT(memcmp(out_raw + 1, g_cb.expect_gesture, Z405_GESTUREINFO_SIZE) == 0);

            // cbExtraArgs == 0: 0-byte query succeeds, non-zero fails ERROR_NO_DATA without mutating buffer.
            BYTE untouched = 0x7Eu;
            CB_ASSERT(g_cb.get_extra(hg, 0u, NULL));
            CB_ASSERT(!g_cb.get_extra(hg, 1u, &untouched) &&
                      GetLastError() == ERROR_NO_DATA && untouched == 0x7Eu);

            // DefWindowProcW closes the handle and returns 0.
            LRESULT lr = g_cb.def_proc(hwnd, msg, wp, lp);
            CB_ASSERT(lr == 0);
            wr_u32(out_raw, 1, Z405_GESTUREINFO_SIZE);
            CB_ASSERT(!g_cb.get_gesture(hg, out_raw + 1) && GetLastError() == ERROR_INVALID_HANDLE);
            CB_ASSERT(!g_cb.get_extra(hg, 0u, NULL) && GetLastError() == ERROR_INVALID_HANDLE);
            CB_ASSERT(!g_cb.close_gesture(hg) && GetLastError() == ERROR_INVALID_HANDLE);
            return lr;
        }

        if (g_cb.gesture_mode == GESTURE_MODE_WITH_EXTRA_CLOSE) {
            CB_ASSERT(hwnd == g_cb.hwnd_main);
            CB_ASSERT(wp == Z405_GID_ZOOM);
            CB_ASSERT(hg != NULL);

            unsigned char out_gi[Z405_GESTUREINFO_SIZE + 2];
            memset(out_gi, 0x3Cu, sizeof(out_gi));
            wr_u32(out_gi, 1, Z405_GESTUREINFO_SIZE);
            CB_ASSERT(g_cb.get_gesture(hg, out_gi + 1));
            CB_ASSERT(out_gi[0] == 0x3Cu && out_gi[Z405_GESTUREINFO_SIZE + 1] == 0x3Cu);
            CB_ASSERT(memcmp(out_gi + 1, g_cb.expect_gesture, Z405_GESTUREINFO_SIZE) == 0);

            // Negative GetGestureExtraArgs checks must not consume handle or mutate caller buffer.
            unsigned char short_buf[12];
            memset(short_buf, 0x99u, sizeof(short_buf));
            CB_ASSERT(!g_cb.get_extra(hg, g_cb.expect_extra_len, NULL) &&
                      GetLastError() == ERROR_INVALID_PARAMETER);
            CB_ASSERT(!g_cb.get_extra(hg, g_cb.expect_extra_len - 1u, short_buf) &&
                      GetLastError() == ERROR_INSUFFICIENT_BUFFER);
            for (size_t i = 0; i < sizeof(short_buf); ++i) {
                CB_ASSERT(short_buf[i] == 0x99u);
            }
            CB_ASSERT(!g_cb.get_extra(hg, g_cb.expect_extra_len, g_cb.ro_page) &&
                      GetLastError() != 0u);

            // Exact-length unaligned read + larger-buffer repeated read.
            unsigned char extra_out[24];
            memset(extra_out, 0xC3u, sizeof(extra_out));
            CB_ASSERT(g_cb.get_extra(hg, g_cb.expect_extra_len, extra_out + 1));
            CB_ASSERT(extra_out[0] == 0xC3u);
            CB_ASSERT(memcmp(extra_out + 1, g_cb.expect_extra, g_cb.expect_extra_len) == 0);
            for (size_t i = 1u + g_cb.expect_extra_len; i < sizeof(extra_out); ++i) {
                CB_ASSERT(extra_out[i] == 0xC3u);
            }

            memset(extra_out, 0xE7u, sizeof(extra_out));
            CB_ASSERT(g_cb.get_extra(hg, 20u, extra_out + 3));
            CB_ASSERT(extra_out[2] == 0xE7u);
            CB_ASSERT(memcmp(extra_out + 3, g_cb.expect_extra, g_cb.expect_extra_len) == 0);
            for (size_t i = 3u + g_cb.expect_extra_len; i < sizeof(extra_out); ++i) {
                CB_ASSERT(extra_out[i] == 0xE7u);
            }

            CB_ASSERT(g_cb.close_gesture(hg));
            CB_ASSERT(!g_cb.close_gesture(hg) && GetLastError() == ERROR_INVALID_HANDLE);
            CB_ASSERT(!g_cb.get_extra(hg, g_cb.expect_extra_len, extra_out) &&
                      GetLastError() == ERROR_INVALID_HANDLE);
            return (LRESULT)0x4053;
        }

        if (g_cb.gesture_mode == GESTURE_MODE_KEEP_OPEN) {
            CB_ASSERT(hwnd == g_cb.hwnd_main);
            CB_ASSERT(hg != NULL);
            g_cb.saved_gesture_handle = hg;
            return (LRESULT)0x4054;
        }

        if (g_cb.gesture_mode == GESTURE_MODE_REENTRANT_MIDDLE && hwnd == g_cb.hwnd_aux) {
            CB_ASSERT(wp == Z405_GID_BEGIN);
            CB_ASSERT(hg != NULL);
            CB_ASSERT(g_cb.reentrant_seq == 1);
            g_cb.reentrant_seq = 2;

            // Dispatch a nested SendTouchFrame while both outer touch and inner gesture handles are live.
            g_cb.touch_mode = TOUCH_MODE_REENTRANT_INNER;
            CB_ASSERT(g_cb.send_touch(g_cb.hwnd_aux, 1u, g_cb.expect_touch_inner) == TRUE);
            CB_ASSERT(g_cb.reentrant_seq == 3);

            unsigned char out_gi[Z405_GESTUREINFO_SIZE];
            memset(out_gi, 0, sizeof(out_gi));
            wr_u32(out_gi, 0, Z405_GESTUREINFO_SIZE);
            CB_ASSERT(g_cb.get_gesture(hg, out_gi));
            CB_ASSERT(memcmp(out_gi, g_cb.expect_gesture_inner, Z405_GESTUREINFO_SIZE) == 0);

            unsigned char out_ex[7];
            memset(out_ex, 0, sizeof(out_ex));
            CB_ASSERT(g_cb.get_extra(hg, 7u, out_ex));
            CB_ASSERT(memcmp(out_ex, g_cb.expect_extra_inner, 7u) == 0);
            CB_ASSERT(g_cb.close_gesture(hg));
            g_cb.reentrant_seq = 4;
            return 0;
        }

        if (g_cb.gesture_mode == GESTURE_MODE_CHURN_CLOSE || g_cb.gesture_mode == GESTURE_MODE_CHURN_DEFPROC) {
            CB_ASSERT(hg != NULL);
            unsigned char out_gi[Z405_GESTUREINFO_SIZE];
            memset(out_gi, 0, sizeof(out_gi));
            wr_u32(out_gi, 0, Z405_GESTUREINFO_SIZE);
            CB_ASSERT(g_cb.get_gesture(hg, out_gi));
            CB_ASSERT(memcmp(out_gi, g_cb.expect_gesture, Z405_GESTUREINFO_SIZE) == 0);
            if (g_cb.gesture_mode == GESTURE_MODE_CHURN_CLOSE) {
                CB_ASSERT(g_cb.close_gesture(hg));
                return 0;
            }
            return g_cb.def_proc(hwnd, msg, wp, lp);
        }

        CB_ASSERT(0 && "unexpected WM_GESTURE delivery");
        return 0;
    }

    return g_cb.def_proc(hwnd, msg, wp, lp);
}

typedef struct WorkerCtx {
    SendTouchFrameFn          send_touch;
    SendGestureFn             send_gesture;
    GetTouchInputInfoFn       get_touch;
    CloseTouchInputHandleFn   close_touch;
    GetGestureInfoFn          get_gesture;
    GetGestureExtraArgsFn     get_extra;
    CloseGestureInfoHandleFn  close_gesture;
    RegClassExWFn             reg_cls;
    UnregClassWFn             unreg_cls;
    CreateWinExWFn            create_win;
    DestroyWinFn              destroy_win;
    DefWinProcWFn             def_proc;

    HANDLE                    ev_ready;
    HANDLE                    ev_cross_tested;
    HANDLE                    ev_handles_ready;
    HANDLE                    ev_finish;

    HWND                      hwnd;
    HANDLE                    touch_handle;
    HANDLE                    gesture_handle;
    int                       touch_seen;
    int                       gesture_seen;
    int                       ok;
} WorkerCtx;

static WorkerCtx *g_worker = NULL;

static LRESULT CALLBACK worker_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    WorkerCtx *w = g_worker;
    if (w && msg == Z405_WM_TOUCH) {
        w->touch_seen++;
        if (wp == 1u && lp != 0) {
            w->touch_handle = (HANDLE)(uintptr_t)lp;
        }
        return 0;
    }
    if (w && msg == Z405_WM_GESTURE) {
        w->gesture_seen++;
        if (wp == Z405_GID_PAN && lp != 0) {
            w->gesture_handle = (HANDLE)(uintptr_t)lp;
        }
        return 0;
    }
    return w ? w->def_proc(hwnd, msg, wp, lp) : 0;
}

static DWORD WINAPI worker_thread(LPVOID param) {
    WorkerCtx *w = (WorkerCtx *)param;
    g_worker = w;

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = worker_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroSend405WorkerCls";
    if (!w->reg_cls(&wc)) {
        SetEvent(w->ev_ready);
        return 1;
    }

    w->hwnd = w->create_win(
        0, wc.lpszClassName, L"worker", WS_POPUP,
        30, 30, 100, 80, NULL, NULL, wc.hInstance, NULL
    );
    SetEvent(w->ev_ready);
    if (!w->hwnd) {
        w->unreg_cls(wc.lpszClassName, wc.hInstance);
        return 2;
    }

    if (WaitForSingleObject(w->ev_cross_tested, 5000) != WAIT_OBJECT_0) {
        goto cleanup;
    }

    // Worker can synchronously send to its own window; keep handles open briefly so
    // the main thread can verify cross-thread handle access returns ERROR_ACCESS_DENIED.
    unsigned char ti[Z405_TOUCHINPUT_SIZE];
    fill_touch(ti, 777, -888, 0x1001ULL, 55u, Z405_TOUCHEVENTF_DOWN, 0u, 123u, 0xCAFEULL, 0u, 0u);
    unsigned char gi[Z405_GESTUREINFO_SIZE];
    fill_gesture(gi, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, Z405_GID_PAN, w->hwnd, 11, -22, 3u, 4u, 0x5566ULL, 3u);
    BYTE ex[3] = {0x11u, 0x22u, 0x33u};

    if (w->send_touch(w->hwnd, 1u, ti) != TRUE || w->touch_seen != 1 || w->touch_handle == NULL ||
        w->send_gesture(w->hwnd, gi, ex) != TRUE || w->gesture_seen != 1 || w->gesture_handle == NULL) {
        SetEvent(w->ev_handles_ready);
        goto cleanup;
    }
    SetEvent(w->ev_handles_ready);

    if (WaitForSingleObject(w->ev_finish, 5000) != WAIT_OBJECT_0) {
        goto cleanup;
    }

    // Owning worker thread can still read and close both handles cleanly.
    unsigned char out_ti[Z405_TOUCHINPUT_SIZE];
    unsigned char out_gi[Z405_GESTUREINFO_SIZE];
    BYTE out_ex[3] = {0, 0, 0};
    memset(out_ti, 0, sizeof(out_ti));
    memset(out_gi, 0, sizeof(out_gi));
    wr_u32(out_gi, 0, Z405_GESTUREINFO_SIZE);

    if (w->get_touch(w->touch_handle, 1u, out_ti, (int)Z405_TOUCHINPUT_SIZE) &&
        memcmp(out_ti, ti, Z405_TOUCHINPUT_SIZE) == 0 &&
        w->close_touch(w->touch_handle) &&
        w->get_gesture(w->gesture_handle, out_gi) &&
        memcmp(out_gi, gi, Z405_GESTUREINFO_SIZE) == 0 &&
        w->get_extra(w->gesture_handle, 3u, out_ex) &&
        memcmp(out_ex, ex, 3u) == 0 &&
        w->close_gesture(w->gesture_handle)) {
        w->ok = 1;
    }

cleanup:
    if (w->hwnd) {
        w->destroy_win(w->hwnd);
        w->hwnd = NULL;
    }
    w->unreg_cls(wc.lpszClassName, wc.hInstance);
    return w->ok ? 0 : 3;
}

int main(void) {
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(u32 != NULL && is_port_builtin(u32));

    // ------------------------------------------------------------------
    // 1. Strict ordinal-only (-noname) export visibility on user32.dll
    // ------------------------------------------------------------------
    CHECK(GetProcAddress(u32, "SendTouchFrame") == NULL);
    CHECK(GetProcAddress(u32, "SendGesture") == NULL);
    CHECK(GetProcAddress(u32, "#1502") == NULL);
    CHECK(GetProcAddress(u32, "#2506") == NULL);

    BIND_ORD(u32, 1502, pSendTouchFrame, SendTouchFrameFn);
    BIND_ORD(u32, 2506, pSendGesture, SendGestureFn);
    CHECK((void *)pSendTouchFrame != (void *)pSendGesture);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, PeekMessageW, PeekMsgWFn);
    BIND(u32, GetDesktopWindow, GetDesktopWinFn);
    BIND(u32, GetTouchInputInfo, GetTouchInputInfoFn);
    BIND(u32, CloseTouchInputHandle, CloseTouchInputHandleFn);
    BIND(u32, GetGestureInfo, GetGestureInfoFn);
    BIND(u32, GetGestureExtraArgs, GetGestureExtraArgsFn);
    BIND(u32, CloseGestureInfoHandle, CloseGestureInfoHandleFn);

    memset(&g_cb, 0, sizeof(g_cb));
    g_cb.send_touch    = pSendTouchFrame;
    g_cb.send_gesture  = pSendGesture;
    g_cb.get_touch     = pGetTouchInputInfo;
    g_cb.close_touch   = pCloseTouchInputHandle;
    g_cb.get_gesture   = pGetGestureInfo;
    g_cb.get_extra     = pGetGestureExtraArgs;
    g_cb.close_gesture = pCloseGestureInfoHandle;
    g_cb.def_proc      = pDefWindowProcW;

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = main_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroSend405MainCls";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND hwnd_main = pCreateWindowExW(
        0, wc.lpszClassName, L"main", WS_POPUP,
        16, 16, 200, 140, NULL, NULL, hinst, NULL
    );
    HWND hwnd_aux = pCreateWindowExW(
        0, wc.lpszClassName, L"aux", WS_POPUP,
        240, 16, 120, 90, NULL, NULL, hinst, NULL
    );
    CHECK(hwnd_main != NULL && hwnd_aux != NULL);
    g_cb.hwnd_main = hwnd_main;
    g_cb.hwnd_aux  = hwnd_aux;

    // Guarded pages (16 KiB stride works on both 4 KiB and 16 KiB host pages):
    //   region1: [RW (0x0000..0x4000)][RO (0x4000..0x8000)][NOACCESS (0x8000..0xC000)]
    //   region2: [RW (0x0000..0x4000)][NOACCESS (0x4000..0x8000)]
    unsigned char *region1 = (unsigned char *)VirtualAlloc(
        NULL, 3u * Z405_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    unsigned char *region2 = (unsigned char *)VirtualAlloc(
        NULL, 2u * Z405_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(region1 != NULL && region2 != NULL);

    unsigned char *ro_page = region1 + Z405_PAGE_STRIDE;
    unsigned char *na_page = region1 + 2u * Z405_PAGE_STRIDE;
    unsigned char *rw_tail_na = region2 + Z405_PAGE_STRIDE;
    g_cb.ro_page = ro_page;

    // Pre-populate read-only page test payloads BEFORE flipping protection to PAGE_READONLY.
    //  - Flush against the trailing NOACCESS guard page:
    //      * [ro_page + 0x0000]: 56-byte GESTUREINFO with cbSize=56 (also tests RO dst rejection)
    //      * [na_page - 48]:     1-contact TOUCHINPUT flush against guard
    //      * [na_page - 113]:    56-byte GESTUREINFO (cbExtraArgs=0) at unaligned offset
    //      * [na_page - 181]:    56-byte GESTUREINFO (cbExtraArgs=13) at unaligned offset
    //      * [na_page - 205]:    13-byte extra args at unaligned offset
    unsigned char ro_ti_expect[Z405_TOUCHINPUT_SIZE];
    fill_touch(
        ro_ti_expect, -4321, 9876, 0x0102030405060708ULL, 19u,
        Z405_TOUCHEVENTF_DOWN | Z405_TOUCHEVENTF_PRIMARY | Z405_TOUCHEVENTF_INRANGE,
        0x5u, 0x40500u, 0xFEDCBA9876543210ULL, 1200u, 1600u
    );
    unsigned char ro_gi0_expect[Z405_GESTUREINFO_SIZE];
    fill_gesture(
        ro_gi0_expect, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, Z405_GID_PAN,
        hwnd_main, -123, 456, 0u, 77u, 0x1122334455667788ULL, 0u
    );
    unsigned char ro_gi13_expect[Z405_GESTUREINFO_SIZE];
    fill_gesture(
        ro_gi13_expect, Z405_GESTUREINFO_SIZE,
        Z405_GF_BEGIN | Z405_GF_INERTIA | Z405_GF_END, Z405_GID_ZOOM,
        hwnd_main, 320, -240, 0x405u, 9u, 0xAABBCCDDEEFF0011ULL, 13u
    );
    static const unsigned char k_extra13[13] = {
        0x10u, 0x21u, 0x32u, 0x43u, 0x54u, 0x65u, 0x76u,
        0x87u, 0x98u, 0xA9u, 0xBAu, 0xCBu, 0xDCu
    };

    wr_u32(ro_page, 0, Z405_GESTUREINFO_SIZE);
    unsigned char *ro_ti_ptr    = na_page - Z405_TOUCHINPUT_SIZE;
    unsigned char *ro_gi0_ptr   = na_page - 113u; // deliberately unaligned (+3 mod 4)
    unsigned char *ro_gi13_ptr  = na_page - 181u; // deliberately unaligned (+3 mod 4)
    unsigned char *ro_ext13_ptr = na_page - 205u; // deliberately unaligned (+3 mod 4)
    memcpy(ro_ti_ptr, ro_ti_expect, Z405_TOUCHINPUT_SIZE);
    memcpy(ro_gi0_ptr, ro_gi0_expect, Z405_GESTUREINFO_SIZE);
    memcpy(ro_gi13_ptr, ro_gi13_expect, Z405_GESTUREINFO_SIZE);
    memcpy(ro_ext13_ptr, k_extra13, sizeof(k_extra13));

    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, Z405_PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(na_page, Z405_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(rw_tail_na, Z405_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // ------------------------------------------------------------------
    // 2. #1502 SendTouchFrame: synchronous multi-contact round-trip,
    //    unaligned buffers, partial/full reads, CloseTouchInputHandle
    // ------------------------------------------------------------------
    {
        unsigned char multi_raw[3 * Z405_TOUCHINPUT_SIZE + 2];
        memset(multi_raw, 0x42u, sizeof(multi_raw));
        fill_touch(
            multi_raw + 1 + 0 * Z405_TOUCHINPUT_SIZE,
            1000, 2000, 0x1111222233334444ULL, 101u,
            Z405_TOUCHEVENTF_DOWN | Z405_TOUCHEVENTF_PRIMARY, 0x5u, 10u,
            0x0102030405060708ULL, 300u, 400u
        );
        fill_touch(
            multi_raw + 1 + 1 * Z405_TOUCHINPUT_SIZE,
            -5500, 6600, 0x5555666677778888ULL, 102u,
            Z405_TOUCHEVENTF_MOVE | Z405_TOUCHEVENTF_INRANGE, 0x1u, 20u,
            0x8877665544332211ULL, 0u, 0u
        );
        fill_touch(
            multi_raw + 1 + 2 * Z405_TOUCHINPUT_SIZE,
            99999, -88888, 0x9999AAAABBBBCCCCULL, 103u,
            Z405_TOUCHEVENTF_UP, 0x4u, 30u,
            0xDEADBEEFCAFEBABEULL, 750u, 850u
        );
        memcpy(g_cb.expect_touch, multi_raw + 1, 3u * Z405_TOUCHINPUT_SIZE);
        g_cb.touch_mode = TOUCH_MODE_MULTI_INSPECT_CLOSE;

        BOOL ok = pSendTouchFrame(hwnd_main, 3u, multi_raw + 1);
        CHECK(ok == TRUE);
        CHECK(!g_cb.cb_failed);
        CHECK(g_cb.touch_calls == 1);
        CHECK(g_cb.last_touch_wp == 3u);
        CHECK(multi_raw[0] == 0x42u && multi_raw[3u * Z405_TOUCHINPUT_SIZE + 1] == 0x42u);

        // Synchronous dispatch must not leave a queued WM_TOUCH message.
        MSG qmsg;
        memset(&qmsg, 0, sizeof(qmsg));
        CHECK(!pPeekMessageW(&qmsg, hwnd_main, Z405_WM_TOUCH, Z405_WM_TOUCH, PM_NOREMOVE));
    }

    // Read-only page input flush against trailing PAGE_NOACCESS guard page.
    {
        memcpy(g_cb.expect_touch, ro_ti_expect, Z405_TOUCHINPUT_SIZE);
        g_cb.touch_mode = TOUCH_MODE_RO_SINGLE_CLOSE;
        CHECK(pSendTouchFrame(hwnd_main, 1u, ro_ti_ptr) == TRUE);
        CHECK(!g_cb.cb_failed);
        CHECK(g_cb.touch_calls == 2);
    }

    // ------------------------------------------------------------------
    // 3. #1502 SendTouchFrame: DefWindowProcW consumption + deferred close
    // ------------------------------------------------------------------
    {
        unsigned char single_ti[Z405_TOUCHINPUT_SIZE];
        fill_touch(single_ti, 31415, -27182, 0x40500001ULL, 7u, Z405_TOUCHEVENTF_DOWN, 0u, 99u, 0x1234ULL, 50u, 60u);
        memcpy(g_cb.expect_touch, single_ti, Z405_TOUCHINPUT_SIZE);
        g_cb.touch_mode = TOUCH_MODE_DEFPROC;
        CHECK(pSendTouchFrame(hwnd_main, 1u, single_ti) == TRUE);
        CHECK(!g_cb.cb_failed);
        CHECK(g_cb.touch_calls == 3);

        // Leave handle open across SendTouchFrame return; verify snapshot survives caller overwrite
        // and LastError is preserved when WndProc does not touch it.
        g_cb.touch_mode = TOUCH_MODE_KEEP_OPEN;
        g_cb.saved_touch_handle = NULL;
        SetLastError(0x1357u);
        CHECK(pSendTouchFrame(hwnd_main, 1u, single_ti) == TRUE);
        CHECK(GetLastError() == 0x1357u);
        CHECK(!g_cb.cb_failed);
        CHECK(g_cb.touch_calls == 4);
        CHECK(g_cb.saved_touch_handle != NULL);

        memset(single_ti, 0xCCu, sizeof(single_ti));
        unsigned char out_ti[Z405_TOUCHINPUT_SIZE];
        memset(out_ti, 0, sizeof(out_ti));
        CHECK(pGetTouchInputInfo(g_cb.saved_touch_handle, 1u, out_ti, (int)Z405_TOUCHINPUT_SIZE));
        CHECK(memcmp(out_ti, g_cb.expect_touch, Z405_TOUCHINPUT_SIZE) == 0);
        CHECK(pCloseTouchInputHandle(g_cb.saved_touch_handle));
        CHECK(!pCloseTouchInputHandle(g_cb.saved_touch_handle) && GetLastError() == ERROR_INVALID_HANDLE);
    }

    // ------------------------------------------------------------------
    // 4. #2506 SendGesture: synchronous round-trips (cbExtraArgs == 0 via
    //    DefWindowProcW, odd 13-byte extra args via CloseGestureInfoHandle,
    //    boundary dwID 1 & 0x100, snapshot independence & deferred close)
    // ------------------------------------------------------------------
    {
        // Case A: cbExtraArgs == 0, unaligned RO input, DefWindowProcW closes handle.
        memcpy(g_cb.expect_gesture, ro_gi0_expect, Z405_GESTUREINFO_SIZE);
        g_cb.gesture_mode = GESTURE_MODE_ZERO_EXTRA_DEFPROC;
        CHECK(pSendGesture(hwnd_main, ro_gi0_ptr, NULL) == TRUE);
        CHECK(!g_cb.cb_failed);
        CHECK(g_cb.gesture_calls == 1);
        CHECK(g_cb.last_gesture_wp == Z405_GID_PAN);

        MSG qmsg;
        memset(&qmsg, 0, sizeof(qmsg));
        CHECK(!pPeekMessageW(&qmsg, hwnd_main, Z405_WM_GESTURE, Z405_WM_GESTURE, PM_NOREMOVE));

        // Case B: non-zero odd-length cbExtraArgs (13 bytes), unaligned RO inputs,
        // GetGestureInfo + GetGestureExtraArgs + CloseGestureInfoHandle.
        memcpy(g_cb.expect_gesture, ro_gi13_expect, Z405_GESTUREINFO_SIZE);
        memcpy(g_cb.expect_extra, k_extra13, sizeof(k_extra13));
        g_cb.expect_extra_len = (UINT)sizeof(k_extra13);
        g_cb.gesture_mode = GESTURE_MODE_WITH_EXTRA_CLOSE;
        CHECK(pSendGesture(hwnd_main, ro_gi13_ptr, ro_ext13_ptr) == TRUE);
        CHECK(!g_cb.cb_failed);
        CHECK(g_cb.gesture_calls == 2);
        CHECK(g_cb.last_gesture_wp == Z405_GID_ZOOM);

        // Case C: retail inclusive upper bound dwID == 0x100 (256), deferred close,
        // caller overwrites both source buffers immediately after return.
        unsigned char gi_max[Z405_GESTUREINFO_SIZE];
        unsigned char gi_max_copy[Z405_GESTUREINFO_SIZE];
        BYTE ex5[5] = {0x51u, 0x52u, 0x53u, 0x54u, 0x55u};
        BYTE ex5_copy[5];
        memcpy(ex5_copy, ex5, sizeof(ex5));
        fill_gesture(
            gi_max, Z405_GESTUREINFO_SIZE, Z405_GF_END, Z405_GID_MAX_RETAIL,
            hwnd_main, -1, 1, 99u, 100u, 0x0011223344556677ULL, 5u
        );
        memcpy(gi_max_copy, gi_max, sizeof(gi_max));
        g_cb.gesture_mode = GESTURE_MODE_KEEP_OPEN;
        g_cb.saved_gesture_handle = NULL;
        SetLastError(0x2468u);
        CHECK(pSendGesture(hwnd_main, gi_max, ex5) == TRUE);
        CHECK(GetLastError() == 0x2468u);
        CHECK(!g_cb.cb_failed);
        CHECK(g_cb.gesture_calls == 3);
        CHECK(g_cb.last_gesture_wp == Z405_GID_MAX_RETAIL);
        CHECK(g_cb.saved_gesture_handle != NULL);

        memset(gi_max, 0xAAu, sizeof(gi_max));
        memset(ex5, 0xAAu, sizeof(ex5));
        unsigned char out_gi[Z405_GESTUREINFO_SIZE];
        BYTE out_ex5[5] = {0, 0, 0, 0, 0};
        memset(out_gi, 0, sizeof(out_gi));
        wr_u32(out_gi, 0, Z405_GESTUREINFO_SIZE);
        CHECK(pGetGestureInfo(g_cb.saved_gesture_handle, out_gi));
        CHECK(memcmp(out_gi, gi_max_copy, Z405_GESTUREINFO_SIZE) == 0);
        CHECK(pGetGestureExtraArgs(g_cb.saved_gesture_handle, 5u, out_ex5));
        CHECK(memcmp(out_ex5, ex5_copy, 5u) == 0);
        CHECK(pCloseGestureInfoHandle(g_cb.saved_gesture_handle));
        CHECK(!pCloseGestureInfoHandle(g_cb.saved_gesture_handle) && GetLastError() == ERROR_INVALID_HANDLE);
    }

    // ------------------------------------------------------------------
    // 5. Re-entrancy ("no locks across callbacks"):
    //    SendTouchFrame(main) -> WndProc -> SendGesture(aux) -> WndProc -> SendTouchFrame(aux)
    // ------------------------------------------------------------------
    {
        unsigned char ti_outer[Z405_TOUCHINPUT_SIZE];
        fill_touch(ti_outer, 111, 222, 0xA01ULL, 1u, Z405_TOUCHEVENTF_DOWN, 0u, 1u, 0x11ULL, 10u, 20u);
        fill_touch(g_cb.expect_touch_inner, 333, 444, 0xA02ULL, 2u, Z405_TOUCHEVENTF_MOVE, 0u, 2u, 0x22ULL, 30u, 40u);
        fill_gesture(
            g_cb.expect_gesture_inner, Z405_GESTUREINFO_SIZE, 0u, Z405_GID_BEGIN,
            hwnd_aux, 7, -8, 12u, 34u, 0x56789ABCDEF0ULL, 7u
        );
        static const unsigned char k_inner_ex[7] = {0x91u, 0x82u, 0x73u, 0x64u, 0x55u, 0x46u, 0x37u};
        memcpy(g_cb.expect_extra_inner, k_inner_ex, sizeof(k_inner_ex));
        memcpy(g_cb.expect_touch, ti_outer, Z405_TOUCHINPUT_SIZE);

        g_cb.reentrant_seq = 0;
        g_cb.touch_mode = TOUCH_MODE_REENTRANT_OUTER;
        CHECK(pSendTouchFrame(hwnd_main, 1u, ti_outer) == TRUE);
        CHECK(!g_cb.cb_failed);
        CHECK(g_cb.reentrant_seq == 5);
    }

    // ------------------------------------------------------------------
    // 6. Retail negative contracts: invalid / destroyed / desktop /
    //    broadcast / cross-thread HWND -> ERROR_ACCESS_DENIED (5),
    //    parameter validation -> ERROR_INVALID_PARAMETER (87),
    //    cbExtraArgs u32+0x40 overflow -> ERROR_OUTOFMEMORY (14),
    //    checked guest memory -> clean FALSE without callback
    // ------------------------------------------------------------------
    g_cb.touch_mode   = TOUCH_MODE_REJECT;
    g_cb.gesture_mode = GESTURE_MODE_REJECT;
    int touch_before   = g_cb.touch_calls;
    int gesture_before = g_cb.gesture_calls;

    unsigned char valid_ti[Z405_TOUCHINPUT_SIZE];
    fill_touch(valid_ti, 1, 2, 0ULL, 1u, Z405_TOUCHEVENTF_DOWN, 0u, 1u, 0ULL, 0u, 0u);
    unsigned char valid_gi[Z405_GESTUREINFO_SIZE];
    fill_gesture(valid_gi, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, Z405_GID_PAN, hwnd_main, 1, 2, 1u, 1u, 0ULL, 0u);

    HWND hwnd_dead = pCreateWindowExW(
        0, wc.lpszClassName, L"dead", WS_POPUP,
        0, 0, 40, 40, NULL, NULL, hinst, NULL
    );
    CHECK(hwnd_dead != NULL);
    CHECK(pDestroyWindow(hwnd_dead));

    HWND desktop = pGetDesktopWindow();
    HWND bad_hwnds[5] = {
        NULL,
        (HWND)(uintptr_t)0xDEADBEEFULL,
        HWND_BROADCAST,
        desktop,
        hwnd_dead,
    };
    for (size_t i = 0; i < sizeof(bad_hwnds) / sizeof(bad_hwnds[0]); ++i) {
        if (bad_hwnds[i] == NULL && i > 0) {
            continue;
        }
        SetLastError(0u);
        CHECK(pSendTouchFrame(bad_hwnds[i], 1u, valid_ti) == FALSE);
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);

        unsigned char gi_bad_hwnd[Z405_GESTUREINFO_SIZE];
        fill_gesture(gi_bad_hwnd, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, Z405_GID_PAN, bad_hwnds[i], 1, 2, 1u, 1u, 0ULL, 0u);
        SetLastError(0u);
        CHECK(pSendGesture(bad_hwnds[i], gi_bad_hwnd, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    }

    // Retail check precedence: invalid HWND fails ERROR_ACCESS_DENIED before parameter checks.
    SetLastError(0u);
    CHECK(pSendTouchFrame(NULL, 0u, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0u);
    CHECK(pSendGesture(NULL, NULL, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // #1502 SendTouchFrame parameter and checked-memory failures.
    SetLastError(0u);
    CHECK(pSendTouchFrame(hwnd_main, 0u, valid_ti) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pSendTouchFrame(hwnd_main, 0x05555556u, valid_ti) == FALSE); // 0x05555556 * 48 wraps u32
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pSendTouchFrame(hwnd_main, 0xFFFFFFFFu, valid_ti) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pSendTouchFrame(hwnd_main, 1u, NULL) == FALSE);
    CHECK(is_mem_or_param_error(GetLastError()));

    SetLastError(0u);
    CHECK(pSendTouchFrame(hwnd_main, 1u, na_page) == FALSE);
    CHECK(is_mem_or_param_error(GetLastError()));

    SetLastError(0u);
    CHECK(pSendTouchFrame(hwnd_main, 1u, rw_tail_na - 24u) == FALSE); // straddles RW->NOACCESS
    CHECK(is_mem_or_param_error(GetLastError()));

    SetLastError(0u);
    CHECK(pSendTouchFrame(hwnd_main, 2u, rw_tail_na - Z405_TOUCHINPUT_SIZE) == FALSE); // 2nd item in NOACCESS
    CHECK(is_mem_or_param_error(GetLastError()));

    // #2506 SendGesture parameter, overflow, and checked-memory failures.
    SetLastError(0u);
    CHECK(pSendGesture(hwnd_main, NULL, NULL) == FALSE);
    CHECK(is_mem_or_param_error(GetLastError()));

    SetLastError(0u);
    CHECK(pSendGesture(hwnd_main, na_page, NULL) == FALSE);
    CHECK(is_mem_or_param_error(GetLastError()));

    SetLastError(0u);
    CHECK(pSendGesture(hwnd_main, rw_tail_na - 28u, NULL) == FALSE); // straddles RW->NOACCESS
    CHECK(is_mem_or_param_error(GetLastError()));

    // hwndTarget != hwnd -> ERROR_INVALID_PARAMETER (87).
    unsigned char gi_bad[Z405_GESTUREINFO_SIZE];
    fill_gesture(gi_bad, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, Z405_GID_PAN, hwnd_aux, 1, 2, 1u, 1u, 0ULL, 0u);
    SetLastError(0u);
    CHECK(pSendGesture(hwnd_main, gi_bad, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    fill_gesture(gi_bad, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, Z405_GID_PAN, NULL, 1, 2, 1u, 1u, 0ULL, 0u);
    SetLastError(0u);
    CHECK(pSendGesture(hwnd_main, gi_bad, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // dwID outside 1..=256 -> ERROR_INVALID_PARAMETER (87).
    uint32_t bad_ids[3] = {0u, 0x101u, 0xFFFFFFFFu};
    for (size_t i = 0; i < sizeof(bad_ids) / sizeof(bad_ids[0]); ++i) {
        fill_gesture(gi_bad, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, bad_ids[i], hwnd_main, 1, 2, 1u, 1u, 0ULL, 0u);
        SetLastError(0u);
        CHECK(pSendGesture(hwnd_main, gi_bad, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // dwFlags outside 0..=7 (mask 0xFFFFFFF8) -> ERROR_INVALID_PARAMETER (87).
    uint32_t bad_flags[4] = {0x8u, 0x10u, 0x80000000u, 0xFFFFFFFFu};
    for (size_t i = 0; i < sizeof(bad_flags) / sizeof(bad_flags[0]); ++i) {
        fill_gesture(gi_bad, Z405_GESTUREINFO_SIZE, bad_flags[i], Z405_GID_PAN, hwnd_main, 1, 2, 1u, 1u, 0ULL, 0u);
        SetLastError(0u);
        CHECK(pSendGesture(hwnd_main, gi_bad, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // cbExtraArgs vs pExtraArgs consistency -> ERROR_INVALID_PARAMETER (87).
    BYTE dummy_extra[16] = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16};
    SetLastError(0u);
    CHECK(pSendGesture(hwnd_main, valid_gi, dummy_extra) == FALSE); // cbExtraArgs == 0 with non-NULL ptr
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    fill_gesture(gi_bad, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, Z405_GID_PAN, hwnd_main, 1, 2, 1u, 1u, 0ULL, 4u);
    SetLastError(0u);
    CHECK(pSendGesture(hwnd_main, gi_bad, NULL) == FALSE); // cbExtraArgs != 0 with NULL ptr
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // cbExtraArgs + 0x40 u32 wrap -> ERROR_OUTOFMEMORY (14).
    uint32_t wrap_extra[2] = {0xFFFFFFC0u, 0xFFFFFFFFu};
    for (size_t i = 0; i < sizeof(wrap_extra) / sizeof(wrap_extra[0]); ++i) {
        fill_gesture(gi_bad, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, Z405_GID_PAN, hwnd_main, 1, 2, 1u, 1u, 0ULL, wrap_extra[i]);
        SetLastError(0u);
        CHECK(pSendGesture(hwnd_main, gi_bad, dummy_extra) == FALSE);
        CHECK(GetLastError() == ERROR_OUTOFMEMORY);
    }

    // Checked guest memory for pExtraArgs (NOACCESS and RW->NOACCESS straddle).
    fill_gesture(gi_bad, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, Z405_GID_PAN, hwnd_main, 1, 2, 1u, 1u, 0ULL, 16u);
    SetLastError(0u);
    CHECK(pSendGesture(hwnd_main, gi_bad, na_page) == FALSE);
    CHECK(is_mem_or_param_error(GetLastError()));

    SetLastError(0u);
    CHECK(pSendGesture(hwnd_main, gi_bad, rw_tail_na - 8u) == FALSE);
    CHECK(is_mem_or_param_error(GetLastError()));

    CHECK(g_cb.touch_calls == touch_before);
    CHECK(g_cb.gesture_calls == gesture_before);
    CHECK(!g_cb.cb_failed);

    // ------------------------------------------------------------------
    // 7. Cross-thread HWND rejection (ERROR_ACCESS_DENIED = 5) and
    //    cross-thread handle isolation
    // ------------------------------------------------------------------
    {
        WorkerCtx wctx;
        memset(&wctx, 0, sizeof(wctx));
        wctx.send_touch    = pSendTouchFrame;
        wctx.send_gesture  = pSendGesture;
        wctx.get_touch     = pGetTouchInputInfo;
        wctx.close_touch   = pCloseTouchInputHandle;
        wctx.get_gesture   = pGetGestureInfo;
        wctx.get_extra     = pGetGestureExtraArgs;
        wctx.close_gesture = pCloseGestureInfoHandle;
        wctx.reg_cls       = pRegisterClassExW;
        wctx.unreg_cls     = pUnregisterClassW;
        wctx.create_win    = pCreateWindowExW;
        wctx.destroy_win   = pDestroyWindow;
        wctx.def_proc      = pDefWindowProcW;
        wctx.ev_ready         = CreateEventA(NULL, TRUE, FALSE, NULL);
        wctx.ev_cross_tested  = CreateEventA(NULL, TRUE, FALSE, NULL);
        wctx.ev_handles_ready = CreateEventA(NULL, TRUE, FALSE, NULL);
        wctx.ev_finish        = CreateEventA(NULL, TRUE, FALSE, NULL);
        CHECK(wctx.ev_ready && wctx.ev_cross_tested && wctx.ev_handles_ready && wctx.ev_finish);

        HANDLE th = CreateThread(NULL, 0, worker_thread, &wctx, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(wctx.ev_ready, 5000) == WAIT_OBJECT_0);
        CHECK(wctx.hwnd != NULL);

        // Main thread cannot SendTouchFrame or SendGesture to worker's window.
        SetLastError(0u);
        CHECK(pSendTouchFrame(wctx.hwnd, 1u, valid_ti) == FALSE);
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);

        unsigned char gi_worker[Z405_GESTUREINFO_SIZE];
        fill_gesture(gi_worker, Z405_GESTUREINFO_SIZE, Z405_GF_BEGIN, Z405_GID_PAN, wctx.hwnd, 1, 2, 1u, 1u, 0ULL, 0u);
        SetLastError(0u);
        CHECK(pSendGesture(wctx.hwnd, gi_worker, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(wctx.touch_seen == 0 && wctx.gesture_seen == 0);

        SetEvent(wctx.ev_cross_tested);
        CHECK(WaitForSingleObject(wctx.ev_handles_ready, 5000) == WAIT_OBJECT_0);
        CHECK(wctx.touch_handle != NULL && wctx.gesture_handle != NULL);

        // Cross-thread handle reads/closes must fail with ERROR_ACCESS_DENIED.
        unsigned char probe_ti[Z405_TOUCHINPUT_SIZE];
        unsigned char probe_gi[Z405_GESTUREINFO_SIZE];
        BYTE probe_ex[3];
        memset(probe_gi, 0, sizeof(probe_gi));
        wr_u32(probe_gi, 0, Z405_GESTUREINFO_SIZE);

        CHECK(!pGetTouchInputInfo(wctx.touch_handle, 1u, probe_ti, (int)Z405_TOUCHINPUT_SIZE) &&
              GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(!pCloseTouchInputHandle(wctx.touch_handle) && GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(!pGetGestureInfo(wctx.gesture_handle, probe_gi) && GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(!pGetGestureExtraArgs(wctx.gesture_handle, 3u, probe_ex) && GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(!pCloseGestureInfoHandle(wctx.gesture_handle) && GetLastError() == ERROR_ACCESS_DENIED);

        SetEvent(wctx.ev_finish);
        CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
        CHECK(wctx.ok == 1);

        CloseHandle(th);
        CloseHandle(wctx.ev_ready);
        CloseHandle(wctx.ev_cross_tested);
        CloseHandle(wctx.ev_handles_ready);
        CloseHandle(wctx.ev_finish);
        g_worker = NULL;
    }

    // ------------------------------------------------------------------
    // 8. Bounded handle churn (64 touch + 64 gesture round-trips)
    // ------------------------------------------------------------------
    for (uint32_t i = 0; i < 64u; ++i) {
        unsigned char ti_i[Z405_TOUCHINPUT_SIZE];
        fill_touch(ti_i, (int32_t)i * 10, -(int32_t)i * 5, (uint64_t)i, i + 1u, Z405_TOUCHEVENTF_MOVE, 0u, i, (uint64_t)i * 3ULL, 0u, 0u);
        memcpy(g_cb.expect_touch, ti_i, Z405_TOUCHINPUT_SIZE);
        g_cb.touch_mode = (i & 1u) ? TOUCH_MODE_CHURN_DEFPROC : TOUCH_MODE_CHURN_CLOSE;
        CHECK(pSendTouchFrame(hwnd_main, 1u, ti_i) == TRUE);
        CHECK(!g_cb.cb_failed);

        unsigned char gi_i[Z405_GESTUREINFO_SIZE];
        fill_gesture(gi_i, Z405_GESTUREINFO_SIZE, (i & 7u), (i % Z405_GID_MAX_RETAIL) + 1u, hwnd_main, (int16_t)i, (int16_t)-(int)i, i, i + 10u, (uint64_t)i * 17ULL, 0u);
        memcpy(g_cb.expect_gesture, gi_i, Z405_GESTUREINFO_SIZE);
        g_cb.gesture_mode = (i & 1u) ? GESTURE_MODE_CHURN_DEFPROC : GESTURE_MODE_CHURN_CLOSE;
        CHECK(pSendGesture(hwnd_main, gi_i, NULL) == TRUE);
        CHECK(!g_cb.cb_failed);
    }

    CHECK(VirtualFree(region1, 0, MEM_RELEASE));
    CHECK(VirtualFree(region2, 0, MEM_RELEASE));
    CHECK(pDestroyWindow(hwnd_aux));
    CHECK(pDestroyWindow(hwnd_main));
    CHECK(pUnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_send405");
    return 0;
}
