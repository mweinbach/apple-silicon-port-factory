// Dynamic Win64 guest test for msxml3.dll anonymous ordinals #6, #7, #9, #10.
//
// Retail Win64 xpx64 SP1GDR msxml3.dll (with OMAP PDB) verified exports:
//   - #6  (anonymous, RVA 0x6e140 -> 0x83750):
//         HRESULT WINAPI GetDOMNodeFromHandle(IUnknown *pDoc, INT_PTR handle, IXMLDOMNode **ppNode)
//         handle == -1 -> NODE_DOCUMENT; handle == 0 -> documentElement (or NULL + S_OK);
//         in-memory opaque handle -> resolves pinned node or writes NULL + S_OK if deleted.
//   - #7  (anonymous, RVA 0x6e130 -> 0x85da0):
//         HRESULT WINAPI GetDOMNodeHandle(IXMLDOMNode *pNode, IXMLDOMNode *pRootElem, INT_PTR *pHandle)
//         document node -> -1; node matching pRootElem -> 0; otherwise non-zero opaque handle
//         with an internal node refcount pin released by #9.
//   - #9  (anonymous, RVA 0x6e150 -> 0x838e0):
//         HRESULT WINAPI ReleaseDOMNodeHandle(IUnknown *pDoc, INT_PTR handle)
//         no-op for sentinels -1 and 0; releases handle pin for opaque handles; returns S_OK.
//   - #10 (anonymous, RVA 0x6e310):
//         HRESULT WINAPI SetDOMFlags(IUnknown *pDoc, DWORD dwFlags)
//         stores Document::m_dwDOMFlags (+0x1c8) and returns S_OK; bit 0 (0x1) controls
//         whether inserting a 2nd root element (or fragment causing >1 root element) under
//         NODE_DOCUMENT is permitted or fails with XML_E_INVALIDATROOTLEVEL (0xC00CE555).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define G_CLSCTX_INPROC_SERVER      1u
#define G_COINIT_APARTMENTTHREADED  2u

#define G_VT_BSTR                   8u
#define G_VT_UNKNOWN                13u

#define G_VARIANT_TRUE              ((SHORT)-1)
#define G_VARIANT_FALSE             ((SHORT)0)

#define G_NODE_ELEMENT              1
#define G_NODE_TEXT                 3
#define G_NODE_COMMENT              8
#define G_NODE_DOCUMENT             9

#define HR_XML_E_INVALIDATROOTLEVEL ((HRESULT)0xC00CE555L)

typedef struct G_VARIANT {
    WORD     vt;
    WORD     wReserved1;
    WORD     wReserved2;
    WORD     wReserved3;
    uint64_t data0;
    uint64_t data1;
} G_VARIANT;

_Static_assert(sizeof(G_VARIANT) == 24, "Win64 VARIANT must be 24 bytes");
_Static_assert(offsetof(G_VARIANT, data0) == 8, "Win64 VARIANT payload at +8");

typedef struct IUnknown661        IUnknown661;
typedef struct IClassFactory661   IClassFactory661;
typedef struct IXMLDOMNode661     IXMLDOMNode661;
typedef struct IXMLDOMNodeList661 IXMLDOMNodeList661;
typedef struct IXMLDOMDocument661 IXMLDOMDocument661;

