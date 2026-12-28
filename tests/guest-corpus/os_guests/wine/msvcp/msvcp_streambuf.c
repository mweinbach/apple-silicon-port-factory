// x64 guest probe of MSVCP140/inbox aliases, stack arguments, narrow
// registers, unaligned guest cells and a native -> guest virtual call.
#undef _WIN32_WINNT
#include "check.h"

#define SHORT_BUF "?$basic_streambuf@GU?$char_traits@G@std@@@std@@"
#define RESOLVE(ret, local, spelling, ...)                                   \
    ret(WINAPI *local)(__VA_ARGS__) = (void *)GetProcAddress(dll, spelling); \
    CHECK(local != NULL)

typedef struct {
    int64_t off, pos, state;
} seek_result;

static seek_result *WINAPI seek_callback(void *self, seek_result *out, int64_t off, int way, int mode) {
    (void)self;
    seek_result value = {off, way, mode};
    memcpy(out, &value, sizeof(value));
    return out;
}

__attribute__((naked)) static unsigned short dirty_putback(void *entry, void *self, unsigned bits) {
    __asm__("movq %rcx, %rax\n\t"
            "movq %rdx, %rcx\n\t"
            "movl %r8d, %edx\n\t"
            "jmp *%rax");
}

static int streambuf(const WCHAR *name) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll != NULL);
    RESOLVE(void *, ctor, "??0" SHORT_BUF "IEAA@XZ", void *);
    RESOLVE(void, dtor, "??1" SHORT_BUF "UEAA@XZ", void *);
    RESOLVE(void, init, "?_Init@" SHORT_BUF "IEAAXPEAPEAG0PEAH001@Z", void *, void *, void *, void *, void *,
            void *, void *);
    RESOLVE(unsigned short, bump, "?sbumpc@" SHORT_BUF "QEAAGXZ", void *);
    RESOLVE(unsigned short, putback, "?sputbackc@" SHORT_BUF "QEAAGG@Z", void *, unsigned short);
    RESOLVE(int64_t, readn, "?sgetn@" SHORT_BUF "QEAA_JPEAG_J@Z", void *, void *, int64_t);
    RESOLVE(int64_t, writen, "?sputn@" SHORT_BUF "QEAA_JPEBG_J@Z", void *, const void *, int64_t);
    RESOLVE(seek_result *, seek, "?pubseekoff@" SHORT_BUF "QEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", void *,
            void *, int64_t, int, int);
    void **base = (void *)GetProcAddress(dll, "??_7" SHORT_BUF "6B@");
    CHECK(base != NULL);
    unsigned char object[106] = {0}, src[8] = {0}, dst[8] = {0};
    void *self = object + 1, **vptr;
    CHECK(ctor(self) == self);
    memcpy(&vptr, self, sizeof(vptr));
    CHECK(vptr == base);
    uint16_t input[3] = {0xfedc, 0x3412, 0xd800}, buf[4] = {0};
    memcpy(src + 1, input, sizeof(input));
    void *gf = src + 1, *gn = gf, *pf = dst + 1, *pn = pf;
    int gc = 3, pc = 2;
    init(self, &gf, &gn, &gc, &pf, &pn, &pc);
    CHECK(bump(self) == 0xfedc && gn == src + 3 && gc == 2);
    CHECK(dirty_putback((void *)putback, self, 0x5566fedc) == 0xfedc);
    CHECK(gn == src + 1 && gc == 3 && putback(self, 0xfedc) == 0xffff);
    CHECK(readn(self, buf, 4) == 3 && gc == 0);
    CHECK(memcmp(input, buf, sizeof(input)) == 0 && buf[3] == 0);
    CHECK(writen(self, buf, 3) == 2 && pc == 0 && pn == dst + 5);
    CHECK(memcmp(dst + 1, input, 4) == 0 && !dst[0] && !dst[5]);
    void *derived[15];
    memcpy(derived, base, sizeof(derived));
    derived[10] = (void *)seek_callback;
    vptr = derived;
    memcpy(self, &vptr, sizeof(vptr));
    seek_result result;
    CHECK(seek(self, &result, -0x100000012LL, -4, 0x41234567) == &result);
    CHECK(result.off == -0x100000012LL && result.pos == -4 && result.state == 0x41234567);
    memcpy(self, &base, sizeof(base));
    dtor(self);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(streambuf(L"msvcp140.dll") == 0);
    CHECK(streambuf(L"msvcp_win.dll") == 0);
    puts("streambuf ok");
    puts("PASS msvcp_streambuf");
    return 0;
}
