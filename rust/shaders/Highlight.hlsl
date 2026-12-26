// Preview-only zebra overlay, with the same clean FP16 source as HeatmapPSMain.
Texture2D<float4> source : register(t0);
cbuffer Highlight : register(b1) {
    float4 layout;
    float4 marking; // scRGB stripe color; inclusive threshold in nits
}
float4 HighlightPS(float4 position : SV_POSITION, float2 coords : TEXCOORD0) : SV_TARGET {
    float2 uv = (coords - layout.zw) / max(layout.xy, 0.0001);
    clip(uv);
    clip(1.0 - uv);
    uint2 xy = uint2(position.xy);
    float3 rgb = source.Load(int3(xy, 0)).rgb;
    precise float nits = (rgb.r * 0.2126 + rgb.g * 0.7152 + rgb.b * 0.0722) * 80.0;
    if (nits >= marking.w) {
        rgb = ((xy.x + xy.y) & 15) < 8 ? marking.rgb : 0.0;
    }
    return float4(rgb, 1.0);
}
