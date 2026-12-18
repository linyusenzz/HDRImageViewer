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
float4 LinearStorage(float4 rgba)
{
    bool narrow = IsNarrowRgb();
    if (narrow)
        rgba.rgb = (rgba.rgb * SourceEncoding.z - 16.0f) / 219.0f;
    // libheif stores 10/12-bit samples in the low bits of 16-bit words.
    else if (SourceEncoding.x < 3.5f)
        rgba = saturate(rgba * ViewerTools.w);
    float4 value = LinearizeSource(float4(narrow ? abs(rgba.rgb) : rgba.rgb, rgba.a));
    if (narrow)
        value.rgb *= sign(rgba.rgb);
    return value;
}
