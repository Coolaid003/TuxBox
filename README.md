<p align="center">
  <img src="docs/assets/tuxbox-banner.svg" alt="TuxBox — Xbox Series compatibility for Linux and Windows" width="100%">
</p>

<p align="center">
  <a href="docs/USAGE.md">Getting started</a> ·
  <a href="docs/PROGRESS.md">Progress</a> ·
  <a href="docs/ARCHITECTURE.md">Architecture</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

TuxBox is an experimental compatibility layer that aims to run Xbox Series X|S games on PCs. It runs on Linux through Proton and natively on Windows, with AMD and NVIDIA graphics cards. Games are furthest along on Linux; on Windows most of the built-in checks pass, and games have not been tested there yet.

## `01 / how it works`

An Xbox Series game mostly calls the same APIs a Windows game does. Windows handles those itself, and Valve's Proton provides them on Linux. TuxBox supplies the part that is specific to the console:

- **Graphics:** the Xbox version of Direct3D 12, plus ray tracing and texture layouts.
- **Shaders:** a translator that turns the console's GPU code into shaders a PC graphics card can run.
- **Other libraries:** the memory, input, storage and audio calls a game actually uses.

We measure progress by what works in real games, not by how many functions exist. [Architecture](docs/ARCHITECTURE.md) · [Library coverage](docs/LIBRARIES.md)

## `02 / status`

TuxBox is early. No retail game is playable yet.

| Title | Where it gets to on Linux | Where it gets to on Windows |
| --- | --- | --- |
| **Lanes**, our own test game | Fully playable | Untested |
| **The Matrix Awakens** | Menu, the opening of the chase, and a free-roam city test, with visual faults and crashes | Untested |
| **GTA VI** | Reaches the opening world and plays into the story intro, with texture faults. Frames start at about 45–60 ms and slow to about half a second in the intro; runs end within minutes on the game's own assert or a GPU fault | Untested |

You supply your own games and system files. [Progress](docs/PROGRESS.md) · [Test results](docs/RESULTS.md)

### Platforms and graphics cards

| | Linux (Proton) | Windows 11 (native) |
| --- | --- | --- |
| **NVIDIA** | GTA VI reaches its world on an RTX 4070 Ti SUPER and an RTX 3080 Ti, and contributors run it there on an RTX 5090; the built-in checks pass on all three | 73 of 76 built-in checks pass on an RTX 4060 Laptop; 4K presentation and a ray-tracing self-test fail; games untested |
| **AMD** | Built-in checks pass on the RX 6600, 6700 XT, 6900 XT, 6950 XT and 9060 XT and the Radeon 890M; contributors have run GTA VI into its world on an RX 6900 XT, RX 9070 and RX 9070 XT | Untested |
| **Intel** | Untested | 71 of 76 built-in checks pass on Intel UHD Graphics; 4K presentation and three ray-tracing self-tests fail; games untested |

The built-in checks are the [homebrew fixtures and shader translator checks](CONTRIBUTING.md#test-what-your-change-touches): each runs test programs on the card and compares every result with a reference. [Recorded results](docs/RESULTS.md)

[![Library and RDNA 2 instruction coverage](docs/progress.svg)](docs/progress.svg)

<p align="center">
  <img src="evidence/matrix-awakens/city-free-roam.jpg" alt="The Matrix Awakens city free-roam running through TuxBox" width="72%">
  <br><sub>The Matrix Awakens on TuxBox. Rendering faults and crashes remain.</sub>
</p>

## `03 / try lanes`

Install the [build tools](examples/lanes/README.md#build-requirements), then run from the project folder:

```sh
python -m pip install -r requirements.txt
python build.py lanes
python tuxbox.py run --app-id Lanes build/lanes
```

Press Left or Right to change lanes, or Space to take a turn in your current lane. R restarts and Escape quits.

## `04 / documentation`

- [Running games](docs/USAGE.md): shader preparation, logs, performance capture and offline launches
- [Launch options and environment variables](docs/ENVIRONMENT.md): settings and their defaults
- Game setup: [The Matrix Awakens](docs/MATRIX_AWAKENS.md) · [GTA VI](docs/PROJECTSCARLETT.md)
- [Shader coverage](docs/SHADERS.md) · [every RDNA 2 instruction](docs/INSTRUCTIONS.md)
- [Shader harness](docs/SHADER_HARNESS.md): test a translator change over recorded shaders and on each card
- [Where to improve](docs/FOCUS.md): open areas for contributors
- [Roadmap](docs/ROADMAP.md): the plan for shader translation and the project audit, as tasks to take
- [Source layout](docs/SOURCE_LAYOUT.md)
- [Credits](docs/REFERENCES.md)

## `05 / contributing`

Every change must pass the checks relevant to it, on a real GPU where it affects one. [How to contribute](CONTRIBUTING.md#test-what-your-change-touches)

## `06 / license`

Copyright © 2026 TuxBox contributors. TuxBox is licensed under the [Apache License 2.0](LICENSE). Third-party materials retain their own terms. [Third-party notices](docs/REFERENCES.md#shader-compiler-attribution) · BCPack decoding is based on [bcpack-rs](https://github.com/Ahmet-Dedeler/bcpack-rs) by Ahmet Dedeler and Microsoft's [silicon-rans](https://github.com/microsoft/silicon-rans). [Storage codec notices](docs/REFERENCES.md#storage-codec-attribution)
