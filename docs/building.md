# Building from source

English | [繁體中文](building.zh-TW.md)

Back to the [README](../README.md).

## Build

Requirements: .NET SDK 10 (`global.json` requires `10.0.401` or later and allows newer feature bands) and PowerShell 7. Developed and tested on Windows 11 (x64).

```powershell
git clone https://github.com/marvin3991/is-it-green-yet.git IsItGreenYet
cd IsItGreenYet
pwsh -File tools/publish.ps1
```

The script first runs the full unit test suite and produces no output if any test fails; it then regenerates the icon, and finally writes two win-x64 single-file executables to `dist\` in one go:

## The two executables

| File | What it is | Size | Requirements |
|---|---|---|---|
| `IsItGreenYet.exe` | App | 3,699,200 bytes (about 3.53 MiB) | The [.NET 10 Desktop Runtime](https://dotnet.microsoft.com/download/dotnet/10.0) must be installed |
| `IsItGreenYet-cli.exe` | [Command line](cli.md) | 3,392,012 bytes (about 3.23 MiB) | The .NET 10 Runtime must be installed (installing the .NET 10 Desktop Runtime covers this: the Desktop Runtime installer includes the .NET Runtime) |

The sizes are from one build of version `0.5.0` (MiB = 1024² bytes) and change from build to build. Both are framework-dependent and don't include the .NET runtime; releases have no self-contained builds, which differs from the specs (see [Deviations from the design specs](spec-deviations.md) (Traditional Chinese)). For your own use, you can [build self-contained executables](#self-contained-build-for-your-own-use). For the command that installs the runtime and the message you get when it's missing, see [System requirements](../README.md#system-requirements) in the README. `dist\` contains only these two files. The command line's `status --json` only reads the status written by the app, and the command line never calls the GitHub API itself, so `status --json` has to be used with the app running (see [Command line](cli.md)).

## Self-contained build (for your own use)

If you don't want to install the .NET runtime, you can bundle it into the exes:

```powershell
pwsh -File tools/publish.ps1 -SelfContained
```

- The file names stay the same; the sizes become about 152 MiB (app) and 73 MiB (command line). Memory use while running is about the same as the regular build.
- At startup the app also extracts WPF's native DLLs: about 10 MiB per build in total, in the same place as `e_sqlite3.dll` in the [next section](#running-the-executables). Old ones aren't cleaned up automatically.
- .NET security updates don't reach an exe that's already built: update the .NET SDK, build again, and replace the exe.
- For your own use only; don't distribute it. The exes then contain the .NET and WPF runtimes, which [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) doesn't cover.
- The app's new-version notification refers to the regular build on the Releases page, which needs the runtime.
- It has only been run on a computer with .NET installed, where the app didn't load the installed runtime; it hasn't been tried on a computer without .NET.

## Running the executables

- Single file, no installer, and the app itself writes nothing to Program Files: once the runtime is installed, copy the exe to a folder and run it. Don't put it in a folder that other people or your browser can write to (such as Downloads): a DLL or `gh.exe` with a matching name next to the exe gets loaded ([Known limitations](known-limitations.md), item 37). The app writes its own data only to `%LOCALAPPDATA%\IsItGreenYet`, the Start with Windows value under HKCU, and Windows Credential Manager (when using a PAT), so by design the exe itself doesn't need administrator rights (running with standard rights hasn't been tested); installing the runtime may need them (see [System requirements](../README.md#system-requirements) in the README).
- The required native DLL (SQLite's `e_sqlite3.dll`) is bundled into the exe and is extracted at startup to `%TEMP%\.net\<executable name>\<hash>\`. Each new version adds another hash subfolder, and old ones aren't cleaned up automatically; while the app isn't running, you can delete the old folders under `%TEMP%\.net\IsItGreenYet*\` by hand.
- Keep the executable in a fixed location: Windows 11 remembers a tray icon's pinned position by the executable's path (according to third-party documentation; not officially confirmed).
- When the tray icon first appears, it's in Windows 11's hidden icons area; whether to pin it to the taskbar is up to you. Its name under Settings > Personalization > Taskbar > Other system tray icons is `IsItGreenYet`.
- The executables aren't code-signed; see the next section.

## No code signing

The published exes aren't code-signed. SmartScreen's reputation looks at the file hash and the certificate, and without signing each new version starts from zero ([Microsoft documentation](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)), so every version may show a warning. Users should go in this order; the commands are in the [README](../README.md#no-code-signing):

1. Download only from this project's Releases.
2. If Edge holds back the download, check the address, then choose to keep the file in the download list (the exact button text hasn't been verified); if Edge says outright that the file is harmful, don't keep it.
3. Compare the hash of the zip. This only guards against a damaged download, not a swapped file.
4. Extract it into a folder of your own; don't leave it in Downloads.
5. Double-click `IsItGreenYet.exe`; run `IsItGreenYet-cli.exe` from PowerShell.
6. Press "Run anyway" only if the screen says it's an unrecognized app from an unknown publisher.
7. On a red block, or if Microsoft Defender quarantines the file, stop and open an issue.

A computer with [Smart App Control](https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview) on may not be able to run the exes at all (not tested), and company policies may block them too. The docs don't teach turning off SmartScreen, wildcard `Unblock-File`, or working around company policies. The SmartScreen screens were seen in step 4 of the [release process](#release-process) for 0.3.0, and their text is in the README; the Edge download screens haven't been seen yet.

## `publish.ps1` parameters

| Parameter | Description |
|---|---|
| `-SkipTests` | Skip the unit tests (shows a warning) |
| `-SelfContained` | Produce [self-contained](#self-contained-build-for-your-own-use) exes that include the .NET runtime, for your own use only |
| `-OutputDirectory <path>` | Output folder; `dist\` by default. The whole folder is deleted and recreated (it doesn't go through the Recycle Bin), so it can't point to a drive root, the repo root, or a parent folder of the repo. If the path is a file, or the folder contains anything other than the two published files (including hidden files and subfolders; `-selfcontained` exes left over from older versions count too, so delete them by hand first), the script stops before running the tests, names the first item that doesn't match, and deletes nothing |

## Development commands

```powershell
dotnet build IsItGreenYet.slnx
dotnet test IsItGreenYet.slnx
dotnet run --project src/IsItGreenYet.App
dotnet run --project src/IsItGreenYet.Cli -- status --json
```

## Regenerating the icon

To regenerate only the icon (`-PreviewPath` also writes an enlarged 256/32/16 preview image):

```powershell
pwsh -File tools/generate-icon.ps1 -PreviewPath docs/icon-preview.png
```

## Release process

`.github/workflows/release.yml` builds the published files into a **draft** release when a `v*.*.*` tag is pushed; the project author checks the contents and publishes it by hand. The .NET version and the [Rust version](rust.md) go into the same release, one zip each, with the same version number. The Rust version's release files come only from this workflow, built on GitHub's machines: an exe built on your own computer contains your Windows user name.

1. Change `<Version>` in `src/IsItGreenYet.App/IsItGreenYet.App.csproj` and `src/IsItGreenYet.Cli/IsItGreenYet.Cli.csproj`; the two must match. Set `src/IsItGreenYet.Mac/IsItGreenYet.Mac.csproj` to the same version too, or the macOS job (macOS 版) fails on the PR. Releases don't include the macOS version, so the checks below don't look at it. Set `version` under `[workspace.package]` in `rust/Cargo.toml` to the same version as well, then run `cargo update --workspace` in the `rust` folder so that this workspace's packages in `Cargo.lock` follow (CI uses `--locked` and fails if they don't).
2. Open a PR and merge it.
3. Create a tag on `main` and push it. The tag is `v` plus the version (for example `v0.3.0`): `git tag v0.3.0`, `git push origin v0.3.0`.
4. When the workflow finishes, check the draft on the Releases page: `IsItGreenYet_dotnet.zip`, `IsItGreenYet_rust.zip`, `SHA256SUMS.txt`, and the release notes (they start with the download guide and the Slint badge from `tools/release-notes.md`, followed by the generated notes). Each zip contains `IsItGreenYet.exe`, `IsItGreenYet-cli.exe`, `LICENSE`, and that version's `THIRD-PARTY-NOTICES.md`. Then verify the exes built by CI by hand:
   - Look at the "檢查發行的 exe" (check the exes) step of the "Rust 版（測試、建置、檢查）" job (`rust/tools/check-release.ps1`). It checks that the two exes import only DLLs that come with Windows, that they aren't larger than the limit, that the version information has this version and commit, that they contain the full text of `LICENSE` and [rust/THIRD-PARTY-NOTICES.md](../rust/THIRD-PARTY-NOTICES.md), and that the only user folder in the paths inside the exes is the runner's account; if anything differs, the workflow stops and there's no draft. Record the hashes it prints for the two exes in [testing/acceptance.md](testing/acceptance.md).
   - Look at the "檢查發行的 exe" (check the exes) step of the ".NET 版（檢查、建置）" job (`tools/check-release-exes.ps1`). It checks that the bundle list, the hash of `e_sqlite3.dll`, the host section (including the apphost version string), and the copyright field still match what [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) is based on; if anything differs, the workflow stops and there's no draft. Compare the SDK version, apphost source, and apphost version string it prints with the previous release and the notices, and record them in [testing/acceptance.md](testing/acceptance.md) together with the hashes of both exes. If something differs, find out why first; a draft that hasn't been published can be deleted, and you can delete the tag and start over. If the apphost version string isn't one of the versions listed in item 4 of the notices' 待確認 (open items) section, this step fails and there's no draft: recheck item 4 and update the notices first, then add the new version string to the default of the script's `-AllowedHostVersions` (a unit test compares the two). The notices are embedded in the exes, so after changing them, delete the tag (and the draft, if there is one), and tag again once the change is merged.
   - Download the draft's two zips and `SHA256SUMS.txt` with a browser. Only a browser adds the mark of the web (`Zone.Identifier`): `curl.exe` and `Invoke-WebRequest` don't write it (tested locally on 2026-11-05), and neither does `gh release download` (run on 2026-11-06).
   - Verify the SHA256 with the command in the [README](../README.md#no-code-signing).
   - Extract each zip with File Explorer into its own folder, not in Downloads and not both into the same folder (the file names are the same). File Explorer carries the zip's mark of the web over to the extracted files; `Expand-Archive` doesn't (tested with dummy files on Windows 11 on 2026-12-27).
   - Do the run and the mark-of-the-web test below once for each version.
   - First exit the running app from the tray: the app is single-instance, so a second copy only brings up the first one and exits, and you'd be looking at the old version. Start the draft's app, wait for the main window, then run the command line (`IsItGreenYet-cli.exe status --json`) and check that `appVersion` is this tag's version and `reason` is neither `app_not_running` nor `stale`. With either reason, `appVersion` is what the previous copy left: the new app hasn't written yet or didn't start, so wait a few seconds and run it again. Note the SmartScreen and Edge screens, and add the real text to the README and to [No code signing](#no-code-signing) above.
   - Mark-of-the-web test: use the commands below to copy the exe twice and write `ZoneId=2` and `ZoneId=3` into `Zone.Identifier`, then double-click each copy in File Explorer and compare which ones show a warning. The app is single-instance, so exit the running copy before trying the other. The computer must be online. If Zone 3 doesn't show a warning either, this comparison doesn't count and says nothing about Zone 2; whether having pressed "Run anyway" for the same hash earlier affects the result is unknown. Record the result: winget marks the files it installs as Zone 2 (read from the winget-cli source code; it requires a matching hash and a trusted source), so if Zone 2 still shows a warning, a winget package won't remove it (inferred). When you're done, delete both copies and `%TEMP%\.net\IsItGreenYet-zone*` (only the .NET version extracts anything there).

     ```powershell
     Copy-Item .\IsItGreenYet.exe .\IsItGreenYet-zone2.exe
     Copy-Item .\IsItGreenYet.exe .\IsItGreenYet-zone3.exe
     Set-Content -LiteralPath .\IsItGreenYet-zone2.exe -Stream Zone.Identifier -Value "[ZoneTransfer]`r`nZoneId=2"
     Set-Content -LiteralPath .\IsItGreenYet-zone3.exe -Stream Zone.Identifier -Value "[ZoneTransfer]`r`nZoneId=3"
     ```

   - Replace the generated part of the release notes with a short handwritten version in Chinese and English. Keep the download guide at the top (which file to download, that the exes aren't signed, where the notices are) and the Slint badge: the Slint license used by the Rust version asks for the badge on the download page.
5. Press Publish.

A tag containing `-` (for example `v0.3.0-beta.1`) is marked as a prerelease. `/releases/latest` doesn't return prereleases, so the app doesn't notify about those versions.

Don't withdraw or delete a published release; if something is wrong, publish a newer fixed version. The app remembers only one notified version, so after a withdrawal it stays silent about an older version it never announced (item 45 in [Known limitations](known-limitations.md)).

If any of these doesn't hold, the workflow stops and no release is created:

- The tag without `v` equals `<Version>` in both csproj files and is valid SemVer. The version in `rust/Cargo.toml` is the same as in the csproj files.
- The commit the tag points to is on `main`, and the tag still points to the commit that was built when the release is created (the workflow stops if the tag moved during the build).
- `THIRD-PARTY-NOTICES.md` doesn't contain the `RELEASE-BLOCKER` marker. The marker means the third-party notices have open items: add it when there's a new one, and delete that line once it's settled.
- All checks in `tools/check-release-exes.ps1` pass, including that the apphost version string is one of the versions listed in item 4 of the notices' 待確認 (open items) section (see step 4).
- All tests of the Rust version pass, `rust/THIRD-PARTY-NOTICES.md` matches the dependencies (`rust/tools/notices.ps1 -Check`), and all checks in `rust/tools/check-release.ps1` pass (see step 4).
- No release with the same name exists (drafts included); nothing is overwritten.

You can run a dry run before tagging: run Release by hand on the Actions page, or run `gh workflow run release.yml --ref main` (`--ref` can also be a branch). It checks that the versions in the two csproj files and `rust/Cargo.toml` match, runs the full tests of both versions, builds and checks the exes of both versions, packs the two zips and computes the hashes, and uploads the output as the artifact `release-files` (kept for 7 days) without creating a release; the `RELEASE-BLOCKER` marker only shows a warning.
