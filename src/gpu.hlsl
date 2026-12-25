RWStructuredBuffer<uint> A : register(u0);
RWStructuredBuffer<uint> B : register(u1);
RWStructuredBuffer<uint> Err : register(u2);
cbuffer C : register(b0) { uint mode; uint seed; uint first; uint iters; };

uint hash(uint x) { x ^= x >> 16; x *= 0x7feb352du; x ^= x >> 15; x *= 0x846ca68bu; x ^= x >> 16; return x; }
uint pattern(uint i) {
    if (mode == 0) return 0u;
    if (mode == 1) return 0xffffffffu;
    if (mode == 2) return 0x55555555u;
    if (mode == 3) return 0xaaaaaaaau;
    if (mode == 4) return i + first;
    return hash(i + first + seed);
}

[numthreads(1024, 1, 1)] void fill(uint3 id : SV_DispatchThreadID) { A[id.x] = pattern(id.x); }

[numthreads(1024, 1, 1)] void check(uint3 id : SV_DispatchThreadID) {
    uint bad = A[id.x] ^ pattern(id.x);
    if (bad != 0) { InterlockedAdd(Err[0], 1); InterlockedOr(Err[1], bad); }
}

// Heavy arithmetic whose answer depends only on the seed. Rotations keep every value moving
// without growing, so all multiply-add units switch on every step.
[numthreads(8, 8, 1)] void burn(uint3 id : SV_DispatchThreadID) {
    uint i = id.y * 1024 + id.x;
    uint h = hash(i ^ seed);
    float4 k = float4(h & 255, (h >> 8) & 255, (h >> 16) & 255, h >> 24) / 256.0 + 0.25;
    float4 a = k, b = k.yzwx, c = k.zwxy, d = k.wxyz, e = k * 0.7, f = k.yzwx * 0.6, g = k.zwxy * 0.5, m = k.wxyz * 0.4;
    const float C1 = 0.8253356, S1 = 0.5646425, C2 = 0.6967067, S2 = 0.7173561;
    [loop] for (uint n = 0; n < iters; n++) {
        [unroll] for (uint u = 0; u < 4; u++) {
            float4 t = a;
            a = mad(a, C1, -b * S1); b = mad(b, C1, t * S1); t = c;
            c = mad(c, C2, -d * S2); d = mad(d, C2, t * S2); t = e;
            e = mad(e, C1, -f * S1); f = mad(f, C1, t * S1); t = g;
            g = mad(g, C2, -m * S2); m = mad(m, C2, t * S2);
        }
        if ((n & 15) == 15) h = hash(h ^ B[(h + n) & 0xfffff]);
    }
    uint4 r = asuint(a) ^ asuint(b) ^ asuint(c) ^ asuint(d) ^ asuint(e) ^ asuint(f) ^ asuint(g) ^ asuint(m);
    A[i] = r.x ^ (r.y * 3u) ^ (r.z * 5u) ^ (r.w * 7u) ^ h;
}

[numthreads(8, 8, 1)] void compare(uint3 id : SV_DispatchThreadID) {
    uint i = id.y * 1024 + id.x;
    if (A[i] != B[i]) InterlockedAdd(Err[0], 1);
}
