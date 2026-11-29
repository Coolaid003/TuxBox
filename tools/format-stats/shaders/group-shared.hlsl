// Compute shader. Group-shared memory with barriers: DS transfers and their
// waits.
#define RS "RootFlags(0), UAV(u0)"
RWStructuredBuffer<uint> r : register(u0);
groupshared uint tile[64];

[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID, uint index : SV_GroupIndex) {
  tile[index] = id.x;
  GroupMemoryBarrierWithGroupSync();
  uint total = tile[(index + 1) & 63] + tile[(index + 32) & 63];
  GroupMemoryBarrierWithGroupSync();
  tile[index] = total;
  r[id.x] = tile[63 - index];
}
