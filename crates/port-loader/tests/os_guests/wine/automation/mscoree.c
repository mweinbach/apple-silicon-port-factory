// x64 guest smoke test for legacy CLR metadata, activation and native data.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>

#define ENTRY(ret, name, ...)                                               \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(dll, #name); \
    CHECK(p##name != NULL)
#define CLR_E_SHIM_RUNTIME ((HRESULT)0x80131700)

static const CLSID host_class = {0x90f1a06e, 0x7712, 0x4762, {0x86, 0xb5, 0x7a, 0x5e, 0xba, 0x6b, 0xdb, 2}};
static const IID host_iid = {0x90f1a06c, 0x7712, 0x4762, {0x86, 0xb5, 0x7a, 0x5e, 0xba, 0x6b, 0xdb, 2}};

static int data(HMODULE dll) {
    ENTRY(int, ND_RU1, const void *, int);
    ENTRY(int, ND_RI2, const void *, int);
    ENTRY(int, ND_RI4, const void *, int);
    ENTRY(int64_t, ND_RI8, const void *, int);
    ENTRY(void, ND_WU1, void *, int, BYTE);
    ENTRY(void, ND_WI2, void *, int, SHORT);
    ENTRY(void, ND_WI4, void *, int, int);
    ENTRY(void, ND_WI8, void *, int, int64_t);
    ENTRY(void, ND_CopyObjDst, const void *, void *, int, int);
    ENTRY(void, ND_CopyObjSrc, const void *, int, void *, int);
    BYTE buf[20], copy[20];
    memset(buf, 0x5a, sizeof(buf));
    memset(copy, 0x5a, sizeof(copy));
    BYTE *p = buf + 8;
    pND_WU1(p, -7, 0xfe);
    pND_WI2(p, -5, -300);
    pND_WI4(p, -3, -86520);
    pND_WI8(p, 1, INT64_MIN + 25);
    CHECK(pND_RU1(p, -7) == 254 && pND_RI2(p, -5) == -300);
    CHECK(pND_RI4(p, -3) == -86520 && pND_RI8(p, 1) == INT64_MIN + 25);
    CHECK(buf[0] == 0x5a && buf[2] == 0x5a && buf[17] == 0x5a);
    pND_CopyObjDst(buf + 1, copy + 3, -2, 8);
    pND_CopyObjSrc(p, 1, copy + 9, 8);
    CHECK(!memcmp(buf, copy, sizeof(buf)));
    return 0;
}

static int fill(LPCWSTR filename, const void *bytes, DWORD length) {
    HANDLE file =
        CreateFileW(filename, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    BOOL ok = WriteFile(file, bytes, length, &written, NULL);
    CHECK(CloseHandle(file));
    CHECK(ok && written == length);
    return 0;
}

// A PE32+ metadata fixture. This is never loaded or executed.
static int write_image(LPCWSTR filename) {
    BYTE image[1024] = {0};
    IMAGE_DOS_HEADER *dos = (void *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;
    IMAGE_NT_HEADERS64 *nt = (void *)(image + 0x80);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.SizeOfHeaders = 0x200;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    IMAGE_DATA_DIRECTORY *dd = &nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR];
    dd->VirtualAddress = 0x2000;
    dd->Size = 72;
    IMAGE_SECTION_HEADER *s = IMAGE_FIRST_SECTION(nt);
    s->VirtualAddress = 0x2000;
    s->PointerToRawData = 0x200;
    s->Misc.VirtualSize = s->SizeOfRawData = 0x200;
    DWORD cor[] = {72, 0x50002, 0x2048, 32, 1};
    DWORD root[] = {0x424a5342, 0x10001, 0, 12};
    memcpy(image + 0x200, cor, sizeof(cor));
    memcpy(image + 0x248, root, sizeof(root));
    memcpy(image + 0x258, "v4.0.30319", 11);
    return fill(filename, image, sizeof(image));
}

struct local_xml {
    IStream stream;
    ULONG refs, queries, reads;
    const BYTE *text;
    ULONG bytes;
};
static HRESULT WINAPI local_qi(IStream *self, REFIID iid, void **out) {
    (void)iid;
    struct local_xml *input = (void *)self;
    ++input->queries;
    *out = NULL;
    return E_NOINTERFACE;
}
static ULONG WINAPI local_addref(IStream *self) {
    return ++((struct local_xml *)self)->refs;
}
static ULONG WINAPI local_release(IStream *self) {
    return --((struct local_xml *)self)->refs;
}
static HRESULT WINAPI local_read(IStream *self, void *dst, ULONG requested, ULONG *used) {
    struct local_xml *input = (void *)self;
    ++input->reads;
    ULONG n = requested < input->bytes ? requested : input->bytes;
    if (n > 7)
        n = 7;
    if (n)
        memcpy(dst, input->text, n);
    input->text += n;
    input->bytes -= n;
    *used = n;
    return n ? S_OK : S_FALSE;
}

static int probe(HMODULE dll, LPCWSTR filename) {
    ENTRY(HRESULT, CreateInterface, REFCLSID, REFIID, void **);
    ENTRY(HRESULT, GetFileVersion, LPCWSTR, LPWSTR, DWORD, DWORD *);
    ENTRY(HRESULT, GetRequestedRuntimeVersion, LPCWSTR, LPWSTR, DWORD, DWORD *);
    ENTRY(HRESULT, GetRequestedRuntimeInfo, LPCWSTR, LPCWSTR, LPCWSTR, DWORD, DWORD, LPWSTR, DWORD, DWORD *,
          LPWSTR, DWORD, DWORD *);
    ENTRY(HRESULT, CorBindToRuntime, LPCWSTR, LPCWSTR, REFCLSID, REFIID, void **);
    ENTRY(HRESULT, CorBindToRuntimeByCfg, IStream *, DWORD, DWORD, REFCLSID, REFIID, void **);
    ENTRY(HRESULT, CorBindToCurrentRuntime, LPCWSTR, REFCLSID, REFIID, void **);
    ENTRY(HRESULT, CorBindToRuntimeHost, LPCWSTR, LPCWSTR, LPCWSTR, void *, DWORD, REFCLSID, REFIID, void **);
    ENTRY(HRESULT, CreateConfigStream, LPCWSTR, IStream **);

    const CLSID meta_class = {0x9280188d, 0x0e8e, 0x4867, {0xb3, 0x0c, 0x7f, 0xa8, 0x38, 0x84, 0xe8, 0xde}};
    const IID meta_iid = {0xd332db9e, 0xb9b3, 0x4125, {0x82, 0x07, 0xa1, 0x48, 0x84, 0xf5, 0x32, 0x16}};
    IUnknown *meta = NULL;
    CHECK(pCreateInterface(&meta_class, &host_iid, (void **)&meta) == E_NOINTERFACE && !meta);
    CHECK(pCreateInterface(&meta_class, &meta_iid, (void **)&meta) == S_OK && meta);
    IUnknown_Release(meta);
    CHECK(write_image(filename) == 0);
    DWORD len = 0;
    WCHAR v[16] = {0};
    CHECK(pGetFileVersion(filename, NULL, 0, &len) == S_OK && len == 11);
    CHECK(pGetFileVersion(filename, v, 10, &len) == HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
    CHECK(v[0] == 0 && len == 11);
    CHECK(pGetFileVersion(filename, v, 11, &len) == S_OK && !wcscmp(v, L"v4.0.30319"));
    v[0] = 0;
    CHECK(pGetRequestedRuntimeVersion(filename, v, 16, &len) == S_OK);
    CHECK(!wcscmp(v, L"v4.0.30319") && len == 11);
    CHECK(pGetRequestedRuntimeVersion(filename, v, 16, NULL) == E_POINTER);
    CHECK(pGetRequestedRuntimeInfo(NULL, L"v8.0.0", NULL, 0, 1, NULL, 0, NULL, v, 16, NULL) ==
          CLR_E_SHIM_RUNTIME);
    CHECK(pGetRequestedRuntimeInfo(NULL, L"V4.0.30319", NULL, 0, 0, NULL, 0, NULL, v, 16, NULL) == S_OK);
    CHECK(v[0] == 'V');
    const char config[] =
        "<configuration><startup><supportedRuntime version='v4.0'/></startup></configuration>";
    CHECK(fill(filename, config, sizeof(config) - 1) == 0);
    IStream *stream = NULL;
    CHECK(pCreateConfigStream(filename, NULL) == E_POINTER);
    CHECK(pCreateConfigStream(filename, &stream) == S_OK && stream);
    BYTE buf[256] = {0};
    ULONG read = 0;
    CHECK(IStream_Read(stream, buf, sizeof(buf), &read) == S_OK && read == sizeof(config) - 1);
    CHECK(!memcmp(buf, config, sizeof(config)));
    CHECK(IStream_Read(stream, buf, 8, &read) == S_OK && !read);
    CHECK(IStream_Write(stream, buf, 1, NULL) == E_FAIL);
    CHECK(IStream_Release(stream) == 0);
    IUnknown *host = NULL;
    IStreamVtbl methods = {0};
    methods.QueryInterface = local_qi;
    methods.AddRef = local_addref;
    methods.Release = local_release;
    methods.Read = local_read;
    struct local_xml local = {{&methods}, 1, 0, 0, (const BYTE *)config, sizeof(config) - 1};
    CHECK(pCorBindToRuntimeByCfg(&local.stream, 0, 0x1000, &host_class, &host_iid, (void **)&host) ==
              CLR_E_SHIM_RUNTIME &&
          !host);
    CHECK(!local.reads && !local.queries && local.refs == 1);
    CHECK(pCorBindToRuntimeByCfg(&local.stream, 0, 0x10, &host_class, &host_iid, (void **)&host) == S_OK &&
          host);
    CHECK(local.reads > 1 && !local.queries && !local.bytes && local.refs == 1);
    IUnknown_Release(host);
    CHECK(pCorBindToRuntime(L"v4.0.30319", L"wks", &host_class, &host_iid, (void **)&host) == S_OK && host);
    IUnknown_Release(host);
    CHECK(pCorBindToRuntime(L"v7.0.1", NULL, &host_class, &host_iid, (void **)&host) == CLR_E_SHIM_RUNTIME &&
          !host);
    CHECK(pCreateConfigStream(filename, &stream) == S_OK && stream);
    CHECK(pCorBindToRuntimeByCfg(stream, 1, 0, &host_class, &host_iid, (void **)&host) == E_INVALIDARG &&
          !host);
    CHECK(pCorBindToRuntimeByCfg(stream, 0, 0, &host_class, &host_iid, (void **)&host) == S_OK && host);
    IUnknown_Release(host);
    CHECK(IStream_Release(stream) == 0);
    host = NULL;
    CHECK(pCorBindToRuntimeHost(L"v8.0.0", NULL, NULL, NULL, 0, &host_class, &host_iid, (void **)&host) ==
              CLR_E_SHIM_RUNTIME &&
          !host);
    CHECK(pCorBindToRuntimeHost(NULL, NULL, filename, NULL, 0, &host_class, &host_iid, (void **)&host) ==
              S_OK &&
          host);
    IUnknown_Release(host);
    host = NULL;
    CHECK(pCorBindToCurrentRuntime(filename, &host_class, &host_iid, (void **)&host) == S_OK && host);
    IUnknown_Release(host);
    const char dtd[] =
        "<!DOCTYPE configuration SYSTEM 'never-read.dtd'><configuration><startup><supportedRuntime "
        "version='v4.0'/></startup></configuration>";
    CHECK(fill(filename, dtd, sizeof(dtd) - 1) == 0);
    CHECK(pCreateConfigStream(filename, &stream) == S_OK && stream);
    CHECK(pCorBindToRuntimeByCfg(stream, 0, 0, &host_class, &host_iid, (void **)&host) ==
              CLR_E_SHIM_RUNTIME &&
          !host);
    CHECK(IStream_Release(stream) == 0);
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"mscoree.dll");
    CHECK(dll && data(dll) == 0);
    WCHAR temp[MAX_PATH], name[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, temp) && GetTempFileNameW(temp, L"clr", 0, name));
    int result = probe(dll, name);
    CHECK(DeleteFileW(name));
    CHECK(FreeLibrary(dll));
    CHECK(result == 0);
    puts("PASS mscoree");
    return 0;
}
