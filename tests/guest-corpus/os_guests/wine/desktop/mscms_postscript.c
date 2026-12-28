#undef _WIN32_WINNT
#include "check.h"
#include <icm.h>

#define BIND(api)                                                                  \
    __typeof__(&api) p##api = (__typeof__(&api))(void *)GetProcAddress(cms, #api); \
    CHECK(p##api != NULL)

static void be32(BYTE *p, DWORD n) {
    p[0] = (BYTE)(n >> 24);
    p[1] = (BYTE)(n >> 16);
    p[2] = (BYTE)(n >> 8);
    p[3] = (BYTE)n;
}

static void tag(BYTE *icc, unsigned i, const char *name, DWORD offset, DWORD length) {
    BYTE *entry = icc + 132 + i * 12;
    memcpy(entry, name, 4);
    be32(entry + 4, offset);
    be32(entry + 8, length);
}

static void xyz(BYTE *p, DWORD x, DWORD y, DWORD z) {
    memcpy(p, "XYZ ", 4);
    be32(p + 8, x);
    be32(p + 12, y);
    be32(p + 16, z);
}

int main(void) {
    HMODULE cms = LoadLibraryA("mscms.dll");
    CHECK(cms);
    BIND(OpenColorProfileW);
    BIND(GetPS2ColorRenderingIntent);
    BIND(GetPS2ColorRenderingDictionary);
    BIND(GetPS2ColorSpaceArray);
    BIND(CloseColorProfile);

    /* A synthetic matrix profile with shared gamma 2.0 TRCs. */
    BYTE icc[312] = {0};
    be32(icc, sizeof(icc));
    be32(icc + 8, 0x02100000u);
    memcpy(icc + 12, "mntrRGB XYZ ", 12);
    memcpy(icc + 36, "acsp", 4);
    be32(icc + 68, 0xf6d6);
    be32(icc + 72, 0x10000);
    be32(icc + 76, 0xd32d);
    be32(icc + 128, 7);
    tag(icc, 0, "rXYZ", 216, 20);
    xyz(icc + 216, 65536, 0, 0);
    tag(icc, 1, "gXYZ", 236, 20);
    xyz(icc + 236, 0, 65536, 0);
    tag(icc, 2, "bXYZ", 256, 20);
    xyz(icc + 256, 0, 0, 65536);
    tag(icc, 3, "rTRC", 276, 14);
    tag(icc, 4, "gTRC", 276, 14);
    tag(icc, 5, "bTRC", 276, 14);
    memcpy(icc + 276, "curv", 4);
    be32(icc + 284, 1);
    icc[288] = 2;
    tag(icc, 6, "wtpt", 292, 20);
    xyz(icc + 292, 0xf6d6, 65536, 0xd32d);
    PROFILE description = {PROFILE_MEMBUFFER, icc, sizeof(icc)};
    HPROFILE h = pOpenColorProfileW(&description, PROFILE_READ, 0, OPEN_EXISTING);
    CHECK(h != NULL);

    DWORD n = 0;
    BOOL binary = TRUE;
    BYTE buf[4096] = {0};
    CHECK(pGetPS2ColorRenderingIntent(h, INTENT_SATURATION, NULL, &n));
    CHECK(n == sizeof("/Saturation") - 1);
    CHECK(pGetPS2ColorRenderingIntent(h, INTENT_SATURATION, buf + 1, &n));
    CHECK(!memcmp(buf + 1, "/Saturation", n));
    CHECK(!pGetPS2ColorRenderingIntent(h, 4, NULL, &n) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pGetPS2ColorSpaceArray(h, 1, CSA_RGB, NULL, &n, &binary));
    CHECK(!binary && n > 64 && n < sizeof(buf) - 1);
    DWORD needed = n;
    memset(buf, 0x55, sizeof(buf));
    --n;
    CHECK(!pGetPS2ColorSpaceArray(h, 1, CSA_RGB, buf + 1, &n, &binary));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && n == needed);
    CHECK(buf[1] == 0x55 && buf[n] == 0x55);
    CHECK(pGetPS2ColorSpaceArray(h, 1, CSA_RGB, buf + 1, &n, &binary));
    CHECK(buf[0] == 0x55 && buf[n + 1] == 0x55 && !binary);
    buf[n + 1] = 0;
    CHECK(strstr((char *)buf + 1, "/CIEBasedDEF") && strstr((char *)buf + 1, "/CIEBasedABC"));
    CHECK(strstr((char *)buf + 1, "2 exp") && strstr((char *)buf + 1, "/MatrixABC [1 0 0 0 1 0 0 0 1]"));
    CHECK(!pGetPS2ColorSpaceArray(h, 1, CSA_A, NULL, &n, &binary));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    n = sizeof(buf) - 1;
    CHECK(pGetPS2ColorRenderingDictionary(h, 0, buf, &n, &binary));
    CHECK(n < sizeof(buf) && !binary);
    buf[n] = 0;
    CHECK(strstr((char *)buf, "/ColorRenderingType 1") && strstr((char *)buf, "0.5 exp"));
    CHECK(pCloseColorProfile(h));
    CHECK(!pGetPS2ColorRenderingIntent(h, 1, NULL, &n) && GetLastError() == ERROR_INVALID_HANDLE);

    /* Exercise an embedded ps2s dataType through both transport forms. */
    memset(icc + 128, 0, sizeof(icc) - 128);
    be32(icc + 128, 1);
    tag(icc, 0, "ps2s", 144, 22);
    memcpy(icc + 144, "data", 4);
    be32(icc + 152, 1);
    const BYTE payload[] = {0, 0, 0, 0, 1, 2, 3, 255, 21, 79};
    memcpy(icc + 156, payload, sizeof(payload));
    h = pOpenColorProfileW(&description, PROFILE_READ, 0, OPEN_EXISTING);
    CHECK(h != NULL);
    binary = TRUE;
    n = sizeof(buf);
    CHECK(pGetPS2ColorSpaceArray(h, 0, CSA_ABC, buf, &n, &binary));
    CHECK(binary && n == sizeof(payload) && !memcmp(buf, payload, n));
    binary = FALSE;
    n = sizeof(buf) - 1;
    CHECK(pGetPS2ColorSpaceArray(h, 0, CSA_ABC, buf, &n, &binary));
    CHECK(!binary && n < sizeof(buf));
    buf[n] = 0;
    CHECK(strstr((char *)buf, "z!<NB''i+~>"));
    CHECK(pCloseColorProfile(h));
    CHECK(FreeLibrary(cms));
    puts("PASS mscms_postscript");
    return 0;
}
