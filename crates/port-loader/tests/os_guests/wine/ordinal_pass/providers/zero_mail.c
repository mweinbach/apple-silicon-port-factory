// Local Extended MAPI session bridge (ScMAPIXFromSMAPI, ScMAPIXFromCMC) and
// MAPI Form Manager / Local Form Container (MAPIOpenFormMgr,
// MAPIOpenFormMgr@8, MAPIOpenLocalFormContainer) verified through both
// mapi32.dll and mapistub.dll by name, decorated name, and ordinal.
// Strictly guest-local; no external mail servers, network, or host paths.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <mapiutil.h>
#include <mapiform.h>
#include <mapitags.h>
#include <xcmc.h>

_Static_assert(sizeof(SMAPIFormPropEnumVal) == 16, "SMAPIFormPropEnumVal Win64 size");
_Static_assert(sizeof(SMAPIFormProp) == 88, "SMAPIFormProp Win64 size");
_Static_assert(offsetof(SMAPIFormProp, nmid) == 8, "SMAPIFormProp::nmid");
_Static_assert(offsetof(SMAPIFormProp, pszDisplayName) == 32, "SMAPIFormProp::pszDisplayName");
_Static_assert(offsetof(SMAPIFormProp, nSpecialType) == 40, "SMAPIFormProp::nSpecialType");
_Static_assert(offsetof(SMAPIFormProp, u.s1.nmidIdx) == 48, "SMAPIFormProp::nmidIdx");
_Static_assert(offsetof(SMAPIFormProp, u.s1.cfpevAvailable) == 72, "SMAPIFormProp::cfpevAvailable");
_Static_assert(offsetof(SMAPIFormProp, u.s1.pfpevAvailable) == 80, "SMAPIFormProp::pfpevAvailable");
_Static_assert(sizeof(SMAPIVerb) == 32, "SMAPIVerb Win64 size");
_Static_assert(offsetof(SMAPIVerb, szVerbname) == 8, "SMAPIVerb::szVerbname");
_Static_assert(offsetof(SMAPIVerb, fuFlags) == 16, "SMAPIVerb::fuFlags");
_Static_assert(offsetof(SMAPIVerb, ulFlags) == 24, "SMAPIVerb::ulFlags");
_Static_assert(offsetof(SMAPIFormPropArray, aFormProp) == 8, "SMAPIFormPropArray::aFormProp");
_Static_assert(offsetof(SMAPIVerbArray, aMAPIVerb) == 8, "SMAPIVerbArray::aMAPIVerb");
_Static_assert(offsetof(SMessageClassArray, aMessageClass) == 8, "SMessageClassArray::aMessageClass");
_Static_assert(offsetof(SMAPIFormInfoArray, aFormInfo) == 8, "SMAPIFormInfoArray::aFormInfo");

