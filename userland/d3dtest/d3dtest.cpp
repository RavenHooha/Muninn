// d3dtest: a Direct3D 11 program, the way any is written - and on
// Muninn, DXVK's d3d11.dll and dxgi.dll turn it into Vulkan for
// VULKAN-1.DLL. Each step says its HRESULT, so a first run shows how far
// it got. If everything holds: a textured square turning for ten
// seconds, then the frame count.
//
// The shaders are tools/dxvkdump/plain.hlsl compiled to DXBC (the bytes
// DXVK was given on Windows), embedded by build.sh.
#include <windows.h>
#include <d3d11.h>
#include "shaders.h"

extern "C" int _fltused = 0;

extern "C" void* memset(void* d, int v, size_t n) {
    unsigned char* p = (unsigned char*)d;
    while (n--) *p++ = (unsigned char)v;
    return d;
}
#pragma function(memset)

extern "C" void* memcpy(void* d, const void* s, size_t n) {
    unsigned char* p = (unsigned char*)d;
    const unsigned char* q = (const unsigned char*)s;
    while (n--) *p++ = *q++;
    return d;
}
#pragma function(memcpy)

static void say(const char* s) {
    DWORD n = 0, len = 0;
    while (s[len]) len++;
    WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), s, len, &n, NULL);
}

static void hex(unsigned v) {
    char b[11] = "0x";
    for (int i = 0; i < 8; i++) b[2 + i] = "0123456789abcdef"[(v >> (28 - 4 * i)) & 15];
    b[10] = 0;
    say(b);
}

static void num(unsigned v) {
    char b[12]; int n = 11; b[n] = 0;
    do { b[--n] = '0' + v % 10; v /= 10; } while (v);
    say(b + n);
}

// A step that must succeed: its name and result, and out on failure.
static void step(const char* what, HRESULT hr) {
    say("  "); say(what); say(": "); hex((unsigned)hr); say(hr >= 0 ? "\n" : "  FAILED\n");
    if (hr < 0) ExitProcess(20);
}

static float sinf_(float x) {
    const float pi = 3.14159265f;
    int k = (int)(x / (2 * pi));
    x -= k * 2 * pi;
    if (x > pi) x -= 2 * pi; else if (x < -pi) x += 2 * pi;
    float x2 = x * x;
    return x * (1 - x2 / 6 * (1 - x2 / 20 * (1 - x2 / 42 * (1 - x2 / 72))));
}

static LRESULT CALLBACK proc(HWND w, UINT m, WPARAM wp, LPARAM lp) {
    if (m == WM_DESTROY || (m == WM_CHAR && wp == 'q')) { PostQuitMessage(0); return 0; }
    return DefWindowProcA(w, m, wp, lp);
}

