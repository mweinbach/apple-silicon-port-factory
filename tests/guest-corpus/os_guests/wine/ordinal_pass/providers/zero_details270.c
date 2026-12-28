// Dynamic Win64 guest test for mapi32.dll & mapistub.dll BMAPIDetails (ord 227).
//
// Exercises:
//   - Named + ordinal (#227) resolution on both mapi32.dll and mapistub.dll
//   - Verified 5-argument Win64 ABI (LHANDLE, ULONG, VbRecip*, FLAGS, ULONG)
//     and 0x28-byte standalone top-level VbRecip ANSI byte-BSTR + EncodeID layout
//   - Negative, guard-page, and headless-refusal cases (no guest hook installed):
//       * non-zero ulReserved, unsupported flags, NULL/guard/straddling VbRecip
//       * invalid VbRecip fields (ulReserved, ulRecipClass, EID mismatch/bad codec,
//         guard-boundary BSTR), invalid session, invalid owner HWND
//       * empty/unknown recipient, ambiguous display name across mailbox identities
//       * headless refusal without hook -> MAPI_E_NOT_SUPPORTED + LastError 1459
//   - Positive interactive modal dialog cases via real guest WH_CALLWNDPROC hook
//     and real Button BM_CLICK / WM_CLOSE / WM_COMMAND messages (zero host UI):
//       * BMAPIResolveName -> BMAPIDetails OK/Cancel/WM_CLOSE + owner modal disable
//       * MAPI_AB_NOMODIFY via mapistub.dll #227 (Read-Only caption & body)
//       * MAPISaveMail -> BMAPIReadMail -> BMAPIGetReadMail originator -> BMAPIDetails
//       * EntryID-only lookup in unaligned (+1) PAGE_READONLY VbRecip + session isolation
//       * Display-name lookup & deduplication of custom mailbox identity + deletion
//       * Address disambiguation of ambiguous display name
//       * Reentrant BMAPIDetails inside hook (MAPI_E_FAILURE, no deadlock)
//       * MAPILogoff inside hook -> post-dialog MAPI_E_INVALID_SESSION (no deadlock)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define SUCCESS_SUCCESS                          0u
#define MAPI_USER_ABORT                          1u
#define MAPI_E_FAILURE                           2u
#define MAPI_E_UNKNOWN_RECIPIENT                 14u
#define MAPI_E_INVALID_SESSION                   19u
#define MAPI_E_AMBIGUOUS_RECIPIENT               21u
#define MAPI_E_INVALID_RECIPS                    25u
#define MAPI_E_NOT_SUPPORTED                     26u

#define MAPI_ORIG                                0u
#define MAPI_TO                                  1u
#define MAPI_CC                                  2u
#define MAPI_BCC                                 3u

#define MAPI_AB_NOMODIFY                         0x00000400u

#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_WH_CALLWNDPROC                         4
#define G_WM_CLOSE                               0x0010u
#define G_WM_SHOWWINDOW                          0x0018u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u

#define G_IDICON                                 20
#define G_IDTEXT                                 0xFFFF

typedef ULONG_PTR LHANDLE_64;
typedef WCHAR *BSTR_64;

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

typedef struct {
    ULONG   ulReserved;
    ULONG   _pad0;
    BSTR_64 bstrSubject;
    BSTR_64 bstrNoteText;
    BSTR_64 bstrMessageType;
    BSTR_64 bstrDateReceived;
    BSTR_64 bstrConversationID;
    ULONG   flFlags;
    ULONG   nRecipCount;
    ULONG   nFileCount;
    ULONG   _pad1;
} GuestVbMessage;

typedef struct {
    ULONG   ulReserved;
    ULONG   ulRecipClass;
    BSTR_64 bstrName;
    BSTR_64 bstrAddress;
    ULONG   ulEIDSize;
    ULONG   _pad;
    BSTR_64 bstrEID;
} GuestVbRecip;

typedef struct {
    ULONG  cElements;
    LONG   lLbound;
} GuestSafeArrayBound;

typedef struct {
    WORD                cDims;
    WORD                fFeatures;
    ULONG               cbElements;
    ULONG               cLocks;
    ULONG               _pad;
    LPVOID              pvData;
    GuestSafeArrayBound rgsabound[1];
} GuestSafeArray;

typedef struct {
    ULONG  ulReserved;
    ULONG  ulRecipClass;
    LPSTR  lpszName;
    LPSTR  lpszAddress;
    ULONG  ulEIDSize;
    ULONG  _pad;
    LPVOID lpEntryID;
} GuestMapiRecipDesc;

