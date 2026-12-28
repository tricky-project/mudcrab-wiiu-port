# Mudcrab Wii U Port

An unofficial homebrew port that runs Skyrim Special Edition's opening on the Wii U (Aroma).
It is built from **your own copy of the game**: this repository has only code. There are no game
files in it, and none come with the installer. Everything is made on your PC from the game you own.

This project is not affiliated with or endorsed by Bethesda Softworks, ZeniMax Media or Nintendo.

## Playing it

Download `MudcrabWiiUPortSetup-1.0.exe` from the [Releases](../../releases) page and run it.
You need:

- Windows 10 or 11
- Skyrim Special Edition installed (tested with 1.5.97 and 1.6)
- A Wii U running Aroma, and an SD card

The installer finds your game, builds the Wii U version from it (this takes a while) and copies it
to your SD card. Windows may say "Windows protected your PC" because the installer isn't signed:
choose **More info**, then **Run anyway**.

## What's in here

| Folder | What it is |
| --- | --- |
| `runtime` | The Wii U app (C, devkitPro/wut, GX2). Shaders in `runtime/shaders`, compiled to `runtime/data` with CafeGLSL. |
| `packer` | `wiiu-pack` (Rust): turns Mudcrab's converted game data into the Wii U pack. `packer/quests` holds the quest scripts. |
| `installer` | The Windows setup (Rust, eframe), which carries the converter, the packer and the Wii U app. |

## Building from source

You need:

- [Rust](https://rustup.rs) (stable)
- [devkitPro](https://devkitpro.org/wiki/Getting_Started) with devkitPPC and wut (`wiiu-dev`)
- [ffmpeg](https://ffmpeg.org) on your PATH (the packer uses it for sound, music and voices)
- [Mudcrab](https://github.com/Mudcrab-Team/mudcrab), which provides the converter and the data
  layout the packer reads. Clone it into a folder called `mudcrab` at the top of this repository:

  ```
  git clone https://github.com/Mudcrab-Team/mudcrab.git mudcrab
  cd mudcrab
  git checkout 805777d737a1e677d388fa19b31c9b2ed63f704e
  ```

  That is the exact commit this release was built against, unchanged.

Then, from PowerShell at the top of the repository:

```
powershell -ExecutionPolicy Bypass -File .\installer\build-installer.ps1
```

This builds the converter, the packer and the Wii U app, and writes
`installer\dist\MudcrabWiiUPortSetup-<version>.exe`.

To build only the Wii U app, from devkitPro's MSYS2 shell:

```
cd runtime
make
```

## Licence

GPL-3.0-or-later (see `LICENSE`), the same as Mudcrab, on which this is built.

## Credits

- [Mudcrab](https://github.com/Mudcrab-Team/mudcrab) by the Mudcrab Team: the converter and the
  data formats this port builds on.
- [devkitPro](https://devkitpro.org) and [wut](https://github.com/devkitPro/wut): the Wii U toolchain.
- [CafeGLSL](https://github.com/Exzap/CafeGLSL): the GLSL to GX2 shader compiler.
- DejaVu Serif (Bitstream Vera licence): the in-game text font.
