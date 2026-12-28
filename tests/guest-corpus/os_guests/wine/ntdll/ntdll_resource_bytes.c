#undef _WIN32_WINNT
#include "check.h"

/* All offsets in the tree are section-relative. The resource data
   entries use linker-resolved image RVAs into the separate .rdata. */
__asm__(".section .rsrc$01,\"dr\"\n"
        ".p2align 2\n"
        ".globl linked_resource_tree\n"
        "linked_resource_tree:\n"
        ".long 0,0,0,0x10001\n"
        ".long 0x80000000+(type_text-linked_resource_tree),0x80000000+(kind-linked_resource_tree)\n"
        ".long 10,0x80000000+(kind-linked_resource_tree)\n"
        "kind:\n"
        ".long 0,0,0,0x10001\n"
        ".long 0x80000000+(name_text-linked_resource_tree),0x80000000+(doc_languages-linked_resource_tree)\n"
        ".long 11,0x80000000+(id_languages-linked_resource_tree)\n"
        "doc_languages:\n"
        ".long 0,0,0,0x10000\n"
        ".long 0x409,doc_entry-linked_resource_tree\n"
        "id_languages:\n"
        ".long 0,0,0,0x20000\n"
        ".long 0x409,en_entry-linked_resource_tree\n"
        ".long 0x411,jp_entry-linked_resource_tree\n"
        "doc_entry:\n"
        ".rva doc_payload\n"
        ".long 5,0,0\n"
        "en_entry:\n"
        ".rva en_payload\n"
        ".long 4,0,0\n"
        "jp_entry:\n"
        ".rva jp_payload\n"
        ".long 3,0,0\n"
        "type_text:\n"
        ".short 6,0x43,0x55,0x53,0x54,0x4f,0x4d\n" /* CUSTOM */
        "name_text:\n"
        ".short 8,0x44,0x4f,0x43,0x55,0x4d,0x45,0x4e,0x54\n" /* DOCUMENT */
        ".section .rdata,\"dr\"\n"
        "doc_payload:\n"
        ".ascii \"notes\"\n"
        "en_payload:\n"
        ".ascii \"TEST\"\n"
        "jp_payload:\n"
        ".ascii \"jp!\"\n"
        ".text\n");
extern const unsigned char linked_resource_tree[];

static int verify_bytes(HMODULE module, HRSRC res, const char *want, DWORD bytes) {
    CHECK(res);
    CHECK(SizeofResource(module, res) == bytes);
    HGLOBAL handle = LoadResource(module, res);
    CHECK(handle);
    const void *data = LockResource(handle);
    CHECK(data && !memcmp(data, want, bytes));
    return 0;
}

int main(void) {
    HMODULE self = GetModuleHandleW(NULL);
    CHECK(self);
    HRSRC item = FindResourceA(NULL, "document", "custom");
    CHECK((const unsigned char *)item == linked_resource_tree + 0x78);
    CHECK(FindResourceW(self, L"DOCUMENT", L"CUSTOM") == item);
    CHECK(!verify_bytes(self, item, "notes", 5));
    HRSRC id = FindResourceA(self, MAKEINTRESOURCEA(11), MAKEINTRESOURCEA(10));
    CHECK(id == FindResourceW(self, L"#11", L"#10"));
    CHECK(!verify_bytes(NULL, id, "TEST", 4));
    HRSRC jp = FindResourceExW(self, MAKEINTRESOURCEW(10), MAKEINTRESOURCEW(11), 0x411);
    CHECK(jp != id && jp == FindResourceExA(self, "#10", "#11", 0x411));
    CHECK(!verify_bytes(self, jp, "jp!", 3));
    SetLastError(12345);
    CHECK(!FindResourceExW(self, MAKEINTRESOURCEW(10), MAKEINTRESOURCEW(11), 0x407));
    CHECK(GetLastError() == ERROR_RESOURCE_LANG_NOT_FOUND);
    CHECK(!FindResourceA(self, "#11", "#12"));
    CHECK(GetLastError() == ERROR_RESOURCE_TYPE_NOT_FOUND);
    CHECK(!FindResourceW(self, L"absent", L"CUSTOM"));
    CHECK(GetLastError() == ERROR_RESOURCE_NAME_NOT_FOUND);
    puts("PASS ntdll_resource_bytes");
    return 0;
}
