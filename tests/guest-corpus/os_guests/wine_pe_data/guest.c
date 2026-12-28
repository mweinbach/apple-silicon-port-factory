// Compare actual PE bytes with a catalog built outside this Windows process.
// Retain one reference per DLL and revisit every address in reverse load order.
#undef _WIN32_WINNT
#include "check.h"
#include <fcntl.h>

struct module {
    const char *name;
    unsigned first, names, count, first_slot, slots, reserved;
};
struct key {
    const char *name;
    unsigned group;
    WORD primary;
    BYTE data;
};
struct slot {
    WORD number;
    unsigned owner;
};
#include "catalog.h"

#define COUNT(a) (sizeof(a) / sizeof((a)[0]))
static HMODULE loaded[COUNT(modules)];
static uintptr_t addresses[COUNT(keys)], objects[OBJECT_COUNT];
static unsigned names_seen, anonymous, fixed, data_seen, fixed_data, object_count, code_aliases;
static const char *current;
static unsigned ordinal;

static int contains(DWORD start, DWORD size, DWORD offset, size_t len) {
    return offset >= start && offset - start <= size && len <= size - (offset - start);
}

static int matches(IMAGE_DATA_DIRECTORY d, const BYTE *base, DWORD offset, const char *expected) {
    size_t len = strlen(expected) + 1;
    return contains(d.VirtualAddress, d.Size, offset, len) && !memcmp(base + offset, expected, len);
}

static int exact(uintptr_t base, DWORD rva, uintptr_t target) {
    return rva && rva <= UINTPTR_MAX - base && base + rva == target;
}

static int missing(HMODULE module, const char *name) {
    SetLastError(0xdeadbeef);
    return !GetProcAddress(module, name) && GetLastError() == ERROR_PROC_NOT_FOUND;
}

// Builtins use identical file and memory offsets. Read only the headers
// and export directory, leaving mutable sections such as .mrdata alone.
static int compare_file(HMODULE module, DWORD length) {
    char path[MAX_PATH];
    DWORD n = GetModuleFileNameA(module, path, sizeof(path));
    CHECK(n && n < sizeof(path));
    HANDLE file = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    BYTE bytes[4096];
    DWORD offset = 0;
    while (offset < length) {
        DWORD want = length - offset, got = 0;
        if (want > sizeof(bytes)) want = sizeof(bytes);
        if (!ReadFile(file, bytes, want, &got, NULL) || got != want ||
            memcmp(bytes, (const BYTE *)module + offset, want)) break;
        offset += got;
    }
    CHECK(CloseHandle(file) && offset == length);
    return 0;
}

// Verify guest protection metadata as well as the PE section flags.
static int image_page(HMODULE owner, const void *address, DWORD protect) {
    MEMORY_BASIC_INFORMATION info;
    return VirtualQuery(address, &info, sizeof(info)) == sizeof(info) &&
           info.AllocationBase == owner && info.Type == MEM_IMAGE &&
           info.State == MEM_COMMIT && info.Protect == protect;
}

