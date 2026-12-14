// Local InetComm MIME providers: MimeOleCreateHashTable (IHashTable),
// MimeOleCreateMessageParts (IMimeMessageParts + IMimeEnumMessageParts,
// RFC 2046 message/partial reassembly), and MimeOleUnEscapeStringInPlace.
// Strictly guest-local; no network, shell, or external credential access.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>

#define MY_MIME_E_NOT_FOUND       ((HRESULT)0x800CCE05L)
#define MY_MIME_E_NO_DATA         ((HRESULT)0x800CCE05L)
#define MY_MIME_E_NOT_INITIALIZED ((HRESULT)0x800CCE0BL)
#define MY_HF_NO_DUPLICATES       0x00000001UL

static const GUID MY_IID_IStream =
    { 0x0000000c, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID MY_IID_IClassFactory =
    { 0x00000001, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID MY_CLSID_IHashTable =
    { 0x64577982, 0x86d7, 0x11d1, { 0xbd, 0xfc, 0x00, 0xc0, 0x4f, 0xa3, 0x10, 0x09 } };
static const GUID MY_IID_IHashTable =
    { 0x64577981, 0x86d7, 0x11d1, { 0xbd, 0xfc, 0x00, 0xc0, 0x4f, 0xa3, 0x10, 0x09 } };
static const GUID MY_CLSID_IMimeMessageParts =
    { 0xfd853cdc, 0x7f86, 0x11d0, { 0x82, 0x52, 0x00, 0xc0, 0x4f, 0xd8, 0x5a, 0xb4 } };
static const GUID MY_IID_IMimeMessageParts =
    { 0xc558834f, 0x7f86, 0x11d0, { 0x82, 0x52, 0x00, 0xc0, 0x4f, 0xd8, 0x5a, 0xb4 } };
static const GUID MY_IID_IMimeEnumMessageParts =
    { 0xc5588350, 0x7f86, 0x11d0, { 0x82, 0x52, 0x00, 0xc0, 0x4f, 0xd8, 0x5a, 0xb4 } };

typedef HRESULT (WINAPI *dll_gco_fn)(REFCLSID, REFIID, LPVOID *);
typedef HRESULT (WINAPI *create_ht_fn)(DWORD, BOOL, void **);
typedef HRESULT (WINAPI *create_parts_fn)(void **);
typedef HRESULT (WINAPI *unescape_fn)(LPSTR);
typedef HRESULT (WINAPI *create_msg_fn)(IUnknown *, void **);
typedef HRESULT (WINAPI *create_vstream_fn)(IStream **);

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *Init)(void *, DWORD, BOOL);
    HRESULT (STDMETHODCALLTYPE *Insert)(void *, LPSTR, LPVOID, DWORD);
    HRESULT (STDMETHODCALLTYPE *Replace)(void *, LPSTR, LPVOID);
    HRESULT (STDMETHODCALLTYPE *Find)(void *, LPSTR, BOOL, LPVOID *);
    HRESULT (STDMETHODCALLTYPE *Reset)(void *);
    HRESULT (STDMETHODCALLTYPE *Next)(void *, ULONG, LPVOID **, ULONG *);
} MyIHashTableVtbl;

typedef struct {
    MyIHashTableVtbl *lpVtbl;
} MyIHashTable;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *Next)(void *, ULONG, void **, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Skip)(void *, ULONG);
    HRESULT (STDMETHODCALLTYPE *Reset)(void *);
    HRESULT (STDMETHODCALLTYPE *Clone)(void *, void **);
    HRESULT (STDMETHODCALLTYPE *Count)(void *, ULONG *);
} MyIMimeEnumMessagePartsVtbl;

typedef struct {
    MyIMimeEnumMessagePartsVtbl *lpVtbl;
} MyIMimeEnumMessageParts;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *CombineParts)(void *, void **);
    HRESULT (STDMETHODCALLTYPE *AddPart)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *SetMaxParts)(void *, ULONG);
    HRESULT (STDMETHODCALLTYPE *CountParts)(void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *EnumParts)(void *, void **);
} MyIMimeMessagePartsVtbl;

