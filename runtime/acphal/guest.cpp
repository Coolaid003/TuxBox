// Guest control for the AcpHal ABI in abi.h: SHAPE context allocation and the
// IAcpHal channel.
#include <cstdio>
#include <cstring>
#include "abi.h"

#define CHECK(condition) do { if (!(condition)) { \
    std::printf("acphal failed at line %d: %s (hr=0x%08lx)\n", __LINE__, #condition, \
                static_cast<unsigned long>(hr)); return 1; } } while (0)

static bool zeroed(const void* data, size_t bytes) {
    const auto* p = static_cast<const unsigned char*>(data);
    for (size_t i = 0; i < bytes; ++i) {
        if (p[i] != 0) return false;
    }
    return true;
}

static bool mapped(const SHAPE_CONTEXTS& shape, int index) {
    void* pointers[6] = {
        shape.srcContextArray, shape.eqCompContextArray, shape.filtVolContextArray,
        shape.dmaContextArray, shape.xmaContextArray, shape.pcmContextArray,
    };
    APU_ADDRESS addresses[6] = {
        shape.apuSrcContextArray, shape.apuEqCompContextArray, shape.apuFiltVolContextArray,
        shape.apuDmaContextArray, shape.apuXmaContextArray, shape.apuPcmContextArray,
    };
    return pointers[index] != nullptr && ApuMapVirtualAddress(pointers[index]) == addresses[index];
}

int main(int argc, char** argv) {
    HRESULT hr = S_OK;

    hr = ApuCreateHeap(1u << 20, 1u << 20);
    CHECK(hr == S_OK);

    // The XMA-only shape Frosty asks for still allocates a zeroed array.
    SHAPE_CONTEXTS xma{};
    xma.numXmaContexts = 2;
    hr = AcpHalAllocateShapeContexts(&xma);
    CHECK(hr == S_OK);
    CHECK(mapped(xma, 4));
    CHECK(zeroed(xma.xmaContextArray, 2 * sizeof(SHAPE_XMA_CONTEXT)));

    // A second allocation without a release is the documented error, not S_OK.
    hr = AcpHalAllocateShapeContexts(&xma);
    CHECK(hr == ACP_E_ALREADY_ALLOCATED);
    hr = AcpHalReleaseShapeContexts();
    CHECK(hr == S_OK);
    hr = AcpHalReleaseShapeContexts();
    CHECK(hr == ACP_E_NOT_ALLOCATED);

    // Counts outside the declared limits and an inconsistent SRC total are invalid.
    SHAPE_CONTEXTS too_many_xma{};
    too_many_xma.numXmaContexts = ACP_MAX_NUM_XMA_CONTEXTS + 1;
    hr = AcpHalAllocateShapeContexts(&too_many_xma);
    CHECK(hr == E_INVALIDARG);
    SHAPE_CONTEXTS too_many_pcm{};
    too_many_pcm.numPcmContexts = ACP_MAX_NUM_PCM_CONTEXTS + 1;
    hr = AcpHalAllocateShapeContexts(&too_many_pcm);
    CHECK(hr == E_INVALIDARG);
    SHAPE_CONTEXTS bad_src{};
    bad_src.numSrcContexts = 2;
    bad_src.numPcmContexts = 1;
    hr = AcpHalAllocateShapeContexts(&bad_src);
    CHECK(hr == E_INVALIDARG);

    // Every kind of context gets its own array, APU address and zero fill.
    SHAPE_CONTEXTS all{};
    all.numSrcContexts = 3;
    all.numEqCompContexts = 2;
    all.numFiltVolContexts = 2;
    all.numDmaContexts = 2;
    all.numXmaContexts = 1;
    all.numPcmContexts = 2;
    hr = AcpHalAllocateShapeContexts(&all);
    CHECK(hr == S_OK);
    const size_t bytes[6] = {
        3 * sizeof(SHAPE_SRC_CONTEXT), 2 * sizeof(SHAPE_EQCOMP_CONTEXT),
        2 * sizeof(SHAPE_FILTVOL_CONTEXT), 2 * sizeof(SHAPE_DMA_CONTEXT),
        1 * sizeof(SHAPE_XMA_CONTEXT), 2 * sizeof(SHAPE_PCM_CONTEXT),
    };
    void* pointers[6] = {
        all.srcContextArray, all.eqCompContextArray, all.filtVolContextArray,
        all.dmaContextArray, all.xmaContextArray, all.pcmContextArray,
    };
    for (int i = 0; i < 6; ++i) {
        CHECK(mapped(all, i));
        CHECK(zeroed(pointers[i], bytes[i]));
    }
    ApuHeapState state{};
    hr = ApuHeapGetState(&state, APU_ALLOC_NONCACHED);
    CHECK(hr == S_OK);
    UINT32 expected = 0;
    for (size_t size : bytes) {
        expected += static_cast<UINT32>(size);
    }
    // The provider's own allocation sizes must equal the declared sizeof values.
    CHECK(state.bytesAllocated == expected);
    hr = AcpHalReleaseShapeContexts();
    CHECK(hr == S_OK);

    // The largest supported XMA request is still accepted.
    SHAPE_CONTEXTS largest{};
    largest.numXmaContexts = ACP_MAX_NUM_XMA_CONTEXTS;
    hr = AcpHalAllocateShapeContexts(&largest);
    CHECK(hr == S_OK);
    CHECK(mapped(largest, 4));
    CHECK(zeroed(largest.xmaContextArray, ACP_MAX_NUM_XMA_CONTEXTS * sizeof(SHAPE_XMA_CONTEXT)));
    hr = AcpHalReleaseShapeContexts();
    CHECK(hr == S_OK);

    // The vtable has six real methods. Connect, SubmitCommand and Disconnect keep the
    // S_OK results earlier builds reported, so the title's audio path proceeds and the
    // missing queue only shows in the provider's warning; messages and counts stay empty.
    IAcpHal* hal = nullptr;
    hr = AcpHalCreate(&hal);
    CHECK(hr == S_OK && hal != nullptr);
    CHECK(hal->Connect(0, 0) == S_OK);
    CHECK(hal->Connect(4, 4) == S_OK);
    CHECK(hal->SubmitCommand(ACP_COMMAND_TYPE_REGISTER_MESSAGE, 0, 0, nullptr, 0) == S_OK);
    CHECK(!hal->PopMessage(nullptr));
    CHECK(hal->GetNumMessages() == 0);
    CHECK(hal->Disconnect() == S_OK);
    hal->Release();

    const char* message = "acphal PASS shapes=xma,all-six,invalid,max-xma channel=honest";
    if (argc == 2) {
        FILE* receipt = nullptr;
        CHECK(fopen_s(&receipt, argv[1], "w") == 0);
        CHECK(receipt != nullptr);
        CHECK(std::fputs(message, receipt) >= 0 && std::fclose(receipt) == 0);
    }
    std::puts(message);
    return 0;
}
