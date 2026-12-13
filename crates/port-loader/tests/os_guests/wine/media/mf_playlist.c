// Win64 sequencer, quality manager and named property store integration.
// No hardware outputs, media files, or network connections.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)
#define SLOT(p, i, result, ...) ((result(WINAPI *)(void *, ##__VA_ARGS__))((*(void ***)(p))[i]))
#define RELEASE(p) SLOT(p, 2, ULONG)(p)
#define GET(p, i, out) SLOT(p, i, HRESULT, void **)(p, out)
#define SEND_OBJECT(p, i, arg) SLOT(p, i, HRESULT, void *)(p, arg)
#define DO(p, i) SLOT(p, i, HRESULT)(p)
#define QI(p, id, out) SLOT(p, 0, HRESULT, const GUID *, void **)(p, id, out)
#define NODE(id) {id, 0xe075, 0x4bc7, {0xbc, 0xba, 0x4d, 0xe0, 0x00, 0xdf, 0x9a, 0xe6}}

static const GUID iid_source = {0x279a808d, 0xaec7, 0x40c8, {0x9c, 0x6b, 0xa6, 0xb4, 0x92, 0xc7, 0x8a, 0x66}};
static const GUID iid_provider = {
    0x0e1d6009, 0xc9f3, 0x442d, {0x8c, 0x51, 0xa4, 0x2d, 0x2d, 0x49, 0x45, 0x2f}};
static const GUID iid_clock_sink = {
    0xf6696e82, 0x74f7, 0x4f3d, {0xa1, 0x78, 0x8a, 0x5e, 0x09, 0xc3, 0x65, 0x9f}};
static const GUID attrs[4] = {NODE(0x835c58ec), NODE(0x835c58ed), NODE(0x835c58ee), NODE(0x835c58ef)};

