// dxvkdump: a minimal Direct3D 11 program, run under DXVK on Windows so
// DXVK's shader dump (DXVK_SHADER_DUMP_PATH) writes the SPIR-V it makes
// of lit.hlsl (or the HLSL file named on its command line). That SPIR-V is what Muninn's shader compiler has to take;
// the tool that reads it is tools/dxvkdump/list.rs's test in
// userland/shader. Draws a few frames of one triangle and exits.
#include <windows.h>
#include <d3d11.h>
#include <d3dcompiler.h>
#include <stdio.h>
#pragma comment(lib, "d3d11.lib")
#pragma comment(lib, "d3dcompiler.lib")
#pragma comment(lib, "user32.lib")

static ID3DBlob* compile(const char* file, const char* entry, const char* target) {
    HANDLE f = CreateFileA(file, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (f == INVALID_HANDLE_VALUE) { printf("no %s\n", file); ExitProcess(2); }
    static char text[65536];
    DWORD n = 0;
    ReadFile(f, text, sizeof text - 1, &n, NULL);
    CloseHandle(f);
    ID3DBlob *code = NULL, *errors = NULL;
    if (FAILED(D3DCompile(text, n, file, NULL, NULL, entry, target, 0, 0, &code, &errors))) {
        printf("%s: %s\n", entry, errors ? (char*)errors->GetBufferPointer() : "failed");
        ExitProcess(3);
    }
    return code;
}

int main(int argc, char** argv) {
    const char* hlsl = argc > 1 ? argv[1] : "lit.hlsl";
    WNDCLASSA wc = {};
    wc.lpfnWndProc = DefWindowProcA;
    wc.lpszClassName = "dxvkdump";
    RegisterClassA(&wc);
    HWND w = CreateWindowA("dxvkdump", "dxvkdump", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                           100, 100, 320, 240, NULL, NULL, NULL, NULL);

    DXGI_SWAP_CHAIN_DESC sd = {};
    sd.BufferCount = 2;
    sd.BufferDesc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    sd.OutputWindow = w;
    sd.SampleDesc.Count = 1;
    sd.Windowed = TRUE;
    sd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    ID3D11Device* dev; ID3D11DeviceContext* ctx; IDXGISwapChain* sc;
    D3D_FEATURE_LEVEL fl = D3D_FEATURE_LEVEL_11_0;
    if (FAILED(D3D11CreateDeviceAndSwapChain(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, &fl, 1,
            D3D11_SDK_VERSION, &sd, &sc, &dev, NULL, &ctx))) { printf("no device\n"); return 4; }

    ID3DBlob* vsb = compile(hlsl, "vs_main", "vs_5_0");
    ID3DBlob* psb = compile(hlsl, "ps_main", "ps_5_0");
    ID3D11VertexShader* vs; ID3D11PixelShader* ps;
    dev->CreateVertexShader(vsb->GetBufferPointer(), vsb->GetBufferSize(), NULL, &vs);
    dev->CreatePixelShader(psb->GetBufferPointer(), psb->GetBufferSize(), NULL, &ps);
    D3D11_INPUT_ELEMENT_DESC il[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"NORMAL", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 12, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 24, D3D11_INPUT_PER_VERTEX_DATA, 0},
    };
    ID3D11InputLayout* layout;
    dev->CreateInputLayout(il, 3, vsb->GetBufferPointer(), vsb->GetBufferSize(), &layout);

    float verts[] = { -0.5f,-0.5f,0, 0,0,-1, 0,1,  0,0.5f,0, 0,0,-1, 0.5f,0,  0.5f,-0.5f,0, 0,0,-1, 1,1 };
    D3D11_BUFFER_DESC bd = { sizeof verts, D3D11_USAGE_DEFAULT, D3D11_BIND_VERTEX_BUFFER };
    D3D11_SUBRESOURCE_DATA init = { verts };
    ID3D11Buffer* vb; dev->CreateBuffer(&bd, &init, &vb);
    float cb0[32] = { 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1,  1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 };
    float cb1[8] = { 0,0,1, 0.2f, 1,1,1, 0 };
    D3D11_BUFFER_DESC cd = { sizeof cb0, D3D11_USAGE_DEFAULT, D3D11_BIND_CONSTANT_BUFFER };
    D3D11_SUBRESOURCE_DATA c0 = { cb0 }, c1 = { cb1 };
    ID3D11Buffer *b0, *b1; dev->CreateBuffer(&cd, &c0, &b0);
    cd.ByteWidth = sizeof cb1; dev->CreateBuffer(&cd, &c1, &b1);

    unsigned texels[4] = { 0xff0000ff, 0xff00ff00, 0xffff0000, 0xffffffff };
    D3D11_TEXTURE2D_DESC td = { 2, 2, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT,
                                D3D11_BIND_SHADER_RESOURCE };
    D3D11_SUBRESOURCE_DATA ti = { texels, 8 };
    ID3D11Texture2D* tex; dev->CreateTexture2D(&td, &ti, &tex);
    ID3D11ShaderResourceView* srv; dev->CreateShaderResourceView(tex, NULL, &srv);
    D3D11_SAMPLER_DESC smp = {};
    smp.Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR;
    smp.AddressU = smp.AddressV = smp.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
    smp.MaxLOD = D3D11_FLOAT32_MAX;
    ID3D11SamplerState* ss; dev->CreateSamplerState(&smp, &ss);

    ID3D11Texture2D* back; sc->GetBuffer(0, __uuidof(ID3D11Texture2D), (void**)&back);
    ID3D11RenderTargetView* rtv; dev->CreateRenderTargetView(back, NULL, &rtv);
    D3D11_VIEWPORT vp = { 0, 0, 320, 240, 0, 1 };
    UINT stride = 32, offset = 0;
    for (int frame = 0; frame < 30; frame++) {
        float clear[4] = { 0.1f, 0.1f, 0.12f, 1 };
        ctx->ClearRenderTargetView(rtv, clear);
        ctx->OMSetRenderTargets(1, &rtv, NULL);
        ctx->RSSetViewports(1, &vp);
        ctx->IASetInputLayout(layout);
        ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx->IASetVertexBuffers(0, 1, &vb, &stride, &offset);
        ctx->VSSetShader(vs, NULL, 0);
        ctx->VSSetConstantBuffers(0, 1, &b0);
        ctx->PSSetShader(ps, NULL, 0);
        ctx->PSSetConstantBuffers(1, 1, &b1);
        ctx->PSSetShaderResources(0, 1, &srv);
        ctx->PSSetSamplers(0, 1, &ss);
        ctx->Draw(3, 0);
        sc->Present(1, 0);
        MSG m;
        while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE)) DispatchMessageA(&m);
    }
    printf("30 frames drawn\n");
    return 0;
}
