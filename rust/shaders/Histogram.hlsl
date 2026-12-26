// One UAV per analysis, cleared only before its first tile. Pixel groups
// accumulate the shared RGB, luminance and waveform bins. A second dispatch
// packs up to 65,536 pixels into one sum, peak and row-major location.
Texture2D<float4> source : register(t0);
Texture2D<uint> bins : register(t1);
RWTexture2D<uint> outputStats : register(u0);
cbuffer Region : register(b0) {
    uint2 origin;
    uint2 size;
    uint xOffset;
    uint totalWidth;
    uint luminanceRow;
    uint gamutRow;
    uint scratchRow;
    uint recordBase;
    uint pixelBase;
    uint combineCount;
    uint metricsOnly;
    uint3 padding;
}
groupshared uint histogram[768];
groupshared uint counts[5];
groupshared float sums[256];
groupshared float corrections[256];
groupshared float peaks[256];
groupshared uint positions[256];

uint binOf(float v) {
    uint h = f32tof16(v);
    return bins.Load(int3(h & 255, h >> 8, 0));
}
uint2 recordAt(uint row, uint i) {
    return uint2((i & 255) * 4, row + (i >> 8));
}

[numthreads(256,1,1)]
void HistogramCS(uint3 group : SV_GroupID, uint lane : SV_GroupIndex) {
    uint i = group.x * 256 + lane;
    float total = 0;
    float lum = 0;
    uint location = 0xffffffff;
    [branch] if (combineCount != 0) {
        // R32_UINT typed UAV loads. Scratch and output never overlap.
        if (i < combineCount) {
            uint2 src = recordAt(scratchRow, i);
            total = asfloat(outputStats[src]);
            lum = asfloat(outputStats[src + uint2(1,0)]);
            location = outputStats[src + uint2(2,0)];
        }
    } else {
        if (!metricsOnly) {
            histogram[lane] = 0;
            histogram[lane + 256] = 0;
            histogram[lane + 512] = 0;
        }
        if (lane < 5) counts[lane] = 0;
        GroupMemoryBarrierWithGroupSync();
        if (i < size.x * size.y) {
            uint2 local = uint2(i % size.x, i / size.x);
            float3 rgb = source.Load(int3(origin + local, 0)).rgb;
            if (all(isfinite(rgb))) {
                precise float y = (rgb.r * 0.2126 + rgb.g * 0.7152 + rgb.b * 0.0722) * 80.0;
                total = lum = max(y, 0.0);
                location = pixelBase + local.y * totalWidth + local.x;
                // Seven mantissa bits give relative bin width <= 1/128.
                uint bin = lum == 0 ? 0 : clamp(int(asuint(lum) >> 16) - 0x2c00 + 1, 1, 8191);
                InterlockedAdd(outputStats[uint2(bin & 1023, luminanceRow + (bin >> 10))], 1);
                if (!metricsOnly) {
                    uint x = ((local.x + xOffset) * 256) / totalWidth;
                    uint yBin = min((asuint(1.0 + lum) >> 20) - (127 * 8), 111);
                    uint index = yBin * 256 + x;
                    InterlockedAdd(outputStats[uint2(index & 1023, luminanceRow + 8 + (index >> 10))], 1);
                    InterlockedAdd(histogram[binOf(rgb.x)], 1);
                    InterlockedAdd(histogram[256 + binOf(rgb.y)], 1);
                    InterlockedAdd(histogram[512 + binOf(rgb.z)], 1);
                }
                InterlockedAdd(counts[0], 1);
                if (lum >= 203) InterlockedAdd(counts[1], 1);
                if (lum >= 400) InterlockedAdd(counts[2], 1);
                if (lum >= 1000) InterlockedAdd(counts[3], 1);
                if (lum >= 2000) InterlockedAdd(counts[4], 1);
            }
        }
        GroupMemoryBarrierWithGroupSync();
        if (!metricsOnly) {
            [unroll] for (uint j = 0; j < 3; j++) {
                uint idx = lane + j * 256;
                uint amount = histogram[idx];
                if (amount != 0) InterlockedAdd(outputStats[uint2(idx,0)], amount);
            }
        }
        if (lane < 5) InterlockedAdd(outputStats[uint2(lane + 768,0)], counts[lane]);
    }
    sums[lane] = total;
    corrections[lane] = 0;
    peaks[lane] = lum;
    positions[lane] = location;
    GroupMemoryBarrierWithGroupSync();
    [unroll] for (uint step = 128; step > 0; step >>= 1) {
        if (lane < step) {
            uint other = lane + step;
            precise float a = sums[lane], b = sums[other];
            precise float sum = a + b;
            if (combineCount) {
                // Recover the rounded-off low part of each nonnegative pair.
                precise float err = (max(a,b) - sum) + min(a,b);
                corrections[lane] += corrections[other] + err;
            }
            sums[lane] = sum;
            if (peaks[other] > peaks[lane] ||
                (peaks[other] == peaks[lane] && positions[other] < positions[lane])) {
                peaks[lane] = peaks[other];
                positions[lane] = positions[other];
            }
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (!lane) {
        uint2 p = combineCount ? recordAt(1, recordBase + group.x) : recordAt(scratchRow, group.x);
        outputStats[p] = asuint(sums[0]);
        outputStats[p+uint2(1,0)] = asuint(peaks[0]);
        outputStats[p+uint2(2,0)] = positions[0];
        outputStats[p+uint2(3,0)] = asuint(corrections[0]);
    }
}
