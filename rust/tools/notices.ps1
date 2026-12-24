#Requires -Version 7.0
<#
.SYNOPSIS
    產生 Rust 版的第三方聲明 rust/THIRD-PARTY-NOTICES.md，或檢查它是不是最新的。

.DESCRIPTION
    從 Cargo.lock 決定的相依套件（Windows 目標、編進 exe 的）收集授權文字，內容相同的合併成一份。
    有得選的時候選 MIT；Slint 選它的免費授權（Royalty-free 2.0）。出現沒看過的授權時直接失敗，不會漏掉不說。
    套件沒有附授權檔時用 rust/licenses 裡的，那是從套件的原始碼 repo、發行那一版的 commit 取來的；那裡也沒有就失敗。

    建置時才執行的（build-dependencies、程序巨集）與測試用的套件不在 exe 裡，不列。

.PARAMETER Check
    只比對，不寫檔；不一樣時印出原因，結束碼 1。CI 用這個。

.PARAMETER Packages
    要發行的 exe 所在的套件；其餘工作區成員都是它們的相依。
#>
[CmdletBinding()]
param(
    [switch]$Check,
    [string[]]$Packages = @('iigy-cli', 'iigy-app')
)

chcp 65001 > $null
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'

$Workspace = Split-Path -Parent $PSScriptRoot
$Target = 'x86_64-pc-windows-msvc'
$OutputPath = Join-Path $Workspace 'THIRD-PARTY-NOTICES.md'

# Slint 給桌面程式用的免費授權。條件是在下載頁放 Slint 的標誌（README 與 release 說明）；另外兩個選項是 GPL 與付費授權。
$SlintLicense = 'LicenseRef-Slint-Royalty-free-2.0'

# 可以接受的授權。出現清單以外的授權就停下來，由人決定能不能用。
$AcceptedLicenses = @('MIT', 'Apache-2.0', 'Zlib', 'BSD-2-Clause', 'BSD-3-Clause', 'ISC', 'Unicode-3.0', 'Unicode-DFS-2016', '0BSD', 'CC0-1.0', 'Unlicense', 'BSL-1.0', $SlintLicense)

# 發行的套件裡沒有授權檔的：原始碼 repo → rust/licenses 底下的資料夾。
$SupplementFolder = Join-Path $Workspace 'licenses'
$Supplements = @{
    'https://github.com/AccessKit/accesskit' = 'accesskit'
    'https://github.com/DioxusLabs/taffy' = 'taffy'
    'https://github.com/DoumanAsh/clipboard-win' = 'clipboard-win'
    'https://github.com/kornelski/imgref' = 'imgref'
    'https://github.com/nical/lyon' = 'lyon'
}

function Get-LicenseChoice([string]$Expression) {
    # 每個 AND 的部分各選一個；同一部分有 MIT 就選 MIT。
    $normalized = $Expression -replace '(?<=\S)/(?=\S)', ' OR '
    $chosen = foreach ($part in $normalized -split '\s+AND\s+') {
        $options = @($part.Trim('(', ')', ' ') -split '\s+OR\s+' | ForEach-Object { $_.Trim('(', ')', ' ') })
        $usable = @($options | Where-Object { $AcceptedLicenses -contains $_ })
        if ($usable.Count -eq 0) {
            throw "沒看過的授權：$Expression"
        }
        if ($usable -contains 'MIT') { 'MIT' } else { $usable[0] }
    }
    return @($chosen | Select-Object -Unique)
}

function Find-LicenseFile([string]$Folder) {
    Get-ChildItem -LiteralPath $Folder -File | Where-Object { $_.Name -match '^(LICEN[SC]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)' }
}

function Get-LicenseFiles($Package, [string[]]$Licenses) {
    $folder = Split-Path -Parent $Package.manifest_path
    $all = @(Find-LicenseFile $folder)
    if ($all.Count -eq 0 -and $Package.repository -and $Supplements[$Package.repository]) {
        $all = @(Find-LicenseFile (Join-Path $SupplementFolder $Supplements[$Package.repository]))
    }
    $files = foreach ($license in $Licenses) {
        # REUSE 的放法：LICENSES 資料夾裡每個授權一個檔案，檔名就是授權的代號。
        $reuse = Join-Path $folder 'LICENSES'
        $named = if (Test-Path -LiteralPath $reuse) { @(Get-ChildItem -LiteralPath $reuse -File | Where-Object BaseName -EQ $license) }
        if ($named) { $named; continue }
        $pattern = switch ($license) {
            'MIT' { '(?i)mit' }
            'Apache-2.0' { '(?i)apache' }
            'Unicode-3.0' { '(?i)unicode' }
            'CC0-1.0' { '(?i)cc0' }
            default { [regex]::Escape($license) }
        }
        $named = @($all | Where-Object { $_.Name -match "^(?i)licen[sc]e" -and $_.Name -match $pattern })
        if ($named.Count -gt 0) { $named } else { $all | Where-Object { $_.Name -match '^(?i)(licen[sc]e|copying)(\.(txt|md))?$' } }
    }
    # NOTICE、COPYRIGHT 與 LICENSE.chromium（AccessKit 裡來自 Chromium 的部分）不管選哪個授權都要附。
    $files = @($files) + @($all | Where-Object { $_.Name -match '^(?i)(notice|copyright|license\.chromium)' })
    return @($files | Where-Object { $_ } | Sort-Object FullName -Unique)
}

function Read-Text([string]$Path) {
    $lines = [System.IO.File]::ReadAllText($Path, [System.Text.Encoding]::UTF8).TrimStart([char]0xFEFF) -split '\r\n|\n|\r'
    return (($lines | ForEach-Object { $_.TrimEnd() }) -join "`n").Trim("`n")
}

