# Running games

Options for `python tuxbox.py run`. `python tuxbox.py run --help` lists all of them.

## Shader preparation

On Linux, the launcher prepares shaders before opening Frosty, from a profile of its game files. ProjectScarlett records the shaders the game requests. After an update that changes the shader translator or the provider, the next launch prepares the recorded requests and pipelines first, which is much faster than translating them during play; other launches translate new shaders as the game asks.

The launcher shows compilation progress and reuses the cache on later runs. After a TuxBox update, shaders that translate to the same source reuse their compiled output. While ProjectScarlett runs, a small panel over the game shows shader and pipeline progress. Pass `--prepare-only` to prepare the cache without opening the game, or `--no-shader-prep` to skip preparation for one launch. Place either option before the game path.

On Linux, each prefix keeps its GPU caches in its `shadercache` folder: vkd3d-proton's pipeline cache and, on NVIDIA, the driver cache. TuxBox asks the NVIDIA driver not to trim its cache, with a 4 GiB limit. A larger cache file stopped being indexed, so every launch compiled the same pipelines again. A launch reports a cache file that has outgrown its index and leaves the file in place. [Environment variables](ENVIRONMENT.md) lists these and the other settings.

A compute program whose optimised compile takes over a minute, which a busy machine causes too, is compiled without optimisation instead. That form runs, but it can take vkd3d-proton and the driver minutes to turn into a pipeline. After preparing the recorded shaders, `--prepare-only` gives each such program a longer optimised compile and replaces the unoptimised one, including those from earlier versions. The progress line shows how many there are and the time left. An interrupted preparation continues with the rest next time. A program that is still too slow is tried again only with a higher limit. [Limits](ENVIRONMENT.md#behaviour)

## Project Scarlett graphics trials

On Linux, put `--graphics-menu` before the game path to choose the packaged settings or experimental Series S mode. Use `--graphics-profile series-s` to select it from a script. Series S mode runs without network access, as `--offline` does, in a separate copy of the Wine prefix at `<prefix>-series-s`. The copy is kept between launches, because the Series S settings compile a pipeline set of their own and rebuilding it on every launch costs minutes. Delete `<prefix>-series-s` to start from a fresh copy, for example after changing the runtime in the prefix by hand.

The Series S trial reached the title's intro at 30-35 fps on an RX 7600, but then hit the same placement readback stall and title watchdog as the packaged settings. Treat both profiles as experimental until that stall is fixed.

## Host profile

TuxBox chooses shader translations and fallbacks by what the graphics driver can do, not by who made the card. The provider logs the profile it found when it first imports game memory:

```text
host profile: adapter=10de:2705 wave=32-32 section-import=aliased descriptor-bytes=32/32 mesh=yes rays=yes cbv-offset=exact
```

| Field | Meaning |
| --- | --- |
| `wave` | The fewest and most lanes a shader wave can have |
| `section-import` | Whether the GPU reads the game's own memory after importing it: `aliased`, `substituted` (the driver reported success but the GPU read something else), `refused` or `unknown` |
| `descriptor-bytes` | Descriptor sizes for views and samplers |
| `mesh` | Whether the card runs mesh shaders: `yes` or `none`. Without them, mesh dispatch signatures are refused with `E_NOTIMPL` |
| `rays` | Whether the card traces rays: `yes` or `none`. Without it, ray dispatch signatures are refused with `E_NOTIMPL` |
| `cbv-offset` | Where the GPU reads a table's constant buffer from when a game placed it at a 16-byte offset: `exact`, `rounded` (an earlier address) or `unknown` (not measured: native Windows isn't asked). It is measured through the D3D12 implementation in use, so the launcher's constant-buffer layer turns `rounded` into `exact`. Only reported |

`TUXBOX_HOST_PROFILE` replaces what the driver reports, so one machine can try a path meant for another. For example, `wave=32` makes a 64-lane card take the 32-lane translations. Settings are separated by `;`, and one unusable setting rejects them all. Overridden values are marked `(set)` in the log. Forcing `section-import=substituted` takes the [memory copy](#memory-copy) on a card that doesn't need it. `mesh=none` and `rays=none` take a capability away; an override can't add one the driver lacks. `cpu-view-heap=1048576` refuses any CPU-only view heap above that many descriptors, as some drivers do without saying so, so a large guest heap is kept in several smaller CPU heaps. `cbv-offset=exact` or `cbv-offset=rounded` replaces the measured offset. An override cannot reproduce another driver's own behaviour.

### Memory copy

A game's memory manager (XMem) backs its physical pages with private memory, which the GPU reads directly after import, on Mesa's RADV driver for Linux too. For other game memory on a host that doesn't import it correctly, where the profile shows `substituted` or `refused`, TuxBox imports a private copy of those pages instead and copies the CPU's changes into it before each submission. Hosts that report `aliased` never take this path.

The copy has known limits:

- **GPU writes stay in the copy.** The CPU, and other GPU addresses of the same pages, don't see them.
- **It costs time.** Changed memory is found and copied before every submission.
- **Retail titles aren't proven** on this path.

## Performance overlay

Add `--overlay` before the game path to draw TuxBox's own panel over the game. It works through TuxBox's graphics provider, so it needs no other software.

| Shows | Notes |
| --- | --- |
| Frame rate, 1% low, frame times and their graph | Measured between presented frames. The panel freezes when the game stops presenting. |
| Processor use, the whole system and the game | |
| Graphics card load, temperature, clock and power | From NVIDIA's management library, or the Linux kernel's sensor files. AMD and Intel cards on Windows show `-`. |
| Game memory, system memory, swap and video memory | |
| Shaders being translated, pipelines being built and empty stand-ins | |

```sh
python tuxbox.py run --overlay --app-id Lanes build/lanes
```

`TUXBOX_OVERLAY_POS` sets the corner (top left by default), and `TUXBOX_FRAME_LOG` writes every frame time to a CSV file, with where each frame's time went; `python tools/frame_report.py` ranks the slow stretches of a run and their causes. [Environment variables](ENVIRONMENT.md) has both. The overlay's own cost and its behaviour on Windows haven't been measured.

## Game logs

`tuxbox.py run` shows game output in the terminal as it arrives. It saves no copy unless you pass `--log-file` before the game path. Each run appends to that file.

```sh
python tuxbox.py run --log-file build/lanes.log --app-id Lanes build/lanes
```

On Linux, add `--mangohud` before the game path to see FPS, frame times and hardware load while playing. TuxBox saves a CSV of presented frames and a `summary.json` with average FPS and median, p95 and p99 frame times in a capture folder beside the log file. Without `--log-file`, the folder goes in `~/.local/state/project-tuxbox/logs/` (or under `XDG_STATE_HOME`). The Frosty launcher enables this automatically when MangoHud is installed.

On Linux, add `--offline` before the game path to launch without network access. The game runs in a new network namespace, so its crash handler cannot upload reports. ProjectScarlett's handler sends minidumps to an online crash service, so TuxBox always launches it this way. Offline launches need unprivileged user namespaces.

```sh
python tuxbox.py run --offline /path/to/game
```

Run `python tuxbox.py inspect /path/to/game` to see the executable TuxBox will launch and what it found in the package’s `.bin` files. For Frosty, its shipping symbols can also turn addresses from the log into function names: subtract the module's load address from a logged address and pass the result to `--rva`, once per address. Gaps and overlapping ranges are reported explicitly.

```sh
python tuxbox.py inspect "$MOUNT/Symbols/Frosty-XSX-Shipping-Symbols.bin" --rva 0x5759ce0
```
