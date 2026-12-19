// Native gain-map presentation shader for Rust. Includes GainMap.hlsl for all
// shared color math, filtering, tone mapping, and output mapping, while
// adding:
//   - Linear-light AreaSample downsampling for unmipped/nonlinear gain bases
//     (HEIF/AVIF, JXL, ProPhoto/AdobeRGB/Rec.709 JPEG, transparent bases)
//   - Premultiplied-alpha filtering when non-opaque base pixels are present
//   - Adaptive headroom weighting for inverse gain maps (HDR-13)
#define NATIVE_GAIN_PLANES 1
#include "../../Rendering/Shaders/GainMap.hlsl"

float3 DecodeGainBaseTransfer(float3 encoded)
{
    float transfer = SourceEncoding.x;
    if (transfer > 4.5f)
    {
        // Linear scene scRGB (Half, 1.0 = 80 nits) -> ISO 21496-1 units (203 nits = 1.0).
        return encoded * (80.0f / 203.0f);
    }
    if (transfer > 3.5f)
    {
        // Linear scRGB / UNORM linear base.
        return encoded;
    }
    if (transfer > 2.5f)
    {
        // PQ (BT.2100): PqToSceneLinear returns nits / 80; scale to ISO reference white (203 nits).
        return PqToSceneLinear(encoded) * (80.0f / 203.0f);
    }
    if (transfer > 1.5f)
    {
        // HLG (BT.2100 / BT.2408): 1000-nit reference display (gamma = 1.2) where 75% signal = 203 nits = 1.0.
        float3 hlgScene = max(HlgToSceneLinear(encoded), 0.0f);
        float hlgLuma = dot(hlgScene, GetHlgLumaWeights(GainMapControl.z));
        return hlgScene * pow(max(hlgLuma, 0.000001f), 0.2f) * (1000.0f / 203.0f);
    }
    return DecodeGainMapBaseSample(encoded);
}

float4 DecodeGainBaseSample4(float4 sample)
{
    bool narrow = OffsetHdr.w > 1.0f;
    if (narrow)
    {
        sample.rgb = (sample.rgb * OffsetHdr.w - 16.0f) / 219.0f;
        sample.a = saturate(sample.a);
    }
    else if (ViewerTools.w > 1.001f)
    {
        sample = saturate(sample * ViewerTools.w);
    }
    else
    {
        sample.a = saturate(sample.a);
    }
    float3 rgb = UnpremultiplyIfNeeded(sample.rgb, sample.a);
    float3 linearRgb = narrow
        ? DecodeGainBaseTransfer(abs(rgb)) * sign(rgb)
        : DecodeGainBaseTransfer(rgb);
    return float4(linearRgb, sample.a);
}

float4 ReadGainBaseLinear(int2 texel)
{
    float4 sample = SanitizeFinite4(PrimaryTexture.Load(int3(texel, 0)));
    return DecodeGainBaseSample4(sample);
}

// Area-average gain-map base in premultiplied linear light when downscaling
// an unmipped nonlinear or transparent base texture.
float4 AreaSampleGainBase(float2 uv, float2 dimensions, float2 footprint)
{
    float2 start = max(uv * dimensions - 0.5f * footprint, 0.0f);
    float2 end = min(uv * dimensions + 0.5f * footprint, dimensions);
    float2 base = floor(start);
    int2 span = int2(ceil(end) - base);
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
            float4 sample = ReadGainBaseLinear(texel);
            float2 size = max(b - a, 0.0f);
            accum += float4(sample.rgb, 1.0f) * (sample.a * size.x * size.y);
        }
    }
    float2 area = max(end - start, 1e-8f);
    return float4(accum.rgb / max(accum.a, 1e-8f), saturate(accum.a / (area.x * area.y)));
}

// Magnified Catmull-Rom / bilinear filtering in premultiplied linear light for
// unmipped nonlinear or transparent gain bases.
float4 MagnifyGainBase(float2 uv, float2 dimensions, float texelsPerPixel)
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
            float4 tap = ReadGainBaseLinear(int2(ix, iy));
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

