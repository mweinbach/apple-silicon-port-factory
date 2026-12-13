// MSVC 2012/13 extended-precision words, scratch storage and mixed XMM2 inputs.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__)=(void *)GetProcAddress(dll,N); CHECK(F)
#define SERIES(T, TAG, LABEL) \
static int LABEL(HMODULE dll) { \
    BIND(T *,set, "_" TAG "Xp_setw", T *,int,T); \
    BIND(T *,from_int, "_" TAG "Xp_setn", T *,int,int); \
    BIND(T *,add, "_" TAG "Xp_addh", T *,int,T); \
    BIND(T *,scale, "_" TAG "Xp_mulh", T *,int,T); \
    BIND(T *,copy, "_" TAG "Xp_movx", T *,int,const T *); \
    BIND(T *,sum, "_" TAG "Xp_addx", T *,int,const T *,int); \
    BIND(T *,sub, "_" TAG "Xp_subx", T *,int,const T *,int); \
    BIND(T *,mul, "_" TAG "Xp_mulx", T *,int,const T *,int,T *); \
    BIND(T *,pow2, "_" TAG "Xp_ldexpx", T *,int,int); \
    BIND(T *,root, "_" TAG "Xp_sqrtx", T *,int,T *); \
    BIND(T *,inverse, "_" TAG "Xp_invx", T *,int,T *); \
    BIND(T,get, "_" TAG "Xp_getw", T *,int); \
    BIND(T,pow10, "_" TAG "Dtento", T *,int,int *); \
    BYTE bytes[4*sizeof(T)+2], scratch[16*sizeof(T)+2]; \
    memset(bytes,0xa5,sizeof bytes); \
    memset(scratch,0xb6,sizeof scratch); \
    T *p=(T *)(bytes+1), *tmp=(T *)(scratch+1), q[4]={0}; \
    T tiny=sizeof(T)==4?(T)0x1p-36:(T)0x1p-75; \
    CHECK(set(p,4,1)==p&&add(p,4,tiny)==p&&get(p,4)==1); \
    CHECK(set(q,4,1)==q&&sub(p,4,q,4)==p&&get(p,4)==tiny); \
    CHECK(from_int(p,4,16)==p&&root(p,4,tmp)==p&&get(p,4)==4); \
    CHECK(inverse(p,4,tmp)==p&&get(p,4)==(T)0.25); \
    CHECK(copy(q,4,p)==q&&sum(p,4,q,4)==p&&get(p,4)==(T)0.5); \
    CHECK(scale(p,4,(T)-2.5)==p&&get(p,4)==(T)-1.25); \
    CHECK(pow2(p,4,2)==p&&get(p,4)==-5); \
    CHECK(set(q,4,(T)1.125)==q&&mul(p,4,q,4,tmp)==p&&get(p,4)==(T)-5.625); \
    int err=0x20; \
    CHECK(from_int(p,3,125)==p&&pow10(p,-2,&err)==(T)1.25&&err==0x20); \
    CHECK(pow10(p,400,&err)>1e30&&err==0x21); \
    CHECK(!get(NULL,0)&&set(p,0,0)==p); \
    CHECK(bytes[0]==0xa5&&bytes[sizeof(bytes)-1]==0xa5); \
    CHECK(scratch[0]==0xb6&&scratch[sizeof(scratch)-1]==0xb6); \
    return 0; \
}
SERIES(float,"F",single)
SERIES(double,"",binary64)
SERIES(double,"L",long_double)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    const char *names[]={"msvcp110.dll","msvcp120.dll","msvcp120_app.dll"};
    for(int i=0;i<3;++i){
        HMODULE dll=LoadLibraryA(names[i]);
        CHECK(dll);
        CHECK(!single(dll));
        CHECK(!binary64(dll));
        CHECK(!long_double(dll));
    }
    puts("PASS cpp_extended");
    return 0;
}
