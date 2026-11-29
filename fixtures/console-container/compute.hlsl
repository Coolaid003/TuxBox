// One compute program whose console container records a single native stage.
// The stage was built against the root signature `RS` names, which a container
// carries in its own record.
#define RS "RootFlags(0), UAV(u0)"

RWStructuredBuffer<uint> output : register(u0);

[numthreads(8, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    output[id.x] = id.x * 3 + 1;
}
