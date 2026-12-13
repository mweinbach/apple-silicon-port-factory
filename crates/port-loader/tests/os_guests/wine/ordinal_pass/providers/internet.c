// Local WinINet cookie file I/O (#108..#111), DAV alias, and InetComm local
// MIME/RFC822/IRangeList/enriched-HTML/file-stream/thumbprint helpers.
// Strictly guest-local; no external network or host credential access.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <wininet.h>

typedef BOOL (WINAPI *import_a_fn)(LPCSTR);
typedef BOOL (WINAPI *export_a_fn)(LPCSTR, BOOL);
typedef BOOL (WINAPI *import_w_fn)(LPCWSTR);
typedef BOOL (WINAPI *export_w_fn)(LPCWSTR, BOOL);
typedef BOOL (WINAPI *dav_a_fn)(LPCSTR, LPCSTR, LPBOOL, HWND, LPVOID);

typedef DWORD (WINAPI *get_major_fn)(void);
typedef HRESULT (WINAPI *create_rl_fn)(void **);
typedef HRESULT (WINAPI *parse_mhtml_fn)(LPSTR, LPSTR *, LPSTR *);
typedef HRESULT (WINAPI *get_file_ext_fn)(LPCSTR, LPSTR, ULONG);
typedef HRESULT (WINAPI *ct_ext_fn)(LPCSTR, LPSTR *);
typedef HRESULT (WINAPI *ext_ct_fn)(LPCSTR, LPSTR *);
typedef HRESULT (WINAPI *file_info_a_fn)(LPSTR, LPSTR *, LPSTR *, LPSTR *, LPSTR *, LPSTR *);
typedef HRESULT (WINAPI *file_info_w_fn)(LPWSTR, LPWSTR *, LPWSTR *, LPWSTR *, LPWSTR *, LPWSTR *);
typedef HRESULT (WINAPI *gen_name_fn)(LPCSTR, LPCSTR, LPCSTR, LPSTR *);
typedef HRESULT (WINAPI *open_stream_fn)(LPCSTR, DWORD, DWORD, IStream **);
typedef HRESULT (WINAPI *parse_addr_a_fn)(DWORD, DWORD, LPCSTR, void *);
typedef HRESULT (WINAPI *parse_addr_w_fn)(DWORD, DWORD, LPCWSTR, void *);
typedef HRESULT (WINAPI *enriched_fn)(DWORD, IStream *, IStream *);
typedef HRESULT (WINAPI *related_fn)(void *, unsigned char, HANDLE *, unsigned char *);
typedef HRESULT (WINAPI *strip_hdr_fn)(void *, HANDLE, LPCSTR, LPCSTR, IStream **);
typedef HRESULT (WINAPI *certs_fn)(const void *, void *, const void *const *, DWORD);
typedef HRESULT (WINAPI *create_msg_fn)(IUnknown *, void **);
typedef HRESULT (WINAPI *create_vstream_fn)(IStream **);
typedef HRESULT (WINAPI *get_alloc_fn)(void **);

typedef struct {
    ULONG cbSize;
    BYTE *pBlobData;
} MY_THUMBBLOB;

typedef struct {
    DWORD dwProps;
    HANDLE hAddress;
    DWORD ietFriendly;
    HANDLE hCharset;
    DWORD dwAdrType;
    LPSTR pszFriendly;
    LPWSTR pwszReserved;
    LPSTR pszEmail;
    DWORD certstate;
    MY_THUMBBLOB tbSigning;
    MY_THUMBBLOB tbEncryption;
    DWORD dwCookie;
    DWORD dwReserved1;
    DWORD dwReserved2;
} MY_ADDRESSPROPS;

typedef struct {
    ULONG cAdrs;
    MY_ADDRESSPROPS *prgAdr;
} MY_ADDRESSLIST;

