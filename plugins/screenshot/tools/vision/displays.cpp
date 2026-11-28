#include <dxgi.h>
#include <iostream>
#include <map>
#include <windows.h>
#include <wrl/client.h>

using Microsoft::WRL::ComPtr;
using Outputs = std::map<HMONITOR, UINT>;

static BOOL CALLBACK emit(HMONITOR monitor, HDC, LPRECT r, LPARAM context)
{
    auto &outputs = *reinterpret_cast<Outputs *>(context);
    auto it = outputs.find(monitor);
    // -1 means the default DDA adapter cannot address the monitor. FFmpeg can
    // still capture that rectangle through gdigrab using virtual screen coordinates.
    std::cout << (it == outputs.end() ? -1 : int(it->second)) << ' ' << r->left << ' ' << r->top << ' ' << r->right
              << ' ' << r->bottom << '\n';
    return TRUE;
}

int main()
{
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    Outputs outputs;
    ComPtr<IDXGIFactory1> factory;
    ComPtr<IDXGIAdapter1> adapter;
    if (SUCCEEDED(CreateDXGIFactory1(IID_PPV_ARGS(&factory))) && SUCCEEDED(factory->EnumAdapters1(0, &adapter)))
    {
        for (UINT i = 0;; ++i)
        {
            ComPtr<IDXGIOutput> output;
            if (FAILED(adapter->EnumOutputs(i, &output)))
                break;
            DXGI_OUTPUT_DESC desc{};
            if (SUCCEEDED(output->GetDesc(&desc)) && desc.AttachedToDesktop)
                outputs[desc.Monitor] = i;
        }
    }
    return EnumDisplayMonitors(nullptr, nullptr, emit, reinterpret_cast<LPARAM>(&outputs)) ? 0 : 1;
}
