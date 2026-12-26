// CIE xy density, using the CPU diagram's classification and scanline edges.
// Doubles are optional in D3D11. A device rejecting this shader uses the
// ordinary CPU accumulator. Keep the histogram shader independent of it.
Texture2D<float4> source : register(t0);
Texture2D<uint> diagram : register(t1);
RWTexture2D<uint> stats : register(u0);
cbuffer Region : register(b0) {
    uint2 origin;
    uint2 size;
    uint xOffset;
    uint totalWidth;
    uint luminanceRow;
    uint gamutRow;
}
bool containsXY(float2 p, float2 a, float2 b, float2 c) {
    precise float ab = (b.x-a.x)*(p.y-a.y) - (b.y-a.y)*(p.x-a.x);
    precise float bc = (c.x-b.x)*(p.y-b.y) - (c.y-b.y)*(p.x-b.x);
    precise float ca = (a.x-c.x)*(p.y-c.y) - (a.y-c.y)*(p.x-c.x);
    return min(min(ab,bc),ca) >= -0.00001;
}
uint item(uint column, uint row) {
    return diagram.Load(int3(column,row,0));
}
// FP32 division can round differently across drivers. Use the exact lower
// bounds from the CPU bin() for both axes, starting near the target bin.
uint cell(float value, uint offset, uint last) {
    uint approx = min((uint)(value * 400), last);
    if (approx && value < asfloat(item(offset + approx, 0))) return approx - 1;
    if (approx < last && value >= asfloat(item(offset + approx + 1, 0))) return approx + 1;
    return approx;
}
bool physical(float2 xy, uint2 bin) {
    uint row = bin.y + 1;
    uint cls = item(bin.x, row);
    if (cls != 0) return cls == 1;
    uint count = item(320, row);
    bool inside = false;
    precise float distance2 = 1e30;
    [loop] for (uint k=0; k<count; k++) {
        uint ix = 321 + k*4;
        precise float2 a = asfloat(uint2(item(ix, row), item(ix+1, row)));
        precise float2 b = asfloat(uint2(item(ix+2, row), item(ix+3, row)));
        if ((a.y > xy.y) != (b.y > xy.y) &&
            xy.x < (a.x-b.x)*(xy.y-b.y)/(a.y-b.y) + b.x) inside = !inside;
        precise float2 d = b-a;
        precise float len = d.x*d.x+d.y*d.y;
        precise float t = len>0 ? saturate(((xy.x-a.x)*d.x+(xy.y-a.y)*d.y)/len) : 0;
        precise float2 e = xy-(a+t*d);
        distance2 = min(distance2, e.x*e.x + e.y*e.y);
    }
    return inside || distance2 <= 0.00125 * 0.00125;
}
[numthreads(256,1,1)]
void GamutCS(uint3 thread : SV_DispatchThreadID) {
    uint i = thread.x;
    if (i >= size.x * size.y) return;
    float3 rgb = source.Load(int3(origin + uint2(i % size.x, i / size.x), 0)).rgb;
    if (!all(isfinite(rgb))) return;
    precise float lum = (rgb.r*0.2126 + rgb.g*0.7152 + rgb.b*0.0722)*80;
    uint band = (uint)(lum>=0.01) + (uint)(lum>=0.1) + (uint)(lum>=1);
    uint base = 800 + band * 4;
    precise double3 v = (double3)rgb;
    precise double x = 0.4123907992659595L*v.x + 0.357584339383878L*v.y + 0.1804807884018343L*v.z;
    precise double y = 0.2126390058715104L*v.x + 0.7151686787677559L*v.y + 0.0721923153607337L*v.z;
    precise double sum = (0.4123907992659595L+0.2126390058715104L+0.0193308187155919L)*v.x
        + (0.357584339383878L+0.7151686787677559L+0.1191947797946259L)*v.y
        + (0.1804807884018343L+0.0721923153607337L+0.9505321522496606L)*v.z;
    if (sum<=1e-10L || y<=1e-10L) {
        InterlockedAdd(stats[uint2(base,0)],1);
        return;
    }
    // Refine the reciprocal with doubles without requiring D3D11.1 ddiv.
    precise double inv = (double)rcp((float)sum);
    inv = inv*(2.0L - sum*inv);
    inv = inv*(2.0L - sum*inv);
    float2 p = float2((float)(x*inv),(float)(y*inv));
    if (any(p < 0) || any(p > float2(0.8,0.9))) {
        InterlockedAdd(stats[uint2(base+3,0)],1);
        return;
    }
    uint2 bin = uint2(cell(p.x,0,319),cell(p.y,320,359));
    bool ok = physical(p,bin);
    uint index = (bin.x+320*bin.y)*5 + (ok ? band : 4);
    uint2 pos = uint2(index & 1023, gamutRow + (index >> 10));
    if (ok) {
        uint membership = 816 + band * 3;
        if (containsXY(p,float2(.64,.33),float2(.30,.60),float2(.15,.06)))
            InterlockedAdd(stats[uint2(membership,0)],1);
        if (containsXY(p,float2(.68,.32),float2(.265,.69),float2(.15,.06)))
            InterlockedAdd(stats[uint2(membership+1,0)],1);
        if (containsXY(p,float2(.708,.292),float2(.170,.797),float2(.131,.046)))
            InterlockedAdd(stats[uint2(membership+2,0)],1);
        InterlockedAdd(stats[pos],1);
        InterlockedAdd(stats[uint2(base+1,0)],1);
    } else {
        InterlockedOr(stats[pos],1 << band);
        InterlockedAdd(stats[uint2(base+2,0)],1);
    }
}
