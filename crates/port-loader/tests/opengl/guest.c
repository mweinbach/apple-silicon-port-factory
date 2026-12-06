// Freestanding x86-64 Windows guest. Only the 1.1 calls are static imports.
// Newer calls must cross the same WGL lookup and Win64 bridge as an application.
typedef unsigned U;
typedef unsigned char Byte;
typedef long long Size;
typedef void *Handle;
#define DLL __declspec(dllimport)
DLL Handle GetStdHandle(U);
DLL int WriteFile(Handle, const void *, U, U *, void *);
DLL void ExitProcess(U);
DLL Handle CreateCompatibleDC(Handle);
DLL Handle CreateBitmap(int,int,U,U,const void *);
DLL Handle SelectObject(Handle,Handle);
DLL Handle wglCreateContext(Handle);
DLL int wglMakeCurrent(Handle,Handle);
DLL int wglDeleteContext(Handle);
DLL Handle wglGetProcAddress(const char *);
DLL const char *glGetString(U);
DLL U glGetError(void);
DLL void glGetIntegerv(U,int *);
DLL void glViewport(int,int,int,int);
DLL void glScissor(int,int,int,int);
DLL void glEnable(U);
DLL void glDisable(U);
DLL void glClearColor(float,float,float,float);
DLL void glClear(U);
DLL void glGenTextures(int,U *);
DLL void glBindTexture(U,U);
DLL void glTexParameteri(U,U,int);
DLL void glTexImage2D(U,int,int,int,int,int,U,U,const void *);
DLL void glDrawArrays(U,int,int);
DLL void glDrawElements(U,int,U,const void *);
DLL void glReadPixels(int,int,int,int,U,U,void *);
DLL void glPixelStorei(U,int);
DLL void glBegin(U);
DLL void glVertex2f(float,float);
DLL void glColor3f(float,float,float);
DLL void glEnd(void);

static void say(const char *s) {
    U n=0,written;
    while(s[n]) ++n;
    WriteFile(GetStdHandle(-11),s,n,&written,0);
}
static int contains(const char *s,const char *part) {
    for(;*s;++s) {
        U i=0;
        while(part[i] && s[i]==part[i]) ++i;
        if(!part[i]) return 1;
    }
    return 0;
}
#define STR_(n) #n
#define STR(n) STR_(n)
#define CHECK(test) do { if(!(test)) { say("WGL_FAIL line " STR(__LINE__) " " #test "\n"); ExitProcess(1); } } while(0)
#define OK() CHECK(glGetError()==0)
#define BAD() CHECK(glGetError()==0x502)
#define PROCS(X) \
    X(U,CreateShader,(U)) \
    X(void,ShaderSource,(U,int,const char *const *,const int *)) \
    X(void,GetShaderSource,(U,int,int *,char *)) \
    X(void,CompileShader,(U)) \
    X(void,GetShaderiv,(U,U,int *)) \
    X(void,GetShaderInfoLog,(U,int,int *,char *)) \
    X(void,DeleteShader,(U)) \
    X(Byte,IsShader,(U)) \
    X(U,CreateProgram,(void)) \
    X(void,AttachShader,(U,U)) \
    X(void,DetachShader,(U,U)) \
    X(void,LinkProgram,(U)) \
    X(void,GetProgramiv,(U,U,int *)) \
    X(void,GetProgramInfoLog,(U,int,int *,char *)) \
    X(void,UseProgram,(U)) \
    X(void,DeleteProgram,(U)) \
    X(Byte,IsProgram,(U)) \
    X(int,GetAttribLocation,(U,const char *)) \
    X(int,GetUniformLocation,(U,const char *)) \
    X(void,Uniform4f,(int,float,float,float,float)) \
    X(void,Uniform1i,(int,int)) \
    X(void,Uniform1ui,(int,U)) \
    X(void,UniformMatrix4fv,(int,int,Byte,const float *)) \
    X(void,GenBuffers,(int,U *)) \
    X(void,BindBuffer,(U,U)) \
    X(void,BufferData,(U,Size,const void *,U)) \
    X(void,GetBufferSubData,(U,Size,Size,void *)) \
    X(void,BindBufferBase,(U,U,U)) \
    X(void,BindBufferRange,(U,U,U,Size,Size)) \
    X(void,GenVertexArrays,(int,U *)) \
    X(void,BindVertexArray,(U)) \
    X(void,EnableVertexAttribArray,(U)) \
    X(void,VertexAttribPointer,(U,int,U,Byte,int,const void *)) \
    X(void,ActiveTexture,(U)) \
    X(void,DispatchCompute,(U,U,U)) \
    X(void,MemoryBarrier,(U))