typedef struct {
    MyIMimeMessagePartsVtbl *lpVtbl;
} MyIMimeMessageParts;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetClassID)(void *, CLSID *);
    HRESULT (STDMETHODCALLTYPE *IsDirty)(void *);
    HRESULT (STDMETHODCALLTYPE *Load)(void *, IStream *);
    HRESULT (STDMETHODCALLTYPE *Save)(void *, IStream *, BOOL);
    HRESULT (STDMETHODCALLTYPE *GetSizeMax)(void *, ULARGE_INTEGER *);
    HRESULT (STDMETHODCALLTYPE *InitNew)(void *);
    HRESULT (STDMETHODCALLTYPE *GetMessageSource)(void *, IStream **, DWORD);
} MyIMimeMsgVtbl;

typedef struct {
    MyIMimeMsgVtbl *lpVtbl;
} MyIMimeMsg;

static MyIMimeMsg *load_mime_msg(
    create_msg_fn pCreateMsg,
    create_vstream_fn pVStream,
    const char *raw
) {
    MyIMimeMsg *msg = NULL;
    IStream *s = NULL;
    ULONG bw = 0;
    LARGE_INTEGER zero;
    zero.QuadPart = 0;

    if (pCreateMsg(NULL, (void **)&msg) != S_OK || !msg) return NULL;
    if (pVStream(&s) != S_OK || !s) {
        msg->lpVtbl->Release(msg);
        return NULL;
    }
    if (s->lpVtbl->Write(s, raw, (ULONG)strlen(raw), &bw) != S_OK ||
        s->lpVtbl->Seek(s, zero, STREAM_SEEK_SET, NULL) != S_OK ||
        msg->lpVtbl->Load(msg, s) != S_OK) {
        s->lpVtbl->Release(s);
        msg->lpVtbl->Release(msg);
        return NULL;
    }
    s->lpVtbl->Release(s);
    return msg;
}

