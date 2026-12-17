// Reuse the native-plane and gain-map presentation code at 1:1 in clean
// full-HDR mode. Write BT.2020 directly to a 16-bit UNORM render target.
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

float4 ExportPSMain(VertexOutput input) : SV_TARGET
{
    float4 pixel = 0.0;
    [branch] if (GainMapControl.x > 0.5)
        pixel = PSMain(input);
    else
    {
        // Render exactly one source pixel per destination pixel. Avoid
        // derivatives and resampling of PQ codes even for very large crops.
        uint width, height;
        PrimaryTexture.GetDimensions(width, height);
        float2 uv = ComputeRawImageUv(input.TexCoord);
        float4 rgba = DecodeStorage(PrimaryTexture.Load(int3(uv * float2(width, height), 0)));
        pixel = float4(SanitizeFinite3(DecodeBaseImageSample(rgba.rgb)) * saturate(rgba.a), 1.0);
    }
    float3 wide = Bt709ToBt2020(pixel.rgb);
    return float4(ViewerTools.z > 2.5 ? EncodeHlg(wide) : EncodePq(wide), pixel.a);
}
