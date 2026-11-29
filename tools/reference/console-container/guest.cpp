// Read console shader containers through the interfaces their header declares.
//
// The installation named by TUXBOX_CONSOLE_ROOT ships a header that declares a container
// object loading a shader blob, a hardware shader reporting its stage name and
// code, and the per-shader statistics layouts. This guest uses those
// declarations as they are, so every size, class value and interface id below
// is the compiler's answer for the installed header rather than ours.
//
// Usage: guest <output directory> <label> <container> [<label> <container> ...]
//
// Facts go to <output directory>/report.txt and, for a run beside a console,
// also to standard output. Each shader's code is written as
// <output directory>/<label>.<index>.code for the caller to compare.
#include <windows.h>
#include <dxcapi_xs.h>
#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>

namespace {

std::ofstream *report = nullptr;

// One line to the report, flushed so a failure later still leaves the record.
void emit(const char *format, ...) {
    char line[1024];
    va_list arguments;
    va_start(arguments, format);
    std::vsnprintf(line, sizeof(line), format, arguments);
    va_end(arguments);
    std::printf("%s", line);
    if (report) {
        *report << line;
        report->flush();
    }
}

int fail(const char *step, HRESULT code) {
    emit("error %s hresult %08lx\n", step, static_cast<unsigned long>(code));
    return 1;
}

bool write_file(const char *path, const void *data, size_t size) {
    std::ofstream output(path, std::ios::binary);
    output.write(static_cast<const char *>(data), static_cast<std::streamsize>(size));
    return output.good();
}

// The whole file, or an empty buffer with `read` false.
std::vector<unsigned char> read_file(const char *path, bool *read) {
    std::ifstream input(path, std::ios::binary);
    *read = input.good();
    if (!*read) return {};
    return {std::istreambuf_iterator<char>(input), std::istreambuf_iterator<char>()};
}

}  // namespace

int main(int argc, char **argv) {
    if (argc < 4 || argc % 2 != 0) {
        std::printf("usage: guest <output directory> <label> <container> [...]\n");
        return 2;
    }
    const std::string directory = argv[1];
    std::ofstream file(directory + "\\report.txt", std::ios::binary);
    if (!file.good()) {
        std::printf("error %s report.txt unwritable\n", argv[1]);
        return 1;
    }
    report = &file;

    HMODULE module = LoadLibraryW(L"dxcompiler_xs.dll");
    if (!module) return fail("load", HRESULT_FROM_WIN32(GetLastError()));
    auto create = reinterpret_cast<DxcCreateInstanceProc>(GetProcAddress(module, "DxcCreateInstance"));
    if (!create) return fail("lookup", HRESULT_FROM_WIN32(GetLastError()));

    // What the installed header says about the statistics layouts, recorded so a
    // changed header is visible instead of silently reinterpreted.
    emit("abi stats_v1_bytes %zu\n", sizeof(DxcXboxShaderStaticsV1));
    emit("abi stats_v2_bytes %zu\n", sizeof(DxcXboxShaderStaticsV2));
    emit("abi stats_v3_bytes %zu\n", sizeof(DxcXboxShaderStaticsV3));
    emit("abi stats_classes %d %d %d\n", static_cast<int>(DxcXboxShaderStatsClass::V1),
         static_cast<int>(DxcXboxShaderStatsClass::V2),
         static_cast<int>(DxcXboxShaderStatsClass::V3));

    IDxcLibrary *library = nullptr;
    HRESULT code = create(CLSID_DxcLibrary, __uuidof(IDxcLibrary), reinterpret_cast<void **>(&library));
    if (FAILED(code)) return fail("library", code);

    int status = 0;
    for (int index = 2; index < argc; index += 2) {
        const char *label = argv[index];
        bool read = false;
        std::vector<unsigned char> bytes = read_file(argv[index + 1], &read);
        if (!read) {
            emit("error %s unreadable\n", label);
            status = 1;
            continue;
        }
        IDxcBlobEncoding *blob = nullptr;
        code = library->CreateBlobWithEncodingFromPinned(bytes.data(), static_cast<UINT32>(bytes.size()), 0, &blob);
        if (FAILED(code)) {
            emit("error %s blob %08lx\n", label, static_cast<unsigned long>(code));
            status = 1;
            continue;
        }
        IDxcXboxContainer *container = nullptr;
        code = create(CLSID_DxcXboxContainer, __uuidof(IDxcXboxContainer), reinterpret_cast<void **>(&container));
        if (FAILED(code)) {
            blob->Release();
            emit("error %s container %08lx\n", label, static_cast<unsigned long>(code));
            status = 1;
            continue;
        }
        code = container->Load(blob, nullptr);
        if (FAILED(code)) {
            container->Release();
            blob->Release();
            emit("error %s load %08lx\n", label, static_cast<unsigned long>(code));
            status = 1;
            continue;
        }
        UINT32 count = 0;
        code = container->GetNumShaders(&count);
        if (FAILED(code)) {
            container->Release();
            blob->Release();
            emit("error %s count %08lx\n", label, static_cast<unsigned long>(code));
            status = 1;
            continue;
        }
        emit("container %s shaders %u\n", label, count);
        for (UINT32 shader_index = 0; shader_index < count; ++shader_index) {
            IDxcXboxHwShader *shader = nullptr;
            code = container->GetShader(shader_index, __uuidof(IDxcXboxHwShader), reinterpret_cast<void **>(&shader));
            if (FAILED(code)) {
                emit("error %s shader %u %08lx\n", label, shader_index, static_cast<unsigned long>(code));
                status = 1;
                continue;
            }
            char stage[64] = {0};
            IDxcBlobUtf8 *name = nullptr;
            HRESULT stage_result = shader->GetStageName(&name);
            if (SUCCEEDED(stage_result) && name) {
                const size_t length = name->GetBufferSize();
                if (length > 0 && length < sizeof(stage)) {
                    std::memcpy(stage, name->GetBufferPointer(), length);
                }
                name->Release();
            } else {
                emit("error %s shader %u stage name %08lx\n", label, shader_index,
                     static_cast<unsigned long>(stage_result));
                status = 1;
            }
            size_t code_bytes = 0;
            IDxcBlob *result = nullptr;
            HRESULT code_result = shader->GetCode(&result);
            if (SUCCEEDED(code_result) && result) {
                code_bytes = result->GetBufferSize();
                const std::string path = directory + "\\" + label + "." + std::to_string(shader_index) + ".code";
                if (!write_file(path.c_str(), result->GetBufferPointer(), code_bytes)) {
                    emit("error %s code %u unwritable\n", label, shader_index);
                    status = 1;
                }
                result->Release();
            } else {
                emit("error %s shader %u code %08lx\n", label, shader_index,
                     static_cast<unsigned long>(code_result));
                status = 1;
            }
            emit("shader %u stage %s code_bytes %zu\n", shader_index, stage, code_bytes);
            shader->Release();
        }
        container->Release();
        blob->Release();
    }
    library->Release();
    return status;
}