typedef struct {
    DWORD cEntries;
    DWORD *rgcs;
    void **rgpCert;
} MY_X509CERTRESULT;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *Clear)(void *);
    HRESULT (STDMETHODCALLTYPE *IsInRange)(void *, ULONG);
    HRESULT (STDMETHODCALLTYPE *Min)(void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Max)(void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Save)(void *, BYTE **, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Load)(void *, BYTE *, ULONG);
    HRESULT (STDMETHODCALLTYPE *AddRange)(void *, ULONG, ULONG);
    HRESULT (STDMETHODCALLTYPE *AddSingleValue)(void *, ULONG);
    HRESULT (STDMETHODCALLTYPE *AddRangeList)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *DeleteRange)(void *, ULONG, ULONG);
    HRESULT (STDMETHODCALLTYPE *DeleteSingleValue)(void *, ULONG);
    HRESULT (STDMETHODCALLTYPE *DeleteRangeList)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *MinOfRange)(void *, ULONG, ULONG *);
    HRESULT (STDMETHODCALLTYPE *MaxOfRange)(void *, ULONG, ULONG *);
    HRESULT (STDMETHODCALLTYPE *RangeToIMAPString)(void *, LPSTR *, LPDWORD);
    HRESULT (STDMETHODCALLTYPE *Next)(void *, ULONG, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Prev)(void *, ULONG, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Cardinality)(void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *CardinalityFrom)(void *, ULONG, ULONG *);
} IRangeListVtbl;

typedef struct {
    IRangeListVtbl *lpVtbl;
} IRangeListObj;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG (STDMETHODCALLTYPE *Release)(void *);
    void *pad[7];
    HRESULT (STDMETHODCALLTYPE *FreeAddressList)(void *, MY_ADDRESSLIST *);
} IMimeAllocVtbl;

typedef struct {
    IMimeAllocVtbl *lpVtbl;
} IMimeAllocObj;

