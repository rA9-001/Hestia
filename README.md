# Hestia

> *Hestia* (Ἑστία) — the Greek goddess of the hearth. The quietest of the Olympians: she never
> left home, took part in no quarrel, and simply kept watch over the fire.

Memory, GPU and temperature, live, in one tiny window. One 25 KB executable for Windows, no
installer, no runtime, no settings file. Also runs on Linux.

<img src="docs/hestia.png" alt="The Hestia window showing RAM, GPU and temperature as three bars" width="312">

## Install

[Download `hestia.exe`](https://github.com/rA9-001/Hestia/releases/latest), put it wherever you
want it to live, and run it. To remove it, quit it and delete the file: it writes nothing to
disk or to the registry.

SmartScreen warns about the download because the binary is not code-signed — *More info → Run
anyway*, or build it yourself.

## Use

| | |
| --- | --- |
| Drag | Move the window |
| Double-click | Hide it; Hestia stays in the tray |
| Click the tray icon | Show or hide the window |
| Hover over the tray icon | Current values as a tooltip |
| Right-click either one | *Hide*, *Always on top*, *Quit* |

A bar turns red from 90 % memory or 85 °C.

## What it costs

Measured on Windows 11 with an i9-10850K and an RTX 3070:

| | Window visible | Hidden in the tray |
| --- | --- | --- |
| CPU | 0.18 % of one core | 0 — not a single cycle |
| Memory (private) | 2.5 MB | 2.5 MB |
| Threads | 1 | 1 |

How it gets there:

- **It sleeps.** One reading a second while the window is visible, none while it is hidden. The
  timer is coalesced, so Windows can bundle the wake-up with others.
- **It asks the kernel directly.** GPU load and temperature come from the same graphics kernel
  calls Task Manager uses, for any vendor. No WMI, no `nvidia-smi`, no driver, no admin rights.
- **It asks for little.** Querying one GPU engine can take a millisecond. The 3D engine is read
  every second, the others (compute, copy, video) in turns over four seconds.
- **It draws little.** Plain GDI, and only the rows whose value changed.
- **It carries nothing.** No UI framework, no Rust standard library, no C runtime; only DLLs
  that ship with Windows. It also asks Windows to run it in efficiency mode.

## Limitations

- The temperature is the GPU's. Windows only gives out the CPU's through a kernel driver, which
  would be the opposite of lightweight.
- With several GPUs, Hestia shows the one with the most dedicated memory.
- The window always starts in the bottom right corner, since no position is saved.

## Linux

The same window over X11, which also works on Wayland desktops through XWayland. There is no
tray icon; minimise the window instead, and it stops measuring. GPU values need an NVIDIA card
with the proprietary driver or an AMD card with `amdgpu`; others show `-`. NVIDIA's own library adds
about 20 MB of memory there; without it Hestia needs under 1 MB.

## Building

```
cargo build --release
```

On Windows this needs the Visual Studio **Desktop development with C++** workload.

## License

MIT. See [LICENSE](LICENSE).