#define DECL(ret,name,args) static ret (*name) args;
PROCS(DECL)
#define LOAD(ret,name,args) name=(ret (*) args)wglGetProcAddress("gl" #name); CHECK(name);

enum { VS=0x8b31, FS=0x8b30, CS=0x91b9, ARRAY=0x8892, ELEMENT=0x8893,
       UBO=0x8a11, SSBO=0x90d2, STATIC=0x88e4, TEX=0xde1, RGBA=0x1908, U8=0x1401 };
static char log_text[4096];
static const char vertex[] =
    "layout(location=3) in vec2 pos; layout(location=1) out vec2 uv;\n"
    "uniform mat4 transform;\n"
    "void main(){ uv=pos*0.5+0.5; gl_Position=transform*vec4(pos,-0.5,1.0);\n"
    " if(gl_VertexID==1) return;\n"
    " if(gl_VertexID<1 || gl_VertexID>3 || gl_InstanceID!=0) gl_Position.w=0.0; }\n";
static const char *fragment =
    "layout(location=1) in vec2 coord; out vec4 rgba;\n"
    "layout(location=5) uniform vec4 tint; uniform sampler2D tex;\n"
    "vec4 shade(vec2 p){return texture(tex,p)*tint;}\n"
    "void main(){ rgba=shade(coord);\n"
    " if (!gl_FrontFacing || abs(gl_FragCoord.z-0.25)>0.001 || dFdy(coord.y)<=0.0) rgba=vec4(1,0,1,1);\n"
    " if ((gl_FragCoord.y<12.0)!=(coord.y<0.5)) rgba=vec4(1,1,0,1); }\n";
static const char *compute =
    "layout(local_size_x=4,local_size_y=2) in;\n"
    "layout(std140,binding=3) uniform Params { uvec4 mul; } p;\n"
    "layout(std430,binding=3) buffer Words { uint bias; uint data[]; } b;\n"
    "uniform uint addend;\n"
    "void main(){uint i=gl_GlobalInvocationID.x + 8u*gl_GlobalInvocationID.y;\n"
    " if(i<uint(b.data.length())) { if(false) b.data[i]=0u;\n"
    " else b.data[i]=b.data[i]*p.mul.x+b.bias+addend+i; }}\n";

static const char unmatched[] =
    "layout(location=1) in vec3 coord; out vec4 c; void main(){ c=vec4(coord,1); }";
static const char alternate[] =
    "layout(location=1) in vec2 coord; out vec4 c; void main(){ c=vec4(coord.x,0.5,0.75,1); }";
static const char strip_compute[] =
    "layout(local_size_x=2) in;\n"
    "layout(std430,binding=7) buffer Corners { vec4 data[]; } b;\n"
    "void main(){uint i=gl_GlobalInvocationID.x; if(i<uint(b.data.length()))\n"
    " b.data[i]=vec4((i&1u)==0u?-1.0:1.0,(i&2u)==0u?-1.0:1.0,0,1);}\n";
static const char strip_vertex[] =
    "in vec2 pos; layout(location=0) in vec4 tint;\n"
    "noperspective out vec2 uv; layout(location=0) out vec4 color;\n"
    "void main(){gl_Position=vec4(pos,0,1); uv=pos*0.5+0.5; color=tint;}\n";
static const char strip_fragment[] =
    "noperspective in vec2 uv; layout(location=0) in vec4 color; out vec4 c;\n"
    "void main(){c=vec4(uv.x<0.5?color.r:0.0,uv.y<0.5?color.g:0.0,color.ba);}\n";

