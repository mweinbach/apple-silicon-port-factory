// Project-owned renderer control. Build VS and PS with DXC -T vs_6_0 / ps_6_0
// -E VS / PS -validator-version 1.6. Both stages read the same inline root image.
cbuffer Params : register(b0) { float4 tint; };

struct In {
    float2 position : POSITION;
    float4 color : COLOR1;
    float2 offset : TEXCOORD2;
};

struct Out {
    float4 position : SV_Position;
    float4 color : COLOR1;
    nointerpolation uint instance : INSTANCE_ID;
};

Out VS(In v, uint vertex : SV_VertexID, uint instance : SV_InstanceID) {
    Out o;
    o.position = float4(v.position + v.offset, 0.25, 1);
    o.color = float4(v.color.r * tint.x, v.color.g, float(vertex) * 0.25, v.color.a);
    o.instance = instance;
    return o;
}

float4 PS(Out v) : SV_Target0 {
    return float4(v.color.r, v.color.g * tint.y, v.color.b * tint.z, (1 + v.instance) * tint.w);
}
