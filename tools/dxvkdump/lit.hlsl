// A lit, textured, alpha-tested mesh: the shape most of a Unity game's
// draws take. DXVK turns this into the SPIR-V Muninn's compiler must take.

cbuffer PerObject : register(b0) {
    float4x4 mvp;
    float4x4 world;
};

cbuffer PerFrame : register(b1) {
    float3 light_dir;
    float  ambient;
    float3 light_colour;
    int    fog_steps;
};

Texture2D    albedo  : register(t0);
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
    o.normal = mul((float3x3)world, v.normal);
    o.uv = v.uv;
    return o;
}

float4 ps_main(VsOut i) : SV_Target {
    float4 c = albedo.Sample(sampler0, i.uv);
    if (c.a < 0.5)
        discard;
    float n = saturate(dot(normalize(i.normal), -light_dir));
    float3 lit = c.rgb * (ambient + light_colour * n);
    [loop] for (int k = 0; k < fog_steps; k++)
        lit = lerp(lit, float3(0.5, 0.55, 0.6), 0.1);
    return float4(pow(lit, 1.0 / 2.2), c.a);
}
