// Local MAPI EntryID/MsgID helpers, BuildDisplayTable, and HrValidateIPMSubtree
// verified through both mapi32.dll and mapistub.dll (by decorated name and
// ordinal). Strictly guest-local; no mail transmission or external network.
#undef _WIN32_WINNT
#include "check.h"
#include <mapiutil.h>
#include <mapitags.h>

typedef SCODE (WINAPI *alloc_buf_fn)(ULONG, LPVOID *);
typedef SCODE (WINAPI *alloc_more_fn)(ULONG, LPVOID, LPVOID *);
typedef ULONG (WINAPI *free_buf_fn)(LPVOID);
typedef HRESULT (WINAPI *sz_from_eid_fn)(ULONG, const BYTE *, LPSTR *);
typedef HRESULT (WINAPI *eid_from_sz_fn)(LPSTR, ULONG *, BYTE **);
typedef HRESULT (WINAPI *decompose_eid_fn)(LPVOID, ULONG, const BYTE *, ULONG *, BYTE **, ULONG *, BYTE **);
typedef HRESULT (WINAPI *compose_msgid_fn)(LPVOID, ULONG, const BYTE *, ULONG, const BYTE *, LPSTR *);
typedef HRESULT (WINAPI *decompose_msgid_fn)(LPVOID, LPSTR, ULONG *, BYTE **, ULONG *, BYTE **);
typedef HRESULT (WINAPI *build_dt_fn)(LPVOID, LPVOID, LPVOID, LPVOID, HINSTANCE, UINT, const DTPAGE *, ULONG, LPVOID *, LPVOID *);
typedef HRESULT (WINAPI *validate_ipm_fn)(LPVOID, ULONG, ULONG *, LPSPropValue *, LPVOID *);
typedef HRESULT (WINAPI *query_all_fn)(LPVOID, const SPropTagArray *, LPVOID, LPVOID, LONG, LPSRowSet *);
typedef void (WINAPI *free_prows_fn)(LPSRowSet);

static alloc_buf_fn g_alloc = NULL;
static alloc_more_fn g_more = NULL;
static free_buf_fn g_free = NULL;

typedef struct {
    void **vtbl;
    LONG refs;
    BYTE eid[4];
    ULONG next_id;
} MockFolder;

typedef struct {
    void **vtbl;
    LONG refs;
    ULONG valid_mask;
    ULONG set_calls;
} MockStore;

static HRESULT STDMETHODCALLTYPE mock_qi(void *self, REFIID riid, void **ppv) {
    (void)riid;
    *ppv = self;
    ((MockFolder *)self)->refs++;
    return S_OK;
}
static ULONG STDMETHODCALLTYPE mock_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((MockFolder *)self)->refs);
}
static ULONG STDMETHODCALLTYPE mock_release(void *self) {
    LONG r = InterlockedDecrement(&((MockFolder *)self)->refs);
    if (r == 0) HeapFree(GetProcessHeap(), 0, self);
    return (ULONG)r;
}
static HRESULT STDMETHODCALLTYPE mock_stub(void *self) {
    (void)self;
    return MAPI_E_NO_SUPPORT;
}

static void *g_folder_vtbl[23];
static void *g_store_vtbl[18];