static int inspect(unsigned index, int revisit) {
    static BYTE occupied[UINT16_MAX + 1], thunks[UINT16_MAX + 1];
    enum { NAMED = 1, FIXED = 2 };
    const struct module *m = modules + index;
    current = "<directory>";
    ordinal = 0;
    HMODULE h = LoadLibraryA(m->name);
    CHECK(h && GetModuleHandleA(m->name) == h);
    if (revisit) {
        CHECK(h == loaded[index] && FreeLibrary(h));
        CHECK(GetModuleHandleA(m->name) == h);
    } else {
        loaded[index] = h;
    }
    const BYTE *base = (const BYTE *)h;
    const IMAGE_DOS_HEADER *dos = (const void *)base;
    CHECK(dos->e_magic == IMAGE_DOS_SIGNATURE && dos->e_lfanew > 0 &&
          (DWORD)dos->e_lfanew <= 4096 - sizeof(IMAGE_NT_HEADERS64));
    const IMAGE_NT_HEADERS64 *nt = (const void *)(base + dos->e_lfanew);
    const IMAGE_OPTIONAL_HEADER64 *opt = &nt->OptionalHeader;
    CHECK(nt->Signature == IMAGE_NT_SIGNATURE && nt->FileHeader.Machine == IMAGE_FILE_MACHINE_AMD64);
    CHECK(nt->FileHeader.SizeOfOptionalHeader == sizeof(*opt) && opt->Magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC);
    CHECK(opt->ImageBase == (uintptr_t)h && opt->NumberOfRvaAndSizes > IMAGE_DIRECTORY_ENTRY_EXPORT);
    CHECK(nt->FileHeader.NumberOfSections >= 2 && opt->SizeOfHeaders <= opt->SizeOfImage);
    CHECK(contains(0, opt->SizeOfHeaders, dos->e_lfanew + sizeof(*nt),
                   nt->FileHeader.NumberOfSections * sizeof(IMAGE_SECTION_HEADER)));
    const IMAGE_SECTION_HEADER *text = IMAGE_FIRST_SECTION(nt) + 1;
    CHECK(!memcmp(text->Name, ".text", 6));
    CHECK((text->Characteristics & (IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_MEM_WRITE)) == IMAGE_SCN_MEM_EXECUTE);
    CHECK(contains(0, opt->SizeOfImage, text->VirtualAddress, text->Misc.VirtualSize));
    IMAGE_DATA_DIRECTORY d = opt->DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT];
    CHECK(d.VirtualAddress && d.Size >= sizeof(IMAGE_EXPORT_DIRECTORY));
    CHECK(contains(0, opt->SizeOfImage, d.VirtualAddress, d.Size));
    if (!revisit) {
        CHECK(!compare_file(h, d.VirtualAddress + d.Size));
        CHECK(image_page(h, base + d.VirtualAddress, PAGE_READONLY));
        if (text->Misc.VirtualSize) CHECK(image_page(h, base + text->VirtualAddress, PAGE_EXECUTE_READ));
    }
    const IMAGE_EXPORT_DIRECTORY *dir = (const void *)(base + d.VirtualAddress);
    CHECK(matches(d, base, dir->Name, m->name));
    CHECK(dir->Base && dir->Base + (uint64_t)dir->NumberOfFunctions <= UINT16_MAX + 1u);
    CHECK(dir->NumberOfNames == m->names);
    CHECK(contains(d.VirtualAddress, d.Size, dir->AddressOfFunctions, sizeof(DWORD) * dir->NumberOfFunctions));
    CHECK(contains(d.VirtualAddress, d.Size, dir->AddressOfNames, sizeof(DWORD) * dir->NumberOfNames));
    CHECK(contains(d.VirtualAddress, d.Size, dir->AddressOfNameOrdinals, sizeof(WORD) * dir->NumberOfNames));
    const DWORD *eat = (const void *)(base + dir->AddressOfFunctions);
    const DWORD *names = (const void *)(base + dir->AddressOfNames);
    const WORD *indices = (const void *)(base + dir->AddressOfNameOrdinals);
    memset(occupied, 0, dir->NumberOfFunctions);
    memset(thunks, 0, dir->NumberOfFunctions);
    for (unsigned j = 0; j < m->count; ++j) {
        unsigned key = m->first + j;
        const struct key *e = keys + key;
        current = e->name;
        ordinal = e->primary;
        DWORD ix;
        FARPROC lookup;
        if (j < m->names) {
            // The generated names are sorted independently of this PE.
            CHECK(matches(d, base, names[j], current));
            ix = indices[j];
            CHECK(ix < dir->NumberOfFunctions && !occupied[ix]);
            occupied[ix] = NAMED;
            CHECK(ordinal ? dir->Base + ix == ordinal : dir->Base + ix > m->reserved);
            lookup = GetProcAddress(h, current);
            if (!revisit) ++names_seen;
        } else {
            CHECK(*current == '#' && ordinal && missing(h, current));
            ix = ordinal - dir->Base;
            CHECK(ix < dir->NumberOfFunctions && !occupied[ix]);
            lookup = GetProcAddress(h, MAKEINTRESOURCEA(ordinal));
            if (!revisit) ++anonymous;
        }
        DWORD rva = eat[ix];
        CHECK(lookup && exact((uintptr_t)base, rva, (uintptr_t)lookup));
        uintptr_t addr = (uintptr_t)base + rva;
        CHECK(!contains(d.VirtualAddress, d.Size, rva, 1)); // not a forwarder string
        if (!revisit) addresses[key] = addr;
        CHECK(addresses[key] == addr && addresses[e->group] == addr);
        if (e->data) {
            // Runtime data lives at its host object, outside the PE. Read
            // one byte without assuming a size, alignment or object type.
            CHECK(!((uintptr_t)base & 0xffff) && rva >= opt->SizeOfImage);
            if (!revisit) {
                ++data_seen;
                if (e->group == key) {
                    MEMORY_BASIC_INFORMATION info;
                    CHECK(VirtualQuery((const void *)addr, &info, sizeof(info)) == sizeof(info));
                    CHECK(info.State == MEM_COMMIT && info.AllocationBase != h);
                    CHECK(info.Protect == PAGE_READONLY || info.Protect == PAGE_READWRITE);
                    CHECK(object_count < OBJECT_COUNT);
                    for (unsigned k = 0; k < object_count; ++k) CHECK(objects[k] != addr);
                    objects[object_count++] = addr;
                }
            }
            (void)*(const volatile BYTE *)addr;
        } else {
            // ARM64 hosts publish one 16-byte guest thunk per distinct
            // target in this DLL. Unrelated code must never share it.
            CHECK(contains(text->VirtualAddress, text->Misc.VirtualSize, rva, 16));
            DWORD offset = rva - text->VirtualAddress;
            CHECK(!(offset % 16) && offset / 16 < dir->NumberOfFunctions);
            CHECK(thunks[offset / 16] == (e->group != key));
            thunks[offset / 16] = 1;
            if (!revisit && e->group != key) ++code_aliases;
        }
    }
    // Multiple fixed slots can own one address. Only the first owns the name.
    for (unsigned j = 0; j < m->slots; ++j) {
        const struct slot *s = slots + m->first_slot + j;
        const struct key *e = keys + s->owner;
        current = e->name;
        ordinal = s->number;
        DWORD ix = ordinal - dir->Base;
        CHECK(ix < dir->NumberOfFunctions);
        CHECK(occupied[ix] == (e->primary == ordinal && s->owner < m->first + m->names ? NAMED : 0));
        occupied[ix] |= FIXED;
        CHECK(exact((uintptr_t)base, eat[ix], addresses[s->owner]));
        CHECK((uintptr_t)GetProcAddress(h, MAKEINTRESOURCEA(ordinal)) == addresses[s->owner]);
        if (!revisit) {
            ++fixed;
            fixed_data += e->data;
        }
    }
    current = "<unbound>";
    int checked_hole = 0, checked_auto = 0;
    for (DWORD j = 0; j < dir->NumberOfFunctions; ++j) {
        ordinal = dir->Base + j;
        CHECK((eat[j] != 0) == (occupied[j] != 0));
        if (ordinal <= m->reserved) {
            CHECK(!occupied[j] || (occupied[j] & FIXED));
            if (!occupied[j] && !checked_hole) {
                CHECK(missing(h, MAKEINTRESOURCEA(ordinal)));
                checked_hole = 1;
            }
        } else {
            CHECK(occupied[j] == NAMED);
            if (!checked_auto) {
                CHECK(missing(h, MAKEINTRESOURCEA(ordinal)));
                checked_auto = 1;
            }
        }
    }
    CHECK(missing(h, "pe_probe_missing_export"));
    CHECK(missing(h, MAKEINTRESOURCEA(0)));
    if (m->reserved < UINT16_MAX) CHECK(missing(h, MAKEINTRESOURCEA(UINT16_MAX)));
    return 0;
}

