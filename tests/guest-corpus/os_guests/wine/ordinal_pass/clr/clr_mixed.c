// Managed stream accessors must share storage with exactly their matching CRT.
#undef _WIN32_WINNT
#include "check.h"
typedef void *(__cdecl *accessor)(void);
typedef uint64_t (__cdecl *snapshot)(void);
typedef void (__cdecl *init_fn)(void *);
typedef uintptr_t *(__cdecl *manip_fn)(uintptr_t *,int64_t);
typedef short (__cdecl *exp_fn)(double *,double,short);
typedef short (__cdecl *scale_fn)(float *,LONG);
typedef const WCHAR *(__cdecl *classify_fn)(const WCHAR *,const WCHAR *,short *,const void *);
typedef uintptr_t (__cdecl *signal_fn)(int,int);
#define RESOLVE(d,n,t) ((t)(void *)GetProcAddress(d,n))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE m[2] = {LoadLibraryA("msvcm80.dll"),LoadLibraryA("msvcm90.dll")};
    HMODULE p[2] = {LoadLibraryA("msvcp80.dll"),LoadLibraryA("msvcp90.dll")};
    const char *names[] = {
        "?_Cin_func@std@@YAAEAV?$basic_istream@DU?$char_traits@D@std@@@1@XZ",
        "?_Wcin_func@std@@YAAEAV?$basic_istream@GU?$char_traits@G@std@@@1@XZ",
        "?_Wcout_func@std@@YAAEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@XZ",
        "?_Wclog_func@std@@YAAEAV?$basic_ostream@GU?$char_traits@G@std@@@1@XZ",
        "?_Wcerr_func@std@@YAAEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@XZ",
        "?_Id_func@?$codecvt@GDH@std@@SAAEAVid@locale@2@XZ",
        "?_Id_func@?$ctype@_W@std@@SAAEAVid@locale@2@XZ",
        "?classic@locale@std@@SAAEBV12@XZ"
    };
    int *counters[2];
    for (unsigned i = 0; i < 2; ++i) {
        CHECK(m[i] && p[i]);
        for (unsigned j = 0; j < sizeof(names)/sizeof(*names); ++j) {
            accessor a = RESOLVE(m[i],names[j],accessor);
            accessor b = RESOLVE(p[i],names[j],accessor);
            CHECK(a && b && a() && a() == b());
        }
        snapshot cvt = RESOLVE(m[i],"?_Getcvt@@YA?AU_Cvtvec@@XZ",snapshot);
        snapshot native = RESOLVE(p[i],"_Getcvt",snapshot);
        CHECK(cvt && native && cvt() == native());
        accessor counter = RESOLVE(m[i],"?_Init_cnt_func@Init@ios_base@std@@CAAEAHXZ",accessor);
        init_fn acquire = RESOLVE(m[i],"?_Init_ctor@Init@ios_base@std@@CAXPEAV123@@Z",init_fn);
        init_fn release = RESOLVE(m[i],"?_Init_dtor@Init@ios_base@std@@CAXPEAV123@@Z",init_fn);
        CHECK(counter && acquire && release);
        counters[i] = counter();
        CHECK(counters[i]);
        BYTE tmp = 0;
        int before = *counters[i] < 0 ? 0 : *counters[i];
        acquire(&tmp);
        CHECK(*counters[i] == before+1);
        release(&tmp);
        CHECK(*counters[i] == before);
        manip_fn set = RESOLVE(m[i],"?setw@std@@YA?AU?$_Smanip@_J@1@_J@Z",manip_fn);
        uintptr_t words[3] = {0,0,0x1234};
        CHECK(set && set(words,0x1122334455LL) == words);
        CHECK(words[0] && words[1] == 0x1122334455LL && words[2] == 0x1234);
        signal_fn signal_int = RESOLVE(m[i],"?signal@@YAP6MXH@ZHH@Z",signal_fn);
        CHECK(signal_int && signal_int(-1,0) == UINTPTR_MAX);
    }
    CHECK(counters[0] != counters[1]);
    exp_fn exponential = RESOLVE(m[0],"?_Exp@@YAFPEANNF@Z",exp_fn);
    scale_fn scale = RESOLVE(m[0],"?_FDscale@@YAFPEAMJ@Z",scale_fn);
    classify_fn classify = RESOLVE(m[0],"?_Getwctypes@@YAPEB_WPEB_W0PEAFPEBU_Ctypevec@@@Z",classify_fn);
    CHECK(exponential && scale && classify);
    double x = 0;
    float y = 3;
    CHECK(exponential(&x,1.5,-1) == -1 && x == 0.75);
    CHECK(scale(&y,3) == -1 && y == 24);
    const WCHAR text[] = L"Ab7";
    short types[4] = {0,0,0,0x5555};
    CHECK(classify(text,text+3,types,NULL) == text+3);
    CHECK((types[0]&C1_UPPER) && (types[1]&C1_LOWER) && (types[2]&C1_DIGIT) && types[3] == 0x5555);
    typedef int (__cdecl *prefix_fn)(const char **,char **);
    typedef int (__cdecl *mantissa_fn)(const char *, const char *, char **, LONG *, int);
    typedef double (__cdecl *exponent_fn)(double,LONG,int *);
    typedef float (__cdecl *single_fn)(float,LONG,int *);
    prefix_fn prefix = RESOLVE(m[0],"?_Stopfx@@YAHPEAPEBDPEAPEAD@Z",prefix_fn);
    mantissa_fn decimal = RESOLVE(m[0],"?_Stoflt@@YAHPEBD0PEAPEADQEAJH@Z",mantissa_fn);
    mantissa_fn hex = RESOLVE(m[0],"?_Stoxflt@@YAHPEBD0PEAPEADQEAJH@Z",mantissa_fn);
    exponent_fn power = RESOLVE(m[0],"?_LDtentox@@YAOOJPEAH@Z",exponent_fn);
    single_fn single = RESOLVE(m[0],"?_FDtentox@@YAMMJPEAH@Z",single_fn);
    CHECK(prefix && decimal && hex && power && single);
    const char *start = " -0x3.4p-1!", *cursor = start;
    char *end = NULL;
    LONG result[4] = {0,0,0x1122,0x3344};
    CHECK(prefix(&cursor, &end) == 9 && cursor == start + 2 && !end);
    CHECK(hex(start,cursor+2,&end,result,1) == 1 && *end == '!');
    CHECK(result[0] == -5 && result[1] == 0x34 && result[2] == 0x1122);
    start = "1234567895e+1:";
    CHECK(decimal(start,start,&end,result,1) == 1 && *end == ':');
    CHECK(result[0] == 2 && result[1] == 123456790 && result[2] == 0x1122);
    int err = 2;
    CHECK(power(0.75, 2, &err) == 75 && err == 2);
    CHECK(single(125.f, -2, &err) == 1.25f && err == 2);
    CHECK(power(1.0, -1000, &err) == 0.0 && err == 3);
    /* These VC8 diagnostics abort the process and are checked by name only. */
    CHECK(GetProcAddress(m[0],"?_Debug_message@std@@YAXPEBD0@Z"));
    CHECK(GetProcAddress(m[0],"?_Throw@std@@YAXAEBVexception@stdext@@@Z"));
    puts("PASS clr_mixed");
    return 0;
}
