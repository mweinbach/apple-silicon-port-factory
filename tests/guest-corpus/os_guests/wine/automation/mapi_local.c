// No MAPI logon or mail transport. All data and the advise sink are local.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mapiutil.h>
#include <mapival.h>
#include <stddef.h>
#define SIZE(T, N) _Static_assert(sizeof(T) == (N), #T)
#define OFF(T, F, N) _Static_assert(offsetof(T, F) == (N), #T "." #F)
SIZE(MAPINAMEID, 24);
OFF(MAPINAMEID, Kind, 16);
SIZE(SRestriction, 32);
OFF(SRestriction, res, 8);
OFF(SRestriction, res.resComment.lpRes, 16);
OFF(SRestriction, res.resComment.lpProp, 24);
SIZE(SSortOrder, 8);
OFF(SSortOrderSet, aSort, 12);
SIZE(SPropValue, 24);
OFF(SPropValue, Value, 8);
SIZE(NOTIFICATION, 88);
OFF(NOTIFICATION, info, 8);
OFF(NOTIFICATION, info.err.lpMAPIError, 32);
OFF(NOTIFICATION, info.newmail.lpszMessageClass, 48);
OFF(NOTIFICATION, info.obj.cbParentID, 28);
OFF(NOTIFICATION, info.obj.lpParentID, 32);
OFF(NOTIFICATION, info.obj.cbOldID, 40);
OFF(NOTIFICATION, info.obj.lpOldID, 48);
OFF(NOTIFICATION, info.obj.cbOldParentID, 56);
OFF(NOTIFICATION, info.obj.lpOldParentID, 64);
OFF(NOTIFICATION, info.obj.lpPropTagArray, 72);
OFF(NOTIFICATION, info.tab.propIndex, 16);
OFF(NOTIFICATION, info.tab.propPrior, 40);
OFF(NOTIFICATION, info.tab.row.cValues, 68);
OFF(NOTIFICATION, info.tab.row.lpProps, 72);
OFF(NOTIFICATION, info.ext.pbEventParameters, 16);
OFF(NOTIFICATION, info.statobj.lpPropVals, 32);
SIZE(MAPIERROR, 32);
OFF(MAPIERROR, lpszError, 8);
OFF(MAPIERROR, lpszComponent, 16);
OFF(NOTIFICATION, info.newmail.ulFlags, 40);
OFF(NOTIFICATION, info.err.ulFlags, 28);
OFF(NOTIFICATION, info.tab.ulPad, 80);
OFF(NOTIFICATION, info.ext.cb, 12);
OFF(NOTIFICATION, info.statobj.cValues, 24);
OFF(NOTIFICATION, info.statobj.lpEntryID, 16);
_Static_assert(BMR_EQZ == 0 && BMR_NEZ == 1, "bitmask ops");

