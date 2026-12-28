#define PROBE_XFILE_MSZIP 1
#define PROBE_XFILE_VFS 1
/* Win64 D3DX XOF reader, no device, display or graphics backend. */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <d3dx9.h>

_Static_assert(sizeof(D3DXF_FILELOADMEMORY) == 16, "Win64 memory source");
_Static_assert(sizeof(D3DXF_FILELOADRESOURCE) == 24, "Win64 resource source");
_Static_assert(sizeof(ID3DXFileVtbl) == 7 * sizeof(void *), "file ABI");
_Static_assert(sizeof(ID3DXFileEnumObjectVtbl) == 8 * sizeof(void *), "enumerator ABI");
_Static_assert(sizeof(ID3DXFileDataVtbl) == 12 * sizeof(void *), "data ABI");

static const GUID iid_data = {0xcef08cfd, 0x7b4f, 0x4429, {0x96, 0x24, 0x2a, 0x69, 0x0a, 0x93, 0x32, 0x01}};
static const GUID iid_file = {0xcef08cf9, 0x7b4f, 0x4429, {0x96, 0x24, 0x2a, 0x69, 0x0a, 0x93, 0x32, 0x01}};
static const GUID item_type = {0x34565678, 0x3030, 0x4949, {0x80, 0x80, 0x10, 0x23, 0x45, 0x67, 0x89, 0xab}};
static const GUID item_id = {0xfadfe754, 0xc25b, 0x47c3, {0x9f, 0x53, 0xdb, 0x70, 0xf5, 0x4f, 0x82, 0x20}};

static const char templates[] = "xof 0303txt 0032"
                                "template Record { <34565678-3030-4949-8080-1023456789ab>"
                                "WORD version; DWORD n; array SWORD pairs[n][2]; STRING label; [...] }";
static const char scene[] = "xof 0303txt 0032"
                            "Record Object { <fadfe754-c25b-47c3-9f53-db70f54f8220>"
                            "1;2;-2,3,4,5;\"info\"; }"
                            "Record { 2;0;;\"\"; { Object } }";
static const char recursive[] = "xof 0303txt 0032Record a { 1;0;;\"\"; { a } }";
static const char templated[] = "xof 0303txt 0032"
                                "template Point {<d3718007-018e-4977-b315-b7c750a12e5e> FLOAT x; FLOAT y; }"
                                "Point xy { 3;4; }";
static const BYTE binary[] = {'x', 'o', 'f', ' ', '0', '3', '0', '3', 'b', 'i', 'n', ' ', '0', '0',
                              '6', '4', 1,   0,   5,   0,   0,   0,   'P', 'o', 'i', 'n', 't', 10,
                              0,   7,   0,   2,   0,   0,   0,   0,   0,   0,   0,   0,   0,   8,
                              64,  0,   0,   0,   0,   0,   0,   16,  64,  11,  0};

typedef HRESULT(WINAPI *Factory)(ID3DXFile **);

static HRESULT in_memory(ID3DXFile *file, const void *bytes, SIZE_T size, ID3DXFileEnumObject **out) {
    D3DXF_FILELOADMEMORY memory = {bytes, size};
    BYTE unaligned[sizeof(memory) + 1];
    memcpy(unaligned + 1, &memory, sizeof(memory));
    return file->lpVtbl->CreateEnumObject(file, unaligned + 1, D3DXF_FILELOAD_FROMMEMORY, out);
}