static int verify(HMODULE mf, HMODULE plat, HMODULE sh) {
    static const BYTE wave[] = {'R', 'I', 'F',  'F',  44, 0, 0, 0, 'W', 'A', 'V', 'E',  'f',
                                'm', 't', ' ',  16,   0,  0, 0, 1, 0,   1,   0,   0x40, 0x1f,
                                0,   0,   0x80, 0x3e, 0,  0, 2, 0, 16,  0,   'd', 'a',  't',
                                'a', 8,   0,    0,    0,  1, 2, 3, 4,   5,   6,   7,    8};
    BIND(sh, void *, SHCreateMemStream, const BYTE *, UINT);
    BIND(plat, HRESULT, MFCreateMFByteStreamOnStream, void *, void **);
    BIND(mf, HRESULT, MFCreateSourceResolver, void **);
    BIND(mf, HRESULT, MFCreateTopology, void **);
    BIND(mf, HRESULT, MFCreateTopologyNode, DWORD, void **);
    BIND(mf, HRESULT, MFCreatePresentationClock, void **);
    BIND(mf, HRESULT, MFCreateStandardQualityManager, void **);
    BIND(mf, HRESULT, MFCreateSequencerSource, void *, void **);
    BIND(mf, HRESULT, CreateNamedPropertyStore, void **);
    void *named = NULL;
    CHECK(CreateNamedPropertyStore(&named) == S_OK && named);
    uint64_t value[3] = {19, 0x9876, 0};
    CHECK(SLOT(named, 4, HRESULT, LPCWSTR, void *)(named, L"Value", value) == S_OK);
    memset(value, 0, sizeof(value));
    CHECK(SLOT(named, 3, HRESULT, LPCWSTR, void *)(named, L"Value", value) == S_OK);
    CHECK(value[0] == 19 && value[1] == 0x9876);
    CHECK(RELEASE(named) == 0);

    void *clock = NULL, *manager = NULL, *sink = NULL;
    CHECK(MFCreatePresentationClock(&clock) == S_OK && clock);
    CHECK(MFCreateStandardQualityManager(&manager) == S_OK && manager);
    CHECK(SEND_OBJECT(manager, 4, NULL) == E_POINTER);
    CHECK(SEND_OBJECT(manager, 4, clock) == S_OK);
    CHECK(QI(manager, &iid_clock_sink, &sink) == S_OK && sink);
    CHECK(SLOT(sink, 7, HRESULT, int64_t, float)(sink, 123, -0.25f) == S_OK);
    RELEASE(sink);

    void *mem = SHCreateMemStream(wave, sizeof(wave)), *bs = NULL, *resolver = NULL;
    CHECK(mem && MFCreateMFByteStreamOnStream(mem, &bs) == S_OK && bs);
    RELEASE(mem);
    CHECK(MFCreateSourceResolver(&resolver) == S_OK && resolver);
    void *input[3] = {NULL, NULL, NULL};
    DWORD kind = 99;
    CHECK(SLOT(resolver, 4, HRESULT, void *, LPCWSTR, DWORD, void *, DWORD *,
               void **)(resolver, bs, L"clip.wav", 1, NULL, &kind, &input[0]) == S_OK);
    CHECK(kind == 0 && input[0]);
    RELEASE(resolver);
    RELEASE(bs);
    CHECK(GET(input[0], 8, &input[1]) == S_OK && input[1]);
    BOOL selected = 0;
    CHECK(SLOT(input[1], 34, HRESULT, DWORD, BOOL *, void **)(input[1], 0, &selected, &input[2]) == S_OK);
    CHECK(selected && input[2]);
    void *graph = NULL, *node = NULL;
    CHECK(MFCreateTopology(&graph) == S_OK && graph);
    CHECK(MFCreateTopologyNode(1, &node) == S_OK && node);
    for (int i = 0; i < 3; i++) {
        CHECK(SLOT(node, 27, HRESULT, const GUID *, void *)(node, &attrs[i], input[i]) == S_OK);
    }
    CHECK(SEND_OBJECT(graph, 34, node) == S_OK);
    RELEASE(node);
    CHECK(SEND_OBJECT(manager, 3, graph) == S_OK);

    void *seq = NULL, *media = NULL, *provider = NULL;
    CHECK(MFCreateSequencerSource(NULL, &seq) == S_OK && seq);
    CHECK(QI(seq, &iid_source, &media) == S_OK && media);
    CHECK(QI(seq, &iid_provider, &provider) == S_OK && provider);
    BYTE idbuf[6];
    memset(idbuf, 0xcd, sizeof(idbuf));
    CHECK(SLOT(seq, 3, HRESULT, void *, DWORD, DWORD *)(seq, graph, 1, (DWORD *)(idbuf + 1)) == S_OK);
    DWORD id = ~0U, context = ~0U;
    memcpy(&id, idbuf + 1, 4);
    CHECK(id != ~0U && idbuf[0] == 0xcd && idbuf[5] == 0xcd);
    void *pd = NULL, *original = NULL, *changed = NULL, *source = NULL;
    CHECK(GET(media, 8, &pd) == S_OK && pd);
    CHECK(SLOT(seq, 5, HRESULT, void *, DWORD *, void **)(seq, pd, &context, &original) == S_OK);
    CHECK(context == id && original == graph);
    RELEASE(original);
    CHECK(SLOT(provider, 3, HRESULT, void *, void **)(provider, pd, &changed) == S_OK);
    CHECK(changed && changed != graph);
    CHECK(SLOT(changed, 37, HRESULT, WORD, void **)(changed, 0, &node) == S_OK && node);
    CHECK(SLOT(node, 17, HRESULT, const GUID *, const GUID *, void **)(node, &attrs[0], &iid_source,
                                                                       &source) == S_OK &&
          source == media);
    context = ~0U;
    CHECK(SLOT(node, 7, HRESULT, const GUID *, DWORD *)(node, &attrs[3], &context) == S_OK && context == id);
    RELEASE(source);
    RELEASE(node);
    RELEASE(changed);
    RELEASE(pd);
    CHECK(DO(media, 12) == S_OK);
    RELEASE(provider);
    RELEASE(media);
    RELEASE(seq);
    CHECK(DO(manager, 8) == S_OK);
    CHECK(SEND_OBJECT(manager, 4, NULL) == (HRESULT)0xc00d3e85);
    CHECK(RELEASE(manager) == 0);
    CHECK(RELEASE(clock) == 0);
    RELEASE(graph);
    for (int i = 0; i < 3; i++)
        RELEASE(input[i]);
    return 0;
}

int main(void) {
    HMODULE mf = LoadLibraryW(L"mf.dll"), plat = LoadLibraryW(L"mfplat.dll");
    HMODULE sh = LoadLibraryW(L"shlwapi.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(mf && plat && sh && ole);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    BIND(plat, HRESULT, MFStartup, ULONG, DWORD);
    BIND(plat, HRESULT, MFShutdown, void);
    CHECK(SUCCEEDED(CoInitializeEx(NULL, 0)));
    CHECK(MFStartup(0x00020070, 0) == S_OK);
    CHECK(verify(mf, plat, sh) == 0);
    CHECK(MFShutdown() == S_OK);
    CoUninitialize();
    CHECK(FreeLibrary(sh) && FreeLibrary(plat) && FreeLibrary(mf) && FreeLibrary(ole));
    puts("mf_playlist_guest OK");
    puts("PASS mf_playlist");
    return 0;
}
