#undef _WIN32_WINNT
#include "check.h"

typedef struct { float x, y; } Pair;
typedef struct { float x, y, width, height; } Box;
typedef struct { double value; int unit; int padding; } Grid;
typedef struct { double count; int64_t duration; int unit; int padding; } Repeat;
typedef struct { int64_t ticks; int unit; int padding; } Duration;
typedef struct { double v[16]; } Matrix;
typedef Box *(__cdecl *rect_ctor)(Box *, Pair, Pair);
typedef Pair *(__cdecl *size_result)(Pair *);
typedef float (__cdecl *coord)(const Box *);
typedef BYTE (__cdecl *contains)(const Box *, Pair);
typedef void (__cdecl *intersect)(Box *, Box);
typedef Grid *(__cdecl *grid_ctor)(Grid *, double, int);
typedef Repeat *(__cdecl *repeat_ctor)(Repeat *, double);
typedef Duration (__cdecl *duration_op)(Duration, Duration);
typedef int (__cdecl *compare)(Duration, Duration);
typedef BYTE (__cdecl *relation)(Duration, Duration);
typedef Matrix (__cdecl *matrix_op)(Matrix, Matrix);
typedef BYTE (__cdecl *can_invert)(const Matrix *);
typedef void (__cdecl *invert)(Matrix *);
#define LOAD(t,n) ((t)(void*)GetProcAddress(dll,n))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryA("vccorlib140.dll");
    CHECK(dll);
    rect_ctor rect = LOAD(rect_ctor,"??0Rect@Foundation@Windows@@QEAA@VPoint@12@0@Z");
    size_result size = LOAD(size_result,"?get@Empty@Size@Foundation@Windows@@SA?AV234@XZ");
    coord right = LOAD(coord,"?get@Right@Rect@Foundation@Windows@@QEAAMXZ");
    coord bottom = LOAD(coord,"?get@Bottom@Rect@Foundation@Windows@@QEAAMXZ");
    contains hit = LOAD(contains,"?Contains@Rect@Foundation@Windows@@QEAA_NVPoint@23@@Z");
    intersect clip = LOAD(intersect,"?Intersect@Rect@Foundation@Windows@@QEAAXV123@@Z");
    CHECK(rect && size && right && bottom && hit && clip);
    Box b;
    Pair empty;
    CHECK(size(&empty)==&empty && empty.x<0 && empty.y<0);
    CHECK(rect(&b,(Pair){-3,6},(Pair){4,1})==&b && b.x==-3 && b.y==1);
    CHECK(right(&b)==4 && bottom(&b)==6 && hit(&b,(Pair){4,1}) && !hit(&b,(Pair){4,0}));
    clip(&b,(Box){4,5,2,3});
    CHECK(b.x==4 && b.y==5 && b.width==0 && b.height==1);
    clip(&b,(Box){6,5,2,3});
    CHECK(b.x==4 && b.y==5 && b.width==-1 && b.height==-1);
    grid_ctor grid = LOAD(grid_ctor,"??0GridLength@Xaml@UI@Windows@@QEAA@NW4GridUnitType@123@@Z");
    repeat_ctor repeat = LOAD(repeat_ctor,"??0RepeatBehavior@Animation@Media@Xaml@UI@Windows@@QEAA@N@Z");
    Grid g={0,0,77};
    Repeat r={0,3344,2,88};
    CHECK(grid && repeat);
    CHECK(grid(&g,100.0,0)==&g && g.value==1.0 && g.unit==0 && g.padding==77);
    CHECK(grid(&g,3.5,2)==&g && g.value==3.5 && g.unit==2 && g.padding==77);
    CHECK(repeat(&r,2.75)==&r && r.count==2.75 && r.duration==0 && r.unit==0 && r.padding==88);

    duration_op sum=LOAD(duration_op,"??HDuration@Xaml@UI@Windows@@SA?AV0123@V0123@0@Z");
    duration_op sub=LOAD(duration_op,"??GDuration@Xaml@UI@Windows@@SA?AV0123@V0123@0@Z");
    compare cmp=LOAD(compare,"?Compare@Duration@Xaml@UI@Windows@@SAHV1234@0@Z");
    relation le=LOAD(relation,"??NDuration@Xaml@UI@Windows@@SA_NV0123@0@Z");
    CHECK(sum && sub && cmp && le);
    Duration none={0,0,0}, a={123,1,0}, t={-44,1,0}, forever={0,2,0};
    Duration u=sum(a,t), v=sub(a,t);
    CHECK(u.unit==1 && u.ticks==79 && v.unit==1 && v.ticks==167);
    CHECK(sum(a,forever).unit==2 && sub(forever,forever).unit==0);
    CHECK(cmp(none,t)==-1 && !le(none,t) && le(none,none));
    CHECK(cmp(a,t)==1 && le(a,forever) && !le(forever,a));
    matrix_op product=LOAD(matrix_op,"??DMatrix3D@Media3D@Media@Xaml@UI@Windows@@SA?AV012345@V012345@0@Z");
    can_invert valid=LOAD(can_invert,"?get@HasInverse@Matrix3D@Media3D@Media@Xaml@UI@Windows@@QEAA_NXZ");
    invert reverse=LOAD(invert,"?Invert@Matrix3D@Media3D@Media@Xaml@UI@Windows@@QEAAXXZ");
    CHECK(product && valid && reverse);
    Matrix m={{2,0,0,0,0,4,0,0,0,0,8,0,3,5,1,1}};
    Matrix orig=m;
    CHECK(valid(&m));
    reverse(&m);
    CHECK(m.v[0]==0.5 && m.v[12]==-1.5 && m.v[13]==-1.25);
    Matrix identity = product(orig,m);
    for(unsigned i=0;i!=16;++i) CHECK(identity.v[i]==(i%5==0 ? 1. : 0.));
    m.v[5]=0;
    CHECK(!valid(&m));
    puts("PASS clr_geometry");
    return 0;
}