static U stage(U type,const char *body,int want) {
    const char *parts[2]={"#version 450 core\nignored",body};
    int lengths[2]={18,-1}, status=-1;
    U s=CreateShader(type);
    CHECK(s);
    ShaderSource(s,2,parts,lengths);
    char prefix[8];
    int copied=-1, source_length=-1, body_length=0;
    while(body[body_length]) ++body_length;
    GetShaderiv(s,0x8b88,&source_length);
    CHECK(source_length==18+body_length+1);
    GetShaderSource(s,sizeof(prefix),&copied,prefix);
    CHECK(copied==7 && prefix[7]==0 && contains(prefix,"#versio"));
    CompileShader(s);
    GetShaderiv(s,0x8b81,&status);
    GetShaderInfoLog(s,sizeof(log_text),0,log_text);
    if(status!=want) { say(log_text); say("\n"); }
    CHECK(status==want);
    if(!want) CHECK(log_text[0]);
    OK();
    return s;
}

static void link_status(U p,int want) {
    int status=-1;
    LinkProgram(p);
    GetProgramiv(p,0x8b82,&status);
    GetProgramInfoLog(p,sizeof(log_text),0,log_text);
    if(status!=want) { say(log_text); say("\n"); }
    CHECK(status==want);
    if(!want) CHECK(log_text[0]);
    OK();
}

static void pixel(int x,int y,int r,int g,int b,int a) {
    Byte got[4];
    glReadPixels(x,y,1,1,RGBA,U8,got);
    OK();
    int expected[4]={r,g,b,a};
    for(int i=0;i<4;++i) {
        if(got[i]+1<expected[i] || got[i]>expected[i]+1) {
            char hex[11];
            for(int k=0;k<4;++k) {
                hex[k*2]="0123456789abcdef"[got[k]>>4];
                hex[k*2+1]="0123456789abcdef"[got[k]&15];
            }
            hex[8]='\n'; hex[9]=0;
            say("unexpected RGBA "); say(hex);
            CHECK(0);
        }
    }
}

static void fixed(void) {
    glViewport(0,0,32,32);
    glClearColor(0,0,0,0);
    glClear(0x4000);
    glColor3f(0,1,0);
    glBegin(4);
    glVertex2f(-1,-1); glVertex2f(1,-1); glVertex2f(-1,1);
    glEnd();
    pixel(5,5,0,255,0,255);
    say("WGL_FIXED_OK\n");
}

