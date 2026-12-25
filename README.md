# Hestia

> *Hestia* (Ἑστία) — the Greek goddess of the hearth. The quietest of the Olympians: she never
> left home, took part in no quarrel, and simply kept watch over the fire.

CPU, GPU and memory load, with the temperature of each processor, live, in one tiny window. One
51 KB executable for Windows, no installer, no runtime. Also runs on Linux.

<img src="docs/hestia.png" alt="The Hestia window: one row each for CPU, GPU and RAM, with load and temperature" width="244">

## Install

[Download `hestia.exe`](https://github.com/rA9-001/Hestia/releases/latest), put it wherever you
want it to live, and run it. To remove it, quit it and delete the file. Hestia writes no files;
only if you change its looks, it remembers them in the registry under `HKCU\Software\Hestia`.

SmartScreen warns about the download because the binary is not code-signed — *More info → Run
anyway*, or build it yourself.

## Use

| | |
| --- | --- |
| Drag | Move the window |
| Double-click | Hide it; Hestia stays in the tray |
| Click the tray icon | Show or hide the window |
| Hover over the tray icon | Current values as a tooltip |
| Right-click either one | *Hide*, *Always on top*, looks, *Quit* |

The memory bar turns red from 90 %, a temperature from 85 °C.

## Looks

<img src="docs/themes.png" alt="The seven themes, Pixel in two colours" width="688">

| Theme | |
| --- | --- |
| *Ember* | Bars on a solid background, the default |
| *Glass* | See-through, with a bright edge |
| *Floating* | Outlined numbers without a window around them |
| *History* | The last minute as curves |
| *Pixel* | Blocky digits and bars, as in an arcade game |
| *Digital* | A seven-segment display, unlit segments included |
| *Terminal* | Frame and dotted curves, as in [Ratatui](https://ratatui.rs) programs |

All of them can be changed in the right-click menu:

- **Accent colour** and **Background** — a few that go together, or any other through *Custom...*
- **Background opacity** — from solid to none at all. The more you see through, the stronger the
  outline around the text, so that it stays readable on anything.
- **Size** — 80 % to 150 %, on top of the display's own scaling.

## CPU temperature

Windows hands out the GPU's temperature to every program, but the CPU's only to a kernel driver.
So Hestia starts without it, and without administrator rights. A shield takes its place in the
top right corner:

1. Click the shield. Hestia restarts as administrator and shows the temperature until you quit.
2. If the [PawnIO](https://pawnio.eu) driver is missing, Hestia asks first and then has Windows'
   own package manager, winget, install it.

PawnIO is a signed open-source driver that FanControl and LibreHardwareMonitor use as well. It
only admits administrators and only runs modules signed by its author. The
[module](res/pawnio) inside Hestia can read from the CPU but not write to it. To remove the
driver again, uninstall PawnIO in the Windows settings.

This works on Intel CPUs. On others and in virtual machines there is no shield, and the
temperature shows `-`.

## What it costs

Measured on Windows 11 with an i9-10850K and an RTX 3070:

| | Window visible | Hidden in the tray |
| --- | --- | --- |
| CPU | 0.12 to 0.16 % of one core, depending on the theme | 0 — not a single cycle |
| Memory, as in Task Manager | 0.25 MB | 0.25 MB |
| Memory, reserved in total | 1.2 MB | 1.2 MB |
| Threads | 1 | 1 |

Running as administrator costs the same.

How it gets there:

- **It sleeps.** One reading a second while the window is visible, none while it is hidden or the
  display is off. The timer is coalesced, so Windows can bundle the wake-up with others.
- **It asks the kernel directly.** GPU load and temperature come from the same graphics kernel
  calls Task Manager uses, for any vendor. No WMI, no `nvidia-smi`, no background service.
- **It asks for little.** CPU and memory load come from a single call. Querying one GPU engine can
  take half a millisecond, so only the 3D engine is read every second. The others (compute, copy,
  video) take turns, those in use far more often than those that never ran.
- **It draws little.** Plain GDI, and only the rows that changed. Transparency and curves are
  computed for one row at a time, in a single buffer the size of that row.
- **It cleans up.** Libraries needed only for a moment are unloaded again, start-up memory is
  handed back, and other programs' overlay hooks are kept out of the process.
- **It carries nothing.** No UI framework, no Rust standard library, no C runtime; only DLLs
  that ship with Windows. It also asks Windows to run it in efficiency mode.

## Limitations

- With several GPUs, Hestia shows the one with the most dedicated memory.
- The window always starts in the bottom right corner, since no position is saved.

## Linux

The same window over X11, in the default theme only, which also works on Wayland desktops through
XWayland. The CPU temperature needs no shield there. There is no tray icon; minimise the window
instead, and it stops measuring. GPU values need an NVIDIA card with the proprietary driver or an
AMD card with `amdgpu`; others show `-`. NVIDIA's own library adds about 20 MB of memory; without
it Hestia needs under 1 MB.

## Building

```
cargo build --release
```

On Windows this needs the Visual Studio **Desktop development with C++** workload.

## License

MIT. See [LICENSE](LICENSE). The PawnIO module in [res/pawnio](res/pawnio) is LGPL 2.1 or later.
