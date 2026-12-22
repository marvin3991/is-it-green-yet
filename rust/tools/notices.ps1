#Requires -Version 7.0
<#
.SYNOPSIS
    產生 Rust 版的第三方聲明 rust/THIRD-PARTY-NOTICES.md，或檢查它是不是最新的。

.DESCRIPTION
    從 Cargo.lock 決定的相依套件（Windows 目標、編進 exe 的，含程序巨集）收集授權文字，內容相同的合併成一份。
    有得選的時候選 MIT。套件沒有附授權檔、或出現沒看過的授權時直接失敗，不會漏掉不說。

    只供建置時使用的套件（build-dependencies）與測試用的套件不在 exe 裡，不列。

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

# 可以接受的授權。出現清單以外的授權就停下來，由人決定能不能用。
$AcceptedLicenses = @('MIT', 'Apache-2.0', 'Zlib', 'BSD-2-Clause', 'BSD-3-Clause', 'ISC', 'Unicode-3.0', 'Unicode-DFS-2016', '0BSD', 'CC0-1.0', 'Unlicense', 'BSL-1.0')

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

function Get-LicenseFiles($Package, [string[]]$Licenses) {
    $folder = Split-Path -Parent $Package.manifest_path
    $all = @(Get-ChildItem -LiteralPath $folder -File |
            Where-Object { $_.Name -match '^(LICEN[SC]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)' })
    $files = foreach ($license in $Licenses) {
        $pattern = switch ($license) {
            'MIT' { '(?i)mit' }
            'Apache-2.0' { '(?i)apache' }
            'Unicode-3.0' { '(?i)unicode' }
            default { [regex]::Escape($license) }
        }
        $named = @($all | Where-Object { $_.Name -match "^(?i)licen[sc]e" -and $_.Name -match $pattern })
        if ($named.Count -gt 0) { $named } else { $all | Where-Object { $_.Name -match '^(?i)(licen[sc]e|copying)(\.(txt|md))?$' } }
    }
    # NOTICE 與 COPYRIGHT 不管選哪個授權都要附。
    $files = @($files) + @($all | Where-Object { $_.Name -match '^(?i)(notice|copyright)' })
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

$metadata = $json | ConvertFrom-Json
$packageById = @{}
$metadata.packages | ForEach-Object { $packageById[$_.id] = $_ }
$nodes = @{}
$metadata.resolve.nodes | ForEach-Object { $nodes[$_.id] = $_ }

$roots = @($metadata.packages | Where-Object { $Packages -contains $_.name })
if ($roots.Count -ne $Packages.Count) {
    throw "找不到要發行的套件：$($Packages -join '、')"
}

$seen = [System.Collections.Generic.HashSet[string]]::new()
$pending = [System.Collections.Generic.Queue[string]]::new()
$roots | ForEach-Object { $pending.Enqueue($_.id) }
while ($pending.Count -gt 0) {
    $id = $pending.Dequeue()
    if (-not $seen.Add($id)) { continue }
    foreach ($dependency in $nodes[$id].deps) {
        # dep_kinds 的 kind 是 null 代表一般相依；build、dev 不進 exe。
        if (@($dependency.dep_kinds | Where-Object { $null -eq $_.kind }).Count -gt 0) {
            $pending.Enqueue($dependency.pkg)
        }
    }
}

$shipped = @($seen | ForEach-Object { $packageById[$_] } | Where-Object { $_.source } |
        Sort-Object @{ Expression = { $_.name } }, @{ Expression = { [version]($_.version -replace '[-+].*$', '') } })

$texts = [ordered]@{}
$rows = foreach ($package in $shipped) {
    if (-not $package.license) {
        throw "$($package.name) $($package.version) 沒有寫授權。"
    }
    $licenses = Get-LicenseChoice $package.license
    $files = Get-LicenseFiles $package $licenses
    if ($files.Count -eq 0) {
        throw "$($package.name) $($package.version)（$($package.license)）沒有附授權檔，要在這支腳本裡補來源。"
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
& $add '有多個授權可以選的套件一律選 MIT。Windows 內建的字型只用名稱參照，程式不附字型檔。'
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
