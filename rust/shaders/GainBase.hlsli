// Shared native-plane decoding for preview and source-resolution export.
float3 DecodeGainBaseTransfer(float3 encoded)
{
    float transfer = SourceEncoding.x;
    float3 result = encoded;
    [branch] if (transfer > 4.5f)
    {
        // Linear scene scRGB (Half, 1.0 = 80 nits) -> ISO 21496-1 units (203 nits = 1.0).
        result = encoded * (80.0f / 203.0f);
    }
    else [branch] if (transfer > 3.5f)
    {
        // Linear scRGB / UNORM linear base.
        result = encoded;
    }
    else [branch] if (transfer > 2.5f)
    {
        // PQ (BT.2100): PqToSceneLinear returns nits / 80; scale to ISO reference white (203 nits).
        result = PqToSceneLinear(encoded) * (80.0f / 203.0f);
    }
    else [branch] if (transfer > 1.5f)
    {
        // HLG (BT.2100 / BT.2408): 1000-nit reference display (gamma = 1.2) where 75% signal = 203 nits = 1.0.
        float3 hlgScene = max(HlgToSceneLinear(encoded), 0.0f);
        float hlgLuma = dot(hlgScene, GetHlgLumaWeights(GainMapControl.z));
        result = hlgScene * pow(max(hlgLuma, 0.000001f), 0.2f) * (1000.0f / 203.0f);
    }
    else
        result = DecodeGainMapBaseSample(encoded);
    return result;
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
    float3 linearRgb = DecodeGainBaseTransfer(narrow ? abs(rgb) : rgb);
    if (narrow)
        linearRgb *= sign(rgb);
    return float4(linearRgb, sample.a);
}
