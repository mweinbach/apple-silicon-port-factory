// dxc -T cs_6_5 -E Fallthrough -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo fallthrough.dxil fallthrough.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(32, 1, 1)]
void Fallthrough(uint i : SV_GroupIndex)
{
    uint lane = WaveGetLaneIndex();
    uint choice = src.Load(i * 4);
    dst.Store(lane * 32, choice);
    [branch] switch (choice) {
    case 0:
        dst.Store(lane * 32 + 4, WaveActiveBallot(true).x);
        // Both incoming edges must participate at this call.
    case 1:
        dst.Store(lane * 32 + 8, WaveActiveBallot(true).x);
        break;
    case 2:
        dst.Store(lane * 32 + 12, WaveReadLaneFirst(lane));
        break;
    default:
        dst.Store(lane * 32 + 16, WavePrefixCountBits(true));
        break;
    }
    dst.Store(lane * 32 + 20, WaveActiveBallot(true).x);
}
