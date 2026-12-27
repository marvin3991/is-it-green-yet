# Rust version (Windows)

English | [繁體中文](rust.zh-TW.md)

Back to the [README](../README.md).

The same Windows app, rewritten in Rust. It doesn't need the .NET Runtime and uses much less memory while it sits in the tray. Features, texts, keyboard shortcuts, settings, cache, and command-line output are the same as in the .NET version, so the [usage guide](usage.md), [command line](cli.md), [behavior, data locations, and error handling](behavior.md), and [authentication and permissions](authentication.md) all apply. This page only covers the differences.

On [Releases](https://github.com/marvin3991/is-it-green-yet/releases/latest), this version is `IsItGreenYet_rust.zip`; to download, compare the hash, and run it for the first time, follow [Download and install](../README.md#download-and-install) in the README. `v0.4.1` and earlier releases contain only the .NET version, so for those you [build](#build) the Rust version yourself.

## How much it saves

| Both versions in the tray at the same time | .NET version | Rust version |
|---|---|---|
| Memory, as shown in Task Manager | 51 MB | 16 MB |
| Memory, private bytes | 99 MB | 20 MB |
| CPU, share of one core | 0.9% | 0.3% |
| App executable | 152 MB (includes .NET); the one on Releases is about 3.5 MB but needs the .NET Desktop Runtime | 15.4 MB |

Memory is the median of 58 samples taken once a minute on 2026-12-24, 19:57–20:55; CPU is the average over the same time. Same Windows 11 computer, same account (about 80 repos and 700 runs), and both had their main window opened and closed again. The .NET version was built from `main` with .NET included; it had been running for about 20 hours, while the Rust version had just been started. After two hours of heavy use, a separate measurement of the Rust version showed 9 MB in Task Manager and 23 MB of private bytes. The .NET version up to 0.4.1 doesn't have the memory reduction that the measured build has (it starts with 0.5.0) and uses more once its window has been used.

The Rust version was also measured with 500 made-up runs: with the window open, about 18 MB in Task Manager and 20 MB of private bytes; in the tray, about 16 MB and 18 MB. The main window appeared after 0.3–0.7 seconds. To repeat it, run `pwsh -File tools/measure.ps1 -Runs 500` in the `rust` folder.

## Build

You only need this to build it yourself instead of downloading the zip. You need:

- [rustup](https://rustup.rs/). `rust/rust-toolchain.toml` sets the Rust version, which is installed automatically on the first build.
- Visual Studio 2022 or Build Tools with "Desktop development with C++" (linker, C compiler, and Windows SDK).

```powershell
git clone https://github.com/marvin3991/is-it-green-yet.git IsItGreenYet
cd IsItGreenYet\rust
cargo build --release --locked
```

The two executables are in `rust\target\release\`. Each is a single file and needs no other DLLs next to it:

| File | What it is | Size |
|---|---|---|
| `IsItGreenYet.exe` | The app | 15.4 MB |
| `IsItGreenYet-cli.exe` | The [command line](cli.md) | 1.7 MB |

## Switch from the .NET version

1. Right-click the tray icon and choose Exit.
2. Put the Rust `IsItGreenYet.exe` (from `IsItGreenYet_rust.zip`, or one you built) where the .NET exe was, replacing it; if you use the command line, replace `IsItGreenYet-cli.exe` the same way. Start at sign-in remembers the path, so it keeps working if the path stays the same.
3. Start it. Settings, muted repos, sign-in, and cache carry over.

Switching back works the same way. Both versions use the same data folder and the same single-instance name, so only one of them runs at a time.

To compare it side by side with the installed one first, build it with `preview`:

```powershell
cargo build --release --locked -p iigy-app --features preview --target-dir target/preview
```

The executable is `rust\target\preview\release\IsItGreenYet.exe`, so it doesn't overwrite the one you built above. Its main window has the title `IsItGreenYet (preview)`; the tray icon and notifications look the same as the normal ones. It has its own data folder (`%LOCALAPPDATA%\IsItGreenYet-preview`), credential name, and start-at-sign-in entry. It doesn't update the status that `IsItGreenYet-cli.exe` reads.

## Differences from the .NET version

| Item | Rust version |
|---|---|
| Files at run time | Extracts nothing to `%TEMP%\.net` |
| Drop-downs, menus, and tooltips in a window | Never extend past the window; when there isn't enough room, they flip, shift, or scroll |
| Latin letters | About 4% narrower, so a few texts wrap in a different place |
| Emoji | In color (single-color in the .NET version) |
| Mouse wheel | Follows the Windows scroll setting everywhere |
| Notifications | While the tray menu is open or you are moving or resizing a window, they wait until you finish |
| Proxy | Uses the Windows proxy settings, including automatic configuration scripts (PAC). The environment variables `HTTPS_PROXY`, `ALL_PROXY`, and `NO_PROXY` take precedence, but only HTTP proxies without a user name and password are supported, given as a host name or IPv4 address. Anything else (credentials, SOCKS, `https://`, IPv6, all of which work in the .NET version) is ignored and the Windows settings are used |
| Files next to the exe | Loads DLLs only from the Windows system folder and looks for `gh` only in `PATH`; files with matching names next to the exe are neither loaded nor run ([known limitation](known-limitations.md) 37 of the .NET version) |
| Screen readers | Links and menu items are announced as buttons (menu items you can check, as check boxes); items scrolled out of view can be read only after they are scrolled into view or get the focus |
| `error.log` | Has no stack traces |
| Out of memory | Waits and tries again, for up to 30 seconds at a time; if there still isn't enough, the app exits without showing a message or writing to `error.log` |

The detailed list with reasons is in [rust/ARCHITECTURE.md](../rust/ARCHITECTURE.md#刻意和-c-版不同的地方); differences in the UI logic are in [rust/crates/presenter/README.md](../rust/crates/presenter/README.md#刻意和-c-版不同的地方) (both Traditional Chinese only).

## Known limitations

- The executables aren't code-signed, so Windows may show a warning; see [No code signing](../README.md#no-code-signing) in the README.
- An exe you build yourself contains the folder paths of the build, including your Windows user name. The ones on Releases are built on GitHub's machines, and the release check stops if an exe contains any other user's folder.
- A few rare symbols, such as ㍿ and ㌔, are drawn as blank space.

## License

The app itself is under the MIT License. The third-party components in the exe are listed in [rust/THIRD-PARTY-NOTICES.md](../rust/THIRD-PARTY-NOTICES.md); the Settings page and `IsItGreenYet-cli.exe notices` show the same text.

The user interface is made with [Slint](https://slint.dev/), used under the Slint Royalty-free License 2.0:

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/v1.19.1/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev/)
