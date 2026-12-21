// Evaluate the footprint one axis at a time so the vertical tap and
// coverage are shared by every sample in the row.
float AreaWeight(float start, float end, float base, float stepSize, int i, out int texel)
{
    float lower = base + float(i) * stepSize;
    float a = max(start, lower);
    float b = min(end, lower + stepSize);
    texel = int((a + b) * 0.5f);
    return max(b - a, 0.0f);
}
