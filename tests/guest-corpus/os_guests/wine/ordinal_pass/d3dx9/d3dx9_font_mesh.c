// A memory-only device records uploads without a display or a GPU.
#undef _WIN32_WINNT
#include "check.h"

#define INVALIDCALL ((HRESULT)0x8876086c)
#define METHOD(obj,slot,type) ((type)(*(void ***)(obj))[slot])
typedef struct { void **v; DWORD refs; DWORD size; BOOL busy; BYTE data[262145]; } object;
static object vb,ib;
typedef HRESULT (WINAPI *font_fn)(void *,INT,UINT,UINT,UINT,BOOL,DWORD,DWORD,DWORD,DWORD,LPCSTR,void **);
typedef HRESULT (WINAPI *text_fn)(void *,HDC,LPCWSTR,float,float,void **,void **,float *);
typedef HRESULT (WINAPI *save_mesh_fn)(LPCWSTR,void *,const DWORD *,const void *,const void *,DWORD,DWORD);
typedef HRESULT (WINAPI *teapot_fn)(void *,void **,void **);
typedef HRESULT (WINAPI *get_desc_fn)(void *,void *);
typedef HDC (WINAPI *get_dc_fn)(void *);
typedef int (WINAPI *draw_fn)(void *,void *,LPCWSTR,INT,RECT *,DWORD,DWORD);
typedef DWORD (WINAPI *count_fn)(void *);

