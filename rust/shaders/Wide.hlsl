#include "../../Rendering/Shaders/GainMap.hlsl"

#ifndef DISPLAY
RWTexture2D<float4> FitOutput : register(u0);
groupshared float4 partial[64];

// Like LinearizeSourcePSMain, with the low-bit UNORM scaling used by HeifPSMain.
// Keep HLG in scene light so the display's system gamma can change on redraw.
float4 WideLinearSample(int2 texel)
{
    float4 rgba = SanitizeFinite4(PrimaryTexture.Load(int3(texel, 0)));
    float transfer = SourceEncoding.x;
    if (transfer < 3.5f)
        rgba = saturate(rgba * ViewerTools.w);
    float3 rgb = rgba.rgb;
    if (transfer > 3.5f)
        return float4(rgb * rgba.a, rgba.a);
    if (transfer > 2.5f)
        rgb = PqToSceneLinear(rgb);
    else if (transfer > 1.5f)
        rgb = max(HlgToSceneLinear(rgb), 0.0f);
    else if (transfer > 0.5f)
        rgb = Rec709ToLinear(rgb);
    else if (SourceEncoding.y > 3.5f)
        rgb = AdobeRgbToLinear(rgb);
    else if (SourceEncoding.y > 2.5f)
        rgb = RommRgbToLinear(rgb);
    else
        rgb = SrgbToLinear(rgb);
    return float4(SanitizeFinite3(rgb) * rgba.a, rgba.a);
}

// One group per destination pixel. Express the source footprint in integer
// units of 1/dst to give both sides of a strip boundary the same endpoints.
[numthreads(8, 8, 1)]
void WideCS(uint3 group : SV_GroupID, uint3 lane : SV_GroupThreadID, uint index : SV_GroupIndex)
{
    uint2 dest = group.xy + uint2(GainMapMin.xy);
    uint2 origin = uint2(GainMapMin.zw);
    uint2 src = uint2(GainMapMax.xy);
    uint2 dst = uint2(GainMapMax.zw);
    uint2 a = dest * src;
    uint2 b = a + src;
    uint2 first = max(a / dst, uint2(Gamma.xy));
    uint2 last = min((b - 1u) / dst, uint2(Gamma.zw) - 1u);
    float4 accum = 0;
    [loop] for (uint y = first.y + lane.y; y <= last.y; y += 8)
    {
        uint wy = min(b.y, (y + 1u) * dst.y) - max(a.y, y * dst.y);
        [loop] for (uint x = first.x + lane.x; x <= last.x; x += 8)
        {
            uint wx = min(b.x, (x + 1u) * dst.x) - max(a.x, x * dst.x);
            accum += WideLinearSample(int2(uint2(x, y) - origin)) * float(wx * wy);
        }
    }
    partial[index] = accum;
    [unroll] for (uint stride = 32; stride > 0; stride >>= 1)
    {
        GroupMemoryBarrierWithGroupSync();
        if (index < stride)
            partial[index] += partial[index + stride];
    }
    if (index == 0)
        FitOutput[dest + uint2(OffsetSdr.xy)] = partial[0] / (float(src.x) * float(src.y));
}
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
