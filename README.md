# Atropos

> *Atropos* (Ἄτροπος) — the eldest of the three Fates. Clotho spins the thread of life, Lachesis
> measures it, and Atropos, "she who cannot be turned", cuts it.

Ends programs that stopped responding, and opens even when the PC is at its limit. One 42 KB
executable for Windows, no installer, no runtime, no settings file. Also runs on Linux.

<img src="docs/atropos.png" alt="The Atropos window: a list of tasks with CPU load and memory, one of them being closed, and the End now button" width="460">

## Install

| System | Download |
| --- | --- |
| **Windows** | [`atropos-windows.exe`](https://github.com/rA9-001/Atropos/releases/latest/download/atropos-windows.exe) |
| **Linux** | [`atropos-linux`](https://github.com/rA9-001/Atropos/releases/latest/download/atropos-linux), see [below](#linux) |

There is nothing to install: put the file wherever you want it to live, and run it. Pin it to the
taskbar, so that it is close when you need it. To remove it, delete the file: it writes nothing to
disk or to the registry.

On Windows, Atropos always runs as administrator, so that it can end services and the programs of
other users too. Windows asks for your permission at every start.

SmartScreen warns about the download because the binary is not code-signed — *More info → Run
anyway*, or build it yourself.

## Use

Select a task, press **End task**, and watch its thread get shorter.

| | |
| --- | --- |
| Click a column | Sort by name, CPU or memory |
| `↑` `↓` `Page` `Home` `End` | Move the selection |
| A letter | Jump to the next task that starts with it |
| `Del` | The same as the button |

Programs with a window come first, everything in the background below the line. A program and the
processes it started of itself are one task: a browser with thirty processes is one line, and
ends as one.

The list keeps its order while the mouse is over it, so that nothing moves under a click.

## What happens when you end a task

1. **Closing.** Atropos asks the program to close, as its own X would, and gives it three seconds.
   Press **End now** to skip the wait. A program that hangs or has no window is not asked.
2. **Ending.** Whatever is still there is ended by force, the first process first, so that it
   cannot restart the others. The list shows how many are left. Unsaved work is lost.
3. **Ended.** Only shown once Windows no longer lists any of the processes.

Processes that Windows cannot run without are never ended. If you end the desktop
(`explorer.exe`), Atropos brings it back.

## What it costs

Measured on Windows 11 with an i9-10850K and about 300 processes:

| | |
| --- | --- |
| Until the window answers | 0.05 s |
| The same with every core at 100 % | 0.3 s |
| CPU while visible | 1 to 2 % of one core |
| CPU while minimised | 0 — not a single cycle |
| Memory (private) | 3.3 MB |

"Every core at 100 %" means 40 threads computing without a pause on 20 logical cores. The time
counts from when Atropos starts, which is after you answered Windows' question.

How it gets there:

- **It goes first.** Atropos runs at high priority, in front of whatever keeps the PC busy, and its
  window stays on top of the others.
- **It never waits for others.** It reads window titles from Windows, not from the programs, so
  one that hangs cannot hold it up.
- **It asks the kernel once.** A single call returns every process, with CPU time and memory. No
  process is opened until you end it.
- **It has its memory from the start.** All tables have a fixed size.
- **It carries nothing.** No UI framework, no Rust standard library, no C runtime; only DLLs that
  ship with Windows.

## Limitations

- Helper programs with another file name are tasks of their own.
- There are no icons, because reading them from disk takes longest when the PC is busy.
- Screen readers cannot read the list.
- Beyond 4096 processes, the rest is not listed.

## Linux

```
chmod +x atropos-linux && ./atropos-linux
```

The same window over X11, which also works on Wayland desktops through XWayland. Programs are
asked with `SIGTERM` and ended with `SIGKILL`. There is one list for all, whether they have a
window or not. Linux does not ask for administrator rights by itself; start Atropos with `sudo` to
end the programs of other users.

## Building

```
cargo build --release
```

On Windows this needs the Visual Studio **Desktop development with C++** workload.

## License

MIT. See [LICENSE](LICENSE).
