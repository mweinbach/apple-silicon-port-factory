#define READONLY_CACHE 1
#define MIXED_PAGES 1
#define EXTENDED_FLAGS 1
#define FUNCTION_TYPES 1
#define OPERATORS 1
#define CHECK_PAGES 1
#undef _WIN32_WINNT
#include "check.h"

// MSVC x64 diagnostics. Representative inputs based on Wine 12.0-rc2
// dlls/ucrtbase/tests/cpp.c (Daniel Lehman, 2016) and dlls/msvcrt/tests/cpp.c
// (Jon Griffiths, 2003), LGPL-2.1-or-later.
#pragma pack(push, 1)
typedef struct {
    unsigned char guard;
    char *cache;
    char raw[96];
} Descriptor;
#pragma pack(pop)
typedef void *(*Alloc)(uintptr_t);
typedef void (*Release)(void *);
typedef const char *(*Name)(void *, SLIST_HEADER *);
typedef void (*Destroy)(SLIST_HEADER *);
typedef char *(*Basic)(char *, const char *, int, Alloc, Release, unsigned short);
typedef char *(*Extended)(char *, const char *, int, Alloc, Release, void *, unsigned long);
static volatile unsigned allocs, frees;
static void *acquire(uintptr_t n) {
    ++allocs;
    return HeapAlloc(GetProcessHeap(), 0, n);
}
static void *fail_alloc(uintptr_t n) {
    (void)n;
    return NULL;
}
static void release(void *mem) {
    if (mem && HeapFree(GetProcessHeap(), 0, mem))
        ++frees;
}
static const struct {
    const char *decorated, *expected;
    unsigned short flags;
} cases[] = {
    {"?read@Buf@@QEBAHXZ", "public: int __cdecl Buf::read(void)", 0x60},
    {"?read@Buf@@QEGBAHXZ", "public: int __cdecl Buf::read(void)const __ptr64& ", 0},
    {"?read@Buf@@QEGBAHXZ", "public: int Buf::read(void)const & ", 2},
    {"?take@Buf@@QEHAAX$$QEAH@Z", "public: void __cdecl Buf::take(int && __ptr64) __ptr64&& ", 0},
    {"?take@Buf@@QEHAAX$$QEAH@Z", "public: void Buf::take(int &&)&& ", 2},
    {"??$convert@VWidget@ui@@@util@@YAXXZ", "util::convert<ui::Widget>", 0x1000},
    {"??0?$Box@H@ui@@QEAA@XZ", "public: __cdecl ui::Box<int>::Box<int>(void)", 0},
    {"??1?$Box@H@ui@@UEAA@XZ", "public: virtual __cdecl ui::Box<int>::~Box<int>(void)", 0},
    {"?AU?$Iter@H$0A@$$V@@", "struct Iter<int,0>", 0x2000},
    {"??$make@$$T@ns@@YAX$$T@Z", "void __cdecl ns::make<std::nullptr_t>(std::nullptr_t)", 0},
    {"?$Pair@VOne@ns@@VTwo@2@", "Pair<class ns::One,class ns::Two>", 0},
    {"??__K_tag@@YAHI@Z", "int __cdecl operator \"\" _tag(unsigned int)", 0},
    {"?read@Buf@@QEG", "?read@Buf@@QEG", 0},
    // Freestanding x64 symbols compiled from array_symbols.cpp.
    {"?counts@@3PEAY02HEA", "int (* __ptr64 counts)[3]", 0},
    {"?callbacks@@3PEAY03P6AXF@ZEA", "void (__cdecl*(* __ptr64 callbacks)[4])(short)", 0},
    {"?inspect@@YAXPEAY138$$CBD@Z", "void __cdecl inspect(char const (* __ptr64)[4][9])", 0},
    {"??$capture@$$BY138$$CBD@@YAXXZ", "void __cdecl capture<char const [4][9]>(void)", 0},
    {"?read@@YAXAEAY02H@Z", "void __cdecl read(int (& __ptr64)[3])", 0},
    {"?take@@YAX$$QEAY02H@Z", "void take(int (&&)[3])", 2},
    {"?counts@@3PEAY0?2HEA", "?counts@@3PEAY0?2HEA", 0},
// Member declarators and qualifier order, including member_symbols.cpp.
#ifndef BEFORE_MEMBER_NAMES
    {"?p@@3PEQNode@@IEQ1@", "unsigned int Node::* __ptr64 __ptr64 p", 0},
    {"?t@@3RETNode@@IET1@", "unsigned int const volatile Node::* __ptr64 const volatile __ptr64 t", 0},
    {"?pass@@YAXPEQNode@@Y04H@Z", "void __cdecl pass(int (Node::* __ptr64)[5])", 0},
    {"?read@@YAXP8Node@@EBAHXZ@Z", "void __cdecl read(int (__cdecl Node::*)(void)const __ptr64)", 0},
    {"?scoped@@YAXP8Box@x@@EAAHF@ZPEQ12@N@Z",
     "void __cdecl scoped(int (__cdecl x::Box::*)(short) __ptr64,double x::Box::* __ptr64)", 0},
    {"??$run@XVNode@@@ns@@YA?AV?$Ret@X@@PEAVNode@@P82@EAAXXZ@Z",
     "class Ret<void> __cdecl ns::run<void,class Node>(class Node * __ptr64,void (__cdecl Node::*)(void) "
     "__ptr64)",
     0},
    {"?plain@@YAXPEIFAH@Z", "void __cdecl plain(int __unaligned * __ptr64 __restrict)", 0},
    {"?plain@@YAXPEIFAH@Z", "void cdecl plain(int unaligned * ptr64 restrict)", 1},
    {"?plain@@YAXPEIFAH@Z", "void plain(int *)", 2},
    {"?read@Buf@@QFCEXXZ", "public: void __thiscall Buf::read(void)volatile __unaligned ", 0},
    {"?store@@YAXP$AAVBox@@BE$AAV1@@Z", "void __cdecl store(class Box ^,class Box % __ptr64 volatile)", 0},
    {"?read@@YAXP89@EBAHXZ@Z", "?read@@YAXP89@EBAHXZ@Z", 0},
#endif
#ifdef OPERATORS
    // Compiled using the x64 MSVC ABI in ops_symbols.cpp.
    {"??$?DH@lib@@YAHAEBUScale@0@H@Z",
     "int __cdecl lib::operator*<int>(struct lib::Scale const & __ptr64,int)", 0},
    {"??$?0H@?$Wrapper@N@lib@@QEAA@H@Z",
     "public: __cdecl lib::Wrapper<double>::Wrapper<double><int>(int) __ptr64", 0},
    {"??$?BH@?$Wrapper@N@lib@@QEAAHXZ",
     "public: __cdecl lib::Wrapper<double>::operator<int> int(void) __ptr64", 0},
    {"??$?BH@?$Wrapper@N@lib@@QEAAHXZ", "lib::Wrapper<double>::operator<int> int", 0x1000},
    {"?advance@Local@?1??anchor@@YAHH@Z@SAHH@Z",
     "public: static int __cdecl `int __cdecl anchor(int)'::`2'::Local::advance(int)", 0},
    {"?advance@Local@?1??anchor@@YAHH@Z@SAHH@Z", "`anchor'::`2'::Local::advance", 0x1000},
    {"?ticks@?1??anchor@@YAHH@Z@4HA", "int `int __cdecl anchor(int)'::`2'::ticks", 0},
    {"??_7Box@@6BRight@@@", "const Box::`vftable'{for `Right'}", 0},
    {"??_9Box@@$BA@AA", "[thunk]: __cdecl Box::`vcall'{0,{flat}}' }'", 0},
    {"?value@Double@@W7EAAHXZ",
     "[thunk]:public: virtual int __cdecl Double::value`adjustor{8}' (void) __ptr64", 0},
    {"?value@Virtual@@$4PPPPPPPM@A@EAAHXZ",
     "[thunk]:public: virtual int __cdecl Virtual::value`vtordisp{4294967292,0}' (void) __ptr64", 0},
    {"?value@Double@@W", "?value@Double@@W", 0},
#endif
#ifdef FUNCTION_TYPES
    // Compiled C++20 inputs in function_symbols.cpp and managed methods
    // drawn from the Win64 vccorlib140 interface.
    {"??_DDer@@QEAAXXZ", "public: void __cdecl Der::`vbase destructor'(void) __ptr64", 0},
    {"?launch@@YAXU?$Work@$$A6AXXZ@@_N@Z", "void __cdecl launch(struct Work<void __cdecl(void)>,bool)", 0},
    {"?launch@@YAXU?$Work@$$A6AXXZ@@_N@Z", "void launch(struct Work<void __cdecl(void)>,bool)", 0x10},
    {"?inspect@@YAXAEBU?$Work@$$A6AHFI@Z@@@Z",
     "void __cdecl inspect(struct Work<int __cdecl(short,unsigned int)> const & __ptr64)", 0},
    {"?eight@@YAX_QPEB_Q@Z", "void __cdecl eight(char8_t,char8_t const * __ptr64)", 0},
    {"?wide@@YAX_L_M@Z", "void __cdecl wide(__int128,unsigned __int128)", 0},
    {"?x64@@YAXAEBU?$Work@$$A6QHFI@Z@@@Z",
     "void __cdecl x64(struct Work<int __vectorcall(short,unsigned int)> const & __ptr64)", 0},
    {"?GetType@Object@Platform@@QE$AAAPE$AAVType@2@XZ",
     "public: class Platform::Type ^ __ptr64 __cdecl Platform::Object::GetType(void) __ptr64", 0},
    {"?GetType@Object@Platform@@QE$AAAPE$AAVType@2@XZ",
     "public: class Platform::Type ^ __ptr64 __cdecl Platform::Object::GetType(void)", 0x60},
    {"??0COMException@Platform@@QE$AAA@HPE$AAVString@1@@Z",
     "public: __cdecl Platform::COMException::COMException(int,class Platform::String ^ __ptr64) __ptr64", 0},
    {"?foo@Bar@@QE$BAHXZ", "?foo@Bar@@QE$BAHXZ", 0},
    {".$$A6AXX", ".$$A6AXX", 0},
#endif
    {"??_R1A@?0A@EA@Carrier@@8", "Carrier::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x0},
    {"??_R1A@?0A@EA@Carrier@@8", "Carrier::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x1000},
    {"??_R1A@?0A@EA@Diamond@@8", "Diamond::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x0},
    {"??_R1A@?0A@EA@Diamond@@8", "Diamond::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x1000},
    {"??_R1A@?0A@EA@Left@@8", "Left::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x0},
    {"??_R1A@?0A@EA@Left@@8", "Left::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x1000},
    {"??_R1A@?0A@EA@Pair@@8", "Pair::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x0},
    {"??_R1A@?0A@EA@Pair@@8", "Pair::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x1000},
    {"??_R1A@?0A@EA@Right@@8", "Right::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x0},
    {"??_R1A@?0A@EA@Right@@8", "Right::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x1000},
    {"??_R1A@?0A@EA@Root@@8", "Root::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x0},
    {"??_R1A@?0A@EA@Root@@8", "Root::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x1000},
    {"??_R1A@?0A@EA@Side@@8", "Side::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x0},
    {"??_R1A@?0A@EA@Side@@8", "Side::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x1000},
    {"??_R1A@?0A@EA@exception@std@@8", "std::exception::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x0},
    {"??_R1A@?0A@EA@exception@std@@8", "std::exception::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x1000},
    {"??_R1A@?0A@EA@type_info@@8", "type_info::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x0},
    {"??_R1A@?0A@EA@type_info@@8", "type_info::`RTTI Base Class Descriptor at (0,-1,0,64)'", 0x1000},
    {"??_R1A@A@3FA@Root@@8", "Root::`RTTI Base Class Descriptor at (0,0,4,80)'", 0x0},
    {"??_R1A@A@3FA@Root@@8", "Root::`RTTI Base Class Descriptor at (0,0,4,80)'", 0x1000},
    {"??_R1BA@?0A@EA@Right@@8", "Right::`RTTI Base Class Descriptor at (16,-1,0,64)'", 0x0},
    {"??_R1BA@?0A@EA@Right@@8", "Right::`RTTI Base Class Descriptor at (16,-1,0,64)'", 0x1000},
    {"??_R1BA@?0A@EA@Side@@8", "Side::`RTTI Base Class Descriptor at (16,-1,0,64)'", 0x0},
    {"??_R1BA@?0A@EA@Side@@8", "Side::`RTTI Base Class Descriptor at (16,-1,0,64)'", 0x1000},
    {"??_R1A@?0A@", "??_R1A@?0A@", 0x0},
    {"??_R1@?0A@EA@Right@@8", "??_R1@?0A@EA@Right@@8", 0x0},
    {"??_R1A@?0A@EA@@8", "??_R1A@?0A@EA@@8", 0x0},
    {"??_R1BAAAAAAAA@?0A@EA@Right@@8", "??_R1BAAAAAAAA@?0A@EA@Right@@8", 0x0},
};
int main(void) {
    HMODULE crt[] = {LoadLibraryA("ucrtbase.dll"), LoadLibraryA("vcruntime140.dll")};
    CHECK(crt[0] && crt[1]);
    for (int i = 0; i < 2; ++i) {
        Name name = (void *)GetProcAddress(crt[i], "__std_type_info_name");
        Destroy destroy = (void *)GetProcAddress(crt[1 - i], "__std_type_info_destroy_list");
        Basic basic = (void *)GetProcAddress(crt[i], "__unDName");
        Extended extended = (void *)GetProcAddress(crt[i], "__unDNameEx");
        CHECK(name && destroy && basic && extended);
#ifdef EXTENDED_FLAGS
        // The seventh argument is an unsigned long on Win64. Neither
        // the basic entry nor its 16-bit flags can select these options.
        char supplied[96];
        const char *dotted = "?f.x@@YAXPEAH@Z";
        CHECK(basic(supplied, dotted, sizeof(supplied), acquire, release, 0) == supplied);
        CHECK(!strcmp(supplied, dotted));
        CHECK(extended(supplied, dotted, sizeof(supplied), acquire, release, NULL, 0x20000) == supplied);
        CHECK(!strcmp(supplied, dotted));
        CHECK(extended(supplied, dotted, sizeof(supplied), acquire, release, NULL, 0x10000) == supplied);
        CHECK(!strcmp(supplied, "void __cdecl f.x(int * __ptr64)"));
        CHECK(extended(supplied, dotted, sizeof(supplied), acquire, release, NULL, 0x30000) == supplied);
        CHECK(!strcmp(supplied, "void __cdecl f.x(int *)"));
        CHECK(extended(supplied, "?plain@@YAXPEIFAH@Z", sizeof(supplied), acquire, release, NULL, 0x20000) ==
              supplied);
        CHECK(!strcmp(supplied, "void __cdecl plain(int __unaligned * __restrict)"));
        char *allocated = extended(NULL, "PEAX", 0, acquire, release, NULL, 0x22000);
        CHECK(allocated && !strcmp(allocated, "void *"));
        release(allocated);
        CHECK(allocs == frees);
        puts("UCRT_CPP_NAMES: extended Win64 flag width");
#endif
        puts("UCRT_CPP_NAMES: RTTI base offsets");
        SLIST_HEADER list;
        InitializeSListHead(&list);
#ifdef CHECK_PAGES
        unsigned char *base = VirtualAlloc(NULL, 32768, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(base);
        unsigned char *boundary = base + 16384;
        DWORD old = 0;
        CHECK(VirtualProtect(boundary, 16384, PAGE_NOACCESS, &old));
        char out[8] = {0};
        memcpy(boundary - 3, ".H", 3);
        CHECK(basic(out, (char *)boundary - 3, 8, acquire, release, 0) == out && !strcmp(out, "int"));
        boundary[-1] = 'x';
        memset(out, 0x4a, sizeof(out));
        CHECK(!extended(out, (char *)boundary - 3, 8, acquire, release, NULL, 0));
        CHECK(out[0] == 0x4a && out[7] == 0x4a);
        CHECK(!basic((char *)boundary - 2, ".H", 4, acquire, release, 0));
        CHECK(boundary[-2] == 'H' && boundary[-1] == 'x');
        CHECK(basic((char *)boundary - 2, ".H", 2, acquire, release, 0) == (char *)boundary - 2);
        CHECK(boundary[-2] == 'i' && !boundary[-1]);
        unsigned char *cache = boundary - 12;
        memset(cache, 0, 8);
        memcpy(cache + 8, ".HHH", 4);
        CHECK(!name(cache, &list) && !QueryDepthSList(&list));
        CHECK(!name(boundary, &list) && !QueryDepthSList(&list));
        memcpy(cache + 8, ".H", 3);
        const char *view = name(cache, &list);
        CHECK(view && !strcmp(view, "int") && QueryDepthSList(&list) == 1);
#ifdef READONLY_CACHE
        unsigned char *fresh = base + 32;
        memset(fresh, 0, 16);
        memcpy(fresh + 8, ".H", 3);
        const char **aligned = (const char **)(base + 64);
        *aligned = view;
        DWORD before = 0;
        CHECK(VirtualProtect(base, 16384, PAGE_READONLY, &before));
        CHECK(name(cache, NULL) == view && name(aligned, &list) == view);
        CHECK(!name(fresh, &list) && QueryDepthSList(&list) == 1);
        CHECK(VirtualProtect(base, 16384, before, &before));
        CHECK(before == PAGE_READONLY && !*(const char **)fresh);
        puts("UCRT_CPP_NAMES: read-only type caches");
#endif
        destroy(&list);
        CHECK(!QueryDepthSList(&list));
        CHECK(VirtualProtect(boundary, 16384, old, &old));
        CHECK(VirtualFree(base, 0, MEM_RELEASE));
#ifdef MIXED_PAGES
        // A Windows page sharing a host page with a more restrictive
        // sibling. Perform no direct guest access until protection returns.
        for (int denied = 0; denied < 2; ++denied) {
            char *block = VirtualAlloc(NULL, 16384, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            CHECK(block);
            memset(block, 0x5a, 16384);
            char *page = block + 4096;
            char *inplace = block + 79;
            strcpy(inplace, "?f.x@@YAXPEAH@Z");
            DWORD protect = denied ? PAGE_NOACCESS : PAGE_READONLY;
            CHECK(VirtualProtect(page, 4096, protect, &old) && old == PAGE_READWRITE);
            CHECK(extended(inplace, inplace, 64, acquire, release, NULL, 0x30000) == inplace);
            CHECK(basic(page - 8, ".H", 4, acquire, release, 0) == page - 8);
            CHECK(!basic(page - 3, ".H", 4, acquire, release, 0));
            CHECK(!basic(page + 1, ".H", 4, acquire, release, 0));
            if (denied)
                CHECK(!basic(block + 12, page + 2, 4, acquire, release, 0));
            MEMORY_BASIC_INFORMATION mbi;
            CHECK(VirtualQuery(page, &mbi, sizeof(mbi)) == sizeof(mbi));
            CHECK(mbi.Protect == protect);
            CHECK(VirtualProtect(page, 4096, old, &old) && old == protect);
            CHECK(!strcmp(inplace, "void __cdecl f.x(int *)") && inplace[-1] == 0x5a);
            CHECK(!strcmp(page - 8, "int") && page[-9] == 0x5a && page[-4] == 0x5a);
            CHECK(page[-3] == 0x5a && page[-2] == 0x5a && page[-1] == 0x5a);
            CHECK(page[0] == 0x5a && page[1] == 0x5a && block[12] == 0x5a);
            CHECK(VirtualFree(block, 0, MEM_RELEASE));
        }
        puts("UCRT_CPP_NAMES: protected 4K siblings retain their permissions");
#endif
        char bytes[4] = {(char)0xfe, 'A', 0, 'x'};
        CHECK(basic(bytes, bytes, 3, acquire, release, 0) == bytes);
        CHECK((unsigned char)bytes[0] == 0xfe && bytes[1] == 'A' && !bytes[2] && bytes[3] == 'x');
        puts("UCRT_CPP_NAMES: page bounds and ANSI bytes");
#endif
        Descriptor d[2] = {{0xac, NULL, ".?AU?$Iter@H$0A@$$V@@"}, {0xbd, NULL, ".?AV?$Box@H@ui@@"}};
        const char *a = name(&d[0].cache, &list), *b = name(&d[1].cache, &list);
        CHECK(a && a == d[0].cache && !strcmp(a, "struct Iter<int,0>"));
        CHECK(b && b == d[1].cache && !strcmp(b, "class ui::Box<int>"));
        CHECK(name(&d[0].cache, &list) == a && name(&d[1].cache, &list) == b);
        CHECK(QueryDepthSList(&list) == 2 && d[0].guard == 0xac && d[1].guard == 0xbd);
        void *aa = (void *)((uintptr_t)a - 16), *bb = (void *)((uintptr_t)b - 16);
        CHECK(HeapValidate(GetProcessHeap(), 0, aa) && HeapValidate(GetProcessHeap(), 0, bb));
        destroy(&list);
        CHECK(!QueryDepthSList(&list));
        CHECK(!HeapValidate(GetProcessHeap(), 0, aa) && !HeapValidate(GetProcessHeap(), 0, bb));

        for (unsigned j = 0; j < sizeof(cases) / sizeof(*cases); ++j) {
            const char *raw = cases[j].decorated, *expected = cases[j].expected;
            unsigned short flags = cases[j].flags;
            char *buffer = basic(NULL, raw, 0, acquire, release, flags);
            CHECK(buffer && !strcmp(buffer, expected));
            release(buffer);
            CHECK(allocs && allocs == frees);
            unsigned len = (unsigned)strlen(expected);
            for (unsigned cap = 1; cap <= len + 2; ++cap) {
                unsigned count = cap - 1 < len ? cap - 1 : len;
                char data[256];
                memset(data, 0x78, sizeof(data));
                CHECK(extended(data + 1, raw, (int)cap, acquire, release, NULL, flags) == data + 1);
                CHECK(!memcmp(data + 1, expected, count) && data[1 + count] == 0);
                CHECK(data[0] == 0x78 && data[1 + cap] == 0x78 && allocs == frees);
            }
            CHECK(!extended(NULL, raw, 0, fail_alloc, release, NULL, flags));
            char guard[2] = {'a', 'b'};
            buffer = extended(guard, raw, 0, acquire, release, NULL, flags);
            CHECK(buffer && buffer != guard && !strcmp(buffer, expected));
            CHECK(guard[0] == 'a' && guard[1] == 'b');
            release(buffer);
            CHECK(allocs == frees);
        }
    }
    puts("PASS ucrt_cpp_names");
    return 0;
}
