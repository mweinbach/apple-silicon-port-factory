// VC6 static num_get and num_put and the pre-unshift codecvt dispatch.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll,N); CHECK(F)
#define BUF(T) "?$basic_streambuf@" T "U?$char_traits@" T "@std@@@std@@"
#define ITER(D,T) "?$" D "streambuf_iterator@" T "U?$char_traits@" T "@std@@@"
#define PUT(T) "?$num_put@" T "V" ITER("o",T) "std@@@std@@"
#define GET(T) "?$num_get@" T "V" ITER("i",T) "std@@@std@@"
#define GETARGS(T) "CAHPEADAEAV" ITER("i",T) "2@1"
#define PUTARGS(T) "KA?AV" ITER("o",T) "2@V32@"

static int WINAPI override(const void *self, int *st, const WCHAR *p, const WCHAR *q, size_t max) {
    if (!self || !st || q-p != 2 || max != 17) return -1;
    return *st + 9;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryA("msvcp60.dll");
    CHECK(dll);
    BIND(const void *,classic,"?classic@locale@std@@SAAEBV12@XZ",void);
    BIND(void,init,"?_Init@" BUF("D") "IEAAXXZ",void *);
    BIND(void,winit,"?_Init@" BUF("G") "IEAAXXZ",void *);
    BIND(void,setg,"?setg@" BUF("D") "IEAAXPEAD00@Z",void *,void *,void *,void *);
    BIND(void,setp,"?setp@" BUF("D") "IEAAXPEAD0@Z",void *,void *,void *);
    BIND(void,wsetp,"?setp@" BUF("G") "IEAAXPEAG0@Z",void *,void *,void *);
    BIND(size_t,getcat,"?_Getcat@" GET("G") "SA_KXZ",void);
    BIND(size_t,putcat,"?_Getcat@" PUT("D") "SA_KXZ",void);
    BIND(char *,ffmt,"?_Ffmt@" PUT("D") "KAPEADPEADDH@Z",char *,char,int);
    BIND(char *,ifmt,"?_Ifmt@" PUT("G") "KAPEADPEADDH@Z",char *,char,int);
    BIND(char *,istr,"?_Ifmt@" PUT("D") "KAPEADPEADPEBDH@Z",char *,const char *,int);
    BIND(int,getf,"?_Getffld@" GET("D") GETARGS("D") "AEBVlocale@2@@Z",char *,void *,void *,const void *);
    BIND(int,geti,"?_Getifld@" GET("D") GETARGS("D") "HAEBVlocale@2@@Z",char *,void *,void *,int,const void *);
    BIND(void *,puti,"?_Iput@" PUT("D") PUTARGS("D") "AEAVios_base@2@DPEAD_K@Z",void *,void *,void *,char,const char *,size_t);
    BIND(void *,putcvt,"?_Putc@" PUT("G") PUTARGS("G") "PEBD_K@Z",void *,void *,const char *,size_t);
    BIND(void *,put,"?_Put@" PUT("G") PUTARGS("G") "PEBG_K@Z",void *,void *,const WCHAR *,size_t);
    BIND(void *,rep,"?_Rep@" PUT("G") PUTARGS("G") "G_K@Z",void *,void *,WORD,size_t);
    CHECK(getcat() == 4 && putcat() == 4);
    char fmt[10], text[58];
    memset(fmt, 0x3f, sizeof fmt);
    CHECK(ffmt(fmt+1, 'L', 0x1034) == fmt+1 && !strcmp(fmt+1,"%+#.*Le"));
    CHECK(ifmt(fmt+1, 'u', 0x082c) == fmt+1 && !strcmp(fmt+1,"%+#lX"));
    CHECK(istr(fmt+1, "Lu", 0x400) == fmt+1 && !strcmp(fmt+1,"%Lo"));
    CHECK(fmt[0]=='?' && fmt[9]=='?');
    BYTE raw[114]={0}, storage[74]={0}, first[18]={0}, end[16]={0}, result[18];
    BYTE *buf=raw+1, *io=storage+1, *arg=first+1, *dst=result+1;
    memset(result, 0xd9, sizeof result);
    const void *loc=classic();
    CHECK(loc);
    init(buf);
    struct { const char *src, *field; int power; } samples[] = {
        { "-000.000123E+0002!", "-0.0123e+02", -2 },
        { "+.5x", "+.5", 0 },
        { "1e-X", "", 0 },
        { "0x4", "0", 0 },
        { "12345678901234567890123456789012345678", "123456789012345678901234567890123456", 2 }
    };
    for (unsigned i=0; i<sizeof samples/sizeof *samples; ++i) {
        char *s=(char *)samples[i].src;
        memset(text,'!',sizeof text);
        memcpy(arg,&buf,8);
        memset(arg+8,0,8);
        setg(buf,s,s,s+strlen(s));
        CHECK(getf(text+1,arg,end,loc)==samples[i].power);
        CHECK(!strcmp(text+1,samples[i].field) && text[0]=='!' && text[57]=='!');
    }
    char input[]="-0x0002Af!";
    memcpy(arg,&buf,8);
    memset(arg+8,0,8);
    setg(buf,input,input,input+strlen(input));
    CHECK(geti(text+1,arg,end,0,loc)==16 && !strcmp(text+1,"-2Af"));
    memcpy(io+56,loc,8);
    io[32]=6;
    memset(text,'~',sizeof text);
    setp(buf,text+1,text+7);
    memset(arg,0,8);
    memcpy(arg+8,&buf,8);
    CHECK(puti(dst,arg,io,'_',"-12",3)==dst && !dst[0] && !io[32]);
    CHECK(!memcmp(text,"~___-12~",8));
    BYTE wide[16]={0};
    winit(buf);
    wsetp(buf,wide+1,wide+13);
    CHECK(putcvt(dst,arg,"AB",2)==dst && !dst[0]);
    CHECK(rep(dst,arg,0x3042,2)==dst && !dst[0]);
    CHECK(put(dst,arg,L"XY",2)==dst && !dst[0]);
    CHECK(!memcmp(wide+1,L"AB\x3042\x3042XY",12));
    CHECK(rep(dst,arg,12,1)==dst && dst[0] && !arg[0]);
    CHECK(result[0]==0xd9 && result[17]==0xd9);
    BIND(void *,ctor,"??0?$codecvt@GDH@std@@QEAA@_K@Z",void *,size_t);
    BIND(void,dtor,"??1?$codecvt@GDH@std@@UEAA@XZ",void *);
    BIND(int,length,"?length@?$codecvt@GDH@std@@QEBAHAEAHPEBG1_K@Z",void *,int *,const WCHAR *,const WCHAR *,size_t);
    BYTE facet[26]={0};
    const WCHAR pair[]={0x3042,65};
    int state=0, cp=932;
    CHECK(ctor(facet+1,0)==facet+1);
    memcpy(facet+21,&cp,4);
    CHECK(length(facet+1,&state,pair,pair+2,1)==0);
    CHECK(length(facet+1,&state,pair,pair+2,2)==1);
    CHECK(length(facet+1,&state,pair,pair+2,3)==2);
    dtor(facet+1);
    void *slots[7]={0}, **table=slots;
    slots[6]=(void *)override;
    state=10;
    CHECK(length(&table,&state,pair,pair+2,17)==19);
    puts("PASS cpp_vc6_numbers");
    return 0;
}
