// Reuse the viewer's transfer functions, gamut transforms and filtering.
#include "Storage.hlsl"

// Export.hlsl reads native codes at 1:1 and decodes the transfer itself
// except for narrow RGB. Keep this separate from preview filtering.
float4 DecodeStorage(float4 rgba)
{
    float4 decoded = 0.0;
    [branch] if (IsNarrowRgb())
        decoded = LinearStorage(rgba);
    else if (ViewerTools.w > 1.001f)
        decoded = saturate(rgba * ViewerTools.w);
    else if (SourceEncoding.x > 3.5f)
        decoded = float4(SanitizeFinite3(rgba.rgb), saturate(rgba.a));
    else
        decoded = saturate(rgba);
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

// Fallback to Heif.hlsl when filtering a single-layer image that is neither
// mipmapped nor eligible for tiled Linear preview (e.g., over-budget transparent
// Srgb/ScRgb or strips). For magnified views, AreaSample handles downscaling
// while straight-alpha/nonlinear magnification is linearized per tap in Heif.hlsl.
float4 ReadLinearTexel(int2 texel)
{
    return LinearStorage(SanitizeFinite4(PrimaryTexture.Load(int3(texel, 0))));
}

float4 MagnifyLinear(float2 uv, float2 dimensions, float texelsPerPixel)
{
    int2 maxTexel = int2((int)dimensions.x - 1, (int)dimensions.y - 1);
    float2 pos = (uv * dimensions) - 0.5f;
    float2 basePos = floor(pos);
    float2 f = pos - basePos;
    int2 baseTexel = int2(basePos);

    float4 wx = ComputeCatmullRomWeights(f.x);
    float4 wy = ComputeCatmullRomWeights(f.y);
    float wxArr[4] = { wx.x, wx.y, wx.z, wx.w };
    float wyArr[4] = { wy.x, wy.y, wy.z, wy.w };

    float4 catmull = 0.0f;
    float4 c00 = 0.0f, c10 = 0.0f, c01 = 0.0f, c11 = 0.0f;
    [unroll]
    for (int jy = 0; jy < 4; ++jy)
    {
        int iy = clamp(baseTexel.y + jy - 1, 0, maxTexel.y);
        float4 rowSum = 0.0f;
        [unroll]
        for (int jx = 0; jx < 4; ++jx)
        {
            int ix = clamp(baseTexel.x + jx - 1, 0, maxTexel.x);
            float4 tap = ReadLinearTexel(int2(ix, iy));
            float4 premul = float4(tap.rgb * tap.a, tap.a);
            rowSum += premul * wxArr[jx];
            if (jy == 1 && jx == 1) c00 = premul;
            if (jy == 1 && jx == 2) c10 = premul;
            if (jy == 2 && jx == 1) c01 = premul;
            if (jy == 2 && jx == 2) c11 = premul;
        }
        catmull += rowSum * wyArr[jy];
    }
    float4 min2x2 = min(min(c00, c10), min(c01, c11));
    float4 max2x2 = max(max(c00, c10), max(c01, c11));
    catmull = clamp(catmull, min2x2, max2x2);

    float2 fSharp = saturate(((f - 0.5f) / max(texelsPerPixel, 0.0001f)) + 0.5f);
    float4 pixelGrid = lerp(lerp(c00, c10, fSharp.x), lerp(c01, c11, fSharp.x), fSharp.y);
    float gridBlend = smoothstep(0.20f, 0.09f, texelsPerPixel);
    float4 filtered = lerp(catmull, pixelGrid, gridBlend);
    float alpha = saturate(filtered.a);
    return float4(alpha > 0.00001f ? (filtered.rgb / alpha) : 0.0f, alpha);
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
    float texelsPerPixel = max(length(dx * dimensions), length(dy * dimensions));
    float4 rgba;
    [branch]
    if (max(footprint.x, footprint.y) > 1.001f)
    {
        rgba = AreaSample(fit.xy, dimensions, footprint);
    }
    else if (texelsPerPixel < 0.999f)
    {
        rgba = MagnifyLinear(fit.xy, dimensions, texelsPerPixel);
    }
    else
    {
        int2 texel = clamp(int2(fit.xy * dimensions), int2(0, 0), int2((int)width - 1, (int)height - 1));
        rgba = ReadLinearTexel(texel);
    }

    // As in the mip and wide passes, apply HLG system gamma and the display
    // curve once to the filtered light, after removing the coverage weight.
    return ApplyViewerTools(DecodeBaseImageSample(rgba.rgb), rgba.a, input.TexCoord, input.Position.xy);
}