static DWORD WINAPI retain(object *obj) { return ++obj->refs; }
static DWORD WINAPI release(object *obj) { return --obj->refs; }
static HRESULT WINAPI parent(object *obj,void **out) { retain(obj); *out=obj; return S_OK; }
static HRESULT WINAPI mode(object *obj,UINT index,DWORD *out) {
    (void)obj;
    if(index) return E_FAIL;
    out[0]=640;out[1]=480;out[2]=60;out[3]=22;return S_OK;
}
static HRESULT WINAPI parameters(object *obj,DWORD *out) {
    (void)obj; memset(out,0,24);out[1]=1;return S_OK;
}
static HRESULT WINAPI format(object *obj,UINT adapter,DWORD type,DWORD display,DWORD usage,DWORD kind,DWORD format) {
    (void)obj;
    return !adapter && type==1 && display==22 && !usage && kind==3 && format==21 ? S_OK:E_FAIL;
}
static HRESULT WINAPI lock(object *obj,UINT off,UINT length,void **out,DWORD flags) {
    (void)flags;
    if(off||length||obj->busy) return E_FAIL;
    obj->busy=TRUE;*out=obj->data+1;return S_OK;
}
static HRESULT WINAPI unlock(object *obj) {
    if(!obj->busy) return E_FAIL;
    obj->busy=FALSE;return S_OK;
}
static HRESULT WINAPI buffer(object *obj,UINT size,DWORD usage,DWORD format,DWORD pool,void **out,void *shared) {
    (void)obj;(void)usage;
    object *target=format==101?&ib:&vb;
    if(!size||size>262144||shared||pool!=1||target->refs) return E_FAIL;
    target->refs=1;target->size=size;*out=target;return S_OK;
}
static HRESULT WINAPI declaration(object *obj,const void *elements,void **out) {
    if(!elements) return E_FAIL;
    return parent(obj,out);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE early=LoadLibraryA("d3dx9_24.dll"),late=LoadLibraryA("d3dx9_43.dll");
    CHECK(early && late);
    font_fn create=(font_fn)(void *)GetProcAddress(early,"D3DXCreateFontA");
    text_fn text=(text_fn)(void *)GetProcAddress(late,"D3DXCreateTextW");
    teapot_fn teapot=(teapot_fn)(void *)GetProcAddress(early,"D3DXCreateTeapot");
    save_mesh_fn save=(save_mesh_fn)(void *)GetProcAddress(late,"D3DXSaveMeshToXW");
    CHECK(create && text && teapot && save);
    static void *methods[87],*buffers[13];
    static object device;
    methods[1]=buffers[1]=retain; methods[2]=buffers[2]=release;
    methods[6]=parent;methods[8]=mode;methods[9]=parameters;methods[10]=format;
    methods[26]=methods[27]=buffer;methods[86]=declaration;
    buffers[11]=lock;buffers[12]=unlock;
    device.v=methods;device.refs=1;vb.v=ib.v=buffers;
    void *font=(void *)7,*mesh=(void *)8,*adj=(void *)9;
    CHECK(create(NULL,20,0,400,1,FALSE,1,0,4,2,"Arial",&font)==INVALIDCALL && font==(void *)7);
    CHECK(create(&device,20,0,400,1,FALSE,1,0,4,2,"Arial",&font)==S_OK && device.refs==2);
    BYTE desc[58];memset(desc,0xcc,sizeof(desc));
    CHECK(METHOD(font,4,get_desc_fn)(font,desc+1)==S_OK);
    CHECK(desc[0]==0xcc && desc[57]==0xcc && desc[1]==20 && !strcmp((char *)desc+25,"Arial"));
    RECT rect={3,5,0,0};
    int height=METHOD(font,15,draw_fn)(font,NULL,L"AB\r\nCD",-1,&rect,DT_CALCRECT,0);
    CHECK(height>0 && rect.right>3 && rect.bottom==5+height);
    CHECK(desc[23]==4 && desc[24]==2);
    HDC dc=METHOD(font,8,get_dc_fn)(font);
    float metrics[6]={-1};
    CHECK(dc && text(&device,dc,L"O",-0.25f,0.25f,&mesh,&adj,metrics)==INVALIDCALL);
    CHECK(mesh==(void *)8 && adj==(void *)9 && metrics[0]==-1);
    CHECK(text(&device,dc,L"O",0.001f,0.25f,&mesh,&adj,metrics)==S_OK);
    CHECK(metrics[0]>0 && metrics[1]>0 && metrics[4]>0 && adj && mesh);
    CHECK(METHOD(mesh,4,count_fn)(mesh)>12 && METHOD(mesh,5,count_fn)(mesh)*24==vb.size);
    BOOL front=FALSE,back=FALSE;
    for(UINT off=8;off<vb.size;off+=24) {
        float z;memcpy(&z,vb.data+1+off,sizeof(z));
        if(z==0.f) back=TRUE;
        if(z==-0.25f) front=TRUE;
    }
    CHECK(front && back);
    CHECK(!METHOD(adj,2,count_fn)(adj) && !METHOD(mesh,2,count_fn)(mesh));
    CHECK(!METHOD(font,2,count_fn)(font) && device.refs==1 && !vb.refs && !ib.refs);
    CHECK(teapot(&device,&mesh,NULL)==S_OK && METHOD(mesh,5,count_fn)(mesh)>500);
    WCHAR temp[MAX_PATH],file[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH,temp) && GetTempFileNameW(temp,L"d9x",0,file));
    CHECK(save(file,mesh,NULL,NULL,NULL,0,1)==S_OK);
    CHECK(save(file,mesh,NULL,NULL,NULL,0,4)==INVALIDCALL);
    HANDLE h=CreateFileW(file,GENERIC_READ,FILE_SHARE_READ,NULL,OPEN_EXISTING,0,NULL);
    CHECK(h!=INVALID_HANDLE_VALUE);
    char header[16];DWORD read=0;
    CHECK(ReadFile(h,header,sizeof(header),&read,NULL) && read==16 && !memcmp(header,"xof 0303txt 0032",16));
    CHECK(CloseHandle(h) && DeleteFileW(file));
    CHECK(!METHOD(mesh,2,count_fn)(mesh) && !vb.refs && !ib.refs && device.refs==1);
    puts("PASS d3dx9_font_mesh");
    return 0;
}
