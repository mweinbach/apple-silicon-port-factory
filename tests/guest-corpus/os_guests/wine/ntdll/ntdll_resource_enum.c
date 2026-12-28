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

typedef struct {
    ULONG_PTR path[3];
    const void *data;
    ULONG size, reserved;
} record;
_Static_assert(sizeof(record) == 40, "Win64 resource record");
typedef LONG(WINAPI *enum_fn)(HMODULE, const ULONG_PTR *, ULONG, ULONG *, record *);
#define SHORT_BUFFER ((LONG)0xc0000004)
#define NO_RESOURCE ((LONG)0xc0000089)
#define ACCESS_VIOLATION ((LONG)0xc0000005)

int main(void) {
    HMODULE self = GetModuleHandleW(NULL);
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(self && ntdll);
    enum_fn list = (enum_fn)(void *)GetProcAddress(ntdll, "LdrEnumResources");
    CHECK(list);
    ULONG_PTR filter[] = {10, 11, 0x411};
    ULONG count = 0;
    record rows[7];
    memset(rows, 0xa5, sizeof rows);
    SetLastError(0x1861);
    CHECK(list(self, NULL, 0, &count, NULL) == SHORT_BUFFER);
    CHECK(count == 6);
    count = 1;
    CHECK(list(self, NULL, 0, &count, rows) == SHORT_BUFFER);
    CHECK(count == 6 && rows[1].size == 0xa5a5a5a5u);
    CHECK(rows[0].size == 5 && !memcmp(rows[0].data, "notes", 5));
    CHECK(!list(self, NULL, 0, &count, rows));
    CHECK(count == 6 && rows[6].size == 0xa5a5a5a5u);
    CHECK(rows[0].path[0] == (ULONG_PTR)(linked_resource_tree + 0xa8));
    CHECK(rows[0].path[1] == (ULONG_PTR)(linked_resource_tree + 0xb6));
    CHECK(rows[0].path[2] == 0x409 && rows[0].reserved == 0);
    for (int i = 0; i < 3; ++i) {
        CHECK(rows[i + 3].path[0] == 10);
        CHECK(rows[i + 3].path[1] == rows[i].path[1]);
        CHECK(rows[i + 3].data == rows[i].data);
    }
    CHECK(!list(self, filter, 1, &count, rows));
    CHECK(count == 3 && rows[0].path[0] == 10);
    CHECK(!list(self, filter, 2, &count, rows));
    CHECK(count == 2 && rows[0].path[2] == 0x409 && rows[1].path[2] == 0x411);
    CHECK(rows[0].size == 4 && !memcmp(rows[0].data, "TEST", 4));
    CHECK(!list(self, filter, 3, &count, rows));
    CHECK(count == 1 && rows[0].size == 3 && !memcmp(rows[0].data, "jp!", 3));
    CHECK(!list(self, filter, 99, &count, rows) && count == 1);
    filter[2] = 0x407;
    CHECK(!list(self, filter, 3, &count, rows) && count == 0);
    count = 7;
    CHECK(list(self, filter, 1, &count, NULL) == SHORT_BUFFER && count == 3);
    filter[0] = 18;
    CHECK(!list(self, filter, 1, &count, rows) && count == 0);
    CHECK(list(NULL, NULL, 0, &count, rows) == NO_RESOURCE && count == 0);
    CHECK(list(self, NULL, 1, &count, rows) == ACCESS_VIOLATION && count == 0);
    CHECK(GetLastError() == 0x1861);
    puts("PASS ntdll_resource_enum");
    return 0;
}