typedef struct {
    ULONG               ulReserved;
    ULONG               _pad0;
    LPSTR               lpszSubject;
    LPSTR               lpszNoteText;
    LPSTR               lpszMessageType;
    LPSTR               lpszDateReceived;
    LPSTR               lpszConversationID;
    ULONG               flFlags;
    ULONG               _pad1;
    GuestMapiRecipDesc *lpOriginator;
    ULONG               nRecipCount;
    ULONG               _pad2;
    GuestMapiRecipDesc *lpRecips;
    ULONG               nFileCount;
    ULONG               _pad3;
    LPVOID              lpFiles;
} GuestMapiMessage;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");
_Static_assert(sizeof(GuestVbMessage) == 0x40, "VB_Message Win64 size");
_Static_assert(sizeof(GuestVbRecip) == 0x28, "VB_Recip Win64 size");
_Static_assert(offsetof(GuestVbRecip, ulRecipClass) == 0x04, "VB_Recip.ulRecipClass");
_Static_assert(offsetof(GuestVbRecip, bstrName) == 0x08, "VB_Recip.bstrName");
_Static_assert(offsetof(GuestVbRecip, bstrAddress) == 0x10, "VB_Recip.bstrAddress");
_Static_assert(offsetof(GuestVbRecip, ulEIDSize) == 0x18, "VB_Recip.ulEIDSize");
_Static_assert(offsetof(GuestVbRecip, bstrEID) == 0x20, "VB_Recip.bstrEID");
_Static_assert(sizeof(GuestMapiRecipDesc) == 0x28, "MapiRecipDesc Win64 size");
_Static_assert(sizeof(GuestMapiMessage) == 0x60, "MapiMessage Win64 size");

typedef ULONG (WINAPI *fn_BMAPIDetails)(
    LHANDLE_64, ULONG, GuestVbRecip *, ULONG, ULONG
);
typedef ULONG (WINAPI *fn_BMAPIResolveName)(
    LHANDLE_64, ULONG, BSTR_64, ULONG, ULONG, GuestVbRecip *
);
typedef ULONG (WINAPI *fn_BMAPIReadMail)(
    ULONG_PTR *, ULONG *, ULONG *, LHANDLE_64, ULONG, BSTR_64 *, ULONG, ULONG
);
typedef ULONG (WINAPI *fn_BMAPIGetReadMail)(
    ULONG, GuestVbMessage *, GuestSafeArray **, GuestSafeArray **, GuestVbRecip *
);
typedef ULONG (WINAPI *fn_MAPILogon)(ULONG_PTR, LPSTR, LPSTR, ULONG, ULONG, LHANDLE_64 *);
typedef ULONG (WINAPI *fn_MAPILogoff)(LHANDLE_64, ULONG_PTR, ULONG, ULONG);
typedef ULONG (WINAPI *fn_MAPISaveMail)(LHANDLE_64, ULONG_PTR, GuestMapiMessage *, ULONG, ULONG, LPSTR);
typedef ULONG (WINAPI *fn_MAPIDeleteMail)(LHANDLE_64, ULONG_PTR, LPSTR, ULONG, ULONG);

typedef BSTR_64 (WINAPI *fn_SysAllocStringByteLen)(LPCSTR, UINT);
typedef void    (WINAPI *fn_SysFreeString)(BSTR_64);
typedef HRESULT (WINAPI *fn_SafeArrayAllocDescriptor)(UINT, GuestSafeArray **);
typedef HRESULT (WINAPI *fn_SafeArrayAllocData)(GuestSafeArray *);
typedef HRESULT (WINAPI *fn_SafeArrayAccessData)(GuestSafeArray *, LPVOID *);
typedef HRESULT (WINAPI *fn_SafeArrayUnaccessData)(GuestSafeArray *);
typedef HRESULT (WINAPI *fn_SafeArrayDestroy)(GuestSafeArray *);

typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetDlgCtrlID)(HWND);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef HWND    (WINAPI *fn_GetFocus)(void);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);

static fn_BMAPIDetails          g_BMAPIDetails    = NULL;
static fn_MAPILogoff            g_MAPILogoff      = NULL;
static fn_SysAllocStringByteLen g_SysAllocByteLen = NULL;
static fn_SysFreeString         g_SysFreeString   = NULL;
static fn_CallNextHookEx        g_CallNextHookEx  = NULL;
static fn_GetDlgItem            g_GetDlgItem      = NULL;
static fn_GetDlgCtrlID          g_GetDlgCtrlID    = NULL;
static fn_GetWindowTextW        g_GetWindowTextW  = NULL;
static fn_GetFocus              g_GetFocus        = NULL;
static fn_PostMessageW          g_PostMessageW    = NULL;
static fn_IsWindowEnabled       g_IsWindowEnabled = NULL;