static void graphics(void) {
    U v=stage(VS,vertex,1), f=stage(FS,fragment,1), p=CreateProgram();
    // A source edit without recompilation must leave the last compiled shader
    // intact, including the original bytes captured for the linked recipe.
    const char *pending="uncompiled replacement";
    ShaderSource(v,1,&pending,0);
    AttachShader(p,f); AttachShader(p,v);
    DeleteShader(v); CHECK(IsShader(v));
#if CASE == 3
    link_status(p,0);
    CHECK(contains(log_text,"archive-only"));
    UseProgram(p); BAD();
    say("WGL_ARCHIVE_MISS_OK\n");
    // Shader objects still load even when sealed linking correctly refuses
    // the missing device archive. Exercise the other six original requests.
    DeleteShader(stage(FS,unmatched,1));
    DeleteShader(stage(FS,alternate,1));
    DeleteShader(stage(CS,compute,1));
    DeleteShader(stage(CS,strip_compute,1));
    DeleteShader(stage(VS,strip_vertex,1));
    DeleteShader(stage(FS,strip_fragment,1)); OK();
    say("WGL_STAGES_OK\n");
    return;
#else
    link_status(p,1);
#endif
    int attached=0, attributes=0, uniforms=0;
    GetProgramiv(p,0x8b85,&attached);
    GetProgramiv(p,0x8b89,&attributes);
    GetProgramiv(p,0x8b86,&uniforms);
    CHECK(attached==2 && attributes==1 && uniforms==3);
    CHECK(GetAttribLocation(p,"pos")==3);
    CHECK(GetUniformLocation(p,"absent")==-1);
    int tint=GetUniformLocation(p,"tint");
    CHECK(tint==5);
    UseProgram(p);
    Uniform1i(tint,1); BAD();
    Uniform4f(-1,0,0,0,0); OK();
    Uniform4f(tint,0.5f,0.25f,1,0.75f);
    int matrix=GetUniformLocation(p,"transform"),sampler=GetUniformLocation(p,"tex");
    CHECK(matrix>=0 && sampler>=0);
    const float identity[16]={1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1};
    UniformMatrix4fv(matrix,1,0,identity);
    Uniform1i(sampler,2);
    OK();
    glViewport(4,4,16,16);
    glClearColor(0,0,0,0);
    glClear(0x4000);
    glBegin(4); BAD();
    DispatchCompute(1,1,1); BAD();

    U vao,b[2],tex;
    GenVertexArrays(1,&vao); BindVertexArray(vao);
    GenBuffers(2,b); BindBuffer(ARRAY,b[0]);
    const float vertices[]={0,0,0, 0,-1,-1, 0,3,-1, 0,-1,3};
    BufferData(ARRAY,sizeof(vertices),vertices,STATIC);
    VertexAttribPointer(3,2,0x1406,0,12,(void *)4);
    EnableVertexAttribArray(3);
    BindBuffer(ARRAY,0);
    const unsigned short indices[]={1,2,3};
    BindBuffer(ELEMENT,b[1]);
    BufferData(ELEMENT,sizeof(indices),indices,STATIC);
    glDrawArrays(4,1,3); BAD(); // missing sampler
    ActiveTexture(0x84c2);
    glGenTextures(1,&tex); glBindTexture(TEX,tex);
    const Byte rgba[]={255,0,0,255, 0,255,0,255, 0,0,255,255, 255,255,255,255};
    glTexImage2D(TEX,0,0x8058,2,2,0,RGBA,U8,rgba);
    glTexParameteri(TEX,0x2801,0x2600);
    glTexParameteri(TEX,0x2800,0x2600);
    ActiveTexture(0x84c0);
    OK();
    glDrawArrays(4,2,3); BAD(); // out-of-range vertex fetch
    glDrawElements(4,3,0x1403,(void *)2); BAD();
    glEnable(0x0be2); glDrawArrays(4,1,3); BAD(); glDisable(0x0be2);
    pixel(6,6,0,0,0,0);
    glEnable(0x0b44);
    glDrawArrays(4,1,3); OK();
    pixel(6,6,128,0,0,191);
    pixel(17,6,0,64,0,191);
    pixel(6,17,0,0,255,191);
    pixel(17,17,128,64,255,191);
    pixel(2,2,0,0,0,0);

    U bad=stage(FS,unmatched,1);
    DetachShader(p,f); AttachShader(p,bad);
    link_status(p,0);
    CHECK(contains(log_text,"unmatched fragment input"));
    UseProgram(p); BAD();
    int current=0; glGetIntegerv(0x8b8d,&current); CHECK((U)current==p);
    // The old executable is still installed. A scoped indexed draw with a
    // zero element offset must preserve the other pixels.
    Uniform4f(tint,1,1,1,1);
    glScissor(4,4,8,8); glEnable(0x0c11);
    glDrawElements(4,3,0x1403,0); OK();
    pixel(6,6,255,0,0,255);
    pixel(17,17,128,64,255,191);
    glDisable(0x0c11); glDisable(0x0b44);

    // A different guest fragment body must change the output and form a
    // different prewarm recipe. The matrix defaults to zero after relinking.
    U other=stage(FS,alternate,1);
    DetachShader(p,bad); AttachShader(p,other); link_status(p,1);
    UniformMatrix4fv(GetUniformLocation(p,"transform"),1,0,identity);
    glDrawArrays(4,1,3); OK();
    pixel(6,6,40,128,191,255);
    DeleteShader(other); DeleteShader(f); DeleteShader(bad);
    DeleteProgram(p); CHECK(IsProgram(p));
    UseProgram(0);
    CHECK(!IsProgram(p) && !IsShader(v));
    BindVertexArray(0);
    OK();
    say("WGL_DRAW_OK\n");
}