static int test_hash_table(HMODULE lib, void (WINAPI *pCoFree)(LPVOID)) {
    create_ht_fn pCreateHT = (create_ht_fn)(void *)GetProcAddress(lib, "MimeOleCreateHashTable");
    dll_gco_fn pGco = (dll_gco_fn)(void *)GetProcAddress(lib, "DllGetClassObject");
    CHECK(pCreateHT && pGco);

    CHECK(pCreateHT(16, FALSE, NULL) == E_INVALIDARG);

    MyIHashTable *ht = NULL;
    CHECK(pCreateHT(8, FALSE, (void **)&ht) == S_OK && ht != NULL);

    void *qi_obj = NULL;
    CHECK(ht->lpVtbl->QueryInterface(ht, &MY_IID_IHashTable, &qi_obj) == S_OK && qi_obj == ht);
    ((IUnknown *)qi_obj)->lpVtbl->Release((IUnknown *)qi_obj);
    CHECK(ht->lpVtbl->QueryInterface(ht, &MY_IID_IStream, &qi_obj) == E_NOINTERFACE && qi_obj == NULL);

    char k_alpha[] = "alpha";
    char k_beta[] = "beta";
    char k_gamma[] = "gamma";
    char k_missing[] = "missing";
    CHECK(ht->lpVtbl->Insert(ht, NULL, (LPVOID)0x1, 0) == E_INVALIDARG);
    CHECK(ht->lpVtbl->Insert(ht, k_alpha, (LPVOID)0x101, 0) == S_OK);
    CHECK(ht->lpVtbl->Insert(ht, k_beta, (LPVOID)0x202, 0) == S_OK);
    CHECK(ht->lpVtbl->Insert(ht, k_alpha, (LPVOID)0x999, 0) == E_FAIL);
    CHECK(ht->lpVtbl->Insert(ht, k_alpha, (LPVOID)0x111, MY_HF_NO_DUPLICATES) == S_OK);

    LPVOID val = (LPVOID)1;
    CHECK(ht->lpVtbl->Find(ht, k_alpha, FALSE, &val) == S_OK && val == (LPVOID)0x111);
    CHECK(ht->lpVtbl->Replace(ht, k_beta, (LPVOID)0x222) == S_OK);
    CHECK(ht->lpVtbl->Replace(ht, k_missing, (LPVOID)0x333) == MY_MIME_E_NOT_FOUND);
    CHECK(ht->lpVtbl->Find(ht, k_missing, FALSE, &val) == MY_MIME_E_NOT_FOUND && val == NULL);

    CHECK(ht->lpVtbl->Insert(ht, k_gamma, (LPVOID)0x333, 0) == S_OK);
    CHECK(ht->lpVtbl->Reset(ht) == S_OK);

    LPVOID *batch = NULL;
    ULONG fetched = 0;
    CHECK(ht->lpVtbl->Next(ht, 2, &batch, &fetched) == S_OK);
    CHECK(fetched == 2 && batch != NULL && batch[0] == (LPVOID)0x111 && batch[1] == (LPVOID)0x222);
    pCoFree(batch);

    batch = NULL;
    fetched = 0;
    CHECK(ht->lpVtbl->Next(ht, 2, &batch, &fetched) == S_FALSE);
    CHECK(fetched == 1 && batch != NULL && batch[0] == (LPVOID)0x333);
    pCoFree(batch);

    batch = (LPVOID *)1;
    fetched = 99;
    CHECK(ht->lpVtbl->Next(ht, 1, &batch, &fetched) == E_FAIL);
    CHECK(fetched == 0 && batch == NULL);

    CHECK(ht->lpVtbl->Find(ht, k_beta, TRUE, &val) == S_OK && val == (LPVOID)0x222);
    CHECK(ht->lpVtbl->Find(ht, k_beta, FALSE, &val) == MY_MIME_E_NOT_FOUND);

    // Re-init allowing duplicate keys
    char k_dup[] = "dup";
    CHECK(ht->lpVtbl->Init(ht, 4, TRUE) == S_OK);
    CHECK(ht->lpVtbl->Insert(ht, k_dup, (LPVOID)0xA, 0) == S_OK);
    CHECK(ht->lpVtbl->Insert(ht, k_dup, (LPVOID)0xB, 0) == S_OK);
    CHECK(ht->lpVtbl->Find(ht, k_dup, TRUE, &val) == S_OK && val == (LPVOID)0xA);
    CHECK(ht->lpVtbl->Find(ht, k_dup, TRUE, &val) == S_OK && val == (LPVOID)0xB);
    CHECK(ht->lpVtbl->Find(ht, k_dup, FALSE, &val) == MY_MIME_E_NOT_FOUND);
    ht->lpVtbl->Release(ht);

    // ClassFactory path (CLSID_IHashTable -> uninitialized until Init)
    IClassFactory *cf = NULL;
    CHECK(pGco(&MY_CLSID_IHashTable, &MY_IID_IClassFactory, (LPVOID *)&cf) == S_OK && cf != NULL);
    MyIHashTable *ht2 = NULL;
    CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &MY_IID_IHashTable, (LPVOID *)&ht2) == S_OK && ht2 != NULL);
    cf->lpVtbl->Release(cf);
    CHECK(ht2->lpVtbl->Insert(ht2, k_alpha, (LPVOID)0x5, 0) == MY_MIME_E_NOT_INITIALIZED);
    CHECK(ht2->lpVtbl->Init(ht2, 4, FALSE) == S_OK);
    CHECK(ht2->lpVtbl->Insert(ht2, k_alpha, (LPVOID)0x5, 0) == S_OK);
    CHECK(ht2->lpVtbl->Find(ht2, k_alpha, FALSE, &val) == S_OK && val == (LPVOID)0x5);
    ht2->lpVtbl->Release(ht2);
    return 0;
}