static BSTR_64 make_bstr_a(const char *s) {
    return g_SysAllocByteLen(s, (UINT)strlen(s));
}

static void free_vb_recip(GuestVbRecip *r) {
    if (r->bstrName)    g_SysFreeString(r->bstrName);
    if (r->bstrAddress) g_SysFreeString(r->bstrAddress);
    if (r->bstrEID)     g_SysFreeString(r->bstrEID);
    memset(r, 0, sizeof(*r));
}

static void free_vb_msg(GuestVbMessage *m) {
    if (m->bstrSubject)        g_SysFreeString(m->bstrSubject);
    if (m->bstrNoteText)       g_SysFreeString(m->bstrNoteText);
    if (m->bstrMessageType)    g_SysFreeString(m->bstrMessageType);
    if (m->bstrDateReceived)   g_SysFreeString(m->bstrDateReceived);
    if (m->bstrConversationID) g_SysFreeString(m->bstrConversationID);
    memset(m, 0, sizeof(*m));
}

enum {
    ACT_CLICK_BUTTON = 0,
    ACT_CLOSE        = 1,
    ACT_COMMAND_ID   = 2,
    ACT_REENTRANT    = 3,
    ACT_LOGOFF       = 4
};

static volatile BOOL g_hook_armed         = FALSE;
static volatile BOOL g_hook_fired         = FALSE;
static int           g_hook_action        = ACT_CLICK_BUTTON;
static int           g_hook_button_id     = IDOK;
static HWND          g_hook_owner_check   = NULL;
static LHANDLE_64    g_hook_logoff_sess   = 0;
static ULONG         g_cap_reentrant_rc   = 0xFFFFFFFFu;
static BOOL          g_cap_owner_disabled = FALSE;
static BOOL          g_cap_has_icon       = FALSE;
static int           g_cap_focus_id       = 0;
static WCHAR         g_cap_title[256];
static WCHAR         g_cap_body[2048];

static void arm_hook(int action, int button_id, HWND owner_check, LHANDLE_64 logoff_sess) {
    g_hook_fired         = FALSE;
    g_hook_action        = action;
    g_hook_button_id     = button_id;
    g_hook_owner_check   = owner_check;
    g_hook_logoff_sess   = logoff_sess;
    g_cap_reentrant_rc   = 0xFFFFFFFFu;
    g_cap_owner_disabled = FALSE;
    g_cap_has_icon       = FALSE;
    g_cap_focus_id       = 0;
    g_cap_title[0]       = 0;
    g_cap_body[0]        = 0;
    g_hook_armed         = TRUE;
}

