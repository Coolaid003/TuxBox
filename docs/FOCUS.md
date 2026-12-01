# Where to improve

Open areas that need work, with what is known and a useful next step. [Progress](PROGRESS.md) records what works today. If you start on one, say so in an issue so effort isn't doubled. The [roadmap](ROADMAP.md) breaks shader translation and a project-wide audit into numbered tasks. Measurements below are from ProjectScarlett 1.0.2.1 on a Ryzen with 16 threads, 32 GB of memory and an RTX 4070 Ti SUPER, unless noted.

## Memory

ProjectScarlett now gets into the world on a 32 GB machine with a 16 GB card, but needs far more than the console. The console is one chip with a single pool of shared memory; a PC splits it between system memory and the graphics card, and adds the translation layer, driver and compilers on top.

What TuxBox does about it, as of November 28, 2026:

- Graphics pipelines past the first 4,096 are released after compiling and rebuilt when first drawn (`TUXBOX_RESIDENT_PIPELINES`). One launch had committed 8.8 GiB at the player screen, against 13.9 GiB without this.
- A sampled texture first used when the card is nearly full goes to system memory (`TUXBOX_VRAM_RESERVE_MIB`).
- A texture that the next one starts inside gets memory only for the small mips that end before it (`TUXBOX_PARTIAL_MIPS`). At the prologue about 7,900 textures were cut this way, saving about 2.4 GiB. The rule rests on a sample of one compressed format, and the picture hasn't been checked for missing detail.
- With `TUXBOX_LOG`, the log shows every five seconds what the card, system memory and placed textures hold.
- Since December 1, a bindless batch backs only the placed textures its programs read in the last 120 frames (`TUXBOX_READ_RESIDENCY`, on by default). At the story intro's prestream, card memory stays at 7.3-8.7 GB; backing every texture with a view in an indexable heap had reached 13 GB plus 3.3 GB in system memory. A texture no program has read yet reads zeros for one batch. Nothing frees memory from textures that stop being read yet.

Open work:

