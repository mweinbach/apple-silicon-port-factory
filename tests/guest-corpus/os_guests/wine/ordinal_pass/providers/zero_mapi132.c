// Dynamic Win64 guest checks for local-mail-state Basic MAPI (BMAPI*) exports
// across mapi32.dll and mapistub.dll:
//   #221 BMAPISaveMail
//   #222 BMAPIReadMail
//   #223 BMAPIGetReadMail
//   #224 BMAPIFindNext
//   #228 BMAPIResolveName
// Strictly guest-local; no external mail servers, network, or host paths.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define SUCCESS_SUCCESS            0u
#define MAPI_E_FAILURE             2u
#define MAPI_E_INSUFFICIENT_MEMORY 5u
#define MAPI_E_TOO_MANY_RECIPS     10u
#define MAPI_E_ATTACHMENT_NOTFOUND 11u
#define MAPI_E_UNKNOWN_RECIPIENT   14u
#define MAPI_E_NO_MESSAGES         16u
#define MAPI_E_INVALID_MESSAGE     17u
#define MAPI_E_INVALID_SESSION     19u
#define MAPI_E_INVALID_RECIPS      25u
#define MAPI_E_NOT_SUPPORTED       26u

#define MAPI_UNREAD                0x00000001u
#define MAPI_UNREAD_ONLY           0x00000020u
#define MAPI_ENVELOPE_ONLY         0x00000040u
#define MAPI_PEEK                  0x00000080u
#define MAPI_BODY_AS_FILE          0x00000200u

#define FADF_AUTO_64               0x0001u
#define FADF_BSTR_64               0x0100u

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
    ULONG   ulReserved;
    ULONG   flFlags;
    ULONG   nPosition;
    ULONG   _pad;
    BSTR_64 bstrPathName;
    BSTR_64 bstrFileName;
    BSTR_64 bstrFileType;
} GuestVbFile;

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

_Static_assert(sizeof(GuestVbFile) == 0x28, "VB_File Win64 size");
_Static_assert(offsetof(GuestVbFile, flFlags) == 0x04, "VB_File.flFlags");
_Static_assert(offsetof(GuestVbFile, nPosition) == 0x08, "VB_File.nPosition");
_Static_assert(offsetof(GuestVbFile, bstrPathName) == 0x10, "VB_File.bstrPathName");
_Static_assert(offsetof(GuestVbFile, bstrFileName) == 0x18, "VB_File.bstrFileName");
_Static_assert(offsetof(GuestVbFile, bstrFileType) == 0x20, "VB_File.bstrFileType");

_Static_assert(sizeof(GuestSafeArray) == 0x20, "SAFEARRAY Win64 size");
_Static_assert(offsetof(GuestSafeArray, cbElements) == 0x04, "SAFEARRAY.cbElements");
_Static_assert(offsetof(GuestSafeArray, pvData) == 0x10, "SAFEARRAY.pvData");
_Static_assert(offsetof(GuestSafeArray, rgsabound) == 0x18, "SAFEARRAY.rgsabound");

_Static_assert(sizeof(GuestMapiRecipDesc) == 0x28, "MapiRecipDesc Win64 size");
_Static_assert(sizeof(GuestMapiMessage) == 0x60, "MapiMessage Win64 size");

// Scoped BMAPI* exports under test.
typedef ULONG (WINAPI *fn_BMAPISaveMail)(
    LHANDLE_64, ULONG, GuestVbMessage *, GuestSafeArray **, GuestSafeArray **, ULONG, ULONG, BSTR_64 *);
typedef ULONG (WINAPI *fn_BMAPIReadMail)(
    ULONG_PTR *, ULONG *, ULONG *, LHANDLE_64, ULONG, BSTR_64 *, ULONG, ULONG);
typedef ULONG (WINAPI *fn_BMAPIGetReadMail)(
    ULONG, GuestVbMessage *, GuestSafeArray **, GuestSafeArray **, GuestVbRecip *);
typedef ULONG (WINAPI *fn_BMAPIFindNext)(
    LHANDLE_64, ULONG, BSTR_64 *, BSTR_64 *, ULONG, ULONG, BSTR_64 *);
typedef ULONG (WINAPI *fn_BMAPIResolveName)(
    LHANDLE_64, ULONG, BSTR_64, ULONG, ULONG, GuestVbRecip *);

// Existing Simple MAPI & MAPI utility exports.
typedef ULONG (WINAPI *fn_MAPILogon)(ULONG_PTR, LPSTR, LPSTR, ULONG, ULONG, LHANDLE_64 *);
typedef ULONG (WINAPI *fn_MAPILogoff)(LHANDLE_64, ULONG_PTR, ULONG, ULONG);
typedef ULONG (WINAPI *fn_MAPISaveMail)(LHANDLE_64, ULONG_PTR, GuestMapiMessage *, ULONG, ULONG, LPSTR);
typedef ULONG (WINAPI *fn_MAPIDeleteMail)(LHANDLE_64, ULONG_PTR, LPSTR, ULONG, ULONG);
typedef ULONG (WINAPI *fn_CchOfEncoding)(ULONG);
typedef void  (WINAPI *fn_EncodeID)(const BYTE *, ULONG, LPSTR);
typedef BOOL  (WINAPI *fn_FDecodeID)(LPCSTR, BYTE *, ULONG *);

// Existing oleaut32.dll BSTR / SAFEARRAY helpers.
typedef BSTR_64 (WINAPI *fn_SysAllocString)(LPCWSTR);
typedef BSTR_64 (WINAPI *fn_SysAllocStringLen)(LPCWSTR, UINT);
typedef BSTR_64 (WINAPI *fn_SysAllocStringByteLen)(LPCSTR, UINT);
typedef void    (WINAPI *fn_SysFreeString)(BSTR_64);
typedef UINT    (WINAPI *fn_SysStringLen)(BSTR_64);
typedef UINT    (WINAPI *fn_SysStringByteLen)(BSTR_64);
typedef HRESULT (WINAPI *fn_SafeArrayAllocDescriptor)(UINT, GuestSafeArray **);
typedef HRESULT (WINAPI *fn_SafeArrayAllocData)(GuestSafeArray *);
typedef HRESULT (WINAPI *fn_SafeArrayAccessData)(GuestSafeArray *, LPVOID *);
typedef HRESULT (WINAPI *fn_SafeArrayUnaccessData)(GuestSafeArray *);
typedef HRESULT (WINAPI *fn_SafeArrayDestroyData)(GuestSafeArray *);
typedef HRESULT (WINAPI *fn_SafeArrayDestroyDescriptor)(GuestSafeArray *);
typedef HRESULT (WINAPI *fn_SafeArrayDestroy)(GuestSafeArray *);

static fn_SysAllocString             g_SysAllocString;
static fn_SysAllocStringLen          g_SysAllocStringLen;
static fn_SysAllocStringByteLen      g_SysAllocStringByteLen;
static fn_SysFreeString              g_SysFreeString;
static fn_SysStringLen               g_SysStringLen;
static fn_SysStringByteLen           g_SysStringByteLen;
static fn_SafeArrayAllocDescriptor   g_SafeArrayAllocDescriptor;
static fn_SafeArrayAllocData         g_SafeArrayAllocData;
static fn_SafeArrayAccessData        g_SafeArrayAccessData;
static fn_SafeArrayUnaccessData      g_SafeArrayUnaccessData;
static fn_SafeArrayDestroyData       g_SafeArrayDestroyData;
static fn_SafeArrayDestroyDescriptor g_SafeArrayDestroyDescriptor;
static fn_SafeArrayDestroy           g_SafeArrayDestroy;

