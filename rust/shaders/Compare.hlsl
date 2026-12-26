// Both inputs are clean, linear FP16 scRGB preview bands. Keep the luminance
// convention identical to renderer/analysis.rs and exclude letterboxing.
Texture2D<float4> Reference : register(t0);
Texture2D<float4> Current : register(t1);
cbuffer DifferenceParams : register(b1)
{
    float4 Params; // starting row, display SDR white in scRGB units, unused
};

float DifferenceNits(float3 rgb)
{
    return max(0.0, dot(rgb, float3(0.2126, 0.7152, 0.0722)) * 80.0);
}

float4 DifferencePS(float4 position : SV_Position) : SV_Target
{
    int3 pixel = int3(position.xy - float2(0, Params.x), 0);
    float4 a = Reference.Load(pixel);
    float4 b = Current.Load(pixel);
    if (a.a == 0 || b.a == 0 || !all(isfinite(a.rgb)) || !all(isfinite(b.rgb)))
        return 0;
    float delta = DifferenceNits(b.rgb) - DifferenceNits(a.rgb);
    // A diverging logarithmic scale keeps near-black differences visible.
    // 1, 10, 100 and 1000 nits map to 10%, 35%, 67% and full intensity.
    float weight = saturate(log2(1.0 + abs(delta)) / log2(1001.0));
    float3 tint = delta < 0 ? float3(0.04, 0.41, 1.0) : float3(1.0, 0.29, 0.025);
    return float4(lerp(0.012.xxx, tint, weight) * Params.y, 1);
}
