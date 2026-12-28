// Red is deliberately absent on even columns. Keep another output in the
// original interface so each branch emits its own DXIL stores before linking.
struct Pair { float4 color : SV_Target0; float other : SV_Target1; };
Pair Partial(float4 p : SV_Position) {
    Pair o;
    o.color.yz = p.xy;
    [branch] if ((uint(p.x) & 1) != 0) {
        o.color.xw = p.xy;
        o.other = p.y;
        return o;
    }
    o.other = p.x;
    return o;
}

float Kill(float4 p : SV_Position) : SV_Target0 {
    if ((uint(p.x) & 1) == 0) discard;
    return 0.5;
}