- **Account for the rest.** The title claims about 7 GiB of physical memory at startup. Much of the remaining process memory, a jump of several GiB during the prologue load, and several GiB of video memory outside textures have no known owner. About 0.9 GiB of resident memory held only zeros in one launch.
- **Share overlapping textures.** After the change above, about 1 GiB of texture memory still repeats ranges another texture covers. Textures with the same address and layout now share one image ([#478](https://github.com/brcly/TuxBox/pull/478), about 200 MiB in one run); partly overlapping ones don't.
- **Give games the console's budget.** A Series X leaves a game 13,312 MiB. `XMemGetWorkingSetStatistics` now reports one title ledger: the limit, the memory the provider handed the title, a high-water peak and live 64 KiB pages, with `XMemGetFreePageStatistics` agreeing. Remaining: count `XMemVirtualAlloc` reservations, decide whether provider VRAM counts, and confirm whether `XMemTransferMemory` should reduce the limit. Check what the game does with `GlobalMemoryStatusEx`. The title was not seen asking in earlier traced launches.
- **Overflow to disk.** A host whose only swap is compressed RAM has nowhere to spill. Creating Linux swap needs administrator rights, so TuxBox must not do it silently.
- **AMD.** None of the November 28 memory changes has run on an AMD card in the game ([#292](https://github.com/brcly/TuxBox/issues/292)).

## GPU faults and speed

- **Frames are GPU-bound now.** On December 1, ProjectScarlett's story intro ran at about 2 fps with the GPU 88% busy and the CPU 29%; the day before it was 0.2-1 fps with the GPU 9-20% busy. The CPU side was a descriptor table eviction that walked past ~10,000 tables still in use for every new table, under the lock every recording thread needs (about 4 s of every 5); a full heap now evicts until 1/16 of it is free. Lazy publication and once-per-frame checks, now defaults, cut publication from about 3 GB to 1.1 GB and the digest from about 1.2 s to 0.2 s per 5 s.
- **Where the GPU time goes is next.** A sample of running work spread it over many pipelines, none above about 9%. `TUXBOX_GPU_TIMING=1` ([#532](https://github.com/brcly/TuxBox/pull/532)) times each pipeline. Compare a translated program's cost with what it should be before changing the translation. On the CPU, `TUXBOX_SUBMIT_PROFILE=1` still shows about 1 s per 5 s gathering placed textures for each batch.
- **Xid 13.** Programs read the resource index map unchecked, so an index past it fetched a descriptor from anywhere; it now reads slot 0. That ended six of seven runs at the story-intro prestream on an RTX 4070 Ti SUPER and none of two after. Other device losses remain: GPU reads of placed textures TuxBox already destroyed on RDNA2-4 ([#603](https://github.com/brcly/TuxBox/issues/603)), and intermittent losses in mesh draws.
- **The title's own assert.** In two runs the intro stopped on the title's assert with its `INSTANCE_LIST` pool full (45,000 of 45,000). The cause isn't known; culling compute programs that still get stand-ins are one guess.

## Startup and shader compilation

A warm launch reached player selection in 69 s. Cold launches take many minutes, and it is too slow. The first launch, with nothing cached, matters most, and fixes should help any title.

- **Measure each stage.** A shader goes from console code to HLSL, DXC (DXIL), dxil-spirv in vkd3d-proton, then the driver. Compare time and memory per stage for a cold and a warm start.
- **Make DXC faster.** Try its settings, or our own build of it. Lifetime markers are now off for every shader. With the simpler branch and mesh code, 800 random ProjectScarlett programs compiled 1.26 times as fast offline: 3.9 times for `ms_6_6`, but only 1.05 times for `cs_6_6`, half of the total. A DXC that lists `-fnew-inlining-behavior` now gets it, which compiled 800 programs 1.31 times as fast. Splitting compute shaders into small functions made DXC about 3.4 times as fast on 12 large ones, but dxil-spirv could not convert the split shaders that otherwise built. No launch gain has been measured.
- **Benchmark a shorter route.** On Linux, translating straight to SPIR-V would drop DXC and dxil-spirv. Windows would keep DXIL. Compare both against the per-stage baseline before building either.
- **Measure speed in the checks.** A change that alters compile speed without changing coverage should show in `tuxbox.py check`, with outputs still verified.
- **Fewer empty stand-ins.** A large compile that passes its deadline gets an empty pipeline until it finishes, and dispatches recorded meanwhile are skipped. Lowering the number of large compiles with available memory went with hundreds more stand-ins in one cold launch; the cause was not isolated. That policy is now the default ([#236](https://github.com/brcly/TuxBox/pull/236)), so watch the stand-in count in cold launches; an explicit `TUXBOX_LARGE_COMPILES` turns it off.
- **Large compute shaders.** Single driver compiles took up to 158 s. Smaller or better structured translated code would help every stage.
- **Later:** translate the shaders seen in earlier launches on all cores before the game asks.

## Pipeline and driver caches

- The NVIDIA driver stopped updating its cache index once one file grew past about 5 GB, so every launch recompiled the same pipelines. TuxBox now limits the cache to 4 GiB. Check that long sessions stay warm, and find the real limit.
- A new translator version retranslates shaders on the next launch. Measure how much of that cost can be avoided.

## Audio start-up

ProjectScarlett's presenter shares a lock with its audio output. When audio start-up was slow, the game's own code left that lock held and froze presentation; TuxBox now patches that. The slow start came from a failing USB audio device on the host: while it was enabled, streams timed out and piled up.

- Find out why one failing device stalls streams on another output, and whether Wine can recover or report it.

## Frame pacing

At high frame rates ProjectScarlett shows pairs of frame time spikes between otherwise even frames. Capture them with `TUXBOX_FRAME_LOG` or `--mangohud` and find what runs at those moments.

## Shader translation

Compile time comes first (above), then unsupported shaders; a larger change with some risk is acceptable if it is verified. Preparation on November 28 found 165 unsupported programs among 19,023 it had requests for, of 25,889 in the shader pack ([refusals](SHADERS.md#projectscarlett-refusals)). Not every unsupported program is one a live run needs. In a launch on November 26, the causes that blocked the most pipelines were group sums in divergent control flow (43), lane reads inside non-uniform loops (24), waves that must be complete (15) and unrecognized mesh launch calculations (15).

- Many pipelines still get empty stand-ins because a stage can't be translated. Rank them with the [pipeline failure record](PROJECTSCARLETT.md#finding-why-pipelines-fail), by pipelines blocked rather than by refused requests. A refusal for a missing buffer stride is often a first attempt that a retry translates.
- Pixel programs whose quad exchanges sit after control flow used to be refused (`wave operation requires complete 32-lane compute waves`). Measured on the November 29 run: 20 pipelines, 22 distinct shaders, all pixel stage with 4-6 FI=1 DPP16 axis swaps. The straight-prefix proof still refuses those prefixes, because the pixels inside such a branch do not reach the exchange together. They now take a separate admission that lowers each exchange through the 4-lane per-quad form ([pipeline.rs](../tools/shader-compiler/src/hlsl/driver/pipeline.rs)), which reads the host quad with a 2-bit per-lane selector and needs no wave width. It admits only FI=1 exchanges with full row and bank masks, only when nothing else in the program reads another lane, and only behind a guard proven quad-uniform ([uniform_control_flow.rs](../tools/shader-compiler/src/hlsl/uniform_control_flow.rs)): an SCC branch a scalar instruction defined, an EXEC test, or a VCC compare of constants, scalar reads or a `v_readfirstlane_b32` broadcast. A VCC compare of lane-varying values, an indirect branch, a branch on an unset flag, a backedge into the exchange region, or `s_and_saveexec`/`v_cmpx`/other EXEC narrowing is refused with `quad exchange behind <guard>`. On the record of 20,295 requests this still recovers none: the four candidates that reach the guard check hold `v_cmp_ne_u32 vcc` of a DPP16 lane permute at 0x160 under `s_cbranch_vccnz` at 0x168, and the other twelve elect the first active lane (`v_readfirstlane_b32`). The `straight-pixel-quads` GPU control checks that a guarded swap stays refused. Helper-lane selection and the order of lanes that skip the branch still need a GPU check; until then this translation is not verified in a game and the pipelines it unblocks still need a reference comparison on an AMD and an NVIDIA card.
- Check each instruction against AMD's RDNA 2 instruction set reference, which is also published as XML with its developer tools. AMD's Radeon GPU Analyzer shows what a pattern compiles to; the offline Vulkan compiler in version 2.15 does not target the console's generation. Neither proves a translation correct: compare its output on the GPU with a reference.
- Group sums in divergent control flow need a proof, or a vote, that every lane of a wave takes the same path. The lockstep proof gives that for many programs; those it can't prove are still refused.
- dxil-spirv reports `Failed to remap` when a translation declares a binding its pipeline's root lacks. The console BVH bindings and heap-indexed compute samplers were the largest causes and now bind; the BVH errors were gone in a November 29 launch that stopped before the prologue, so not every walk pipeline was seen. About 33 errors remain per launch (`SRV 0:7`, `SRV 1:239`, `CBV 1:0` and others); they are probably from the vertex pipelines that fail to create, which is unconfirmed.
- The two-lanes-per-thread translation for 64-lane programs passes synthetic tests. Its output hasn't been verified in a game.

## Ray tracing

ProjectScarlett's ray traced effects (shadows, indirect light, reflections, screen probes) walk the console's own acceleration structures in their compute shaders. The translator emulates the node tests, and recognised walks become native ray queries on the host's structures ([#477](https://github.com/brcly/TuxBox/pull/477)). The other walks read a console-format copy of each scene, which the runtime doesn't write yet: it binds empty scenes, so every ray misses ([#382](https://github.com/brcly/TuxBox/issues/382)).

- Write the console-format structures. The static bottom-level structures the title streams in, their buffer and the wiring are in review ([#536](https://github.com/brcly/TuxBox/pull/536), [#586](https://github.com/brcly/TuxBox/pull/586), [#596](https://github.com/brcly/TuxBox/pull/596)); runs with them still end in intermittent device losses. The structures the title builds while it runs are next ([#623](https://github.com/brcly/TuxBox/pull/623)). The binding is `BvhHeap` in `runtime/d3d12/src/device/compute_scene.rs`. Say so in #382 before starting.

## AMD and NVIDIA

- The November 28 memory, ray tracing and fence wait changes haven't been run in a game on AMD, and RDNA2 runs have hung near world entry ([#232](https://github.com/brcly/TuxBox/issues/232)).
- Render heaps can be freed while the GPU still reads them, which has lost the device on AMD ([#323](https://github.com/brcly/TuxBox/issues/323)). Placed textures are read after TuxBox destroyed them on RDNA2 and RDNA4 ([#603](https://github.com/brcly/TuxBox/issues/603)).
- The December 1 defaults (read residency, lazy publication, once-per-frame checks) haven't run in a game on AMD.
- Shared code needs a run on both vendors. See [CONTRIBUTING](../CONTRIBUTING.md#amd-and-nvidia).

## GPU synchronisation

A queue held on a fence label is released after five seconds only when no recorded or running list will write the value. A rejected batch still drops everything its queue sends afterwards, so one refusal can stall the whole title. Look for `rejected a guest command-list batch` in the log. A list that binds a refused descriptor table now skips only the work that reads it ([#463](https://github.com/brcly/TuxBox/pull/463)). On November 29 ProjectScarlett stopped at its own breakpoint after about nine minutes with an unsignaled cross-queue barrier in its crash log; whether a held label caused it isn't known.

## Keeping the ground rules

- Linux comes first, and changes must keep Windows working.
- Don't patch Proton. If its behaviour must change, hook it while the game runs, or look for another route.
