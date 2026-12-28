// Read PE data addresses directly and call NDR32 methods through the
// exported routine tables. Executable pointers must belong to this PE.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>

static void *export_address(HMODULE mod, const char *name, int code) {
    const BYTE *base = (const BYTE *)mod;
    const IMAGE_DOS_HEADER *dos = (const IMAGE_DOS_HEADER *)base;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE) return NULL;
    const IMAGE_NT_HEADERS64 *nt = (const IMAGE_NT_HEADERS64 *)(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE || nt->OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC)
        return NULL;
    DWORD rva = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT].VirtualAddress;
    if (!rva) return NULL;
    const IMAGE_EXPORT_DIRECTORY *dir = (const IMAGE_EXPORT_DIRECTORY *)(base + rva);
    const DWORD *names = (const DWORD *)(base + dir->AddressOfNames);
    const DWORD *addresses = (const DWORD *)(base + dir->AddressOfFunctions);
    const WORD *indices = (const WORD *)(base + dir->AddressOfNameOrdinals);
    for (DWORD i=0; i<dir->NumberOfNames; ++i) {
        if (strcmp(name, (const char *)base + names[i])) continue;
        if (indices[i] >= dir->NumberOfFunctions) return NULL;
        DWORD offset = addresses[indices[i]];
        if (!offset) return NULL;
        void *value = (void *)((uintptr_t)base + offset);
        if ((void *)GetProcAddress(mod,name) != value) return NULL;
        if (!code) return value;
        if (offset >= nt->OptionalHeader.SizeOfImage) return NULL;
        const IMAGE_SECTION_HEADER *section = IMAGE_FIRST_SECTION(nt);
        for (unsigned n=0; n<nt->FileHeader.NumberOfSections; ++n) {
            if (offset >= section[n].VirtualAddress
                && offset-section[n].VirtualAddress < section[n].Misc.VirtualSize
                && (section[n].Characteristics & IMAGE_SCN_MEM_EXECUTE))
                return value;
        }
    }
    return NULL;
}

typedef BYTE *(WINAPI *marshal_t)(PMIDL_STUB_MESSAGE, BYTE *, const BYTE *);
typedef BYTE *(WINAPI *unmarshal_t)(PMIDL_STUB_MESSAGE, BYTE **, const BYTE *, BYTE);
typedef void (WINAPI *size_t_fn)(PMIDL_STUB_MESSAGE, BYTE *, const BYTE *);
typedef UINT (WINAPI *width_t)(BYTE);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    const BYTE *align = export_address(rpc,"SimpleTypeAlignment",0);
    const BYTE *memory = export_address(rpc,"SimpleTypeMemorySize",0);
    const BYTE *wire = export_address(rpc,"SimpleTypeBufferSize",0);
    CHECK(align && memory && wire);
    CHECK(align[8] == 4 && wire[0x0b] == 8 && memory[0x0b] == 8);
    CHECK(wire[0x0d] == 2 && memory[0x0d] == 4);
    CHECK(wire[0xb8] == 4 && memory[0xb8] == 8);
    width_t get_size = (width_t)export_address(rpc,"NdrGetSimpleTypeMemorySize",1);
    CHECK(get_size && get_size(0xb8) == memory[0xb8]);
    const marshal_t *marshal = export_address(rpc,"pfnMarshallRoutines",0);
    const unmarshal_t *unmarshal = export_address(rpc,"pfnUnmarshallRoutines",0);
    const size_t_fn *size = export_address(rpc,"pfnSizeRoutines",0);
    const size_t_fn *release = export_address(rpc,"pfnFreeRoutines",0);
    CHECK(marshal && unmarshal && size && release);
    CHECK(!marshal[0] && !release[0x22]);
    CHECK(marshal[8] && (void *)marshal[8] == export_address(rpc,"NdrTypeMarshall",1));
    CHECK(size[8] && (void *)size[8] == export_address(rpc,"NdrTypeSize",1));
    CHECK(unmarshal[8] && (void *)unmarshal[8] == export_address(rpc,"NdrTypeUnmarshall",1));
    CHECK(release[8] && (void *)release[8] == export_address(rpc,"NdrTypeFree",1));
    CHECK(marshal[0x1d] && (void *)marshal[0x1d] == export_address(rpc,"NdrFixedArrayMarshall",1));
    CHECK(marshal[0xb4] && marshal[0xb4] == marshal[0x34]);
    CHECK((void *)marshal[0xb4] == export_address(rpc,"NdrUserMarshalMarshall",1));
    ULONG words[4] = {0xcc,0,0,0xfeed};
    BYTE format = 8;
    BYTE *buffer = (BYTE *)words;
    MIDL_STUB_MESSAGE stub = {.Buffer=buffer+1,.BufferStart=buffer,.BufferEnd=buffer+12,
                               .BufferLength=1,.IsClient=TRUE};
    ULONG input = 0x81234567, output = 0;
    BYTE *dest = (BYTE *)&output;
    size[8](&stub,(BYTE *)&input,&format);
    CHECK(stub.BufferLength == 8);
    CHECK(!marshal[8](&stub,(BYTE *)&input,&format));
    CHECK(words[1] == input && stub.Buffer == buffer+8 && words[0] == 0xcc);
    stub.Buffer = buffer+1;
    CHECK(!unmarshal[8](&stub,&dest,&format,FALSE));
    CHECK(output == input && dest == (BYTE *)&output && stub.Buffer == buffer+8);
    release[8](&stub,dest,&format);
    BYTE array[] = {1,2,3,4};
    BYTE array_format[] = {0x1d,0,4,0,1,0x5b};
    CHECK(!marshal[0x1d](&stub,array,array_format));
    CHECK(stub.Buffer == buffer+12 && words[2] == 0x04030201 && words[3] == 0xfeed);
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_tables");
    return 0;
}
