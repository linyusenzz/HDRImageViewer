#include "Storage.hlsl"

float4 ReadLinear(int2 coord)
{
    float4 value = SanitizeFinite4(PrimaryTexture.Load(int3(coord, 0)));
    return LinearStorage(value);
}

float4 LinearViewPS(VertexOutput input) : SV_TARGET
{
    int2 p = int2(input.Position.xy) * STEP + int2(ImageLayout.zw);
#if STEP == 2
    // Only used for even source dimensions and reductions of at least 2:1.
    return (ReadLinear(p) + ReadLinear(p + int2(1, 0))
        + ReadLinear(p + int2(0, 1)) + ReadLinear(p + int2(1, 1))) * 0.25f;
#else
    return ReadLinear(p);
#endif
}
