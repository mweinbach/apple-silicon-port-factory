/* Query only the guest printer defaults. No settings, jobs or UI. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stddef.h>
#include <objbase.h>
#include <commdlg.h>
#include <cderr.h>
#include <winspool.h>

_Static_assert(sizeof(PRINTDLGA) == 120 && sizeof(PRINTDLGW) == 120, "PRINTDLG");
_Static_assert(sizeof(PRINTDLGEXA) == 136 && sizeof(PRINTDLGEXW) == 136, "PRINTDLGEX");
_Static_assert(sizeof(PAGESETUPDLGA) == 128 && sizeof(PAGESETUPDLGW) == 128, "PAGESETUPDLG");
_Static_assert(offsetof(PRINTDLGEXW, Flags) == 40 && offsetof(PRINTDLGEXW, nStartPage) == 128,
               "PRINTDLGEXW fields");
_Static_assert(offsetof(PAGESETUPDLGW, ptPaperSize) == 36 &&
                   offsetof(PAGESETUPDLGW, lpfnPagePaintHook) == 104,
               "PAGESETUPDLGW fields");
_Static_assert(sizeof(DEVMODEA) == 156 && sizeof(DEVMODEW) == 220, "DEVMODE");
_Static_assert(sizeof(DEVNAMES) == 8, "DEVNAMES");

#define BIND(module, fn)                                         \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(module, #fn); \
    CHECK(p##fn)

static int validate(HGLOBAL mode, HGLOBAL names, BOOL wide, const WCHAR *printer) {
    CHECK(mode && names && GlobalSize(names) > sizeof(DEVNAMES));
    CHECK(GlobalSize(mode) >= (wide ? sizeof(DEVMODEW) : sizeof(DEVMODEA)));
    DEVNAMES *dn = GlobalLock(names);
    CHECK(dn && dn->wDefault == DN_DEFAULTPRN);
    CHECK(dn->wDriverOffset == sizeof(*dn) / (wide ? 2 : 1));
    CHECK(dn->wDeviceOffset > dn->wDriverOffset && dn->wOutputOffset > dn->wDeviceOffset);
    CHECK((size_t)dn->wOutputOffset * (wide ? 2 : 1) < GlobalSize(names));
    if (wide) {
        WCHAR *base = (WCHAR *)dn;
        CHECK(!wcschr(base + dn->wDriverOffset, L'\\'));
        CHECK(!wcschr(base + dn->wDriverOffset, L'.'));
        CHECK(!wcscmp(base + dn->wDeviceOffset, printer));
        CHECK(base[dn->wOutputOffset] != 0);
        DEVMODEW *dm = GlobalLock(mode);
        CHECK(dm && dm->dmSize == sizeof(*dm) && !dm->dmDriverExtra);
        CHECK(dm->dmSpecVersion && dm->dmPaperSize && dm->dmCopies);
        CHECK(!wcsncmp(dm->dmDeviceName, printer, CCHDEVICENAME - 1));
    } else {
        char *base = (char *)dn;
        CHECK(!strchr(base + dn->wDriverOffset, '\\') && !strchr(base + dn->wDriverOffset, '.'));
        CHECK(base[dn->wDeviceOffset] != 0 && base[dn->wOutputOffset] != 0);
        DEVMODEA *dm = GlobalLock(mode);
        CHECK(dm && dm->dmSize == sizeof(*dm) && !dm->dmDriverExtra);
        CHECK(dm->dmSpecVersion && dm->dmPaperSize && dm->dmCopies);
        CHECK(!strncmp((const char *)dm->dmDeviceName, base + dn->wDeviceOffset, CCHDEVICENAME - 1));
    }
    GlobalUnlock(names);
    GlobalUnlock(mode);
    CHECK(!GlobalFree(names) && !GlobalFree(mode));
    return 0;
}

int main(void) {
    HMODULE comdlg = LoadLibraryW(L"comdlg32.dll");
    HMODULE spool = LoadLibraryW(L"winspool.drv");
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(comdlg && spool && user);
    BIND(comdlg, PrintDlgA);
    BIND(comdlg, PrintDlgW);
    BIND(comdlg, PrintDlgExA);
    BIND(comdlg, PrintDlgExW);
    BIND(comdlg, PageSetupDlgA);
    BIND(comdlg, PageSetupDlgW);
    BIND(comdlg, CommDlgExtendedError);
    BIND(spool, GetDefaultPrinterW);
    BIND(user, GetDesktopWindow);
    WCHAR name[256];
    DWORD size = ARRAYSIZE(name);
    CHECK(pGetDefaultPrinterW(name, &size));
    CHECK(!pPrintDlgA(NULL) && pCommDlgExtendedError() == CDERR_INITIALIZATION);
    CHECK(!pPageSetupDlgW(NULL) && pCommDlgExtendedError() == CDERR_INITIALIZATION);
    PRINTDLGA a = {0};
    a.Flags = PD_RETURNDEFAULT;
    CHECK(!pPrintDlgA(&a) && pCommDlgExtendedError() == CDERR_STRUCTSIZE);
    a.lStructSize = sizeof(a);
    a.hDevMode = (HGLOBAL)1;
    CHECK(!pPrintDlgA(&a) && pCommDlgExtendedError() == PDERR_RETDEFFAILURE);
    CHECK(a.hDevMode == (HGLOBAL)1 && !a.hDevNames);
    a.hDevMode = NULL;
    a.nCopies = 17;
    CHECK(pPrintDlgA(&a) && !pCommDlgExtendedError());
    CHECK(a.nCopies == 17 && !a.hDC);
    CHECK(!validate(a.hDevMode, a.hDevNames, FALSE, name));
    PRINTDLGW w = {0};
    w.lStructSize = sizeof(w);
    w.Flags = PD_RETURNDEFAULT;
    BYTE packed[sizeof(w) + 2];
    memset(packed, 0xa5, sizeof(packed));
    memcpy(packed + 1, &w, sizeof(w));
    CHECK(pPrintDlgW((LPPRINTDLGW)(packed + 1)));
    memcpy(&w, packed + 1, sizeof(w));
    CHECK(packed[0] == 0xa5 && packed[sizeof(w) + 1] == 0xa5);
    CHECK(!validate(w.hDevMode, w.hDevNames, TRUE, name));
    PRINTDLGEXW ex = {0};
    ex.Flags = PD_RETURNDEFAULT | PD_NOWARNING;
    CHECK(pPrintDlgExW(&ex) == E_INVALIDARG);
    ex.lStructSize = sizeof(ex);
    CHECK(pPrintDlgExW(&ex) == E_HANDLE);
    ex.hwndOwner = pGetDesktopWindow();
    CHECK(pPrintDlgExW(&ex) == E_INVALIDARG);
    ex.nStartPage = START_PAGE_GENERAL;
    CHECK(pPrintDlgExW(&ex) == E_INVALIDARG);
    PRINTPAGERANGE range = {1, 5};
    ex.nMaxPageRanges = 1;
    ex.lpPageRanges = &range;
    ex.dwResultAction = 123;
    CHECK(pPrintDlgExW(&ex) == S_OK && ex.dwResultAction == 123);
    CHECK(!validate(ex.hDevMode, ex.hDevNames, TRUE, name));
    PRINTDLGEXA ax = {0};
    ax.lStructSize = sizeof(ax);
    ax.hwndOwner = ex.hwndOwner;
    ax.Flags = PD_RETURNDEFAULT | PD_NOPAGENUMS;
    ax.nStartPage = START_PAGE_GENERAL;
    CHECK(pPrintDlgExA(&ax) == S_OK);
    CHECK(!validate(ax.hDevMode, ax.hDevNames, FALSE, name));
    PAGESETUPDLGA pa = {0};
    pa.lStructSize = sizeof(pa);
    pa.Flags = PSD_RETURNDEFAULT | PSD_NOWARNING | PSD_INTHOUSANDTHSOFINCHES;
    pa.rtMargin.left = 21;
    CHECK(pPageSetupDlgA(&pa));
    CHECK(pa.rtMargin.left == 21 && pa.ptPaperSize.x > 0 && pa.ptPaperSize.y > 0);
    CHECK(!validate(pa.hDevMode, pa.hDevNames, FALSE, name));
    PAGESETUPDLGW pw = {0};
    pw.lStructSize = sizeof(pw);
    pw.Flags = PSD_RETURNDEFAULT | PSD_NOWARNING | PSD_INHUNDREDTHSOFMILLIMETERS;
    CHECK(pPageSetupDlgW(&pw));
    CHECK(pw.ptPaperSize.x * 100 / 254 == pa.ptPaperSize.x);
    CHECK(pw.ptPaperSize.y * 100 / 254 == pa.ptPaperSize.y);
    CHECK(!validate(pw.hDevMode, pw.hDevNames, TRUE, name));
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    CHECK(shell);
    __typeof__(&PageSetupDlgW) page = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(401));
    __typeof__(&PrintDlgW) print = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(402));
    CHECK(page && !GetProcAddress(shell, "PageSetupDlgWrapW"));
    CHECK(print && !GetProcAddress(shell, "PrintDlgWrapW"));
    CHECK(!page(NULL) && pCommDlgExtendedError() == CDERR_INITIALIZATION);
    CHECK(!print(NULL) && pCommDlgExtendedError() == CDERR_INITIALIZATION);
    pw.hDevNames = pw.hDevMode = NULL;
    pw.ptPaperSize.x = pw.ptPaperSize.y = 0;
    CHECK(page(&pw) && !pCommDlgExtendedError());
    CHECK(pw.ptPaperSize.x * 100 / 254 == pa.ptPaperSize.x);
    CHECK(!validate(pw.hDevMode, pw.hDevNames, TRUE, name));
    w.hDevNames = w.hDevMode = NULL;
    CHECK(print(&w) && !pCommDlgExtendedError());
    CHECK(!validate(w.hDevMode, w.hDevNames, TRUE, name));
    CHECK(FreeLibrary(shell));
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(gdi);
    BIND(gdi, GetDeviceCaps);
    BIND(gdi, DeleteDC);
    BIND(gdi, CreateICW);
    ex.Flags |= PD_RETURNIC;
    ex.hDevNames = ex.hDevMode = NULL;
    CHECK(pPrintDlgExW(&ex) == S_OK && ex.hDC);
    CHECK(pGetDeviceCaps(ex.hDC, TECHNOLOGY) == DT_RASPRINTER);
    CHECK(pGetDeviceCaps(ex.hDC, LOGPIXELSX) > 0);
    CHECK(pGetDeviceCaps(ex.hDC, LOGPIXELSY) > 0);
    DEVNAMES *dn = GlobalLock(ex.hDevNames);
    DEVMODEW *dm = GlobalLock(ex.hDevMode);
    CHECK(dn && dm);
    WCHAR *base = (WCHAR *)dn;
    HDC ic = pCreateICW(base + dn->wDriverOffset, base + dn->wDeviceOffset, base + dn->wOutputOffset, dm);
    GlobalUnlock(ex.hDevNames);
    GlobalUnlock(ex.hDevMode);
    CHECK(ic && ic != ex.hDC);
    CHECK(pGetDeviceCaps(ic, TECHNOLOGY) == DT_RASPRINTER);
    CHECK(pDeleteDC(ic) && pDeleteDC(ex.hDC));
    CHECK(!validate(ex.hDevMode, ex.hDevNames, TRUE, name));
    CHECK(FreeLibrary(gdi));
    CHECK(FreeLibrary(user));
    CHECK(FreeLibrary(spool));
    CHECK(FreeLibrary(comdlg));
    puts("PASS comdlg32_print");
    return 0;
}
