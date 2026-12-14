// Dynamic Win64 guest test for guest-local MAPI parameter validators
// (__ValidateParameters@8, __CPPValidateParameters@8, HrValidateParameters@8)
// both mapi32.dll and mapistub.dll by name and ordinal.
// Strictly guest-local; no external mail servers, network, or host paths.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <mapiutil.h>
#include <mapival.h>
#include <mapitags.h>

_Static_assert(IUnknown_QueryInterface == 0, "METHODS::IUnknown_QueryInterface");
_Static_assert(IUnknown_AddRef == 1, "METHODS::IUnknown_AddRef");
_Static_assert(IMAPIProp_GetProps == 5, "METHODS::IMAPIProp_GetProps");
_Static_assert(IMAPIProp_SetProps == 8, "METHODS::IMAPIProp_SetProps");
_Static_assert(IMAPIProp_CopyTo == 10, "METHODS::IMAPIProp_CopyTo");
_Static_assert(IMAPIProp_GetNamesFromIDs == 12, "METHODS::IMAPIProp_GetNamesFromIDs");
_Static_assert(IMAPIProp_GetIDsFromNames == 13, "METHODS::IMAPIProp_GetIDsFromNames");
_Static_assert(IMAPITable_Advise == 15, "METHODS::IMAPITable_Advise");
_Static_assert(IMAPITable_SetColumns == 18, "METHODS::IMAPITable_SetColumns");
_Static_assert(IMAPITable_SeekRowApprox == 22, "METHODS::IMAPITable_SeekRowApprox");
_Static_assert(IMAPITable_FindRow == 24, "METHODS::IMAPITable_FindRow");
_Static_assert(IMAPITable_Restrict == 25, "METHODS::IMAPITable_Restrict");
_Static_assert(IMAPITable_SortTable == 28, "METHODS::IMAPITable_SortTable");
_Static_assert(IMAPIContainer_OpenEntry == 39, "METHODS::IMAPIContainer_OpenEntry");
_Static_assert(IABContainer_DeleteEntries == 44, "METHODS::IABContainer_DeleteEntries");
_Static_assert(IMAPIFolder_CreateFolder == 53, "METHODS::IMAPIFolder_CreateFolder");
_Static_assert(IMessage_ModifyRecipients == 79, "METHODS::IMessage_ModifyRecipients");
_Static_assert(IStream_Read == 126, "METHODS::IStream_Read");
_Static_assert(IStream_Seek == 128, "METHODS::IStream_Seek");
_Static_assert(IStream_CopyTo == 130, "METHODS::IStream_CopyTo");
_Static_assert(IStream_Revert == 132, "METHODS::IStream_Revert");
_Static_assert(IStream_Stat == 135, "METHODS::IStream_Stat");
_Static_assert(IMAPIAdviseSink_OnNotify == 137, "METHODS::IMAPIAdviseSink_OnNotify");

_Static_assert(sizeof(SPropValue) == 24, "SPropValue Win64 size");
_Static_assert(sizeof(SBinary) == 16, "SBinary Win64 size");
_Static_assert(sizeof(SRow) == 16, "SRow Win64 size");
_Static_assert(sizeof(NOTIFICATION) == 88, "NOTIFICATION Win64 size");
_Static_assert(sizeof(STATSTG) == 80, "STATSTG Win64 size");

typedef HRESULT (WINAPI *validate_params_fn)(ULONG eMethod, LPVOID ppArgs);
typedef HRESULT (WINAPI *hr_validate_params_fn)(ULONG eMethod, LPVOID *ppFirstArg);
typedef LPMALLOC (WINAPI *get_default_malloc_fn)(void);
typedef HRESULT (WINAPI *alloc_advise_fn)(LPNOTIFCALLBACK, LPVOID, LPMAPIADVISESINK *);

static const GUID MY_IID_IUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };

static HRESULT WINAPI guest_qi(IUnknown *self, REFIID riid, void **ppv) {
    (void)riid;
    if (!ppv) return E_POINTER;
    *ppv = self;
    return S_OK;
}

static ULONG WINAPI guest_addref(IUnknown *self) {
    (void)self;
    return 1;
}

static ULONG WINAPI guest_release(IUnknown *self) {
    (void)self;
    return 1;
}

static LONG WINAPI guest_notify_cb(LPVOID ctx, ULONG count, LPNOTIFICATION notifs) {
    (void)ctx; (void)count; (void)notifs;
    return 0;
}

