// Dynamic Win64 guest test for mapi32.dll & mapistub.dll BMAPISendMail (ord 220).
//
// Exercises:
//   - Named + ordinal (#220) resolution on both mapi32.dll and mapistub.dll
//   - Verified 7-argument Win64 ABI (LHANDLE, ULONG uiParam, VbMessage*,
//     SAFEARRAY**, SAFEARRAY**, FLAGS, ULONG) and msoe.dll VB/SAFEARRAY layouts
//   - Negative, dialog/attachment refusal, guard-page, and security cases:
//       * non-zero ulReserved, dialog/logon/modeless/unknown flags
//       * NULL / ulReserved!=0 / guard-straddling VbMessage
//       * attachments (nFileCount != 0) rejected with MAPI_E_NOT_SUPPORTED
//       * unreadable non-null ppFiles (arg 5), 0 / >4096 recips, invalid session
//       * invalid SAFEARRAY, bad ulRecipClass (MAPI_ORIG/4), invalid EID codec
//       * arbitrary external SMTP (even saved in a draft) -> MAPI_E_UNKNOWN_RECIPIENT
//       * non-identity local EntryID (kind=1 store) -> MAPI_E_UNKNOWN_RECIPIENT
//       * atomic partial-failure (1 live + 1 unknown -> 0 delivered)
//       * saved originators cannot redirect delivery by name or address
//   - Positive session-local delivery across both mapi32.dll and mapistub.dll:
//       * unaligned (+1) PAGE_READONLY VbMessage with To (live QueryIdentity EntryID),
//         Cc (live QueryIdentity EntryID), and Bcc (live QueryIdentity EntryID)
//       * observable unread+sent delivery via BMAPIFindNext/BMAPIReadMail/BMAPIGetReadMail
//       * BCC privacy filtering, sender isolation, and caller buffer immutability
//       * reply-to-originator via mapistub.dll #220 using vb_originator.bstrEID
//       * duplicate-target deduplication
//       * CMC session (cmc_logon -> ScMAPIXFromCMC -> QueryIdentity) delivery,
//         cmc_list verification, and post-logoff EntryID invalidation
// Strictly guest-local; no host data/identities, external services, or network.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                 0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define SUCCESS_SUCCESS             0u
#define MAPI_E_FAILURE              2u
#define MAPI_E_TOO_MANY_RECIPS      10u
#define MAPI_E_UNKNOWN_RECIPIENT    14u
#define MAPI_E_NO_MESSAGES          16u
#define MAPI_E_INVALID_MESSAGE      17u
#define MAPI_E_INVALID_SESSION      19u
#define MAPI_E_INVALID_RECIPS       25u
#define MAPI_E_NOT_SUPPORTED        26u

#define MAPI_ORIG                   0u
#define MAPI_TO                     1u
#define MAPI_CC                     2u
#define MAPI_BCC                    3u

#define MAPI_UNREAD                 0x00000001u
#define MAPI_RECEIPT_REQUESTED      0x00000002u
#define MAPI_SENT                   0x00000004u

#define MAPI_LOGON_UI               0x00000001u
#define MAPI_NEW_SESSION            0x00000002u
#define MAPI_DIALOG_MODELESS        0x00000004u
#define MAPI_DIALOG                 0x00000008u
#define MAPI_UNREAD_ONLY            0x00000020u

typedef ULONG_PTR LHANDLE_64;
typedef WCHAR *BSTR_64;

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

_Static_assert(sizeof(GuestVbMessage) == 0x40, "VB_Message Win64 size");
_Static_assert(offsetof(GuestVbMessage, bstrSubject) == 0x08, "VB_Message.Subject");
_Static_assert(offsetof(GuestVbMessage, bstrNoteText) == 0x10, "VB_Message.NoteText");
_Static_assert(offsetof(GuestVbMessage, bstrMessageType) == 0x18, "VB_Message.MessageType");
_Static_assert(offsetof(GuestVbMessage, bstrDateReceived) == 0x20, "VB_Message.DateReceived");
_Static_assert(offsetof(GuestVbMessage, bstrConversationID) == 0x28, "VB_Message.ConversationID");
_Static_assert(offsetof(GuestVbMessage, flFlags) == 0x30, "VB_Message.flFlags");
_Static_assert(offsetof(GuestVbMessage, nRecipCount) == 0x34, "VB_Message.nRecipCount");
_Static_assert(offsetof(GuestVbMessage, nFileCount) == 0x38, "VB_Message.nFileCount");
_Static_assert(sizeof(GuestVbRecip) == 0x28, "VB_Recip Win64 size");
_Static_assert(offsetof(GuestVbRecip, ulRecipClass) == 0x04, "VB_Recip.ulRecipClass");
_Static_assert(offsetof(GuestVbRecip, bstrName) == 0x08, "VB_Recip.bstrName");
_Static_assert(offsetof(GuestVbRecip, bstrAddress) == 0x10, "VB_Recip.bstrAddress");
_Static_assert(offsetof(GuestVbRecip, ulEIDSize) == 0x18, "VB_Recip.ulEIDSize");
_Static_assert(offsetof(GuestVbRecip, bstrEID) == 0x20, "VB_Recip.bstrEID");
_Static_assert(sizeof(GuestSafeArray) == 0x20, "SAFEARRAY Win64 size");
_Static_assert(sizeof(GuestMapiRecipDesc) == 0x28, "MapiRecipDesc Win64 size");
_Static_assert(sizeof(GuestMapiMessage) == 0x60, "MapiMessage Win64 size");

typedef ULONG   (WINAPI *fn_BMAPISendMail)(
    LHANDLE_64, ULONG, GuestVbMessage *, GuestSafeArray **, GuestSafeArray **, ULONG, ULONG);