static void dispatch(void) {
    U cs=stage(CS,compute,1), p=CreateProgram();
    AttachShader(p,cs); link_status(p,1); UseProgram(p);
    int size[3]={0};
    GetProgramiv(p,0x8267,size);
    CHECK(size[0]==4 && size[1]==2 && size[2]==1);
    int location=GetUniformLocation(p,"addend"); CHECK(location>=0);
    Uniform1ui(location,7);
    glDrawArrays(4,0,3); BAD();
    DispatchCompute(2,2,1); BAD(); // missing blocks
    U buffers[2],data[96],result[96];
    for(U i=0;i<96;++i) data[i]=i;
    data[64]=5;
    const U params[4]={3,0,0,0};
    GenBuffers(2,buffers);
    BindBuffer(UBO,buffers[0]); BufferData(UBO,sizeof(params),params,STATIC);
    BindBuffer(SSBO,buffers[1]); BufferData(SSBO,sizeof(data),data,STATIC);
    BindBufferRange(SSBO,3,buffers[1],256,80);
    BindBufferRange(UBO,3,buffers[1],256,16);
    DispatchCompute(2,2,1); BAD(); // overlapping writable bindings
    BindBufferBase(UBO,3,buffers[0]);
    DispatchCompute(2,2,1);
    MemoryBarrier(0x2200);
    GetBufferSubData(SSBO,0,sizeof(result),result);
    OK();
    for(U i=0;i<96;++i) {
        U expected=i>=65 && i<84 ? data[i]*3+5+7+(i-65) : data[i];
        CHECK(result[i]==expected);
    }
    UseProgram(0);
    DeleteProgram(p); DeleteShader(cs);
    say("WGL_COMPUTE_OK\n");
}

