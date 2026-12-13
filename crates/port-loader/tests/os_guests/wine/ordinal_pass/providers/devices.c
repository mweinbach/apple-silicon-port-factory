// Synthetic PC/SC card-type database, card location, and HID helper checks.
#undef _WIN32_WINNT
#include "check.h"
#include <winscard.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress(lib, #name); CHECK(p##name)

typedef ULONG (WINAPI *fn_HidD_Hello)(char *, ULONG);
typedef LONG (WINAPI *fn_SCardEstablishContext)(DWORD, LPCVOID, LPCVOID, LPSCARDCONTEXT);
typedef LONG (WINAPI *fn_SCardReleaseContext)(SCARDCONTEXT);
typedef LONG (WINAPI *fn_SCardFreeMemory)(SCARDCONTEXT, LPCVOID);
typedef LONG (WINAPI *fn_SCardIntroduceReaderA)(SCARDCONTEXT, LPCSTR, LPCSTR);
typedef LONG (WINAPI *fn_SCardForgetReaderA)(SCARDCONTEXT, LPCSTR);
typedef LONG (WINAPI *fn_SCardListCardsA)(SCARDCONTEXT, LPCBYTE, LPCGUID, DWORD, LPSTR, LPDWORD);
typedef LONG (WINAPI *fn_SCardIntroduceCardTypeA)(SCARDCONTEXT, LPCSTR, LPCGUID, LPCGUID, DWORD, LPCBYTE, LPCBYTE, DWORD);
typedef LONG (WINAPI *fn_SCardIntroduceCardTypeW)(SCARDCONTEXT, LPCWSTR, LPCGUID, LPCGUID, DWORD, LPCBYTE, LPCBYTE, DWORD);
typedef LONG (WINAPI *fn_SCardForgetCardTypeA)(SCARDCONTEXT, LPCSTR);
typedef LONG (WINAPI *fn_SCardForgetCardTypeW)(SCARDCONTEXT, LPCWSTR);
typedef LONG (WINAPI *fn_SCardGetProviderIdA)(SCARDCONTEXT, LPCSTR, LPGUID);
typedef LONG (WINAPI *fn_SCardGetProviderIdW)(SCARDCONTEXT, LPCWSTR, LPGUID);
typedef LONG (WINAPI *fn_SCardListInterfacesA)(SCARDCONTEXT, LPCSTR, LPGUID, LPDWORD);
typedef LONG (WINAPI *fn_SCardListInterfacesW)(SCARDCONTEXT, LPCWSTR, LPGUID, LPDWORD);
typedef LONG (WINAPI *fn_SCardGetCardTypeProviderNameA)(SCARDCONTEXT, LPCSTR, DWORD, LPSTR, LPDWORD);
typedef LONG (WINAPI *fn_SCardGetCardTypeProviderNameW)(SCARDCONTEXT, LPCWSTR, DWORD, LPWSTR, LPDWORD);
typedef LONG (WINAPI *fn_SCardSetCardTypeProviderNameA)(SCARDCONTEXT, LPCSTR, DWORD, LPCSTR);
typedef LONG (WINAPI *fn_SCardSetCardTypeProviderNameW)(SCARDCONTEXT, LPCWSTR, DWORD, LPCWSTR);
typedef LONG (WINAPI *fn_SCardLocateCardsA)(SCARDCONTEXT, LPCSTR, LPSCARD_READERSTATEA, DWORD);
typedef LONG (WINAPI *fn_SCardLocateCardsW)(SCARDCONTEXT, LPCWSTR, LPSCARD_READERSTATEW, DWORD);
typedef LONG (WINAPI *fn_SCardLocateCardsByATRA)(SCARDCONTEXT, LPSCARD_ATRMASK, DWORD, LPSCARD_READERSTATEA, DWORD);
typedef LONG (WINAPI *fn_SCardLocateCardsByATRW)(SCARDCONTEXT, LPSCARD_ATRMASK, DWORD, LPSCARD_READERSTATEW, DWORD);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE hid = LoadLibraryA("hid.dll");
    CHECK(hid);
    GET(hid, fn_HidD_Hello, HidD_Hello);
    CHECK(pHidD_Hello(NULL, 0) == 7);
    SetLastError(0);
    CHECK(pHidD_Hello(NULL, 7) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
    unsigned char hbuf[16];
    memset(hbuf, 0xA5, sizeof(hbuf));
    CHECK(pHidD_Hello((char *)(hbuf + 1), 15) == 7);
    CHECK(memcmp(hbuf + 1, "Hello\n\0", 7) == 0 && hbuf[0] == 0xA5 && hbuf[8] == 0xA5);
    memset(hbuf, 0x5A, sizeof(hbuf));
    CHECK(pHidD_Hello((char *)(hbuf + 1), 3) == 7);
    CHECK(memcmp(hbuf + 1, "Hel", 3) == 0 && hbuf[4] == 0x5A);

    HMODULE sc = LoadLibraryA("winscard.dll");
    CHECK(sc);
    GET(sc, fn_SCardEstablishContext, SCardEstablishContext);
    GET(sc, fn_SCardReleaseContext, SCardReleaseContext);
    GET(sc, fn_SCardFreeMemory, SCardFreeMemory);
    GET(sc, fn_SCardIntroduceReaderA, SCardIntroduceReaderA);
    GET(sc, fn_SCardForgetReaderA, SCardForgetReaderA);
    GET(sc, fn_SCardListCardsA, SCardListCardsA);
    GET(sc, fn_SCardIntroduceCardTypeA, SCardIntroduceCardTypeA);
    GET(sc, fn_SCardIntroduceCardTypeW, SCardIntroduceCardTypeW);
    GET(sc, fn_SCardForgetCardTypeA, SCardForgetCardTypeA);
    GET(sc, fn_SCardForgetCardTypeW, SCardForgetCardTypeW);
    GET(sc, fn_SCardGetProviderIdA, SCardGetProviderIdA);
    GET(sc, fn_SCardGetProviderIdW, SCardGetProviderIdW);
    GET(sc, fn_SCardListInterfacesA, SCardListInterfacesA);
    GET(sc, fn_SCardListInterfacesW, SCardListInterfacesW);
    GET(sc, fn_SCardGetCardTypeProviderNameA, SCardGetCardTypeProviderNameA);
    GET(sc, fn_SCardGetCardTypeProviderNameW, SCardGetCardTypeProviderNameW);
    GET(sc, fn_SCardSetCardTypeProviderNameA, SCardSetCardTypeProviderNameA);
    GET(sc, fn_SCardSetCardTypeProviderNameW, SCardSetCardTypeProviderNameW);
    GET(sc, fn_SCardLocateCardsA, SCardLocateCardsA);
    GET(sc, fn_SCardLocateCardsW, SCardLocateCardsW);
    GET(sc, fn_SCardLocateCardsByATRA, SCardLocateCardsByATRA);
    GET(sc, fn_SCardLocateCardsByATRW, SCardLocateCardsByATRW);

    SCARDCONTEXT ctx = 0;
    CHECK(pSCardEstablishContext(SCARD_SCOPE_USER, NULL, NULL, &ctx) == SCARD_S_SUCCESS);

    GUID primary = {0x11223344, 0x5566, 0x7788, {0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x01}};
    GUID ifaces[2] = {
        {0x00000001, 0x0002, 0x0003, {4, 5, 6, 7, 8, 9, 10, 11}},
        {0x00000002, 0x0003, 0x0004, {5, 6, 7, 8, 9, 10, 11, 12}}
    };
    BYTE atr[5] = {0x3B, 0x03, 0xAA, 0xBB, 0xCC};
    BYTE mask[5] = {0xFF, 0xFF, 0xFF, 0xF0, 0xFF};

    CHECK(pSCardIntroduceCardTypeA(ctx, NULL, &primary, ifaces, 2, atr, mask, 5) == SCARD_E_INVALID_PARAMETER);
    CHECK(pSCardIntroduceCardTypeA(ctx, "GuestCardA", &primary, ifaces, 2, atr, mask, 37) == SCARD_E_INVALID_VALUE);
    CHECK(pSCardIntroduceCardTypeA(ctx, "GuestCardA", &primary, ifaces, 2, atr, mask, 5) == SCARD_S_SUCCESS);
    CHECK(pSCardIntroduceCardTypeW(ctx, L"GuestCardW", NULL, NULL, 0, atr, NULL, 5) == SCARD_S_SUCCESS);

    unsigned char raw_guid[24];
    memset(raw_guid, 0, sizeof(raw_guid));
    CHECK(pSCardGetProviderIdA(ctx, "GuestCardA", (GUID *)(raw_guid + 1)) == SCARD_S_SUCCESS);
    CHECK(memcmp(raw_guid + 1, &primary, sizeof(GUID)) == 0);
    CHECK(pSCardGetProviderIdW(ctx, L"GuestCardW", (GUID *)(raw_guid + 1)) == SCARD_E_INVALID_VALUE);
    CHECK(pSCardGetProviderIdW(ctx, L"NoSuchCard", (GUID *)(raw_guid + 1)) == SCARD_E_UNKNOWN_CARD);

    DWORD count = 0;
    CHECK(pSCardListInterfacesA(ctx, "GuestCardA", NULL, &count) == SCARD_S_SUCCESS && count == 2);
    GUID one;
    count = 1;
    CHECK(pSCardListInterfacesA(ctx, "GuestCardA", &one, &count) == SCARD_E_INSUFFICIENT_BUFFER && count == 2);
    GUID *auto_if = NULL;
    count = SCARD_AUTOALLOCATE;
    CHECK(pSCardListInterfacesW(ctx, L"GuestCardA", (GUID *)&auto_if, &count) == SCARD_S_SUCCESS);
    CHECK(count == 2 && auto_if && memcmp(&auto_if[1], &ifaces[1], sizeof(GUID)) == 0);
    CHECK(pSCardFreeMemory(ctx, auto_if) == SCARD_S_SUCCESS);

    char prov_a[64];
    DWORD prov_len = sizeof(prov_a);
    CHECK(pSCardGetCardTypeProviderNameA(ctx, "GuestCardA", SCARD_PROVIDER_PRIMARY, prov_a, &prov_len) == SCARD_S_SUCCESS);
    CHECK(strcmp(prov_a, "{11223344-5566-7788-99AA-BBCCDDEEFF01}") == 0);
    CHECK(pSCardSetCardTypeProviderNameA(ctx, "GuestCardA", 99, "Bad") == SCARD_E_INVALID_PARAMETER);
    CHECK(pSCardSetCardTypeProviderNameA(ctx, "GuestCardA", SCARD_PROVIDER_CSP, "Guest Synth CSP") == SCARD_S_SUCCESS);

    LPWSTR auto_prov = NULL;
    DWORD wlen = SCARD_AUTOALLOCATE;
    CHECK(pSCardGetCardTypeProviderNameW(ctx, L"GuestCardA", SCARD_PROVIDER_CSP, (LPWSTR)&auto_prov, &wlen) == SCARD_S_SUCCESS);
    CHECK(auto_prov && wcscmp(auto_prov, L"Guest Synth CSP") == 0);
    CHECK(pSCardFreeMemory(ctx, auto_prov) == SCARD_S_SUCCESS);
    CHECK(pSCardSetCardTypeProviderNameW(ctx, L"GuestCardA", SCARD_PROVIDER_CSP, NULL) == SCARD_S_SUCCESS);
    prov_len = sizeof(prov_a);
    CHECK(pSCardGetCardTypeProviderNameA(ctx, "GuestCardA", SCARD_PROVIDER_CSP, prov_a, &prov_len) == ERROR_FILE_NOT_FOUND);

    BYTE query_atr[5] = {0x3B, 0x03, 0xAA, 0xB7, 0xCC};
    char cards_buf[128];
    DWORD cards_len = sizeof(cards_buf);
    CHECK(pSCardListCardsA(ctx, query_atr, &ifaces[0], 1, cards_buf, &cards_len) == SCARD_S_SUCCESS);
    CHECK(strcmp(cards_buf, "GuestCardA") == 0);

    CHECK(pSCardIntroduceReaderA(ctx, "GuestSynthReader", NULL) == SCARD_S_SUCCESS);
    SCARD_READERSTATEA rsa[3];
    memset(rsa, 0, sizeof(rsa));
    rsa[0].szReader = "GuestSynthReader";
    rsa[1].szReader = "MissingReader";
    rsa[2].szReader = "IgnoredReader";
    rsa[2].dwCurrentState = SCARD_STATE_IGNORE;
    CHECK(pSCardLocateCardsA(ctx, "GuestCardA\0", rsa, 3) == SCARD_S_SUCCESS);
    CHECK(rsa[0].dwEventState == (SCARD_STATE_EMPTY | SCARD_STATE_CHANGED));
    CHECK(rsa[1].dwEventState == (SCARD_STATE_UNKNOWN | SCARD_STATE_CHANGED));
    CHECK(rsa[2].dwEventState == SCARD_STATE_IGNORE);

    SCARD_READERSTATEW rsw[1];
    memset(rsw, 0, sizeof(rsw));
    rsw[0].szReader = L"GuestSynthReader";
    CHECK(pSCardLocateCardsW(ctx, L"GuestCardA\0", rsw, 1) == SCARD_S_SUCCESS);
    CHECK(rsw[0].dwEventState == (SCARD_STATE_EMPTY | SCARD_STATE_CHANGED));

    unsigned char mask_raw[sizeof(SCARD_ATRMASK) + 4];
    memset(mask_raw, 0, sizeof(mask_raw));
    SCARD_ATRMASK m;
    memset(&m, 0, sizeof(m));
    m.cbAtr = 5;
    memcpy(m.rgbAtr, atr, 5);
    memcpy(m.rgbMask, mask, 5);
    memcpy(mask_raw + 1, &m, sizeof(m));
    rsa[0].dwCurrentState = 0;
    CHECK(pSCardLocateCardsByATRA(ctx, (LPSCARD_ATRMASK)(mask_raw + 1), 1, rsa, 1) == SCARD_S_SUCCESS);
    CHECK(rsa[0].dwEventState == (SCARD_STATE_EMPTY | SCARD_STATE_CHANGED));
    rsw[0].dwCurrentState = 0;
    CHECK(pSCardLocateCardsByATRW(ctx, (LPSCARD_ATRMASK)(mask_raw + 1), 1, rsw, 1) == SCARD_S_SUCCESS);
    CHECK(rsw[0].dwEventState == (SCARD_STATE_EMPTY | SCARD_STATE_CHANGED));

    m.cbAtr = 0;
    CHECK(pSCardLocateCardsByATRA(ctx, &m, 1, rsa, 1) == SCARD_E_INVALID_VALUE);

    CHECK(pSCardForgetReaderA(ctx, "GuestSynthReader") == SCARD_S_SUCCESS);
    CHECK(pSCardForgetCardTypeA(ctx, "GuestCardA") == SCARD_S_SUCCESS);
    CHECK(pSCardForgetCardTypeW(ctx, L"GuestCardW") == SCARD_S_SUCCESS);
    CHECK(pSCardForgetCardTypeA(ctx, "GuestCardA") == SCARD_E_UNKNOWN_CARD);
    CHECK(pSCardReleaseContext(ctx) == SCARD_S_SUCCESS);

    puts("PASS devices");
    return 0;
}
