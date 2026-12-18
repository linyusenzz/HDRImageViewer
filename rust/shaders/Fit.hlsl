// Temporary zoom or resize feedback while the full source is being restored.
// Both surfaces contain the same already mapped FP16 scRGB display values.
Texture2D Frame : register(t0);
SamplerState LinearClamp : register(s0);
cbuffer Transform : register(b0)
{
    float4 OldLayout;
    float4 NewLayout;
};

float4 FitPSMain(float2 uv : TEXCOORD0) : SV_TARGET
{
    float2 p = (uv - NewLayout.zw) / NewLayout.xy;
    clip(min(p, 1.0 - p));
    float2 size;
    Frame.GetDimensions(size.x, size.y);
    // Do not interpolate letterbox pixels into the edge of the image.
    float2 first = ceil(OldLayout.zw * size - 0.5) + 0.5;
    float2 last = floor((OldLayout.zw + OldLayout.xy) * size - 0.5) + 0.5;
    float2 source = clamp((OldLayout.zw + p * OldLayout.xy) * size, first, last);
    return Frame.SampleLevel(LinearClamp, source / size, 0);
}