// Reuse the compute output as a vertex stream. Both shaders declare an
// implicit location before explicitly reserving slot zero. Check every BGRA
// byte, including the untouched framebuffer, row padding and skipped rows.
static void generated_strip(void) {
    U cs=stage(CS,strip_compute,1);
    U compute_program=CreateProgram();
    AttachShader(compute_program,cs); link_status(compute_program,1); UseProgram(compute_program);
    U buffers[3],words[84],result[84];
    for(U i=0;i<84;++i) words[i]=0xdead0000u+i;
    GenBuffers(3,buffers);
    BindBuffer(SSBO,buffers[0]); BufferData(SSBO,sizeof(words),words,STATIC);
    BindBufferRange(SSBO,7,buffers[0],256,64);
    DispatchCompute(3,1,1);
    MemoryBarrier(0x201); // vertex attribute array and buffer update
    GetBufferSubData(SSBO,0,sizeof(result),result); OK();
    for(U i=0;i<4;++i) {
        words[64+4*i]=(i&1)?0x3f800000:0xbf800000;
        words[65+4*i]=(i&2)?0x3f800000:0xbf800000;
        words[66+4*i]=0; words[67+4*i]=0x3f800000;
    }
    for(U i=0;i<84;++i) CHECK(result[i]==words[i]);

    U vs=stage(VS,strip_vertex,1);
    U fs=stage(FS,strip_fragment,1);
    U p=CreateProgram(),vao;
    AttachShader(p,vs); AttachShader(p,fs); link_status(p,1); UseProgram(p);
    DeleteProgram(compute_program); DeleteShader(cs);
    int pos=GetAttribLocation(p,"pos");
    CHECK(pos>0 && GetAttribLocation(p,"tint")==0);
    GenVertexArrays(1,&vao); BindVertexArray(vao);
    BindBuffer(ARRAY,buffers[0]); VertexAttribPointer(pos,2,0x1406,0,16,(void *)256);
    EnableVertexAttribArray(pos);
    const Byte tint[]={17,65,139,221, 17,65,139,221, 17,65,139,221, 17,65,139,221};
    BindBuffer(ARRAY,buffers[1]); BufferData(ARRAY,sizeof(tint),tint,STATIC);
    VertexAttribPointer(0,4,U8,1,0,0); EnableVertexAttribArray(0);
    const Byte ix[]={99,0,1,2,3};
    BindBuffer(ELEMENT,buffers[2]); BufferData(ELEMENT,sizeof(ix),ix,STATIC);
    glViewport(4,6,12,10);
    glClearColor(0,0,0,1); glClear(0x4000);
    glEnable(0x0c11); glScissor(7,8,20,20);
    glDrawElements(5,4,U8,(void *)1); OK();
    glDisable(0x0c11);

    // 35 pixels per row at 8-byte alignment takes 144 bytes.
    static Byte packed[34][144];
    for(int j=0;j<34;++j) for(int k=0;k<144;++k) packed[j][k]=0xa5;
    glPixelStorei(0x0d02,35); glPixelStorei(0x0d03,1);
    glPixelStorei(0x0d04,2); glPixelStorei(0x0d05,8);
    glReadPixels(0,0,32,32,0x80e1,U8,packed); OK();
    for(int j=0;j<34;++j) for(int k=0;k<144;++k) {
        int x=k/4-2,y=j-1;
        Byte want=0xa5;
        if(x>=0 && x<32 && y>=0 && y<32) {
            int drawn=x>=7 && x<16 && y>=8 && y<16;
            Byte bgra[]={drawn?139:0,drawn && y<11?65:0,drawn && x<10?17:0,drawn?221:255};
            want=bgra[k%4];
        }
        CHECK(packed[j][k]==want);
    }
    glPixelStorei(0x0d02,0); glPixelStorei(0x0d03,0);
    glPixelStorei(0x0d04,0); glPixelStorei(0x0d05,4);
    BindVertexArray(0); UseProgram(0); DeleteProgram(p); DeleteShader(vs); DeleteShader(fs);
    OK();
    say("WGL_STRIP_OK 84 words and 1024 pixels with packing guards\n");
}

// CASE selects a control in a fresh process. No test-only entry points in
// the runtime, no window, and no precompiled shader or Windows binary assets.
void mainCRTStartup(void) {
    Handle dc=CreateCompatibleDC(0);
    CHECK(dc);
    Handle bitmap=CreateBitmap(32,32,1,32,0); CHECK(bitmap);
    SelectObject(dc,bitmap);
    Handle rc=wglCreateContext(dc); CHECK(rc && wglMakeCurrent(dc,rc));
    CHECK(contains(glGetString(0x1f02),"1.1.0"));
    CHECK(!wglGetProcAddress("glBindFramebuffer"));
#if CASE == 1
    CHECK(!wglGetProcAddress("glCreateShader"));
    fixed();
    say("WGL_DEFAULT_OK\n");
#else
    PROCS(LOAD)
    stage(VS,"void main(){gl_Position=vec4(gl_VertexIndex);}",0);
#if CASE == 0
    CHECK(contains(log_text,"gl_VertexIndex"));
    stage(FS,"out vec4 color; void main(){color = ;}",0);
#else
    CHECK(contains(log_text,"cache-only lookup"));
#endif
#if CASE == 2
    // Whitespace alone changes the byte identity of an otherwise valid stage.
    char changed[sizeof(vertex)+1];
    for(U i=0;i<sizeof(vertex)-1;++i) changed[i]=vertex[i];
    changed[sizeof(vertex)-1]=' ';
    changed[sizeof(vertex)]=0;
    stage(VS,changed,0);
    CHECK(contains(log_text,"cache-only lookup"));
    say("WGL_STAGE_MISS_OK\n");
#else
    graphics();
#if CASE != 3
    dispatch();
    generated_strip();
    fixed();
    say("WGL_REPLAYABLE_OK\n");
#endif
#endif
#endif
    CHECK(wglMakeCurrent(0,0)); CHECK(wglDeleteContext(rc));
    ExitProcess(0);
}
