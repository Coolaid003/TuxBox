// Pixel shader: interpolators, a sampled texture and a colour export.
#define RS "RootFlags(0), DescriptorTable(SRV(t0)), DescriptorTable(Sampler(s0))"
struct VSOut {
  float4 position : SV_Position;
  float2 uv : TEXCOORD0;
  float3 normal : NORMAL;
};
Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);

float4 main(VSOut input) : SV_Target {
  float4 colour = tex.Sample(samp, input.uv);
  float3 normal = normalize(input.normal);
  float3 light = normalize(float3(0.3, 0.6, 0.4));
  return float4(colour.rgb * saturate(dot(normal, light)), colour.a);
}
