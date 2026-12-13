// Hidden USER32 guest windows exercise shell and IP helper interoperability.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windns.h>
#include <iphlpapi.h>
#include <shellapi.h>

_Static_assert(sizeof(APPBARDATA) == 48, "APPBARDATA");
_Static_assert(sizeof(NOTIFYICONDATAA) == 528, "NOTIFYICONDATAA");
_Static_assert(sizeof(NOTIFYICONDATAW) == 976, "NOTIFYICONDATAW");
_Static_assert(sizeof(NOTIFYICONIDENTIFIER) == 40, "NOTIFYICONIDENTIFIER");
_Static_assert(sizeof(NC_ADDRESS) == 16, "NC_ADDRESS");
_Static_assert(sizeof(NET_ADDRESS_INFO) == 528, "NET_ADDRESS_INFO");

#define FN(module, f) __typeof__(&f) p##f = (void *)GetProcAddress(module, #f); CHECK(p##f)
static WNDPROC fallback;
static UINT seen;
static LRESULT CALLBACK receive(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg != WM_COPYDATA) return fallback(hwnd,msg,wp,lp);
    const COPYDATASTRUCT *packet = (const COPYDATASTRUCT*)lp;
    if (!packet || packet->cbData != 976 || !packet->lpData || wp != (WPARAM)hwnd)
        return FALSE;
    const DWORD *body = packet->lpData;
    if (body[0] != (DWORD)wp || body[1] != 123) return FALSE;
    if (packet->dwData == NIM_ADD && body[2] == NIF_TIP &&
        !memcmp(body+8,L"tray",10)) seen |= 1;
    if (packet->dwData == NIM_MODIFY && body[2] == NIF_TIP &&
        !memcmp(body+8,L"update",14)) seen |= 2;
    if (packet->dwData == NIM_DELETE) seen |= 4;
    return TRUE;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll"), user = LoadLibraryW(L"user32.dll");
    CHECK(shell && user);
    FN(shell, SHAppBarMessage); FN(shell, Shell_NotifyIconW); FN(shell, Shell_NotifyIconA);
    FN(shell, Shell_NotifyIconGetRect); FN(shell, InitNetworkAddressControl);
    FN(user, CreateWindowExW); FN(user, DestroyWindow); FN(user, DefWindowProcW);
    FN(user, RegisterClassW); FN(user, UnregisterClassW); FN(user, SendMessageW);
    FN(user, SetWindowTextW); FN(user, PeekMessageW);
    fallback = pDefWindowProcW;
    WNDCLASSW cls = {0};
    cls.lpszClassName = L"Shell_TrayWnd";
    cls.lpfnWndProc = receive;
    CHECK(pRegisterClassW(&cls));
    HWND tray = pCreateWindowExW(0,cls.lpszClassName,L"",WS_POPUP,0,0,480,24,NULL,NULL,NULL,NULL);
    CHECK(tray);
    NOTIFYICONDATAA icon = {0};
    icon.cbSize = offsetof(NOTIFYICONDATAA,szTip)+64;
    icon.hWnd = tray; icon.uID = 123; icon.uFlags = NIF_TIP;
    memcpy(icon.szTip,"tray",5);
    CHECK(pShell_NotifyIconA(NIM_ADD,&icon) && seen == 1);
    NOTIFYICONDATAW update = {0};
    update.cbSize = sizeof(update); update.hWnd = tray; update.uID = 123;
    update.uFlags = NIF_TIP; memcpy(update.szTip,L"update",14);
    CHECK(pShell_NotifyIconW(NIM_MODIFY,&update) && seen == 3);
    NOTIFYICONIDENTIFIER id = {0};
    id.cbSize = sizeof(id); id.hWnd = tray; id.uID = 123;
    RECT bounds = {1,2,3,4};
    CHECK(pShell_NotifyIconGetRect(&id,&bounds) == E_FAIL && bounds.bottom == 4);
    CHECK(pShell_NotifyIconW(NIM_DELETE,&update) && seen == 7);
    update.cbSize = 1;
    CHECK(!pShell_NotifyIconW(NIM_ADD,&update));

    HWND bar = pCreateWindowExW(0,L"Static",L"",0,0,0,100,50,HWND_MESSAGE,NULL,NULL,NULL);
    CHECK(bar);
    APPBARDATA a = {0};
    a.cbSize = sizeof(a)-1; a.hWnd = tray; a.uCallbackMessage = WM_APP+177;
    CHECK(!pSHAppBarMessage(ABM_NEW,&a));
    a.cbSize++;
    CHECK(pSHAppBarMessage(ABM_NEW,&a) && !pSHAppBarMessage(ABM_NEW,&a));
    APPBARDATA b = a; b.hWnd = bar;
    CHECK(pSHAppBarMessage(ABM_NEW,&b));
    a.uEdge = b.uEdge = ABE_BOTTOM;
    a.rc = (RECT){0,580,800,600};
    CHECK(pSHAppBarMessage(ABM_SETPOS,&a));
    MSG msg = {0};
    CHECK(pPeekMessageW(&msg,bar,b.uCallbackMessage,b.uCallbackMessage,PM_REMOVE));
    CHECK(msg.wParam == ABN_POSCHANGED);
    b.rc = (RECT){0,550,800,600};
    CHECK(pSHAppBarMessage(ABM_QUERYPOS,&b) && b.rc.bottom == 580);
    a.lParam = b.lParam = TRUE;
    CHECK(pSHAppBarMessage(ABM_SETAUTOHIDEBAR,&a));
    CHECK(!pSHAppBarMessage(ABM_SETAUTOHIDEBAR,&b));
    CHECK(pSHAppBarMessage(ABM_GETAUTOHIDEBAR,&b) == (UINT_PTR)tray);
    CHECK(pDestroyWindow(tray));
    CHECK(!pSHAppBarMessage(ABM_GETAUTOHIDEBAR,&b));
    CHECK(pSHAppBarMessage(ABM_REMOVE,&b) && pDestroyWindow(bar));
    CHECK(pUnregisterClassW(cls.lpszClassName,NULL));

    CHECK(pInitNetworkAddressControl() && pInitNetworkAddressControl());
    HWND net = pCreateWindowExW(0,WC_NETADDRESS,L"",0,0,0,180,28,HWND_MESSAGE,NULL,NULL,NULL);
    CHECK(net);
    NET_ADDRESS_INFO info = {0};
    info.Format = NET_ADDRESS_IPV6;
    NC_ADDRESS address = {&info,42,9};
    CHECK(pSendMessageW(net,NCM_GETADDRESS,0,(LPARAM)&address) == S_FALSE);
    CHECK(pSendMessageW(net,NCM_SETALLOWTYPE,NET_STRING_IPV4_SERVICE,0) == S_OK);
    CHECK(pSendMessageW(net,NCM_GETALLOWTYPE,0,0) == NET_STRING_IPV4_SERVICE);
    CHECK(pSetWindowTextW(net,L"example.test"));
    CHECK((HRESULT)pSendMessageW(net,NCM_GETADDRESS,0,(LPARAM)&address) == E_INVALIDARG);
    CHECK(info.Format == NET_ADDRESS_IPV6 && address.PortNumber == 42 && address.PrefixLength == 9);
    CHECK(pSetWindowTextW(net,L"192.0.2.1:1234"));
    CHECK(pSendMessageW(net,NCM_GETADDRESS,0,(LPARAM)&address) == S_OK);
    CHECK(info.Format == NET_ADDRESS_IPV4 && address.PortNumber == 1234);
    CHECK(pDestroyWindow(net));
    puts("PASS shell_appbar_tray");
    return 0;
}
