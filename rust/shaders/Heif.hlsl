// Reuse the viewer's transfer functions, gamut transforms and filtering.
#include "Storage.hlsl"

// Export.hlsl reads native codes at 1:1 and decodes the transfer itself
// except for narrow RGB. Keep this separate from preview filtering.
float4 DecodeStorage(float4 rgba)
{
    float4 decoded = 0.0;
    [branch] if (IsNarrowRgb())
        decoded = LinearStorage(rgba);
    else if (SourceEncoding.x > 3.5f)
        decoded = float4(SanitizeFinite3(rgba.rgb), saturate(rgba.a));
    else
        decoded = saturate(rgba * ViewerTools.w);
    return decoded;
}

// Average radiance, not PQ/HLG code values. For example a one-pixel white
// highlight on black should preserve its share of the total light. Cover
// partial edge texels exactly and bound work for extreme zoom-out.
float4 AreaSample(float2 uv, float2 dimensions, float2 footprint)
{
    float2 start = max(uv * dimensions - 0.5f * footprint, 0.0f);
    float2 end = min(uv * dimensions + 0.5f * footprint, dimensions);
    float2 base = floor(start);
    int2 span = int2(ceil(end) - base);
    // A 20K panorama on a 1430 px canvas spans 14 texels plus partial
    // edges. Sparse taps at this scale can invent high-contrast stripes.
    int2 taps = min(span, int2(16, 16));
    float2 stepSize = span / float2(taps);
    float4 accum = 0.0f;
    [loop]
    for (int y = 0; y < taps.y; ++y)
    {
        [loop]
        for (int x = 0; x < taps.x; ++x)
        {
            float2 lower = base + float2(x, y) * stepSize;
            float2 a = max(start, lower);
            float2 b = min(end, lower + stepSize);
            int2 texel = int2((a + b) * 0.5f);
            float4 sample = LinearStorage(SanitizeFinite4(PrimaryTexture.Load(int3(texel, 0))));
            float2 size = max(b - a, 0.0f);
            accum += float4(sample.rgb, 1.0f) * (sample.a * size.x * size.y);
        }
    }
    float2 area = end - start;
    return float4(accum.rgb / max(accum.a, 1e-8f), saturate(accum.a / (area.x * area.y)));
}

float4 HeifPSMain(VertexOutput input) : SV_TARGET
{
    float2 rawUv = ComputeRawImageUv(input.TexCoord);
    float2 dx = ddx(rawUv);
    float2 dy = ddy(rawUv);
    float4 fit = FitToImage(input.TexCoord);
    clip(fit.z - 0.5f);
    uint width, height;
    PrimaryTexture.GetDimensions(width, height);
    float2 dimensions = float2(width, height);
    float2 footprint = (abs(dx) + abs(dy)) * dimensions;
    float4 rgba;
    [branch]
    if (max(footprint.x, footprint.y) > 1.001f)
    {
        rgba = AreaSample(fit.xy, dimensions, footprint);
    }
    else
    {
        float4 sample = SampleTextureFiltered(PrimaryTexture, fit.xy, dx, dy, true);
        rgba = LinearStorage(SanitizeFinite4(sample));
    }

    // As in the mip and wide passes, apply HLG system gamma and the display
    // curve once to the filtered light, after removing the coverage weight.
    return ApplyViewerTools(DecodeBaseImageSample(rgba.rgb), rgba.a, input.TexCoord, input.Position.xy);
}
