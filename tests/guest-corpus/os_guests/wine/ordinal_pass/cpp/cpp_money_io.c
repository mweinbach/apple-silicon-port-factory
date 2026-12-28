// Win64 hidden results, long-double stack arguments, COW/SSO strings
// and the VC8 iterator owner word through monetary input and output.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll,N); CHECK(F)
#define BUF "?$basic_streambuf@DU?$char_traits@D@std@@@std@@"
#define ITER(D) "?$" D "streambuf_iterator@DU?$char_traits@D@std@@@"
#define MONEY(what,D) "?$money_" what "@DV" ITER(D) "std@@@std@@"
#define GET MONEY("get","i")
#define PUT MONEY("put","o")
#define STR "?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@"

static int run(const char *module, unsigned ver) {
    HMODULE dll=LoadLibraryA(module);
    CHECK(dll);
    BIND(const void *,classic,"?classic@locale@std@@SAAEBV12@XZ",void);
    BIND(void,init,"?_Init@" BUF "IEAAXXZ",void *);
    BIND(void,setp,"?setp@" BUF "IEAAXPEAD0@Z",void *,void *,void *);
    BIND(void,setg,"?setg@" BUF "IEAAXPEAD00@Z",void *,void *,void *,void *);
    BIND(void *,mkput,"??0" PUT "QEAA@_K@Z", void *,size_t);
    BIND(void *,mkget,"??0" GET "QEAA@_K@Z", void *,size_t);
    BIND(void *,write_value,"?put@" PUT "QEBA?AV" ITER("o") "2@V32@_NAEAVios_base@2@DO@Z",
        void *,void *,const void *,BYTE,void *,BYTE,double);
    BIND(void *,read_value,"?get@" GET "QEBA?AV" ITER("i") "2@V32@0_NAEAVios_base@2@AEAHAEAO@Z",
        void *,void *,const void *,const void *,BYTE,void *,int *,double *);
    BIND(void *,read_field,"?_Getmfld@" GET "AEBA?AV" STR "2@AEAV" ITER("i") "2@0_NAEAVios_base@2@@Z",
        void *,void *,void *,void *,BYTE,void *);
    BIND(void,destroy,"??1" STR "std@@QEAA@XZ",void *);
    BYTE stream[114]={0}, storage[74]={0}, raw[26]={0}, src[26]={0}, dst[26], end[24]={0};
    BYTE *io=storage+1, *buf=stream+1, *obj=raw+1, *arg=src+1, *out=dst+1;
    int off = ver==80?8:0;
    const void *loc=classic();
    CHECK(loc);
    if(ver==60) memcpy(io+56,loc,8);
    else memcpy(io+64,&loc,8);
    int64_t width=8;
    memcpy(io+(ver==60?32:40),&width,8);
    char text[11];
    memset(text,0x55,sizeof text);
    memset(dst,0xac,sizeof dst);
    init(buf);
    setp(buf,text+1,text+9);
    if(off) arg[0]=0x68;
    memcpy(arg+off+8,&buf,8);
    CHECK(mkput(obj,0)==obj);
    CHECK(write_value(obj,out,arg,0,io,'_',-123.0)==out);
    CHECK(!memcmp(text+1,"____-123",8));
    CHECK(text[0]==0x55&&text[9]==0x55);
    CHECK(!out[off]&&(!off||out[0]==0x68));
    CHECK(write_value(obj,out,arg,0,io,'_',1.0)==out);
    CHECK(out[off]==1&&!arg[off]);
    void **vt;
    memcpy(&vt,obj,8);
    void *(*drop)(void *,unsigned)=(void *)vt[0];
    CHECK(drop(obj,0)==obj);
    CHECK(mkget(obj,0)==obj);
    memcpy(arg+off,&buf,8);
    memset(arg+off+8,0,8);
    setg(buf,text+5,text+5,text+9);
    int state=0x10;
    double n=72;
    CHECK(read_value(obj,out,arg,end,0,io,&state,&n)==out);
    CHECK(n==-123.0 && state==0x11);
    CHECK(!memcmp(arg+off,&buf,8) && !memcmp(out+off,end,8));
    CHECK(!off||out[0]==0x68);
    setg(buf,text+1,text+1,text+9);
    n=72;
    state=0x10;
    CHECK(read_value(obj,out,arg,end,0,io,&state,&n)==out);
    CHECK(n==72 && state==0x12);
    setg(buf,text+5,text+5,text+9);
    BYTE str[42];
    memset(str,0x5a,sizeof str);
    CHECK(read_field(obj,str+1,arg,end,0,io)==str+1);
    CHECK(!memcmp(arg+off,end,8));
    char *data=(char *)str+9;
    if(ver==60) memcpy(&data,str+9,8);
    CHECK(data && !strcmp(data,"-123"));
    destroy(str+1);
    CHECK(str[0]==0x5a&&str[ver==60?33:41]==0x5a);
    memcpy(&vt,obj,8);
    drop=(void *)vt[0];
    CHECK(drop(obj,0)==obj);
    CHECK(dst[0]==0xac&&dst[off+17]==0xac);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    CHECK(!run("msvcp60.dll",60));
    CHECK(!run("msvcp80.dll",80));
    CHECK(!run("msvcp90.dll",90));
    puts("PASS cpp_money_io");
    return 0;
}
