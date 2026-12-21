#ifndef NATIVE_GAIN_PLANES
#define LINEAR_VIEW 1
#endif
#include "../../Rendering/Shaders/GainMap.hlsl"

// SourceEncoding.z is a boolean for gain maps and zero for full-range
// stills. For narrow RGB it maps UNORM to the 8-bit code domain of H.273.
bool IsNarrowRgb()
{
    return SourceEncoding.z > 1.0f;
}

// Decode RGB before filtering, preserving the sign of excursions below
// black. Alpha is always full-range. Orientation.z controls premultiplication
// in LinearizeSource, so this also works for direct sampling and export.
// SourceEncoding.w > 0.5 indicates the SRV already delivers linear RGB (e.g.
// R8G8B8A8_UNORM_SRGB), so skip EOTF while preserving SourceEncoding.x for SDR
// vs HDR display mapping.
float4 LinearStorage(float4 rgba)
{
    bool narrow = IsNarrowRgb();
    if (narrow)
        rgba.rgb = (rgba.rgb * SourceEncoding.z - 16.0f) / 219.0f;
    // libheif stores 10/12-bit samples in the low bits of 16-bit words,
    // including linear (transfer 4.0) AVIF/HEIF planes.
    else if (SourceEncoding.w <= 0.5f && ViewerTools.w > 1.001f)
        rgba = saturate(rgba * ViewerTools.w);
    float4 value = 0.0f;
    [branch] if (SourceEncoding.w > 0.5f)
    {
        float3 linearRgb = SanitizeFinite3(rgba.rgb);
        float alpha = saturate(rgba.a);
        if (Orientation.z > 0.5f)
            linearRgb *= alpha;
        value = float4(linearRgb, alpha);
    }
    else
    {
        value = LinearizeSource(float4(narrow ? abs(rgba.rgb) : rgba.rgb, rgba.a));
        if (narrow)
            value.rgb *= sign(rgba.rgb);
    }
    return value;
}
