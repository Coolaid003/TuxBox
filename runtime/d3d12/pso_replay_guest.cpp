// Rebuild the pipelines a run recorded, so the caches hold them before the
// title asks for them. The provider writes the records (TUXBOX_RECORD_PSOS);
// this guest recreates each one through the same Xbox device a title would use,
// which is what puts it in vkd3d-proton's and the driver's caches.
//
// Compute recipes only: a large translated compute pipeline is what a launch
// waits seconds for. A graphics record is counted and left alone.
#include "frame_cli.h"
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <wrl/client.h>
#include <algorithm>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <string>
#include <vector>

namespace {
using Microsoft::WRL::ComPtr;
namespace fs = std::filesystem;

void check(HRESULT hr, const char* operation) {
    if (FAILED(hr)) {
        char code[16];
        std::snprintf(code, sizeof(code), "0x%08lx", static_cast<unsigned long>(hr));
        throw std::runtime_error(std::string(operation) + " failed: " + code);
    }
}

std::vector<unsigned char> read_bytes(const fs::path& path) {
    std::ifstream file(path, std::ios::binary);
    if (!file) throw std::runtime_error("cannot read " + path.string());
    return {std::istreambuf_iterator<char>(file), std::istreambuf_iterator<char>()};
}

std::string read_text(const fs::path& path) {
    std::ifstream file(path);
    if (!file) throw std::runtime_error("cannot read " + path.string());
    return {std::istreambuf_iterator<char>(file), std::istreambuf_iterator<char>()};
}

struct Recipe {
    bool compute = false;
    UINT node_mask = 0;
    UINT flags = 0;
    std::string shader_file;
    std::string root_file;
};

Recipe parse(const std::string& text) {
    Recipe recipe;
    std::size_t at = 0;
    while (at < text.size()) {
        std::size_t end = text.find('\n', at);
        if (end == std::string::npos) end = text.size();
        std::string line = text.substr(at, end - at);
        at = end + 1;
        std::size_t split = line.find(' ');
        std::string key = line.substr(0, split);
        std::string rest = split == std::string::npos ? std::string() : line.substr(split + 1);
        if (key == "compute") {
            recipe.compute = true;
        } else if (key == "node_mask") {
            recipe.node_mask = static_cast<UINT>(std::stoul(rest));
        } else if (key == "flags") {
            recipe.flags = static_cast<UINT>(std::stoul(rest));
        } else if (key == "shader") {
            recipe.shader_file = rest.substr(0, rest.find(' '));
        } else if (key == "root") {
            recipe.root_file = rest;
        }
    }
    return recipe;
}

struct Totals {
    UINT built = 0;
    UINT failed = 0;
    UINT graphics = 0;
    double ms = 0.0;
};

void replay_one(ID3D12Device* device, const fs::path& directory, Totals& totals) {
    const Recipe recipe = parse(read_text(directory / "recipe.txt"));
    if (!recipe.compute) {
        ++totals.graphics;
        return;
    }
    const std::vector<unsigned char> shader = read_bytes(directory / recipe.shader_file);
    ComPtr<ID3D12RootSignature> root;
    if (!recipe.root_file.empty()) {
        const std::vector<unsigned char> bytes = read_bytes(directory / recipe.root_file);
        check(device->CreateRootSignature(0, bytes.data(), bytes.size(), IID_PPV_ARGS(&root)), "root");
    }
    D3D12_COMPUTE_PIPELINE_STATE_DESC desc{};
    desc.pRootSignature = root.Get();
    desc.NodeMask = recipe.node_mask;
    desc.Flags = static_cast<D3D12_PIPELINE_STATE_FLAGS>(recipe.flags);
    desc.CS = {shader.data(), shader.size()};
    ComPtr<ID3D12PipelineState> pipeline;
    const auto start = std::chrono::steady_clock::now();
    // The host API: the recorded shader is translated DXIL and the recorded root
    // is its serialized form, which is what vkd3d-proton compiles and caches.
    const HRESULT hr = device->CreateComputePipelineState(&desc, IID_PPV_ARGS(&pipeline));
    totals.ms += std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - start).count();
    if (FAILED(hr) || !pipeline) {
        ++totals.failed;
        return;
    }
    ++totals.built;
}

std::string run(const wchar_t* adapter, bool) {
    wchar_t configured[4096];
    const DWORD length = GetEnvironmentVariableW(L"TUXBOX_PIPELINE_RECIPES", configured,
                                                 static_cast<DWORD>(std::size(configured)));
    if (!length) throw std::runtime_error("TUXBOX_PIPELINE_RECIPES is not set");
    if (length >= std::size(configured)) throw std::runtime_error("TUXBOX_PIPELINE_RECIPES is too long");
    const fs::path directory(configured);
    if (!fs::is_directory(directory)) throw std::runtime_error("TUXBOX_PIPELINE_RECIPES is not a directory");
    (void)adapter;
    ComPtr<ID3D12Device> device;
    check(D3D12CreateDevice(nullptr, D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "device");
    DXGI_ADAPTER_DESC1 selected{};
    {
        ComPtr<IDXGIDevice> owned;
        ComPtr<IDXGIAdapter1> card;
        ComPtr<IDXGIAdapter> base;
        if (SUCCEEDED(device.As(&owned)) && SUCCEEDED(owned->GetAdapter(&base)) &&
            SUCCEEDED(base.As(&card)))
            card->GetDesc1(&selected);
    }
    Totals totals;
    std::vector<fs::path> records;
    for (const auto& entry : fs::directory_iterator(directory)) {
        if (entry.is_directory() && fs::is_regular_file(entry.path() / "recipe.txt"))
            records.push_back(entry.path());
    }
    std::sort(records.begin(), records.end());
    for (const auto& record : records) replay_one(device.Get(), record, totals);
    char receipt[256];
    std::snprintf(receipt, sizeof(receipt),
                  "d3d12-pso-replay PASS pci=%04x:%04x records=%zu compute=%u graphics=%u failed=%u driver_ms=%.0f",
                  selected.VendorId, selected.DeviceId, records.size(), totals.built, totals.graphics,
                  totals.failed, totals.ms);
    return receipt;
}
}

int wmain(int argc, wchar_t** argv) {
    return tuxbox_test::frame_main(argc, argv, "d3d12-pso-replay", false, run);
}
