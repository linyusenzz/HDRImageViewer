#include "Storage.hlsl"

#ifndef DISPLAY
// LinearStorage premultiplies before reduction. HLG stays in scene
// light so changing display headroom doesn't require another reduction.
float4 WideLinearSample(int2 texel)
{
    return LinearStorage(SanitizeFinite4(PrimaryTexture.Load(int3(texel, 0))));
}

// Express the source footprint in integer units of 1/dst to give both
// sides of a strip boundary the same endpoints in either reduction path.
float4 Accumulate(uint2 dest, uint2 lane, uint stride)
{
    uint2 origin = uint2(GainMapMin.zw);
    uint2 src = uint2(GainMapMax.xy);
    uint2 dst = uint2(GainMapMax.zw);
    uint2 a = dest * src;
    uint2 b = a + src;
    uint2 first = max(a / dst, uint2(Gamma.xy));
    uint2 last = min((b - 1u) / dst, uint2(Gamma.zw) - 1u);
    float4 accum = 0;
    [loop] for (uint y = first.y + lane.y; y <= last.y; y += stride)
    {
        uint wy = min(b.y, (y + 1u) * dst.y) - max(a.y, y * dst.y);
        [loop] for (uint x = first.x + lane.x; x <= last.x; x += stride)
        {
            uint wx = min(b.x, (x + 1u) * dst.x) - max(a.x, x * dst.x);
            accum += WideLinearSample(int2(uint2(x, y) - origin)) * float(wx * wy);
        }
    }
    return accum;
}

#ifdef REDUCE_PIXEL
// The viewport selects the destination columns or rows of the current
// strip. Extra passes bound the serial work per pixel for tiny previews.
float4 WideReducePS(VertexOutput input) : SV_TARGET
{
    uint2 src = uint2(GainMapMax.xy);
    return Accumulate(uint2(input.Position.xy), uint2(0, 0), 1) / (float(src.x) * float(src.y));
}
#else
RWTexture2D<float4> FitOutput : register(u0);

// One invocation per output pixel for footprints up to 8:1. Restrict
// rounded-up groups to this dispatch's strip, not just the full surface.
[numthreads(8, 8, 1)]
void WideDirectCS(uint3 thread : SV_DispatchThreadID)
{
    if (any(thread.xy >= uint2(OffsetSdr.zw)))
        return;
    uint2 dest = thread.xy + uint2(GainMapMin.xy);
    uint2 src = uint2(GainMapMax.xy);
    FitOutput[dest + uint2(OffsetSdr.xy)] =
        Accumulate(dest, uint2(0, 0), 1) / (float(src.x) * float(src.y));
}

groupshared float4 partial[64];

[numthreads(8, 8, 1)]
void WideCS(uint3 group : SV_GroupID, uint3 lane : SV_GroupThreadID, uint index : SV_GroupIndex)
{
    uint2 dest = group.xy + uint2(GainMapMin.xy);
    uint2 src = uint2(GainMapMax.xy);
    partial[index] = Accumulate(dest, lane.xy, 8);
    [unroll] for (uint stride = 32; stride > 0; stride >>= 1)
    {
        GroupMemoryBarrierWithGroupSync();
        if (index < stride)
            partial[index] += partial[index + stride];
    }
    if (index == 0)
        FitOutput[dest + uint2(OffsetSdr.xy)] = partial[0] / (float(src.x) * float(src.y));
}
#endif
#else
float4 WideDisplay(VertexOutput input) : SV_TARGET
{
    int2 pos = int2(input.Position.xy) - int2(GainMapMin.xy);
    clip(float2(pos));
    clip(GainMapMin.zw - 1.0f - float2(pos));
    float4 c = PrimaryTexture.Load(int3(pos, 0));
    [loop] for (uint i = 1; i < uint(GainMapMax.z); ++i)
        c += PrimaryTexture.Load(int3(pos + int(i) * int2(GainMapMax.xy), 0));
    // A single FP16 highlight can still be visible with coverage below 1e-5.
    float3 rgb = c.a > 0.0f ? c.rgb / c.a : 0.0f;
    return ApplyViewerTools(DecodeBaseImageSample(rgb), c.a, input.TexCoord, input.Position.xy);
}
#endif
