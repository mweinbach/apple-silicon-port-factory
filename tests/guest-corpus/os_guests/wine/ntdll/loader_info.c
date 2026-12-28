#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

typedef struct {
    USHORT length, maximum;
    WCHAR *buffer;
} unicode;
typedef struct {
    LIST_ENTRY load, memory, init;
    HMODULE module;
    void *entry;
    ULONG size;
    unicode full_name, base_name;
    ULONG flags;
    USHORT load_count, tls_index;
} ldr;
typedef struct {
    HANDLE section;
    HMODULE mapped, image;
    ULONG size, flags;
    USHORT load_index, init_index, load_count, name_offset;
    char name[256];
} info;
typedef struct {
    ULONG count;
    info modules[1];
} module_list;
_Static_assert(offsetof(ldr, module) == 0x30 && offsetof(ldr, flags) == 0x68, "LDR x64");
_Static_assert(sizeof(info) == 0x128 && offsetof(info, name) == 0x28, "module x64");
_Static_assert(offsetof(module_list, modules) == 8, "module array x64");

typedef void(WINAPI *callback_fn)(ldr *, void *, BOOLEAN *);
typedef LONG(WINAPI *enum_fn)(void *, callback_fn, void *);
typedef LONG(WINAPI *query_fn)(void *, ULONG, ULONG *);
typedef LONG(WINAPI *disable_fn)(HMODULE);
typedef void *(WINAPI *find_fn)(HMODULE, const char *);

typedef struct {
    HMODULE ntdll, plugin;
    ULONG count, invalid, abort_after;
    ldr *nt, *dll;
} state;
static void WINAPI collect(ldr *entry, void *ctx, BOOLEAN *stop) {
    state *s = ctx;
    if (!entry || !stop || *stop || !entry->module || !entry->size || !entry->base_name.buffer ||
        !entry->base_name.length) {
        s->invalid++;
        return;
    }
    s->count++;
    if (entry->module == s->ntdll) {
        s->nt = entry;
        if (entry->base_name.length != 18 || GetModuleHandleW(L"ntdll.dll") != entry->module)
            s->invalid++;
    }
    if (entry->module == s->plugin)
        s->dll = entry;
    *stop = s->abort_after == s->count;
}

#define BIND(var, type, proc)                              \
    type var = (type)(void *)GetProcAddress(ntdll, #proc); \
    CHECK(var)
#define INVALID ((LONG)0xc000000d)
#define NOT_FOUND ((LONG)0xc0000135)
#define SHORT_BUFFER ((LONG)0xc0000004)
#define SENTINEL 0x00112233u

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    BIND(enumerate, enum_fn, LdrEnumerateLoadedModules);
    BIND(query, query_fn, LdrQueryProcessModuleInformation);
    BIND(disable, disable_fn, LdrDisableThreadCalloutsForDll);
    BIND(find, find_fn, RtlFindExportedRoutineByName);
    void *version = (void *)GetProcAddress(ntdll, "RtlGetVersion");
    CHECK(version);
    HMODULE plugin = LoadLibraryA("version.dll");
    CHECK(plugin);
    SetLastError(SENTINEL);
    CHECK(find(ntdll, "RtlGetVersion") == version);
    CHECK(!find(ntdll, "rtlgetversion"));
    CHECK(!find(ntdll, "NoSuchDirectExport"));
    CHECK(!find((HMODULE)((uintptr_t)ntdll | 1), "RtlGetVersion"));
    CHECK(disable(NULL) == NOT_FOUND);
    CHECK(disable((HMODULE)((uintptr_t)plugin | 1)) == NOT_FOUND);
    CHECK(!disable(plugin));
    CHECK(GetLastError() == SENTINEL);

    state ctx = {.ntdll = ntdll, .plugin = plugin, .abort_after = 1};
    CHECK(enumerate((void *)1, collect, &ctx) == INVALID);
    CHECK(enumerate(NULL, NULL, &ctx) == INVALID);
    CHECK(!ctx.count);
    CHECK(!enumerate(NULL, collect, &ctx));
    CHECK(!ctx.invalid && ctx.count == 1);
    ctx = (state){.ntdll = ntdll, .plugin = plugin};
    CHECK(!enumerate(NULL, collect, &ctx));
    CHECK(!ctx.invalid && ctx.count > 1 && ctx.nt && ctx.dll);
    CHECK((uintptr_t)version >= (uintptr_t)ntdll && (uintptr_t)version - (uintptr_t)ntdll < ctx.nt->size);
    CHECK(ctx.dll->flags & 0x40000);

    ULONG needed = 0, reported = 0, count = 0;
    CHECK(query(NULL, 0, &needed) == SHORT_BUFFER);
    CHECK(needed == 8 + sizeof(info) * ctx.count && needed < 16 * 1024 * 1024);
    unsigned char *bytes = malloc(needed + 2);
    CHECK(bytes);
    memset(bytes, 0x5a, needed + 2);
    CHECK(query(bytes + 1, needed - 4, &reported) == SHORT_BUFFER && reported == needed);
    memcpy(&count, bytes + 1, sizeof(count));
    CHECK(count + 1 == ctx.count && bytes[needed - 3] == 0x5a);
    CHECK(!query(bytes + 1, needed, NULL));
    CHECK(bytes[0] == 0x5a && bytes[needed + 1] == 0x5a);
    memcpy(&count, bytes + 1, sizeof(count));
    CHECK(count == ctx.count);
    int found = 0, found_plugin = 0;
    for (ULONG i = 0; i < count; ++i) {
        info item;
        memcpy(&item, bytes + 9 + i * sizeof(info), sizeof(info));
        CHECK(item.image && item.image == item.mapped && item.load_index == i);
        CHECK(item.size && item.load_count && item.name_offset < 256 && !item.name[255]);
        if (item.image == ntdll) {
            CHECK(item.size == ctx.nt->size && item.flags == ctx.nt->flags);
            CHECK(!_stricmp(item.name + item.name_offset, "ntdll.dll"));
            ++found;
        }
        if (item.image == plugin) {
            CHECK(item.flags & 0x40000);
            CHECK(!_stricmp(item.name + item.name_offset, "version.dll"));
            ++found_plugin;
        }
    }
    CHECK(found == 1 && found_plugin == 1);
    free(bytes);
    CHECK(FreeLibrary(plugin));
    puts("PASS loader_info");
    return 0;
}
