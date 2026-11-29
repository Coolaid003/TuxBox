// Compile-time check of the Windows ABI against the GDK 26100 header.
//
// Build with the GDK 26100 include directories:
//   clang-cl --target=x86_64-pc-windows-msvc /c /std:c++17 \
//     -imsvc<gdk>/xbox/include/gen9 -imsvc<gdk>/xbox/include ... layout_check.cpp
//
// The same values are asserted in `src/abi.rs`; this file proves that the
// numbers there are the ones the 26100 header lays out, not a local guess.
#include <windows.h>
#include <dstorage_xs.h>
#include <cstddef>

// DSTORAGE_REQUEST gained a trailing `Name` in 26100: 64 -> 72 bytes.
static_assert(sizeof(DSTORAGE_REQUEST) == 72, "DSTORAGE_REQUEST is 72 bytes in 26100");
static_assert(offsetof(DSTORAGE_REQUEST, DestinationSize) == 24, "DestinationSize offset");
static_assert(offsetof(DSTORAGE_REQUEST, FileOffset) == 40, "FileOffset offset");
static_assert(offsetof(DSTORAGE_REQUEST, SourceSize) == 48, "SourceSize offset");
static_assert(offsetof(DSTORAGE_REQUEST, IntermediateSize) == 52, "IntermediateSize offset");
static_assert(offsetof(DSTORAGE_REQUEST, CancellationTag) == 56, "CancellationTag offset");
static_assert(offsetof(DSTORAGE_REQUEST, Name) == 64, "Name offset");

static_assert(sizeof(DSTORAGE_QUEUE_DESC) == 24, "DSTORAGE_QUEUE_DESC is 24 bytes");
static_assert(sizeof(DSTORAGE_QUEUE_DESC1) == 32, "DSTORAGE_QUEUE_DESC1 is 32 bytes");
static_assert(sizeof(DSTORAGE_QUEUE_INFO) == 32, "DSTORAGE_QUEUE_INFO is 32 bytes");
static_assert(sizeof(DSTORAGE_QUEUE_INFO1) == 40, "DSTORAGE_QUEUE_INFO1 is 40 bytes");
static_assert(sizeof(DSTORAGE_ERROR_RECORD) == 0x290, "DSTORAGE_ERROR_RECORD is 0x290 bytes");

// The X1/X2 interfaces exist and declare the GUIDs the provider answers.
extern "C" const GUID* tuxbox_dstorage_iids() {
    static const GUID iids[] = {
        __uuidof(IDStorageFactoryX1), __uuidof(IDStorageFactoryX2),
        __uuidof(IDStorageQueueX1), __uuidof(IDStorageQueueX2),
    };
    return iids;
}
