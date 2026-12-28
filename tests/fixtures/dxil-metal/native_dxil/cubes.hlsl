// dxc -T cs_6_6 -E Cubes -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo cubes.dxil cubes.hlsl
TextureCube<float4> singleCube : register(t0);
TextureCubeArray<float4> cubes : register(t1);
SamplerState samp : register(s0);
RWStructuredBuffer<float4> dst : register(u0);
[numthreads(6,1,1)]
void Cubes(uint id : SV_DispatchThreadID) {
    float3 direction = (id < 2 ? float3(1,0,0) : id < 4 ? float3(0,1,0) : float3(0,0,1)) * ((id&1) ? -1 : 1);
    uint w,h,n,m;
    cubes.GetDimensions(0,w,h,n,m);
    float4 coord=float4(direction,float(id)-2.5);
    dst[id*2]=float4(singleCube.SampleLevel(samp,direction,0).x,cubes.SampleLevel(samp,coord,0).y,cubes.GatherBlue(samp,coord).z,singleCube.GatherAlpha(samp,direction).w);
    dst[id*2+1]=float4(w,h,n,m);
}