static LRESULT CALLBACK guest_details_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_hook_armed && !g_hook_fired) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            HWND htxt = g_GetDlgItem(hdlg, G_IDTEXT);
            if (htxt != NULL) {
                g_hook_fired = TRUE;
                g_GetWindowTextW(hdlg, g_cap_title, 255);
                g_GetWindowTextW(htxt, g_cap_body, 2047);
                g_cap_has_icon = (g_GetDlgItem(hdlg, G_IDICON) != NULL);
                HWND hfocus = g_GetFocus();
                g_cap_focus_id = hfocus ? g_GetDlgCtrlID(hfocus) : 0;
                if (g_hook_owner_check != NULL) {
                    g_cap_owner_disabled = !g_IsWindowEnabled(g_hook_owner_check);
                }

                if (g_hook_action == ACT_CLICK_BUTTON) {
                    HWND hbtn = g_GetDlgItem(hdlg, g_hook_button_id);
                    if (hbtn != NULL) {
                        g_PostMessageW(hbtn, G_BM_CLICK, 0, 0);
                    }
                } else if (g_hook_action == ACT_CLOSE) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (g_hook_action == ACT_COMMAND_ID) {
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)g_hook_button_id, 0);
                } else if (g_hook_action == ACT_REENTRANT) {
                    g_cap_reentrant_rc = g_BMAPIDetails(0, 0, NULL, 0, 0);
                    HWND hbtn = g_GetDlgItem(hdlg, IDOK);
                    if (hbtn != NULL) {
                        g_PostMessageW(hbtn, G_BM_CLICK, 0, 0);
                    }
                } else if (g_hook_action == ACT_LOGOFF) {
                    g_MAPILogoff(g_hook_logoff_sess, 0, 0, 0);
                    HWND hbtn = g_GetDlgItem(hdlg, IDOK);
                    if (hbtn != NULL) {
                        g_PostMessageW(hbtn, G_BM_CLICK, 0, 0);
                    }
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

int main(void) {
    HMODULE k32  = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32  = LoadLibraryW(L"user32.dll");
    HMODULE ole  = LoadLibraryA("oleaut32.dll");
    HMODULE mapi = LoadLibraryA("mapi32.dll");
    HMODULE stub = LoadLibraryA("mapistub.dll");
    CHECK(k32 && u32 && ole && mapi && stub);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(ole)
          && is_port_builtin(mapi) && is_port_builtin(stub));

    /* Verify named + ordinal (#227) resolution on both mapi32.dll and mapistub.dll. */
    GET(mapi, fn_BMAPIDetails, BMAPIDetails);
    fn_BMAPIDetails pMapiOrd227 = (fn_BMAPIDetails)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(227));
    fn_BMAPIDetails pStubName   = (fn_BMAPIDetails)(void *)GetProcAddress(stub, "BMAPIDetails");
    fn_BMAPIDetails pStubOrd227 = (fn_BMAPIDetails)(void *)GetProcAddress(stub, MAKEINTRESOURCEA(227));
    CHECK(pMapiOrd227 == pBMAPIDetails);
    CHECK(pStubName && pStubOrd227 == pStubName);

    GET(mapi, fn_BMAPIResolveName, BMAPIResolveName);
    GET(mapi, fn_BMAPIReadMail, BMAPIReadMail);
    GET(mapi, fn_BMAPIGetReadMail, BMAPIGetReadMail);
    GET(mapi, fn_MAPILogon, MAPILogon);
    GET(mapi, fn_MAPILogoff, MAPILogoff);
    GET(mapi, fn_MAPISaveMail, MAPISaveMail);
    GET(mapi, fn_MAPIDeleteMail, MAPIDeleteMail);

    GET(ole, fn_SysAllocStringByteLen, SysAllocStringByteLen);
    GET(ole, fn_SysFreeString, SysFreeString);
    GET(ole, fn_SafeArrayAllocDescriptor, SafeArrayAllocDescriptor);
    GET(ole, fn_SafeArrayAllocData, SafeArrayAllocData);
    GET(ole, fn_SafeArrayAccessData, SafeArrayAccessData);
    GET(ole, fn_SafeArrayUnaccessData, SafeArrayUnaccessData);
    GET(ole, fn_SafeArrayDestroy, SafeArrayDestroy);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetDlgCtrlID, GetDlgCtrlID);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);

    g_BMAPIDetails    = pBMAPIDetails;
    g_MAPILogoff      = pMAPILogoff;
    g_SysAllocByteLen = pSysAllocStringByteLen;
    g_SysFreeString   = pSysFreeString;
    g_CallNextHookEx  = pCallNextHookEx;
    g_GetDlgItem      = pGetDlgItem;
    g_GetDlgCtrlID    = pGetDlgCtrlID;
    g_GetWindowTextW  = pGetWindowTextW;
    g_GetFocus        = pGetFocus;
    g_PostMessageW    = pPostMessageW;
    g_IsWindowEnabled = pIsWindowEnabled;

    LHANDLE_64 session = 0;
    LHANDLE_64 other_session = 0;
    CHECK(pMAPILogon(0, NULL, NULL, 0, 0, &session) == SUCCESS_SUCCESS && session != 0);
    CHECK(pMAPILogon(0, NULL, NULL, 0, 0, &other_session) == SUCCESS_SUCCESS && other_session != 0);

    /* Stage guest mailbox identities in `session` via MAPISaveMail. */
    BYTE alice_eid[6] = { 0x01, 0x00, 0xAB, 0xCD, 0xEF, 0x42 };
    GuestMapiRecipDesc orig = {
        0, MAPI_ORIG, (LPSTR)"Alice Originator", (LPSTR)"SMTP:alice@example.invalid",
        (ULONG)sizeof(alice_eid), 0, alice_eid
    };
    GuestMapiRecipDesc recips[3] = {
        { 0, MAPI_TO,  (LPSTR)"Shared Name", (LPSTR)"SMTP:shared1@example.invalid", 0, 0, NULL },
        { 0, MAPI_CC,  (LPSTR)"Shared Name", (LPSTR)"SMTP:shared2@example.invalid", 0, 0, NULL },
        { 0, MAPI_BCC, (LPSTR)"Bob Custom",  (LPSTR)"EX:/o=Local/cn=Bob",           0, 0, NULL }
    };
    GuestMapiMessage msg1 = {
        0, 0, (LPSTR)"Mailbox Subject", (LPSTR)"Mailbox Body",
        NULL, NULL, NULL, 0, 0, &orig, 3, 0, recips, 0, 0, NULL
    };
    char msg1_id[64] = {0};
    CHECK(pMAPISaveMail(session, 0, &msg1, 0, 0, msg1_id) == SUCCESS_SUCCESS);
    CHECK(msg1_id[0] != 0);

    /* Save a second message repeating Bob Custom to verify identity deduplication. */
    GuestMapiRecipDesc bob_dup = {
        0, MAPI_TO, (LPSTR)"Bob Custom", (LPSTR)"EX:/o=Local/cn=Bob", 0, 0, NULL
    };
    GuestMapiMessage msg2 = {
        0, 0, (LPSTR)"Second Subject", (LPSTR)"Second Body",
        NULL, NULL, NULL, 0, 0, NULL, 1, 0, &bob_dup, 0, 0, NULL
    };
    char msg2_id[64] = {0};
    CHECK(pMAPISaveMail(session, 0, &msg2, 0, 0, msg2_id) == SUCCESS_SUCCESS);

    /* --------------------------------------------------------------------- */
    /* 1. Negative, validation, guard-page, and headless-refusal cases       */
    /* --------------------------------------------------------------------- */
    GuestVbRecip valid_smtp = {0};
    valid_smtp.ulRecipClass = MAPI_TO;
    valid_smtp.bstrName     = make_bstr_a("Carol Local");
    valid_smtp.bstrAddress  = make_bstr_a("SMTP:carol@example.invalid");
    CHECK(valid_smtp.bstrName && valid_smtp.bstrAddress);

    CHECK(pBMAPIDetails(0, 0, &valid_smtp, 0, 1u) == MAPI_E_FAILURE);
    CHECK(pBMAPIDetails(0, 0, &valid_smtp, 0x80000000u, 0u) == MAPI_E_NOT_SUPPORTED);
    CHECK(pBMAPIDetails(0, 0, NULL, 0u, 0u) == MAPI_E_FAILURE);

    valid_smtp.ulReserved = 1u;
    CHECK(pBMAPIDetails(0, 0, &valid_smtp, 0u, 0u) == MAPI_E_INVALID_RECIPS);
    valid_smtp.ulReserved = 0u;

    valid_smtp.ulRecipClass = 4u;
    CHECK(pBMAPIDetails(0, 0, &valid_smtp, 0u, 0u) == MAPI_E_INVALID_RECIPS);
    valid_smtp.ulRecipClass = MAPI_TO;

    /* Invalid EID metadata & corrupt EncodeID codec. */
    valid_smtp.ulEIDSize = 8u;
    CHECK(pBMAPIDetails(session, 0, &valid_smtp, 0u, 0u) == MAPI_E_INVALID_RECIPS);
    BSTR_64 empty_bstr = make_bstr_a("");
    valid_smtp.bstrEID = empty_bstr;
    CHECK(pBMAPIDetails(session, 0, &valid_smtp, 0u, 0u) == MAPI_E_INVALID_RECIPS);
    g_SysFreeString(empty_bstr);
    BSTR_64 bad_eid = make_bstr_a("!!!corrupt-eid!!!");
    valid_smtp.bstrEID = bad_eid;
    CHECK(pBMAPIDetails(session, 0, &valid_smtp, 0u, 0u) == MAPI_E_INVALID_RECIPS);
    g_SysFreeString(bad_eid);
    valid_smtp.ulEIDSize = 0u;
    valid_smtp.bstrEID   = NULL;

    /* Invalid session & invalid owner HWND. */
    CHECK(pBMAPIDetails((LHANDLE_64)0xDEADu, 0, &valid_smtp, 0u, 0u) == MAPI_E_INVALID_SESSION);
    CHECK(pBMAPIDetails(0, 0xDEADBEEFu, &valid_smtp, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    /* Empty, unknown, and ambiguous recipients. */
    GuestVbRecip probe = {0};
    probe.ulRecipClass = MAPI_TO;
    CHECK(pBMAPIDetails(session, 0, &probe, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);

    probe.bstrName = make_bstr_a("Nobody Known");
    CHECK(pBMAPIDetails(session, 0, &probe, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);
    g_SysFreeString(probe.bstrName);
    probe.bstrName = NULL;

    probe.bstrAddress = make_bstr_a("EX:/o=Local/cn=Missing");
    CHECK(pBMAPIDetails(session, 0, &probe, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);
    g_SysFreeString(probe.bstrAddress);
    probe.bstrAddress = NULL;

    probe.bstrName = make_bstr_a("Shared Name");
    CHECK(pBMAPIDetails(session, 0, &probe, 0u, 0u) == MAPI_E_AMBIGUOUS_RECIPIENT);
    g_SysFreeString(probe.bstrName);
    probe.bstrName = NULL;

    /* 0x4000 PAGE_NOACCESS guard boundaries on VbRecip and BSTR fields. */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(pBMAPIDetails(0, 0, (GuestVbRecip *)(void *)guard, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(pBMAPIDetails(0, 0, (GuestVbRecip *)(void *)(guard - 8), 0u, 0u) == MAPI_E_FAILURE);

    /* BSTR sitting right at guard with 0-length prefix 4 bytes earlier must still be rejected. */
    uint32_t zero_len = 0;
    memcpy(guard - 4, &zero_len, sizeof(zero_len));
    GuestVbRecip bad_bstr = {0};
    bad_bstr.ulRecipClass = MAPI_TO;
    bad_bstr.bstrName = (BSTR_64)(void *)guard;
    CHECK(pBMAPIDetails(0, 0, &bad_bstr, 0u, 0u) == MAPI_E_INVALID_RECIPS);

    /* Headless without any guest hook MUST refuse cleanly (zero headless auto-accept). */
    CHECK(pBMAPIDetails(0, 0, &valid_smtp, 0u, 0u) == MAPI_E_NOT_SUPPORTED);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pBMAPIDetails(session, 0, &valid_smtp, MAPI_AB_NOMODIFY, 0u) == MAPI_E_NOT_SUPPORTED);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    free_vb_recip(&valid_smtp);

    /* --------------------------------------------------------------------- */
    /* 2. Positive interactive modal dialog tests via guest WH_CALLWNDPROC   */
    /* --------------------------------------------------------------------- */
    HWND owner = pCreateWindowExW(
        0, L"Static", L"MAPI Details Owner", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(owner != NULL);
    ULONG owner_u32 = (ULONG)(uintptr_t)owner;

    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_details_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* 2a. BMAPIResolveName -> BMAPIDetails OK + owner modal disable/re-enable + immutability. */
    BSTR_64 q_carol = make_bstr_a("carol@example.invalid");
    GuestVbRecip resolved = {0};
    CHECK(pBMAPIResolveName(0, 0, q_carol, 0u, 0u, &resolved) == SUCCESS_SUCCESS);
    BSTR_64 saved_name_ptr = resolved.bstrName;
    BSTR_64 saved_addr_ptr = resolved.bstrAddress;

    arm_hook(ACT_CLICK_BUTTON, IDOK, owner, 0);
    ULONG rc = pBMAPIDetails(0, owner_u32, &resolved, 0u, 0u);
    g_hook_armed = FALSE;
    CHECK(rc == SUCCESS_SUCCESS);
    CHECK(g_hook_fired && g_cap_has_icon && g_cap_owner_disabled);
    CHECK(g_cap_focus_id == IDOK);
    CHECK(pIsWindowEnabled(owner));
    CHECK(wcscmp(g_cap_title, L"Recipient Details") == 0);
    CHECK(wcsstr(g_cap_body, L"Name: carol@example.invalid") != NULL);
    CHECK(wcsstr(g_cap_body, L"Address: SMTP:carol@example.invalid") != NULL);
    CHECK(wcsstr(g_cap_body, L"Class: To") != NULL);
    CHECK(wcsstr(g_cap_body, L"Entry ID: (none)") != NULL);
    CHECK(wcsstr(g_cap_body, L"Access: Standard") != NULL);
    CHECK(resolved.bstrName == saved_name_ptr && resolved.bstrAddress == saved_addr_ptr);

    /* 2b. Cancel button & WM_CLOSE both return MAPI_USER_ABORT. */
    arm_hook(ACT_CLICK_BUTTON, IDCANCEL, owner, 0);
    rc = pBMAPIDetails(0, owner_u32, &resolved, 0u, 0u);
    g_hook_armed = FALSE;
    CHECK(rc == MAPI_USER_ABORT && g_hook_fired);
    CHECK(pIsWindowEnabled(owner));

    arm_hook(ACT_CLOSE, 0, NULL, 0);
    rc = pBMAPIDetails(0, 0, &resolved, 0u, 0u);
    g_hook_armed = FALSE;
    CHECK(rc == MAPI_USER_ABORT && g_hook_fired);

    /* 2c. MAPI_AB_NOMODIFY via mapistub.dll #227 + WM_COMMAND(IDOK). */
    arm_hook(ACT_COMMAND_ID, IDOK, NULL, 0);
    rc = pStubOrd227(0, 0, &resolved, MAPI_AB_NOMODIFY, 0u);
    g_hook_armed = FALSE;
    CHECK(rc == SUCCESS_SUCCESS && g_hook_fired);
    CHECK(wcscmp(g_cap_title, L"Recipient Details (Read-Only)") == 0);
    CHECK(wcsstr(g_cap_body, L"Access: Read-only") != NULL);

    g_SysFreeString(q_carol);
    free_vb_recip(&resolved);

    /* 2d. Round-trip saved message originator via BMAPIReadMail + BMAPIGetReadMail -> BMAPIDetails. */
    BSTR_64 b_msg1_id = make_bstr_a(msg1_id);
    ULONG_PTR h_msg = 0;
    ULONG n_recips = 0, n_files = 0;
    CHECK(pBMAPIReadMail(&h_msg, &n_recips, &n_files, session, 0, &b_msg1_id, 0x80u, 0u) == SUCCESS_SUCCESS);
    CHECK(h_msg != 0 && n_recips == 3 && n_files == 0);

    GuestSafeArray *sa_recips = NULL;
    CHECK(pSafeArrayAllocDescriptor(1, &sa_recips) == S_OK && sa_recips != NULL);
    sa_recips->cbElements = (ULONG)sizeof(GuestVbRecip);
    sa_recips->rgsabound[0].cElements = 3;
    sa_recips->rgsabound[0].lLbound = 0;
    CHECK(pSafeArrayAllocData(sa_recips) == S_OK);

    GuestVbMessage vb_msg = {0};
    GuestVbRecip vb_orig = {0};
    CHECK(pBMAPIGetReadMail((ULONG)h_msg, &vb_msg, &sa_recips, NULL, &vb_orig) == SUCCESS_SUCCESS);
    CHECK(vb_orig.ulEIDSize > 0 && vb_orig.bstrEID != NULL);

    arm_hook(ACT_CLICK_BUTTON, IDOK, NULL, 0);
    rc = pBMAPIDetails(session, 0, &vb_orig, MAPI_AB_NOMODIFY, 0u);
    g_hook_armed = FALSE;
    CHECK(rc == SUCCESS_SUCCESS && g_hook_fired);
    CHECK(wcsstr(g_cap_body, L"Name: Alice Originator") != NULL);
    CHECK(wcsstr(g_cap_body, L"Address: SMTP:alice@example.invalid") != NULL);
    CHECK(wcsstr(g_cap_body, L"Class: Originator") != NULL);
    CHECK(wcsstr(g_cap_body, L"Entry ID: 0100ABCDEF42") != NULL);
    CHECK(wcsstr(g_cap_body, L"Access: Read-only") != NULL);

    /* 2e. EntryID-only lookup in unaligned (+1) PAGE_READONLY VbRecip + session isolation. */
    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    GuestVbRecip eid_only = {0};
    eid_only.ulRecipClass = MAPI_ORIG;
    eid_only.ulEIDSize    = vb_orig.ulEIDSize;
    eid_only.bstrEID      = vb_orig.bstrEID;
    memcpy(ro_page + 1, &eid_only, sizeof(eid_only));
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    arm_hook(ACT_CLICK_BUTTON, IDOK, NULL, 0);
    rc = pBMAPIDetails(session, 0, (GuestVbRecip *)(void *)(ro_page + 1), 0u, 0u);
    g_hook_armed = FALSE;
    CHECK(rc == SUCCESS_SUCCESS && g_hook_fired);
    CHECK(wcsstr(g_cap_body, L"Name: Alice Originator") != NULL);
    CHECK(wcsstr(g_cap_body, L"Address: SMTP:alice@example.invalid") != NULL);
    CHECK(wcsstr(g_cap_body, L"Entry ID: 0100ABCDEF42") != NULL);

    /* Session isolation: other_session cannot resolve session's private EntryID. */
    CHECK(pBMAPIDetails(other_session, 0, (GuestVbRecip *)(void *)(ro_page + 1), 0u, 0u)
          == MAPI_E_UNKNOWN_RECIPIENT);

    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));

    /* Clean up SAFEARRAY elements & message from BMAPIGetReadMail. */
    LPVOID sa_raw = NULL;
    CHECK(pSafeArrayAccessData(sa_recips, &sa_raw) == S_OK && sa_raw != NULL);
    GuestVbRecip *sa_elems = (GuestVbRecip *)sa_raw;
    for (ULONG i = 0; i < 3; i++) {
        free_vb_recip(&sa_elems[i]);
    }
    CHECK(pSafeArrayUnaccessData(sa_recips) == S_OK);
    CHECK(pSafeArrayDestroy(sa_recips) == S_OK);
    free_vb_msg(&vb_msg);
    free_vb_recip(&vb_orig);
    g_SysFreeString(b_msg1_id);

    /* 2f. Disambiguating "Shared Name" via explicit address. */
    GuestVbRecip disambig = {0};
    disambig.ulRecipClass = MAPI_CC;
    disambig.bstrName     = make_bstr_a("Shared Name");
    disambig.bstrAddress  = make_bstr_a("SMTP:shared2@example.invalid");
    arm_hook(ACT_CLICK_BUTTON, IDOK, NULL, 0);
    rc = pBMAPIDetails(session, 0, &disambig, 0u, 0u);
    g_hook_armed = FALSE;
    CHECK(rc == SUCCESS_SUCCESS && g_hook_fired);
    CHECK(wcsstr(g_cap_body, L"Name: Shared Name") != NULL);
    CHECK(wcsstr(g_cap_body, L"Address: SMTP:shared2@example.invalid") != NULL);
    CHECK(wcsstr(g_cap_body, L"Class: Cc") != NULL);
    free_vb_recip(&disambig);

    /* 2g. Custom non-SMTP identity lookup by display name (deduplicated across 2 messages). */
    GuestVbRecip bob_lookup = {0};
    bob_lookup.ulRecipClass = MAPI_BCC;
    bob_lookup.bstrName     = make_bstr_a("Bob Custom");
    arm_hook(ACT_CLICK_BUTTON, IDOK, NULL, 0);
    rc = pBMAPIDetails(session, 0, &bob_lookup, 0u, 0u);
    g_hook_armed = FALSE;
    CHECK(rc == SUCCESS_SUCCESS && g_hook_fired);
    CHECK(wcsstr(g_cap_body, L"Name: Bob Custom") != NULL);
    CHECK(wcsstr(g_cap_body, L"Address: EX:/o=Local/cn=Bob") != NULL);
    CHECK(wcsstr(g_cap_body, L"Class: Bcc") != NULL);

    /* 2h. Reentrant BMAPIDetails inside hook returns MAPI_E_FAILURE cleanly. */
    arm_hook(ACT_REENTRANT, IDOK, NULL, 0);
    rc = pBMAPIDetails(session, 0, &bob_lookup, 0u, 0u);
    g_hook_armed = FALSE;
    CHECK(rc == SUCCESS_SUCCESS && g_hook_fired);
    CHECK(g_cap_reentrant_rc == MAPI_E_FAILURE);

    /* Deleting both messages removes Bob Custom from the guest session mailbox. */
    CHECK(pMAPIDeleteMail(session, 0, msg1_id, 0u, 0u) == SUCCESS_SUCCESS);
    CHECK(pMAPIDeleteMail(session, 0, msg2_id, 0u, 0u) == SUCCESS_SUCCESS);
    CHECK(pBMAPIDetails(session, 0, &bob_lookup, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);
    free_vb_recip(&bob_lookup);

    /* 2i. Logging off session during modal hook -> post-dialog MAPI_E_INVALID_SESSION. */
    GuestVbRecip smtp_logoff = {0};
    smtp_logoff.ulRecipClass = MAPI_TO;
    smtp_logoff.bstrAddress  = make_bstr_a("SMTP:logoff@example.invalid");
    arm_hook(ACT_LOGOFF, IDOK, NULL, session);
    rc = pBMAPIDetails(session, 0, &smtp_logoff, 0u, 0u);
    g_hook_armed = FALSE;
    CHECK(g_hook_fired && rc == MAPI_E_INVALID_SESSION);
    free_vb_recip(&smtp_logoff);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(pMAPILogoff(other_session, 0, 0, 0) == SUCCESS_SUCCESS);

    CHECK(FreeLibrary(stub));
    CHECK(FreeLibrary(mapi));
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(u32));
    puts("PASS zero_details270");
    return 0;
}
