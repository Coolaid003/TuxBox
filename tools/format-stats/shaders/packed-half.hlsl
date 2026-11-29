// Compute shader. Packed half arithmetic: packed-math opcodes, which form the
// VOP3P format rather than VOP3.
#define RS "RootFlags(0), UAV(u0), CBV(b0)"
RWStructuredBuffer<uint> r : register(u0);
cbuffer B : register(b0) { uint4 k; }

[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
  uint x = id.x;
  uint s = 0;
  min16float f = (min16float)(x * 0.001h);
  s += (uint)(f * f);
  r[x] = s + k.x;
}