typedef struct IUnknown661Vtbl {
    HRESULT (WINAPI *QueryInterface)(IUnknown661 *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(IUnknown661 *);
    ULONG   (WINAPI *Release)(IUnknown661 *);
} IUnknown661Vtbl;

struct IUnknown661 {
    const IUnknown661Vtbl *lpVtbl;
};

typedef struct IClassFactory661Vtbl {
    HRESULT (WINAPI *QueryInterface)(IClassFactory661 *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(IClassFactory661 *);
    ULONG   (WINAPI *Release)(IClassFactory661 *);
    HRESULT (WINAPI *CreateInstance)(IClassFactory661 *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(IClassFactory661 *, BOOL);
} IClassFactory661Vtbl;

struct IClassFactory661 {
    const IClassFactory661Vtbl *lpVtbl;
};

typedef struct IXMLDOMNodeList661Vtbl {
    HRESULT (WINAPI *QueryInterface)(IXMLDOMNodeList661 *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(IXMLDOMNodeList661 *);
    ULONG   (WINAPI *Release)(IXMLDOMNodeList661 *);
    HRESULT (WINAPI *GetTypeInfoCount)(IXMLDOMNodeList661 *, UINT *);
    HRESULT (WINAPI *GetTypeInfo)(IXMLDOMNodeList661 *, UINT, DWORD, void **);
    HRESULT (WINAPI *GetIDsOfNames)(IXMLDOMNodeList661 *, const GUID *, WCHAR **, UINT, DWORD, LONG *);
    HRESULT (WINAPI *Invoke)(IXMLDOMNodeList661 *, LONG, const GUID *, DWORD, WORD, void *, void *, void *, UINT *);
    HRESULT (WINAPI *get_item)(IXMLDOMNodeList661 *, LONG, IXMLDOMNode661 **);
    HRESULT (WINAPI *get_length)(IXMLDOMNodeList661 *, LONG *);
} IXMLDOMNodeList661Vtbl;

struct IXMLDOMNodeList661 {
    const IXMLDOMNodeList661Vtbl *lpVtbl;
};

_Static_assert(offsetof(IXMLDOMNodeList661Vtbl, get_item) == 7u * sizeof(void *), "IXMLDOMNodeList::get_item slot 7");
_Static_assert(offsetof(IXMLDOMNodeList661Vtbl, get_length) == 8u * sizeof(void *), "IXMLDOMNodeList::get_length slot 8");

#define IXMLDOMNODE_VTBL_FIELDS(SELF)                                                                       \
    HRESULT (WINAPI *QueryInterface)(SELF *, const GUID *, void **);                                        \
    ULONG   (WINAPI *AddRef)(SELF *);                                                                       \
    ULONG   (WINAPI *Release)(SELF *);                                                                      \
    HRESULT (WINAPI *GetTypeInfoCount)(SELF *, UINT *);                                                     \
    HRESULT (WINAPI *GetTypeInfo)(SELF *, UINT, DWORD, void **);                                            \
    HRESULT (WINAPI *GetIDsOfNames)(SELF *, const GUID *, WCHAR **, UINT, DWORD, LONG *);                   \
    HRESULT (WINAPI *Invoke)(SELF *, LONG, const GUID *, DWORD, WORD, void *, void *, void *, UINT *);      \
    HRESULT (WINAPI *get_nodeName)(SELF *, WCHAR **);                                                       \
    HRESULT (WINAPI *get_nodeValue)(SELF *, G_VARIANT *);                                                   \
    HRESULT (WINAPI *put_nodeValue)(SELF *, G_VARIANT);                                                     \
    HRESULT (WINAPI *get_nodeType)(SELF *, LONG *);                                                         \
    HRESULT (WINAPI *get_parentNode)(SELF *, IXMLDOMNode661 **);                                            \
    HRESULT (WINAPI *get_childNodes)(SELF *, IXMLDOMNodeList661 **);                                        \
    HRESULT (WINAPI *get_firstChild)(SELF *, IXMLDOMNode661 **);                                            \
    HRESULT (WINAPI *get_lastChild)(SELF *, IXMLDOMNode661 **);                                             \
    HRESULT (WINAPI *get_previousSibling)(SELF *, IXMLDOMNode661 **);                                       \
    HRESULT (WINAPI *get_nextSibling)(SELF *, IXMLDOMNode661 **);                                           \
    HRESULT (WINAPI *get_attributes)(SELF *, void **);                                                      \
    HRESULT (WINAPI *insertBefore)(SELF *, IXMLDOMNode661 *, G_VARIANT, IXMLDOMNode661 **);                 \
    HRESULT (WINAPI *replaceChild)(SELF *, IXMLDOMNode661 *, IXMLDOMNode661 *, IXMLDOMNode661 **);          \
    HRESULT (WINAPI *removeChild)(SELF *, IXMLDOMNode661 *, IXMLDOMNode661 **);                             \
    HRESULT (WINAPI *appendChild)(SELF *, IXMLDOMNode661 *, IXMLDOMNode661 **);                             \
    HRESULT (WINAPI *hasChildNodes)(SELF *, SHORT *);                                                       \
    HRESULT (WINAPI *get_ownerDocument)(SELF *, IXMLDOMDocument661 **);                                     \
    HRESULT (WINAPI *cloneNode)(SELF *, SHORT, IXMLDOMNode661 **);                                          \
    HRESULT (WINAPI *get_nodeTypeString)(SELF *, WCHAR **);                                                 \
    HRESULT (WINAPI *get_text)(SELF *, WCHAR **);                                                           \
    HRESULT (WINAPI *put_text)(SELF *, WCHAR *);                                                            \
    HRESULT (WINAPI *get_specified)(SELF *, SHORT *);                                                       \
    HRESULT (WINAPI *get_definition)(SELF *, IXMLDOMNode661 **);                                            \
    HRESULT (WINAPI *get_nodeTypedValue)(SELF *, G_VARIANT *);                                              \
    HRESULT (WINAPI *put_nodeTypedValue)(SELF *, G_VARIANT);                                                \
    HRESULT (WINAPI *get_dataType)(SELF *, G_VARIANT *);                                                    \
    HRESULT (WINAPI *put_dataType)(SELF *, WCHAR *);                                                        \
    HRESULT (WINAPI *get_xml)(SELF *, WCHAR **);                                                            \
    HRESULT (WINAPI *transformNode)(SELF *, IXMLDOMNode661 *, WCHAR **);                                    \
    HRESULT (WINAPI *selectNodes)(SELF *, WCHAR *, IXMLDOMNodeList661 **);                                  \
    HRESULT (WINAPI *selectSingleNode)(SELF *, WCHAR *, IXMLDOMNode661 **);                                 \
    HRESULT (WINAPI *get_parsed)(SELF *, SHORT *);                                                          \
    HRESULT (WINAPI *get_namespaceURI)(SELF *, WCHAR **);                                                   \
    HRESULT (WINAPI *get_prefix)(SELF *, WCHAR **);                                                         \
    HRESULT (WINAPI *get_baseName)(SELF *, WCHAR **);                                                       \
    HRESULT (WINAPI *transformNodeToObject)(SELF *, IXMLDOMNode661 *, G_VARIANT)

typedef struct IXMLDOMNode661Vtbl {
    IXMLDOMNODE_VTBL_FIELDS(IXMLDOMNode661);
} IXMLDOMNode661Vtbl;

struct IXMLDOMNode661 {
    const IXMLDOMNode661Vtbl *lpVtbl;
};

typedef struct IXMLDOMDocument661Vtbl {
    IXMLDOMNODE_VTBL_FIELDS(IXMLDOMDocument661);
    HRESULT (WINAPI *get_doctype)(IXMLDOMDocument661 *, IXMLDOMNode661 **);
    HRESULT (WINAPI *get_implementation)(IXMLDOMDocument661 *, void **);
    HRESULT (WINAPI *get_documentElement)(IXMLDOMDocument661 *, IXMLDOMNode661 **);
    HRESULT (WINAPI *putref_documentElement)(IXMLDOMDocument661 *, IXMLDOMNode661 *);
    HRESULT (WINAPI *createElement)(IXMLDOMDocument661 *, WCHAR *, IXMLDOMNode661 **);
    HRESULT (WINAPI *createDocumentFragment)(IXMLDOMDocument661 *, IXMLDOMNode661 **);
    HRESULT (WINAPI *createTextNode)(IXMLDOMDocument661 *, WCHAR *, IXMLDOMNode661 **);
    HRESULT (WINAPI *createComment)(IXMLDOMDocument661 *, WCHAR *, IXMLDOMNode661 **);
    HRESULT (WINAPI *createCDATASection)(IXMLDOMDocument661 *, WCHAR *, IXMLDOMNode661 **);
    HRESULT (WINAPI *createProcessingInstruction)(IXMLDOMDocument661 *, WCHAR *, WCHAR *, IXMLDOMNode661 **);
    HRESULT (WINAPI *createAttribute)(IXMLDOMDocument661 *, WCHAR *, IXMLDOMNode661 **);
    HRESULT (WINAPI *createEntityReference)(IXMLDOMDocument661 *, WCHAR *, IXMLDOMNode661 **);
    HRESULT (WINAPI *getElementsByTagName)(IXMLDOMDocument661 *, WCHAR *, IXMLDOMNodeList661 **);
    HRESULT (WINAPI *createNode)(IXMLDOMDocument661 *, G_VARIANT, WCHAR *, WCHAR *, IXMLDOMNode661 **);
    HRESULT (WINAPI *nodeFromID)(IXMLDOMDocument661 *, WCHAR *, IXMLDOMNode661 **);
    HRESULT (WINAPI *load)(IXMLDOMDocument661 *, G_VARIANT, SHORT *);
    HRESULT (WINAPI *get_readyState)(IXMLDOMDocument661 *, LONG *);
    HRESULT (WINAPI *get_parseError)(IXMLDOMDocument661 *, void **);
    HRESULT (WINAPI *get_url)(IXMLDOMDocument661 *, WCHAR **);
    HRESULT (WINAPI *get_async)(IXMLDOMDocument661 *, SHORT *);
    HRESULT (WINAPI *put_async)(IXMLDOMDocument661 *, SHORT);
    HRESULT (WINAPI *abort)(IXMLDOMDocument661 *);
    HRESULT (WINAPI *loadXML)(IXMLDOMDocument661 *, WCHAR *, SHORT *);
} IXMLDOMDocument661Vtbl;

struct IXMLDOMDocument661 {
    const IXMLDOMDocument661Vtbl *lpVtbl;
};

_Static_assert(offsetof(IXMLDOMNode661Vtbl, get_nodeName) == 7u * sizeof(void *), "get_nodeName slot 7");
_Static_assert(offsetof(IXMLDOMNode661Vtbl, get_nodeType) == 10u * sizeof(void *), "get_nodeType slot 10");
_Static_assert(offsetof(IXMLDOMNode661Vtbl, insertBefore) == 18u * sizeof(void *), "insertBefore slot 18");
_Static_assert(offsetof(IXMLDOMNode661Vtbl, removeChild) == 20u * sizeof(void *), "removeChild slot 20");
_Static_assert(offsetof(IXMLDOMNode661Vtbl, appendChild) == 21u * sizeof(void *), "appendChild slot 21");
_Static_assert(offsetof(IXMLDOMNode661Vtbl, get_text) == 26u * sizeof(void *), "get_text slot 26");
_Static_assert(offsetof(IXMLDOMNode661Vtbl, selectSingleNode) == 37u * sizeof(void *), "selectSingleNode slot 37");
_Static_assert(offsetof(IXMLDOMDocument661Vtbl, get_documentElement) == 45u * sizeof(void *), "get_documentElement slot 45");
_Static_assert(offsetof(IXMLDOMDocument661Vtbl, createElement) == 47u * sizeof(void *), "createElement slot 47");
_Static_assert(offsetof(IXMLDOMDocument661Vtbl, createDocumentFragment) == 48u * sizeof(void *), "createDocumentFragment slot 48");
_Static_assert(offsetof(IXMLDOMDocument661Vtbl, createComment) == 50u * sizeof(void *), "createComment slot 50");
_Static_assert(offsetof(IXMLDOMDocument661Vtbl, load) == 58u * sizeof(void *), "load slot 58");
_Static_assert(offsetof(IXMLDOMDocument661Vtbl, put_async) == 63u * sizeof(void *), "put_async slot 63");
_Static_assert(offsetof(IXMLDOMDocument661Vtbl, loadXML) == 65u * sizeof(void *), "loadXML slot 65");

/* Target msxml3.dll anonymous ordinals (#6, #7, #9, #10). */
typedef HRESULT (WINAPI *fn_ord6_GetDOMNodeFromHandle)(void *pDoc, INT_PTR handle, IXMLDOMNode661 **ppNode);
typedef HRESULT (WINAPI *fn_ord7_GetDOMNodeHandle)(void *pNode, void *pRootElem, INT_PTR *pHandle);
typedef HRESULT (WINAPI *fn_ord9_ReleaseDOMNodeHandle)(void *pDoc, INT_PTR handle);
typedef HRESULT (WINAPI *fn_ord10_SetDOMFlags)(void *pDoc, DWORD dwFlags);

/* Standard COM & OLEAUT exports loaded dynamically. */
typedef HRESULT (WINAPI *fn_DllGetClassObject)(const GUID *rclsid, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *pvReserved, DWORD dwCoInit);
typedef void    (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoCreateInstance)(
    const GUID *rclsid, void *pUnkOuter, DWORD dwClsContext, const GUID *riid, void **ppv
);
typedef WCHAR * (WINAPI *fn_SysAllocString)(const WCHAR *psz);
typedef void    (WINAPI *fn_SysFreeString)(WCHAR *bstr);

static const GUID kCLSID_DOMDocument30 =
    {0xf5078f32u, 0xc551u, 0x11d3u, {0x89, 0xb9, 0x00, 0x00, 0xf8, 0x1f, 0xe2, 0x21}};
static const GUID kIID_IUnknown =
    {0x00000000u, 0x0000u, 0x0000u, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IClassFactory =
    {0x00000001u, 0x0000u, 0x0000u, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IXMLDOMDocument =
    {0x2933bf81u, 0x7b36u, 0x11d2u, {0xb2, 0x0e, 0x00, 0xc0, 0x4f, 0x98, 0x3e, 0x60}};

static fn_SysAllocString g_SysAllocString = NULL;
static fn_SysFreeString  g_SysFreeString  = NULL;

/* Minimal foreign guest IUnknown for negative validation tests. */
typedef struct GuestUnknown {
    const IUnknown661Vtbl *lpVtbl;
    LONG refs;
} GuestUnknown;

static HRESULT WINAPI guest_unk_qi(IUnknown661 *iface, const GUID *riid, void **ppv) {
    GuestUnknown *self = (GuestUnknown *)(void *)iface;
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

static ULONG WINAPI guest_unk_addref(IUnknown661 *iface) {
    GuestUnknown *self = (GuestUnknown *)(void *)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI guest_unk_release(IUnknown661 *iface) {
    GuestUnknown *self = (GuestUnknown *)(void *)iface;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static const IUnknown661Vtbl kGuestUnknownVtbl = {
    guest_unk_qi,
    guest_unk_addref,
    guest_unk_release,
};

static WCHAR *make_bstr(const WCHAR *lit) {
    return g_SysAllocString(lit);
}

static int check_node_identity(
    IXMLDOMNode661 *node,
    LONG expected_type,
    const WCHAR *expected_name,
    const WCHAR *expected_text
) {
    CHECK(node != NULL);
    LONG ntype = -1;
    CHECK(node->lpVtbl->get_nodeType(node, &ntype) == S_OK);
    CHECK(ntype == expected_type);

    if (expected_name != NULL) {
        WCHAR *name = NULL;
        CHECK(node->lpVtbl->get_nodeName(node, &name) == S_OK && name != NULL);
        CHECK(wcscmp(name, expected_name) == 0);
        g_SysFreeString(name);
    }
    if (expected_text != NULL) {
        WCHAR *text = NULL;
        CHECK(node->lpVtbl->get_text(node, &text) == S_OK && text != NULL);
        CHECK(wcscmp(text, expected_text) == 0);
        g_SysFreeString(text);
    }
    return 0;
}

static int create_elem(IXMLDOMDocument661 *doc, const WCHAR *tag, IXMLDOMNode661 **out) {
    WCHAR *btag = make_bstr(tag);
    CHECK(btag != NULL);
    HRESULT hr = doc->lpVtbl->createElement(doc, btag, out);
    g_SysFreeString(btag);
    CHECK(hr == S_OK && *out != NULL);
    return 0;
}

static int select_one(IXMLDOMDocument661 *doc, const WCHAR *xpath, IXMLDOMNode661 **out) {
    WCHAR *bxp = make_bstr(xpath);
    CHECK(bxp != NULL);
    HRESULT hr = doc->lpVtbl->selectSingleNode(doc, bxp, out);
    g_SysFreeString(bxp);
    CHECK(hr == S_OK && *out != NULL);
    return 0;
}

static int load_xml_str(IXMLDOMDocument661 *doc, const WCHAR *xml) {
    WCHAR *bxml = make_bstr(xml);
    CHECK(bxml != NULL);
    SHORT ok = G_VARIANT_FALSE;
    HRESULT hr = doc->lpVtbl->loadXML(doc, bxml, &ok);
    g_SysFreeString(bxml);
    CHECK(hr == S_OK && ok == G_VARIANT_TRUE);
    return 0;
}

static G_VARIANT make_var_unknown(void *punk) {
    G_VARIANT v;
    memset(&v, 0, sizeof(v));
    v.vt = G_VT_UNKNOWN;
    v.data0 = (uint64_t)(uintptr_t)punk;
    return v;
}

static G_VARIANT make_var_bstr(WCHAR *bstr) {
    G_VARIANT v;
    memset(&v, 0, sizeof(v));
    v.vt = G_VT_BSTR;
    v.data0 = (uint64_t)(uintptr_t)bstr;
    return v;
}

static int count_element_children(IXMLDOMDocument661 *doc, LONG *out_count) {
    IXMLDOMNodeList661 *list = NULL;
    CHECK(doc->lpVtbl->get_childNodes(doc, &list) == S_OK && list != NULL);
    LONG len = 0;
    CHECK(list->lpVtbl->get_length(list, &len) == S_OK && len >= 0);
    LONG elems = 0;
    for (LONG i = 0; i < len; ++i) {
        IXMLDOMNode661 *item = NULL;
        CHECK(list->lpVtbl->get_item(list, i, &item) == S_OK && item != NULL);
        LONG t = 0;
        CHECK(item->lpVtbl->get_nodeType(item, &t) == S_OK);
        if (t == G_NODE_ELEMENT) {
            elems++;
        }
        item->lpVtbl->Release(item);
    }
    list->lpVtbl->Release(list);
    *out_count = elems;
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE msxml3 = LoadLibraryW(L"msxml3.dll");
    HMODULE ole32  = LoadLibraryW(L"ole32.dll");
    HMODULE oleaut = LoadLibraryW(L"oleaut32.dll");
    CHECK(msxml3 != NULL && ole32 != NULL && oleaut != NULL);
    CHECK(is_port_builtin(msxml3));

    /* 1. Resolve anonymous ordinals #6, #7, #9, #10 via MAKEINTRESOURCEA;
          verify no public names or synthetic "#N" names exist. */
    fn_ord6_GetDOMNodeFromHandle pFromHandle =
        (fn_ord6_GetDOMNodeFromHandle)(void *)GetProcAddress(msxml3, MAKEINTRESOURCEA(6));
    fn_ord7_GetDOMNodeHandle pGetHandle =
        (fn_ord7_GetDOMNodeHandle)(void *)GetProcAddress(msxml3, MAKEINTRESOURCEA(7));
    fn_ord9_ReleaseDOMNodeHandle pReleaseHandle =
        (fn_ord9_ReleaseDOMNodeHandle)(void *)GetProcAddress(msxml3, MAKEINTRESOURCEA(9));
    fn_ord10_SetDOMFlags pSetDOMFlags =
        (fn_ord10_SetDOMFlags)(void *)GetProcAddress(msxml3, MAKEINTRESOURCEA(10));
    CHECK(pFromHandle != NULL && pGetHandle != NULL && pReleaseHandle != NULL && pSetDOMFlags != NULL);
    CHECK((void *)pFromHandle != (void *)pGetHandle);
    CHECK((void *)pFromHandle != (void *)pReleaseHandle);
    CHECK((void *)pFromHandle != (void *)pSetDOMFlags);
    CHECK((void *)pGetHandle != (void *)pReleaseHandle);
    CHECK((void *)pGetHandle != (void *)pSetDOMFlags);
    CHECK((void *)pReleaseHandle != (void *)pSetDOMFlags);

    CHECK(GetProcAddress(msxml3, "GetDOMNodeFromHandle") == NULL);
    CHECK(GetProcAddress(msxml3, "GetDOMNodeHandle") == NULL);
    CHECK(GetProcAddress(msxml3, "ReleaseDOMNodeHandle") == NULL);
    CHECK(GetProcAddress(msxml3, "SetDOMFlags") == NULL);
    CHECK(GetProcAddress(msxml3, "#6") == NULL);
    CHECK(GetProcAddress(msxml3, "#7") == NULL);
    CHECK(GetProcAddress(msxml3, "#9") == NULL);
    CHECK(GetProcAddress(msxml3, "#10") == NULL);

    fn_DllGetClassObject pDllGetClassObject =
        (fn_DllGetClassObject)(void *)GetProcAddress(msxml3, "DllGetClassObject");
    fn_CoInitializeEx pCoInitializeEx =
        (fn_CoInitializeEx)(void *)GetProcAddress(ole32, "CoInitializeEx");
    fn_CoUninitialize pCoUninitialize =
        (fn_CoUninitialize)(void *)GetProcAddress(ole32, "CoUninitialize");
    fn_CoCreateInstance pCoCreateInstance =
        (fn_CoCreateInstance)(void *)GetProcAddress(ole32, "CoCreateInstance");
    g_SysAllocString = (fn_SysAllocString)(void *)GetProcAddress(oleaut, "SysAllocString");
    g_SysFreeString  = (fn_SysFreeString)(void *)GetProcAddress(oleaut, "SysFreeString");
    CHECK(pDllGetClassObject && pCoInitializeEx && pCoUninitialize && pCoCreateInstance);
    CHECK(g_SysAllocString && g_SysFreeString);

    /* 2. COM DOM creation (CoCreateInstance + DllGetClassObject) and empty-doc #6/#7/#9 checks. */
    HRESULT co_hr = pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED);
    CHECK(co_hr == S_OK || co_hr == S_FALSE);

    IXMLDOMDocument661 *doc1 = NULL;
    CHECK(pCoCreateInstance(
              &kCLSID_DOMDocument30,
              NULL,
              G_CLSCTX_INPROC_SERVER,
              &kIID_IXMLDOMDocument,
              (void **)&doc1) == S_OK &&
          doc1 != NULL);

    IClassFactory661 *cf = NULL;
    CHECK(pDllGetClassObject(&kCLSID_DOMDocument30, &kIID_IClassFactory, (void **)&cf) == S_OK &&
          cf != NULL);
    IXMLDOMDocument661 *doc2 = NULL;
    CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &kIID_IXMLDOMDocument, (void **)&doc2) == S_OK &&
          doc2 != NULL);
    cf->lpVtbl->Release(cf);
    cf = NULL;

    /* Empty document: #7(doc1) == -1; #6(doc1, -1) -> NODE_DOCUMENT; #6(doc1, 0) -> NULL + S_OK. */
    INT_PTR h_empty_doc = 0x1234;
    CHECK(pGetHandle(doc1, NULL, &h_empty_doc) == S_OK && h_empty_doc == -1);

    IXMLDOMNode661 *resolved = NULL;
    CHECK(pFromHandle(doc1, -1, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_DOCUMENT, L"#document", NULL) == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    resolved = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(pFromHandle(doc1, 0, &resolved) == S_OK && resolved == NULL);

    CHECK(pReleaseHandle(doc1, -1) == S_OK);
    CHECK(pReleaseHandle(doc1, 0) == S_OK);

    /* 3. Real XML file load via IXMLDOMDocument::load and full #6/#7/#9 round-trip. */
    const WCHAR *xml_path = L"C:\\zero_xml661_doc.xml";
    HANDLE f = CreateFileW(
        xml_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    const char file_xml[] =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<catalog id=\"main\"><!-- hdr -->"
        "<entry code=\"a1\">Alpha</entry>"
        "<entry code=\"b2\"><nested>Beta</nested></entry>"
        "</catalog>";
    DWORD written = 0;
    BOOL wrote = WriteFile(f, file_xml, (DWORD)(sizeof(file_xml) - 1), &written, NULL);
    CHECK(CloseHandle(f));
    CHECK(wrote && written == (DWORD)(sizeof(file_xml) - 1));

    CHECK(doc1->lpVtbl->put_async(doc1, G_VARIANT_FALSE) == S_OK);
    WCHAR *bpath = make_bstr(xml_path);
    CHECK(bpath != NULL);
    SHORT loaded = G_VARIANT_FALSE;
    HRESULT load_hr = doc1->lpVtbl->load(doc1, make_var_bstr(bpath), &loaded);
    g_SysFreeString(bpath);
    CHECK(DeleteFileW(xml_path));
    CHECK(load_hr == S_OK && loaded == G_VARIANT_TRUE);

    IXMLDOMNode661 *root = NULL;
    CHECK(doc1->lpVtbl->get_documentElement(doc1, &root) == S_OK && root != NULL);
    CHECK(check_node_identity(root, G_NODE_ELEMENT, L"catalog", NULL) == 0);

    IXMLDOMNode661 *root_alias = NULL;
    CHECK(select_one(doc1, L"/catalog", &root_alias) == 0);
    CHECK(check_node_identity(root_alias, G_NODE_ELEMENT, L"catalog", NULL) == 0);

    IUnknown661 *doc1_unk = NULL;
    CHECK(doc1->lpVtbl->QueryInterface(doc1, &kIID_IUnknown, (void **)&doc1_unk) == S_OK &&
          doc1_unk != NULL);

    /* Sentinel -1 (document node beats pRootElem) and sentinel 0 (matches underlying root node). */
    INT_PTR h_doc = 0;
    CHECK(pGetHandle(doc1, NULL, &h_doc) == S_OK && h_doc == -1);
    h_doc = 0;
    CHECK(pGetHandle(doc1, root, &h_doc) == S_OK && h_doc == -1);

    INT_PTR h_root0 = 99;
    CHECK(pGetHandle(root, root, &h_root0) == S_OK && h_root0 == 0);
    INT_PTR h_root_alias0 = 99;
    CHECK(pGetHandle(root_alias, root, &h_root_alias0) == S_OK && h_root_alias0 == 0);

    /* Resolve 0 via both IXMLDOMDocument* and IUnknown*. */
    CHECK(pFromHandle(doc1, 0, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"catalog", NULL) == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    CHECK(pFromHandle(doc1_unk, 0, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"catalog", NULL) == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    CHECK(pReleaseHandle(doc1_unk, 0) == S_OK);
    CHECK(pFromHandle(doc1, 0, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"catalog", NULL) == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    /* pRootElem == NULL on root element yields an opaque pinned handle (!= 0 && != -1). */
    INT_PTR h_root_opaque = 0;
    CHECK(pGetHandle(root, NULL, &h_root_opaque) == S_OK);
    CHECK(h_root_opaque != 0 && h_root_opaque != -1);
    CHECK(pFromHandle(doc1, h_root_opaque, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"catalog", NULL) == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;
    CHECK(pReleaseHandle(doc1, h_root_opaque) == S_OK);

    /* Opaque handles for comment, element, text, and nested element nodes. */
    IXMLDOMNode661 *comment = NULL;
    CHECK(root->lpVtbl->get_firstChild(root, &comment) == S_OK && comment != NULL);
    CHECK(check_node_identity(comment, G_NODE_COMMENT, L"#comment", L" hdr ") == 0);

    IXMLDOMNode661 *entry1 = NULL;
    CHECK(select_one(doc1, L"/catalog/entry[@code='a1']", &entry1) == 0);
    CHECK(check_node_identity(entry1, G_NODE_ELEMENT, L"entry", L"Alpha") == 0);

    IXMLDOMNode661 *text1 = NULL;
    CHECK(entry1->lpVtbl->get_firstChild(entry1, &text1) == S_OK && text1 != NULL);
    CHECK(check_node_identity(text1, G_NODE_TEXT, L"#text", L"Alpha") == 0);

    IXMLDOMNode661 *nested = NULL;
    CHECK(select_one(doc1, L"/catalog/entry[@code='b2']/nested", &nested) == 0);
    CHECK(check_node_identity(nested, G_NODE_ELEMENT, L"nested", L"Beta") == 0);

    /* Matching pRootElem == entry1 yields 0 for entry1, opaque for root. */
    INT_PTR h_self_match = 77;
    CHECK(pGetHandle(entry1, entry1, &h_self_match) == S_OK && h_self_match == 0);
    INT_PTR h_root_vs_entry = 0;
    CHECK(pGetHandle(root, entry1, &h_root_vs_entry) == S_OK);
    CHECK(h_root_vs_entry != 0 && h_root_vs_entry != -1);
    CHECK(pFromHandle(doc1, h_root_vs_entry, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"catalog", NULL) == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;
    CHECK(pReleaseHandle(doc1, h_root_vs_entry) == S_OK);

    INT_PTR h_comment = 0, h_entry1 = 0, h_text1 = 0, h_nested = 0, h_nested_pin2 = 0;
    CHECK(pGetHandle(comment, root, &h_comment) == S_OK);
    CHECK(pGetHandle(entry1, root, &h_entry1) == S_OK);
    CHECK(pGetHandle(text1, root, &h_text1) == S_OK);
    CHECK(pGetHandle(nested, root, &h_nested) == S_OK);
    CHECK(pGetHandle(nested, root, &h_nested_pin2) == S_OK);

    CHECK(h_comment != 0 && h_comment != -1);
    CHECK(h_entry1 != 0 && h_entry1 != -1);
    CHECK(h_text1 != 0 && h_text1 != -1);
    CHECK(h_nested != 0 && h_nested != -1);
    CHECK(h_nested_pin2 != 0 && h_nested_pin2 != -1);
    CHECK(h_comment != h_entry1 && h_comment != h_text1 && h_comment != h_nested);
    CHECK(h_entry1 != h_text1 && h_entry1 != h_nested && h_text1 != h_nested);

    /* Unaligned output pointers for #7 and #6 with surrounding guard bytes intact. */
    BYTE raw_handle[16];
    memset(raw_handle, 0x5a, sizeof(raw_handle));
    INT_PTR *u_handle = (INT_PTR *)(void *)(raw_handle + 1);
    CHECK(pGetHandle(entry1, root, u_handle) == S_OK);
    CHECK(raw_handle[0] == 0x5a && raw_handle[9] == 0x5a);
    INT_PTR h_unaligned = 0;
    memcpy(&h_unaligned, u_handle, sizeof(h_unaligned));
    CHECK(h_unaligned != 0 && h_unaligned != -1);

    BYTE raw_node[16];
    memset(raw_node, 0xa5, sizeof(raw_node));
    IXMLDOMNode661 **u_node = (IXMLDOMNode661 **)(void *)(raw_node + 3);
    CHECK(pFromHandle(doc1, h_unaligned, u_node) == S_OK);
    CHECK(raw_node[2] == 0xa5 && raw_node[11] == 0xa5);
    memcpy(&resolved, u_node, sizeof(resolved));
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"entry", L"Alpha") == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;
    CHECK(pReleaseHandle(doc1, h_unaligned) == S_OK);

    /* Drop local COM wrappers; handles from #7 still resolve until paired #9 releases. */
    comment->lpVtbl->Release(comment);
    comment = NULL;
    entry1->lpVtbl->Release(entry1);
    entry1 = NULL;
    text1->lpVtbl->Release(text1);
    text1 = NULL;
    nested->lpVtbl->Release(nested);
    nested = NULL;

    CHECK(pFromHandle(doc1, h_comment, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_COMMENT, L"#comment", L" hdr ") == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    CHECK(pFromHandle(doc1, h_entry1, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"entry", L"Alpha") == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    CHECK(pFromHandle(doc1, h_text1, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_TEXT, L"#text", L"Alpha") == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    CHECK(pFromHandle(doc1, h_nested, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"nested", L"Beta") == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    /* Release one nested pin; second pin must remain valid until released. */
    CHECK(pReleaseHandle(doc1, h_nested) == S_OK);
    CHECK(pFromHandle(doc1, h_nested_pin2, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"nested", L"Beta") == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    CHECK(pReleaseHandle(doc1, h_nested_pin2) == S_OK);
    CHECK(pReleaseHandle(doc1, h_text1) == S_OK);
    CHECK(pReleaseHandle(doc1, h_entry1) == S_OK);
    CHECK(pReleaseHandle(doc1, h_comment) == S_OK);

    /* 4. Negative / invalid-object failure checks on #6, #7, #9, #10. */
    GuestUnknown guest_unk;
    guest_unk.lpVtbl = &kGuestUnknownVtbl;
    guest_unk.refs = 1;

    INT_PTR h_bad = 0;
    resolved = NULL;
    CHECK(FAILED(pFromHandle(NULL, 0, &resolved)) && resolved == NULL);
    CHECK(FAILED(pFromHandle(doc1, 0, NULL)));
    resolved = NULL;
    CHECK(FAILED(pFromHandle(root, 0, &resolved)) && resolved == NULL);
    resolved = NULL;
    CHECK(FAILED(pFromHandle(&guest_unk, 0, &resolved)) && resolved == NULL);

    CHECK(FAILED(pGetHandle(NULL, NULL, &h_bad)));
    CHECK(FAILED(pGetHandle(root, NULL, NULL)));
    CHECK(FAILED(pGetHandle(&guest_unk, NULL, &h_bad)));

    CHECK(FAILED(pReleaseHandle(NULL, 0)));
    CHECK(FAILED(pReleaseHandle(root, 0)));
    CHECK(FAILED(pReleaseHandle(&guest_unk, 0)));

    CHECK(FAILED(pSetDOMFlags(NULL, 1u)));
    CHECK(FAILED(pSetDOMFlags(root, 1u)));
    CHECK(FAILED(pSetDOMFlags(&guest_unk, 1u)));
    CHECK(guest_unk.refs == 1);

    /* 5. SetDOMFlags (#10) and 2nd root insertion checks (XML_E_INVALIDATROOTLEVEL 0xC00CE555). */
    IXMLDOMNode661 *extra = NULL;
    CHECK(create_elem(doc1, L"extra", &extra) == 0);

    IXMLDOMNode661 *out_child = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(doc1->lpVtbl->appendChild(doc1, extra, &out_child) == HR_XML_E_INVALIDATROOTLEVEL);
    CHECK(out_child == NULL);

    out_child = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(doc1->lpVtbl->insertBefore(doc1, extra, make_var_unknown(root), &out_child) ==
          HR_XML_E_INVALIDATROOTLEVEL);
    CHECK(out_child == NULL);

    /* DocumentFragment containing an element must also fail under NODE_DOCUMENT when bit 0 == 0. */
    IXMLDOMNode661 *frag = NULL;
    CHECK(doc1->lpVtbl->createDocumentFragment(doc1, &frag) == S_OK && frag != NULL);
    IXMLDOMNode661 *frag_el = NULL;
    CHECK(create_elem(doc1, L"fragroot", &frag_el) == 0);
    IXMLDOMNode661 *frag_added = NULL;
    CHECK(frag->lpVtbl->appendChild(frag, frag_el, &frag_added) == S_OK && frag_added != NULL);
    frag_added->lpVtbl->Release(frag_added);
    frag_added = NULL;

    out_child = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(doc1->lpVtbl->appendChild(doc1, frag, &out_child) == HR_XML_E_INVALIDATROOTLEVEL);
    CHECK(out_child == NULL);

    LONG elem_count = 0;
    CHECK(count_element_children(doc1, &elem_count) == 0 && elem_count == 1);

    /* Non-element child (comment) at document level remains valid with default flags (bit 0 == 0). */
    WCHAR *bcm = make_bstr(L"top-note");
    CHECK(bcm != NULL);
    IXMLDOMNode661 *top_cm = NULL;
    CHECK(doc1->lpVtbl->createComment(doc1, bcm, &top_cm) == S_OK && top_cm != NULL);
    g_SysFreeString(bcm);
    CHECK(doc1->lpVtbl->appendChild(doc1, top_cm, &out_child) == S_OK && out_child != NULL);
    out_child->lpVtbl->Release(out_child);
    out_child = NULL;
    top_cm->lpVtbl->Release(top_cm);
    top_cm = NULL;

    /* Non-zero flags with bit 0 STILL clear (0x2) must continue rejecting 2nd root insertion. */
    CHECK(pSetDOMFlags(doc1, 0x2u) == S_OK);
    out_child = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(doc1->lpVtbl->appendChild(doc1, extra, &out_child) == HR_XML_E_INVALIDATROOTLEVEL);
    CHECK(out_child == NULL);

    /* Set bit 0 (0x1): 2nd root appendChild, insertBefore, and DocumentFragment now succeed. */
    CHECK(pSetDOMFlags(doc1, 0x1u) == S_OK);
    CHECK(doc1->lpVtbl->appendChild(doc1, extra, &out_child) == S_OK && out_child != NULL);
    CHECK(check_node_identity(out_child, G_NODE_ELEMENT, L"extra", NULL) == 0);
    out_child->lpVtbl->Release(out_child);
    out_child = NULL;

    CHECK(count_element_children(doc1, &elem_count) == 0 && elem_count == 2);

    /* Handle 0 still resolves first root element; 2nd root gets a valid opaque handle. */
    CHECK(pFromHandle(doc1, 0, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"catalog", NULL) == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    INT_PTR h_extra = 0;
    CHECK(pGetHandle(extra, root, &h_extra) == S_OK && h_extra != 0 && h_extra != -1);
    CHECK(pFromHandle(doc1, h_extra, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"extra", NULL) == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;
    CHECK(pReleaseHandle(doc1, h_extra) == S_OK);

    /* insertBefore before 2nd root succeeds when bit 0 is set. */
    IXMLDOMNode661 *mid = NULL;
    CHECK(create_elem(doc1, L"mid", &mid) == 0);
    CHECK(doc1->lpVtbl->insertBefore(doc1, mid, make_var_unknown(extra), &out_child) == S_OK &&
          out_child != NULL);
    out_child->lpVtbl->Release(out_child);
    out_child = NULL;

    IXMLDOMNode661 *mid_next = NULL;
    CHECK(mid->lpVtbl->get_nextSibling(mid, &mid_next) == S_OK && mid_next != NULL);
    CHECK(check_node_identity(mid_next, G_NODE_ELEMENT, L"extra", NULL) == 0);
    mid_next->lpVtbl->Release(mid_next);
    mid_next = NULL;
    mid->lpVtbl->Release(mid);
    mid = NULL;

    /* Fragment insertion with element now succeeds under bit 0 == 1. */
    CHECK(doc1->lpVtbl->appendChild(doc1, frag, &out_child) == S_OK && out_child != NULL);
    out_child->lpVtbl->Release(out_child);
    out_child = NULL;
    CHECK(count_element_children(doc1, &elem_count) == 0 && elem_count == 4);

    IXMLDOMNode661 *last = NULL;
    CHECK(doc1->lpVtbl->get_lastChild(doc1, &last) == S_OK && last != NULL);
    CHECK(check_node_identity(last, G_NODE_ELEMENT, L"fragroot", NULL) == 0);
    last->lpVtbl->Release(last);
    last = NULL;

    frag_el->lpVtbl->Release(frag_el);
    frag_el = NULL;
    frag->lpVtbl->Release(frag);
    frag = NULL;
    extra->lpVtbl->Release(extra);
    extra = NULL;

    /* Per-document isolation: doc2 stays strict (flags == 0) while doc1 has bit 0 set. */
    CHECK(load_xml_str(doc2, L"<solo><leaf>ok</leaf></solo>") == 0);
    IXMLDOMNode661 *doc2_second = NULL;
    CHECK(create_elem(doc2, L"second", &doc2_second) == 0);
    out_child = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(doc2->lpVtbl->appendChild(doc2, doc2_second, &out_child) == HR_XML_E_INVALIDATROOTLEVEL);
    CHECK(out_child == NULL);

    /* Clear bit 0 on doc1 via IUnknown*: subsequent root element insertion fails with 0xC00CE555. */
    CHECK(pSetDOMFlags(doc1_unk, 0u) == S_OK);
    IXMLDOMNode661 *blocked = NULL;
    CHECK(create_elem(doc1, L"blocked", &blocked) == 0);
    out_child = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(doc1->lpVtbl->appendChild(doc1, blocked, &out_child) == HR_XML_E_INVALIDATROOTLEVEL);
    CHECK(out_child == NULL);
    blocked->lpVtbl->Release(blocked);
    blocked = NULL;

    /* Remove sole root from doc2: handle 0 becomes NULL + S_OK, detached child pin stays valid,
       2-element fragment on empty doc fails with 0xC00CE555 until bit 0 is enabled. */
    IXMLDOMNode661 *solo_root = NULL;
    CHECK(doc2->lpVtbl->get_documentElement(doc2, &solo_root) == S_OK && solo_root != NULL);
    IXMLDOMNode661 *solo_leaf = NULL;
    CHECK(select_one(doc2, L"/solo/leaf", &solo_leaf) == 0);
    INT_PTR h_solo_leaf = 0;
    CHECK(pGetHandle(solo_leaf, solo_root, &h_solo_leaf) == S_OK &&
          h_solo_leaf != 0 && h_solo_leaf != -1);
    solo_leaf->lpVtbl->Release(solo_leaf);
    solo_leaf = NULL;

    IXMLDOMNode661 *removed = NULL;
    CHECK(doc2->lpVtbl->removeChild(doc2, solo_root, &removed) == S_OK && removed != NULL);
    removed->lpVtbl->Release(removed);
    removed = NULL;

    IXMLDOMNode661 *no_de = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(doc2->lpVtbl->get_documentElement(doc2, &no_de) == S_FALSE && no_de == NULL);
    resolved = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(pFromHandle(doc2, 0, &resolved) == S_OK && resolved == NULL);

    /* Detached node handle still resolves and releases cleanly. */
    CHECK(pFromHandle(doc2, h_solo_leaf, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"leaf", L"ok") == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;
    CHECK(pReleaseHandle(doc2, h_solo_leaf) == S_OK);

    /* Empty doc2 with flags == 0 rejects a 2-element DocumentFragment with 0xC00CE555. */
    IXMLDOMNode661 *frag2 = NULL;
    IXMLDOMNode661 *fa = NULL;
    IXMLDOMNode661 *fb = NULL;
    CHECK(doc2->lpVtbl->createDocumentFragment(doc2, &frag2) == S_OK && frag2 != NULL);
    CHECK(create_elem(doc2, L"fa", &fa) == 0);
    CHECK(create_elem(doc2, L"fb", &fb) == 0);
    CHECK(frag2->lpVtbl->appendChild(frag2, fa, &out_child) == S_OK && out_child != NULL);
    out_child->lpVtbl->Release(out_child);
    out_child = NULL;
    CHECK(frag2->lpVtbl->appendChild(frag2, fb, &out_child) == S_OK && out_child != NULL);
    out_child->lpVtbl->Release(out_child);
    out_child = NULL;

    out_child = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(doc2->lpVtbl->appendChild(doc2, frag2, &out_child) == HR_XML_E_INVALIDATROOTLEVEL);
    CHECK(out_child == NULL);
    no_de = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(doc2->lpVtbl->get_documentElement(doc2, &no_de) == S_FALSE && no_de == NULL);

    /* Empty doc2 accepts 1st root with flags == 0, rejects 2nd, then accepts 2nd with flags 0x3. */
    CHECK(doc2->lpVtbl->appendChild(doc2, doc2_second, &out_child) == S_OK && out_child != NULL);
    out_child->lpVtbl->Release(out_child);
    out_child = NULL;

    CHECK(pFromHandle(doc2, 0, &resolved) == S_OK && resolved != NULL);
    CHECK(check_node_identity(resolved, G_NODE_ELEMENT, L"second", NULL) == 0);
    resolved->lpVtbl->Release(resolved);
    resolved = NULL;

    out_child = (IXMLDOMNode661 *)(uintptr_t)0xdeadbeefu;
    CHECK(doc2->lpVtbl->appendChild(doc2, solo_root, &out_child) == HR_XML_E_INVALIDATROOTLEVEL);
    CHECK(out_child == NULL);

    CHECK(pSetDOMFlags(doc2, 0x3u) == S_OK);
    CHECK(doc2->lpVtbl->appendChild(doc2, solo_root, &out_child) == S_OK && out_child != NULL);
    out_child->lpVtbl->Release(out_child);
    out_child = NULL;
    CHECK(count_element_children(doc2, &elem_count) == 0 && elem_count == 2);

    /* 6. Cleanup. */
    fa->lpVtbl->Release(fa);
    fb->lpVtbl->Release(fb);
    frag2->lpVtbl->Release(frag2);
    doc2_second->lpVtbl->Release(doc2_second);
    solo_root->lpVtbl->Release(solo_root);
    root_alias->lpVtbl->Release(root_alias);
    root->lpVtbl->Release(root);
    doc1_unk->lpVtbl->Release(doc1_unk);
    doc2->lpVtbl->Release(doc2);
    doc1->lpVtbl->Release(doc1);

    pCoUninitialize();
    CHECK(FreeLibrary(oleaut));
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(msxml3));

    puts("PASS zero_xml661");
    return 0;
}
