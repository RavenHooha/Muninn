// A textured, tinted mesh with no branches: the first DXVK shaders
// Muninn runs. Same interface as lit.hlsl (POSITION, NORMAL, TEXCOORD).

cbuffer PerObject : register(b0) {
    float4x4 mvp;
};

cbuffer PerFrame : register(b1) {
    float4 tint;
};

Texture2D    albedo   : register(t0);
SamplerState sampler0 : register(s0);

struct VsIn {
    float3 pos    : POSITION;
    float3 normal : NORMAL;
    float2 uv     : TEXCOORD0;
};

struct VsOut {
    float4 pos    : SV_Position;
    float3 normal : NORMAL;
    float2 uv     : TEXCOORD0;
};

VsOut vs_main(VsIn v) {
    VsOut o;
    o.pos = mul(mvp, float4(v.pos, 1.0));
    o.normal = v.normal;
    o.uv = v.uv;
    return o;
}

float4 ps_main(VsOut i) : SV_Target {
    return albedo.Sample(sampler0, i.uv) * tint;
}