// Area-average an unmipped gain-map auxiliary texture (e.g. 10/12-bit HEIF/JXL)
// so downscaling >2x does not alias on mip 0.
float3 AreaSampleGainMap(float2 uv, float2 dimensions, float2 footprint)
{
    float2 start = max(uv * dimensions - 0.5f * footprint, 0.0f);
    float2 end = min(uv * dimensions + 0.5f * footprint, dimensions);
    float2 base = floor(start);
    int2 span = int2(ceil(end) - base);
    int2 taps = min(span, int2(16, 16));
    float2 stepSize = span / float2(taps);
    float3 accum = 0.0f;
    float weight = 0.0f;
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
            float3 sample = saturate(SanitizeFinite3(GainMapTexture.Load(int3(texel, 0)).rgb) * Orientation.w);
            float2 size = max(b - a, 0.0f);
            float w = size.x * size.y;
            accum += sample * w;
            weight += w;
        }
    }
    return saturate(accum / max(weight, 1e-8f));
}

float4 GainPSMain(VertexOutput input) : SV_TARGET
{
    float2 rawUv = ComputeRawImageUv(input.TexCoord);
    float2 duvDx = ddx(rawUv);
    float2 duvDy = ddy(rawUv);
    float4 fit = FitToImage(input.TexCoord);
    clip(fit.z - 0.5f);
    clip(input.TexCoord.x - ViewerTools.x);
    clip(ViewerTools.y - input.TexCoord.x);
    float2 uv = ApplyOrientation(fit.xy);

    bool showGainMap = ViewModeParams.x > 2.5f && ViewModeParams.x < 3.5f;

    uint baseW, baseH, baseLevels;
    PrimaryTexture.GetDimensions(0, baseW, baseH, baseLevels);
    float2 baseDims = float2(baseW, baseH);
    float2 baseFootprint = (abs(duvDx) + abs(duvDy)) * baseDims;
    float baseTexelsPerPixel = max(length(duvDx * baseDims), length(duvDy * baseDims));

    // When the base texture is already linear & mipmapped (Orientation.y > 0.5 and
    // baseLevels > 1) and either opaque or premultiplied (Orientation.z > 0.5),
    // hardware trilinear/aniso + Catmull-Rom is exact. Otherwise (unmipped HEIF/JXL/
    // wide-gamut/transparent bases), filter in premultiplied linear light here.
    float3 sdr;
    float baseAlpha;
    bool directLinearBase = Orientation.y > 0.5f && (baseLevels > 1u || max(baseFootprint.x, baseFootprint.y) <= 1.001f);
    bool transparentStraightBase = SourceEncoding.y > 0.5f && Orientation.z <= 0.5f;
    [branch]
    if (directLinearBase && !transparentStraightBase)
    {
        float4 baseSample = SampleTextureFiltered(PrimaryTexture, uv, duvDx, duvDy, true);
        float4 decoded = DecodeGainBaseSample4(baseSample);
        sdr = decoded.rgb;
        baseAlpha = decoded.a;
    }
    else if (max(baseFootprint.x, baseFootprint.y) > 1.001f)
    {
        float4 sampled = AreaSampleGainBase(uv, baseDims, baseFootprint);
        sdr = sampled.rgb;
        baseAlpha = sampled.a;
    }
    else if (baseTexelsPerPixel < 0.999f)
    {
        float4 sampled = MagnifyGainBase(uv, baseDims, baseTexelsPerPixel);
        sdr = sampled.rgb;
        baseAlpha = sampled.a;
    }
    else
    {
        int2 texel = clamp(int2(uv * baseDims), int2(0, 0), int2((int)baseW - 1, (int)baseH - 1));
        float4 sampled = ReadGainBaseLinear(texel);
        sdr = sampled.rgb;
        baseAlpha = sampled.a;
    }

    float2 gainScale = float2(GainMapMin.w, GainMapMax.w);
    float2 gainUv = uv * gainScale + float2(Gamma.w, OffsetSdr.w);
    float2 gainDuvDx = duvDx * gainScale;
    float2 gainDuvDy = duvDy * gainScale;

    uint mapW, mapH, mapLevels;
    GainMapTexture.GetDimensions(0, mapW, mapH, mapLevels);
    float2 mapDims = float2(mapW, mapH);
    float2 mapFootprint = (abs(gainDuvDx) + abs(gainDuvDy)) * mapDims;
    float3 recovery;
    [branch]
    if (mapLevels <= 1u && max(mapFootprint.x, mapFootprint.y) > 1.001f)
    {
        recovery = AreaSampleGainMap(gainUv, mapDims, mapFootprint);
    }
    else
    {
        recovery = saturate(SampleTextureFiltered(GainMapTexture, gainUv, gainDuvDx, gainDuvDy, showGainMap).rgb);
        recovery = saturate(recovery * Orientation.w);
    }

    // Inverse maps start with HDR and reconstruct the SDR rendition.
    // Full HDR (ViewModeParams.x > 1.5) displays the HDR base directly;
    // Adaptive HDR (ViewModeParams.x == 1.0) applies CalculateGainMapWeight()
    // so displayHeadroom interpolates between SDR and HDR (HDR-13).
    bool inverseMap = HdrCapacity.x > HdrCapacity.y;
    if (inverseMap && !showGainMap && ViewModeParams.x > 1.5f)
    {
        float3 hdr = ApplyGainMapOutputMapping(ConvertGainMapBaseToBt709(sdr));
        return ApplyViewerTools(hdr, baseAlpha, input.TexCoord, input.Position.xy);
    }

    if (!inverseMap && ViewModeParams.x < 0.5f)
    {
        return ApplyViewerTools(ApplySdrDisplayAdjustment(ConvertGainMapBaseToBt709(sdr)), baseAlpha, input.TexCoord, input.Position.xy);
    }

    if (showGainMap)
    {
        float3 gainPreview = GainMapControl.y > 0.5f
            ? Rec709ToLinear(recovery)
            : pow(max(recovery, 0.0f), 1.0f / max(Gamma.rgb, 0.0001f));
        return ApplyViewerTools(ApplySdrDisplayAdjustment(gainPreview), 1.0f, input.TexCoord, input.Position.xy);
    }

    float3 hdrBt709 = 0.0f;
    if (GainMapControl.y > 0.5f)
    {
        float3 gain = saturate(Rec709ToLinear(recovery));
        float headroom = max(GainMapMax.x, 1.0f);
        float effectiveHeadroom = pow(headroom, CalculateGainMapWeight());
        float3 hdrBase = sdr * (1.0f + ((effectiveHeadroom - 1.0f) * gain));
        hdrBt709 = ConvertGainMapBaseToBt709(hdrBase);
    }
    else
    {
        float3 logRecovery = pow(max(recovery, 0.0f), 1.0f / max(Gamma.rgb, 0.0001f));
        float3 logBoost = lerp(GainMapMin.rgb, GainMapMax.rgb, logRecovery);
        float weight = (inverseMap && ViewModeParams.x < 0.5f) ? 1.0f : CalculateGainMapWeight();
        if (SourceEncoding.z > 0.5f)
        {
            float3 sdr709 = ConvertGamutToBt709Unclamped(sdr, GainMapControl.z);
            float3 sdrAlt = ConvertBt709ToGamut(sdr709, SourceEncoding.w);
            float3 hdrAlt = ((sdrAlt + OffsetSdr.rgb) * exp2(logBoost * weight)) - OffsetHdr.rgb;
            hdrBt709 = ConvertGamutToBt709Unclamped(hdrAlt, SourceEncoding.w);
            if (ViewModeParams.w > 0.5f)
            {
                hdrBt709 = max(hdrBt709, 0.0f);
            }
        }
        else
        {
            float3 hdrBase = max(((sdr + OffsetSdr.rgb) * exp2(logBoost * weight)) - OffsetHdr.rgb, 0.0f);
            hdrBt709 = ConvertGainMapBaseToBt709(hdrBase);
        }
    }

    bool sdrOutput = inverseMap && ViewModeParams.x < 0.5f;
    float3 output = sdrOutput ? ApplySdrDisplayAdjustment(hdrBt709) : ApplyGainMapOutputMapping(hdrBt709);
    return ApplyViewerTools(output, baseAlpha, input.TexCoord, input.Position.xy);
}
