// Compile-time witness for the AcpHal ABI in abi.h: every size and offset the
// Rust provider relies on is asserted here, so a changed declaration fails the
// build instead of shifting a field the provider writes.
#include <cstddef>
#include "abi.h"

static_assert(sizeof(SHAPE_CONTEXTS) == 0x60, "SHAPE_CONTEXTS size");
static_assert(offsetof(SHAPE_CONTEXTS, numSrcContexts) == 0x00, "numSrcContexts offset");
static_assert(offsetof(SHAPE_CONTEXTS, numEqCompContexts) == 0x04, "numEqCompContexts offset");
static_assert(offsetof(SHAPE_CONTEXTS, numFiltVolContexts) == 0x08, "numFiltVolContexts offset");
static_assert(offsetof(SHAPE_CONTEXTS, numDmaContexts) == 0x0c, "numDmaContexts offset");
static_assert(offsetof(SHAPE_CONTEXTS, numXmaContexts) == 0x10, "numXmaContexts offset");
static_assert(offsetof(SHAPE_CONTEXTS, numPcmContexts) == 0x14, "numPcmContexts offset");
static_assert(offsetof(SHAPE_CONTEXTS, srcContextArray) == 0x18, "srcContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, eqCompContextArray) == 0x20, "eqCompContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, filtVolContextArray) == 0x28, "filtVolContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, dmaContextArray) == 0x30, "dmaContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, xmaContextArray) == 0x38, "xmaContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, pcmContextArray) == 0x40, "pcmContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, apuSrcContextArray) == 0x48, "apuSrcContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, apuEqCompContextArray) == 0x4c, "apuEqCompContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, apuFiltVolContextArray) == 0x50, "apuFiltVolContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, apuDmaContextArray) == 0x54, "apuDmaContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, apuXmaContextArray) == 0x58, "apuXmaContextArray offset");
static_assert(offsetof(SHAPE_CONTEXTS, apuPcmContextArray) == 0x5c, "apuPcmContextArray offset");

static_assert(sizeof(SHAPE_SRC_CONTEXT) == 32, "SHAPE_SRC_CONTEXT size");
static_assert(sizeof(SHAPE_EQCOMP_CONTEXT) == 160, "SHAPE_EQCOMP_CONTEXT size");
static_assert(sizeof(SHAPE_FILTVOL_CONTEXT) == 32, "SHAPE_FILTVOL_CONTEXT size");
static_assert(sizeof(SHAPE_DMA_CONTEXT) == 16, "SHAPE_DMA_CONTEXT size");
static_assert(sizeof(SHAPE_XMA_CONTEXT) == 64, "SHAPE_XMA_CONTEXT size");
static_assert(sizeof(SHAPE_PCM_CONTEXT) == 32, "SHAPE_PCM_CONTEXT size");

static_assert(ACP_MAX_NUM_XMA_CONTEXTS == 512, "XMA context maximum");
static_assert(ACP_MAX_NUM_PCM_CONTEXTS == 3584, "PCM context maximum");
static_assert(ACP_MAX_NUM_SRC_CONTEXTS == 4096, "SRC context maximum");
static_assert(ACP_MAX_NUM_EQCOMP_CONTEXTS == 4096, "EQ/Comp context maximum");
static_assert(ACP_MAX_NUM_FILTVOL_CONTEXTS == 4096, "Filt/Vol context maximum");
static_assert(ACP_MAX_NUM_DMA_CONTEXTS == 4096, "DMA context maximum");

static_assert((unsigned long)ACP_E_ALREADY_ALLOCATED == 0x8AC80001ul, "ACP_E_ALREADY_ALLOCATED value");
static_assert((unsigned long)ACP_E_NOT_ALLOCATED == 0x8AC80002ul, "ACP_E_NOT_ALLOCATED value");
static_assert((unsigned long)ACP_E_NOT_CONNECTED == 0x8AC8000Aul, "ACP_E_NOT_CONNECTED value");

static_assert(sizeof(ACP_MESSAGE) == 28, "ACP_MESSAGE size");
static_assert(offsetof(ACP_MESSAGE, type) == 0, "ACP_MESSAGE type offset");
static_assert(offsetof(ACP_MESSAGE, droppedMessageCount) == 4, "ACP_MESSAGE droppedMessageCount offset");
static_assert(offsetof(ACP_MESSAGE, usec) == 8, "ACP_MESSAGE usec offset");

static_assert(sizeof(IAcpHal) == sizeof(void*), "IAcpHal object size");

static_assert(sizeof(ApuHeapState) == 20, "ApuHeapState size");
static_assert(offsetof(ApuHeapState, bytesFree) == 0x00, "bytesFree offset");
static_assert(offsetof(ApuHeapState, bytesAllocated) == 0x04, "bytesAllocated offset");
static_assert(offsetof(ApuHeapState, bytesLost) == 0x08, "bytesLost offset");
static_assert(offsetof(ApuHeapState, maximumBlockSizeAvailable) == 0x0c, "maximumBlockSizeAvailable offset");
static_assert(offsetof(ApuHeapState, allocationCount) == 0x10, "allocationCount offset");
