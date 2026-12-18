// Reuse the native-plane and gain-map presentation code at 1:1 in clean
// full-HDR mode. Output to sRGB, 16-bit UNORM or linear float targets.
#define NATIVE_GAIN_PLANES 1
#include "Heif.hlsl"

float3 EncodePq(float3 scRgb)
{
    const float m1 = 2610.0 / 16384.0;
    const float m2 = 2523.0 / 32.0;
    float3 p = pow(saturate(scRgb * (80.0 / 10000.0)), m1);
    return pow((3424.0 / 4096.0 + (2413.0 / 128.0) * p) / (1.0 + (2392.0 / 128.0) * p), m2);
}

float HlgOetf(float v)
{
    return v <= 1.0 / 12.0 ? sqrt(3.0 * v)
        : 0.17883277 * log(max(12.0 * v - 0.28466892, 0.000001)) + 0.55991073;
}

float3 EncodeHlg(float3 scRgb)
{
    // HdrCapacity.zw holds the chosen scene peak (scRGB) and system gamma.
    float3 display = saturate(scRgb / HdrCapacity.z);
    float luma = dot(display, float3(0.2627, 0.6780, 0.0593));
    float3 scene = saturate(display * pow(max(luma, 0.000001), 1.0 / HdrCapacity.w - 1.0));
    return float3(HlgOetf(scene.r), HlgOetf(scene.g), HlgOetf(scene.b));
}

float3 EncodeSrgb(float3 rgb)
{
    rgb = saturate(rgb);
    return lerp(12.92 * rgb, 1.055 * pow(rgb, 1.0 / 2.4) - 0.055,
        step(0.0031308, rgb));
}

// The export target already uses BT.2020 primaries. Going through scRGB
// and back with rounded matrices leaks saturated colors into black channels.
// The HLG source reference is always 1000 nits, independent of the output.
float3 DecodeBt2020Hdr(float3 value)
{
    if (SourceEncoding.x > 3.5)
        return value * ViewModeParams.z;
    // DecodeStorage already linearized narrow RGB. Preserve this direct
    // BT.2020 path without applying the transfer function a second time.
    if (SourceEncoding.x > 2.5)
        return IsNarrowRgb() ? value : PqToSceneLinear(value);
    float3 scene = max(IsNarrowRgb() ? value : HlgToSceneLinear(value), 0.0);
    float luma = dot(scene, GetHlgLumaWeights(SourceEncoding.y));
    const float peak = 1000.0 / 80.0;
    return scene * pow(max(luma, 0.000001), CalculateHlgSystemGamma(peak) - 1.0) * peak;
}

float4 ExportBt2020(float3 scene)
{
    bool hlg = ViewerTools.z > 2.5;
    float3 rgb = hlg ? EncodeHlg(scene) : EncodePq(scene);
    if (frac(ViewerTools.z) == 0.0)
        return float4(rgb, 1.0);

    // Full-range BT.2020 non-constant luminance. Encode each YUV sample
    // once, leaving only deinterleaving to the AVIF and HEIC writers.
    const float3 weights = float3(0.2627, 0.6780, 0.0593);
    float y = dot(rgb, weights);
    float2 uv = (rgb.br - y) * (0.5 / (1.0 - weights.br));
    uint3 codes = (uint3)round(clamp(float3(y, uv) * 1023.0 + float3(0, 512, 512), 0.0, 1023.0));

    // The remaining 34 bits carry peak component nits and luminance at
    // 1/100 nit for MaxCLL/MaxPALL. Measure before the transfer curve.
    float3 nits = clamp(scene, 0.0, hlg ? HdrCapacity.z : 125.0) * 80.0;
    uint peak = (uint)ceil(max(nits.r, max(nits.g, nits.b)));
    uint luma = (uint)round(dot(nits, weights) * 100.0);
    uint4 packed = uint4(codes.x | ((luma & 63) << 10),
                         codes.y | (((luma >> 6) & 63) << 10),
                         codes.z | (((luma >> 12) & 63) << 10),
                         peak | ((luma >> 18) << 14));
    return float4(packed) / 65535.0;
}

// libultrahdr accepts linear BT.2100 RGBAHalf with 203-nit diffuse white.
float4 GainSource(float3 scene)
{
    return float4(clamp(scene, 0.0, 125.0) * (80.0 / 203.0), 1.0);
}

float4 ExportPSMain(VertexOutput input) : SV_TARGET
{
    // Render one source pixel per destination pixel without resampling codes.
    uint width, height;
    PrimaryTexture.GetDimensions(width, height);
    float2 uv = ComputeRawImageUv(input.TexCoord);
    float4 rgba = DecodeStorage(PrimaryTexture.Load(int3(uv * float2(width, height), 0)));
    float alpha = rgba.a;
    [branch] if (((ViewerTools.z > 1.5 && ViewerTools.z < 3.5) || ViewerTools.z > 6.5) && GainMapControl.x < 0.5
        && SourceEncoding.y > 1.5 && SourceEncoding.y < 2.5 && SourceEncoding.x > 1.5)
    {
        float3 scene = DecodeBt2020Hdr(rgba.rgb) * alpha;
        return ViewerTools.z > 6.5 ? GainSource(scene) : ExportBt2020(scene);
    }
    float3 color;
    [branch] if (GainMapControl.x > 0.5)
    {
        // The clean gain-map shader composites over black. Recover straight
        // color for the alpha-preserving targets with the original coverage.
        color = PSMain(input).rgb;
        // Automatic JPEG export matches the current display's per-channel
        // scRGB limit. Manual weight and full-source exports use zero.
        if (GainMapControl.w > 0.0)
            color = min(color, GainMapControl.w);
        if (alpha < 0.999 && alpha > 0.0)
            color /= alpha;
    }
    else
        color = SanitizeFinite3(DecodeBaseImageSample(rgba.rgb));

    if (ViewerTools.z > 6.5)
        return GainSource(Bt709ToBt2020(color * alpha));

    // Linear scRGB keeps negative wide-gamut components and highlights.
    // SanitizeFinite3 already bounds components to the viewer's FP16 range.
    if (ViewerTools.z > 5.5)
        return float4(SanitizeFinite3(color * alpha), 1.0);

    // The 8-bit targets perform the sRGB transfer in hardware. The 16-bit
    // UNORM target requires the transfer in this shader.
    if (ViewerTools.z < 1.5)
        return float4(color, alpha);                       // PNG
    if (ViewerTools.z > 4.5)
        return float4(color * alpha, 1.0);                 // JPEG
    if (ViewerTools.z > 3.5)
        return float4(EncodeSrgb(color), alpha);           // TIFF
    float3 wide = Bt709ToBt2020(color * alpha);
    return ExportBt2020(wide);
}
