#ifndef NATIVE_GAIN_PLANES
#define LINEAR_VIEW 1
#endif
#include "../../Rendering/Shaders/GainMap.hlsl"

// Negative SourceEncoding.z denotes native 10-bit BT.2020 NCL planes.
// t0 is full-resolution Y. Keep the source chroma resolution. Apply
// the decoder's nearest-neighbour matrix BEFORE EOTF and area filtering.
Texture2D<float> ChromaCb : register(t2);
Texture2D<float> ChromaCr : register(t3);
float4 ReadSourceTexel(int2 pos)
{
    float4 raw = PrimaryTexture.Load(int3(pos, 0));
    float4 result = SanitizeFinite4(raw);
    [branch] if (SourceEncoding.z < 0.0f)
    {
        // 1/2 = 4:2:0, 3/4 = 4:2:2, 5/6 = 4:4:4. Even = limited.
        uint storage = (uint)(-SourceEncoding.z);
        int3 uv = int3(pos >> int2(storage <= 4, storage <= 2), 0);
        precise float y = round(raw.r * 65535.0f);
        precise float cb = round(ChromaCb.Load(uv) * 65535.0f) - 512.0f;
        precise float cr = round(ChromaCr.Load(uv) * 65535.0f) - 512.0f;
        if ((storage & 1u) == 0u)
        {
            y = (y - 64.0f) * 1.1689f;
            cb *= 1.1429f;
            cr *= 1.1429f;
        }
        // Match the integer rounding of the RGBA16 reference, including
        // the separate green terms. Keep 10-bit codes in the low 16 bits.
        precise float3 rgb = float3(y + 1.474600077f * cr,
            y - 0.164553136f * cb - 0.571353197f * cr, y + 1.881399989f * cb);
        precise float3 codes = floor(clamp(rgb + 0.5f, 0.0f, 1023.0f));
        // Reproduce R16_UNORM's rounded code / 65535. One reciprocal
        // multiply loses an ulp for e.g. 594 and 890. Expand 1/65535
        // as 2^-16 + 2^-32 + ... and round the tail upward by one ulp
        // to resolve halfway cases for all 1024 possible source codes.
        float4 code = float4(codes, 1023.0f);
        precise float4 normalized = code * (1.0f / 65536.0f)
            + code * (1.00000012f / 4294967296.0f);
        result = normalized;
    }
    return result;
}

// SourceEncoding.z is a boolean for gain maps and zero for full-range
// RGB stills. For narrow RGB it maps UNORM to the 8-bit code domain of H.273.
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
