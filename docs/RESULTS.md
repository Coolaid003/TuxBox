# Measured homebrew results

Each column represents one run on its named host, provider and hardware. Each receipt records the guest output, exit status and binary hashes.

| Gate | [arch-rtx5090-valve-amd](../evidence/arch-rtx5090-valve-amd.json) | [bazzite-rtx3080ti-valve-nvidia](../evidence/bazzite-rtx3080ti-valve-nvidia.json) | [cachyos-radeon890m-ge-amd](../evidence/cachyos-radeon890m-ge-amd.json) | [cachyos-raphael-ge-amd](../evidence/cachyos-raphael-ge-amd.json) | [cachyos-rtx4070tis-ge-nvidia](../evidence/cachyos-rtx4070tis-ge-nvidia.json) | [cachyos-rx6700xt-ge-amd](../evidence/cachyos-rx6700xt-ge-amd.json) | [cachyos-rx6900xt-valve-amd](../evidence/cachyos-rx6900xt-valve-amd.json) | [cachyos-rx6950xt-valve-amd](../evidence/cachyos-rx6950xt-valve-amd.json) | [endeavouros-rx6600-ge-amd](../evidence/endeavouros-rx6600-ge-amd.json) | [ge-nvidia](../evidence/ge-nvidia.json) | [lanes-checks-rtx4070tis](../evidence/lanes-checks-rtx4070tis.json) | [nixos-rx9060xt-valve-amd](../evidence/nixos-rx9060xt-valve-amd.json) | [valdi-bazzite-rtx4080](../evidence/valdi-bazzite-rtx4080.json) | [valve-amd](../evidence/valve-amd.json) | [valve-nvidia](../evidence/valve-nvidia.json) | [windows11-rtx4060laptop-native](../evidence/windows11-rtx4060laptop-native.json) | [windows11-uhd-a78b-native](../evidence/windows11-uhd-a78b-native.json) | [wine-nvidia](../evidence/wine-nvidia.json) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Upper route and guest output | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass |
| Lower route and collision | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass |
| Invalid input exit status | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass |
| Root signature 1.0 and 1.1 serialization, deserialization and errors | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| D3D12 and DXGI identifier data by name and ordinal | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| xg-dcc | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| xg-library | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| TuxBox XG texture layouts and element addresses | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| TuxBox XG layouts and addresses across 78 formats | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Game Runtime initialization, task delivery and cancellation | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Opus PCM, decoder pre-skip and command completion | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Xbox storage file reads, zlib and queue completion | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| CPU title and private heap creation | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| CPU heap attribute profiles | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| CPU virtual-memory allocation profiles | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| CPU scattered physical-page mapping | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Guest write-watch dirty-page query | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Guest allocator callback routing | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Memory allocation tag encoding | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| xmem-http | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| CPU virtual memory and image queries | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Xbox memory allocation and working set | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass |
| xmem-partitions | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| CPU page allocation, remapping and release | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Desktop D3D12 pixel readback | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass |
| Xbox root-signature import and compute readback | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass |
| Blob, debug interface, four DXGIX entry points and Series CPU memory clear | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Xbox capability records compared with the selected adapter | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Placed resources and allocation offsets in a shared memory heap | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Virtual-address BC1 cubes and R8 textures across page changes | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Whole-buffer and multi-mip texture copies through Xbox command-list slot 84 | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Scissored triangle through Xbox graphics pipeline and draw slots | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Mesh and amplification shader dispatch on a mesh-tier adapter | Pass | — | Pass | — | — | Pass | Pass | — | — | — | — | — | Pass | — | — | — | — | — |
| Frame origins, timeout tokens, completed presentation events and display statistics | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Shader reads and writes through tables, including a late-copied texture view | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Direct, compute and copy queue synchronization | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| GPU timestamps, occlusion readback and descriptor heap handles | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Indirect dispatch and texture cache flushes between compute writes | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Xbox Device2 graphics pipeline stream, ownership and masked draw | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Xbox 0x20004 and default factories, compute queues and process debug flags | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Xbox command-list clear and ordered copy readback | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Fail |
| RGB10A2 display allocation and two guarded GPU readbacks | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Guest command rejection, fence isolation and list recovery | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Fail |
| Xbox PresentX and two screen-verified frames | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Fail | Pass | Pass | Pass | Fail | Pass | Pass | Pass | Fail |
| Two RGB10A2 frames sampled from the desktop window | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| 4K RGB10 display scaled to a TuxBox window | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Fail | Fail | — |
| 4K RGB10 display fitted to the title window’s monitor | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| 4K RGB10 display scaled inside a smaller title window | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| Lanes Xbox imports, course, board readback and gameplay replay | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass | Pass | — |
| 8,388,608-move CPU replay | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | Pass | — | Pass | Pass | Pass | Pass | Pass |
| Xbox DXC utilities and binary blob lifetime | — | — | Pass | — | — | Pass | — | — | — | Pass | Pass | — | Pass | Pass | Pass | — | — | Pass |
| Xbox DXC caller allocator and factory ordinals | — | — | Pass | — | — | Pass | — | — | — | — | Pass | — | Pass | — | — | — | — | — |
| Scarlett DXC compute shader and compiler diagnostics | — | — | Pass | — | — | Pass | — | — | — | — | Pass | — | Pass | — | — | — | — | — |
| xdxr-link | — | — | Pass | — | — | Pass | — | — | — | — | Pass | — | Pass | — | — | — | — | — |
| Two frames presented as two planes, the second blended over the first | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| Package splash over a fitted 4K title window until frames come steadily | — | — | Pass | — | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Fail | Fail | — |
| TuxBox's performance panel on screen over Lanes | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| Bottom-of-pipe label writes with and without a flush | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | Pass | Pass | — |
| Compute and direct queues waiting on each other's labels | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | Pass | Pass | — |
| A compute queue held for a label whose recorded write is submitted six seconds later | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| Compute queue frame submission | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | Pass | Pass | — |
| A skipped command leaving its list and fence write intact | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | Pass | Pass | — |
| CopyMemoryToMemoryX direction and contents | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | Pass | Pass | — |
| A waiting queue reading a texture another queue writes | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | Pass | Pass | — |
| ExecuteIndirect matching a direct dispatch | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | Pass | Pass | — |
| GPU-written arguments controlling an indirect dispatch | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| Indirect arguments and counts read after the dispatch that wrote them | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| A mesh dispatch signature made only when the device reports mesh shaders | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| A memory wait before and after a compute dispatch | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| A direct queue waiting before and after a buffer copy | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| A guest texture copied back to title memory | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | Pass | Pass | — |
| GPU texture writes published to title memory, leaving padding, closed pages and memory past the texture alone | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| Single, copied and batched builds through XboxBvhBuilder | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | Pass | Fail | — |
| A structure, its copy and a scene built in title memory that no resource names | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Fail | Fail | — |
| A structure in title memory whose indices name vertices past its vertex count, built, updated in place and traced; one naming reserved memory is left out | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| Console structures rehydrated in title memory as host builds of their coded geometry, traced through a scene | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Fail | — |
| Slot 80 thread-dimension dispatch converted using the bound PSO group size | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | Pass | — | — | — | Pass | Pass | — |
| Shader-visible descriptor slot reclamation across completed, in-flight, ClearState, and OOM lists | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | Pass | — | — | — | Pass | Pass | — |
| A descriptor table with slots the title never wrote, in a heap whose title memory held leftover bytes | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| Descriptor slot reclamation with the guest heap kept in several CPU heaps, as when a host refuses one heap that large | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| A mesh dispatch signature refused when the host profile takes mesh shaders away | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | Pass | Pass | — |
| Lanes frame, submission, fence handover, copy and pipeline timings | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | Pass | Pass | — |
| A console shader translated before launch, loaded from the prepared cache | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | — | — | — |
| A console shader translated by the host worker while the game runs | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | — | — | — |
| The worker's translation reused on the next launch without compiling | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | Pass | Pass | — | — | — | — | — | — |
| A 64-lane console shader translated for 32-lane waves while the game runs | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A 64-lane console shader with the translation this graphics card needs | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A wave32 masked DPP exclusive prefix lowered to WavePrefixSum and loaded by the provider | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| An EXEC-independent lane write and a dynamic lane read in a Wave32 compute shader | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| Console raster programs drawn under the root reflected from their two descriptor tables | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A console pixel program with a lane-spill area and an f16 interpolator selector of the same number | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A console pixel program's literal linear sampler, which the title's root names in another state | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same literal sampler in a mesh pipeline, added to the mesh root the provider builds | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| lanes-mesh-sampler-single | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| Literal samplers in mesh pipelines whose root has no static samplers | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A console vertex program's indexed read of a heap buffer, through the paged stride table | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A console vertex program's heap sampler, read back through a waterfall loop after an if/else | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| Root-less console compute programs translated only against a three-table root | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A direct-indexed compute program's heap UAV through the paged index map | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the index it uses | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A direct-indexed compute program's literal sampler, added to its paged root | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the indices it uses | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A direct-indexed program with no image write leaving a heap UAV texture's title memory alone | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the indices in use | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A direct-indexed store to a heap UAV texture, published to title memory | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the index it uses | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A table store under a direct-indexed root published alone, leaving another heap UAV texture's title memory alone | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the indices in use | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A direct-indexed compute program's heap UAV when its root also has a table | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the index it uses | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A direct-indexed store through a view the title copied into the heap with ordinary stores | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the index it uses | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same after the title writes another view into the CPU heap slot it copied from | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the index it uses | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| Partially reflected compute root with an appended descriptor range and paging | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A console compute program under three tables and a root SRV that stores where the title's root declares an SRV | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A console compute program dispatched with more than 65,535 groups in a dimension, split with its group IDs intact | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A console compute program whose driver compile misses the pipeline deadline runs once the finished compile replaces its stand-in | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A root-less console compute program reads a structured buffer by thread number, through the paged stride table | — | — | Pass | Pass | Pass | Pass | — | — | Pass | — | — | — | — | — | — | — | — | — |
| SHAPE context allocation and honest ACP channel | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| lanes-selftest-xg-texture | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| Compacted structures packed in title memory stay when one is updated in place | — | — | — | Pass | Pass | — | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A refused rebuild of a structure in title memory leaves its scene instance inactive, not the old or unbuilt structure | — | — | — | Pass | Pass | — | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A build in title memory whose scratch the title only reserved still runs, with private scratch, and its structure is hit | — | — | — | Pass | Pass | — | — | — | Pass | — | — | — | — | — | — | — | — | — |
| lanes-selftest-branch-chain | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| An ordinary table and four root constants, reflected together and checked over 512 pixels with paging | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| A mesh-rewritten table's resource-free final pixel stage does not materialize poisoned mirror records | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| A mesh-rewritten table's final pixel stage materializes only its actual sparse mirror accesses | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| A table texture sampled with slot 66 of an independent sampler heap, against point-filtered decoys | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| The same with a constrained resident resource heap | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| A direct-indexed store through one heap slot published alone, leaving the texture at the next slot's title memory alone | — | — | — | Pass | Pass | — | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the indices in use | — | — | — | Pass | Pass | — | — | — | Pass | — | — | — | — | — | — | — | — | — |
| One program's stores through a table slot and a heap slot both published, leaving the texture at the next heap slot alone | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the indices in use | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| A table store whose address sits after a 32-lane comparison's mask published alone | — | — | — | Pass | Pass | — | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the indices in use | — | — | — | Pass | Pass | — | — | — | Pass | — | — | — | — | — | — | — | — | — |
| A store through one of two table slots by path leaving another heap UAV texture's title memory alone | — | — | — | Pass | Pass | — | — | — | Pass | — | — | — | — | — | — | — | — | — |
| The same with fewer resident descriptors than the indices in use | — | — | — | Pass | Pass | — | — | — | Pass | — | — | — | — | — | — | — | — | — |
| Exact rewritten compute-table spans, heap tails, pipeline changes and replay; invalid consumers preserve queue labels and later valid work | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| The same under an unchanged root, including an unconsumed poisoned descriptor and a truly invalid consumer | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| The same through compute pipeline streams | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| A rewritten raster table's consumed prefix at the heap tail | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| The same with a corroborated already-matching raster root | — | — | — | Pass | Pass | — | — | — | — | — | — | — | — | — | — | — | — | — |
| Native Scarlett XG texture layouts with Rust XMem | — | — | — | — | — | — | — | — | — | Pass | — | — | — | Pass | Pass | — | — | Pass |
| Lanes gameplay replay (earlier guest with desktop graphics) | — | — | — | — | — | — | — | — | — | Pass | — | — | — | Pass | Pass | — | — | Pass |

Rebuild this table from the repository root with `python tuxbox.py status > docs/RESULTS.md`. A dash means that the gate was omitted from that run. [Current Lanes replay](../examples/lanes/README.md#deterministic-replay) · [Xbox DLL checks](LIBRARIES.md#run-the-provider-checks) · [Retail results and priorities](PROGRESS.md)