static const GUID MY_IID_IMAPISession =
    { 0x00020300, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID MY_IID_IMAPIProp =
    { 0x00020303, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID MY_IID_IMAPIFormMgr =
    { 0x00020322, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID MY_IID_IMAPIFormInfo =
    { 0x00020324, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID MY_IID_IMAPIFormContainer =
    { 0x0002032E, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID MY_IID_Bogus =
    { 0x11112222, 0x3333, 0x4444, { 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc } };

#define MY_MSGSTATUS_IN_CONFLICT 0x00000800UL

typedef ULONG (WINAPI *mapi_logon_fn)(ULONG_PTR, LPSTR, LPSTR, ULONG, ULONG, ULONG_PTR *);
typedef ULONG (WINAPI *mapi_logoff_fn)(ULONG_PTR, ULONG_PTR, ULONG, ULONG);
typedef CMC_return_code (WINAPI *cmc_logon_fn)(
    CMC_string, CMC_string, CMC_string, CMC_object_identifier,
    CMC_ui_id, CMC_uint16, CMC_flags, CMC_session_id *, CMC_extension *
);
typedef CMC_return_code (WINAPI *cmc_logoff_fn)(
    CMC_session_id, CMC_ui_id, CMC_flags, CMC_extension *
);
typedef SCODE (WINAPI *sc_mapix_smapi_fn)(ULONG_PTR, ULONG, LPCIID, LPMAPISESSION *);
typedef SCODE (WINAPI *sc_mapix_cmc_fn)(CMC_session_id, ULONG, LPCIID, LPMAPISESSION *);
typedef HRESULT (WINAPI *open_form_mgr_fn)(LPMAPISESSION, LPMAPIFORMMGR *);
typedef HRESULT (WINAPI *open_local_fcnt_fn)(LPMAPIFORMCONTAINER *);
typedef ULONG (WINAPI *free_buf_fn)(LPVOID);
typedef HRESULT (WINAPI *query_all_fn)(LPMAPITABLE, LPSPropTagArray, LPSRestriction, LPSSortOrderSet, LONG, LPSRowSet *);
typedef void (WINAPI *free_prows_fn)(LPSRowSet);
typedef HRESULT (WINAPI *get_one_prop_fn)(LPMAPIPROP, ULONG, LPSPropValue *);
typedef HRESULT (WINAPI *set_one_prop_fn)(LPMAPIPROP, LPSPropValue);
typedef HRESULT (WINAPI *alloc_advise_fn)(LPNOTIFCALLBACK, LPVOID, LPMAPIADVISESINK *);

static LONG WINAPI dummy_notif_cb(LPVOID ctx, ULONG c_notif, LPNOTIFICATION notifs) {
    (void)ctx; (void)c_notif; (void)notifs;
    return 0;
}

static int write_text_file(const char *path, const char *text) {
    HANDLE h = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    DWORD len = (DWORD)strlen(text);
    BOOL ok = WriteFile(h, text, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok ? 1 : 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mapi = LoadLibraryA("mapi32.dll");
    HMODULE stub = LoadLibraryA("mapistub.dll");
    CHECK(mapi && stub);

    struct { WORD ord; const char *name; } slots[] = {
        { 29, "MAPIOpenFormMgr" },
        { 30, "MAPIOpenFormMgr@8" },
        { 31, "MAPIOpenLocalFormContainer" },
        { 32, "MAPIOpenLocalFormContainer@4" },
        { 202, "ScMAPIXFromCMC" },
        { 203, "ScMAPIXFromSMAPI" },
    };
    for (size_t i = 0; i < sizeof(slots) / sizeof(slots[0]); i++) {
        void *m_name = (void *)GetProcAddress(mapi, slots[i].name);
        void *m_ord = (void *)GetProcAddress(mapi, MAKEINTRESOURCEA(slots[i].ord));
        void *s_name = (void *)GetProcAddress(stub, slots[i].name);
        void *s_ord = (void *)GetProcAddress(stub, MAKEINTRESOURCEA(slots[i].ord));
        CHECK(m_name && m_name == m_ord && s_name && s_name == s_ord);
    }

    mapi_logon_fn pLogon = (mapi_logon_fn)(void *)GetProcAddress(mapi, "MAPILogon");
    mapi_logoff_fn pLogoff = (mapi_logoff_fn)(void *)GetProcAddress(mapi, "MAPILogoff");
    cmc_logon_fn pCmcLogon = (cmc_logon_fn)(void *)GetProcAddress(mapi, "cmc_logon");
    cmc_logoff_fn pCmcLogoff = (cmc_logoff_fn)(void *)GetProcAddress(mapi, "cmc_logoff");
    sc_mapix_smapi_fn pFromSMAPI = (sc_mapix_smapi_fn)(void *)GetProcAddress(mapi, "ScMAPIXFromSMAPI");
    sc_mapix_cmc_fn pFromCMC = (sc_mapix_cmc_fn)(void *)GetProcAddress(stub, "ScMAPIXFromCMC");
    open_form_mgr_fn pOpenMgr = (open_form_mgr_fn)(void *)GetProcAddress(mapi, "MAPIOpenFormMgr@8");
    open_local_fcnt_fn pOpenLocal = (open_local_fcnt_fn)(void *)GetProcAddress(stub, "MAPIOpenLocalFormContainer@4");
    free_buf_fn pFree = (free_buf_fn)(void *)GetProcAddress(mapi, "MAPIFreeBuffer");
    query_all_fn pQueryAll = (query_all_fn)(void *)GetProcAddress(mapi, "HrQueryAllRows@24");
    free_prows_fn pFreeProws = (free_prows_fn)(void *)GetProcAddress(mapi, "FreeProws@4");
    get_one_prop_fn pGetOne = (get_one_prop_fn)(void *)GetProcAddress(mapi, "HrGetOneProp@12");
    set_one_prop_fn pSetOne = (set_one_prop_fn)(void *)GetProcAddress(mapi, "HrSetOneProp@8");
    alloc_advise_fn pAllocAdvise = (alloc_advise_fn)(void *)GetProcAddress(mapi, "HrAllocAdviseSink@12");
    CHECK(pLogon && pLogoff && pCmcLogon && pCmcLogoff && pFromSMAPI && pFromCMC);
    CHECK(pOpenMgr && pOpenLocal && pFree && pQueryAll && pFreeProws && pGetOne && pSetOne && pAllocAdvise);

    // -----------------------------------------------------------------------
    // 1. ScMAPIXFromSMAPI: negative checks + full IMAPISession lifecycle
    // -----------------------------------------------------------------------
    LPMAPISESSION sess = (LPMAPISESSION)(uintptr_t)0x1;
    CHECK(pFromSMAPI(0, 0, NULL, NULL) == (SCODE)MAPI_E_INVALID_PARAMETER);
    CHECK(pFromSMAPI(0, 0, NULL, &sess) == (SCODE)MAPI_E_INVALID_PARAMETER && sess == NULL);
    CHECK(pFromSMAPI(987654, 0, NULL, &sess) == (SCODE)MAPI_E_LOGON_FAILED && sess == NULL);

    ULONG_PTR lh = 0;
    CHECK(pLogon(0, NULL, NULL, 0, 0, &lh) == 0 && lh != 0);
    CHECK(pFromSMAPI(lh, 1, NULL, &sess) == (SCODE)MAPI_E_UNKNOWN_FLAGS);
    CHECK(pFromSMAPI(lh, 0, &MY_IID_Bogus, &sess) == (SCODE)MAPI_E_INTERFACE_NOT_SUPPORTED);

    // Unaligned output pointer for ScMAPIXFromSMAPI
    BYTE unaligned_out[sizeof(LPMAPISESSION) + 4];
    memset(unaligned_out, 0, sizeof(unaligned_out));
    CHECK(pFromSMAPI(lh, 0, &MY_IID_IMAPISession, (LPMAPISESSION *)(unaligned_out + 1)) == S_OK);
    memcpy(&sess, unaligned_out + 1, sizeof(sess));
    CHECK(sess != NULL);

    // QueryInterface
    void *qi = NULL;
    CHECK(sess->lpVtbl->QueryInterface(sess, &MY_IID_IMAPISession, &qi) == S_OK && qi == sess);
    CHECK(sess->lpVtbl->Release(sess) == 1);
    CHECK(sess->lpVtbl->QueryInterface(sess, &MY_IID_Bogus, &qi) == (HRESULT)MAPI_E_INTERFACE_NOT_SUPPORTED && qi == NULL);

    // GetMsgStoresTable & GetStatusTable
    LPMAPITABLE tbl = NULL;
    LPSRowSet rows = NULL;
    CHECK(sess->lpVtbl->GetMsgStoresTable(sess, 0, &tbl) == S_OK && tbl != NULL);
    CHECK(pQueryAll(tbl, NULL, NULL, NULL, 0, &rows) == S_OK && rows && rows->cRows == 1);
    pFreeProws(rows);
    tbl->lpVtbl->Release(tbl);

    tbl = NULL; rows = NULL;
    CHECK(sess->lpVtbl->GetStatusTable(sess, MAPI_UNICODE, &tbl) == S_OK && tbl != NULL);
    CHECK(pQueryAll(tbl, NULL, NULL, NULL, 0, &rows) == S_OK && rows && rows->cRows == 1);
    pFreeProws(rows);
    tbl->lpVtbl->Release(tbl);

    // CompareEntryIDs (unaligned slices + invalid flag rejection)
    BYTE eid_a[6] = { 0xEE, 1, 2, 3, 4, 0xEE };
    BYTE eid_b[6] = { 0xAA, 1, 2, 3, 4, 0xAA };
    BYTE eid_c[6] = { 0xAA, 1, 2, 3, 9, 0xAA };
    ULONG eq = 99;
    CHECK(sess->lpVtbl->CompareEntryIDs(sess, 4, (LPENTRYID)(eid_a + 1), 4, (LPENTRYID)(eid_b + 1), 0, &eq) == S_OK && eq == TRUE);
    CHECK(sess->lpVtbl->CompareEntryIDs(sess, 4, (LPENTRYID)(eid_a + 1), 4, (LPENTRYID)(eid_c + 1), 0, &eq) == S_OK && eq == FALSE);
    CHECK(sess->lpVtbl->CompareEntryIDs(sess, 4, (LPENTRYID)(eid_a + 1), 4, (LPENTRYID)(eid_b + 1), 1, &eq) == (HRESULT)MAPI_E_UNKNOWN_FLAGS);

    // EnumAdrTypes + QueryIdentity (MAPIAllocateBuffer ownership)
    ULONG n_adr = 0;
    LPSTR *adr_types = NULL;
    CHECK(sess->lpVtbl->EnumAdrTypes(sess, 0, &n_adr, &adr_types) == S_OK && n_adr == 1 && adr_types != NULL);
    CHECK(strcmp(adr_types[0], "SMTP") == 0);
    CHECK(pFree(adr_types) == 0);

    ULONG id_cb = 0;
    LPENTRYID id_eid = NULL;
    CHECK(sess->lpVtbl->QueryIdentity(sess, &id_cb, &id_eid) == S_OK && id_cb == 28 && id_eid != NULL);
    CHECK(pFree(id_eid) == 0);

    // OpenProfileSection persists properties across opens for same MAPIUID
    MAPIUID prof_uid;
    memset(&prof_uid, 0x5A, sizeof(prof_uid));
    LPPROFSECT sect1 = NULL, sect2 = NULL;
    CHECK(sess->lpVtbl->OpenProfileSection(sess, &prof_uid, NULL, 0, &sect1) == S_OK && sect1 != NULL);
    SPropValue pv;
    memset(&pv, 0, sizeof(pv));
    pv.ulPropTag = PROP_TAG(PT_LONG, 0x6601);
    pv.Value.ul = 0xCAFEBABEUL;
    CHECK(pSetOne((LPMAPIPROP)sect1, &pv) == S_OK);
    CHECK(sess->lpVtbl->OpenProfileSection(sess, &prof_uid, NULL, 0, &sect2) == S_OK && sect2 != NULL);
    LPSPropValue got_pv = NULL;
    CHECK(pGetOne((LPMAPIPROP)sect2, pv.ulPropTag, &got_pv) == S_OK && got_pv != NULL);
    CHECK(got_pv->Value.ul == 0xCAFEBABEUL);
    CHECK(pFree(got_pv) == 0);
    sect2->lpVtbl->Release(sect2);
    sect1->lpVtbl->Release(sect1);

    // Advise / Unadvise
    LPMAPIADVISESINK sink = NULL;
    CHECK(pAllocAdvise(dummy_notif_cb, NULL, &sink) == S_OK && sink != NULL);
    ULONG conn = 0;
    CHECK(sess->lpVtbl->Advise(sess, 0, NULL, 0xFF, sink, &conn) == S_OK && conn != 0);
    CHECK(sess->lpVtbl->Unadvise(sess, conn) == S_OK);
    CHECK(sess->lpVtbl->Unadvise(sess, conn) == (HRESULT)MAPI_E_NOT_FOUND);
    sink->lpVtbl->Release(sink);

    // Logoff invalidates subsequent operations cleanly
    CHECK(sess->lpVtbl->Logoff(sess, 0, 0, 0) == S_OK);
    tbl = NULL;
    CHECK(sess->lpVtbl->GetMsgStoresTable(sess, 0, &tbl) == (HRESULT)MAPI_E_INVALID_OBJECT && tbl == NULL);
    CHECK(sess->lpVtbl->Release(sess) == 0);
    CHECK(pLogoff(lh, 0, 0, 0) == 0);

    // -----------------------------------------------------------------------
    // 2. ScMAPIXFromCMC: bridge active CMC session & feed to MAPIOpenFormMgr
    // -----------------------------------------------------------------------
    CMC_session_id cmc_sess = 0;
    CHECK(pFromCMC(0, 0, NULL, &sess) == (SCODE)MAPI_E_INVALID_PARAMETER);
    CHECK(pCmcLogon(NULL, NULL, NULL, NULL, 0, 100, 0, &cmc_sess, NULL) == 0 && cmc_sess != 0);
    CHECK(pFromCMC(cmc_sess, 2, NULL, &sess) == (SCODE)MAPI_E_UNKNOWN_FLAGS);
    CHECK(pFromCMC(cmc_sess, 0, NULL, &sess) == S_OK && sess != NULL);

    // -----------------------------------------------------------------------
    // 3. MAPIOpenFormMgr + MAPIOpenLocalFormContainer + .cfg install/resolve
    // -----------------------------------------------------------------------
    LPMAPIFORMMGR mgr = NULL;
    CHECK(pOpenMgr(NULL, NULL) == (HRESULT)MAPI_E_INVALID_PARAMETER);
    CHECK(pOpenLocal(NULL) == (HRESULT)MAPI_E_INVALID_PARAMETER);
    CHECK(pOpenMgr(sess, &mgr) == S_OK && mgr != NULL);
    void *mgr_qi = NULL;
    CHECK(mgr->lpVtbl->QueryInterface(mgr, &MY_IID_IMAPIFormMgr, &mgr_qi) == S_OK && mgr_qi == mgr);
    mgr->lpVtbl->Release(mgr);
    // Release our session reference; mgr retains it until mgr is released.
    CHECK(sess->lpVtbl->Release(sess) == 1);

    LPMAPIFORMCONTAINER local_fcnt = NULL;
    CHECK(pOpenLocal(&local_fcnt) == S_OK && local_fcnt != NULL);
    void *fcnt_qi = NULL;
    CHECK(local_fcnt->lpVtbl->QueryInterface(local_fcnt, &MY_IID_IMAPIFormContainer, &fcnt_qi) == S_OK && fcnt_qi == local_fcnt);
    local_fcnt->lpVtbl->Release(local_fcnt);

    // Container GetDisplay (ANSI & Unicode)
    LPSTR disp_a = NULL;
    CHECK(local_fcnt->lpVtbl->GetDisplay(local_fcnt, 0, &disp_a) == S_OK && disp_a != NULL);
    CHECK(strcmp(disp_a, "Local Forms") == 0);
    CHECK(pFree(disp_a) == 0);
    LPWSTR disp_w = NULL;
    CHECK(local_fcnt->lpVtbl->GetDisplay(local_fcnt, MAPI_UNICODE, (LPSTR *)&disp_w) == S_OK && disp_w != NULL);
    CHECK(wcscmp(disp_w, L"Local Forms") == 0);
    CHECK(pFree(disp_w) == 0);

    // OpenFormContainer validation
    LPMAPIFORMCONTAINER bad_fcnt = NULL;
    CHECK(mgr->lpVtbl->OpenFormContainer(mgr, 99, NULL, &bad_fcnt) == (HRESULT)MAPI_E_INVALID_PARAMETER);
    CHECK(mgr->lpVtbl->OpenFormContainer(mgr, HFRMREG_FOLDER, NULL, &bad_fcnt) == (HRESULT)MAPI_E_INVALID_PARAMETER);

    // Create guest-local .cfg fixtures inside temp directory
    char tmp_dir[MAX_PATH];
    DWORD tlen = GetTempPathA(MAX_PATH, tmp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 40);
    char cfg_a[MAX_PATH], cfg_b[MAX_PATH], cfg_bad[MAX_PATH], cfg_saved[MAX_PATH];
    snprintf(cfg_a, sizeof(cfg_a), "%szero_mail_a.cfg", tmp_dir);
    snprintf(cfg_b, sizeof(cfg_b), "%szero_mail_b.cfg", tmp_dir);
    snprintf(cfg_bad, sizeof(cfg_bad), "%szero_mail_bad.cfg", tmp_dir);
    snprintf(cfg_saved, sizeof(cfg_saved), "%szero_mail_saved.cfg", tmp_dir);

    const char *text_a =
        "[Description]\r\n"
        "MessageClass=IPM.Note.ZeroMail\r\n"
        "DisplayName=ZeroMail Form A\r\n"
        "Clsid={12345678-1234-5678-9ABC-DEF012345678}\r\n"
        "Comment=Synthetic local form\r\n"
        "ComposeInFolder=1\r\n"
        "\r\n[Verbs]\r\nVerb1=1\r\n"
        "\r\n[Verb.1]\r\nDisplayName=&Open\r\nCode=0\r\nFlags=0\r\nAttribs=2\r\n"
        "\r\n[Properties]\r\nProperty1=OnlyA\r\nProperty2=Shared\r\n"
        "\r\n[Property.OnlyA]\r\nType=3\r\nNmidInteger=101\r\nDisplayName=OnlyA\r\n"
        "\r\n[Property.Shared]\r\nType=30\r\nNmidString=SharedProp\r\nDisplayName=Shared\r\n";
    const char *text_b =
        "[Description]\r\n"
        "MessageClass=IPM.Note.ZeroMailOther\r\n"
        "DisplayName=ZeroMail Form B\r\n"
        "ResolveConflict=1\r\n"
        "\r\n[Properties]\r\nProperty1=OnlyB\r\nProperty2=Shared\r\n"
        "\r\n[Property.OnlyB]\r\nType=3\r\nNmidInteger=202\r\nDisplayName=OnlyB\r\n"
        "\r\n[Property.Shared]\r\nType=30\r\nNmidString=SharedProp\r\nDisplayName=Shared\r\n";
    CHECK(write_text_file(cfg_a, text_a));
    CHECK(write_text_file(cfg_b, text_b));
    CHECK(write_text_file(cfg_bad, "[Description]\r\nDisplayName=MissingClass\r\n"));

    // Clean any stale registration, then test InstallForm errors, collision & overwrite
    local_fcnt->lpVtbl->RemoveForm(local_fcnt, "IPM.Note.ZeroMail");
    local_fcnt->lpVtbl->RemoveForm(local_fcnt, "IPM.Note.ZeroMailOther");
    CHECK(local_fcnt->lpVtbl->InstallForm(local_fcnt, 0, 0, cfg_bad) == (HRESULT)MAPI_E_INVALID_PARAMETER);
    CHECK(local_fcnt->lpVtbl->InstallForm(local_fcnt, 0, 0, "C:\\no_such_zero_mail_form.cfg") == (HRESULT)MAPI_E_NOT_FOUND);
    CHECK(local_fcnt->lpVtbl->InstallForm(local_fcnt, 0, 0, cfg_a) == S_OK);
    CHECK(local_fcnt->lpVtbl->InstallForm(local_fcnt, 0, 0, cfg_a) == (HRESULT)MAPI_E_COLLISION);
    CHECK(local_fcnt->lpVtbl->InstallForm(local_fcnt, 0, MAPIFORM_INSTALL_OVERWRITEONCONFLICT, cfg_a) == S_OK);
    CHECK(local_fcnt->lpVtbl->InstallForm(local_fcnt, 0, 0, cfg_b) == S_OK);

    // ResolveMessageClass: exact miss vs hierarchical parent match
    LPMAPIFORMINFO info_a = NULL;
    CHECK(mgr->lpVtbl->ResolveMessageClass(mgr, "IPM.Note.ZeroMail.Child", MAPIFORM_EXACTMATCH, NULL, &info_a) == (HRESULT)MAPI_E_NOT_FOUND && info_a == NULL);
    CHECK(mgr->lpVtbl->ResolveMessageClass(mgr, "IPM.Note.ZeroMail.Child", 0, NULL, &info_a) == S_OK && info_a != NULL);

    // IMAPIFormInfo QI + IMAPIProp::GetProps + CalcFormPropSet + CalcVerbSet + SaveForm + OpenFormContainer
    void *prop_qi = NULL;
    CHECK(info_a->lpVtbl->QueryInterface(info_a, &MY_IID_IMAPIProp, &prop_qi) == S_OK && prop_qi == info_a);
    info_a->lpVtbl->Release(info_a);
    CHECK(info_a->lpVtbl->QueryInterface(info_a, &MY_IID_IMAPIFormInfo, &prop_qi) == S_OK && prop_qi == info_a);
    info_a->lpVtbl->Release(info_a);

    LPSPropValue cls_prop = NULL;
    CHECK(pGetOne((LPMAPIPROP)info_a, PR_MESSAGE_CLASS_A, &cls_prop) == S_OK && cls_prop != NULL);
    CHECK(strcmp(cls_prop->Value.lpszA, "IPM.Note.ZeroMail") == 0);
    CHECK(pFree(cls_prop) == 0);

    LPSPropValue beh_prop = NULL;
    CHECK(pGetOne((LPMAPIPROP)info_a, PR_FORM_MESSAGE_BEHAVIOR, &beh_prop) == S_OK && beh_prop != NULL);
    CHECK(beh_prop->Value.ul == MAPI_MESSAGE_BEHAVIOR_FOLDER);
    CHECK(pFree(beh_prop) == 0);

    LPMAPIFORMPROPARRAY fprops = NULL;
    CHECK(info_a->lpVtbl->CalcFormPropSet(info_a, 0, &fprops) == S_OK && fprops != NULL && fprops->cProps == 2);
    CHECK(pFree(fprops) == 0);

    LPMAPIVERBARRAY fverbs = NULL;
    CHECK(info_a->lpVtbl->CalcVerbSet(info_a, 0, &fverbs) == S_OK && fverbs != NULL && fverbs->cMAPIVerb == 1);
    CHECK(strcmp(fverbs->aMAPIVerb[0].szVerbname, "&Open") == 0 && fverbs->aMAPIVerb[0].grfAttribs == 2);
    CHECK(pFree(fverbs) == 0);

    CHECK(info_a->lpVtbl->SaveForm(info_a, cfg_saved) == S_OK);
    CHECK(GetFileAttributesA(cfg_saved) != INVALID_FILE_ATTRIBUTES);

    LPMAPIFORMCONTAINER owner_fcnt = NULL;
    CHECK(info_a->lpVtbl->OpenFormContainer(info_a, &owner_fcnt) == S_OK && owner_fcnt != NULL);
    owner_fcnt->lpVtbl->Release(owner_fcnt);

    // ResolveMultipleMessageClasses (2 resolved, 1 missing -> MAPI_W_ERRORS_RETURNED)
    struct { ULONG cValues; ULONG pad; LPCSTR classes[3]; } cls_req = {
        3, 0, { "IPM.Note.ZeroMail", "IPM.Note.ZeroMailOther", "IPM.Note.Missing" }
    };
    LPSMAPIFORMINFOARRAY resolved = NULL;
    CHECK(mgr->lpVtbl->ResolveMultipleMessageClasses(mgr, (LPSMESSAGECLASSARRAY)&cls_req, 0, NULL, &resolved) == (HRESULT)MAPI_W_ERRORS_RETURNED);
    CHECK(resolved != NULL && resolved->cForms == 3);
    LPMAPIFORMINFO *res_items = &resolved->aFormInfo[0];
    CHECK(res_items[0] != NULL && res_items[1] != NULL && res_items[2] == NULL);

    // IMAPIFormMgr::CalcFormPropSet union (3) vs intersection (1)
    struct { ULONG cForms; ULONG pad; LPMAPIFORMINFO forms[2]; } pair = {
        2, 0, { res_items[0], res_items[1] }
    };
    LPMAPIFORMPROPARRAY union_set = NULL, inter_set = NULL;
    CHECK(mgr->lpVtbl->CalcFormPropSet(mgr, (LPSMAPIFORMINFOARRAY)&pair, FORMPROPSET_UNION, &union_set) == S_OK);
    CHECK(union_set != NULL && union_set->cProps == 3);
    CHECK(pFree(union_set) == 0);

    CHECK(mgr->lpVtbl->CalcFormPropSet(mgr, (LPSMAPIFORMINFOARRAY)&pair, FORMPROPSET_INTERSECTION, &inter_set) == S_OK);
    CHECK(inter_set != NULL && inter_set->cProps == 1);
    CHECK(strcmp(inter_set->aFormProp[0].pszDisplayName, "Shared") == 0);
    CHECK(pFree(inter_set) == 0);

    // PrepareForm & IsInConflict
    CHECK(mgr->lpVtbl->PrepareForm(mgr, 0, 0, NULL) == (HRESULT)MAPI_E_INVALID_PARAMETER);
    CHECK(mgr->lpVtbl->PrepareForm(mgr, 0, 0, info_a) == S_OK);
    CHECK(mgr->lpVtbl->IsInConflict(mgr, 0, 0, "IPM.Note.ZeroMail", NULL) == S_FALSE);
    CHECK(mgr->lpVtbl->IsInConflict(mgr, 0, MY_MSGSTATUS_IN_CONFLICT, "IPM.Note.ZeroMail", NULL) == S_OK);
    CHECK(mgr->lpVtbl->IsInConflict(mgr, 0, MY_MSGSTATUS_IN_CONFLICT, "IPM.Note.ZeroMailOther", NULL) == S_FALSE);

    // Cleanup forms, COM objects, temp files, and CMC session
    res_items[0]->lpVtbl->Release(res_items[0]);
    res_items[1]->lpVtbl->Release(res_items[1]);
    CHECK(pFree(resolved) == 0);
    info_a->lpVtbl->Release(info_a);

    CHECK(local_fcnt->lpVtbl->RemoveForm(local_fcnt, "IPM.Note.ZeroMail") == S_OK);
    CHECK(local_fcnt->lpVtbl->RemoveForm(local_fcnt, "IPM.Note.ZeroMailOther") == S_OK);
    CHECK(local_fcnt->lpVtbl->RemoveForm(local_fcnt, "IPM.Note.ZeroMail") == (HRESULT)MAPI_E_NOT_FOUND);
    local_fcnt->lpVtbl->Release(local_fcnt);
    mgr->lpVtbl->Release(mgr);

    DeleteFileA(cfg_a);
    DeleteFileA(cfg_b);
    DeleteFileA(cfg_bad);
    DeleteFileA(cfg_saved);

    CHECK(pCmcLogoff(cmc_sess, 0, 0, NULL) == 0);
    CHECK(pFromCMC(cmc_sess, 0, NULL, &sess) == (SCODE)MAPI_E_LOGON_FAILED);

    puts("PASS zero_mail");
    return 0;
}