static int check_records(Factory create) {
    CHECK(create(NULL) == E_POINTER);
    ID3DXFile *file = NULL, *owner = NULL;
    CHECK(create(&file) == S_OK && file);
    CHECK(file->lpVtbl->QueryInterface(file, &iid_file, (void **)&owner) == S_OK && owner == file);
    CHECK(owner->lpVtbl->Release(owner) == 1);
    CHECK(file->lpVtbl->AddRef(file) == 2);
    CHECK(file->lpVtbl->Release(file) == 1);

    ID3DXFileEnumObject *en = (void *)(uintptr_t)1;
    CHECK(in_memory(file, scene, sizeof(scene) - 1, &en) == D3DXFERR_PARSEERROR && !en);
    CHECK(file->lpVtbl->RegisterTemplates(file, "xof 0100txt 0032", 16) == D3DXFERR_BADFILEVERSION);
    CHECK(file->lpVtbl->RegisterTemplates(file, "xof 0302txt 0099", 16) == D3DXFERR_BADFILEFLOATSIZE);
    CHECK(file->lpVtbl->RegisterTemplates(file, templates, sizeof(templates) - 1) == S_OK);
    CHECK(in_memory(file, recursive, sizeof(recursive) - 1, &en) == D3DXFERR_BADDATAREFERENCE && !en);
    CHECK(in_memory(file, scene, (SIZE_T)1 << 32, &en) == D3DXFERR_BADVALUE && !en);
    CHECK(in_memory(file, scene, sizeof(scene) - 1, &en) == S_OK && en);
    CHECK(en->lpVtbl->GetFile(en, &owner) == S_OK && owner == file);
    owner->lpVtbl->Release(owner);
    SIZE_T count = SIZE_MAX;
    CHECK(en->lpVtbl->GetChildren(en, &count) == S_OK && count == 2);
    ID3DXFileData *named = NULL, *other = NULL, *reference = NULL;
    CHECK(en->lpVtbl->GetChild(en, (SIZE_T)1 << 32, &named) == D3DXFERR_NOMOREOBJECTS && !named);
    CHECK(en->lpVtbl->GetChild(en, 0, &named) == S_OK && named);
    CHECK(en->lpVtbl->GetDataObjectByName(en, "Object", &other) == S_OK && other == named);
    CHECK(other->lpVtbl->Release(other) == 1);
    CHECK(en->lpVtbl->GetDataObjectById(en, &item_id, &other) == S_OK && other == named);
    CHECK(other->lpVtbl->Release(other) == 1);
    CHECK(named->lpVtbl->QueryInterface(named, &iid_data, (void **)&other) == S_OK && other == named);
    other->lpVtbl->Release(other);
    CHECK(named->lpVtbl->QueryInterface(named, &iid_file, (void **)&other) == E_NOINTERFACE && !other);
    CHECK(en->lpVtbl->GetChild(en, 1, &other) == S_OK && other);
    CHECK(other->lpVtbl->GetChildren(other, &count) == S_OK && count == 1);
    CHECK(other->lpVtbl->GetChild(other, 0, &reference) == S_OK && reference != named);
    CHECK(!other->lpVtbl->IsReference(other) && !named->lpVtbl->IsReference(named));
    CHECK(reference->lpVtbl->IsReference(reference));
    char name[10];
    memset(name, 0x5a, sizeof(name));
    count = 0;
    CHECK(other->lpVtbl->GetName(other, name, &count) == S_OK && count == 1 && name[0] == 0x5a);
    CHECK(other->lpVtbl->GetName(other, name, &count) == S_OK && !name[0]);
    CHECK(named->lpVtbl->GetName(named, NULL, NULL) == D3DXFERR_BADVALUE);
    CHECK(named->lpVtbl->GetName(named, name, &count) == D3DXFERR_BADVALUE);
    CHECK(named->lpVtbl->GetName(named, NULL, &count) == S_OK && count == 7);
    CHECK(named->lpVtbl->GetName(named, name, &count) == S_OK && !strcmp(name, "Object") && name[7] == 0x5a);
    GUID value = {0};
    CHECK(named->lpVtbl->GetId(named, &value) == S_OK && !memcmp(&value, &item_id, sizeof(value)));
    CHECK(named->lpVtbl->GetType(named, &value) == S_OK && !memcmp(&value, &item_type, sizeof(value)));

    CHECK(file->lpVtbl->Release(file) == 1);
    CHECK(named->lpVtbl->Release(named) == 0);
    CHECK(other->lpVtbl->Release(other) == 0);
    CHECK(en->lpVtbl->Release(en) == 1);
    ID3DXFileEnumObject *retained = NULL;
    CHECK(reference->lpVtbl->GetEnum(reference, &retained) == S_OK && retained == en);
    retained->lpVtbl->Release(retained);
    const void *raw = NULL, *twice = NULL;
    CHECK(reference->lpVtbl->Unlock(reference) == S_OK);
    CHECK(reference->lpVtbl->Lock(reference, &count, &raw) == S_OK && raw && count == 22);
    CHECK(reference->lpVtbl->Lock(reference, &count, &twice) == S_OK && twice == raw);
    const BYTE prefix[] = {1, 0, 2, 0, 0, 0, 254, 255, 3, 0, 4, 0, 5, 0};
    CHECK(!memcmp(raw, prefix, sizeof(prefix)));
    const char *label = NULL;
    memcpy(&label, (const BYTE *)raw + sizeof(prefix), sizeof(label));
    CHECK(label && !strcmp(label, "info"));
    CHECK(reference->lpVtbl->Unlock(reference) == S_OK);
    CHECK(reference->lpVtbl->Unlock(reference) == S_OK);
    CHECK(reference->lpVtbl->Release(reference) == 0);
    return 0;
}

static int verify_point(ID3DXFileEnumObject *en) {
    ID3DXFileData *item = NULL;
    CHECK(en->lpVtbl->GetChild(en, 0, &item) == S_OK);
    SIZE_T n = 0;
    const void *bytes = NULL;
    const float xy[] = {3, 4};
    CHECK(item->lpVtbl->Lock(item, &n, &bytes) == S_OK && n == sizeof(xy) && !memcmp(bytes, xy, n));
    item->lpVtbl->Unlock(item);
    item->lpVtbl->Release(item);
    return 0;
}

