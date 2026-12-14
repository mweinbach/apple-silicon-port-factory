// Dynamic Win64 guest test for verified mscoree.dll GetXMLObject export and its
// 31-slot IXMLParser / IXMLNodeSource / IXMLParser2 COM streaming parser.
//
// Static ABI verified against Microsoft retail mscoree.dll (Win11 26100.863,
// GetXMLObject ord 93 -> local 0x180032410 / 0x180032460, vtable 0x180041690):
//   STDAPI GetXMLObject(IXMLParser **ppv);
//   48-byte XML_NODE_INFO, IXMLNodeFactory slots 0..=7, IXMLParser slots 0..=30.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define XML_ELEMENT            1u
#define XML_ATTRIBUTE          2u
#define XML_PI                 3u
#define XML_XMLDECL            4u
#define XML_PCDATA            13u
#define XML_CDATA             14u
#define XML_COMMENT           16u
#define XML_WHITESPACE        18u

#define XMLNF_STARTDOCUMENT    0u
#define XMLNF_ENDPROLOG        5u
#define XMLNF_ENDDOCUMENT      8u

#define XMLPARSER_IDLE         ((HRESULT)0)
#define XMLPARSER_WAITING      ((HRESULT)1)
#define XMLPARSER_BUSY         ((HRESULT)2)
#define XMLPARSER_ERROR        ((HRESULT)3)
#define XMLPARSER_STOPPED      ((HRESULT)4)
#define XMLPARSER_SUSPENDED    ((HRESULT)5)

#define HR_E_PENDING           ((HRESULT)0x8000000AL)
#define HR_XML_E_STOPPED       ((HRESULT)0xC00CE551L)
#define HR_XML_E_UNCLOSEDTAG   ((HRESULT)0xC00CE553L)
#define HR_XML_E_MULTIPLEROOTS ((HRESULT)0xC00CE555L)
#define HR_XML_E_MISSINGROOT   ((HRESULT)0xC00CE558L)
#define HR_XML_E_MISMATCHEDTAG ((HRESULT)0xC00CE56DL)

typedef struct XML_NODE_INFO_73 {
    DWORD dwSize;
    DWORD dwType;
    DWORD dwSubType;
    BOOL fTerminal;
    const WCHAR *pwcText;
    ULONG ulLen;
    ULONG ulNsPrefixLen;
    PVOID pNode;
    PVOID pReserved;
} XML_NODE_INFO_73;

_Static_assert(sizeof(XML_NODE_INFO_73) == 48, "XML_NODE_INFO must be 48 bytes on Win64");

typedef struct IXMLParser73 IXMLParser73;
typedef struct IXMLNodeFactory73 IXMLNodeFactory73;

