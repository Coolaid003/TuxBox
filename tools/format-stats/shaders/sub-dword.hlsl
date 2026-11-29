// Compute shader. 16-bit integer arithmetic on values that stay packed in one
// register. A sub-dword operand read uses the SDWA modifier, which is its own
// format rather than the one- or three-operand one.
#define RS "RootFlags(0), UAV(u0)"
RWStructuredBuffer<uint> r : register(u0);

[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
  uint x = id.x;
  min16int a = (min16int)x;
  min16int b = (min16int)(x >> 16);
  min16int c = a * b;
  min16int d = c + a;
  int s = (int)c + (int)d;
  uint t = (uint)(c > 0 ? 1 : 0);
  r[x] = (uint)s + t;
}