$json = & cargo metadata --format-version 1 --locked --filter-platform $Target --manifest-path (Join-Path $Workspace 'Cargo.toml')
if ($LASTEXITCODE -ne 0) {
    throw "cargo metadata 失敗（結束碼 $LASTEXITCODE）。"
}

$packageByName = @{}
($json | ConvertFrom-Json).packages | ForEach-Object { $packageByName["$($_.name) v$($_.version)"] = $_ }

# cargo metadata 把測試與沒開的功能也算進來；真正編進 exe 的要問 cargo tree。
$roots = $Packages | ForEach-Object { '--package', $_ }
$tree = & cargo tree --locked --target $Target --edges normal,no-proc-macro --prefix none --format '{p}' --manifest-path (Join-Path $Workspace 'Cargo.toml') @roots
if ($LASTEXITCODE -ne 0) {
    throw "cargo tree 失敗（結束碼 $LASTEXITCODE）。"
}

# 一行是「名稱 v版本」，後面可能有來源或 (*)。
$names = @($tree | Where-Object { $_ } | ForEach-Object { ($_ -split ' ')[0..1] -join ' ' } | Sort-Object -Unique)
$unknown = @($names | Where-Object { -not $packageByName[$_] })
if ($unknown.Count -gt 0) {
    throw "cargo metadata 裡找不到：$($unknown -join '、')"
}

# 沒有來源的是這個工作區自己的。
$shipped = @($names | ForEach-Object { $packageByName[$_] } | Where-Object { $_.source } |
        Sort-Object @{ Expression = { $_.name } }, @{ Expression = { [version]($_.version -replace '[-+].*$', '') } })

$texts = [ordered]@{}
$rows = foreach ($package in $shipped) {
    if (-not $package.license) {
        throw "$($package.name) $($package.version) 沒有寫授權。"
    }
    $licenses = Get-LicenseChoice $package.license
    $files = Get-LicenseFiles $package $licenses
    if ($files.Count -eq 0) {
        throw "$($package.name) $($package.version)（$($package.license)）沒有附授權檔：從它的原始碼 repo 取來放進 rust/licenses，再加進 `$Supplements。"
    }
    foreach ($file in $files) {
        $text = Read-Text $file.FullName
        if (-not $texts.Contains($text)) { $texts[$text] = [System.Collections.Generic.List[string]]::new() }
        $texts[$text].Add("$($package.name) $($package.version)")
    }
    "| $($package.name) | $($package.version) | $($licenses -join '、') |"
}

$rustc = (& rustc --version) -replace '^rustc (\S+).*$', '$1'
$rustMit = (Read-Text (Join-Path (& rustc --print sysroot) 'share/doc/rust/licenses/MIT.txt')).Replace(
    'Copyright (c) <year> <copyright holders>', 'Copyright (c) The Rust Project Contributors')

$builder = [System.Text.StringBuilder]::new()
$add = { param([string]$line = '') [void]$builder.Append($line).Append("`n") }
& $add '# 第三方聲明（Third-Party Notices）'
& $add
& $add 'Rust 版的 `IsItGreenYet.exe` 與 `IsItGreenYet-cli.exe` 裡的第三方元件。這個檔案由 `rust/tools/notices.ps1` 產生，不要手改。'
& $add '有多個授權可以選的套件一律選 MIT，Slint 選 Slint Royalty-free 2.0。Windows 內建的字型只用名稱參照，程式不附字型檔。'
& $add
& $add 'C 執行階段程式庫來自 Visual C++ 的建置工具，靜態連結在 exe 裡，依 Microsoft 的條款散布；條款沒有逐條確認。'
& $add
& $add '本專案不是 GitHub 的官方產品，也和 GitHub, Inc. 沒有關聯。'
& $add
& $add '## 元件'
& $add
& $add '| 元件 | 版本 | 授權 |'
& $add '|---|---|---|'
& $add "| Rust 標準函式庫 | $rustc | MIT |"
& $add '| SQLite（由 libsqlite3-sys 附帶的原始碼編譯） | 同 libsqlite3-sys | 公有領域（<https://sqlite.org/copyright.html>） |'
$rows | ForEach-Object { & $add $_ }
& $add
& $add '## 授權文字'
& $add
& $add '### Rust 標準函式庫'
& $add
& $add '標準函式庫自己用到的套件，完整清單在 Rust 發行版的 `COPYRIGHT-library.html`。'
& $add
& $add '```text'
& $add $rustMit
& $add '```'
foreach ($text in $texts.Keys) {
    & $add
    & $add "### $($texts[$text] -join '、')"
    & $add
    # 授權文字裡有 ``` 時，外層的圍欄要更長。
    $fence = if ($text.Contains('```')) { '````' } else { '```' }
    & $add "${fence}text"
    & $add $text
    & $add $fence
}
$content = $builder.ToString()

if (-not $Check) {
    [System.IO.File]::WriteAllText($OutputPath, $content, [System.Text.UTF8Encoding]::new($false))
    Write-Host "已寫入 $OutputPath：$($shipped.Count) 個套件，$($texts.Count) 份授權文字。"
    exit 0
}

$current = if (Test-Path -LiteralPath $OutputPath) { Read-Text $OutputPath } else { '' }
if ($current -cne $content.Trim("`n")) {
    Write-Host '第三方聲明不是最新的。執行 rust/tools/notices.ps1 重新產生，再 commit。'
    exit 1
}

Write-Host "第三方聲明是最新的：$($shipped.Count) 個套件，$($texts.Count) 份授權文字。"
