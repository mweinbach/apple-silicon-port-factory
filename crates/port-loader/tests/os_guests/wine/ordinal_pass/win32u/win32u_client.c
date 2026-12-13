// Guest-local client procedures, hotkeys, IMC lifetime and binary clipboard cache.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, name, type) type name = (type)(void *)GetProcAddress(mod, #name); CHECK(name)
typedef ULONG_PTR (WINAPI *CreateIMC)(ULONG_PTR);
typedef BOOL (WINAPI *DestroyIMC)(ULONG_PTR);
typedef BOOL (WINAPI *UpdateIMC)(ULONG_PTR,UINT,ULONG_PTR);
typedef ULONG_PTR (WINAPI *QueryIMC)(ULONG_PTR,UINT);
typedef VOID (WINAPI *Notify)(HWND,UINT);
typedef BOOL (WINAPI *SetKey)(UINT,UINT,UINT,HKL,UINT);
typedef BOOL (WINAPI *GetKey)(UINT,UINT*,UINT*,HKL*);
typedef BOOL (WINAPI *Fnid)(HWND,WORD);
typedef LONG (WINAPI *Init)(WNDPROC*,WNDPROC*,WNDPROC*,HINSTANCE);
typedef struct { USHORT length, maximum; WCHAR *data; } Name;
typedef ATOM (WINAPI *ClassInfo)(HINSTANCE,Name*,WNDCLASSEXW*,void**,BOOL);
typedef struct { void *data; SIZE_T length; BOOL cache; UINT sequence; } Set;
typedef struct { void *data; SIZE_T length, required; UINT sequence; BOOL raw; } Get;
typedef LONG (WINAPI *SetClip)(UINT,HANDLE,Set*);
typedef HANDLE (WINAPI *GetClip)(UINT,Get*);
typedef BOOL (WINAPI *Open)(HWND,void*);
typedef BOOL (WINAPI *Close)(void);
typedef UINT (WINAPI *Register)(LPCWSTR);
typedef HANDLE (WINAPI *Clip)(UINT);
_Static_assert(sizeof(Get)==32 && sizeof(Set)==24 && sizeof(Name)==16, "Win64 structures");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"win32u.dll");
    HMODULE u = LoadLibraryW(L"user32.dll");
    HMODULE i = LoadLibraryW(L"imm32.dll");
    CHECK(nt && u && i);
    BIND(nt,NtUserCreateInputContext,CreateIMC);
    BIND(nt,NtUserDestroyInputContext,DestroyIMC);
    BIND(nt,NtUserUpdateInputContext,UpdateIMC);
    BIND(nt,NtUserQueryInputContext,QueryIMC);
    BIND(nt,NtUserNotifyIMEStatus,Notify);
    BIND(nt,NtUserSetImeHotKey,SetKey);
    BIND(nt,NtUserGetImeHotKey,GetKey);
    BIND(i,ImmGetHotKey,GetKey);
    BIND(nt,NtUserSetWindowFNID,Fnid);
    BIND(nt,NtUserInitializeClientPfnArrays,Init);
    BIND(nt,NtUserGetClassInfoEx,ClassInfo);
    BIND(nt,NtUserOpenClipboard,Open);
    BIND(nt,NtUserCloseClipboard,Close);
    BIND(nt,NtUserSetClipboardData,SetClip);
    BIND(nt,NtUserGetClipboardData,GetClip);
    BIND(u,RegisterClipboardFormatW,Register);
    BIND(u,GetClipboardData,Clip);

    ULONG_PTR context = NtUserCreateInputContext(1);
    CHECK(context);
    CHECK(NtUserUpdateInputContext(context,0,0xfeedbac));
    CHECK(!NtUserUpdateInputContext(context,1,0));
    CHECK(NtUserQueryInputContext(context,1)==GetCurrentThreadId());
    CHECK(NtUserDestroyInputContext(context));
    CHECK(!NtUserUpdateInputContext(context,0,0));
    SetLastError(777);
    NtUserNotifyIMEStatus(NULL,0);
    CHECK(GetLastError()==777);
    UINT mods = 123, key = 456;
    HKL layout = NULL;
    CHECK(NtUserSetImeHotKey(0x10a,5,0x70,(HKL)(ULONG_PTR)0x4090409,2));
    CHECK(!NtUserGetImeHotKey(0x10a,&mods,NULL,&layout) && mods==123 && !layout);
    CHECK(ImmGetHotKey(0x10a,&mods,&key,&layout) && mods==5 && key==0x70);
    CHECK((ULONG_PTR)layout==0x4090409);
    CHECK(NtUserSetImeHotKey(0x10a,0,0,NULL,1));
    CHECK(!ImmGetHotKey(0x10a,&mods,&key,&layout));

    // Use a private binary format. No EmptyClipboard or OS text update.
    UINT fmt = RegisterClipboardFormatW(L"Port.Win32u.Clipboard.Probe");
    CHECK(fmt>=0xc000);
    BYTE src[] = {4,0,3,1,9}, out[6] = {0};
    Set s = {src,sizeof(src),FALSE,0};
    Get g = {out,4,0,0,TRUE};
    CHECK(NtUserSetClipboardData(fmt,NULL,&s)==(LONG)0xc001058a);
    CHECK(NtUserOpenClipboard(NULL,NULL));
    CHECK(NtUserSetClipboardData(fmt,NULL,&s)==0);
    CHECK(!NtUserGetClipboardData(fmt,&g) && g.required==sizeof(src) && !out[0]);
    CHECK(NtUserGetClipboardData(fmt,&g)==out && !memcmp(src,out,sizeof(src)) && !out[5]);
    g.raw = FALSE;
    CHECK(!NtUserGetClipboardData(fmt,&g) && g.required==(SIZE_T)-1);
    HANDLE h = GetClipboardData(fmt);
    CHECK(h);
    s.cache = TRUE;
    s.sequence = g.sequence-1;
    CHECK(NtUserSetClipboardData(fmt,h,&s)==(LONG)0xc0000001);
    s.sequence = g.sequence;
    CHECK(NtUserSetClipboardData(fmt,h,&s)==0);
    CHECK(NtUserGetClipboardData(fmt,&g)==h);
    CHECK(NtUserCloseClipboard());

    CHECK(!NtUserSetWindowFNID(NULL,0x8011) && GetLastError()==ERROR_INVALID_PARAMETER);
    WNDPROC a[17]={0}, w[17]={0};
    a[7]=(WNDPROC)(void *)GetProcAddress(u,"DefWindowProcA");
    w[7]=(WNDPROC)(void *)GetProcAddress(u,"DefWindowProcW");
    CHECK(a[7] && w[7]);
    CHECK(NtUserInitializeClientPfnArrays(a,w,NULL,u)==0);
    CHECK(NtUserInitializeClientPfnArrays(a,NULL,NULL,u)==(LONG)0xc0000005);
    Name button = {12,14,L"Button"};
    WNDCLASSEXW info = {0};
    info.cbSize = sizeof(info);
    CHECK(NtUserGetClassInfoEx(u,&button,&info,NULL,TRUE) && info.lpfnWndProc==a[7]);
    CHECK(NtUserGetClassInfoEx(u,&button,&info,NULL,FALSE) && info.lpfnWndProc==w[7]);
    puts("PASS win32u_client");
    return 0;
}
