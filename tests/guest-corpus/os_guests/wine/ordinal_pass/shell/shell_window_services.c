// Shell USER32 classes, context menu lifetime, printer reuse and DDE requests.
#undef _WIN32_WINNT
#include "check.h"
#include <ddeml.h>

typedef BOOL (WINAPI *class_fn)(void);
typedef void (WINAPI *service_fn)(BOOL);
typedef BOOL (WINAPI *printer_fn)(LPCWSTR, DWORD, HANDLE *, HWND *);
typedef void (WINAPI *forget_fn)(HANDLE, HWND);
typedef void *(WINAPI *find_menu_fn)(HMENU, HWND, DWORD, DWORD);
typedef HRESULT (WINAPI *verb_fn)(void *, UINT_PTR, UINT, UINT *, LPSTR, UINT);
typedef ULONG (WINAPI *release_fn)(void *);
static HDDEDATA CALLBACK callback(UINT kind, UINT format, HCONV conv, HSZ a,
                                  HSZ b, HDDEDATA data, ULONG_PTR p, ULONG_PTR q) {
    (void)kind; (void)format; (void)conv; (void)a; (void)b;
    (void)data; (void)p; (void)q;
    return NULL;
}
#define USER(f) __typeof__(&f) p##f = (void *)GetProcAddress(user, #f); CHECK(p##f)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll"), user = LoadLibraryW(L"user32.dll");
    CHECK(shell && user);
    class_fn add_class = (class_fn)GetProcAddress(shell, MAKEINTRESOURCEA(258));
    class_fn remove_class = (class_fn)GetProcAddress(shell, MAKEINTRESOURCEA(259));
    find_menu_fn merge = (find_menu_fn)GetProcAddress(shell, MAKEINTRESOURCEA(149));
    service_fn service = (service_fn)GetProcAddress(shell, MAKEINTRESOURCEA(188));
    printer_fn printer = (printer_fn)GetProcAddress(shell, "Printers_RegisterWindowW");
    forget_fn forget = (forget_fn)GetProcAddress(shell, MAKEINTRESOURCEA(214));
    CHECK(add_class && remove_class && merge && service && printer && forget);
    CHECK(!GetProcAddress(shell, "LinkWindow_RegisterClass") && !GetProcAddress(shell, "ShellDDEInit"));
    USER(GetClassInfoExW); USER(CreateWindowExW); USER(DestroyWindow);
    USER(CreatePopupMenu); USER(GetMenuItemCount); USER(GetMenuItemID); USER(DestroyMenu);
    USER(DdeInitializeW); USER(DdeUninitialize); USER(DdeCreateStringHandleW);
    USER(DdeConnect); USER(DdeDisconnect); USER(DdeGetData);
    USER(DdeClientTransaction); USER(DdeFreeDataHandle);
    WNDCLASSEXW wc = {0}; wc.cbSize = sizeof(wc);
    CHECK(add_class() && add_class() && pGetClassInfoExW(NULL,L"Link Window",&wc));
    HWND h = pCreateWindowExW(0,L"Link Window",L"",0,0,0,20,20,HWND_MESSAGE,NULL,NULL,NULL);
    CHECK(h && !remove_class());
    HANDLE cookie = (HANDLE)0x1234;
    HWND owner = h;
    CHECK(!printer(L"Test printer that is absent", 1, &cookie, &owner));
    CHECK(cookie == (HANDLE)0x1234 && owner == h);
    CHECK(printer(L"Microsoft Print to PDF", 1, &cookie, &owner));
    HANDLE again = NULL;
    owner = NULL;
    CHECK(printer(L"Microsoft Print to PDF", 1, &again, &owner));
    CHECK(cookie && cookie == again && owner == h);
    forget(cookie, h);
    CHECK(pDestroyWindow(h) && remove_class() && !pGetClassInfoExW(NULL,L"Link Window",&wc));
    HMENU menu = pCreatePopupMenu();
    CHECK(menu && !merge(menu,NULL,15,12));
    void *context = merge(menu,NULL,12,15);
    CHECK(context && pGetMenuItemCount(menu) == 1 && pGetMenuItemID(menu,0) == 12);
    void **vt = *(void ***)context;
    char name[6] = {0,0,0,0,0,'!'};
    CHECK(((verb_fn)vt[5])(context,0,0,NULL,name,5) == S_OK);
    CHECK(!strcmp(name,"find") && name[5]=='!');
    CHECK(((verb_fn)vt[5])(context,1,2,NULL,NULL,0) == S_FALSE);
    CHECK(((release_fn)vt[2])(context) == 0);
    CHECK(pDestroyMenu(menu));
    DWORD id = 0;
    CHECK(pDdeInitializeW(&id,callback,APPCMD_CLIENTONLY,0) == DMLERR_NO_ERROR);
    HSZ prog = pDdeCreateStringHandleW(id,L"PROGMAN",CP_WINUNICODE);
    HSZ wrong = pDdeCreateStringHandleW(id,L"Unexpected",CP_WINUNICODE);
    CHECK(prog && wrong);
    service(TRUE);
    CHECK(!pDdeConnect(id,prog,wrong,NULL));
    HCONV conv = pDdeConnect(id,prog,prog,NULL);
    CHECK(conv);
    HDDEDATA data = pDdeClientTransaction(NULL,0,conv,prog,CF_TEXT,XTYP_REQUEST,1000,NULL);
    BYTE buf[4] = {0,0,0,0xfe};
    CHECK(data && pDdeGetData(data,buf,sizeof(buf),0) == 3);
    CHECK(!memcmp(buf,"\r\n\0",3) && buf[3] == 0xfe);
    CHECK(pDdeFreeDataHandle(data) && pDdeDisconnect(conv));
    service(FALSE);
    CHECK(!pDdeConnect(id,prog,prog,NULL));
    CHECK(pDdeUninitialize(id));
    puts("PASS shell_window_services");
    return 0;
}
