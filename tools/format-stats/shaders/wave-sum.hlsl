// Compute shader. A wave reduction and a lane read. The reduction lowers to DPP
// row moves, which form the DPP format rather than the base VOP2 add.
#define RS "RootFlags(0), UAV(u0)"
RWStructuredBuffer<uint> r : register(u0);

[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
  half h = (half)id.x * (half)0.5h;
  uint total = WaveActiveSum((uint)h);
  r[id.x] = total + WaveReadLaneAt((uint)h, 3u);
}
