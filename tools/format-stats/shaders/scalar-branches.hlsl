// Compute shader. Scalar compares and vector compares over a bounded loop.
#define RS "RootFlags(0), UAV(u0)"
RWStructuredBuffer<uint> r : register(u0);

[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
  uint x = id.x;
  uint s = 0;
  [loop] for (uint k = 0; k < 4; ++k) {
    if (k == 3) s += x;
    else s ^= x >> k;
  }
  if (WaveGetLaneIndex() == 0) s += 1;
  if (s > 10) s -= 2;
  r[x] = s;
}
