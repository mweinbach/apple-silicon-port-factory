// Wine's private wow_handlers tables, tested through guest callbacks.
#undef _WIN32_WINNT
#include "check.h"

typedef void (WINAPI *register_fn)(const ULONG_PTR *, ULONG_PTR *);
typedef LRESULT (WINAPI *control_fn)(HWND,UINT,WPARAM,LPARAM,BOOL);
typedef HWND (WINAPI *create_fn)(CREATESTRUCTW *,LPCWSTR,HINSTANCE,BOOL);
typedef HWND (WINAPI *handle_fn)(HWND);
typedef WNDPROC (WINAPI *alloc_fn)(WNDPROC,BOOL);
typedef LRESULT (WINAPI *call_fn)(WNDPROC,HWND,UINT,WPARAM,LPARAM);
typedef struct {
    HWND focus;
    HFONT font;
    HMENU menu;
    UINT baseX, baseY;
    INT_PTR result;
    UINT flags;
} DIALOGINFO_TEST;
typedef DIALOGINFO_TEST *(WINAPI *get_fn)(HWND,BOOL);
typedef INT_PTR (WINAPI *loop_fn)(HWND,HWND);
#define GET(n,t) ((t)(void *)GetProcAddress(u,n))

static ULONG_PTR orig[12];
static int creates, received, ansi;
static HWND WINAPI create(CREATESTRUCTW *cs,LPCWSTR cls,HINSTANCE module,BOOL wide) {
    if (cls && cs && cs->cx==40 && cs->cy==30) {
        ++creates;
        if (!wide) ++ansi;
    }
    return ((create_fn)(void *)orig[7])(cs,cls,module,wide);
}
static LRESULT WINAPI control(HWND h,UINT msg,WPARAM wp,LPARAM lp,BOOL wide) {
    if (msg == WM_APP+1) {
        ++received;
        return (LRESULT)wp+lp;
    }
    return ((control_fn)(void *)orig[0])(h,msg,wp,lp,wide);
}
static LRESULT WINAPI allocated(HWND h,UINT msg,WPARAM wp,LPARAM lp) {
    return h && msg==WM_APP+2 ? (LRESULT)wp-lp : 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u=LoadLibraryW(L"user32.dll");
    CHECK(u);
    register_fn install=GET("UserRegisterWowHandlers",register_fn);
    call_fn invoke=GET("CallWindowProcW",call_fn);
    CHECK(install && invoke);
    ULONG_PTR table[10]={1};
    orig[11]=23;
    install(table,orig);
    CHECK(orig[11]==23 && GetLastError()==ERROR_INVALID_PARAMETER);
    table[0]=(ULONG_PTR)control;
    table[7]=(ULONG_PTR)create;
    install(table,orig);
    for (int i=0;i<12;++i) CHECK(orig[i]);
    HWND parent=CreateWindowExW(0,L"Static",L"Host",WS_POPUP,0,0,40,30,NULL,NULL,NULL,NULL);
    CHECK(parent);
    HWND btn=CreateWindowExA(0,"Button","Yes",WS_CHILD,0,0,40,30,parent,NULL,NULL,NULL);
    CHECK(btn && creates==2 && ansi==1);
    CHECK(SendMessageW(btn,WM_APP+1,8,7)==15 && received==1);
    CHECK(((handle_fn)(void *)orig[8])((HWND)((ULONG_PTR)btn&65535))==btn);
    WNDPROC alias=((alloc_fn)(void *)orig[9])(allocated,TRUE);
    CHECK(alias && invoke(alias,btn,WM_APP+2,33,11)==22);
    memset(table,0,sizeof(table));
    for (int i=0;i<8;++i) table[i]=orig[i];
    install(table,orig);
    CHECK(SendMessageW(btn,WM_APP+1,8,7)==0 && received==1);
    CHECK(DestroyWindow(parent));
    HWND dialog=CreateWindowExW(0,L"#32770",L"Dialog",WS_POPUP,0,0,70,45,NULL,NULL,NULL,NULL);
    CHECK(dialog);
    get_fn info=(get_fn)(void *)orig[10];
    DIALOGINFO_TEST *mirror=info(dialog,TRUE);
    CHECK(mirror && mirror==info(dialog,FALSE) && mirror->baseX && mirror->baseY);
    CHECK(EndDialog(dialog,0x230200011ULL));
    CHECK(mirror->result==0x230200011ULL && mirror->flags==1);
    CHECK(((loop_fn)(void *)orig[11])(dialog,NULL)==0x230200011ULL);
    CHECK(!IsWindow(dialog) && !info(dialog,FALSE));
    puts("PASS user_wow");
    return 0;
}