static int test_message_parts(HMODULE lib) {
    create_parts_fn pCreateParts =
        (create_parts_fn)(void *)GetProcAddress(lib, "MimeOleCreateMessageParts");
    create_msg_fn pCreateMsg =
        (create_msg_fn)(void *)GetProcAddress(lib, "MimeOleCreateMessage");
    create_vstream_fn pVStream =
        (create_vstream_fn)(void *)GetProcAddress(lib, "MimeOleCreateVirtualStream");
    dll_gco_fn pGco = (dll_gco_fn)(void *)GetProcAddress(lib, "DllGetClassObject");
    CHECK(pCreateParts && pCreateMsg && pVStream && pGco);

    CHECK(pCreateParts(NULL) == E_INVALIDARG);

    MyIMimeMessageParts *parts = NULL;
    CHECK(pCreateParts((void **)&parts) == S_OK && parts != NULL);

    void *qi_obj = NULL;
    CHECK(parts->lpVtbl->QueryInterface(parts, &MY_IID_IMimeMessageParts, &qi_obj) == S_OK && qi_obj == parts);
    ((IUnknown *)qi_obj)->lpVtbl->Release((IUnknown *)qi_obj);

    void *empty_combined = (void *)1;
    CHECK(parts->lpVtbl->CombineParts(parts, &empty_combined) == MY_MIME_E_NO_DATA && empty_combined == NULL);

    const char *raw_p2 =
        "From: alice@example.invalid\r\n"
        "To: bob@example.invalid\r\n"
        "Subject: Outer 2/2\r\n"
        "MIME-Version: 1.0\r\n"
        "Content-Type: message/partial; id=\"split42@example\"; number=2; total=2\r\n"
        "\r\n"
        "World!";
    const char *raw_p1 =
        "From: alice@example.invalid\r\n"
        "To: bob@example.invalid\r\n"
        "Subject: Outer 1/2\r\n"
        "MIME-Version: 1.0\r\n"
        "Content-Type: message/partial; id=\"split42@example\"; number=1; total=2\r\n"
        "\r\n"
        "Subject: Inner Combined\r\n"
        "MIME-Version: 1.0\r\n"
        "Content-Type: text/plain\r\n"
        "\r\n"
        "Hello, ";

    MyIMimeMsg *m2 = load_mime_msg(pCreateMsg, pVStream, raw_p2);
    MyIMimeMsg *m1 = load_mime_msg(pCreateMsg, pVStream, raw_p1);
    CHECK(m1 && m2);

    CHECK(parts->lpVtbl->SetMaxParts(parts, 2) == S_OK);
    CHECK(parts->lpVtbl->AddPart(parts, NULL) == E_INVALIDARG);
    CHECK(parts->lpVtbl->AddPart(parts, m2) == S_OK);
    CHECK(parts->lpVtbl->AddPart(parts, m1) == S_OK);
    m2->lpVtbl->Release(m2);
    m1->lpVtbl->Release(m1);

    ULONG count = 0;
    CHECK(parts->lpVtbl->CountParts(parts, &count) == S_OK && count == 2);

    MyIMimeEnumMessageParts *en = NULL;
    CHECK(parts->lpVtbl->EnumParts(parts, (void **)&en) == S_OK && en != NULL);
    CHECK(en->lpVtbl->QueryInterface(en, &MY_IID_IMimeEnumMessageParts, &qi_obj) == S_OK && qi_obj == en);
    ((IUnknown *)qi_obj)->lpVtbl->Release((IUnknown *)qi_obj);

    ULONG ec = 0;
    CHECK(en->lpVtbl->Count(en, &ec) == S_OK && ec == 2);
    CHECK(en->lpVtbl->Skip(en, 1) == S_OK);

    MyIMimeEnumMessageParts *en_clone = NULL;
    CHECK(en->lpVtbl->Clone(en, (void **)&en_clone) == S_OK && en_clone != NULL);

    void *items[2] = { NULL, NULL };
    ULONG fetched = 0;
    CHECK(en_clone->lpVtbl->Next(en_clone, 2, items, &fetched) == S_FALSE);
    CHECK(fetched == 1 && items[0] == (void *)m1);
    ((IUnknown *)items[0])->lpVtbl->Release((IUnknown *)items[0]);
    en_clone->lpVtbl->Release(en_clone);

    CHECK(en->lpVtbl->Reset(en) == S_OK);
    CHECK(en->lpVtbl->Next(en, 2, items, &fetched) == S_OK && fetched == 2);
    CHECK(items[0] == (void *)m2 && items[1] == (void *)m1);
    ((IUnknown *)items[0])->lpVtbl->Release((IUnknown *)items[0]);
    ((IUnknown *)items[1])->lpVtbl->Release((IUnknown *)items[1]);
    CHECK(en->lpVtbl->Skip(en, 1) == S_FALSE);
    en->lpVtbl->Release(en);

    MyIMimeMsg *combined = NULL;
    CHECK(parts->lpVtbl->CombineParts(parts, (void **)&combined) == S_OK && combined != NULL);

    IStream *src = NULL;
    CHECK(combined->lpVtbl->GetMessageSource(combined, &src, 0) == S_OK && src != NULL);
    char buf[512] = { 0 };
    ULONG br = 0;
    HRESULT rhr = src->lpVtbl->Read(src, buf, sizeof(buf) - 1, &br);
    CHECK((rhr == S_OK || rhr == S_FALSE) && br > 0 && br < sizeof(buf) - 1);
    CHECK(strstr(buf, "From: alice@example.invalid") != NULL);
    CHECK(strstr(buf, "To: bob@example.invalid") != NULL);
    CHECK(strstr(buf, "Subject: Inner Combined") != NULL);
    CHECK(strstr(buf, "Outer 1/2") == NULL);
    CHECK(strstr(buf, "message/partial") == NULL);
    CHECK(strstr(buf, "Hello, World!") != NULL);

    src->lpVtbl->Release(src);
    combined->lpVtbl->Release(combined);
    parts->lpVtbl->Release(parts);

    // ClassFactory path for CLSID_IMimeMessageParts
    IClassFactory *cf = NULL;
    CHECK(pGco(&MY_CLSID_IMimeMessageParts, &MY_IID_IClassFactory, (LPVOID *)&cf) == S_OK && cf != NULL);
    MyIMimeMessageParts *parts2 = NULL;
    CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &MY_IID_IMimeMessageParts, (LPVOID *)&parts2) == S_OK && parts2 != NULL);
    cf->lpVtbl->Release(cf);
    CHECK(parts2->lpVtbl->CountParts(parts2, &count) == S_OK && count == 0);
    parts2->lpVtbl->Release(parts2);
    return 0;
}

