// One pixel program whose console container records a single native stage.
#define RS "RootFlags(0), RootConstants(b0, num32BitConstants=4)"

cbuffer Tint : register(b0) {
    float4 tint;
};

float4 main(float4 position : SV_Position, float2 uv : TEXCOORD0) : SV_Target {
    return float4(uv, tint.z, 1.0);
}
