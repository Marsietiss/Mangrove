#define RS "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT), DescriptorTable(SRV(t0, numDescriptors=2), visibility=SHADER_VISIBILITY_PIXEL), DescriptorTable(CBV(b0,flags=DESCRIPTORS_VOLATILE|DATA_VOLATILE), visibility=SHADER_VISIBILITY_PIXEL)"
Texture2D<float4> packedFrame : register(t0);
Texture2DArray<float> noiseArray : register(t1);
cbuffer OutputFinish : register(b0) { uint4 finishWords[13]; };
[RootSignature(RS)]
float4 vs(uint id:SV_VertexID):SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2,-2) + float2(-1,1), 0, 1);
}
[RootSignature(RS)]
float4 ps(float4 pixel:SV_Position):SV_Target0 {
    uint2 xy = (uint2)pixel.xy;
    float4 scene = packedFrame.Load(int3(xy,0)); // single texel, no sampler
    uint layer = finishWords[11].w & 31u; // byte 188, integer
    float n = noiseArray.Load(int4(xy & 63u, layer, 0));
    float3 gain = asfloat(finishWords[12].xyz); // byte 192,196,200
    float centered = mad(n, 2.0f, -1.0f);
    return float4(mad(gain, centered, scene.rgb),scene.a);
}
