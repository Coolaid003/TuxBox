// One compute program whose console container records a single native stage.
// The reference compiler needs the root signature the stage was built against,
// so it is supplied as the RS define that -rootsig-define names.
#define RS "RootFlags(0), UAV(u0)"

RWStructuredBuffer<uint> output : register(u0);

[numthreads(8, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    output[id.x] = id.x * 3 + 1;
}