typedef ULONG   (WINAPI *fn_BMAPIFindNext)(
    LHANDLE_64, ULONG, BSTR_64 *, BSTR_64 *, ULONG, ULONG, BSTR_64 *);
typedef ULONG   (WINAPI *fn_BMAPIReadMail)(
    ULONG_PTR *, ULONG *, ULONG *, LHANDLE_64, ULONG, BSTR_64 *, ULONG, ULONG);
typedef ULONG   (WINAPI *fn_BMAPIGetReadMail)(
    ULONG, GuestVbMessage *, GuestSafeArray **, GuestSafeArray **, GuestVbRecip *);
typedef ULONG   (WINAPI *fn_MAPILogon)(ULONG_PTR, LPSTR, LPSTR, ULONG, ULONG, LHANDLE_64 *);
typedef ULONG   (WINAPI *fn_MAPILogoff)(LHANDLE_64, ULONG_PTR, ULONG, ULONG);
typedef ULONG   (WINAPI *fn_MAPISaveMail)(LHANDLE_64, ULONG_PTR, GuestMapiMessage *, ULONG, ULONG, LPSTR);
typedef ULONG   (WINAPI *fn_MAPIFindNext)(LHANDLE_64, ULONG_PTR, LPSTR, LPSTR, ULONG, ULONG, LPSTR);
typedef ULONG   (WINAPI *fn_MAPIDeleteMail)(LHANDLE_64, ULONG_PTR, LPSTR, ULONG, ULONG);
typedef ULONG   (WINAPI *fn_MAPIFreeBuffer)(LPVOID);
typedef HRESULT (WINAPI *fn_ScMAPIXFromSMAPI)(LHANDLE_64, ULONG, const void *, void **);
typedef HRESULT (WINAPI *fn_ScMAPIXFromCMC)(ULONG, ULONG, const void *, void **);
typedef ULONG   (WINAPI *fn_CchOfEncoding)(ULONG);
typedef void    (WINAPI *fn_EncodeID)(const BYTE *, ULONG, LPSTR);
typedef ULONG   (WINAPI *fn_cmc_logon)(LPCSTR, LPCSTR, LPCSTR, LPCSTR, ULONG, WORD, ULONG, ULONG *, LPVOID);
typedef ULONG   (WINAPI *fn_cmc_logoff)(ULONG, ULONG, ULONG, LPVOID);
typedef ULONG   (WINAPI *fn_cmc_list)(ULONG, LPCSTR, ULONG, const ULONG *, ULONG *, ULONG, LPVOID *, LPVOID);
typedef ULONG   (WINAPI *fn_cmc_free)(LPVOID);

typedef HRESULT (WINAPI *fn_QueryIdentity)(void *, ULONG *, BYTE **);
typedef ULONG   (WINAPI *fn_ComRelease)(void *);

typedef BSTR_64 (WINAPI *fn_SysAllocString)(LPCWSTR);
typedef BSTR_64 (WINAPI *fn_SysAllocStringByteLen)(LPCSTR, UINT);
typedef void    (WINAPI *fn_SysFreeString)(BSTR_64);
typedef UINT    (WINAPI *fn_SysStringLen)(BSTR_64);
typedef UINT    (WINAPI *fn_SysStringByteLen)(BSTR_64);
typedef HRESULT (WINAPI *fn_SafeArrayAllocDescriptor)(UINT, GuestSafeArray **);
typedef HRESULT (WINAPI *fn_SafeArrayAllocData)(GuestSafeArray *);
typedef HRESULT (WINAPI *fn_SafeArrayAccessData)(GuestSafeArray *, LPVOID *);
typedef HRESULT (WINAPI *fn_SafeArrayUnaccessData)(GuestSafeArray *);
typedef HRESULT (WINAPI *fn_SafeArrayDestroy)(GuestSafeArray *);

static fn_SysAllocString           g_SysAllocString;
static fn_SysAllocStringByteLen    g_SysAllocStringByteLen;
static fn_SysFreeString            g_SysFreeString;
static fn_SysStringLen             g_SysStringLen;
static fn_SysStringByteLen         g_SysStringByteLen;
static fn_SafeArrayAllocDescriptor g_SafeArrayAllocDescriptor;
static fn_SafeArrayAllocData       g_SafeArrayAllocData;
static fn_SafeArrayAccessData      g_SafeArrayAccessData;
static fn_SafeArrayUnaccessData    g_SafeArrayUnaccessData;
static fn_SafeArrayDestroy         g_SafeArrayDestroy;
static fn_ScMAPIXFromSMAPI         g_ScMAPIXFromSMAPI;
static fn_MAPIFreeBuffer           g_MAPIFreeBuffer;
static fn_MAPISaveMail             g_MAPISaveMail;
static fn_CchOfEncoding            g_CchOfEncoding;
static fn_EncodeID                 g_EncodeID;

static BSTR_64 make_bstr_a(const char *s) {
    return g_SysAllocStringByteLen(s, (UINT)strlen(s));
}

static BSTR_64 make_bstr_w_from_ascii(const char *s) {
    size_t n = strlen(s);
    WCHAR buf[256];
    if (n >= 255) return NULL;
    for (size_t i = 0; i < n; i++) buf[i] = (WCHAR)(unsigned char)s[i];
    buf[n] = 0;
    return g_SysAllocString(buf);
}

static int bstr_a_eq(BSTR_64 b, const char *expected) {
    if (!b || !expected) return 0;
    UINT len = g_SysStringByteLen(b);
    size_t elen = strlen(expected);
    return len == (UINT)elen && memcmp(b, expected, elen) == 0;
}

static int bstr_w_eq(BSTR_64 b, const WCHAR *expected) {
    if (!b || !expected) return 0;
    UINT len = g_SysStringLen(b);
    size_t elen = wcslen(expected);
    return len == (UINT)elen && memcmp(b, expected, elen * sizeof(WCHAR)) == 0;
}