static HRESULT STDMETHODCALLTYPE folder_get_props(
    void *self, const SPropTagArray *tags, ULONG flags, ULONG *count, LPSPropValue *out_props
) {
    (void)tags; (void)flags;
    MockFolder *f = (MockFolder *)self;
    LPSPropValue p = NULL;
    BYTE *b = NULL;
    if (g_alloc(sizeof(SPropValue), (LPVOID *)&p) != S_OK) return E_OUTOFMEMORY;
    if (g_more(4, p, (LPVOID *)&b) != S_OK) { g_free(p); return E_OUTOFMEMORY; }
    memcpy(b, f->eid, 4);
    p->ulPropTag = PR_ENTRYID;
    p->Value.bin.cb = 4;
    p->Value.bin.lpb = b;
    *count = 1;
    *out_props = p;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE folder_create_folder(
    void *self, ULONG ftype, LPSTR name, LPSTR comment, LPCIID iid, ULONG flags, void **out_folder
) {
    (void)ftype; (void)name; (void)comment; (void)iid; (void)flags;
    MockFolder *parent = (MockFolder *)self;
    MockFolder *child = (MockFolder *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(MockFolder));
    if (!child) return E_OUTOFMEMORY;
    child->vtbl = g_folder_vtbl;
    child->refs = 1;
    ULONG id = ++parent->next_id;
    memcpy(child->eid, &id, 4);
    child->next_id = id * 10;
    *out_folder = child;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE store_get_props(
    void *self, const SPropTagArray *tags, ULONG flags, ULONG *count, LPSPropValue *out_props
) {
    (void)tags; (void)flags;
    MockStore *s = (MockStore *)self;
    LPSPropValue p = NULL;
    if (g_alloc(sizeof(SPropValue), (LPVOID *)&p) != S_OK) return E_OUTOFMEMORY;
    p->ulPropTag = PR_VALID_FOLDER_MASK;
    p->Value.ul = s->valid_mask;
    *count = 1;
    *out_props = p;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE store_set_props(
    void *self, ULONG c_values, LPSPropValue props, LPVOID *problems
) {
    (void)problems;
    MockStore *s = (MockStore *)self;
    for (ULONG i = 0; i < c_values; i++) {
        if (props[i].ulPropTag == PR_VALID_FOLDER_MASK) {
            s->valid_mask = props[i].Value.ul;
        }
    }
    s->set_calls++;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE store_open_entry(
    void *self, ULONG cb, const BYTE *eid, LPCIID iid, ULONG flags, ULONG *obj_type, void **out_obj
) {
    (void)self; (void)eid; (void)iid; (void)flags;
    if (cb != 0) return MAPI_E_NOT_FOUND;
    MockFolder *root = (MockFolder *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(MockFolder));
    if (!root) return E_OUTOFMEMORY;
    root->vtbl = g_folder_vtbl;
    root->refs = 1;
    root->eid[0] = 1;
    root->next_id = 10;
    if (obj_type) *obj_type = MAPI_FOLDER;
    *out_obj = root;
    return S_OK;
}

static void init_mock_vtbls(void) {
    for (int i = 0; i < 23; i++) g_folder_vtbl[i] = (void *)mock_stub;
    g_folder_vtbl[0] = (void *)mock_qi;
    g_folder_vtbl[1] = (void *)mock_addref;
    g_folder_vtbl[2] = (void *)mock_release;
    g_folder_vtbl[5] = (void *)folder_get_props;
    g_folder_vtbl[22] = (void *)folder_create_folder;

    for (int i = 0; i < 18; i++) g_store_vtbl[i] = (void *)mock_stub;
    g_store_vtbl[0] = (void *)mock_qi;
    g_store_vtbl[1] = (void *)mock_addref;
    g_store_vtbl[2] = (void *)mock_release;
    g_store_vtbl[5] = (void *)store_get_props;
    g_store_vtbl[8] = (void *)store_set_props;
    g_store_vtbl[17] = (void *)store_open_entry;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mapi = LoadLibraryA("mapi32.dll");
    HMODULE stub = LoadLibraryA("mapistub.dll");
    CHECK(mapi && stub);

    g_alloc = (alloc_buf_fn)(void *)GetProcAddress(mapi, "MAPIAllocateBuffer");
    g_more = (alloc_more_fn)(void *)GetProcAddress(mapi, "MAPIAllocateMore");
    g_free = (free_buf_fn)(void *)GetProcAddress(mapi, "MAPIFreeBuffer");
    query_all_fn pQueryAll = (query_all_fn)(void *)GetProcAddress(mapi, "HrQueryAllRows@24");
    free_prows_fn pFreeProws = (free_prows_fn)(void *)GetProcAddress(mapi, "FreeProws@4");
    CHECK(g_alloc && g_more && g_free && pQueryAll && pFreeProws);

    struct { WORD ord; const char *name; } slots[] = {
        { 46, "BuildDisplayTable@40" },
        { 141, "HrSzFromEntryID@12" },
        { 142, "HrEntryIDFromSz@12" },
        { 144, "HrDecomposeEID@28" },
        { 145, "HrComposeMsgID@24" },
        { 146, "HrDecomposeMsgID@24" },
        { 195, "HrValidateIPMSubtree@20" },
    };
    for (size_t i = 0; i < sizeof(slots) / sizeof(slots[0]); i++) {
        void *p_m_name = (void *)GetProcAddress(mapi, slots[i].name);
        void *p_m_ord = (void *)GetProcAddress(mapi, MAKEINTRESOURCEA(slots[i].ord));
        void *p_s_name = (void *)GetProcAddress(stub, slots[i].name);
        void *p_s_ord = (void *)GetProcAddress(stub, MAKEINTRESOURCEA(slots[i].ord));
        CHECK(p_m_name && p_m_name == p_m_ord && p_s_name && p_s_name == p_s_ord);
    }

    sz_from_eid_fn pSzFromEID = (sz_from_eid_fn)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(141));
    eid_from_sz_fn pEIDFromSz = (eid_from_sz_fn)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(142));
    decompose_eid_fn pDecompEID = (decompose_eid_fn)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(144));
    compose_msgid_fn pCompMsg = (compose_msgid_fn)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(145));
    decompose_msgid_fn pDecompMsg = (decompose_msgid_fn)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(146));
    build_dt_fn pBuildDT = (build_dt_fn)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(46));
    validate_ipm_fn pValIPM = (validate_ipm_fn)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(195));

    // 1. EntryID hex & unaligned round-trip + invalid hex rejection
    BYTE unaligned_eid[8] = { 0xEE, 0x01, 0x23, 0x45, 0xFE, 0xDC, 0x00, 0xEE };
    LPSTR hex = NULL;
    CHECK(pSzFromEID(5, unaligned_eid + 1, &hex) == S_OK && hex != NULL);
    CHECK(strcmp(hex, "012345FEDC") == 0);
    ULONG cb = 0;
    BYTE *decoded = NULL;
    CHECK(pEIDFromSz(hex, &cb, &decoded) == S_OK && cb == 5);
    CHECK(memcmp(decoded, unaligned_eid + 1, 5) == 0);
    CHECK(g_free(decoded) == 0 && g_free(hex) == 0);
    CHECK(pEIDFromSz("ABC", &cb, &decoded) == (HRESULT)MAPI_E_INVALID_ENTRYID);
    CHECK(pEIDFromSz("GG", &cb, &decoded) == (HRESULT)MAPI_E_INVALID_ENTRYID);

    // 2. HrComposeMsgID / HrDecomposeMsgID / HrDecomposeEID
    LPSTR msgid = NULL;
    CHECK(pCompMsg(NULL, 0, NULL, 5, unaligned_eid + 1, &msgid) == S_OK && strcmp(msgid, "012345FEDC") == 0);
    ULONG scb = 77, mcb = 0;
    BYTE *seid = (BYTE *)1, *meid = NULL;
    CHECK(pDecompMsg(NULL, msgid, &scb, &seid, &mcb, &meid) == S_OK);
    CHECK(scb == 0 && seid == NULL && mcb == 5 && memcmp(meid, unaligned_eid + 1, 5) == 0);
    CHECK(g_free(meid) == 0 && g_free(msgid) == 0);

    scb = 55; seid = (BYTE *)1; mcb = 0; meid = NULL;
    CHECK(pDecompEID(NULL, 5, unaligned_eid + 1, &scb, &seid, &mcb, &meid) == S_OK);
    CHECK(scb == 0 && seid == NULL && mcb == 5 && memcmp(meid, unaligned_eid + 1, 5) == 0);
    CHECK(g_free(meid) == 0);

    // 3. BuildDisplayTable
    struct { DTBLLABEL hdr; char text[8]; } lbl = { { sizeof(DTBLLABEL), 0 }, "Header" };
    BYTE notif[4] = { 1, 2, 3, 4 };
    DTCTL ctl;
    memset(&ctl, 0, sizeof(ctl));
    ctl.ulCtlType = DTCT_LABEL;
    ctl.ulCtlFlags = DT_REQUIRED;
    ctl.lpbNotif = notif;
    ctl.cbNotif = sizeof(notif);
    ctl.ctl.lpv = &lbl;
    DTPAGE page;
    memset(&page, 0, sizeof(page));
    page.cctl = 1;
    page.lpctl = &ctl;
    LPVOID tbl = NULL, tdata = NULL;
    CHECK(pBuildDT((LPVOID)g_alloc, (LPVOID)g_more, (LPVOID)g_free, NULL, NULL, 1, &page, 0, &tbl, &tdata) == S_OK);
    CHECK(tbl && tdata);
    LPSRowSet rows = NULL;
    CHECK(pQueryAll(tbl, NULL, NULL, NULL, 0, &rows) == S_OK && rows && rows->cRows == 1);
    pFreeProws(rows);
    ((IUnknown *)tbl)->lpVtbl->Release((IUnknown *)tbl);
    ((IUnknown *)tdata)->lpVtbl->Release((IUnknown *)tdata);

    // 4. HrValidateIPMSubtree on guest COM IMsgStore
    init_mock_vtbls();
    MockStore *store = (MockStore *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(MockStore));
    CHECK(store != NULL);
    store->vtbl = g_store_vtbl;
    store->refs = 1;
    ULONG pcount = 0;
    LPSPropValue props = NULL;
    CHECK(pValIPM(NULL, 0, NULL, NULL, NULL) == E_INVALIDARG);
    CHECK(pValIPM(store, MAPI_FORCE_CREATE | MAPI_FULL_IPM_TREE, &pcount, &props, NULL) == S_OK);
    CHECK(pcount == 8 && props != NULL && store->set_calls == 1);
    ULONG want_mask = FOLDER_IPM_SUBTREE_VALID | FOLDER_FINDER_VALID | FOLDER_VIEWS_VALID |
                      FOLDER_COMMON_VIEWS_VALID | FOLDER_IPM_WASTEBASKET_VALID |
                      FOLDER_IPM_OUTBOX_VALID | FOLDER_IPM_SENTMAIL_VALID;
    CHECK(store->valid_mask == want_mask);
    CHECK(g_free(props) == 0);
    mock_release(store);

    puts("PASS mail");
    return 0;
}
