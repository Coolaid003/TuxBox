// The AcpHal ABI this provider implements: the SHAPE context record, the
// context limits, the ACP message, the six-slot IAcpHal channel and the APU
// heap entry points the control uses.
//
// This header is the repository's own declaration of that contract. abi.cpp
// pins every size and offset below with static_assert, and the Rust layout in
// src/lib.rs asserts the same values, so the two cannot drift apart silently.
#pragma once
#ifndef NOMINMAX
#define NOMINMAX
#endif
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

// A 32-bit address relative to the base of the APU heap.
typedef UINT32 APU_ADDRESS;

// The record AcpHalAllocateShapeContexts fills: six counts, the six host
// pointers, then the matching APU addresses in the same order.
typedef struct SHAPE_CONTEXTS {
    UINT32 numSrcContexts;          // 0x00
    UINT32 numEqCompContexts;       // 0x04
    UINT32 numFiltVolContexts;      // 0x08
    UINT32 numDmaContexts;          // 0x0c
    UINT32 numXmaContexts;          // 0x10
    UINT32 numPcmContexts;          // 0x14
    void* srcContextArray;          // 0x18
    void* eqCompContextArray;       // 0x20
    void* filtVolContextArray;      // 0x28
    void* dmaContextArray;          // 0x30
    void* xmaContextArray;          // 0x38
    void* pcmContextArray;          // 0x40
    APU_ADDRESS apuSrcContextArray; // 0x48
    APU_ADDRESS apuEqCompContextArray;  // 0x4c
    APU_ADDRESS apuFiltVolContextArray; // 0x50
    APU_ADDRESS apuDmaContextArray;     // 0x54
    APU_ADDRESS apuXmaContextArray;     // 0x58
    APU_ADDRESS apuPcmContextArray;     // 0x5c
} SHAPE_CONTEXTS;

// Only the size of each context kind is part of this contract. The provider
// allocates and zeroes the arrays and never reads what a context holds.
typedef struct SHAPE_SRC_CONTEXT { BYTE reserved[32]; } SHAPE_SRC_CONTEXT;
typedef struct SHAPE_EQCOMP_CONTEXT { BYTE reserved[160]; } SHAPE_EQCOMP_CONTEXT;
typedef struct SHAPE_FILTVOL_CONTEXT { BYTE reserved[32]; } SHAPE_FILTVOL_CONTEXT;
typedef struct SHAPE_DMA_CONTEXT { BYTE reserved[16]; } SHAPE_DMA_CONTEXT;
typedef struct SHAPE_XMA_CONTEXT { BYTE reserved[64]; } SHAPE_XMA_CONTEXT;
typedef struct SHAPE_PCM_CONTEXT { BYTE reserved[32]; } SHAPE_PCM_CONTEXT;

// The largest count AcpHalAllocateShapeContexts accepts for each kind.
#define ACP_MAX_NUM_SRC_CONTEXTS 4096u
#define ACP_MAX_NUM_EQCOMP_CONTEXTS 4096u
#define ACP_MAX_NUM_FILTVOL_CONTEXTS 4096u
#define ACP_MAX_NUM_DMA_CONTEXTS 4096u
#define ACP_MAX_NUM_XMA_CONTEXTS 512u
#define ACP_MAX_NUM_PCM_CONTEXTS 3584u

// Provider results for the SHAPE and channel calls. They are HRESULT values with
// the ACP facility code, so callers see FAILED(hr) for all of them.
#define ACP_E_ALREADY_ALLOCATED ((HRESULT)0x8AC80001u)
#define ACP_E_NOT_ALLOCATED ((HRESULT)0x8AC80002u)
#define ACP_E_NOT_CONNECTED ((HRESULT)0x8AC8000Au)

// ApuAlloc and ApuHeapGetState name one of the two heaps apu.h describes in their
// flags argument. SHAPE contexts live in the non-cached heap.
#define APU_ALLOC_CACHED 0x1u
#define APU_ALLOC_NONCACHED 0x2u

// A message the channel would deliver to the title. The provider never queues
// one, so only the three leading fields have a meaning here; the trailing bytes
// complete the record and are not interpreted.
#pragma pack(push, 4)
typedef struct ACP_MESSAGE {
    UINT32 type;                // 0x00
    UINT32 droppedMessageCount; // 0x04
    UINT64 usec;                // 0x08
    BYTE reserved[12];          // 0x10
} ACP_MESSAGE;
#pragma pack(pop)

// SubmitCommand's first argument. The provider rejects a command while the
// channel is disconnected without reading it, so this value only labels the
// call the control makes.
#define ACP_COMMAND_TYPE_REGISTER_MESSAGE 1u

// The six-slot ACP channel AcpHalCreate returns. The order of the slots is the
// contract; an implementation fills them with Connect, Disconnect,
// SubmitCommand, PopMessage, GetNumMessages and Release, in that order.
struct IAcpHal {
    virtual HRESULT Connect(UINT32 numCommands, UINT32 numMessages) = 0;
    virtual HRESULT Disconnect() = 0;
    virtual HRESULT SubmitCommand(UINT32 command, UINT64 commandId, UINT32 audioFrame,
                                  const void* data, UINT32 notification) = 0;
    virtual bool PopMessage(ACP_MESSAGE* message) = 0;
    virtual UINT32 GetNumMessages() = 0;
    virtual void Release() = 0;
};

// ApuHeapGetState's output: five 32-bit byte counts and block statistics.
typedef struct ApuHeapState {
    UINT32 bytesFree;
    UINT32 bytesAllocated;
    UINT32 bytesLost;
    UINT32 maximumBlockSizeAvailable;
    UINT32 allocationCount;
} ApuHeapState;

extern "C" {
__declspec(dllimport) HRESULT AcpHalCreate(IAcpHal** hal);
__declspec(dllimport) HRESULT AcpHalAllocateShapeContexts(SHAPE_CONTEXTS* contexts);
__declspec(dllimport) HRESULT AcpHalReleaseShapeContexts();
__declspec(dllimport) HRESULT ApuCreateHeap(UINT32 cachedSizeBytes, UINT32 nonCachedSizeBytes);
__declspec(dllimport) APU_ADDRESS ApuMapVirtualAddress(const void* block);
__declspec(dllimport) HRESULT ApuHeapGetState(ApuHeapState* state, UINT32 flags);
}
