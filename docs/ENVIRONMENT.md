# Launch options and environment variables

`python tuxbox.py run <game>` needs no variables for a normal launch. This page lists what you can change.

## Launch options

Place options before the game path. Anything after the path goes to the game.

| Option | Default | Effect |
| --- | --- | --- |
| `--app-id ID` | none | Select a manifest entry by its Id |
| `--backend` | `proton` on Linux, `native` on Windows | `native`, `proton` or `wine` |
| `--proton PATH` | the pinned GE-Proton11-15 | Use another Proton distribution |
| `--prefix PATH` | `~/.local/share/project-tuxbox/prefixes/<proton>` | Wine prefix |
| `--offline` | off, always on for ProjectScarlett | Launch without network access (Linux) |
| `--log-file PATH` | off | Also append the game log to this file |
| `--mangohud` | off | Show and record frame times (Linux) |
| `--overlay` | off | Show TuxBox's [performance panel](USAGE.md#performance-overlay) |
| `--keep-staged-provider` | off | Launch with the providers staged beside the game, without first updating those that differ from the build |
| `--require-current-provider` | off | Refuse to launch unless the staged D3D12 DLL matches the built one |
| `--profile-pipelines` | off | Record pipeline creation times |
| `--prepare-only` | off | Prepare shader caches and exit |
| `--no-shader-prep` | off | Skip launch-time shader preparation. For ProjectScarlett a launch prepares only when the translator or staged provider changed since the last complete preparation |
| `--graphics-menu`, `--graphics-profile` | off | ProjectScarlett graphics trials |

## Set by the launcher

The launcher sets these for a Proton or Wine launch. A value you set yourself is kept, except where noted.

| Variable | Value | Purpose |
| --- | --- | --- |
| `VKD3D_SHADER_CACHE_PATH` | `<prefix>/shadercache` | vkd3d-proton's pipeline cache; `0` disables it. The launcher merges the last launch's `.write` archive into it, which GE-Proton11-14 otherwise discards |
| `MALLOC_ARENA_MAX`, `MALLOC_MMAP_THRESHOLD_`, `MALLOC_TRIM_THRESHOLD_` | `8`, `1048576`, `8388608` | glibc limits for Proton and Wine launches, so freed compile memory is shared and returned instead of piling up in per-thread arenas |
| `WINE_KERNEL_STACK_SIZE` | `16384` (KiB), Proton only | Per-thread stack of Wine's Unix calls, where the Vulkan driver compiles pipelines. Proton's 1 MiB default overflowed in Mesa's SPIR-V front end on a compute program with 15,521 `if` blocks in a row ("Syscall stack overrun"). Upstream Wine has no such setting |
| `__GL_SHADER_DISK_CACHE` | `1` | NVIDIA driver cache; `0` leaves it off |
| `__GL_SHADER_DISK_CACHE_PATH` | `<prefix>/shadercache` | Gives each prefix its own NVIDIA cache |
| `__GL_SHADER_DISK_CACHE_SKIP_CLEANUP` | `1` | Asks the NVIDIA driver not to trim the cache |
| `__GL_SHADER_DISK_CACHE_SIZE` | 4 GiB | Size limit; larger cache files stopped being indexed |
| `__GL_SHADER_DISK_CACHE_APP_NAME` | `tuxbox<n>` | Cache file this launch writes. A new number starts at 1 GiB, because the driver cannot index past 4 GiB |
| `__GL_SHADER_DISK_CACHE_READ_ONLY_APP_NAME` | every other file | Cache files the driver also reads. Setting either name yourself leaves both alone |
| `TUXBOX_SHADER_PROGRAMS` | the count in `shaders.rpf` | ProjectScarlett only: the total the progress panel counts compiled shader programs against |
| `TUXBOX_LOG` | `1` (`stderr` on Windows) | Sends provider messages to the game log |
| `WINEDEBUG`, `VKD3D_DEBUG`, `DXVK_LOG_LEVEL` | warnings and errors | Backend messages in the game log |
| `UMU_RUNTIME_UPDATE` | `0` for offline launches (always set) | Stops umu-run from needing the network |

## Behaviour