extern "C" void start() {
    say("d3dtest: Direct3D 11, through DXVK, onto Muninn's Vulkan driver\n");
    WNDCLASSA wc = {};
    wc.lpfnWndProc = proc;
    wc.lpszClassName = "MuninnD3D";
    RegisterClassA(&wc);
    HWND w = CreateWindowA("MuninnD3D", "Direct3D 11", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                           240, 200, 640, 480, NULL, NULL, NULL, NULL);

    DXGI_SWAP_CHAIN_DESC sd = {};
    sd.BufferCount = 2;
    sd.BufferDesc.Width = 640;
    sd.BufferDesc.Height = 480;
    sd.BufferDesc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    sd.OutputWindow = w;
    sd.SampleDesc.Count = 1;
    sd.Windowed = TRUE;
    sd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    ID3D11Device* dev = NULL; ID3D11DeviceContext* ctx = NULL; IDXGISwapChain* sc = NULL;
    D3D_FEATURE_LEVEL want = D3D_FEATURE_LEVEL_11_0, got;
    step("D3D11CreateDeviceAndSwapChain", D3D11CreateDeviceAndSwapChain(
        NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, &want, 1, D3D11_SDK_VERSION, &sd, &sc, &dev, &got, &ctx));

    // What the device says of four samples a pixel - said, not required:
    // the format a browser's render targets are, whether it can be a
    // multisampled render target (Chrome's ANGLE and Skia will not draw
    // into a format that cannot), resolved and loaded a sample at a time,
    // and how many quality levels four samples have (none: not offered).
    UINT support = 0;
    HRESULT asked = dev->CheckFormatSupport(DXGI_FORMAT_R8G8B8A8_UNORM, &support);
    say("  CheckFormatSupport(R8G8B8A8_UNORM): "); hex((unsigned)asked); say(", support "); hex(support);
    say((support & D3D11_FORMAT_SUPPORT_MULTISAMPLE_RENDERTARGET) ? " - MULTISAMPLE_RENDERTARGET yes" : " - MULTISAMPLE_RENDERTARGET no");
    say((support & D3D11_FORMAT_SUPPORT_MULTISAMPLE_RESOLVE) ? ", MULTISAMPLE_RESOLVE yes" : ", MULTISAMPLE_RESOLVE no");
    say((support & D3D11_FORMAT_SUPPORT_MULTISAMPLE_LOAD) ? ", MULTISAMPLE_LOAD yes\n" : ", MULTISAMPLE_LOAD no\n");
    UINT levels = 0;
    asked = dev->CheckMultisampleQualityLevels(DXGI_FORMAT_R8G8B8A8_UNORM, 4, &levels);
    say("  CheckMultisampleQualityLevels(R8G8B8A8_UNORM, 4): "); hex((unsigned)asked); say(", quality levels ");
    num(levels); say("\n");

    ID3D11VertexShader* vs; ID3D11PixelShader* ps;
    step("CreateVertexShader", dev->CreateVertexShader(VS, sizeof VS, NULL, &vs));
    step("CreatePixelShader", dev->CreatePixelShader(PS, sizeof PS, NULL, &ps));
    D3D11_INPUT_ELEMENT_DESC il[3] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"NORMAL", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 12, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 24, D3D11_INPUT_PER_VERTEX_DATA, 0},
    };
    ID3D11InputLayout* layout;
    step("CreateInputLayout", dev->CreateInputLayout(il, 3, VS, sizeof VS, &layout));

    // Clockwise as seen: Direct3D's default rasterizer state culls
    // back faces, and a back face is a counter-clockwise one. (Listed
    // the other way round, the square was culled on the card exactly as
    // Windows would cull it, and the window held only the clear.)
    static float verts[6 * 8] = {
        -0.5f,-0.5f,0, 0,0,-1, 0,0,   -0.5f,0.5f,0, 0,0,-1, 0,1,   0.5f,-0.5f,0, 0,0,-1, 1,0,
         0.5f,-0.5f,0, 0,0,-1, 1,0,   -0.5f,0.5f,0, 0,0,-1, 0,1,   0.5f,0.5f,0, 0,0,-1, 1,1,
    };
    D3D11_BUFFER_DESC bd = { sizeof verts, D3D11_USAGE_DEFAULT, D3D11_BIND_VERTEX_BUFFER };
    D3D11_SUBRESOURCE_DATA init = { verts };
    ID3D11Buffer* vb;
    step("CreateBuffer (vertices)", dev->CreateBuffer(&bd, &init, &vb));
    static float mvp[16] = { 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 };
    static float tint[4] = { 1, 1, 1, 1 };
    D3D11_BUFFER_DESC cd = { sizeof mvp, D3D11_USAGE_DEFAULT, D3D11_BIND_CONSTANT_BUFFER };
    D3D11_SUBRESOURCE_DATA c0 = { mvp }, c1 = { tint };
    ID3D11Buffer *b0, *b1;
    step("CreateBuffer (matrix)", dev->CreateBuffer(&cd, &c0, &b0));
    cd.ByteWidth = sizeof tint;
    step("CreateBuffer (tint)", dev->CreateBuffer(&cd, &c1, &b1));

    // VKQUAD's texture: red, green, blue, yellow quadrants, checkered.
    static unsigned texels[16 * 16];
    for (int y = 0; y < 16; y++)
        for (int x = 0; x < 16; x++) {
            unsigned c = x < 8 ? (y < 8 ? 0xff0000ffu : 0xffff0000u) : (y < 8 ? 0xff00ff00u : 0xff00ffffu);
            if (((x / 2) + (y / 2)) & 1) c = (c >> 1) & 0x7f7f7f7fu | 0xff000000u;
            texels[y * 16 + x] = c;
        }
    D3D11_TEXTURE2D_DESC td = { 16, 16, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT,
                                D3D11_BIND_SHADER_RESOURCE };
    D3D11_SUBRESOURCE_DATA ti = { texels, 64 };
    ID3D11Texture2D* tex;
    step("CreateTexture2D", dev->CreateTexture2D(&td, &ti, &tex));
    ID3D11ShaderResourceView* srv;
    step("CreateShaderResourceView", dev->CreateShaderResourceView(tex, NULL, &srv));
    D3D11_SAMPLER_DESC smp = {};
    smp.Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR;
    smp.AddressU = smp.AddressV = smp.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
    smp.MaxLOD = D3D11_FLOAT32_MAX;
    ID3D11SamplerState* ss;
    step("CreateSamplerState", dev->CreateSamplerState(&smp, &ss));

    ID3D11Texture2D* back;
    step("GetBuffer", sc->GetBuffer(0, __uuidof(ID3D11Texture2D), (void**)&back));
    ID3D11RenderTargetView* rtv;
    step("CreateRenderTargetView", dev->CreateRenderTargetView(back, NULL, &rtv));

    say("  drawing for ten seconds - q ends it sooner\n");
    D3D11_VIEWPORT vp = { 0, 0, 640, 480, 0, 1 };
    UINT stride = 32, offset = 0;
    DWORD began = GetTickCount();
    unsigned frames = 0;
    for (;;) {
        MSG m;
        bool quit = false;
        while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE)) {
            if (m.message == WM_QUIT) quit = true;
            // A key becomes the character 'q' only when it is translated, as on Windows.
            TranslateMessage(&m);
            DispatchMessageA(&m);
        }
        DWORD ms = GetTickCount() - began;
        if (quit || ms > 10000) break;
        float a = ms * (6.2831853f / 4000.0f);
        float c = sinf_(a + 1.5707963f), s = sinf_(a), k = 1.2f, asp = 480.0f / 640.0f;
        float m4[16] = { c * k * asp, s * k, 0, 0,  -s * k * asp, c * k, 0, 0,  0, 0, 1, 0,  0, 0, 0, 1 };
        ctx->UpdateSubresource(b0, 0, NULL, m4, 0, 0);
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
        ctx->Draw(6, 0);
        HRESULT hr = sc->Present(1, 0);
        if (frames == 0) step("first Present", hr);
        // A failed Present after the first is the device gone - DXVK
        // answers DXGI_ERROR_DEVICE_RESET once the Vulkan driver has said
        // VK_ERROR_DEVICE_LOST - and drawing on would be ten seconds of
        // presents that show nothing. Said, with the device's own reason,
        // and out.
        if (hr < 0) {
            say("  Present failed at frame "); num(frames); say(": "); hex((unsigned)hr);
            say(", the device's removed reason "); hex((unsigned)dev->GetDeviceRemovedReason());
            say("  FAILED\n");
            ExitProcess(21);
        }
        frames++;
    }
    DWORD ms = GetTickCount() - began;
    say("  "); num(frames); say(" frames in "); num(ms); say(" ms, through DXVK\n");
    ExitProcess(0);
}