static int test_unescape_in_place(HMODULE lib) {
    unescape_fn pUnescape =
        (unescape_fn)(void *)GetProcAddress(lib, "MimeOleUnEscapeStringInPlace");
    CHECK(pUnescape != NULL);

    CHECK(pUnescape(NULL) == E_INVALIDARG);

    unsigned char raw[64];
    memset(raw, 0x5A, sizeof(raw));
    const char *src = "\\\"Alice \\(A\\)\\\\B\\\"\\x\\";
    memcpy(raw + 1, src, strlen(src) + 1);
    CHECK(pUnescape((LPSTR)(raw + 1)) == S_OK);
    CHECK(raw[0] == 0x5A);
    CHECK(strcmp((const char *)(raw + 1), "\"Alice (A)\\B\"\\x\\") == 0);

    char empty[1] = { '\0' };
    CHECK(pUnescape(empty) == S_OK && empty[0] == '\0');
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE ole = LoadLibraryA("ole32.dll");
    HMODULE lib = LoadLibraryA("inetcomm.dll");
    CHECK(ole && lib);
    void (WINAPI *pCoFree)(LPVOID) = (void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(pCoFree != NULL);

    if (test_hash_table(lib, pCoFree) != 0) return 1;
    if (test_message_parts(lib) != 0) return 1;
    if (test_unescape_in_place(lib) != 0) return 1;

    puts("PASS next_mime");
    return 0;
}
