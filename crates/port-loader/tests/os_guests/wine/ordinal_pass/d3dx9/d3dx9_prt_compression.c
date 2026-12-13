// Validate a rank-one transfer matrix, binary layouts, and 16-argument split.
#undef _WIN32_WINNT
#include "check.h"
#define INVALIDCALL ((HRESULT)0x8876086c)
#define METHOD(obj,slot,type) ((type)(*(void ***)(obj))[slot])
typedef HRESULT (WINAPI *create_fn)(UINT,UINT,UINT,void **);
typedef HRESULT (WINAPI *load_fn)(LPCWSTR,void **);
typedef HRESULT (WINAPI *save_fn)(LPCWSTR,void *);
typedef HRESULT (WINAPI *progress_fn)(float,void *);
typedef HRESULT (WINAPI *compress_fn)(UINT,UINT,UINT,progress_fn,void *,void *,void **);
typedef HRESULT (WINAPI *lock_fn)(void *,UINT,UINT,float **);
typedef HRESULT (WINAPI *simple_fn)(void *);
typedef DWORD (WINAPI *count_fn)(void *);
typedef HRESULT (WINAPI *basis_fn)(void *,UINT,float *);
typedef HRESULT (WINAPI *weights_fn)(void *,UINT,UINT,float *);
typedef HRESULT (WINAPI *split_fn)(UINT *,UINT,UINT,UINT *,UINT,WORD *,BOOL,UINT,void **,UINT *,BOOL,void **,void **,UINT *,UINT *,UINT *);
static HRESULT WINAPI progress(float fraction,void *ctx) {
    float *last=(float *)ctx;
    if(*last>fraction||fraction<0||fraction>1) return E_FAIL;
    *last=fraction;
    return S_OK;
}
static int verify_file(LPCWSTR name,UINT bytes) {
    HANDLE h=CreateFileW(name,GENERIC_READ,FILE_SHARE_READ,NULL,OPEN_EXISTING,0,NULL);
    if(h==INVALID_HANDLE_VALUE)return 0;
    DWORD words[6]={0},n=0;
    BOOL ok=GetFileSize(h,NULL)==bytes && ReadFile(h,words,sizeof(words),&n,NULL) && n==sizeof(words);
    CloseHandle(h);
    return ok && words[0]==3 && words[1]==2 && words[2]==1 && words[5]==0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE module=LoadLibraryA("d3dx9_36.dll");
    CHECK(module);
    create_fn create=(create_fn)(void *)GetProcAddress(module,"D3DXCreatePRTBuffer");
    compress_fn compress=(compress_fn)(void *)GetProcAddress(module,"D3DXCreatePRTCompBuffer");
    save_fn save=(save_fn)(void *)GetProcAddress(module,"D3DXSavePRTBufferToFileW");
    save_fn save_comp=(save_fn)(void *)GetProcAddress(module,"D3DXSavePRTCompBufferToFileW");
    load_fn load=(load_fn)(void *)GetProcAddress(module,"D3DXLoadPRTBufferFromFileW");
    load_fn load_comp=(load_fn)(void *)GetProcAddress(module,"D3DXLoadPRTCompBufferFromFileW");
    split_fn split=(split_fn)(void *)GetProcAddress(module,"D3DXSHPRTCompSplitMeshSC");
    CHECK(create && compress && save && save_comp && load && load_comp && split);
    void *raw=NULL,*copy=NULL,*comp=(void *)7,*encoded=NULL;
    float *data=NULL,input[6]={0,0,1,2,2,4};
    CHECK(create(3,2,1,&raw)==S_OK && raw);
    CHECK(METHOD(raw,10,lock_fn)(raw,0,3,&data)==S_OK && data);
    memcpy(data,input,sizeof(input));
    CHECK(compress(1,1,1,NULL,NULL,raw,&comp)==INVALIDCALL && comp==(void *)7);
    CHECK(METHOD(raw,11,simple_fn)(raw)==S_OK);
    WCHAR temp[MAX_PATH],name[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH,temp) && GetTempFileNameW(temp,L"d9p",0,name));
    CHECK(save(name,raw)==S_OK && verify_file(name,48));
    CHECK(load(name,&copy)==S_OK && copy);
    float done=-1;
    CHECK(compress(1,1,1,progress,&done,copy,&comp)==S_OK && done==1 && comp);
    CHECK(METHOD(comp,11,simple_fn)(comp)==S_OK);
    CHECK(save_comp(name,comp)==S_OK && verify_file(name,60));
    CHECK(load_comp(name,&encoded)==S_OK && encoded && DeleteFileW(name));
    float basis[4],weights[3];
    CHECK(METHOD(encoded,12,basis_fn)(encoded,0,basis)==S_OK);
    CHECK(METHOD(encoded,14,weights_fn)(encoded,0,1,weights)==S_OK);
    for(UINT i=0;i<3;i++)for(UINT j=0;j<2;j++) {
        float difference=basis[j]+weights[i]*basis[j+2]-input[2*i+j];
        CHECK(difference>-0.0001f && difference<0.0001f);
    }
    CHECK(!METHOD(encoded,2,count_fn)(encoded) && !METHOD(comp,2,count_fn)(comp));
    CHECK(!METHOD(copy,2,count_fn)(copy) && !METHOD(raw,2,count_fn)(raw));
    UINT ids[3]={0,0,1},groups[2]={1,0},sorted[2]={7,7},info[12]={0},nin=0,nv=0;
    WORD indices[3]={0,1,2};
    void *ib=NULL,*map=NULL,*vertices=NULL;
    CHECK(split(ids,3,2,groups,2,indices,FALSE,1,&ib,&nin,TRUE,&map,&vertices,&nv,sorted,info)==S_OK);
    CHECK(nin==6 && nv==6 && info[3]==1 && info[6]==3 && sorted[0]==1 && sorted[1]==0);
    CHECK(!METHOD(ib,2,count_fn)(ib) && !METHOD(map,2,count_fn)(map) && !METHOD(vertices,2,count_fn)(vertices));
    puts("PASS d3dx9_prt_compression");
    return 0;
}