#define ENTRY(f, name, ordinal)                              \
    __typeof__(&f) p##f = (void *)GetProcAddress(dll, name); \
    CHECK(p##f && (uintptr_t)p##f == (uintptr_t)GetProcAddress(dll, MAKEINTRESOURCEA(ordinal)))

struct receiver {
    ULONG count;
    LPNOTIFICATION items;
};
static LONG WINAPI notify(LPVOID ctx, ULONG n, LPNOTIFICATION items) {
    struct receiver *r = ctx;
    r->count = n;
    r->items = items;
    return -37;
}

static int advise(HMODULE dll) {
    ENTRY(HrAllocAdviseSink, "HrAllocAdviseSink@12", 36);
    struct receiver r = {0};
    IMAPIAdviseSink *sink = NULL;
    CHECK(pHrAllocAdviseSink(NULL, &r, &sink) == E_INVALIDARG && !sink);
    CHECK(pHrAllocAdviseSink(notify, &r, &sink) == S_OK && sink);
    const IID iid = {0x20302, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    IMAPIAdviseSink *other = NULL;
    CHECK(sink->lpVtbl->QueryInterface(sink, &iid, (void **)&other) == S_OK && sink == other);
    CHECK(other->lpVtbl->Release(other) == 1);
    NOTIFICATION items[2] = {0};
    CHECK(sink->lpVtbl->OnNotify(sink, 2, items) == (ULONG)-37);
    CHECK(r.count == 2 && r.items == items);
    CHECK(sink->lpVtbl->Release(sink) == 0);
    return 0;
}

static int validation(HMODULE dll) {
    ENTRY(FBadRglpNameID, "FBadRglpNameID@8", 178);
    ENTRY(FBadSortOrderSet, "FBadSortOrderSet@4", 189);
    ENTRY(FBadRestriction, "FBadRestriction@4", 191);
    GUID guid = {0};
    MAPINAMEID id = {0};
    id.lpguid = &guid;
    id.ulKind = MNID_STRING;
    id.Kind.lpwstrName = L"sample";
    LPMAPINAMEID ids[] = {&id};
    CHECK(!pFBadRglpNameID(ids, 1));
    id.Kind.lpwstrName = NULL;
    CHECK(pFBadRglpNameID(ids, 1));
    id.ulKind = MNID_ID;
    id.Kind.lID = 123;
    CHECK(!pFBadRglpNameID(ids, 1));
    SSortOrderSet sort = {0};
    sort.cSorts = 1;
    sort.aSort[0].ulPropTag = PROP_TAG(PT_UNICODE, 0x3001);
    sort.aSort[0].ulOrder = TABLE_SORT_ASCEND;
    CHECK(!pFBadSortOrderSet(&sort));
    sort.cCategories = 2;
    CHECK(pFBadSortOrderSet(&sort));
    sort.cCategories = 1;
    sort.aSort[0].ulOrder = 77;
    CHECK(pFBadSortOrderSet(&sort));
    SRestriction filter = {0}, children[2] = {0};
    SPropValue prop = {0};
    prop.ulPropTag = PROP_TAG(PT_LONG, 0x3002);
    prop.Value.l = 1234;
    filter.rt = RES_AND;
    filter.res.resAnd.cRes = 2;
    filter.res.resAnd.lpRes = children;
    children[0].rt = RES_PROPERTY;
    children[0].res.resProperty.relop = RELOP_EQ;
    children[0].res.resProperty.ulPropTag = prop.ulPropTag;
    children[0].res.resProperty.lpProp = &prop;
    children[1].rt = RES_NOT;
    children[1].res.resNot.lpRes = children;
    CHECK(!pFBadRestriction(&filter));
    children[1].res.resNot.lpRes = &filter;
    CHECK(pFBadRestriction(&filter));
    children[1].res.resNot.lpRes = children;
    children[0].res.resProperty.lpProp = NULL;
    CHECK(pFBadRestriction(&filter));
    return 0;
}

static int notifications(HMODULE dll) {
    ENTRY(ScCountNotifications, "ScCountNotifications@12", 164);
    ENTRY(ScCopyNotifications, "ScCopyNotifications@16", 165);
    ENTRY(ScRelocNotifications, "ScRelocNotifications@20", 166);
    BYTE id[] = {1, 2, 3}, params[] = {0, 1};
    WCHAR category[] = L"local";
    NOTIFICATION records[3] = {0};
    records[0].ulEventType = fnevNewMail;
    records[0].info.newmail.cbEntryID = sizeof(id);
    records[0].info.newmail.lpEntryID = (LPENTRYID)id;
    records[0].info.newmail.ulFlags = MAPI_UNICODE;
    records[0].info.newmail.lpszMessageClass = (void *)category;
    records[1].ulEventType = fnevExtended;
    records[1].info.ext.cb = sizeof(params);
    records[1].info.ext.pbEventParameters = params;
    SPropValue prop = {0};
    prop.ulPropTag = PROP_TAG(PT_MV_STRING8, 0x3003);
    LPSTR names[] = {"ab", "xyz"};
    prop.Value.MVszA.cValues = 2;
    prop.Value.MVszA.lppszA = names;
    records[2].ulEventType = fnevStatusObjectModified;
    records[2].info.statobj.cValues = 1;
    records[2].info.statobj.lpPropVals = &prop;
    size_t expected =
        sizeof(records) + sizeof(id) + sizeof(params) + sizeof(category) + sizeof(prop) + sizeof(names) + 7;
    ULONG bytes = 0;
    CHECK(pScCountNotifications(3, records, &bytes) == S_OK && bytes == expected);
    BYTE old[512], moved[512];
    memset(old, 0x5a, sizeof(old));
    CHECK(pScCopyNotifications(3, records, old + 1, NULL) == S_OK);
    CHECK(old[1] == 0x5a && old[expected] == 0x5a);
    CHECK(pScCopyNotifications(3, records, old + 1, &bytes) == S_OK && bytes == expected);
    CHECK(old[0] == 0x5a && old[expected + 1] == 0x5a);
    memcpy(moved + 3, old + 1, expected);
    memset(old, 0xdd, sizeof(old));
    LPNOTIFICATION copy = (void *)(moved + 3);
    CHECK(pScRelocNotifications(3, copy, old + 1, moved + 3, &bytes) == S_OK && bytes == expected);
    NOTIFICATION actual[3];
    memcpy(actual, copy, sizeof(actual));
    CHECK(!memcmp(actual[0].info.newmail.lpEntryID, id, sizeof(id)));
    CHECK(!memcmp(actual[0].info.newmail.lpszMessageClass, category, sizeof(category)));
    CHECK(!memcmp(actual[1].info.ext.pbEventParameters, params, sizeof(params)));
    SPropValue recovered;
    memcpy(&recovered, actual[2].info.statobj.lpPropVals, sizeof(prop));
    CHECK(recovered.Value.MVszA.cValues == 2);
    LPSTR strings[2];
    memcpy(strings, recovered.Value.MVszA.lppszA, sizeof(strings));
    CHECK(!strcmp(strings[0], "ab") && !strcmp(strings[1], "xyz"));
    records[1].info.ext.pbEventParameters = NULL;
    bytes = 12345;
    CHECK(pScCopyNotifications(3, records, old + 1, &bytes) == E_INVALIDARG && bytes == 12345);
    CHECK(old[1] == 0xdd && old[expected] == 0xdd);
    CHECK(pScCountNotifications(-1, records, &bytes) == E_INVALIDARG);
    return 0;
}

OFF(IMAPITableVtbl, SetColumns, 56);
OFF(IMAPITableVtbl, QueryColumns, 64);
static LPALLOCATEBUFFER alloc_buffer;
static LPFREEBUFFER free_buffer;
static ULONG frees, sets, result[7];
static HRESULT WINAPI get_columns(IMAPITable *table, ULONG flags, LPSPropTagArray *out) {
    ULONG old[] = {3, 0x3001001f, 0x30020003, 0x30030040};
    if (!table || flags || !out)
        return E_INVALIDARG;
    HRESULT hr = alloc_buffer(sizeof(old), (void **)out);
    if (SUCCEEDED(hr))
        memcpy(*out, old, sizeof(old));
    return hr;
}
static HRESULT WINAPI set_columns(IMAPITable *table, LPSPropTagArray columns, ULONG flags) {
    if (!table || flags || !columns || columns->cValues >= 7)
        return E_INVALIDARG;
    ++sets;
    memcpy(result, columns, CbSPropTagArray(columns));
    return S_OK;
}
static ULONG WINAPI release_buffer(void *block) {
    ++frees;
    return free_buffer(block);
}
static void convert(LPSPropTagArray tags) {
    if (tags && tags->cValues == 3 && tags->aulPropTag[0] == 0x3001001f)
        tags->aulPropTag[0] = 0x3001001e;
}
static void overflow(LPSPropTagArray tags) {
    ++tags->cValues;
}
static int columns(HMODULE dll) {
    ENTRY(HrAddColumns, "HrAddColumns@16", 81);
    ENTRY(HrAddColumnsEx, "HrAddColumnsEx@20", 82);
    alloc_buffer = (void *)GetProcAddress(dll, "MAPIAllocateBuffer@8");
    free_buffer = (void *)GetProcAddress(dll, "MAPIFreeBuffer@4");
    CHECK(alloc_buffer && free_buffer);
    IMAPITableVtbl methods = {0};
    methods.SetColumns = set_columns;
    methods.QueryColumns = get_columns;
    IMAPITable table = {&methods};
    ULONG tags[] = {3, 0x30020003, 0x3001001e, 0x30040102};
    ULONG plain[] = {5, 0x30020003, 0x3001001e, 0x30040102, 0x3001001f, 0x30030040};
    ULONG converted[] = {4, 0x30020003, 0x3001001e, 0x30040102, 0x30030040};
    sets = frees = 0;
    CHECK(pHrAddColumns(&table, (void *)tags, alloc_buffer, free_buffer) == S_OK);
    CHECK(sets == 1 && !memcmp(result, plain, sizeof(plain)));
    CHECK(pHrAddColumnsEx(&table, (void *)tags, alloc_buffer, release_buffer, convert) == S_OK);
    CHECK(sets == 2 && frees == 2 && !memcmp(result, converted, sizeof(converted)));
    CHECK(pHrAddColumnsEx(&table, (void *)tags, alloc_buffer, release_buffer, overflow) == E_INVALIDARG);
    CHECK(sets == 2 && frees == 3);
    return 0;
}

static int conversation(HMODULE dll) {
    ENTRY(ScCreateConversationIndex, "ScCreateConversationIndex@16", 244);
    LPFREEBUFFER release = (void *)GetProcAddress(dll, "MAPIFreeBuffer@4");
    CHECK(release);
    ULONG bytes = 0;
    BYTE *root = NULL, *other = NULL, *child = NULL, *next = NULL;
    FILETIME before, after;
    GetSystemTimeAsFileTime(&before);
    CHECK(pScCreateConversationIndex(0, NULL, &bytes, &root) == S_OK && root && bytes == 22);
    GetSystemTimeAsFileTime(&after);
    uint64_t ts = 0, lo = 0, hi = 0;
    memcpy(&lo, &before, 8);
    memcpy(&hi, &after, 8);
    for (unsigned i = 1; i <= 5; ++i)
        ts = (ts << 8) | root[i];
    CHECK(ts >= ((lo >> 16) & 0xffffffffffu) && ts <= ((hi >> 16) & 0xffffffffffu));
    CHECK(root[0] == 1 && (root[12] & 0xf0) == 0x40 && (root[14] & 0xc0) == 0x80);
    CHECK(pScCreateConversationIndex(0, NULL, &bytes, &other) == S_OK && bytes == 22 && other);
    CHECK(memcmp(root + 6, other + 6, 16) != 0 && release(other) == 0);
    CHECK(pScCreateConversationIndex(22, root, &bytes, &child) == S_OK && child && bytes == 27);
    CHECK(!memcmp(child, root, 22) && release(root) == 0);
    CHECK(pScCreateConversationIndex(27, child, &bytes, &next) == S_OK && next && bytes == 32);
    CHECK(!memcmp(next, child, 27) && release(child) == 0);
    BYTE *check = next;
    CHECK(pScCreateConversationIndex(23, next, &bytes, &check) == E_INVALIDARG && check == next &&
          bytes == 32);
    CHECK(pScCreateConversationIndex(22, NULL, &bytes, &check) == E_INVALIDARG && check == next &&
          bytes == 32);
    CHECK(release(next) == 0);
    return 0;
}

int main(void) {
    const WCHAR *names[] = {L"mapi32.dll", L"mapistub.dll"};
    for (unsigned i = 0; i < 2; i++) {
        HMODULE dll = LoadLibraryW(names[i]);
        CHECK(dll);
        CHECK(advise(dll) == 0);
        CHECK(validation(dll) == 0);
        CHECK(notifications(dll) == 0);
        CHECK(columns(dll) == 0);
        CHECK(conversation(dll) == 0);
        CHECK(FreeLibrary(dll));
    }
    puts("PASS mapi_local");
    return 0;
}
