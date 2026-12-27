#Requires -Version 7.0
<#
.SYNOPSIS
    發行前檢查 Rust 版的兩個 exe。release.yml 與 ci.yml 在 cargo build --release 之後跑，只讀檔案，不執行它們。

.DESCRIPTION
    每個 exe 先跑 check-exe.ps1（只用到 Windows 內建的 DLL、版本資訊、圖示、manifest），再看只有發行檔才要求的事。
    任何一項不符就結束碼 1：

    - 大小不超過上限：建錯設定（debug、沒有去掉符號）時會大好幾倍。
    - 不是 preview 功能建出來的。
    - ProductVersion 是「Cargo.toml 的版本+目前的 commit」：是從這個 commit 建的。
    - 內含 repo 的 LICENSE 與 rust/THIRD-PARTY-NOTICES.md 全文：zip 裡附的和 exe 顯示的是同一份。
      聲明檔有沒有跟上相依套件由 notices.ps1 -Check 另外檢查。
    - exe 裡的使用者資料夾路徑只屬於 -AllowedBuildUsers：相依套件的原始碼路徑（使用者資料夾底下的 .cargo\registry）會編進 exe，
      在自己的電腦建的會帶出 Windows 使用者名稱，所以發行檔只用 GitHub 的 runner 建的。在自己的電腦上執行時這一項會不符。

.PARAMETER Directory
    兩個 exe 所在的資料夾，預設 rust\target\release。

.PARAMETER AllowedBuildUsers
    允許出現在路徑裡的使用者資料夾名稱。預設是 GitHub 的 Windows runner 用的帳號；runner 換了帳號時這一項會不符，確認之後再改這裡。

.EXAMPLE
    pwsh -File rust/tools/check-release.ps1
#>
[CmdletBinding()]
param(
    [ValidateNotNullOrEmpty()]
    [string]$Directory = (Join-Path $PSScriptRoot '..\target\release'),
    [ValidateNotNullOrEmpty()]
    [string[]]$AllowedBuildUsers = @('runneradmin')
)

chcp 65001 > $null
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'

$workspace = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$root = (Resolve-Path -LiteralPath (Join-Path $workspace '..')).Path

# 發行設定（opt-level s、LTO、去掉符號）建出來的大小：App 16,179,712、命令列 1,764,352 位元組（2026-12-25，main ad363ca）。
# 上限是它們的 1.6 與 1.8 倍，留給相依套件升級；超過就先查是不是建錯設定。
$exes = @(
    [pscustomobject]@{ Name = 'IsItGreenYet.exe'; MaxBytes = 24MB }
    [pscustomobject]@{ Name = 'IsItGreenYet-cli.exe'; MaxBytes = 3MB }
)

# 編進 exe 的兩份文字（crates/core/src/embedded_notices.rs）。
$embeddedFiles = @(
    [pscustomobject]@{ Name = 'LICENSE'; Path = Join-Path $root 'LICENSE' }
    [pscustomobject]@{ Name = 'rust/THIRD-PARTY-NOTICES.md'; Path = Join-Path $workspace 'THIRD-PARTY-NOTICES.md' }
)

# preview 功能關著時編譯器把這個字整個拿掉（check-exe.ps1 的 -Start 用同一個字認 preview 建置）。
$previewMarker = '-preview'

# 使用者資料夾底下的路徑，兩種分隔符號都看；名稱是 Windows 檔名可以用的字元。只找 ASCII：Rust 把路徑存成 UTF-8。
$userFolderPattern = '(?i)[a-z]:[\\/]Users[\\/]([^\\/:*?"<>|\x00-\x1f]{1,64})[\\/]'

$workspaceManifest = [IO.File]::ReadAllText((Join-Path $workspace 'Cargo.toml'))
$version = [regex]::Match($workspaceManifest, '(?m)^version = "([^"]+)"').Groups[1].Value
if (-not $version) { throw '讀不到 rust/Cargo.toml 的版本' }
$commit = & git -C $root rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or -not $commit) { throw '讀不到目前的 commit：ProductVersion 沒有東西可以比' }
$productVersion = "$version+$commit"

$problems = [Collections.Generic.List[string]]::new()
foreach ($expected in $exes) {
    $path = Join-Path $Directory $expected.Name
    "=== $($expected.Name)"
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        $problems.Add("找不到 $path")
        continue
    }

    & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'check-exe.ps1') -Path $path
    if ($LASTEXITCODE -ne 0) { $problems.Add("$($expected.Name)：check-exe.ps1 有不符的項目（見上面）") }

    $bytes = [IO.File]::ReadAllBytes($path)
    "SHA-256 $([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant())"
    if ($bytes.Length -gt $expected.MaxBytes) {
        $problems.Add(('{0}：{1:N0} 位元組，超過上限 {2:N0}' -f $expected.Name, $bytes.Length, $expected.MaxBytes))
    }

    # 一個位元組一個字元，可以直接用字串找。
    $text = [Text.Encoding]::Latin1.GetString($bytes)
    if ($text.Contains($previewMarker)) { $problems.Add("$($expected.Name)：是 preview 功能建出來的") }

    $actualVersion = [Diagnostics.FileVersionInfo]::GetVersionInfo($path).ProductVersion
    if ($actualVersion -cne $productVersion) {
        $problems.Add("$($expected.Name)：ProductVersion 是「$actualVersion」，應該是「$productVersion」")
    }

    foreach ($file in $embeddedFiles) {
        $content = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($file.Path))
        if (-not $content -or -not $text.Contains($content)) {
            $problems.Add("$($expected.Name)：裡面沒有 $($file.Name) 的全文")
        }
    }

    $users = @([regex]::Matches($text, $userFolderPattern) | ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique)
    "路徑裡的使用者資料夾：$($users.Count ? ($users -join '、') : '沒有')"
    foreach ($user in $users) {
        if ($AllowedBuildUsers -notcontains $user) {
            $problems.Add("$($expected.Name)：裡面有使用者資料夾「$user」的路徑，不是 GitHub 的 runner 建的（允許：$($AllowedBuildUsers -join '、')）")
        }
    }
}

if ($problems.Count) {
    $problems | ForEach-Object { Write-Host "✗ $_" -ForegroundColor Red }
    exit 1
}
'發行檢查都符合。'
