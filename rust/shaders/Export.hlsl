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
    if (SourceEncoding.x > 2.5)
        return PqToSceneLinear(value);
    float3 scene = max(HlgToSceneLinear(value), 0.0);
    float luma = dot(scene, GetHlgLumaWeights(SourceEncoding.y));
    const float peak = 1000.0 / 80.0;
    return scene * pow(max(luma, 0.000001), CalculateHlgSystemGamma(peak) - 1.0) * peak;
}

float4 ExportPSMain(VertexOutput input) : SV_TARGET
{
    // Render one source pixel per destination pixel without resampling codes.
    uint width, height;
    PrimaryTexture.GetDimensions(width, height);
    float2 uv = ComputeRawImageUv(input.TexCoord);
    float4 rgba = DecodeStorage(PrimaryTexture.Load(int3(uv * float2(width, height), 0)));
    float alpha = rgba.a;
    [branch] if (ViewerTools.z > 1.5 && ViewerTools.z < 3.5 && GainMapControl.x < 0.5
        && SourceEncoding.y > 1.5 && SourceEncoding.y < 2.5 && SourceEncoding.x > 1.5)
    {
        float3 scene = DecodeBt2020Hdr(rgba.rgb) * alpha;
        return float4(ViewerTools.z > 2.5 ? EncodeHlg(scene) : EncodePq(scene), 1.0);
    }
    float3 color;
    [branch] if (GainMapControl.x > 0.5)
    {
        // The clean gain-map shader composites over black. Recover straight
        // color for the alpha-preserving targets with the original coverage.
        color = PSMain(input).rgb;
        if (alpha < 0.999 && alpha > 0.0)
            color /= alpha;
    }
    else
        color = SanitizeFinite3(DecodeBaseImageSample(rgba.rgb));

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
    return float4(ViewerTools.z > 2.5 ? EncodeHlg(wide) : EncodePq(wide), 1.0);
}