static IUnknownVtbl g_guest_vtbl = {
    guest_qi,
    guest_addref,
    guest_release,
};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mapi = LoadLibraryA("mapi32.dll");
    HMODULE stub = LoadLibraryA("mapistub.dll");
    CHECK(mapi != NULL && stub != NULL);
    CHECK(is_port_builtin(mapi) && is_port_builtin(stub));

    struct { WORD ord; const char *name; } slots[] = {
        { 187, "__ValidateParameters@8" },
        { 188, "__CPPValidateParameters@8" },
        { 241, "HrValidateParameters@8" },
    };
    for (size_t i = 0; i < sizeof(slots) / sizeof(slots[0]); i++) {
        void *m_name = (void *)GetProcAddress(mapi, slots[i].name);
        void *m_ord  = (void *)GetProcAddress(mapi, MAKEINTRESOURCEA(slots[i].ord));
        void *s_name = (void *)GetProcAddress(stub, slots[i].name);
        void *s_ord  = (void *)GetProcAddress(stub, MAKEINTRESOURCEA(slots[i].ord));
        CHECK(m_name && m_name == m_ord && s_name && s_name == s_ord);
    }

    validate_params_fn pVal =
        (validate_params_fn)(void *)GetProcAddress(mapi, "__ValidateParameters@8");
    validate_params_fn pCppVal =
        (validate_params_fn)(void *)GetProcAddress(stub, "__CPPValidateParameters@8");
    hr_validate_params_fn pHrVal =
        (hr_validate_params_fn)(void *)GetProcAddress(mapi, "HrValidateParameters@8");
    get_default_malloc_fn pDefMalloc =
        (get_default_malloc_fn)(void *)GetProcAddress(mapi, "MAPIGetDefaultMalloc@0");
    alloc_advise_fn pAllocAdvise =
        (alloc_advise_fn)(void *)GetProcAddress(mapi, "HrAllocAdviseSink@12");
    CHECK(pVal && pCppVal && pHrVal && pDefMalloc && pAllocAdvise);

    // 2. Method range, 0-arg methods, guest/builtin COM objects, and unaligned
    //    argument buffers.
    // -----------------------------------------------------------------------
    CHECK(pHrVal(138, NULL) == (HRESULT)MAPI_E_INVALID_PARAMETER);
    CHECK(pCppVal(0xFFFF, NULL) == (HRESULT)MAPI_E_INVALID_PARAMETER);
    CHECK(pVal(IUnknown_AddRef, NULL) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    CHECK(pHrVal(IUnknown_AddRef, NULL) == S_OK);
    CHECK(pCppVal(IStream_Revert, NULL) == S_OK);

    // Guest COM object with valid guest PE code pointer vs non-executable stack data.
    IUnknown guest_obj = { &g_guest_vtbl };
    BYTE stack_bytes[16];
    memset(stack_bytes, 0x90, sizeof(stack_bytes));
    void *bad_vtbl[3] = { stack_bytes, stack_bytes, stack_bytes };
    void *bad_obj = bad_vtbl;

    void *bad_frame[1] = { &bad_obj };
    CHECK(pVal(IUnknown_AddRef, bad_frame) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    // Unaligned Win64 argument frame for __ValidateParameters(IUnknown_QueryInterface).
    void *out_iface = NULL;
    BYTE unaligned_qi[3 * sizeof(void *) + 4];
    memset(unaligned_qi, 0xCC, sizeof(unaligned_qi));
    uintptr_t qi_slots[3] = {
        (uintptr_t)&guest_obj,
        (uintptr_t)&MY_IID_IUnknown,
        (uintptr_t)&out_iface,
    };
    memcpy(unaligned_qi + 1, qi_slots, sizeof(qi_slots));
    CHECK(pVal(IUnknown_QueryInterface, unaligned_qi + 1) == S_OK);

    // Builtin COM object from MAPIGetDefaultMalloc also passes FBadUnknown.
    LPMALLOC def_malloc = pDefMalloc();
    CHECK(def_malloc != NULL);
    qi_slots[0] = (uintptr_t)def_malloc;
    memcpy(unaligned_qi + 1, qi_slots, sizeof(qi_slots));
    CHECK(pVal(IUnknown_QueryInterface, unaligned_qi + 1) == S_OK);

    // PAGE_NOACCESS output pointer rejected without faulting.
    void *noaccess = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    CHECK(noaccess != NULL);
    qi_slots[2] = (uintptr_t)noaccess;
    memcpy(unaligned_qi + 1, qi_slots, sizeof(qi_slots));
    CHECK(pVal(IUnknown_QueryInterface, unaligned_qi + 1) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    // -----------------------------------------------------------------------
    // 3. IMAPIProp methods: GetProps, SetProps, GetNamesFromIDs, GetIDsFromNames,
    //    CopyTo.
    // -----------------------------------------------------------------------
    struct { ULONG cValues; ULONG aulPropTag[2]; } pta = {
        2, { PR_SUBJECT_A, PR_MESSAGE_FLAGS }
    };
    ULONG c_out = 0;
    LPSPropValue props_out = NULL;
    LPVOID gp_args[4] = { &pta, NULL, &c_out, &props_out };
    CHECK(pHrVal(IMAPIProp_GetProps, gp_args) == S_OK);
    gp_args[0] = NULL; // NULL tag array allowed
    CHECK(pCppVal(IMAPIProp_GetProps, gp_args) == S_OK);
    gp_args[2] = noaccess;
    CHECK(pHrVal(IMAPIProp_GetProps, gp_args) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    char subj[] = "Hello Mail54";
    LONG mv_vals[2] = { 7, 11 };
    SPropValue sp_vals[2];
    memset(sp_vals, 0, sizeof(sp_vals));
    sp_vals[0].ulPropTag = PR_SUBJECT_A;
    sp_vals[0].Value.lpszA = subj;
    sp_vals[1].ulPropTag = PROP_TAG(PT_MV_LONG, 0x3001);
    sp_vals[1].Value.MVl.cValues = 2;
    sp_vals[1].Value.MVl.lpl = mv_vals;
    LPVOID sp_args[3] = { (LPVOID)(uintptr_t)2, sp_vals, NULL };
    CHECK(pHrVal(IMAPIProp_SetProps, sp_args) == S_OK);
    sp_vals[0].Value.lpszA = NULL;
    CHECK(pHrVal(IMAPIProp_SetProps, sp_args) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    LPSPropTagArray pta_ptr = (LPSPropTagArray)&pta;
    LPMAPINAMEID *names_out = NULL;
    LPVOID gn_args[5] = { &pta_ptr, (LPVOID)&MY_IID_IUnknown, NULL, &c_out, &names_out };
    CHECK(pHrVal(IMAPIProp_GetNamesFromIDs, gn_args) == S_OK);

    GUID prop_guid = MY_IID_IUnknown;
    MAPINAMEID nid;
    memset(&nid, 0, sizeof(nid));
    nid.lpguid = &prop_guid;
    nid.ulKind = MNID_ID;
    nid.Kind.lID = 0x8010;
    LPMAPINAMEID nid_arr[1] = { &nid };
    LPSPropTagArray tags_out = NULL;
    LPVOID gi_args[4] = { (LPVOID)(uintptr_t)1, nid_arr, NULL, &tags_out };
    CHECK(pHrVal(IMAPIProp_GetIDsFromNames, gi_args) == S_OK);

    LPVOID ct_args[9] = {
        NULL, NULL, &pta, NULL, &guest_obj, NULL, &guest_obj, NULL, NULL
    };
    CHECK(pHrVal(IMAPIProp_CopyTo, ct_args) == S_OK);
    ct_args[4] = &bad_obj; // invalid COM lpProgress
    CHECK(pHrVal(IMAPIProp_CopyTo, ct_args) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    // -----------------------------------------------------------------------
    // 4. IMAPITable methods: Advise (validated sink), SetColumns, SeekRowApprox,
    //    Restrict vs FindRow, SortTable.
    // -----------------------------------------------------------------------
    LPMAPIADVISESINK sink = NULL;
    CHECK(pAllocAdvise(guest_notify_cb, NULL, &sink) == S_OK && sink != NULL);
    ULONG conn = 0;
    LPVOID adv_args[3] = { (LPVOID)(uintptr_t)1, sink, &conn };
    CHECK(pHrVal(IMAPITable_Advise, adv_args) == S_OK);
    adv_args[1] = &bad_obj;
    CHECK(pHrVal(IMAPITable_Advise, adv_args) == (HRESULT)MAPI_E_INVALID_PARAMETER);
    sink->lpVtbl->Release(sink);

    struct { ULONG cValues; ULONG aulPropTag[1]; } bad_cols = {
        1, { PROP_TAG(PT_ERROR, 0x0037) }
    };
    LPVOID col_ok[2] = { &pta, NULL };
    LPVOID col_bad[2] = { &bad_cols, NULL };
    CHECK(pHrVal(IMAPITable_SetColumns, col_ok) == S_OK);
    CHECK(pHrVal(IMAPITable_SetColumns, col_bad) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    LPVOID sra_ok[2] = { (LPVOID)(uintptr_t)1, (LPVOID)(uintptr_t)2 };
    LPVOID sra_bad[2] = { (LPVOID)(uintptr_t)1, NULL };
    CHECK(pHrVal(IMAPITable_SeekRowApprox, sra_ok) == S_OK);
    CHECK(pHrVal(IMAPITable_SeekRowApprox, sra_bad) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    LPVOID res_null[3] = { NULL, NULL, NULL };
    CHECK(pHrVal(IMAPITable_Restrict, res_null) == S_OK);
    CHECK(pHrVal(IMAPITable_FindRow, res_null) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    SRestriction exist_res;
    memset(&exist_res, 0, sizeof(exist_res));
    exist_res.rt = RES_EXIST;
    exist_res.res.resExist.ulPropTag = PR_SUBJECT_A;
    LPVOID find_ok[3] = { &exist_res, NULL, NULL };
    CHECK(pHrVal(IMAPITable_FindRow, find_ok) == S_OK);

    SizedSSortOrderSet(1, sort_ok) = { 1, 0, 0, { { PR_SUBJECT_A, TABLE_SORT_ASCEND } } };
    LPVOID sort_args[2] = { &sort_ok, NULL };
    CHECK(pHrVal(IMAPITable_SortTable, sort_args) == S_OK);
    sort_ok.cCategories = 2; // invalid: cCategories > cSorts
    CHECK(pHrVal(IMAPITable_SortTable, sort_args) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    // -----------------------------------------------------------------------
    // 5. Container / Folder / Message / IStream / IMAPIAdviseSink.
    // -----------------------------------------------------------------------
    BYTE eid_bytes[4] = { 0x10, 0x20, 0x30, 0x40 };
    ULONG obj_type = 0;
    LPUNKNOWN opened = NULL;
    LPVOID oe_args[6] = { (LPVOID)(uintptr_t)4, eid_bytes, NULL, NULL, &obj_type, &opened };
    CHECK(pHrVal(IMAPIContainer_OpenEntry, oe_args) == S_OK);
    oe_args[1] = NULL;
    CHECK(pHrVal(IMAPIContainer_OpenEntry, oe_args) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    SBinary el_item = { 4, eid_bytes };
    ENTRYLIST el = { 1, &el_item };
    LPVOID de_args[2] = { &el, NULL };
    CHECK(pHrVal(IABContainer_DeleteEntries, de_args) == S_OK);
    el_item.lpb = NULL;
    CHECK(pHrVal(IABContainer_DeleteEntries, de_args) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    LPMAPIFOLDER folder_out = NULL;
    WCHAR wide_folder[] = L"Drafts";
    LPVOID cf_args[6] = {
        (LPVOID)(uintptr_t)FOLDER_GENERIC,
        wide_folder,
        NULL,
        NULL,
        (LPVOID)(uintptr_t)MAPI_UNICODE,
        &folder_out,
    };
    CHECK(pHrVal(IMAPIFolder_CreateFolder, cf_args) == S_OK);
    cf_args[1] = NULL;
    CHECK(pHrVal(IMAPIFolder_CreateFolder, cf_args) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    SPropValue recip_prop;
    memset(&recip_prop, 0, sizeof(recip_prop));
    recip_prop.ulPropTag = PR_RECIPIENT_TYPE;
    recip_prop.Value.ul = MAPI_TO;
    ADRLIST adr;
    memset(&adr, 0, sizeof(adr));
    adr.cEntries = 1;
    adr.aEntries[0].cValues = 1;
    adr.aEntries[0].rgPropVals = &recip_prop;
    LPVOID mr_args[2] = { NULL, &adr };
    CHECK(pHrVal(IMessage_ModifyRecipients, mr_args) == S_OK);

    BYTE io_buf[32];
    ULONG cb_read = 0;
    ULARGE_INTEGER new_pos;
    STATSTG st;
    LPVOID sr_args[3] = { io_buf, (LPVOID)(uintptr_t)sizeof(io_buf), &cb_read };
    CHECK(pHrVal(IStream_Read, sr_args) == S_OK);
    LPVOID seek_args[3] = { NULL, (LPVOID)(uintptr_t)STREAM_SEEK_END, &new_pos };
    CHECK(pHrVal(IStream_Seek, seek_args) == S_OK);
    seek_args[1] = (LPVOID)(uintptr_t)3;
    CHECK(pHrVal(IStream_Seek, seek_args) == (HRESULT)MAPI_E_INVALID_PARAMETER);
    LPVOID copy_args[4] = { &guest_obj, (LPVOID)(uintptr_t)16, &new_pos, NULL };
    CHECK(pHrVal(IStream_CopyTo, copy_args) == S_OK);
    LPVOID stat_args[2] = { &st, NULL };
    CHECK(pHrVal(IStream_Stat, stat_args) == S_OK);

    NOTIFICATION notif;
    memset(&notif, 0, sizeof(notif));
    LPVOID on_args[2] = { (LPVOID)(uintptr_t)1, &notif };
    CHECK(pHrVal(IMAPIAdviseSink_OnNotify, on_args) == S_OK);
    on_args[1] = noaccess;
    CHECK(pHrVal(IMAPIAdviseSink_OnNotify, on_args) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    CHECK(VirtualFree(noaccess, 0, MEM_RELEASE));

    puts("PASS zero_mail54");
    return 0;
}