#ifdef PROBE_XFILE_VFS
static int read_both(ID3DXFile *file, const char *file_name) {
    WCHAR wide[MAX_PATH];
    CHECK(MultiByteToWideChar(CP_ACP, 0, file_name, -1, wide, MAX_PATH) > 0);
    ID3DXFileEnumObject *en = NULL;
    CHECK(file->lpVtbl->CreateEnumObject(file, file_name, D3DXF_FILELOAD_FROMFILE, &en) == S_OK);
    CHECK(!verify_point(en));
    CHECK(en->lpVtbl->Release(en) == 0);
    CHECK(file->lpVtbl->CreateEnumObject(file, wide, D3DXF_FILELOAD_FROMWFILE, &en) == S_OK);
    CHECK(!verify_point(en));
    CHECK(en->lpVtbl->Release(en) == 0);
    return 0;
}
static int from_files(ID3DXFile *file) {
    char dir[MAX_PATH], file_name[MAX_PATH];
    DWORD n = GetTempPathA(sizeof(dir), dir);
    CHECK(n > 0 && n < sizeof(dir));
    int chars = snprintf(file_name, sizeof(file_name), "%sd3dx-xfile-%lu-%lu.x", dir, GetCurrentProcessId(),
                         GetTickCount());
    CHECK(chars > 0 && (size_t)chars < sizeof(file_name));
    HANDLE h = CreateFileA(file_name, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD count = 0;
    BOOL written = WriteFile(h, binary, sizeof(binary), &count, NULL);
    BOOL closed = CloseHandle(h);
    int rc = (written && closed && count == sizeof(binary)) ? read_both(file, file_name) : 1;
    CHECK(DeleteFileA(file_name));
    CHECK(!rc);
    ID3DXFileEnumObject *en = NULL;
    CHECK(file->lpVtbl->CreateEnumObject(file, file_name, D3DXF_FILELOAD_FROMFILE, &en) ==
              D3DXFERR_FILENOTFOUND &&
          !en);
    return 0;
}
#endif

static int check_templates(Factory create) {
    ID3DXFile *source = NULL, *destination = NULL;
    ID3DXFileEnumObject *schema = NULL, *en = NULL;
    CHECK(create(&source) == S_OK && create(&destination) == S_OK);
    CHECK(in_memory(source, templated, sizeof(templated) - 1, &schema) == S_OK);
    CHECK(destination->lpVtbl->RegisterEnumTemplates(destination, schema) == S_OK);
    schema->lpVtbl->Release(schema);
    source->lpVtbl->Release(source);
    CHECK(in_memory(destination, binary, sizeof(binary), &en) == S_OK);
    CHECK(!verify_point(en));
    en->lpVtbl->Release(en);
    CHECK(in_memory(destination, binary, sizeof(binary) - 1, &en) == D3DXFERR_PARSEERROR && !en);
#ifdef PROBE_XFILE_MSZIP
    static const BYTE compressed[] = "xof 0303tzip0064"
                                     "\x21\0\0\0\x11\0\x15\0CK\x0b\xc8\xcf\xcc\x2b\x51\xa8\xa8"
                                     "\x54\xa8\x56\x30\xb6\x36\xb1\x56\xa8\x05\0";
    CHECK(in_memory(destination, compressed, sizeof(compressed) - 1, &en) == S_OK);
    CHECK(!verify_point(en));
    CHECK(en->lpVtbl->Release(en) == 0);
    BYTE broken[sizeof(compressed)];
    memcpy(broken, compressed, sizeof(compressed));
    broken[24] = 'X';
    CHECK(in_memory(destination, broken, sizeof(broken) - 1, &en) == D3DXFERR_BADFILETYPE && !en);
    CHECK(in_memory(destination, compressed, sizeof(compressed) - 2, &en) == D3DXFERR_BADFILETYPE && !en);
#endif
#ifdef PROBE_XFILE_VFS
    CHECK(!from_files(destination));
#endif
#ifdef PROBE_XFILE_RESOURCE
    D3DXF_FILELOADRESOURCE resource = {NULL, MAKEINTRESOURCEA(911), MAKEINTRESOURCEA(10)};
    CHECK(destination->lpVtbl->CreateEnumObject(destination, &resource, D3DXF_FILELOAD_FROMRESOURCE, &en) ==
          S_OK);
    CHECK(!verify_point(en));
    CHECK(en->lpVtbl->Release(en) == 0);
    resource.lpName = MAKEINTRESOURCEA(912);
    CHECK(destination->lpVtbl->CreateEnumObject(destination, &resource, D3DXF_FILELOAD_FROMRESOURCE, &en) ==
              D3DXFERR_RESOURCENOTFOUND &&
          !en);
#endif
    CHECK(destination->lpVtbl->Release(destination) == 0);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE h = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(h);
    Factory create = (void *)GetProcAddress(h, "D3DXFileCreate");
    CHECK(create);
    CHECK(!check_records(create));
    CHECK(!check_templates(create));
#ifdef PROBE_XFILE_ALIASES
    for (unsigned version = 24; version < 43; ++version) {
        char dll[32];
        int n = snprintf(dll, sizeof(dll), "d3dx9_%u.dll", version);
        CHECK(n > 0 && (size_t)n < sizeof(dll));
        HMODULE alias = LoadLibraryA(dll);
        CHECK(alias);
        Factory legacy = (void *)GetProcAddress(alias, "D3DXFileCreate");
        CHECK(legacy);
        CHECK(!check_templates(legacy));
        CHECK(FreeLibrary(alias));
    }
#endif
    CHECK(FreeLibrary(h));
    puts("PASS d3dx_xfile");
    return 0;
}
