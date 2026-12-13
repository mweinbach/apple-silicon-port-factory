// Exercise the 5th Win64 parameter for _Mbrtowc and the four-byte state
// used by the VC8/9 managed C++ conversion wrappers and native CRT.
#undef _WIN32_WINNT
#include "check.h"

typedef int(WINAPI *Decode)(uint16_t *, const unsigned char *, size_t, int *, const void *);
typedef int(WINAPI *Encode)(unsigned char *, uint16_t, int *, const void *);

static int probe(const wchar_t *library, int managed) {
    HMODULE dll = LoadLibraryW(library);
    CHECK(dll);
    static const char *decoders[] = {"_Mbrtowc", "?_Mbrtowc@@YAHPEAGPEBD_KPEAHPEBU_Cvtvec@@@Z",
                                     "?_Mbrtowc@@YAHPEA_WPEBD_KPEAHPEBU_Cvtvec@@@Z"};
    static const char *encoders[] = {"_Wcrtomb", "__Wcrtomb_lk", "?_Wcrtomb@@YAHPEADGPEAHPEBU_Cvtvec@@@Z",
                                     "?_Wcrtomb@@YAHPEAD_WPEAHPEBU_Cvtvec@@@Z",
                                     "?__Wcrtomb_lk@@YAHPEAD_WPEAHPEBU_Cvtvec@@@Z"};
    uint8_t page_bytes[10], state_bytes[6], rune_bytes[4];
    memset(page_bytes, 0xcc, sizeof page_bytes);
    memset(state_bytes, 0xdd, sizeof state_bytes);
    memset(rune_bytes, 0xee, sizeof rune_bytes);
    int *state = (void *)(state_bytes + 1);
    uint16_t *rune = (void *)(rune_bytes + 1);
    void *cvt = page_bytes + 1;
    static const uint32_t japanese[] = {0x411, 932};
    static const uint8_t text[] = {0x82, 0xa0, 0x81, 0x20};
    memcpy(cvt, japanese, sizeof japanese);
    int st;
    uint16_t wc;
    for (int i = managed ? 1 : 0; i < (managed ? 3 : 1); ++i) {
        Decode decode = (void *)GetProcAddress(dll, decoders[i]);
        CHECK(decode);
        memset(state, 0, 4);
        CHECK(decode(rune, text, 1, state, cvt) == -2);
        memcpy(&st, state, 4);
        CHECK(st == 0x82);
        CHECK(decode(rune, text + 1, 1, state, cvt) == 2);
        memcpy(&st, state, 4);
        memcpy(&wc, rune, 2);
        CHECK(!st && wc == 0x3042);
        CHECK(decode(rune, text + 2, 2, state, cvt) == -1);
        memcpy(&wc, rune, 2);
        CHECK(wc == 0x3042);
    }
    for (int i = managed ? 2 : 0; i < (managed ? 5 : 2); ++i) {
        Encode encode = (void *)GetProcAddress(dll, encoders[i]);
        CHECK(encode);
        uint8_t out[5] = {0xcc, 0xcc, 0xcc, 0xcc, 0xcc};
        memset(state, 0x55, 4);
        memcpy(cvt, japanese, sizeof japanese);
        CHECK(encode(out, 0x3042, state, cvt) == 2);
        CHECK(out[0] == 0x82 && out[1] == 0xa0 && out[2] == 0xcc);
        memset(cvt, 0, 8);
        CHECK(encode(out, 0x3042, state, cvt) == -1);
        CHECK(out[0] == 0x82 && out[1] == 0xa0 && out[2] == 0xcc);
        CHECK(encode(out, 0xe9, state, cvt) == 1 && out[0] == 0xe9);
        memcpy(&st, state, 4);
        CHECK(st == 0x55555555);
    }
    CHECK(page_bytes[0] == 0xcc && page_bytes[9] == 0xcc);
    CHECK(state_bytes[0] == 0xdd && state_bytes[5] == 0xdd);
    CHECK(rune_bytes[0] == 0xee && rune_bytes[3] == 0xee);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(!probe(L"msvcm80.dll", 1));
    CHECK(!probe(L"msvcm90.dll", 1));
    CHECK(!probe(L"msvcp80.dll", 0));
    CHECK(!probe(L"msvcp90.dll", 0));
    puts("PASS msvcm_codepage");
    return 0;
}