| Variable | Default | Effect |
| --- | --- | --- |
| `TUXBOX_RUNTIME_SHADERS` | on | `0` stops translating shaders during play |
| `TUXBOX_RUNTIME_SHADER_JOBS` | half the CPU cores, at least 2 where there are two, at most 32 | Compiler jobs during play, 1 to 32 |
| `TUXBOX_SHADER_PREP_JOBS` | one per CPU core, at most 32 and one per 1.5 GiB of free memory | Compiler jobs for ProjectScarlett preparation |
| `TUXBOX_SHADER_PREP_VERIFY` | off | `1` forces ProjectScarlett preparation to re-verify every cached request instead of skipping entries whose stat stamps match `.prep-verified.json` |
| `TUXBOX_OPTIMISE_SECONDS` | `600` | Seconds `--prepare-only` gives each compute program that was compiled without optimisation; `0` leaves them as they are |
| `TUXBOX_OPTIMISE_TOTAL_SECONDS` | `1800` | Seconds after which it starts no more of them; the rest wait for the next preparation |
| `TUXBOX_SHADER_PREP` | `chase` | Frosty preparation: `0`, `1`, `menu` or `chase` |
| `TUXBOX_SHADER_PREP_UI` | on for ProjectScarlett | `1` shows a desktop progress window |
| `TUXBOX_SCARLETT_SEED_PACK` | on | Prepares every shader in `shaders.rpf`; `0` prepares only the requests earlier runs recorded |
| `TUXBOX_LARGE_COMPILES` | Automatic (1–4) | Large compute pipelines compiling at once; the automatic policy uses available memory, reserving 2 GiB plus 2 GiB per compile, and always permits one compile. If the memory query fails, use four. An explicit number overrides the policy; `0` removes the limit. |
| `TUXBOX_LARGE_COMPILE_BYTES` | `524288` | Translated compute DXIL size from which a compile is large: it takes one of those slots and gets the pipeline deadline. Tests lower it |
| `TUXBOX_TRACE_PIPELINE_REQUESTS` | `0` | With diagnostic logging enabled, also log start and completion of short slot-62 compute pipeline attempts, including the selected shader cache request key and byte size |
| `TUXBOX_PIPELINE_DEADLINE` | `20` | Seconds, whole or fractional, before a large compile gets an empty stand-in, which the finished compile later replaces; `0` waits |
| `TUXBOX_RESIDENT_PIPELINES` | `512` | Graphics pipeline streams built when the title creates them. Later ones are built at their first bind, because the driver keeps host memory for every pipeline it builds, even after it is released. `all` builds every one at once |
| `TUXBOX_LAZY_PIPELINES` | on | `0` builds the pipelines past `TUXBOX_RESIDENT_PIPELINES` when the title creates them, so the driver caches them, and releases them until first use, as before |
| `TUXBOX_STREAM_PSO_CACHE_LIMIT` | `65536` | Maximum graphics and mesh pipeline streams kept in the in-process deduplication cache (up to `65536`; `0` turns deduplication off) |
| `TUXBOX_LAZY_TEXTURES` | on | Placed textures get graphics memory when GPU work first uses them; `0` gives each its memory when it is created |
| `TUXBOX_VRAM_RESERVE_MIB` | `1536` | Video memory that sampled placed textures leave free; past it a texture gets system memory at first use. `off` keeps every texture on the card. Needs `TUXBOX_LAZY_TEXTURES` |
| `TUXBOX_TILE_POOL` | on | A placed texture mapping smaller than 2 MiB takes 64 KiB tiles from shared 32 MiB heaps; `0` gives each its own heap, which vkd3d-proton sub-allocates from chunks it frees only when empty. Needs `TUXBOX_LAZY_TEXTURES` |
| `TUXBOX_PARTIAL_MIPS` | on | A sampled 2D placed texture that the next texture starts inside gets memory only for the mips ending before it; `0` gives every texture its whole chain. Needs `TUXBOX_LAZY_TEXTURES` |
| `TUXBOX_NULL_PIPELINES` | on | `0` fails unsupported pipelines instead of giving empty stand-ins |
| `TUXBOX_CONSOLE_STRUCTURES` | off | `1` writes the title's packed bottom-level structures and its scenes in the console's own format into one buffer, and gives that buffer to the translated ray walks. Without it a walk reads empty scenes and reports no hit |
| `TUXBOX_CONSOLE_HEAP_MB` | `1024` | The most, in MiB from 1 to 4096, that the buffer for the console-format structures the translated ray walks read may grow to. It starts at 64 MiB and doubles when nothing fits. Nothing is written to it yet |
| `TUXBOX_SKIP_SHADERS` | none | Comma-separated shaders to leave out even though they translate, each named by at least the first eight hex digits of its source digest, as `TUXBOX_TRACE_GPU_FAULT` prints them (`CS e8058408`, `MS af7d9fb0`). A named compute shader gets an empty stand-in; a graphics pipeline with a named stage records no draws. For finding which shader hangs or faults the GPU |
| `TUXBOX_MEMORY_SCOPE` | on, Linux with a systemd user session | A Proton or Wine launch, its shader preparation included, runs in a systemd scope that may use 70% of the machine's memory (pressure starts 2 GiB earlier) and half its swap, so a launch that runs out of memory is stopped instead of the desktop. `0` launches without the scope. The launcher sets `TUXBOX_MEMORY_SCOPED` inside it; don't set that yourself |
| `TUXBOX_PROGRESS_OVERLAY` | `auto` | `always` or `0` for the progress panel |
| `TUXBOX_PROGRESS_OVERLAY_POS` | `tr` | `tl`, `tr`, `bl` or `br` |
| `TUXBOX_CHECK_DISPLAY` | private | The window checks sample a private Xwayland on Wayland desktops; `desktop` uses the current display. The splash check is skipped, and reported as skipped, for a GPU that presents to the private server through software |
| `TUXBOX_CHECK_JOBS` | half the CPU threads, at most 8 | GPU checks run at once: the translator, the D3D12 controls and most Lanes and fixture gates |
| `TUXBOX_OVERLAY` | off | `1` shows the [performance panel](USAGE.md#performance-overlay) (`run --overlay`) |
| `TUXBOX_OVERLAY_POS` | `tl` | `tl`, `tr`, `bl` or `br` |
| `TUXBOX_OVERLAY_LANG` | `en` | Language for the progress and performance panels (`en` or `es`) |
| `TUXBOX_FRAME_LOG` | off | File to write each frame's time to, as CSV; the game must be able to write it. Each row also adds up where the frame went: time the title's threads spent submitting work (and of that, the submission lock, placed-texture refresh and host submit), in queue signal and wait calls, creating pipelines, and waiting to present, plus how long GPU queues were held at title memory waits that ended in the frame and how many were released by the timeout. Submission and pipeline time is also given for the thread that presents alone, since other threads' work overlaps the frame. `python tools/frame_report.py <file>` summarises it |
| `TUXBOX_HITCH_MS` | `250` | With `TUXBOX_FRAME_LOG` and `TUXBOX_LOG`, frames at least this long are logged with their largest parts, the longest pipeline creation and the longest memory wait |
| `TUXBOX_ASYNC_PRESENT` | off | `1` calls the swap chain's `Present` on a thread of its own, so a vsync wait no longer holds up the title's other submissions on its queue. At most one frame waits to be shown; a failed present is returned by the next PresentX, and DXGI status codes such as occlusion are not returned |
| `TUXBOX_KEEP_TITLE_WATCHDOG` | off | `1` leaves ProjectScarlett's hang watchdog running while TuxBox holds a title thread |
| `TUXBOX_LOOP_GUARD` | on | `0` restores the earlier translator loop limits (unbounded wave-cull, light-grid, probe-trace and packed-copy back edges, 65,536 on all other back edges, 1,000,000 dispatcher passes, unbounded probe traversal) |
| `TUXBOX_LOOP_CAP_GRAPHICS` | `65536` | Positive integer overriding the round budget for translated loops in graphics stages |
| `TUXBOX_LOOP_CAP_COMPUTE` | `65536` | Positive integer overriding the round budget for translated loops in compute stages |
| `TUXBOX_KEYBOARD_GAMEPAD` | on | `0` leaves only physical XInput controllers |
| `TUXBOX_STORAGE_THREADS` | CPU cores, at most 8 | Storage request threads |
| `TUXBOX_MANGOHUD_PCI` | chosen automatically | PCI address of the GPU MangoHud reports |

## Testing another path

| Variable | Effect |
| --- | --- |
| `TUXBOX_HOST_PROFILE` | Replace what the [graphics driver reports](USAGE.md#host-profile) |
| `TUXBOX_PERSISTENT_DXC` | On Linux the launcher builds a [DXC helper](PROJECTSCARLETT.md#dxc-helper) that compiles shaders faster; `0` turns it off, a path uses that helper |
| `TUXBOX_REFERENCE_CBV` | `1` applies the constant-buffer layer to a provider TuxBox didn't build |
| `TUXBOX_RASTER_ROOT_FALLBACK` | Try an unsupported raster root signature unchanged |
| `TUXBOX_DESCRIPTOR_HEAP_LIMIT` | Cap shader-visible descriptor heaps to force paging. Without it a heap over 1,000,000 descriptors gets what the driver allows, at most the 1,048,575 slots the heap bitmaps name |
| `TUXBOX_CONSOLE_BUILT` | With `TUXBOX_CONSOLE_STRUCTURES`, which of the structures the title builds while it runs are written for the walks. By default those in packed positions, which are final in title memory when the build is called. `0` writes none. `late` also writes those in float positions, at the call and once more when the GPU is past that frame, for a host whose GPU works in the title's own memory. `all` also writes those in float positions as the CPU reads them at the call, which is wrong for a mesh the GPU writes afterwards. For comparing pictures |
| `TUXBOX_CONSOLE_WALKS` | With `TUXBOX_CONSOLE_STRUCTURES`, give the buffer only to the walk programs whose source digest begins with one of these comma-separated prefixes. The others keep their empty scenes. For finding which walk a fault or a wrong picture comes from, and for a title whose walks cannot all be given the buffer yet: in ProjectScarlett only the four distant-shadow walks can (`a902033a,bd054a51,65f82768,3b375136`); with the others the hit-resolve programs they feed do not return and the device is lost |
| `TUXBOX_PLACEMENT_LAZY_FLUSH` | `1` looks for written placed textures only on the first `D3DFlushEntireCpuCache` after a submission. Later flushes leave their uploads to the next submission, which a batch already waiting behind a label can then precede |
| `TUXBOX_PLACEMENT_WATCH` | `0` checks every placed texture against the title's memory before each batch, instead of only those XMem's write watch saw written or cannot track |
| `TUXBOX_CHECK_ONCE_PER_FRAME` | A placed texture whose last eight checks found it unchanged is checked at most once per presented frame; `0` checks it before every batch. A write between two batches of one frame is then uploaded a frame late. Aimed at section-backed pages, which have no write watch (#472) |
| `TUXBOX_PUBLICATION_COMPARE` | `0` re-tiles and publishes every placed texture the GPU may have written, instead of leaving out a mip that reads back as it was last published while the title's memory still holds it |
| `TUXBOX_PUBLICATION_STORE` | `0` publishes GPU-written textures into XMem's pages with the operating system's write, which Wine sends to its server, instead of a store |
| `TUXBOX_READBACK_SHARE` | `0` gives each texture readback in flight on a queue its own buffer instead of sharing one |
| `TUXBOX_XMEM_PRIVATE_VIEWS` | `1` backs XMem physical pages with private memory again. A second mapping of a page is then promoted on its first access, which fails while a host import holds the page (#456); in exchange the pages keep XMem's write watch |
| `TUXBOX_REPLAY_THREADS` | Threads that replay recorded pipelines during preparation. Default half the cores, 2 to 8 |
| `TUXBOX_REPLAY_TRACE` | `1` makes the replay guest print each record it starts and finishes. With several replay threads the lines interleave, so set `TUXBOX_REPLAY_THREADS=1` to find a record that takes the device down |
| `TUXBOX_REPLAY_TIMEOUT` | Seconds preparation lets the pipeline replay run before stopping it. Default `14400` |
| `TUXBOX_PARALLEL_PUBLICATION` | `0` publishes every texture of a readback batch in order on the queue's publication thread, instead of on several threads when the batch is large and its textures' memory does not overlap |
| `TUXBOX_XMEM_SECTION_WATCH` | `1` watches section-backed XMem pages for CPU writes by protecting their views read-only until the first store, so placed textures over them are not digested before every batch (#472). Pages with a GPU alias or under an import hold stay unwatched |
| `TUXBOX_LAZY_PUBLICATION` | A texture the GPU wrote stays unpublished until something touches its title memory, when nothing but the CPU could read it there (no imported buffer, and no other placed image over its bytes or in its pages): its pages are made inaccessible and the first access publishes it. `0` publishes every written texture after its batch; `count` only logs what would be deferred. Not yet checked on a device that an access reads the GPU's bytes |
| `TUXBOX_READ_RESIDENCY` | Gives programs that index the resource heap the heap bitmap (`0` turns it off), whose second half their translations use to note each image view they take from the heap. A batch whose heap reach came only from such programs then backs and refreshes only the textures read in the last 120 frames, instead of every texture with a view in the heap. A texture no program has read yet has no memory: the batch that first reads it reads zeros, and the next batch backs it. Changes those programs' roots, so turning it off or on translates them again |
| `TUXBOX_REQUIRE_BUFFER_IMPORT` | `1` fails instead of falling back when memory can't be imported |
| `TUXBOX_RUNTIME_SERVICES` | `0`, or a list such as `XUser,XGame`, limits the Xbox runtime services |
| `TUXBOX_RUNTIME_PROBE` | `1` serves every runtime class even when `TUXBOX_RUNTIME_SERVICES` withholds it |
| `TUXBOX_PACKAGED` | `1` reports a packaged process, which the launcher sets for a launch whose executable is inside a package; `0` reports an unpackaged one, for bisecting the packaged path |
| `TUXBOX_SURVEY` | `1` continues past recoverable failures to report several in one launch |

## Diagnostics

All are off by default. Capture variables write the game's data to disk, so don't share the output.

| Variable | Reports or saves |
| --- | --- |
| `TUXBOX_CHECK_NARROWED` | `1` also copies back the textures a batch is taken not to write, stores nothing, and logs any that changed |
| `PROTON_LOG`, `PROTON_LOG_DIR` | Proton's own log |
| `TUXBOX_TRACE_SHADERS` | Shader cache lookups |
| `TUXBOX_TRACE_PRESENT` | Presented frames and writes to display resources |
| `TUXBOX_TRACE_RASTER_DRAWS`, `TUXBOX_TRACE_RASTER_ROOTS`, `TUXBOX_TRACE_RASTER_INPUTS` | Draws, their roots and inputs |
| `TUXBOX_TRACE_GPU_FAULT` | Draws and dispatches the GPU had not finished when the device was lost, by pipeline and by the innermost PIX marker the title set around them (`1`) |
| `TUXBOX_GPU_TIMING` | Per-pipeline GPU timestamp totals every 10 seconds for the top 20 pipelines (`1`) |
| `TUXBOX_TRACE_RAYTRACING` | Acceleration structures and ray pipelines |
| `TUXBOX_TRACE_AS_COMPACTION` | Checks acceleration-structure compaction size handshakes for missing, zero, same-list, overlapping, or stale sizes (`1`) |
| `TUXBOX_TRACE_STENCIL` | Stencil export routing |
| `TUXBOX_TRACE_HEAP_IMPORTS`, `TUXBOX_TRACE_BUFFER_BACKING` | How guest memory reaches the GPU |
| `TUXBOX_LOG_TEXTURE_DROPS` | Each placed texture as it is released: its address, size, dimensions, format, mips and flags, timed in seconds on the performance counter, the clock vkd3d-proton's `VKD3D_CONFIG=fault` address history uses, so a fault on a destroyed image can be matched to its texture (`1`) |
| `TUXBOX_TRACE_ALLOCATION_BYTES` | Allocations of the listed sizes |
| `TUXBOX_WATCH_ADDRESS` | Allocations and resources near `<hex>[,<hex radius>]` |
| `TUXBOX_SUBMIT_PROFILE` | CPU time spent submitting work, per queue type and step (`1`; with `TUXBOX_LOG`, a summary about every five seconds). For finding where a slow frame waits |
| `TUXBOX_LOCK_STATS` | Waits for and holds of each descriptor arena's table lock by call site, and what `gpu_table` did under the write lock, about every five seconds (`1`) |
| `TUXBOX_STACK_SAMPLE` | Every 50 ms, walk each thread's stack from inside the process (`perf` cannot attach inside Proton's container) and log each thread's commonest stacks every ten seconds (`1`). TuxBox frames are module offsets; name them with a link map of the same DLL (`/map`, which `build.py` writes as `d3d12_xs.map`) |
| `TUXBOX_STALL_DUMP` | Every thread's stack when no frame has been presented for four seconds, at most six times (`1`) |
| `TUXBOX_GPU_SAMPLE` | With `TUXBOX_TRACE_GPU_FAULT=1`: every 50 ms, which draws and dispatches the GPU is running, logged by pipeline every five seconds (`1`) |
| `TUXBOX_REPLAY_TIMES` | Windows path of a file the pipeline replay appends `<ms> <record>` to for each record, for finding which records the driver compiles instead of loading from its cache |
| `TUXBOX_TRACE_XMEM_BACKING` | Physical pages, holds and private arenas behind guest memory, at most every five seconds (`1`) |
| `TUXBOX_XG_TRACE` | XG address calculations |
| `TUXBOX_XCRD_LOG` | DirectStorage requests counted by option word (zlib, BCPack mode, swizzle, page and memory flags) with their sizes, every five seconds and when a queue closes. Requests with options the provider can't handle are logged once per option word without it |
| `TUXBOX_WAVE_DEBUG` | Why the translator didn't mask a wave reduction |
| `TB_ISA_COMMENTS` | Keep the comment naming each console instruction in translated HLSL of more than 1,500 instructions, which leaves it out to save size (any value) |
| `TUXBOX_CAPTURE_SHADER_INPUTS`, `TUXBOX_CAPTURE_RASTER_ROOTS`, `TUXBOX_CAPTURE_RAY_ROOTS` | Folder for shader inputs and root data |
| `TUXBOX_CAPTURE_BLAS` | Folder for acceleration structure inputs |
| `TUXBOX_RECORD_PSOS` | Created pipeline states, for replay during preparation: the title's own shader bytecode, the root signature bytes, and for a graphics stream the subobject stream, the input layout and the stream-output declaration a replay rebuilds. The translated DXIL is not recorded, because preparation rebuilds it with the current translator. Written to `tuxbox_pipeline_recipes` in the guest's temp folder by default, at most 4096 per kind and 1 GiB per run, trimmed to the newest 1 GiB on disk (one large compute program can be a hundred times a small one, so the budget is bytes); `<dir>` chooses another folder and `0` turns it off. Preparation replays that folder by default, rebuilding a compute record's shader with the current translator, and `TUXBOX_PIPELINE_RECIPES` names another folder |
| `TUXBOX_CAPTURE_RASTER_PAIR`, `TUXBOX_CAPTURE_DRAW_READBACK` | Selected draws and their output |

## Build and test tools

`TUXBOX_XSHADER` selects the shader compiler for launcher preparation and `DXC` selects the DirectX Shader Compiler. A launch never builds the translator: it uses this binary when set, otherwise the one the build produced, and refuses with a message when there is none. `python build.py all` compiles it from the sources. `TUXBOX_XSHADER_COVERAGE` names a file to which the compiler appends the instructions of every program it emits; the [shader harness](SHADER_HARNESS.md) sets it for its GPU checks. `TUXBOX_BLESS_PROFILES`, `TUXBOX_ORACLE_*`, `TUXBOX_TEST_*` and the probe and replay variables in `tools/` belong to individual checks. `TUXBOX_PROVIDER`, `TUXBOX_SHADER_SESSION`, `TUXBOX_REPLAY_PROGRESS` and `TUXBOX_WINE_*` are internal; don't set them.

No variable selects the GameInput declaration. The provider and its guests compile against [`runtime/gameinput/console_abi.h`](../runtime/gameinput/console_abi.h), which this repository publishes.


Cold shader requests that translate to identical HLSL and the same target
profile share a single DXC compilation across launcher processes using the
same toolchain cache. Exact source cache hits still bypass compilation and
locking. Different HLSL or target profiles compile independently. A failed
compile does not publish an unsupported marker for another source; the next
request can retry. Content locks are retained as empty files to avoid races
with other processes. The wait is bounded by the maximum compiler fallback
budget plus validation and scheduling margin.