// Return only addresses actually read from validated PE export slots.
static uintptr_t raw(const char *dll, const char *name) {
    for (unsigned i = 0; i < COUNT(modules); ++i) {
        const struct module *m = modules + i;
        if (strcmp(m->name, dll)) continue;
        for (unsigned j = 0; j < m->names; ++j)
            if (!strcmp(keys[m->first + j].name, name)) return addresses[m->first + j];
    }
    return 0;
}

__declspec(dllimport) extern volatile DWORD gdwDPlaySPRefCount;
__declspec(dllimport) extern volatile DWORD pe_ref_ordinal;

static int data_identity(void) {
    // Force both IAT entries to be read. Distinct extern names can otherwise
    // be assumed to describe distinct objects during C optimization.
    volatile uintptr_t named = (uintptr_t)&gdwDPlaySPRefCount;
    volatile uintptr_t numbered = (uintptr_t)&pe_ref_ordinal;
    volatile DWORD *ref = (void *)raw("dplayx.dll", "gdwDPlaySPRefCount");
    CHECK(ref && named == (uintptr_t)ref && numbered == (uintptr_t)ref);
    DWORD saved = *ref;
    *ref = saved ^ 0x55aa1234u;
    int ok = gdwDPlaySPRefCount == (saved ^ 0x55aa1234u);
    pe_ref_ordinal = saved;
    CHECK(ok && *ref == saved);

    const GUID iid = {0x8d33f740, 0xcf58, 0x11ce, {0xa8, 0x9d, 0, 0xaa, 0, 0x6c, 0xad, 0xc5}};
    const GUID *text = (const void *)raw("riched20.dll", "IID_ITextServices");
    CHECK(text && (uintptr_t)text == raw("msftedit.dll", "IID_ITextServices"));
    CHECK(!memcmp(text, &iid, sizeof(iid)));
    const DWORD *version = (const void *)raw("d3d12core.dll", "D3D12SDKVersion");
    CHECK(version && *version == 619);

    // A clone could agree across raw EAT and dynamic lookup, but cannot
    // survive these writes in both directions through the CRT itself.
    volatile int *mode = (void *)raw("msvcrt.dll", "_fmode");
    int *(__cdecl *accessor)(void) = (void *)raw("ucrtbase.dll", "__p__fmode");
    int (__cdecl *get)(int *) = (void *)raw("msvcrt.dll", "_get_fmode");
    int (__cdecl *set)(int) = (void *)raw("msvcr120.dll", "_set_fmode");
    CHECK(mode && get && set && accessor && accessor() == mode);
    CHECK(raw("msvcr120.dll", "_fmode") == (uintptr_t)mode);
    int prior = *mode, value = -1;
    *mode = _O_BINARY;
    ok = get(&value) == 0 && value == _O_BINARY;
    ok = ok && set(_O_TEXT) == 0 && *mode == _O_TEXT;
    *mode = prior;
    CHECK(ok && get(&value) == 0 && value == prior);
    printf("PE CRT data=%llx\n", (unsigned long long)(uintptr_t)mode);
    return 0;
}

int main(void) {
    CHECK(!contains(40, 64, 39, 1) && !contains(40, 64, 104, 1) && contains(40, 64, 103, 1));
    CHECK(!contains(0, UINT32_MAX, UINT32_MAX - 2, 4));
    CHECK(!exact(0x1000, 0, 0x1000) && !exact(UINTPTR_MAX - 1, 3, 1));
    CHECK(!exact(0x1000, 0x20, 0x100001020ull) && exact(0x1000, 0xfffffffe, 0x100000ffeull));
    for (unsigned pass = 0; pass < 2; ++pass) {
        for (unsigned i = 0; i < COUNT(modules); ++i) {
            unsigned index = pass ? COUNT(modules) - 1 - i : i;
            if (inspect(index, pass)) {
                fprintf(stderr, "FAIL: pass %u %s!%s #%u\n", pass, modules[index].name, current, ordinal);
                return 1;
            }
        }
    }
    CHECK(!data_identity());
    printf("PE modules=%u names=%u slots=%u anonymous=%u data=%u fixed_data=%u objects=%u code_aliases=%u\n",
           (unsigned)COUNT(modules), names_seen, fixed, anonymous, data_seen, fixed_data, object_count, code_aliases);
    puts("PASS wine_pe_data");
    return 0;
}