static int test_wininet(void) {
    HMODULE lib = LoadLibraryA("wininet.dll");
    CHECK(lib != NULL);
    import_a_fn imp_a = (import_a_fn)(void *)GetProcAddress(lib, MAKEINTRESOURCEA(108));
    export_a_fn exp_a = (export_a_fn)(void *)GetProcAddress(lib, MAKEINTRESOURCEA(109));
    import_w_fn imp_w = (import_w_fn)(void *)GetProcAddress(lib, MAKEINTRESOURCEA(110));
    export_w_fn exp_w = (export_w_fn)(void *)GetProcAddress(lib, MAKEINTRESOURCEA(111));
    CHECK(imp_a && exp_a && imp_w && exp_w);
    // Ordinal-only visibility must be preserved.
    CHECK(GetProcAddress(lib, "ImportCookieFileA") == NULL);
    CHECK(GetProcAddress(lib, "ExportCookieFileA") == NULL);
    CHECK(GetProcAddress(lib, "ImportCookieFileW") == NULL);
    CHECK(GetProcAddress(lib, "ExportCookieFileW") == NULL);

    dav_a_fn dav = (dav_a_fn)(void *)GetProcAddress(lib, "HttpCheckDavCompliance");
    dav_a_fn dav104 = (dav_a_fn)(void *)GetProcAddress(lib, MAKEINTRESOURCEA(104));
    CHECK(dav && dav == dav104);
    BOOL found = TRUE;
    CHECK(!dav("http://127.0.0.1/", "1", &found, NULL, (LPVOID)1) && GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(!imp_a(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!exp_w(NULL, FALSE) && GetLastError() == ERROR_INVALID_PARAMETER);

    __typeof__(&InternetSetCookieExA) pSet = (void *)GetProcAddress(lib, "InternetSetCookieExA");
    __typeof__(&InternetGetCookieExA) pGet = (void *)GetProcAddress(lib, "InternetGetCookieExA");
    CHECK(pSet && pGet);

    const char *url = "https://guest-cookie.invalid/app/";
    CHECK(pSet(url, NULL, "tok=xyz789; path=/app; secure; expires=Fri, 31 Dec 2038 23:59:59 GMT", 0, 0) != 0);
    CreateDirectoryA("C:\\Temp", NULL);
    const char *path_a = "C:\\Temp\\wine_cookies.txt";
    CHECK(exp_a(path_a, FALSE));

    // Expire in-memory cookie, then re-import via unaligned wide path.
    CHECK(pSet(url, NULL, "tok=; path=/app; secure; expires=Thu, 01 Jan 1970 00:00:00 GMT", 0, 0) != 0);
    unsigned char raw_w[128];
    memset(raw_w, 0x5A, sizeof(raw_w));
    const wchar_t *src_w = L"C:\\Temp\\wine_cookies.txt";
    memcpy(raw_w + 1, src_w, (wcslen(src_w) + 1) * sizeof(wchar_t));
    CHECK(imp_w((LPCWSTR)(raw_w + 1)));
    CHECK(raw_w[0] == 0x5A);

    char out[128] = {0};
    DWORD len = sizeof(out);
    CHECK(pGet(url, NULL, out, &len, 0, NULL));
    CHECK(strstr(out, "tok=xyz789") != NULL);
    DeleteFileA(path_a);
    return 0;
}

static int test_inetcomm(void) {
    HMODULE ole = LoadLibraryA("ole32.dll");
    HMODULE lib = LoadLibraryA("inetcomm.dll");
    CHECK(ole && lib);
    void (WINAPI *pCoFree)(LPVOID) = (void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(pCoFree != NULL);

    get_major_fn pMajor = (get_major_fn)(void *)GetProcAddress(lib, "GetDllMajorVersion");
    CHECK(pMajor && pMajor() == 6);

    // 1. IRangeList
    create_rl_fn pCreateRL = (create_rl_fn)(void *)GetProcAddress(lib, "CreateRangeList");
    CHECK(pCreateRL != NULL);
    CHECK(pCreateRL(NULL) == E_INVALIDARG);
    IRangeListObj *rl = NULL;
    CHECK(pCreateRL((void **)&rl) == S_OK && rl != NULL);
    CHECK(rl->lpVtbl->AddRange(rl, 1, 4) == S_OK);
    CHECK(rl->lpVtbl->AddRange(rl, 5, 7) == S_OK);
    CHECK(rl->lpVtbl->DeleteSingleValue(rl, 3) == S_OK);
    CHECK(rl->lpVtbl->AddSingleValue(rl, 11) == S_OK);
    CHECK(rl->lpVtbl->IsInRange(rl, 3) == S_FALSE);
    CHECK(rl->lpVtbl->IsInRange(rl, 5) == S_OK);
    ULONG v = 0;
    CHECK(rl->lpVtbl->Min(rl, &v) == S_OK && v == 1);
    CHECK(rl->lpVtbl->Max(rl, &v) == S_OK && v == 11);
    CHECK(rl->lpVtbl->MinOfRange(rl, 6, &v) == S_OK && v == 4);
    CHECK(rl->lpVtbl->MaxOfRange(rl, 6, &v) == S_OK && v == 7);
    CHECK(rl->lpVtbl->Next(rl, 2, &v) == S_OK && v == 4);
    CHECK(rl->lpVtbl->Prev(rl, 4, &v) == S_OK && v == 2);
    CHECK(rl->lpVtbl->Cardinality(rl, &v) == S_OK && v == 7);
    CHECK(rl->lpVtbl->CardinalityFrom(rl, 5, &v) == S_OK && v == 4);
    LPSTR imap = NULL;
    DWORD imap_len = 0;
    CHECK(rl->lpVtbl->RangeToIMAPString(rl, &imap, &imap_len) == S_OK);
    CHECK(imap && strcmp(imap, "1:2,4:7,11") == 0 && imap_len == 10);
    pCoFree(imap);
    BYTE *blob = NULL;
    ULONG blob_sz = 0;
    CHECK(rl->lpVtbl->Save(rl, &blob, &blob_sz) == S_OK && blob && blob_sz > 4);
    IRangeListObj *rl2 = NULL;
    CHECK(pCreateRL((void **)&rl2) == S_OK);
    CHECK(rl2->lpVtbl->Load(rl2, blob, blob_sz) == S_OK);
    pCoFree(blob);
    CHECK(rl->lpVtbl->DeleteRangeList(rl, rl2) == S_OK);
    CHECK(rl->lpVtbl->Cardinality(rl, &v) == S_OK && v == 0);
    rl2->lpVtbl->Release(rl2);
    rl->lpVtbl->Release(rl);

    // 2. MHTML URL & file metadata helpers
    parse_mhtml_fn pMhtml = (parse_mhtml_fn)(void *)GetProcAddress(lib, "MimeOleParseMhtmlUrl");
    get_file_ext_fn pExt = (get_file_ext_fn)(void *)GetProcAddress(lib, "MimeOleGetFileExtension");
    ct_ext_fn pCtExt = (ct_ext_fn)(void *)GetProcAddress(lib, "MimeOleGetContentTypeExt");
    ext_ct_fn pExtCt = (ext_ct_fn)(void *)GetProcAddress(lib, "MimeOleGetExtContentType");
    file_info_a_fn pInfoA = (file_info_a_fn)(void *)GetProcAddress(lib, "MimeOleGetFileInfo");
    file_info_w_fn pInfoW = (file_info_w_fn)(void *)GetProcAddress(lib, "MimeOleGetFileInfoW");
    gen_name_fn pGen = (gen_name_fn)(void *)GetProcAddress(lib, "MimeOleGenerateFileName");
    CHECK(pMhtml && pExt && pCtExt && pExtCt && pInfoA && pInfoW && pGen);

    LPSTR root_url = NULL, body_url = NULL;
    char mhtml_buf[] = "mhtml:file://C:/mail/a.mht!cid:img1";
    CHECK(pMhtml(mhtml_buf, &root_url, &body_url) == S_OK);
    CHECK(strcmp(root_url, "file://C:/mail/a.mht") == 0 && strcmp(body_url, "cid:img1") == 0);
    pCoFree(root_url);
    pCoFree(body_url);
    CHECK(pMhtml("https://nope", &root_url, &body_url) == E_INVALIDARG);

    char extbuf[16] = {0};
    CHECK(pExt("C:\\folder.1\\doc.pdf", extbuf, sizeof(extbuf)) == S_OK && strcmp(extbuf, ".pdf") == 0);
    LPSTR s1 = NULL, s2 = NULL;
    CHECK(pExtCt(".png", &s1) == S_OK && strcmp(s1, "image/png") == 0);
    CHECK(pCtExt("image/png", &s2) == S_OK && strcmp(s2, ".png") == 0);
    pCoFree(s1);
    pCoFree(s2);

    char path_info[] = "C:\\data\\clip.jpg";
    LPSTR pri = NULL, sub = NULL, desc = NULL, fname = NULL, fext = NULL;
    CHECK(pInfoA(path_info, &pri, &sub, &desc, &fname, &fext) == S_OK);
    CHECK(strcmp(pri, "image") == 0 && strcmp(sub, "jpeg") == 0 && strcmp(fname, "clip.jpg") == 0 && strcmp(fext, ".jpg") == 0);
    pCoFree(pri); pCoFree(sub); pCoFree(desc); pCoFree(fname); pCoFree(fext);

    unsigned char unaligned_w[64];
    memset(unaligned_w, 0xCC, sizeof(unaligned_w));
    const wchar_t *wsrc = L"C:\\data\\readme.txt";
    memcpy(unaligned_w + 1, wsrc, (wcslen(wsrc) + 1) * sizeof(wchar_t));
    LPWSTR wpri = NULL, wext = NULL;
    CHECK(pInfoW((LPWSTR)(unaligned_w + 1), &wpri, NULL, NULL, NULL, &wext) == S_OK);
    CHECK(wcscmp(wpri, L"text") == 0 && wcscmp(wext, L".txt") == 0);
    pCoFree(wpri);
    pCoFree(wext);

    LPSTR gen = NULL;
    CHECK(pGen("text/plain", "a:b/c", NULL, &gen) == S_OK && strcmp(gen, "c.txt") == 0);
    pCoFree(gen);

    // 3. MimeOleOpenFileStream
    open_stream_fn pOpen = (open_stream_fn)(void *)GetProcAddress(lib, "MimeOleOpenFileStream");
    CHECK(pOpen != NULL);
    CreateDirectoryA("C:\\Temp", NULL);
    const char *fpath = "C:\\Temp\\mime_stream.bin";
    IStream *fs = NULL;
    CHECK(pOpen(fpath, CREATE_ALWAYS, GENERIC_READ | GENERIC_WRITE, &fs) == S_OK && fs != NULL);
    ULONG bw = 0, br = 0;
    CHECK(fs->lpVtbl->Write(fs, "HELLO", 5, &bw) == S_OK && bw == 5);
    LARGE_INTEGER zero = {0};
    CHECK(fs->lpVtbl->Seek(fs, zero, STREAM_SEEK_SET, NULL) == S_OK);
    char rbuf[8] = {0};
    CHECK(fs->lpVtbl->Read(fs, rbuf, 5, &br) == S_OK && br == 5 && memcmp(rbuf, "HELLO", 5) == 0);
    fs->lpVtbl->Release(fs);
    DeleteFileA(fpath);

    // 4. RFC 822 address parsing + IMimeAllocator::FreeAddressList
    parse_addr_a_fn pAddrA = (parse_addr_a_fn)(void *)GetProcAddress(lib, "MimeOleParseRfc822Address");
    parse_addr_w_fn pAddrW = (parse_addr_w_fn)(void *)GetProcAddress(lib, "MimeOleParseRfc822AddressW");
    get_alloc_fn pGetAlloc = (get_alloc_fn)(void *)GetProcAddress(lib, "MimeOleGetAllocator");
    CHECK(pAddrA && pAddrW && pGetAlloc);
    IMimeAllocObj *alloc = NULL;
    CHECK(pGetAlloc((void **)&alloc) == S_OK && alloc != NULL);
    MY_ADDRESSLIST list = {0};
    CHECK(pAddrA(2, 0, "\"Alice, A\" <alice@example.invalid>, bob@example.invalid (Bob)", &list) == S_OK);
    CHECK(list.cAdrs == 2 && list.prgAdr != NULL);
    CHECK(strcmp(list.prgAdr[0].pszFriendly, "Alice, A") == 0);
    CHECK(strcmp(list.prgAdr[0].pszEmail, "alice@example.invalid") == 0);
    CHECK(strcmp(list.prgAdr[1].pszFriendly, "Bob") == 0);
    CHECK(strcmp(list.prgAdr[1].pszEmail, "bob@example.invalid") == 0);
    CHECK(alloc->lpVtbl->FreeAddressList(alloc, &list) == S_OK && list.cAdrs == 0 && list.prgAdr == NULL);

    CHECK(pAddrW(1, 0, L"Dan <dan@example.invalid>", &list) == S_OK);
    CHECK(list.cAdrs == 1 && wcscmp(list.prgAdr[0].pwszReserved, L"Dan") == 0);
    CHECK(alloc->lpVtbl->FreeAddressList(alloc, &list) == S_OK);
    alloc->lpVtbl->Release(alloc);

    // 5. Enriched to HTML, Related Section, StripHeaders, CertsFromThumbprints
    enriched_fn pEnriched = (enriched_fn)(void *)GetProcAddress(lib, "MimeOleConvertEnrichedToHTML");
    related_fn pRel = (related_fn)(void *)GetProcAddress(lib, "MimeOleGetRelatedSection");
    strip_hdr_fn pStrip = (strip_hdr_fn)(void *)GetProcAddress(lib, "MimeOleStripHeaders");
    certs_fn pCerts = (certs_fn)(void *)GetProcAddress(lib, "MimeOleGetCertsFromThumbprints");
    create_vstream_fn pVStream = (create_vstream_fn)(void *)GetProcAddress(lib, "MimeOleCreateVirtualStream");
    create_msg_fn pMsg = (create_msg_fn)(void *)GetProcAddress(lib, "MimeOleCreateMessage");
    CHECK(pEnriched && pRel && pStrip && pCerts && pVStream && pMsg);

    IStream *esrc = NULL, *edst = NULL;
    CHECK(pVStream(&esrc) == S_OK && pVStream(&edst) == S_OK);
    const char *enr = "<italic>Hi</italic> <<ok>";
    CHECK(esrc->lpVtbl->Write(esrc, enr, (ULONG)strlen(enr), &bw) == S_OK);
    CHECK(esrc->lpVtbl->Seek(esrc, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pEnriched(65001, esrc, edst) == S_OK);
    CHECK(edst->lpVtbl->Seek(edst, zero, STREAM_SEEK_SET, NULL) == S_OK);
    char hbuf[128] = {0};
    CHECK(edst->lpVtbl->Read(edst, hbuf, sizeof(hbuf) - 1, &br) == S_FALSE);
    CHECK(br > 0 && br < sizeof(hbuf) - 1);
    CHECK(strstr(hbuf, "<i>Hi</i> &lt;ok&gt;") != NULL);
    esrc->lpVtbl->Release(esrc);
    edst->lpVtbl->Release(edst);

    IPersistStream *msg = NULL;
    CHECK(pMsg(NULL, (void **)&msg) == S_OK && msg != NULL);
    IStream *msrc = NULL;
    CHECK(pVStream(&msrc) == S_OK);
    const char *raw_mime =
        "From: a@example.invalid\r\n"
        "X-Drop: remove-me\r\n"
        "MIME-Version: 1.0\r\n"
        "Content-Type: multipart/related; boundary=\"b1\"\r\n\r\n"
        "--b1\r\nContent-Type: text/html\r\n\r\n<b>ok</b>\r\n--b1--\r\n";
    CHECK(msrc->lpVtbl->Write(msrc, raw_mime, (ULONG)strlen(raw_mime), &bw) == S_OK);
    CHECK(msrc->lpVtbl->Seek(msrc, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(msg->lpVtbl->Load(msg, msrc) == S_OK);
    msrc->lpVtbl->Release(msrc);

    HANDLE hrel = NULL;
    unsigned char mult = 7;
    CHECK(pRel(msg, 0, &hrel, &mult) == S_OK && hrel != NULL && mult == 0);

    IStream *out_s = NULL;
    CHECK(pStrip(msg, NULL, "X-Drop", "X-Kept: 1", &out_s) == S_OK && out_s != NULL);
    char sbuf[512] = {0};
    CHECK(out_s->lpVtbl->Read(out_s, sbuf, sizeof(sbuf) - 1, &br) == S_FALSE);
    CHECK(br > 0 && br < sizeof(sbuf) - 1);
    CHECK(strstr(sbuf, "X-Drop") == NULL && strstr(sbuf, "X-Kept: 1") != NULL);
    out_s->lpVtbl->Release(out_s);
    msg->lpVtbl->Release(msg);

    BYTE sha1[20] = {1, 2, 3, 4};
    MY_THUMBBLOB tb = { 20, sha1 };
    DWORD cs[1] = { 99 };
    void *certs[1] = { (void *)1 };
    MY_X509CERTRESULT cres = { 1, cs, certs };
    CHECK(pCerts(&tb, &cres, NULL, 0) == S_OK && cs[0] == 1 && certs[0] == NULL);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    if (test_wininet() != 0) return 1;
    if (test_inetcomm() != 0) return 1;
    puts("PASS internet");
    return 0;
}
