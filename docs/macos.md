# macOS version

English | [繁體中文](macos.zh-TW.md)

Back to the [README](../README.md).

A menu bar icon plus a window, with the same features as the Windows version: the same monitoring engine, filters, notifications, re-run and cancel, and both languages. [Usage](usage.md), [Behavior](behavior.md), and [Authentication and permissions](authentication.md) all apply; this page covers only what's different.

## Requirements and building

- A Mac with Apple Silicon, macOS 14 or later. It has only actually been run on macOS 27.3.
- There's no release download yet, so you build it yourself. You need the [.NET SDK 10](https://dotnet.microsoft.com/download/dotnet/10.0) (`10.0.401` or later):

```bash
git clone https://github.com/marvin3991/is-it-green-yet.git
cd is-it-green-yet
tools/build-macos-app.sh
```

This creates `dist/IsItGreenYet.app` (about 105 MB, with .NET included). Drag it to your Applications folder to use it. It signs in with the gh CLI by default, so having run `gh auth login` is enough.

The app is only ad-hoc signed, with no Apple Developer ID signature and no notarization. It opens directly on the Mac that built it, but Gatekeeper blocks it on other Macs, so it's only suitable for your own use.

## What's different from the Windows version

| Item | macOS version |
|---|---|
| Icon | In the menu bar at the top of the screen. Click it to open a menu whose first line shows how many runs are in progress and failed; a connection problem adds a "!" at the bottom right of the icon |
| Dock | The app appears in the Dock and in `⌘Tab` only while a window is open; after you close them all, only the menu bar icon is left |
| Appearance | Follows the system's light and dark appearance and uses the system font |
| Notifications | At the top right of the main display |
| Shortcuts | `⌘R` refresh now, `⌘F` search, `⌘,` Settings, `⌘W` close the window, `⌘Q` quit |
| PAT | Stored in the login keychain (service name `IsItGreenYet:github.com`) |
| Starting automatically | "Open at login" in Settings writes `~/Library/LaunchAgents/com.marvin3991.isitgreenyet.plist` and takes effect at the next login |
| Data location | `~/Library/Application Support/IsItGreenYet` |
| Finding gh | `PATH` first, then `/opt/homebrew/bin`, `/usr/local/bin`, `/opt/local/bin`, and `~/.local/bin`: apps started from Finder can't see your terminal's `PATH` |

## Known limitations

- There's no Intel version and no release download. New-version notifications still appear, but releases only contain Windows files, so rebuild the macOS version instead.
- The command line (`IsItGreenYet-cli`) isn't packaged. If you build it yourself, `status --json` can read the status; `--refresh` works only on Windows and returns `app_not_running` on macOS.
- If you sign in with a PAT, macOS may ask again whether IsItGreenYet can read the keychain after every rebuild: with ad-hoc signing, each build counts as a different app. If you choose Deny, the app only says you're not signed in; choose Check again to be asked once more.
- If you turn off automatic start in System Settings > General > Login Items, Settings in the app still shows it as checked.
- Clicking a notification makes IsItGreenYet the active app; it doesn't take the focus when it appears.

## Uninstall

1. In Settings, uncheck "Open at login" and save, or delete the plist listed above.
2. Choose "Quit" from the menu bar icon's menu.
3. If you used a PAT, delete `IsItGreenYet:github.com` in Keychain Access.
4. Delete `~/Library/Application Support/IsItGreenYet` and `IsItGreenYet.app`.