static BSTR_64 make_bstr_a(const char *s) {
    return g_SysAllocStringByteLen(s, (UINT)strlen(s));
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

static void free_vb_msg(GuestVbMessage *m) {
    if (m->bstrSubject)        g_SysFreeString(m->bstrSubject);
    if (m->bstrNoteText)       g_SysFreeString(m->bstrNoteText);
    if (m->bstrMessageType)    g_SysFreeString(m->bstrMessageType);
    if (m->bstrDateReceived)   g_SysFreeString(m->bstrDateReceived);
    if (m->bstrConversationID) g_SysFreeString(m->bstrConversationID);
    memset(m, 0, sizeof(*m));
}

static void free_vb_recip(GuestVbRecip *r) {
    if (r->bstrName)    g_SysFreeString(r->bstrName);
    if (r->bstrAddress) g_SysFreeString(r->bstrAddress);
    if (r->bstrEID)     g_SysFreeString(r->bstrEID);
    memset(r, 0, sizeof(*r));
}

int main(void) {
    HMODULE k32  = GetModuleHandleW(L"kernel32.dll");
    HMODULE ole  = LoadLibraryA("oleaut32.dll");
    HMODULE mapi = LoadLibraryA("mapi32.dll");
    HMODULE stub = LoadLibraryA("mapistub.dll");
    CHECK(k32 && ole && mapi && stub);
    CHECK(is_port_builtin(k32) && is_port_builtin(ole) &&
          is_port_builtin(mapi) && is_port_builtin(stub));

    g_SysAllocString             = (fn_SysAllocString)(void *)GetProcAddress(ole, "SysAllocString");
    g_SysAllocStringLen          = (fn_SysAllocStringLen)(void *)GetProcAddress(ole, "SysAllocStringLen");
    g_SysAllocStringByteLen      = (fn_SysAllocStringByteLen)(void *)GetProcAddress(ole, "SysAllocStringByteLen");
    g_SysFreeString              = (fn_SysFreeString)(void *)GetProcAddress(ole, "SysFreeString");
    g_SysStringLen               = (fn_SysStringLen)(void *)GetProcAddress(ole, "SysStringLen");
    g_SysStringByteLen           = (fn_SysStringByteLen)(void *)GetProcAddress(ole, "SysStringByteLen");
    g_SafeArrayAllocDescriptor   = (fn_SafeArrayAllocDescriptor)(void *)GetProcAddress(ole, "SafeArrayAllocDescriptor");
    g_SafeArrayAllocData         = (fn_SafeArrayAllocData)(void *)GetProcAddress(ole, "SafeArrayAllocData");
    g_SafeArrayAccessData        = (fn_SafeArrayAccessData)(void *)GetProcAddress(ole, "SafeArrayAccessData");
    g_SafeArrayUnaccessData      = (fn_SafeArrayUnaccessData)(void *)GetProcAddress(ole, "SafeArrayUnaccessData");
    g_SafeArrayDestroyData       = (fn_SafeArrayDestroyData)(void *)GetProcAddress(ole, "SafeArrayDestroyData");
    g_SafeArrayDestroyDescriptor = (fn_SafeArrayDestroyDescriptor)(void *)GetProcAddress(ole, "SafeArrayDestroyDescriptor");
    g_SafeArrayDestroy           = (fn_SafeArrayDestroy)(void *)GetProcAddress(ole, "SafeArrayDestroy");
    CHECK(g_SysAllocString && g_SysAllocStringLen && g_SysAllocStringByteLen &&
          g_SysFreeString && g_SysStringLen && g_SysStringByteLen);
    CHECK(g_SafeArrayAllocDescriptor && g_SafeArrayAllocData &&
          g_SafeArrayAccessData && g_SafeArrayUnaccessData &&
          g_SafeArrayDestroyData && g_SafeArrayDestroyDescriptor && g_SafeArrayDestroy);

    // 1. First probe scoped exception (BMAPIResolveName #228) before invoking
    // any other newly implemented API.
    fn_BMAPIResolveName pResolveMapi = (fn_BMAPIResolveName)(void *)GetProcAddress(mapi, "BMAPIResolveName");
    fn_BMAPIResolveName pResolveStub = (fn_BMAPIResolveName)(void *)GetProcAddress(stub, "BMAPIResolveName");
    CHECK(pResolveMapi != NULL && pResolveStub != NULL);

    BSTR_64 b_first = make_bstr_a("first.probe@example.invalid");
    CHECK(b_first != NULL);
    GuestVbRecip r_first;
    memset(&r_first, 0, sizeof(r_first));
    CHECK(pResolveMapi(0, 0, b_first, 0, 0, &r_first) == SUCCESS_SUCCESS);
    CHECK(r_first.ulReserved == 0 && r_first.ulRecipClass == 1u);
    CHECK(bstr_a_eq(r_first.bstrName, "first.probe@example.invalid"));
    CHECK(bstr_a_eq(r_first.bstrAddress, "SMTP:first.probe@example.invalid"));
    CHECK(r_first.ulEIDSize == 0 && r_first.bstrEID == NULL);

    // Reuse the same VbRecip through mapistub.dll with an already-prefixed SMTP address.
    BSTR_64 b_second = make_bstr_a("SMTP:second@example.invalid");
    CHECK(b_second != NULL);
    CHECK(pResolveStub(0, 0, b_second, 0, 0, &r_first) == SUCCESS_SUCCESS);
    CHECK(bstr_a_eq(r_first.bstrName, "SMTP:second@example.invalid"));
    CHECK(bstr_a_eq(r_first.bstrAddress, "SMTP:second@example.invalid"));
    free_vb_recip(&r_first);
    g_SysFreeString(b_first);
    g_SysFreeString(b_second);

    // 2. Verify all 5 scoped BMAPI* names and ordinals across both mapi32 and mapistub.
    struct { WORD ord; const char *name; } slots[] = {
        { 221, "BMAPISaveMail" },
        { 222, "BMAPIReadMail" },
        { 223, "BMAPIGetReadMail" },
        { 224, "BMAPIFindNext" },
        { 228, "BMAPIResolveName" },
    };
    for (size_t i = 0; i < sizeof(slots) / sizeof(slots[0]); i++) {
        void *m_name = (void *)GetProcAddress(mapi, slots[i].name);
        void *m_ord  = (void *)GetProcAddress(mapi, MAKEINTRESOURCEA(slots[i].ord));
        void *s_name = (void *)GetProcAddress(stub, slots[i].name);
        void *s_ord  = (void *)GetProcAddress(stub, MAKEINTRESOURCEA(slots[i].ord));
        CHECK(m_name && m_name == m_ord && s_name && s_name == s_ord);
    }

    fn_BMAPISaveMail    pSaveMapi    = (fn_BMAPISaveMail)(void *)GetProcAddress(mapi, "BMAPISaveMail");
    fn_BMAPISaveMail    pSaveStub    = (fn_BMAPISaveMail)(void *)GetProcAddress(stub, "BMAPISaveMail");
    fn_BMAPIReadMail    pReadMapi    = (fn_BMAPIReadMail)(void *)GetProcAddress(mapi, "BMAPIReadMail");
    fn_BMAPIGetReadMail pGetReadStub = (fn_BMAPIGetReadMail)(void *)GetProcAddress(stub, "BMAPIGetReadMail");
    fn_BMAPIFindNext    pFindMapi    = (fn_BMAPIFindNext)(void *)GetProcAddress(mapi, "BMAPIFindNext");
    fn_BMAPIFindNext    pFindStub    = (fn_BMAPIFindNext)(void *)GetProcAddress(stub, "BMAPIFindNext");

    fn_MAPILogon        pLogon       = (fn_MAPILogon)(void *)GetProcAddress(mapi, "MAPILogon");
    fn_MAPILogoff       pLogoff      = (fn_MAPILogoff)(void *)GetProcAddress(mapi, "MAPILogoff");
    fn_MAPISaveMail     pSmapiSave   = (fn_MAPISaveMail)(void *)GetProcAddress(mapi, "MAPISaveMail");
    fn_MAPIDeleteMail   pDeleteMail  = (fn_MAPIDeleteMail)(void *)GetProcAddress(mapi, "MAPIDeleteMail");
    fn_CchOfEncoding    pCchEnc      = (fn_CchOfEncoding)(void *)GetProcAddress(mapi, "CchOfEncoding@4");
    fn_EncodeID         pEncodeID    = (fn_EncodeID)(void *)GetProcAddress(mapi, "EncodeID@12");
    fn_FDecodeID        pDecodeID    = (fn_FDecodeID)(void *)GetProcAddress(mapi, "FDecodeID@12");
    CHECK(pSaveMapi && pSaveStub && pReadMapi && pGetReadStub && pFindMapi && pFindStub);
    CHECK(pLogon && pLogoff && pSmapiSave && pDeleteMail && pCchEnc && pEncodeID && pDecodeID);

    void *noaccess = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    CHECK(noaccess != NULL);

    // 3. Positive local-mail round-trip: MAPILogon -> BMAPISaveMail -> BMAPIFindNext ->
    //    BMAPIReadMail -> BMAPIGetReadMail -> update -> MAPIDeleteMail -> MAPILogoff.
    LHANDLE_64 session = 0;
    CHECK(pLogon(0, NULL, NULL, 0, 0, &session) == SUCCESS_SUCCESS && session != 0);

    const BYTE raw_eid[5] = { 0x10, 0x00, 0x5A, 0xC3, 0xFE };
    char eid_ascii[64];
    memset(eid_ascii, 0, sizeof(eid_ascii));
    CHECK(pCchEnc(sizeof(raw_eid)) < sizeof(eid_ascii));
    pEncodeID(raw_eid, sizeof(raw_eid), eid_ascii);
    WCHAR eid_wide[64];
    size_t eid_len = strlen(eid_ascii);
    for (size_t i = 0; i <= eid_len; i++) {
        eid_wide[i] = (WCHAR)(unsigned char)eid_ascii[i];
    }

    GuestSafeArray *sa_recips = make_record_sa((ULONG)sizeof(GuestVbRecip), 2);
    CHECK(sa_recips != NULL);
    LPVOID raw_recips = NULL;
    CHECK(g_SafeArrayAccessData(sa_recips, &raw_recips) == S_OK && raw_recips != NULL);
    GuestVbRecip *rin = (GuestVbRecip *)raw_recips;
    rin[0].ulReserved   = 0;
    rin[0].ulRecipClass = 1u; // MAPI_TO
    rin[0].bstrName     = g_SysAllocString(L"Alice Draft");
    rin[0].bstrAddress  = g_SysAllocString(L"SMTP:alice@example.invalid");
    rin[0].ulEIDSize    = (ULONG)((eid_len + 1) * sizeof(WCHAR));
    rin[0].bstrEID      = g_SysAllocString(eid_wide);

    rin[1].ulReserved   = 0;
    rin[1].ulRecipClass = 2u; // MAPI_CC
    rin[1].bstrName     = g_SysAllocString(L"Bob Draft");
    rin[1].bstrAddress  = g_SysAllocString(L"SMTP:bob@example.invalid");
    rin[1].ulEIDSize    = 0;
    rin[1].bstrEID      = NULL;
    CHECK(g_SafeArrayUnaccessData(sa_recips) == S_OK);

    GuestVbMessage msg1;
    memset(&msg1, 0, sizeof(msg1));
    msg1.bstrSubject        = make_bstr_a("BMAPI Subject 1");
    msg1.bstrNoteText       = make_bstr_a("BMAPI Body Line 1\r\nLine 2");
    msg1.bstrMessageType    = make_bstr_a("IPM.Note.BMAPI");
    msg1.bstrDateReceived   = make_bstr_a("2026/12/14 02:15");
    msg1.bstrConversationID = make_bstr_a("thread-132");
    msg1.flFlags            = MAPI_UNREAD;
    msg1.nRecipCount        = 2u;
    msg1.nFileCount         = 0u;

    GuestSafeArray *sa_files_null = NULL;
    BSTR_64 msg1_id = NULL;
    CHECK(pSaveMapi(session, 0, &msg1, &sa_recips, &sa_files_null, 0, 0, &msg1_id) == SUCCESS_SUCCESS);
    CHECK(msg1_id != NULL && g_SysStringByteLen(msg1_id) > 5u);
    CHECK(memcmp(msg1_id, "MAPI-", 5) == 0);

    // Save a second read draft via mapistub.dll with default IPM.Note type.
    GuestVbMessage msg2;
    memset(&msg2, 0, sizeof(msg2));
    msg2.bstrSubject  = make_bstr_a("BMAPI Subject 2");
    msg2.bstrNoteText = make_bstr_a("Second draft body");
    BSTR_64 msg2_id = make_bstr_a("");
    CHECK(pSaveStub(session, 0, &msg2, NULL, NULL, 0, 0, &msg2_id) == SUCCESS_SUCCESS);
    CHECK(msg2_id != NULL && memcmp(msg2_id, "MAPI-", 5) == 0);
    CHECK(!bstr_a_eq(msg2_id, (const char *)msg1_id));

    // BMAPIFindNext: MAPI_UNREAD_ONLY returns only msg1.
    BSTR_64 empty_filter = make_bstr_a("");
    BSTR_64 seed_empty = NULL;
    BSTR_64 found_id = NULL;
    CHECK(pFindMapi(session, 0, &empty_filter, &seed_empty, MAPI_UNREAD_ONLY, 0, &found_id) == SUCCESS_SUCCESS);
    CHECK(g_SysStringByteLen(found_id) == g_SysStringByteLen(msg1_id));
    CHECK(memcmp(found_id, msg1_id, g_SysStringByteLen(msg1_id)) == 0);
    CHECK(pFindStub(session, 0, &empty_filter, &found_id, MAPI_UNREAD_ONLY, 0, &found_id) == MAPI_E_NO_MESSAGES);

    // BMAPIFindNext: case-insensitive type filter finds msg2 ("IPM.Note").
    BSTR_64 type_note = make_bstr_a("ipm.note");
    BSTR_64 found2 = NULL;
    CHECK(pFindStub(session, 0, &type_note, NULL, 0, 0, &found2) == SUCCESS_SUCCESS);
    CHECK(g_SysStringByteLen(found2) == g_SysStringByteLen(msg2_id));
    CHECK(memcmp(found2, msg2_id, g_SysStringByteLen(msg2_id)) == 0);

    // BMAPIReadMail with MAPI_PEEK | MAPI_ENVELOPE_ONLY preserves UNREAD and omits note text.
    ULONG_PTR hmsg = (ULONG_PTR)0xDEADBEEFCAFEBABEULL;
    ULONG n_recips = 99u, n_files = 99u;
    CHECK(pReadMapi(&hmsg, &n_recips, &n_files, session, 0, &msg1_id,
                    MAPI_PEEK | MAPI_ENVELOPE_ONLY, 0) == SUCCESS_SUCCESS);
    CHECK(hmsg != 0 && (hmsg >> 32) == 0);
    CHECK(n_recips == 2u && n_files == 0u);

    GuestSafeArray *sa_out_recips = make_record_sa((ULONG)sizeof(GuestVbRecip), 2);
    CHECK(sa_out_recips != NULL);
    GuestVbMessage out_msg;
    GuestVbRecip out_orig;
    memset(&out_msg, 0, sizeof(out_msg));
    memset(&out_orig, 0, sizeof(out_orig));
    CHECK(pGetReadStub((ULONG)hmsg, &out_msg, &sa_out_recips, NULL, &out_orig) == SUCCESS_SUCCESS);
    CHECK(bstr_a_eq(out_msg.bstrSubject, "BMAPI Subject 1"));
    CHECK(out_msg.bstrNoteText == NULL);
    CHECK(bstr_a_eq(out_msg.bstrMessageType, "IPM.Note.BMAPI"));
    CHECK(bstr_a_eq(out_msg.bstrDateReceived, "2026/12/14 02:15"));
    CHECK(bstr_a_eq(out_msg.bstrConversationID, "thread-132"));
    CHECK(out_msg.flFlags == MAPI_UNREAD && out_msg.nRecipCount == 2u && out_msg.nFileCount == 0u);

    // Verify Unicode BSTR recipients and EntryID round-trip inside output SAFEARRAY.
    LPVOID out_rdata = NULL;
    CHECK(g_SafeArrayAccessData(sa_out_recips, &out_rdata) == S_OK && out_rdata != NULL);
    GuestVbRecip *rout = (GuestVbRecip *)out_rdata;
    CHECK(rout[0].ulRecipClass == 1u);
    CHECK(bstr_w_eq(rout[0].bstrName, L"Alice Draft"));
    CHECK(bstr_w_eq(rout[0].bstrAddress, L"SMTP:alice@example.invalid"));
    CHECK(bstr_w_eq(rout[0].bstrEID, eid_wide));
    CHECK(rout[0].ulEIDSize == (ULONG)((eid_len + 1) * sizeof(WCHAR)));
    CHECK(rout[1].ulRecipClass == 2u);
    CHECK(bstr_w_eq(rout[1].bstrName, L"Bob Draft"));
    CHECK(bstr_w_eq(rout[1].bstrAddress, L"SMTP:bob@example.invalid"));
    CHECK(rout[1].ulEIDSize == 0 && rout[1].bstrEID == NULL);
    free_vb_recip(&rout[0]);
    free_vb_recip(&rout[1]);
    CHECK(g_SafeArrayUnaccessData(sa_out_recips) == S_OK);
    free_vb_msg(&out_msg);

    // Handle is single-use: second BMAPIGetReadMail fails with MAPI_E_INVALID_MESSAGE.
    CHECK(pGetReadStub((ULONG)hmsg, &out_msg, NULL, NULL, NULL) == MAPI_E_INVALID_MESSAGE);

    // Normal BMAPIReadMail (no PEEK) returns full body and clears MAPI_UNREAD.
    ULONG_PTR hmsg2 = 0;
    CHECK(pReadMapi(&hmsg2, &n_recips, &n_files, session, 0, &msg1_id, 0, 0) == SUCCESS_SUCCESS);
    CHECK(pGetReadStub((ULONG)hmsg2, &out_msg, &sa_out_recips, NULL, NULL) == SUCCESS_SUCCESS);
    CHECK(bstr_a_eq(out_msg.bstrNoteText, "BMAPI Body Line 1\r\nLine 2"));
    CHECK(g_SafeArrayAccessData(sa_out_recips, &out_rdata) == S_OK);
    rout = (GuestVbRecip *)out_rdata;
    free_vb_recip(&rout[0]);
    free_vb_recip(&rout[1]);
    CHECK(g_SafeArrayUnaccessData(sa_out_recips) == S_OK);
    free_vb_msg(&out_msg);
    CHECK(pFindMapi(session, 0, &empty_filter, NULL, MAPI_UNREAD_ONLY, 0, &found_id) == MAPI_E_NO_MESSAGES);

    // In-place update via BMAPISaveMail keeps the same message ID.
    char orig_id_copy[64];
    UINT orig_id_len = g_SysStringByteLen(msg1_id);
    CHECK(orig_id_len < sizeof(orig_id_copy));
    memcpy(orig_id_copy, msg1_id, orig_id_len);
    orig_id_copy[orig_id_len] = '\0';

    GuestVbMessage upd;
    memset(&upd, 0, sizeof(upd));
    upd.bstrSubject  = make_bstr_a("Updated Subject");
    upd.bstrNoteText = make_bstr_a("Updated Body");
    CHECK(pSaveMapi(session, 0, &upd, NULL, NULL, 0, 0, &msg1_id) == SUCCESS_SUCCESS);
    CHECK(bstr_a_eq(msg1_id, orig_id_copy));

    // 4. Originator + unaligned (+1 byte) struct round-trip.
    BYTE orig_eid_bytes[4] = { 0xDE, 0xAD, 0xBE, 0xEF };
    GuestMapiRecipDesc smapi_orig;
    memset(&smapi_orig, 0, sizeof(smapi_orig));
    smapi_orig.ulRecipClass = 0u; // MAPI_ORIG
    smapi_orig.lpszName     = "Originator Local";
    smapi_orig.lpszAddress  = "SMTP:originator@example.invalid";
    smapi_orig.ulEIDSize    = sizeof(orig_eid_bytes);
    smapi_orig.lpEntryID    = orig_eid_bytes;

    GuestMapiMessage smapi_msg;
    memset(&smapi_msg, 0, sizeof(smapi_msg));
    smapi_msg.lpszSubject  = "Originator Subject";
    smapi_msg.lpszNoteText = "Originator Body";
    smapi_msg.lpOriginator = &smapi_orig;
    char smapi_id_buf[64];
    memset(smapi_id_buf, 0, sizeof(smapi_id_buf));
    CHECK(pSmapiSave(session, 0, &smapi_msg, 0, 0, smapi_id_buf) == SUCCESS_SUCCESS);

    BSTR_64 orig_msg_bstr = make_bstr_a(smapi_id_buf);
    BYTE unaligned_h[sizeof(ULONG_PTR) + 1];
    BYTE unaligned_nr[sizeof(ULONG) + 1];
    BYTE unaligned_nf[sizeof(ULONG) + 1];
    memset(unaligned_h, 0xAA, sizeof(unaligned_h));
    CHECK(pReadMapi((ULONG_PTR *)(unaligned_h + 1),
                    (ULONG *)(unaligned_nr + 1),
                    (ULONG *)(unaligned_nf + 1),
                    session, 0, &orig_msg_bstr, 0, 0) == SUCCESS_SUCCESS);
    ULONG_PTR tok_u = 0;
    memcpy(&tok_u, unaligned_h + 1, sizeof(tok_u));
    CHECK(tok_u != 0 && (tok_u >> 32) == 0);

    BYTE unaligned_vbmsg[sizeof(GuestVbMessage) + 1];
    BYTE unaligned_vborig[sizeof(GuestVbRecip) + 1];
    memset(unaligned_vbmsg, 0, sizeof(unaligned_vbmsg));
    memset(unaligned_vborig, 0, sizeof(unaligned_vborig));
    CHECK(pGetReadStub((ULONG)tok_u,
                       (GuestVbMessage *)(unaligned_vbmsg + 1),
                       NULL, NULL,
                       (GuestVbRecip *)(unaligned_vborig + 1)) == SUCCESS_SUCCESS);
    GuestVbMessage u_msg;
    GuestVbRecip u_orig;
    memcpy(&u_msg, unaligned_vbmsg + 1, sizeof(u_msg));
    memcpy(&u_orig, unaligned_vborig + 1, sizeof(u_orig));
    CHECK(bstr_a_eq(u_msg.bstrSubject, "Originator Subject"));
    CHECK(bstr_a_eq(u_msg.bstrNoteText, "Originator Body"));
    CHECK(u_orig.ulRecipClass == 0u);
    CHECK(bstr_a_eq(u_orig.bstrName, "Originator Local"));
    CHECK(bstr_a_eq(u_orig.bstrAddress, "SMTP:originator@example.invalid"));
    CHECK(u_orig.bstrEID != NULL);
    UINT orig_eid_alen = g_SysStringByteLen(u_orig.bstrEID);
    char dec_eid_str[64];
    CHECK(orig_eid_alen > 0 && orig_eid_alen < sizeof(dec_eid_str));
    memcpy(dec_eid_str, u_orig.bstrEID, orig_eid_alen);
    dec_eid_str[orig_eid_alen] = '\0';
    BYTE decoded_orig_eid[16];
    ULONG decoded_orig_len = 0;
    CHECK(pDecodeID(dec_eid_str, decoded_orig_eid, &decoded_orig_len) != FALSE);
    CHECK(decoded_orig_len == sizeof(orig_eid_bytes));
    CHECK(memcmp(decoded_orig_eid, orig_eid_bytes, sizeof(orig_eid_bytes)) == 0);
    CHECK(u_orig.ulEIDSize == (ULONG)((orig_eid_alen + 1) * sizeof(WCHAR)));
    free_vb_msg(&u_msg);
    free_vb_recip(&u_orig);
    g_SysFreeString(orig_msg_bstr);

    // 5. Negative, protected-pointer, bounds, and ownership cases.
    BSTR_64 b_unknown = make_bstr_a("local-no-at-sign");
    GuestVbRecip r_neg;
    memset(&r_neg, 0, sizeof(r_neg));
    CHECK(pResolveMapi(0, 0, b_unknown, 0, 0, &r_neg) == MAPI_E_UNKNOWN_RECIPIENT);
    CHECK(pResolveMapi(0, 0, NULL, 0, 0, &r_neg) == MAPI_E_UNKNOWN_RECIPIENT);
    CHECK(pResolveMapi(0, 0, (BSTR_64)noaccess, 0, 0, &r_neg) == MAPI_E_FAILURE);
    CHECK(pResolveMapi(0, 0, b_unknown, 0, 0, NULL) == MAPI_E_FAILURE);
    CHECK(pResolveMapi(0, 0, b_unknown, 0, 0, (GuestVbRecip *)noaccess) == MAPI_E_FAILURE);
    g_SysFreeString(b_unknown);

    // Deterministic page-boundary non-readable BSTR: readable preceding page
    // supplies 4-byte prefix (0, 1, 8, 0xFFFFFFFF) while BSTR itself is PAGE_NOACCESS.
    {
        BYTE *split = (BYTE *)VirtualAlloc(NULL, 32768, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(split != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(split + 16384, 16384, PAGE_NOACCESS, &old_prot) == TRUE);

        BSTR_64 b_keep_in = make_bstr_a("boundary.keep@example.invalid");
        CHECK(b_keep_in != NULL);
        GuestVbRecip r_keep;
        memset(&r_keep, 0, sizeof(r_keep));
        CHECK(pResolveMapi(0, 0, b_keep_in, 0, 0, &r_keep) == SUCCESS_SUCCESS);
        BSTR_64 keep_name = r_keep.bstrName;
        BSTR_64 keep_addr = r_keep.bstrAddress;

        const ULONG prefixes[4] = { 0u, 1u, 8u, 0xFFFFFFFFu };
        BSTR_64 boundary_bstr = (BSTR_64)(split + 16384);
        for (size_t i = 0; i < 4; i++) {
            memcpy(split + 16380, &prefixes[i], sizeof(ULONG));
            CHECK(pResolveMapi(0, 0, boundary_bstr, 0, 0, &r_keep) == MAPI_E_FAILURE);
            CHECK(r_keep.bstrName == keep_name && r_keep.bstrAddress == keep_addr);
        }
        CHECK(pResolveMapi(0, 0, (BSTR_64)(split + 16388), 0, 0, &r_keep) == MAPI_E_FAILURE);
        ULONG straddle_len = 8u;
        memcpy(split + 16378, &straddle_len, sizeof(ULONG));
        CHECK(pResolveMapi(0, 0, (BSTR_64)(split + 16382), 0, 0, &r_keep) == MAPI_E_FAILURE);
        straddle_len = 0xFFFFFFFFu;
        memcpy(split + 16378, &straddle_len, sizeof(ULONG));
        CHECK(pResolveMapi(0, 0, (BSTR_64)(split + 16382), 0, 0, &r_keep) == MAPI_E_FAILURE);
        CHECK(bstr_a_eq(r_keep.bstrName, "boundary.keep@example.invalid"));
        CHECK(bstr_a_eq(r_keep.bstrAddress, "SMTP:boundary.keep@example.invalid"));

        // Zero-prefixed boundary BSTR in BMAPISaveMail (*pbstr_msg_id and VbMessage field),
        // BMAPIFindNext, and BMAPIReadMail must also fail without mutating caller slots.
        ULONG zero_len = 0u;
        memcpy(split + 16380, &zero_len, sizeof(ULONG));
        BSTR_64 bad_id_slot = boundary_bstr;
        CHECK(pSaveMapi(session, 0, &upd, NULL, NULL, 0, 0, &bad_id_slot) == MAPI_E_FAILURE);
        CHECK(bad_id_slot == boundary_bstr);

        GuestVbMessage bad_subj_msg;
        memset(&bad_subj_msg, 0, sizeof(bad_subj_msg));
        bad_subj_msg.bstrSubject = boundary_bstr;
        BSTR_64 keep_id_slot = make_bstr_a("");
        BSTR_64 keep_id_orig = keep_id_slot;
        CHECK(pSaveMapi(session, 0, &bad_subj_msg, NULL, NULL, 0, 0, &keep_id_slot) == MAPI_E_FAILURE);
        CHECK(keep_id_slot == keep_id_orig);

        CHECK(pFindMapi(session, 0, &bad_id_slot, NULL, 0, 0, &keep_id_slot) == MAPI_E_INVALID_MESSAGE);
        CHECK(pFindMapi(session, 0, NULL, &bad_id_slot, 0, 0, &keep_id_slot) == MAPI_E_INVALID_MESSAGE);
        ULONG_PTR bh = (ULONG_PTR)0x3333ULL;
        CHECK(pReadMapi(&bh, &n_recips, &n_files, session, 0, &bad_id_slot, 0, 0) == MAPI_E_INVALID_MESSAGE);
        CHECK(bh == 0);

        g_SysFreeString(keep_id_slot);
        free_vb_recip(&r_keep);
        g_SysFreeString(b_keep_in);
        CHECK(VirtualFree(split, 0, MEM_RELEASE) == TRUE);
    }

    BSTR_64 bad_id = NULL;
    CHECK(pSaveMapi(session, 0, NULL, NULL, NULL, 0, 0, &bad_id) == MAPI_E_FAILURE);
    CHECK(pSaveMapi(session, 0, (GuestVbMessage *)noaccess, NULL, NULL, 0, 0, &bad_id) == MAPI_E_FAILURE);
    CHECK(pSaveMapi(session, 0, &upd, NULL, NULL, 0, 0, NULL) == MAPI_E_INVALID_MESSAGE);
    CHECK(pSaveMapi(session, 0, &upd, NULL, NULL, 0, 0, (BSTR_64 *)noaccess) == MAPI_E_INVALID_MESSAGE);
    CHECK(pSaveMapi(0, 0, &upd, NULL, NULL, 0, 0, &bad_id) == MAPI_E_INVALID_SESSION);

    BSTR_64 missing_id = make_bstr_a("MAPI-DEADBEEF");
    CHECK(pSaveMapi(session, 0, &upd, NULL, NULL, 0, 0, &missing_id) == MAPI_E_INVALID_MESSAGE);

    GuestVbMessage too_many;
    memset(&too_many, 0, sizeof(too_many));
    too_many.nRecipCount = 5000u;
    CHECK(pSaveMapi(session, 0, &too_many, NULL, NULL, 0, 0, &bad_id) == MAPI_E_TOO_MANY_RECIPS);

    // Undersized recipient SAFEARRAY and wrong cbElements SAFEARRAY.
    GuestSafeArray *sa_small = make_record_sa((ULONG)sizeof(GuestVbRecip), 1);
    GuestVbMessage need_two;
    memset(&need_two, 0, sizeof(need_two));
    need_two.nRecipCount = 2u;
    CHECK(pSaveMapi(session, 0, &need_two, &sa_small, NULL, 0, 0, &bad_id) == MAPI_E_INVALID_RECIPS);

    GuestSafeArray *sa_wrong_sz = make_record_sa(4u, 2);
    CHECK(pSaveMapi(session, 0, &need_two, &sa_wrong_sz, NULL, 0, 0, &bad_id) == MAPI_E_FAILURE);
    CHECK(g_SafeArrayDestroy(sa_wrong_sz) == S_OK);

    // Invalid encoded EntryID fails with MAPI_E_INVALID_RECIPS.
    LPVOID small_data = NULL;
    CHECK(g_SafeArrayAccessData(sa_small, &small_data) == S_OK);
    GuestVbRecip *bad_rec = (GuestVbRecip *)small_data;
    bad_rec[0].ulRecipClass = 1u;
    bad_rec[0].ulEIDSize    = 16u;
    bad_rec[0].bstrEID      = g_SysAllocString(L"\x007f" L"BAD");
    CHECK(g_SafeArrayUnaccessData(sa_small) == S_OK);
    GuestVbMessage need_one;
    memset(&need_one, 0, sizeof(need_one));
    need_one.nRecipCount = 1u;
    CHECK(pSaveMapi(session, 0, &need_one, &sa_small, NULL, 0, 0, &bad_id) == MAPI_E_INVALID_RECIPS);
    CHECK(g_SafeArrayAccessData(sa_small, &small_data) == S_OK);
    free_vb_recip((GuestVbRecip *)small_data);
    CHECK(g_SafeArrayUnaccessData(sa_small) == S_OK);
    CHECK(g_SafeArrayDestroy(sa_small) == S_OK);

    // Attachments: undersized file SAFEARRAY -> MAPI_E_ATTACHMENT_NOT_FOUND;
    // valid file SAFEARRAY -> MAPI_E_NOT_SUPPORTED (no host file access).
    GuestVbMessage with_file;
    memset(&with_file, 0, sizeof(with_file));
    with_file.nFileCount = 1u;
    GuestSafeArray *sa_file_empty = make_record_sa((ULONG)sizeof(GuestVbFile), 0);
    CHECK(pSaveMapi(session, 0, &with_file, NULL, &sa_file_empty, 0, 0, &bad_id) == MAPI_E_ATTACHMENT_NOTFOUND);
    CHECK(g_SafeArrayDestroy(sa_file_empty) == S_OK);

    GuestSafeArray *sa_file_one = make_record_sa((ULONG)sizeof(GuestVbFile), 1);
    CHECK(pSaveMapi(session, 0, &with_file, NULL, &sa_file_one, 0, 0, &bad_id) == MAPI_E_NOT_SUPPORTED);
    CHECK(g_SafeArrayDestroy(sa_file_one) == S_OK);

    // BMAPIFindNext negative cases.
    CHECK(pFindMapi(0, 0, NULL, NULL, 0, 0, &found_id) == MAPI_E_INVALID_SESSION);
    CHECK(pFindMapi(session, 0, NULL, NULL, 0, 0, NULL) == MAPI_E_FAILURE);
    CHECK(pFindMapi(session, 0, NULL, NULL, 0, 0, (BSTR_64 *)noaccess) == MAPI_E_FAILURE);
    CHECK(pFindMapi(session, 0, (BSTR_64 *)noaccess, NULL, 0, 0, &found_id) == MAPI_E_INVALID_MESSAGE);
    CHECK(pFindMapi(session, 0, NULL, (BSTR_64 *)noaccess, 0, 0, &found_id) == MAPI_E_INVALID_MESSAGE);

    // BMAPIReadMail & BMAPIGetReadMail negative cases.
    ULONG_PTR bad_h = (ULONG_PTR)0x5555ULL;
    CHECK(pReadMapi(NULL, &n_recips, &n_files, session, 0, &missing_id, 0, 0) == MAPI_E_FAILURE);
    CHECK(pReadMapi((ULONG_PTR *)noaccess, &n_recips, &n_files, session, 0, &missing_id, 0, 0) == MAPI_E_FAILURE);
    CHECK(pReadMapi(&bad_h, (ULONG *)noaccess, &n_files, session, 0, &missing_id, 0, 0) == MAPI_E_FAILURE);
    CHECK(bad_h == 0);
    bad_h = (ULONG_PTR)0x7777ULL;
    CHECK(pReadMapi(&bad_h, &n_recips, &n_files, session, 0, &missing_id, 0, 0) == MAPI_E_INVALID_MESSAGE);
    CHECK(bad_h == 0);
    CHECK(pReadMapi(&bad_h, &n_recips, &n_files, session, 0, (BSTR_64 *)noaccess, 0, 0) == MAPI_E_INVALID_MESSAGE);
    CHECK(pReadMapi(&bad_h, &n_recips, &n_files, session, 0, &msg1_id, MAPI_BODY_AS_FILE, 0) == MAPI_E_NOT_SUPPORTED);
    CHECK(pReadMapi(&bad_h, &n_recips, &n_files, 0, 0, &msg1_id, 0, 0) == MAPI_E_INVALID_SESSION);

    CHECK(pGetReadStub(0, &out_msg, NULL, NULL, NULL) == MAPI_E_INSUFFICIENT_MEMORY);
    CHECK(pGetReadStub(0x7FFF0001u, &out_msg, NULL, NULL, NULL) == MAPI_E_INVALID_MESSAGE);

    // Protected output vbMsg on a real handle fails cleanly AND consumes/frees the handle.
    ULONG_PTR hmsg3 = 0;
    CHECK(pReadMapi(&hmsg3, &n_recips, &n_files, session, 0, &msg1_id, 0, 0) == SUCCESS_SUCCESS);
    CHECK(pGetReadStub((ULONG)hmsg3, (GuestVbMessage *)noaccess, NULL, NULL, NULL) == MAPI_E_FAILURE);
    CHECK(pGetReadStub((ULONG)hmsg3, &out_msg, NULL, NULL, NULL) == MAPI_E_INVALID_MESSAGE);

    // Cleanup all allocations & session from sections 1-5.
    CHECK(pDeleteMail(session, 0, orig_id_copy, 0, 0) == SUCCESS_SUCCESS);
    CHECK(pDeleteMail(session, 0, smapi_id_buf, 0, 0) == SUCCESS_SUCCESS);
    CHECK(pLogoff(session, 0, 0, 0) == SUCCESS_SUCCESS);

    CHECK(g_SafeArrayAccessData(sa_recips, &raw_recips) == S_OK);
    rin = (GuestVbRecip *)raw_recips;
    free_vb_recip(&rin[0]);
    free_vb_recip(&rin[1]);
    CHECK(g_SafeArrayUnaccessData(sa_recips) == S_OK);
    CHECK(g_SafeArrayDestroy(sa_recips) == S_OK);
    CHECK(g_SafeArrayDestroy(sa_out_recips) == S_OK);

    free_vb_msg(&msg1);
    free_vb_msg(&msg2);
    free_vb_msg(&upd);
    g_SysFreeString(msg1_id);
    g_SysFreeString(msg2_id);
    g_SysFreeString(empty_filter);
    g_SysFreeString(type_note);
    g_SysFreeString(found_id);
    g_SysFreeString(found2);
    g_SysFreeString(missing_id);

    // 6. BSTR replacement ownership regressions: no arbitrary frees, duplicate
    //    pointers, and input/untouched-slot aliases.
    {
        ULONG len4 = 4u;
        BYTE stack_fake[16];
        memset(stack_fake, 0, sizeof(stack_fake));
        memcpy(stack_fake, &len4, sizeof(len4));
        memcpy(stack_fake + 4, "STAK", 4);
        BSTR_64 fake_stack_bstr = (BSTR_64)(stack_fake + 4);

        HANDLE priv_heap = HeapCreate(0, 0, 0);
        CHECK(priv_heap != NULL);
        BYTE *priv_blk = (BYTE *)HeapAlloc(priv_heap, HEAP_ZERO_MEMORY, 10);
        CHECK(priv_blk != NULL);
        memcpy(priv_blk, &len4, sizeof(len4));
        memcpy(priv_blk + 4, "PRIV", 4);
        BSTR_64 fake_priv_bstr = (BSTR_64)(priv_blk + 4);

        HANDLE proc_heap = GetProcessHeap();
        CHECK(proc_heap != NULL);
        BYTE *proc_blk = (BYTE *)HeapAlloc(proc_heap, HEAP_ZERO_MEMORY, 64);
        CHECK(proc_blk != NULL);
        memcpy(proc_blk, &len4, sizeof(len4));
        memcpy(proc_blk + 4, "PROC", 4);
        BSTR_64 fake_proc_bstr = (BSTR_64)(proc_blk + 4);

        BSTR_64 b_own = make_bstr_a("own.check@example.invalid");
        CHECK(b_own != NULL);
        GuestVbRecip r_own;
        memset(&r_own, 0, sizeof(r_own));
        r_own.bstrName    = fake_stack_bstr;
        r_own.bstrAddress = fake_priv_bstr;
        r_own.bstrEID     = fake_proc_bstr;
        CHECK(pResolveMapi(0, 0, b_own, 0, 0, &r_own) == SUCCESS_SUCCESS);
        CHECK(memcmp(stack_fake + 4, "STAK", 4) == 0);
        CHECK(HeapSize(priv_heap, 0, priv_blk) == 10u);
        CHECK(HeapSize(proc_heap, 0, proc_blk) == 64u);
        CHECK(bstr_a_eq(r_own.bstrName, "own.check@example.invalid"));
        CHECK(bstr_a_eq(r_own.bstrAddress, "SMTP:own.check@example.invalid"));
        CHECK(r_own.bstrEID == NULL);
        free_vb_recip(&r_own);
        CHECK(HeapFree(priv_heap, 0, priv_blk) == TRUE);
        CHECK(HeapDestroy(priv_heap) == TRUE);
        CHECK(HeapFree(proc_heap, 0, proc_blk) == TRUE);

        // Duplicate old BSTRs in one VbRecip freed cleanly once after staging.
        BSTR_64 b_dup = make_bstr_a("dup-old");
        CHECK(b_dup != NULL);
        r_own.bstrName    = b_dup;
        r_own.bstrAddress = b_dup;
        r_own.bstrEID     = b_dup;
        CHECK(pResolveStub(0, 0, b_own, 0, 0, &r_own) == SUCCESS_SUCCESS);
        CHECK(r_own.bstrName != NULL && r_own.bstrAddress != NULL && r_own.bstrName != r_own.bstrAddress);
        CHECK(bstr_a_eq(r_own.bstrName, "own.check@example.invalid"));
        CHECK(bstr_a_eq(r_own.bstrAddress, "SMTP:own.check@example.invalid"));
        free_vb_recip(&r_own);

        // Alias with [in] bstr_name must preserve caller's input BSTR.
        r_own.bstrName    = b_own;
        r_own.bstrAddress = b_own;
        CHECK(pResolveMapi(0, 0, b_own, 0, 0, &r_own) == SUCCESS_SUCCESS);
        CHECK(r_own.bstrName != b_own && r_own.bstrAddress != b_own);
        CHECK(bstr_a_eq(b_own, "own.check@example.invalid"));
        free_vb_recip(&r_own);
        g_SysFreeString(b_own);
    }

    // 7. SAFEARRAY descriptor lifetime, bounds, unaligned FADF_AUTO, partial
    //    copyout prevention, and cross-slot alias regressions.
    LHANDLE_64 sess2 = 0;
    CHECK(pLogon(0, NULL, NULL, 0, 0, &sess2) == SUCCESS_SUCCESS && sess2 != 0);
    {
        GuestVbMessage m_one;
        memset(&m_one, 0, sizeof(m_one));
        m_one.nRecipCount = 1u;
        BSTR_64 dummy_id = NULL;

        // Destroyed data (FADF_DATADELETED) rejected.
        GuestSafeArray *sa_del_data = make_record_sa((ULONG)sizeof(GuestVbRecip), 1);
        CHECK(sa_del_data != NULL);
        CHECK(g_SafeArrayDestroyData(sa_del_data) == S_OK);
        CHECK(pSaveMapi(sess2, 0, &m_one, &sa_del_data, NULL, 0, 0, &dummy_id) == MAPI_E_FAILURE);
        CHECK(g_SafeArrayDestroyDescriptor(sa_del_data) == S_OK);

        // Destroyed descriptor alone (dangling descriptor) rejected.
        GuestSafeArray *sa_del_desc = make_record_sa((ULONG)sizeof(GuestVbRecip), 1);
        CHECK(sa_del_desc != NULL);
        LPVOID orphaned_data = sa_del_desc->pvData;
        CHECK(orphaned_data != NULL);
        CHECK(g_SafeArrayDestroyDescriptor(sa_del_desc) == S_OK);
        CHECK(pSaveMapi(sess2, 0, &m_one, &sa_del_desc, NULL, 0, 0, &dummy_id) == MAPI_E_FAILURE);
        CHECK(HeapFree(GetProcessHeap(), 0, orphaned_data) == TRUE);

        // Tampered cElements > backing allocation, FADF_BSTR, and saturated cLocks.
        GuestSafeArray *sa_chk = make_record_sa((ULONG)sizeof(GuestVbRecip), 1);
        CHECK(sa_chk != NULL);
        GuestVbMessage m_two;
        memset(&m_two, 0, sizeof(m_two));
        m_two.nRecipCount = 2u;
        sa_chk->rgsabound[0].cElements = 2u;
        CHECK(pSaveMapi(sess2, 0, &m_two, &sa_chk, NULL, 0, 0, &dummy_id) == MAPI_E_FAILURE);
        sa_chk->rgsabound[0].cElements = 1u;

        sa_chk->fFeatures = FADF_BSTR_64;
        CHECK(pSaveMapi(sess2, 0, &m_one, &sa_chk, NULL, 0, 0, &dummy_id) == MAPI_E_FAILURE);
        sa_chk->fFeatures = 0u;

        sa_chk->cLocks = 0xFFFFu;
        CHECK(pSaveMapi(sess2, 0, &m_one, &sa_chk, NULL, 0, 0, &dummy_id) == MAPI_E_FAILURE);
        CHECK(sa_chk->cLocks == 0xFFFFu);
        sa_chk->cLocks = 0u;
        CHECK(g_SafeArrayDestroy(sa_chk) == S_OK);

        // Self-overlapping FADF_AUTO descriptor rejected.
        GuestSafeArray self_sa;
        memset(&self_sa, 0, sizeof(self_sa));
        self_sa.cDims = 1u;
        self_sa.fFeatures = FADF_AUTO_64;
        self_sa.cbElements = (ULONG)sizeof(GuestVbRecip);
        self_sa.pvData = &self_sa;
        self_sa.rgsabound[0].cElements = 1u;
        GuestSafeArray *p_self_sa = &self_sa;
        CHECK(pSaveMapi(sess2, 0, &m_one, &p_self_sa, NULL, 0, 0, &dummy_id) == MAPI_E_FAILURE);

        // Unaligned (+1 byte) FADF_AUTO SAFEARRAY + unaligned VbMessage + BSTR* round-trip
        // with aliased subject/id and aliased filter/out_id.
        BYTE u_rec_buf[sizeof(GuestVbRecip) + 1];
        memset(u_rec_buf, 0, sizeof(u_rec_buf));
        GuestVbRecip u_rec_val;
        memset(&u_rec_val, 0, sizeof(u_rec_val));
        u_rec_val.ulRecipClass = 1u;
        u_rec_val.bstrName     = g_SysAllocString(L"Unaligned User");
        u_rec_val.bstrAddress  = g_SysAllocString(L"SMTP:unaligned@example.invalid");
        memcpy(u_rec_buf + 1, &u_rec_val, sizeof(u_rec_val));

        BYTE u_sa_buf[sizeof(GuestSafeArray) + 1];
        memset(u_sa_buf, 0, sizeof(u_sa_buf));
        GuestSafeArray u_sa_val;
        memset(&u_sa_val, 0, sizeof(u_sa_val));
        u_sa_val.cDims = 1u;
        u_sa_val.fFeatures = FADF_AUTO_64;
        u_sa_val.cbElements = (ULONG)sizeof(GuestVbRecip);
        u_sa_val.pvData = u_rec_buf + 1;
        u_sa_val.rgsabound[0].cElements = 1u;
        memcpy(u_sa_buf + 1, &u_sa_val, sizeof(u_sa_val));

        BYTE u_ppsa_buf[sizeof(GuestSafeArray *) + 1];
        GuestSafeArray *u_psa_ptr = (GuestSafeArray *)(u_sa_buf + 1);
        memcpy(u_ppsa_buf + 1, &u_psa_ptr, sizeof(u_psa_ptr));

        BSTR_64 shared_empty = make_bstr_a("");
        BSTR_64 u_body = make_bstr_a("Unaligned Auto Body");
        BYTE u_msg_buf[sizeof(GuestVbMessage) + 1];
        memset(u_msg_buf, 0, sizeof(u_msg_buf));
        GuestVbMessage u_msg_val;
        memset(&u_msg_val, 0, sizeof(u_msg_val));
        u_msg_val.bstrSubject  = shared_empty;
        u_msg_val.bstrNoteText = u_body;
        u_msg_val.nRecipCount  = 1u;
        memcpy(u_msg_buf + 1, &u_msg_val, sizeof(u_msg_val));

        // *pbstr_msg_id aliases u_msg_val.bstrSubject -> must NOT free shared_empty.
        BYTE u_id_buf[sizeof(BSTR_64) + 1];
        memcpy(u_id_buf + 1, &shared_empty, sizeof(shared_empty));
        CHECK(pSaveMapi(sess2, 0,
                        (GuestVbMessage *)(u_msg_buf + 1),
                        (GuestSafeArray **)(u_ppsa_buf + 1),
                        NULL, 0, 0,
                        (BSTR_64 *)(u_id_buf + 1)) == SUCCESS_SUCCESS);
        BSTR_64 u_saved_id = NULL;
        memcpy(&u_saved_id, u_id_buf + 1, sizeof(u_saved_id));
        CHECK(u_saved_id != NULL && u_saved_id != shared_empty);
        CHECK(g_SysStringByteLen(shared_empty) == 0u);
        GuestSafeArray u_sa_after;
        memcpy(&u_sa_after, u_sa_buf + 1, sizeof(u_sa_after));
        CHECK(u_sa_after.cLocks == 0u);

        // BMAPIFindNext alias: out_id initially aliases distinct filter variable.
        BSTR_64 f_type = make_bstr_a("IPM.Note");
        BSTR_64 f_out  = f_type;
        CHECK(pFindMapi(sess2, 0, &f_type, NULL, 0, 0, &f_out) == SUCCESS_SUCCESS);
        CHECK(f_out != f_type && bstr_a_eq(f_type, "IPM.Note"));
        g_SysFreeString(f_type);
        g_SysFreeString(f_out);

        // Partial copyout rollback: valid pre-populated SA + protected vbMsg
        // leaves SA elements and sentinels completely intact and unlocked.
        ULONG_PTR h_part = 0;
        ULONG p_nr = 0, p_nf = 0;
        CHECK(pReadMapi(&h_part, &p_nr, &p_nf, sess2, 0, &u_saved_id, 0, 0) == SUCCESS_SUCCESS);
        CHECK(p_nr == 1u);
        GuestSafeArray *sa_part = make_record_sa((ULONG)sizeof(GuestVbRecip), 2);
        CHECK(sa_part != NULL);
        LPVOID part_raw = NULL;
        CHECK(g_SafeArrayAccessData(sa_part, &part_raw) == S_OK);
        GuestVbRecip *pr = (GuestVbRecip *)part_raw;
        BSTR_64 sent_w = g_SysAllocString(L"Sentinel Untouched");
        pr[0].ulReserved   = 0x77u;
        pr[0].ulRecipClass = 3u;
        pr[0].bstrName     = sent_w;
        pr[1].ulRecipClass = 9u;
        pr[1].bstrName     = sent_w;
        CHECK(g_SafeArrayUnaccessData(sa_part) == S_OK);

        CHECK(pGetReadStub((ULONG)h_part, (GuestVbMessage *)noaccess, &sa_part, NULL, NULL) == MAPI_E_FAILURE);
        CHECK(sa_part->cLocks == 0u);
        CHECK(g_SafeArrayAccessData(sa_part, &part_raw) == S_OK);
        pr = (GuestVbRecip *)part_raw;
        CHECK(pr[0].ulReserved == 0x77u && pr[0].ulRecipClass == 3u && pr[0].bstrName == sent_w);
        CHECK(bstr_w_eq(sent_w, L"Sentinel Untouched"));
        CHECK(g_SafeArrayUnaccessData(sa_part) == S_OK);
        // Handle was consumed on failure.
        GuestVbMessage tmp_m;
        memset(&tmp_m, 0, sizeof(tmp_m));
        CHECK(pGetReadStub((ULONG)h_part, &tmp_m, &sa_part, NULL, NULL) == MAPI_E_INVALID_MESSAGE);

        // Now unpack validly with sa_part[0].bstrName == sa_part[1].bstrName (trailing alias)
        // and duplicate overwritten BSTR across tmp_m fields -> sent_w must stay alive.
        CHECK(pReadMapi(&h_part, &p_nr, &p_nf, sess2, 0, &u_saved_id, 0, 0) == SUCCESS_SUCCESS);
        BSTR_64 dup_m = make_bstr_a("dup-msg");
        tmp_m.bstrSubject  = dup_m;
        tmp_m.bstrNoteText = dup_m;
        CHECK(pGetReadStub((ULONG)h_part, &tmp_m, &sa_part, NULL, NULL) == SUCCESS_SUCCESS);
        CHECK(bstr_a_eq(tmp_m.bstrNoteText, "Unaligned Auto Body"));
        CHECK(g_SafeArrayAccessData(sa_part, &part_raw) == S_OK);
        pr = (GuestVbRecip *)part_raw;
        CHECK(bstr_w_eq(pr[0].bstrName, L"Unaligned User"));
        CHECK(pr[1].bstrName == sent_w && bstr_w_eq(sent_w, L"Sentinel Untouched"));
        free_vb_recip(&pr[0]);
        CHECK(g_SafeArrayUnaccessData(sa_part) == S_OK);
        CHECK(g_SafeArrayDestroy(sa_part) == S_OK);
        g_SysFreeString(sent_w);
        free_vb_msg(&tmp_m);

        // Overlapping vbMsg and FADF_AUTO pvData rejected cleanly with zero writes.
        CHECK(pReadMapi(&h_part, &p_nr, &p_nf, sess2, 0, &u_saved_id, 0, 0) == SUCCESS_SUCCESS);
        BYTE ov_buf[sizeof(GuestVbMessage) + sizeof(GuestVbRecip)];
        memset(ov_buf, 0, sizeof(ov_buf));
        GuestSafeArray ov_sa;
        memset(&ov_sa, 0, sizeof(ov_sa));
        ov_sa.cDims = 1u;
        ov_sa.fFeatures = FADF_AUTO_64;
        ov_sa.cbElements = (ULONG)sizeof(GuestVbRecip);
        ov_sa.pvData = ov_buf + 16;
        ov_sa.rgsabound[0].cElements = 1u;
        GuestSafeArray *p_ov_sa = &ov_sa;
        CHECK(pGetReadStub((ULONG)h_part, (GuestVbMessage *)ov_buf, &p_ov_sa, NULL, NULL) == MAPI_E_FAILURE);
        CHECK(ov_sa.cLocks == 0u);
        for (size_t i = 0; i < sizeof(ov_buf); i++) {
            CHECK(ov_buf[i] == 0);
        }

        g_SysFreeString(u_rec_val.bstrName);
        g_SysFreeString(u_rec_val.bstrAddress);
        g_SysFreeString(shared_empty);
        g_SysFreeString(u_body);
        g_SysFreeString(u_saved_id);
    }

    // 8. Aggregate allocation limits (per-message amplification & retained-handle
    //    byte cap with MAPI_UNREAD rollback).
    {
        const UINT one_mb_chars = 1024u * 1024u;
        WCHAR *wide_buf = (WCHAR *)HeapAlloc(GetProcessHeap(), 0, (SIZE_T)one_mb_chars * sizeof(WCHAR));
        CHECK(wide_buf != NULL);
        for (UINT i = 0; i < one_mb_chars; i++) {
            wide_buf[i] = L'A';
        }
        BSTR_64 big_w = g_SysAllocStringLen(wide_buf, one_mb_chars);
        CHECK(big_w != NULL);
        CHECK(HeapFree(GetProcessHeap(), 0, wide_buf) == TRUE);

        GuestSafeArray *sa_amp = make_record_sa((ULONG)sizeof(GuestVbRecip), 18u);
        CHECK(sa_amp != NULL);
        LPVOID amp_raw = NULL;
        CHECK(g_SafeArrayAccessData(sa_amp, &amp_raw) == S_OK);
        GuestVbRecip *ar = (GuestVbRecip *)amp_raw;
        for (UINT i = 0; i < 18u; i++) {
            ar[i].ulRecipClass = 1u;
            ar[i].bstrName = big_w;
        }
        CHECK(g_SafeArrayUnaccessData(sa_amp) == S_OK);

        GuestVbMessage amp_msg;
        memset(&amp_msg, 0, sizeof(amp_msg));
        amp_msg.nRecipCount = 18u;
        BSTR_64 keep_id = make_bstr_a("KEEP-ID");
        BSTR_64 keep_orig = keep_id;
        CHECK(pSaveMapi(sess2, 0, &amp_msg, &sa_amp, NULL, 0, 0, &keep_id) == MAPI_E_INSUFFICIENT_MEMORY);
        CHECK(keep_id == keep_orig && bstr_a_eq(keep_id, "KEEP-ID"));
        g_SysFreeString(keep_id);
        g_SysFreeString(big_w);
        CHECK(g_SafeArrayDestroy(sa_amp) == S_OK);

        // Save one 4 MiB unread message, fill retained-handle byte budget,
        // verify non-PEEK failure preserves MAPI_UNREAD, then drain cleanly.
        const UINT four_mb = 4u * 1024u * 1024u;
        char *body_4m = (char *)HeapAlloc(GetProcessHeap(), 0, four_mb);
        CHECK(body_4m != NULL);
        memset(body_4m, 'B', four_mb);
        BSTR_64 b_body_4m = g_SysAllocStringByteLen(body_4m, four_mb);
        CHECK(b_body_4m != NULL);
        CHECK(HeapFree(GetProcessHeap(), 0, body_4m) == TRUE);

        GuestVbMessage big_msg;
        memset(&big_msg, 0, sizeof(big_msg));
        big_msg.bstrSubject  = make_bstr_a("Retained Cap Subject");
        big_msg.bstrNoteText = b_body_4m;
        big_msg.flFlags      = MAPI_UNREAD;
        BSTR_64 big_id = NULL;
        CHECK(pSaveMapi(sess2, 0, &big_msg, NULL, NULL, 0, 0, &big_id) == SUCCESS_SUCCESS);
        CHECK(big_id != NULL);

        ULONG retained[16];
        UINT retained_cnt = 0;
        int hit_cap = 0;
        for (UINT i = 0; i < 16u; i++) {
            ULONG_PTR h_cur = 0;
            ULONG r_nr = 0, r_nf = 0;
            ULONG rc = pReadMapi(&h_cur, &r_nr, &r_nf, sess2, 0, &big_id, MAPI_PEEK, 0);
            if (rc == MAPI_E_INSUFFICIENT_MEMORY) {
                CHECK(h_cur == 0);
                hit_cap = 1;
                break;
            }
            CHECK(rc == SUCCESS_SUCCESS && h_cur != 0);
            retained[retained_cnt++] = (ULONG)h_cur;
        }
        CHECK(hit_cap == 1 && retained_cnt >= 1u);

        // Non-PEEK read at cap must fail AND preserve MAPI_UNREAD.
        ULONG_PTR fail_h = (ULONG_PTR)0x2222ULL;
        ULONG fail_nr = 77u, fail_nf = 88u;
        CHECK(pReadMapi(&fail_h, &fail_nr, &fail_nf, sess2, 0, &big_id, 0, 0) == MAPI_E_INSUFFICIENT_MEMORY);
        CHECK(fail_h == 0 && fail_nr == 77u && fail_nf == 88u);

        BSTR_64 unread_id = NULL;
        CHECK(pFindMapi(sess2, 0, NULL, NULL, MAPI_UNREAD_ONLY, 0, &unread_id) == SUCCESS_SUCCESS);
        CHECK(g_SysStringByteLen(unread_id) == g_SysStringByteLen(big_id));
        CHECK(memcmp(unread_id, big_id, g_SysStringByteLen(big_id)) == 0);
        g_SysFreeString(unread_id);

        // Consuming one retained handle frees budget for a subsequent read.
        GuestVbMessage drained;
        memset(&drained, 0, sizeof(drained));
        CHECK(pGetReadStub(retained[--retained_cnt], &drained, NULL, NULL, NULL) == SUCCESS_SUCCESS);
        free_vb_msg(&drained);

        ULONG_PTR retry_h = 0;
        ULONG retry_nr = 0, retry_nf = 0;
        CHECK(pReadMapi(&retry_h, &retry_nr, &retry_nf, sess2, 0, &big_id, MAPI_PEEK, 0) == SUCCESS_SUCCESS);
        CHECK(retry_h != 0);
        retained[retained_cnt++] = (ULONG)retry_h;

        while (retained_cnt > 0u) {
            CHECK(pGetReadStub(retained[--retained_cnt], &drained, NULL, NULL, NULL) == SUCCESS_SUCCESS);
            free_vb_msg(&drained);
        }

        free_vb_msg(&big_msg);
        g_SysFreeString(big_id);
    }
    CHECK(pLogoff(sess2, 0, 0, 0) == SUCCESS_SUCCESS);

    CHECK(VirtualFree(noaccess, 0, MEM_RELEASE) == TRUE);

    puts("PASS zero_mapi132");
    return 0;
}