typedef struct IXMLParserVtbl73 {
    HRESULT (WINAPI *QueryInterface)(IXMLParser73 *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(IXMLParser73 *);
    ULONG   (WINAPI *Release)(IXMLParser73 *);
    HRESULT (WINAPI *SetFactory)(IXMLParser73 *, IXMLNodeFactory73 *);
    HRESULT (WINAPI *GetFactory)(IXMLParser73 *, IXMLNodeFactory73 **);
    HRESULT (WINAPI *Abort)(IXMLParser73 *, const WCHAR *);
    ULONG   (WINAPI *GetLineNumber)(IXMLParser73 *);
    ULONG   (WINAPI *GetLinePosition)(IXMLParser73 *);
    ULONG   (WINAPI *GetAbsolutePosition)(IXMLParser73 *);
    HRESULT (WINAPI *GetLineBuffer)(IXMLParser73 *, const WCHAR **, ULONG *, ULONG *);
    HRESULT (WINAPI *GetLastError)(IXMLParser73 *);
    HRESULT (WINAPI *GetErrorInfo)(IXMLParser73 *, WCHAR **);
    ULONG   (WINAPI *GetFlags)(IXMLParser73 *);
    HRESULT (WINAPI *GetURL)(IXMLParser73 *, const WCHAR **);
    HRESULT (WINAPI *SetURL)(IXMLParser73 *, const WCHAR *, const WCHAR *, BOOL);
    HRESULT (WINAPI *Load)(IXMLParser73 *, BOOL, void *, void *, DWORD);
    HRESULT (WINAPI *SetInput)(IXMLParser73 *, void *);
    HRESULT (WINAPI *PushData)(IXMLParser73 *, const char *, ULONG, BOOL);
    HRESULT (WINAPI *LoadDTD)(IXMLParser73 *, const WCHAR *, const WCHAR *, BOOL);
    HRESULT (WINAPI *LoadEntity)(IXMLParser73 *, const WCHAR *, BOOL);
    HRESULT (WINAPI *ParseEntity)(IXMLParser73 *, const WCHAR *, BOOL);
    HRESULT (WINAPI *ExpandEntity)(IXMLParser73 *, const WCHAR *, BOOL);
    HRESULT (WINAPI *SetRoot)(IXMLParser73 *, PVOID);
    HRESULT (WINAPI *GetRoot)(IXMLParser73 *, PVOID *);
    HRESULT (WINAPI *Run)(IXMLParser73 *, LONG);
    HRESULT (WINAPI *GetParserState)(IXMLParser73 *);
    HRESULT (WINAPI *Suspend)(IXMLParser73 *);
    HRESULT (WINAPI *Reset)(IXMLParser73 *);
    HRESULT (WINAPI *SetFlags)(IXMLParser73 *, ULONG);
    HRESULT (WINAPI *SetSecureBaseURL)(IXMLParser73 *, const WCHAR *);
    HRESULT (WINAPI *GetSecureBaseURL)(IXMLParser73 *, const WCHAR **);
} IXMLParserVtbl73;

struct IXMLParser73 {
    const IXMLParserVtbl73 *lpVtbl;
};

typedef struct IXMLNodeFactoryVtbl73 {
    HRESULT (WINAPI *QueryInterface)(IXMLNodeFactory73 *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(IXMLNodeFactory73 *);
    ULONG   (WINAPI *Release)(IXMLNodeFactory73 *);
    HRESULT (WINAPI *NotifyEvent)(IXMLNodeFactory73 *, IXMLParser73 *, DWORD);
    HRESULT (WINAPI *BeginChildren)(IXMLNodeFactory73 *, IXMLParser73 *, XML_NODE_INFO_73 *);
    HRESULT (WINAPI *EndChildren)(IXMLNodeFactory73 *, IXMLParser73 *, BOOL, XML_NODE_INFO_73 *);
    HRESULT (WINAPI *Error)(IXMLNodeFactory73 *, IXMLParser73 *, HRESULT, USHORT, XML_NODE_INFO_73 **);
    HRESULT (WINAPI *CreateNode)(IXMLNodeFactory73 *, IXMLParser73 *, PVOID, USHORT, XML_NODE_INFO_73 **);
} IXMLNodeFactoryVtbl73;

struct IXMLNodeFactory73 {
    const IXMLNodeFactoryVtbl73 *lpVtbl;
};

typedef HRESULT (WINAPI *get_xml_object_fn)(IXMLParser73 **);
typedef HRESULT (WINAPI *create_config_stream_fn)(LPCWSTR, void **);
typedef ULONG   (WINAPI *com_release_fn)(void *);

static const GUID kIID_IUnknown =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IStream =
    {0x0000000c, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IXMLNodeSource =
    {0xd242361d, 0x51a0, 0x11d2, {0x9c, 0xaf, 0x00, 0x60, 0xb0, 0xec, 0x3d, 0x39}};
static const GUID kIID_IXMLParser =
    {0xd242361e, 0x51a0, 0x11d2, {0x9c, 0xaf, 0x00, 0x60, 0xb0, 0xec, 0x3d, 0x39}};
static const GUID kIID_IXMLParser2 =
    {0xa79b04fe, 0x8b3c, 0x11d2, {0x9c, 0xd3, 0x00, 0x60, 0xb0, 0xec, 0x3d, 0x30}};

static int wslice_eq(const WCHAR *s, ULONG len, const WCHAR *lit) {
    ULONG n = (ULONG)wcslen(lit);
    if (len != n) return 0;
    if (n == 0) return 1;
    return s != NULL && memcmp(s, lit, (size_t)n * sizeof(WCHAR)) == 0;
}

typedef struct GuestFactory {
    const IXMLNodeFactoryVtbl73 *lpVtbl;
    LONG refs;
    int saw_start_doc;
    int saw_end_prolog;
    int saw_end_doc;
    int saw_xmldecl;
    int saw_comment;
    int saw_item_elem;
    int saw_item_attr;
    int saw_item_text;
    int saw_cdata;
    int saw_empty_end;
    int saw_cfg_end;
    int saw_after_elem;
    int saw_never_elem;
    int saw_startup_ver;
    int begin_count;
    int end_count;
    int error_count;
    HRESULT last_err_cb;
    ULONG captured_line;
    ULONG captured_col;
    ULONG captured_abs;
    ULONG captured_line_len;
    int suspend_on_pause;
    int suspended_once;
    int abort_on_stop;
    PVOID item_parent_seen;
    PVOID item_node_seen_in_end;
} GuestFactory;

static HRESULT WINAPI gf_qi(IXMLNodeFactory73 *iface, const GUID *riid, void **ppv) {
    GuestFactory *self = (GuestFactory *)(void *)iface;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (memcmp(riid, &kIID_IUnknown, sizeof(GUID)) == 0) {
        InterlockedIncrement(&self->refs);
        *ppv = iface;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gf_addref(IXMLNodeFactory73 *iface) {
    GuestFactory *self = (GuestFactory *)(void *)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI gf_release(IXMLNodeFactory73 *iface) {
    GuestFactory *self = (GuestFactory *)(void *)iface;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI gf_notify(IXMLNodeFactory73 *iface, IXMLParser73 *src, DWORD evt) {
    GuestFactory *self = (GuestFactory *)(void *)iface;
    (void)src;
    if (evt == XMLNF_STARTDOCUMENT) self->saw_start_doc++;
    if (evt == XMLNF_ENDPROLOG) self->saw_end_prolog++;
    if (evt == XMLNF_ENDDOCUMENT) self->saw_end_doc++;
    return S_OK;
}

static HRESULT WINAPI gf_begin_children(
    IXMLNodeFactory73 *iface,
    IXMLParser73 *src,
    XML_NODE_INFO_73 *info
) {
    GuestFactory *self = (GuestFactory *)(void *)iface;
    (void)src;
    (void)info;
    self->begin_count++;
    return S_OK;
}

static HRESULT WINAPI gf_end_children(
    IXMLNodeFactory73 *iface,
    IXMLParser73 *src,
    BOOL empty,
    XML_NODE_INFO_73 *info
) {
    GuestFactory *self = (GuestFactory *)(void *)iface;
    (void)src;
    self->end_count++;
    if (info && wslice_eq(info->pwcText, info->ulLen, L"empty") && empty) {
        self->saw_empty_end++;
    }
    if (info && wslice_eq(info->pwcText, info->ulLen, L"ns:item") && !empty) {
        self->item_node_seen_in_end = info->pNode;
    }
    if (info && wslice_eq(info->pwcText, info->ulLen, L"cfg") && !empty) {
        self->saw_cfg_end++;
    }
    return S_OK;
}

static HRESULT WINAPI gf_error(
    IXMLNodeFactory73 *iface,
    IXMLParser73 *src,
    HRESULT hr,
    USHORT c_recs,
    XML_NODE_INFO_73 **recs
) {
    GuestFactory *self = (GuestFactory *)(void *)iface;
    (void)src;
    (void)c_recs;
    (void)recs;
    self->error_count++;
    self->last_err_cb = hr;
    return S_OK;
}

static HRESULT WINAPI gf_create_node(
    IXMLNodeFactory73 *iface,
    IXMLParser73 *src,
    PVOID parent,
    USHORT c_recs,
    XML_NODE_INFO_73 **recs
) {
    GuestFactory *self = (GuestFactory *)(void *)iface;
    if (c_recs == 0 || !recs || !recs[0]) return E_INVALIDARG;
    XML_NODE_INFO_73 *n0 = recs[0];
    if (n0->dwSize != sizeof(XML_NODE_INFO_73)) return E_FAIL;

    if (n0->dwType == XML_XMLDECL && wslice_eq(n0->pwcText, n0->ulLen, L"xml")) {
        self->saw_xmldecl++;
    } else if (n0->dwType == XML_COMMENT && wslice_eq(n0->pwcText, n0->ulLen, L" note ")) {
        self->saw_comment++;
    } else if (n0->dwType == XML_CDATA && wslice_eq(n0->pwcText, n0->ulLen, L"<raw>")) {
        self->saw_cdata++;
    } else if (n0->dwType == XML_PCDATA && wslice_eq(n0->pwcText, n0->ulLen, L"hi <x>")) {
        self->saw_item_text++;
    } else if (n0->dwType == XML_ELEMENT) {
        if (wslice_eq(n0->pwcText, n0->ulLen, L"cfg")) {
            n0->pNode = (PVOID)(uintptr_t)0xCAFE0001u;
        } else if (wslice_eq(n0->pwcText, n0->ulLen, L"ns:item")) {
            if (n0->ulNsPrefixLen == 2) {
                self->saw_item_elem++;
            }
            self->item_parent_seen = parent;
            n0->pNode = (PVOID)(uintptr_t)0xCAFE0002u;
            for (USHORT i = 1; i + 1 < c_recs; i += 2) {
                if (recs[i]->dwType == XML_ATTRIBUTE &&
                    wslice_eq(recs[i]->pwcText, recs[i]->ulLen, L"k") &&
                    recs[i + 1]->dwType == XML_PCDATA &&
                    wslice_eq(recs[i + 1]->pwcText, recs[i + 1]->ulLen, L"a&b")) {
                    self->saw_item_attr++;
                }
            }
            // Re-enter IXMLParser from inside guest CreateNode to verify no deadlock
            // and live line/column/buffer tracking.
            self->captured_line = src->lpVtbl->GetLineNumber(src);
            self->captured_col = src->lpVtbl->GetLinePosition(src);
            self->captured_abs = src->lpVtbl->GetAbsolutePosition(src);
            const WCHAR *lbuf = NULL;
            ULONG llen = 0, lstart = 0;
            if (src->lpVtbl->GetLineBuffer(src, &lbuf, &llen, &lstart) == S_OK && lbuf != NULL) {
                self->captured_line_len = llen;
            }
        } else if (wslice_eq(n0->pwcText, n0->ulLen, L"startup")) {
            for (USHORT i = 1; i + 1 < c_recs; i += 2) {
                if (recs[i]->dwType == XML_ATTRIBUTE &&
                    wslice_eq(recs[i]->pwcText, recs[i]->ulLen, L"version") &&
                    wslice_eq(recs[i + 1]->pwcText, recs[i + 1]->ulLen, L"v4.0")) {
                    self->saw_startup_ver++;
                }
            }
        } else if (wslice_eq(n0->pwcText, n0->ulLen, L"pause")) {
            if (self->suspend_on_pause && !self->suspended_once) {
                self->suspended_once = 1;
                src->lpVtbl->Suspend(src);
            }
        } else if (wslice_eq(n0->pwcText, n0->ulLen, L"after")) {
            self->saw_after_elem++;
        } else if (wslice_eq(n0->pwcText, n0->ulLen, L"stop")) {
            if (self->abort_on_stop) {
                src->lpVtbl->Abort(src, NULL);
            }
        } else if (wslice_eq(n0->pwcText, n0->ulLen, L"never")) {
            self->saw_never_elem++;
        }
    }
    return S_OK;
}

static const IXMLNodeFactoryVtbl73 kGuestFactoryVtbl = {
    gf_qi,
    gf_addref,
    gf_release,
    gf_notify,
    gf_begin_children,
    gf_end_children,
    gf_error,
    gf_create_node,
};

static void reset_factory_log(GuestFactory *f) {
    LONG refs = f->refs;
    memset(f, 0, sizeof(*f));
    f->lpVtbl = &kGuestFactoryVtbl;
    f->refs = refs;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    CHECK(shim != NULL && is_port_builtin(shim));

    get_xml_object_fn pGetXMLObject =
        (get_xml_object_fn)(void *)GetProcAddress(shim, "GetXMLObject");
    create_config_stream_fn pCreateConfigStream =
        (create_config_stream_fn)(void *)GetProcAddress(shim, "CreateConfigStream");
    CHECK(pGetXMLObject != NULL && pCreateConfigStream != NULL);

    // 1. Negative & unaligned GetXMLObject + QueryInterface + initial state.
    CHECK(pGetXMLObject(NULL) == E_POINTER);

    BYTE raw_out[16];
    memset(raw_out, 0x5a, sizeof(raw_out));
    IXMLParser73 **u_out = (IXMLParser73 **)(void *)(raw_out + 1);
    CHECK(pGetXMLObject(u_out) == S_OK);
    CHECK(raw_out[0] == 0x5a && raw_out[9] == 0x5a);
    IXMLParser73 *parser = NULL;
    memcpy(&parser, u_out, sizeof(parser));
    CHECK(parser != NULL);

    const GUID *accepted[4] = {
        &kIID_IUnknown, &kIID_IXMLNodeSource, &kIID_IXMLParser, &kIID_IXMLParser2
    };
    for (int i = 0; i < 4; ++i) {
        void *alias = NULL;
        CHECK(parser->lpVtbl->QueryInterface(parser, accepted[i], &alias) == S_OK);
        CHECK(alias == (void *)parser);
        CHECK(parser->lpVtbl->Release(parser) == 1);
    }
    void *bogus = (void *)(uintptr_t)0x1234;
    CHECK(parser->lpVtbl->QueryInterface(parser, &kIID_IStream, &bogus) == E_NOINTERFACE);
    CHECK(bogus == NULL);

    CHECK(parser->lpVtbl->GetFlags(parser) == 0);
    CHECK(parser->lpVtbl->GetLastError(parser) == S_OK);
    CHECK(parser->lpVtbl->GetParserState(parser) == XMLPARSER_IDLE);
    CHECK(parser->lpVtbl->GetErrorInfo(parser, NULL) == E_NOTIMPL);
    CHECK(parser->lpVtbl->Run(parser, -1) == E_FAIL);

    // 2. SetFactory / GetFactory + negative PushData / SetInput checks.
    GuestFactory gf;
    memset(&gf, 0, sizeof(gf));
    gf.lpVtbl = &kGuestFactoryVtbl;
    gf.refs = 1;

    CHECK(parser->lpVtbl->GetFactory(parser, NULL) == E_INVALIDARG);
    CHECK(parser->lpVtbl->SetFactory(parser, (IXMLNodeFactory73 *)(void *)&gf) == S_OK);
    CHECK(gf.refs == 2);

    BYTE gf_raw[16];
    memset(gf_raw, 0xaa, sizeof(gf_raw));
    IXMLNodeFactory73 **u_gf = (IXMLNodeFactory73 **)(void *)(gf_raw + 3);
    CHECK(parser->lpVtbl->GetFactory(parser, u_gf) == S_OK);
    CHECK(gf_raw[2] == 0xaa && gf_raw[11] == 0xaa);
    IXMLNodeFactory73 *got_gf = NULL;
    memcpy(&got_gf, u_gf, sizeof(got_gf));
    CHECK(got_gf == (IXMLNodeFactory73 *)(void *)&gf && gf.refs == 3);
    CHECK(got_gf->lpVtbl->Release(got_gf) == 2);

    CHECK(parser->lpVtbl->PushData(parser, NULL, 4, FALSE) == E_INVALIDARG);
    CHECK(parser->lpVtbl->SetInput(parser, NULL) == E_INVALIDARG);
    CHECK(parser->lpVtbl->SetInput(parser, &gf) == E_NOINTERFACE);

    // 3. Chunked PushData streaming XML parse + re-entrant line/pos/buffer queries.
    const char *xml =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n"
        "<!-- note -->\n"
        "<cfg xmlns:ns=\"urn:t\">\n"
        "  <ns:item k=\"a&amp;b\">hi &lt;x&gt;<![CDATA[<raw>]]></ns:item>\n"
        "  <empty f=\"1\"/>\n"
        "</cfg>";
    ULONG total_len = (ULONG)strlen(xml);
    ULONG split = 86;
    CHECK(parser->lpVtbl->PushData(parser, xml, split, FALSE) == S_OK);
    CHECK(parser->lpVtbl->Run(parser, -1) == HR_E_PENDING);
    CHECK(parser->lpVtbl->GetParserState(parser) == XMLPARSER_WAITING);

    CHECK(parser->lpVtbl->PushData(parser, xml + split, total_len - split, TRUE) == S_OK);
    CHECK(parser->lpVtbl->Run(parser, -1) == S_OK);
    CHECK(parser->lpVtbl->GetLastError(parser) == S_OK);

    CHECK(gf.saw_start_doc == 1);
    CHECK(gf.saw_end_prolog == 1);
    CHECK(gf.saw_xmldecl == 1);
    CHECK(gf.saw_comment == 1);
    CHECK(gf.saw_item_elem == 1);
    CHECK(gf.saw_item_attr == 1);
    CHECK(gf.saw_item_text == 1);
    CHECK(gf.saw_cdata == 1);
    CHECK(gf.saw_empty_end == 1);
    CHECK(gf.saw_cfg_end == 1);
    CHECK(gf.error_count == 0);
    CHECK(gf.item_parent_seen == (PVOID)(uintptr_t)0xCAFE0001u);
    CHECK(gf.item_node_seen_in_end == (PVOID)(uintptr_t)0xCAFE0002u);
    CHECK(gf.captured_line == 4 && gf.captured_col == 3 && gf.captured_abs > 50);
    CHECK(gf.captured_line_len >= 40);

    // 4. Reset releases factory; then parse local .config file via CreateConfigStream + SetInput.
    CHECK(parser->lpVtbl->Reset(parser) == S_OK);
    CHECK(gf.refs == 1);
    CHECK(parser->lpVtbl->GetParserState(parser) == XMLPARSER_IDLE);

    const WCHAR *cfg_path = L"C:\\zero_xml73_app.config";
    HANDLE f = CreateFileW(
        cfg_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    const unsigned char cfg_xml[] =
        "\xEF\xBB\xBF<configuration><startup version=\"v4.0\"/></configuration>";
    DWORD written = 0;
    BOOL wrote = WriteFile(f, cfg_xml, (DWORD)(sizeof(cfg_xml) - 1), &written, NULL);
    CHECK(CloseHandle(f));
    CHECK(wrote && written == (DWORD)(sizeof(cfg_xml) - 1));

    void *stream = NULL;
    CHECK(pCreateConfigStream(cfg_path, &stream) == S_OK && stream != NULL);
    reset_factory_log(&gf);
    CHECK(parser->lpVtbl->SetFactory(parser, (IXMLNodeFactory73 *)(void *)&gf) == S_OK);
    CHECK(parser->lpVtbl->SetInput(parser, stream) == S_OK);
    CHECK(parser->lpVtbl->Run(parser, -1) == S_OK);
    CHECK(gf.saw_startup_ver == 1 && gf.error_count == 0);
    ((com_release_fn)(*(void ***)stream)[2])(stream);
    CHECK(parser->lpVtbl->Reset(parser) == S_OK);
    CHECK(gf.refs == 1);
    CHECK(DeleteFileW(cfg_path));

    // 5. Re-entrant Suspend & Resume inside guest CreateNode.
    reset_factory_log(&gf);
    gf.suspend_on_pause = 1;
    CHECK(parser->lpVtbl->SetFactory(parser, (IXMLNodeFactory73 *)(void *)&gf) == S_OK);
    const char *doc_suspend = "<root><pause/><after/></root>";
    CHECK(parser->lpVtbl->PushData(parser, doc_suspend, (ULONG)strlen(doc_suspend), TRUE) == S_OK);
    CHECK(parser->lpVtbl->Run(parser, -1) == HR_E_PENDING);
    CHECK(parser->lpVtbl->GetParserState(parser) == XMLPARSER_SUSPENDED);
    CHECK(gf.saw_after_elem == 0);
    CHECK(parser->lpVtbl->Run(parser, -1) == S_OK);
    CHECK(gf.saw_after_elem == 1);

    // 6. Re-entrant Abort inside guest CreateNode.
    CHECK(parser->lpVtbl->Reset(parser) == S_OK);
    reset_factory_log(&gf);
    gf.abort_on_stop = 1;
    CHECK(parser->lpVtbl->SetFactory(parser, (IXMLNodeFactory73 *)(void *)&gf) == S_OK);
    const char *doc_abort = "<root><stop/><never/></root>";
    CHECK(parser->lpVtbl->PushData(parser, doc_abort, (ULONG)strlen(doc_abort), TRUE) == S_OK);
    CHECK(parser->lpVtbl->Run(parser, -1) == S_OK);
    CHECK(parser->lpVtbl->GetParserState(parser) == XMLPARSER_STOPPED);
    CHECK(parser->lpVtbl->Run(parser, -1) == HR_XML_E_STOPPED);
    CHECK(gf.saw_never_elem == 0);

    // 7. Malformed XML error paths (mismatched tag, unclosed tag, missing root, multiple roots).
    const char *bad_docs[4] = {
        "<root><child></root>",
        "<open>",
        "<!-- comment only -->",
        "<a/><b/>",
    };
    const HRESULT bad_hrs[4] = {
        HR_XML_E_MISMATCHEDTAG,
        HR_XML_E_UNCLOSEDTAG,
        HR_XML_E_MISSINGROOT,
        HR_XML_E_MULTIPLEROOTS,
    };
    for (int i = 0; i < 4; ++i) {
        CHECK(parser->lpVtbl->Reset(parser) == S_OK);
        reset_factory_log(&gf);
        CHECK(parser->lpVtbl->SetFactory(parser, (IXMLNodeFactory73 *)(void *)&gf) == S_OK);
        CHECK(parser->lpVtbl->PushData(parser, bad_docs[i], (ULONG)strlen(bad_docs[i]), TRUE) == S_OK);
        CHECK(parser->lpVtbl->Run(parser, -1) == bad_hrs[i]);
        CHECK(parser->lpVtbl->GetLastError(parser) == bad_hrs[i]);
        CHECK(parser->lpVtbl->GetParserState(parser) == XMLPARSER_ERROR);
        CHECK(gf.error_count == 1 && gf.last_err_cb == bad_hrs[i] && gf.saw_end_doc == 1);
    }

    CHECK(parser->lpVtbl->Release(parser) == 0);
    CHECK(gf.refs == 1);
    CHECK(FreeLibrary(shim));

    puts("PASS zero_xml73");
    return 0;
}