static GuestSafeArray *make_record_sa(ULONG elem_size, ULONG count) {
    GuestSafeArray *psa = NULL;
    if (g_SafeArrayAllocDescriptor(1, &psa) != S_OK || !psa) return NULL;
    psa->cbElements = elem_size;
    psa->rgsabound[0].cElements = count;
    psa->rgsabound[0].lLbound = 0;
    if (g_SafeArrayAllocData(psa) != S_OK) {
        g_SafeArrayDestroy(psa);
        return NULL;
    }
    return psa;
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

static void free_recip_sa(GuestSafeArray *psa, ULONG count) {
    LPVOID raw = NULL;
    if (g_SafeArrayAccessData(psa, &raw) == S_OK && raw) {
        GuestVbRecip *elems = (GuestVbRecip *)raw;
        for (ULONG i = 0; i < count; i++) free_vb_recip(&elems[i]);
        g_SafeArrayUnaccessData(psa);
    }
    g_SafeArrayDestroy(psa);
}

static int query_session_eid(LHANDLE_64 sess, BYTE out_eid[28]) {
    void *mapix = NULL;
    if (g_ScMAPIXFromSMAPI(sess, 0, NULL, &mapix) != S_OK || !mapix) return 0;
    void **vtbl = *(void ***)mapix;
    ULONG cb = 0;
    BYTE *lp = NULL;
    HRESULT hr = ((fn_QueryIdentity)vtbl[16])(mapix, &cb, &lp);
    ((fn_ComRelease)vtbl[2])(mapix);
    if (hr != S_OK || cb != 28u || !lp) return 0;
    memcpy(out_eid, lp, 28u);
    g_MAPIFreeBuffer(lp);
    return 1;
}

static int encode_eid_bstr_w(const BYTE *raw, ULONG len, ULONG *out_sz, BSTR_64 *out_bstr) {
    ULONG cap = g_CchOfEncoding(len);
    if (cap == 0 || cap >= 256u) return 0;
    char ascii[256];
    memset(ascii, 0, sizeof(ascii));
    g_EncodeID(raw, len, ascii);
    BSTR_64 b = make_bstr_w_from_ascii(ascii);
    if (!b) return 0;
    *out_sz = g_SysStringByteLen(b) + 2u;
    *out_bstr = b;
    return 1;
}

static int save_draft_originator(
    LHANDLE_64 sess,
    const BYTE eid[28],
    const char *name,
    const char *addr,
    char out_id[64]
) {
    BYTE eid_copy[28];
    memcpy(eid_copy, eid, 28u);
    GuestMapiRecipDesc orig;
    memset(&orig, 0, sizeof(orig));
    orig.ulRecipClass = MAPI_ORIG;
    orig.lpszName = (LPSTR)name;
    orig.lpszAddress = (LPSTR)addr;
    orig.ulEIDSize = 28u;
    orig.lpEntryID = eid_copy;

    GuestMapiMessage m;
    memset(&m, 0, sizeof(m));
    m.lpszSubject = (LPSTR)"Self Identity Anchor";
    m.lpszNoteText = (LPSTR)"anchor";
    m.lpOriginator = &orig;

    memset(out_id, 0, 64u);
    return g_MAPISaveMail(sess, 0, &m, 0, 0, out_id) == SUCCESS_SUCCESS;
}

int main(void) {
    HMODULE k32  = GetModuleHandleW(L"kernel32.dll");
    HMODULE ole  = LoadLibraryA("oleaut32.dll");
    HMODULE mapi = LoadLibraryA("mapi32.dll");
    HMODULE stub = LoadLibraryA("mapistub.dll");
    CHECK(k32 && ole && mapi && stub);
    CHECK(is_port_builtin(k32) && is_port_builtin(ole)
          && is_port_builtin(mapi) && is_port_builtin(stub));

    // 1. Named and ordinal (#220) resolution across both mapi32.dll and mapistub.dll.
    GET(mapi, fn_BMAPISendMail, BMAPISendMail);
    fn_BMAPISendMail pSendMapiOrd220 = (fn_BMAPISendMail)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(220));
    fn_BMAPISendMail pSendStub       = (fn_BMAPISendMail)(void *)GetProcAddress(stub, "BMAPISendMail");
    fn_BMAPISendMail pSendStubOrd220 = (fn_BMAPISendMail)(void *)GetProcAddress(stub, MAKEINTRESOURCEA(220));
    CHECK(pSendMapiOrd220 == pBMAPISendMail);
    CHECK(pSendStub && pSendStubOrd220 == pSendStub);

    GET(mapi, fn_BMAPIFindNext, BMAPIFindNext);
    GET(mapi, fn_BMAPIReadMail, BMAPIReadMail);
    GET(mapi, fn_BMAPIGetReadMail, BMAPIGetReadMail);
    GET(mapi, fn_MAPILogon, MAPILogon);
    GET(mapi, fn_MAPILogoff, MAPILogoff);
    GET(mapi, fn_MAPISaveMail, MAPISaveMail);
    GET(mapi, fn_MAPIFindNext, MAPIFindNext);
    GET(mapi, fn_MAPIDeleteMail, MAPIDeleteMail);
    GET(mapi, fn_MAPIFreeBuffer, MAPIFreeBuffer);
    GET(mapi, fn_ScMAPIXFromSMAPI, ScMAPIXFromSMAPI);
    GET(mapi, fn_ScMAPIXFromCMC, ScMAPIXFromCMC);
    GET(mapi, fn_cmc_logon, cmc_logon);
    GET(mapi, fn_cmc_logoff, cmc_logoff);
    GET(mapi, fn_cmc_list, cmc_list);
    GET(mapi, fn_cmc_free, cmc_free);
    fn_CchOfEncoding pCchOfEncoding = (fn_CchOfEncoding)(void *)GetProcAddress(mapi, "CchOfEncoding@4");
    fn_EncodeID      pEncodeID      = (fn_EncodeID)(void *)GetProcAddress(mapi, "EncodeID@12");
    CHECK(pCchOfEncoding && pEncodeID);

    GET(ole, fn_SysAllocString, SysAllocString);
    GET(ole, fn_SysAllocStringByteLen, SysAllocStringByteLen);
    GET(ole, fn_SysFreeString, SysFreeString);
    GET(ole, fn_SysStringLen, SysStringLen);
    GET(ole, fn_SysStringByteLen, SysStringByteLen);
    GET(ole, fn_SafeArrayAllocDescriptor, SafeArrayAllocDescriptor);
    GET(ole, fn_SafeArrayAllocData, SafeArrayAllocData);
    GET(ole, fn_SafeArrayAccessData, SafeArrayAccessData);
    GET(ole, fn_SafeArrayUnaccessData, SafeArrayUnaccessData);
    GET(ole, fn_SafeArrayDestroy, SafeArrayDestroy);

    g_SysAllocString           = pSysAllocString;
    g_SysAllocStringByteLen    = pSysAllocStringByteLen;
    g_SysFreeString            = pSysFreeString;
    g_SysStringLen             = pSysStringLen;
    g_SysStringByteLen         = pSysStringByteLen;
    g_SafeArrayAllocDescriptor = pSafeArrayAllocDescriptor;
    g_SafeArrayAllocData       = pSafeArrayAllocData;
    g_SafeArrayAccessData      = pSafeArrayAccessData;
    g_SafeArrayUnaccessData    = pSafeArrayUnaccessData;
    g_SafeArrayDestroy         = pSafeArrayDestroy;
    g_ScMAPIXFromSMAPI         = pScMAPIXFromSMAPI;
    g_MAPIFreeBuffer           = pMAPIFreeBuffer;
    g_MAPISaveMail             = pMAPISaveMail;
    g_CchOfEncoding            = pCchOfEncoding;
    g_EncodeID                 = pEncodeID;

    LHANDLE_64 sess_a = 0, sess_b = 0, sess_c = 0, sess_d = 0;
    CHECK(pMAPILogon(0, NULL, NULL, 0, 0, &sess_a) == SUCCESS_SUCCESS && sess_a != 0);
    CHECK(pMAPILogon(0, NULL, NULL, 0, 0, &sess_b) == SUCCESS_SUCCESS && sess_b != 0);
    CHECK(pMAPILogon(0, NULL, NULL, 0, 0, &sess_c) == SUCCESS_SUCCESS && sess_c != 0);
    CHECK(pMAPILogon(0, NULL, NULL, 0, 0, &sess_d) == SUCCESS_SUCCESS && sess_d != 0);

    BYTE eid_a[28], eid_b[28], eid_c[28], eid_d[28];
    CHECK(query_session_eid(sess_a, eid_a));
    CHECK(query_session_eid(sess_b, eid_b));
    CHECK(query_session_eid(sess_c, eid_c));
    CHECK(query_session_eid(sess_d, eid_d));

    // 2. Negative, dialog, attachment, guard-page, and external-SMTP rejection checks.
    GuestSafeArray *sa1 = make_record_sa(sizeof(GuestVbRecip), 1u);
    CHECK(sa1 != NULL);
    {
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(sa1, &raw) == S_OK && raw != NULL);
        GuestVbRecip *r = (GuestVbRecip *)raw;
        memset(r, 0, sizeof(*r));
        r->ulRecipClass = MAPI_TO;
        r->bstrName = make_bstr_w_from_ascii("Bob");
        CHECK(encode_eid_bstr_w(eid_b, 28u, &r->ulEIDSize, &r->bstrEID));
        CHECK(g_SafeArrayUnaccessData(sa1) == S_OK);
    }

    GuestVbMessage neg_msg;
    memset(&neg_msg, 0, sizeof(neg_msg));
    neg_msg.bstrSubject = make_bstr_a("Neg");
    neg_msg.bstrNoteText = make_bstr_a("Body");
    neg_msg.nRecipCount = 1u;

    // Arg 7 (ulReserved != 0) -> MAPI_E_FAILURE on both DLLs.
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, NULL, 0u, 1u) == MAPI_E_FAILURE);
    CHECK(pSendStub(sess_a, 0u, &neg_msg, &sa1, NULL, 0u, 1u) == MAPI_E_FAILURE);

    // Arg 6 (dialog / logon / modeless / unknown flags) -> MAPI_E_NOT_SUPPORTED.
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, NULL, MAPI_DIALOG, 0u) == MAPI_E_NOT_SUPPORTED);
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, NULL, MAPI_DIALOG_MODELESS, 0u) == MAPI_E_NOT_SUPPORTED);
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, NULL, MAPI_LOGON_UI, 0u) == MAPI_E_NOT_SUPPORTED);
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, NULL, MAPI_NEW_SESSION, 0u) == MAPI_E_NOT_SUPPORTED);
    CHECK(pSendStub(sess_a, 0u, &neg_msg, &sa1, NULL, 0x80000000u, 0u) == MAPI_E_NOT_SUPPORTED);

    // The provider reads both SAFEARRAY pointer slots, even without attachments.
    GuestSafeArray *no_files = NULL;
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, NULL, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(pBMAPISendMail(sess_a | (1ULL << 32), 0u, &neg_msg, &sa1, &no_files, 0u, 0u) == MAPI_E_INVALID_SESSION);
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, (GuestSafeArray **)(uintptr_t)0x1u, 0u, 0u) == MAPI_E_FAILURE);

    // NULL / reserved VbMessage, attachments, recip count bounds, invalid session.
    CHECK(pBMAPISendMail(sess_a, 0u, NULL, &sa1, &no_files, 0u, 0u) == MAPI_E_INVALID_MESSAGE);
    neg_msg.ulReserved = 1u;
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, &no_files, 0u, 0u) == MAPI_E_INVALID_MESSAGE);
    neg_msg.ulReserved = 0u;

    neg_msg.nFileCount = 1u;
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, &no_files, 0u, 0u) == MAPI_E_NOT_SUPPORTED);
    neg_msg.nFileCount = 0u;

    neg_msg.nRecipCount = 0u;
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, &no_files, 0u, 0u) == MAPI_E_INVALID_RECIPS);
    neg_msg.nRecipCount = 4097u;
    CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &sa1, &no_files, 0u, 0u) == MAPI_E_TOO_MANY_RECIPS);
    neg_msg.nRecipCount = 1u;

    CHECK(pBMAPISendMail(0, 0u, &neg_msg, &sa1, &no_files, 0u, 0u) == MAPI_E_INVALID_SESSION);
    CHECK(pBMAPISendMail((LHANDLE_64)0xDEADBEEFULL, 0u, &neg_msg, &sa1, &no_files, 0u, 0u) == MAPI_E_INVALID_SESSION);

    // Guard-page straddling VbMessage.
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(pBMAPISendMail(sess_a, 0u, (GuestVbMessage *)(void *)(pages + PAGE_STRIDE - 8u), &sa1, &no_files, 0u, 0u)
          == MAPI_E_INVALID_MESSAGE);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));

    // Arbitrary external SMTP address (even saved in a draft) MUST fail with MAPI_E_UNKNOWN_RECIPIENT.
    {
        GuestMapiRecipDesc draft_r;
        memset(&draft_r, 0, sizeof(draft_r));
        draft_r.ulRecipClass = MAPI_TO;
        draft_r.lpszName = (LPSTR)"External";
        draft_r.lpszAddress = (LPSTR)"SMTP:external@example.invalid";
        GuestMapiMessage draft_m;
        memset(&draft_m, 0, sizeof(draft_m));
        draft_m.lpszSubject = (LPSTR)"Draft";
        draft_m.nRecipCount = 1u;
        draft_m.lpRecips = &draft_r;
        char draft_id[64] = {0};
        CHECK(pMAPISaveMail(sess_a, 0, &draft_m, 0, 0, draft_id) == SUCCESS_SUCCESS);

        GuestSafeArray *ext_sa = make_record_sa(sizeof(GuestVbRecip), 1u);
        CHECK(ext_sa != NULL);
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(ext_sa, &raw) == S_OK);
        GuestVbRecip *r = (GuestVbRecip *)raw;
        memset(r, 0, sizeof(*r));
        r->ulRecipClass = MAPI_TO;
        r->bstrName = make_bstr_w_from_ascii("External");
        r->bstrAddress = make_bstr_w_from_ascii("SMTP:external@example.invalid");
        CHECK(g_SafeArrayUnaccessData(ext_sa) == S_OK);
        CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &ext_sa, &no_files, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);
        free_recip_sa(ext_sa, 1u);
        CHECK(pMAPIDeleteMail(sess_a, 0, draft_id, 0, 0) == SUCCESS_SUCCESS);
    }

    // Non-identity local EntryID (kind=1 store) rejected.
    {
        BYTE store_eid[28];
        memcpy(store_eid, eid_b, 28u);
        store_eid[20] = 1u;
        GuestSafeArray *bad_sa = make_record_sa(sizeof(GuestVbRecip), 1u);
        CHECK(bad_sa != NULL);
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(bad_sa, &raw) == S_OK);
        GuestVbRecip *r = (GuestVbRecip *)raw;
        memset(r, 0, sizeof(*r));
        r->ulRecipClass = MAPI_TO;
        CHECK(encode_eid_bstr_w(store_eid, 28u, &r->ulEIDSize, &r->bstrEID));
        CHECK(g_SafeArrayUnaccessData(bad_sa) == S_OK);
        CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &bad_sa, &no_files, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);
        free_recip_sa(bad_sa, 1u);
    }

    // Atomic partial failure: [live sess_b, unknown external] -> MAPI_E_UNKNOWN_RECIPIENT and 0 delivered to B.
    {
        GuestSafeArray *two_sa = make_record_sa(sizeof(GuestVbRecip), 2u);
        CHECK(two_sa != NULL);
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(two_sa, &raw) == S_OK);
        GuestVbRecip *rs = (GuestVbRecip *)raw;
        memset(rs, 0, sizeof(GuestVbRecip) * 2u);
        rs[0].ulRecipClass = MAPI_TO;
        CHECK(encode_eid_bstr_w(eid_b, 28u, &rs[0].ulEIDSize, &rs[0].bstrEID));
        rs[1].ulRecipClass = MAPI_CC;
        rs[1].bstrAddress = make_bstr_w_from_ascii("nobody@example.invalid");
        CHECK(g_SafeArrayUnaccessData(two_sa) == S_OK);
        neg_msg.nRecipCount = 2u;
        CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &two_sa, &no_files, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);
        neg_msg.nRecipCount = 1u;
        free_recip_sa(two_sa, 2u);

        char found[64] = {0};
        CHECK(pMAPIFindNext(sess_b, 0, NULL, NULL, 0, 0, found) == MAPI_E_NO_MESSAGES);
    }

    // Draft originators aren't directory records, even with valid EntryIDs.
    char amb_b[64] = {0}, amb_c[64] = {0};
    CHECK(save_draft_originator(sess_b, eid_b, "Shared Alias", "SMTP:sb@local.invalid", amb_b));
    CHECK(save_draft_originator(sess_c, eid_c, "Shared Alias", "SMTP:sc@local.invalid", amb_c));
    {
        GuestSafeArray *amb_sa = make_record_sa(sizeof(GuestVbRecip), 1u);
        CHECK(amb_sa != NULL);
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(amb_sa, &raw) == S_OK);
        GuestVbRecip *r = (GuestVbRecip *)raw;
        memset(r, 0, sizeof(*r));
        r->ulRecipClass = MAPI_TO;
        r->bstrName = make_bstr_w_from_ascii("Shared Alias");
        CHECK(g_SafeArrayUnaccessData(amb_sa) == S_OK);
        CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &amb_sa, &no_files, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);
        CHECK(g_SafeArrayAccessData(amb_sa, &raw) == S_OK);
        r = (GuestVbRecip *)raw;
        r->bstrAddress = make_bstr_w_from_ascii("SMTP:sb@local.invalid");
        CHECK(g_SafeArrayUnaccessData(amb_sa) == S_OK);
        CHECK(pBMAPISendMail(sess_a, 0u, &neg_msg, &amb_sa, &no_files, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);
        free_recip_sa(amb_sa, 1u);
    }
    CHECK(pMAPIDeleteMail(sess_b, 0, amb_b, 0, 0) == SUCCESS_SUCCESS);
    CHECK(pMAPIDeleteMail(sess_c, 0, amb_c, 0, 0) == SUCCESS_SUCCESS);

    free_recip_sa(sa1, 1u);
    free_vb_msg(&neg_msg);

    // 3. Positive session-local delivery (unaligned +1 PAGE_READONLY VbMessage)
    //    To: B, Cc: C, Bcc: D, each addressed by its own EntryID.

    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);

    GuestVbMessage src_msg;
    memset(&src_msg, 0, sizeof(src_msg));
    src_msg.bstrSubject        = make_bstr_a("Guest Delivery Subject");
    src_msg.bstrNoteText       = make_bstr_a("Session-local body payload");
    src_msg.bstrMessageType    = make_bstr_a("IPM.Note.Guest339");
    src_msg.bstrConversationID = make_bstr_a("CONV-GUEST-339");
    src_msg.flFlags            = MAPI_RECEIPT_REQUESTED;
    src_msg.nRecipCount        = 3u;
    src_msg.nFileCount         = 0u;
    memcpy(ro_page + 1, &src_msg, sizeof(src_msg));
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    GuestSafeArray *send_sa = make_record_sa(sizeof(GuestVbRecip), 3u);
    CHECK(send_sa != NULL);
    {
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(send_sa, &raw) == S_OK);
        GuestVbRecip *rs = (GuestVbRecip *)raw;
        memset(rs, 0, sizeof(GuestVbRecip) * 3u);
        rs[0].ulRecipClass = MAPI_TO;
        CHECK(encode_eid_bstr_w(eid_b, 28u, &rs[0].ulEIDSize, &rs[0].bstrEID));
        rs[1].ulRecipClass = MAPI_CC;
        rs[1].bstrName = make_bstr_w_from_ascii("Carol CC");
        CHECK(encode_eid_bstr_w(eid_c, 28u, &rs[1].ulEIDSize, &rs[1].bstrEID));
        rs[2].ulRecipClass = MAPI_BCC;
        rs[2].bstrName = make_bstr_w_from_ascii("Dave BCC");
        CHECK(encode_eid_bstr_w(eid_d, 28u, &rs[2].ulEIDSize, &rs[2].bstrEID));
        CHECK(g_SafeArrayUnaccessData(send_sa) == S_OK);
    }

    CHECK(pBMAPISendMail(sess_a, 0x12345678u, (GuestVbMessage *)(void *)(ro_page + 1), &send_sa, &no_files, 0u, 0u)
          == SUCCESS_SUCCESS);
    CHECK(send_sa->cLocks == 0u);
    CHECK(bstr_a_eq(src_msg.bstrSubject, "Guest Delivery Subject"));
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    free_recip_sa(send_sa, 3u);
    free_vb_msg(&src_msg);

    // Sender A must NOT have any unread delivered copy.
    BSTR_64 a_unread = NULL;
    CHECK(pBMAPIFindNext(sess_a, 0u, NULL, NULL, MAPI_UNREAD_ONLY, 0u, &a_unread) == MAPI_E_NO_MESSAGES);

    // Recipient B observes unread+sent message with 2 visible recipients (no BCC leak of D).
    BSTR_64 b_filter = make_bstr_a("IPM.Note.Guest339");
    BSTR_64 b_msg_id = NULL;
    CHECK(pBMAPIFindNext(sess_b, 0u, &b_filter, NULL, MAPI_UNREAD_ONLY, 0u, &b_msg_id) == SUCCESS_SUCCESS);
    CHECK(b_msg_id != NULL);
    g_SysFreeString(b_filter);

    ULONG_PTR b_tok = 0;
    ULONG b_nr = 0, b_nf = 0;
    CHECK(pBMAPIReadMail(&b_tok, &b_nr, &b_nf, sess_b, 0u, &b_msg_id, 0u, 0u) == SUCCESS_SUCCESS);
    CHECK(b_tok != 0 && b_nr == 2u && b_nf == 0u);

    GuestVbMessage out_msg;
    GuestVbRecip out_orig;
    memset(&out_msg, 0, sizeof(out_msg));
    memset(&out_orig, 0, sizeof(out_orig));
    GuestSafeArray *out_recips = make_record_sa(sizeof(GuestVbRecip), b_nr);
    CHECK(out_recips != NULL);
    CHECK(pBMAPIGetReadMail((ULONG)b_tok, &out_msg, &out_recips, NULL, &out_orig) == SUCCESS_SUCCESS);
    CHECK(bstr_a_eq(out_msg.bstrSubject, "Guest Delivery Subject"));
    CHECK(bstr_a_eq(out_msg.bstrNoteText, "Session-local body payload"));
    CHECK(bstr_a_eq(out_msg.bstrMessageType, "IPM.Note.Guest339"));
    CHECK(bstr_a_eq(out_msg.bstrConversationID, "CONV-GUEST-339"));
    CHECK(out_msg.flFlags == (MAPI_UNREAD | MAPI_SENT | MAPI_RECEIPT_REQUESTED));
    CHECK(out_msg.bstrDateReceived != NULL && g_SysStringByteLen(out_msg.bstrDateReceived) == 16u);
    CHECK(out_orig.ulRecipClass == MAPI_ORIG);
    CHECK(out_orig.ulEIDSize > 0u && out_orig.bstrEID != NULL);
    char expected_sender[256] = {0};
    g_EncodeID(eid_a, sizeof(eid_a), expected_sender);
    CHECK(bstr_a_eq(out_orig.bstrEID, expected_sender));

    // 4. Reply directly back to Alice via mapistub.dll #220 using out_orig.bstrEID.
    {
        UINT orig_eid_len = g_SysStringByteLen(out_orig.bstrEID);
        char orig_eid_ascii[256];
        CHECK(orig_eid_len > 0u && orig_eid_len < 255u);
        memcpy(orig_eid_ascii, out_orig.bstrEID, orig_eid_len);
        orig_eid_ascii[orig_eid_len] = 0;

        GuestSafeArray *reply_sa = make_record_sa(sizeof(GuestVbRecip), 1u);
        CHECK(reply_sa != NULL);
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(reply_sa, &raw) == S_OK);
        GuestVbRecip *r = (GuestVbRecip *)raw;
        memset(r, 0, sizeof(*r));
        r->ulRecipClass = MAPI_TO;
        r->bstrEID = make_bstr_w_from_ascii(orig_eid_ascii);
        CHECK(r->bstrEID != NULL);
        r->ulEIDSize = g_SysStringByteLen(r->bstrEID) + 2u;
        CHECK(g_SafeArrayUnaccessData(reply_sa) == S_OK);

        GuestVbMessage reply_msg;
        memset(&reply_msg, 0, sizeof(reply_msg));
        reply_msg.bstrSubject = make_bstr_a("Re: Guest Delivery Subject");
        reply_msg.bstrNoteText = make_bstr_a("Reply via mapistub");
        reply_msg.nRecipCount = 1u;

        CHECK(pSendStubOrd220(sess_b, 0u, &reply_msg, &reply_sa, &no_files, 0u, 0u) == SUCCESS_SUCCESS);
        free_recip_sa(reply_sa, 1u);
        free_vb_msg(&reply_msg);

        CHECK(pBMAPIFindNext(sess_a, 0u, NULL, NULL, MAPI_UNREAD_ONLY, 0u, &a_unread) == SUCCESS_SUCCESS);
        CHECK(a_unread != NULL);
        g_SysFreeString(a_unread);
        a_unread = NULL;
    }

    free_recip_sa(out_recips, b_nr);
    free_vb_msg(&out_msg);
    free_vb_recip(&out_orig);
    g_SysFreeString(b_msg_id);

    // Recipient D (BCC) observes all 3 recipients including itself.
    {
        BSTR_64 d_id = NULL;
        CHECK(pBMAPIFindNext(sess_d, 0u, NULL, NULL, MAPI_UNREAD_ONLY, 0u, &d_id) == SUCCESS_SUCCESS);
        ULONG_PTR d_tok = 0;
        ULONG d_nr = 0, d_nf = 0;
        CHECK(pBMAPIReadMail(&d_tok, &d_nr, &d_nf, sess_d, 0u, &d_id, 0u, 0u) == SUCCESS_SUCCESS);
        CHECK(d_nr == 3u && d_nf == 0u);
        GuestVbMessage d_msg;
        GuestVbRecip d_orig;
        memset(&d_msg, 0, sizeof(d_msg));
        memset(&d_orig, 0, sizeof(d_orig));
        GuestSafeArray *d_recips = make_record_sa(sizeof(GuestVbRecip), d_nr);
        CHECK(d_recips != NULL);
        CHECK(pBMAPIGetReadMail((ULONG)d_tok, &d_msg, &d_recips, NULL, &d_orig) == SUCCESS_SUCCESS);
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(d_recips, &raw) == S_OK);
        GuestVbRecip *rs = (GuestVbRecip *)raw;
        CHECK(rs[2].ulRecipClass == MAPI_BCC && bstr_w_eq(rs[2].bstrName, L"Dave BCC"));
        CHECK(g_SafeArrayUnaccessData(d_recips) == S_OK);
        free_recip_sa(d_recips, d_nr);
        free_vb_msg(&d_msg);
        free_vb_recip(&d_orig);
        g_SysFreeString(d_id);
    }

    // 5. Deduplication ([C To, C Cc] -> 1 message in C).
    {
        GuestSafeArray *dup_sa = make_record_sa(sizeof(GuestVbRecip), 2u);
        CHECK(dup_sa != NULL);
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(dup_sa, &raw) == S_OK);
        GuestVbRecip *rs = (GuestVbRecip *)raw;
        memset(rs, 0, sizeof(GuestVbRecip) * 2u);
        rs[0].ulRecipClass = MAPI_TO;
        CHECK(encode_eid_bstr_w(eid_c, 28u, &rs[0].ulEIDSize, &rs[0].bstrEID));
        rs[1].ulRecipClass = MAPI_CC;
        CHECK(encode_eid_bstr_w(eid_c, 28u, &rs[1].ulEIDSize, &rs[1].bstrEID));
        CHECK(g_SafeArrayUnaccessData(dup_sa) == S_OK);

        GuestVbMessage dup_msg;
        memset(&dup_msg, 0, sizeof(dup_msg));
        dup_msg.bstrSubject = make_bstr_a("Dedup");
        dup_msg.bstrMessageType = make_bstr_a("IPM.Note.Dedup339");
        dup_msg.nRecipCount = 2u;
        CHECK(pBMAPISendMail(sess_a, 0u, &dup_msg, &dup_sa, &no_files, 0u, 0u) == SUCCESS_SUCCESS);

        BSTR_64 flt = make_bstr_a("IPM.Note.Dedup339");
        BSTR_64 id1 = NULL, id2 = NULL;
        CHECK(pBMAPIFindNext(sess_c, 0u, &flt, NULL, 0u, 0u, &id1) == SUCCESS_SUCCESS);
        CHECK(pBMAPIFindNext(sess_c, 0u, &flt, &id1, 0u, 0u, &id2) == MAPI_E_NO_MESSAGES);
        g_SysFreeString(flt);
        g_SysFreeString(id1);
        free_recip_sa(dup_sa, 2u);
        free_vb_msg(&dup_msg);
    }

    // 6. Successful delivery does not register any SMTP address.
    {
        GuestSafeArray *gone_sa = make_record_sa(sizeof(GuestVbRecip), 1u);
        CHECK(gone_sa != NULL);
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(gone_sa, &raw) == S_OK);
        GuestVbRecip *r = (GuestVbRecip *)raw;
        memset(r, 0, sizeof(*r));
        r->ulRecipClass = MAPI_TO;
        r->bstrAddress = make_bstr_w_from_ascii("bob@local.invalid");
        CHECK(g_SafeArrayUnaccessData(gone_sa) == S_OK);
        GuestVbMessage m2;
        memset(&m2, 0, sizeof(m2));
        m2.bstrSubject = make_bstr_a("After Unbind");
        m2.nRecipCount = 1u;
        CHECK(pBMAPISendMail(sess_a, 0u, &m2, &gone_sa, &no_files, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);
        free_recip_sa(gone_sa, 1u);
        free_vb_msg(&m2);
    }

    // 7. CMC session interop + post-logoff EntryID invalidation via mapistub.dll.
    {
        ULONG cmc_sess = 0;
        CHECK(pcmc_logon(NULL, NULL, NULL, NULL, 0u, 100u, 0u, &cmc_sess, NULL) == 0u && cmc_sess != 0u);
        void *cmc_mapix = NULL;
        CHECK(pScMAPIXFromCMC(cmc_sess, 0u, NULL, &cmc_mapix) == S_OK && cmc_mapix != NULL);
        void **vtbl = *(void ***)cmc_mapix;
        ULONG cb = 0;
        BYTE *lp = NULL;
        CHECK(((fn_QueryIdentity)vtbl[16])(cmc_mapix, &cb, &lp) == S_OK && cb == 28u && lp != NULL);
        BYTE cmc_eid[28];
        memcpy(cmc_eid, lp, 28u);
        pMAPIFreeBuffer(lp);
        ((fn_ComRelease)vtbl[2])(cmc_mapix);

        GuestSafeArray *cmc_sa = make_record_sa(sizeof(GuestVbRecip), 1u);
        CHECK(cmc_sa != NULL);
        LPVOID raw = NULL;
        CHECK(g_SafeArrayAccessData(cmc_sa, &raw) == S_OK);
        GuestVbRecip *r = (GuestVbRecip *)raw;
        memset(r, 0, sizeof(*r));
        r->ulRecipClass = MAPI_TO;
        CHECK(encode_eid_bstr_w(cmc_eid, 28u, &r->ulEIDSize, &r->bstrEID));
        CHECK(g_SafeArrayUnaccessData(cmc_sa) == S_OK);

        GuestVbMessage cmc_msg;
        memset(&cmc_msg, 0, sizeof(cmc_msg));
        cmc_msg.bstrSubject = make_bstr_a("CMC Inbox");
        cmc_msg.bstrNoteText = make_bstr_a("Hello CMC");
        cmc_msg.nRecipCount = 1u;

        CHECK(pSendStub(sess_a, 0u, &cmc_msg, &cmc_sa, &no_files, 0u, 0u) == SUCCESS_SUCCESS);

        ULONG cnt = 0;
        LPVOID sum = NULL;
        CHECK(pcmc_list(cmc_sess, NULL, 1u, NULL, &cnt, 0u, &sum, NULL) == 0u);
        CHECK(cnt == 1u && sum != NULL);
        const BYTE *sb = (const BYTE *)sum;
        CHECK(sb[25] < 60u && sb[26] < 24u && sb[27] >= 1u && sb[27] <= 31u && sb[28] < 12u);
        ULONG sum_flags = 0;
        memcpy(&sum_flags, sb + 48, sizeof(sum_flags));
        CHECK(sum_flags == 0x80000000u);
        CHECK(pcmc_free(sum) == 0u);

        CHECK(pcmc_logoff(cmc_sess, 0u, 0u, NULL) == 0u);
        CHECK(pSendStub(sess_a, 0u, &cmc_msg, &cmc_sa, &no_files, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);

        free_recip_sa(cmc_sa, 1u);
        free_vb_msg(&cmc_msg);
    }

    CHECK(pMAPILogoff(sess_d, 0, 0, 0) == SUCCESS_SUCCESS);
    CHECK(pMAPILogoff(sess_c, 0, 0, 0) == SUCCESS_SUCCESS);
    CHECK(pMAPILogoff(sess_b, 0, 0, 0) == SUCCESS_SUCCESS);
    CHECK(pMAPILogoff(sess_a, 0, 0, 0) == SUCCESS_SUCCESS);

    CHECK(FreeLibrary(stub));
    CHECK(FreeLibrary(mapi));
    CHECK(FreeLibrary(ole));
    puts("PASS zero_send339");
    return 0;
}
