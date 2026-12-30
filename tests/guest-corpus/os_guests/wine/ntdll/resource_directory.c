#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef IMAGE_RESOURCE_DIRECTORY dir;
typedef struct {
    dir root;
    DWORD named_type, named_target, type_id, type_target;
    dir type;
    DWORD name_id, name_target;
    dir name;
    DWORD language, leaf;
    IMAGE_RESOURCE_DATA_ENTRY data;
    WORD length;
    WCHAR string[3];
} tree;

#define SUB(field) (0x80000000u | (DWORD)offsetof(tree, field))
__attribute__((section(".rsrc$01"), used, aligned(4))) static const tree resources = {
    .root = {.NumberOfNamedEntries = 1, .NumberOfIdEntries = 1},
    .named_type = SUB(length),
    .named_target = SUB(type),
    .type_id = 10,
    .type_target = SUB(type),
    .type = {.NumberOfIdEntries = 1},
    .name_id = 11,
    .name_target = SUB(name),
    .name = {.NumberOfIdEntries = 1},
    .language = 0x0409,
    .leaf = offsetof(tree, data),
    .length = 3,
    .string = {'A', 'b', 'c'},
};

typedef struct {
    ULONG_PTR type, name;
    ULONG language;
} query;
typedef LONG(WINAPI *lookup_fn)(HMODULE, const query *, ULONG, const dir **);

int main(void) {
    HMODULE self = GetModuleHandleW(NULL);
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(self && ntdll);
    lookup_fn lookup = (lookup_fn)(void *)GetProcAddress(ntdll, "LdrFindResourceDirectory_U");
    CHECK(lookup);
    const dir *out = NULL;
    SetLastError(0x12345678);
    CHECK(!lookup(self, NULL, 0, &out) && out == &resources.root);
    query info = {10, 11, 0x0409};
    CHECK(!lookup(self, &info, 1, &out) && out == &resources.type);
    CHECK(!lookup(self, &info, 2, &out) && out == &resources.name);
    CHECK(lookup(self, &info, 3, &out) == (LONG)0xc0000204 && out == &resources.name);
    CHECK(lookup(self, &info, 4, &out) == (LONG)0xc000000d && out == &resources.name);
    info.type = (ULONG_PTR)L"Abc";
    CHECK(!lookup(self, &info, 1, &out) && out == &resources.type);
    info.name = 13;
    CHECK(lookup(self, &info, 2, &out) == (LONG)0xc000008b && out == &resources.type);
    info.type = (ULONG_PTR)L"abc";
    CHECK(lookup(self, &info, 1, &out) == (LONG)0xc000008a && out == &resources.type);
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    CHECK(k32 != NULL);
    CHECK(lookup(k32, NULL, 0, &out) == (LONG)0xc0000089 && out == &resources.type);
    const dir *nt_root = NULL;
    CHECK(!lookup(ntdll, NULL, 0, &nt_root) && nt_root != NULL);
    CHECK(GetLastError() == 0x12345678);
    puts("PASS resource_directory");
    return 0;
}
