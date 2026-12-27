#Requires -Version 7.0
<#
.SYNOPSIS
    把 .NET 版與 Rust 版各包成一個 zip，連同 SHA256SUMS.txt 放進一個資料夾。由 .github/workflows/release.yml 呼叫。

.DESCRIPTION
    兩個 zip 裡的檔名相同，都沒有資料夾：IsItGreenYet.exe、IsItGreenYet-cli.exe、LICENSE、THIRD-PARTY-NOTICES.md。

    - IsItGreenYet_dotnet.zip：dist\ 的兩個 exe，聲明檔是 repo 根目錄的 THIRD-PARTY-NOTICES.md。
    - IsItGreenYet_rust.zip：-RustDirectory 的兩個 exe，聲明檔是 rust/THIRD-PARTY-NOTICES.md。

    SHA256SUMS.txt 只算兩個 zip，每行是「小寫雜湊、兩個空白、檔名」（sha256sum 的格式，README 的驗證指令也讀這個格式）。
    輸出資料夾要是不存在或空的，這支腳本不刪任何東西。寫完會打開每個 zip 逐一比對內容，再用 README 的驗證邏輯重算一次雜湊。

.PARAMETER RustDirectory
    Rust 版兩個 exe 所在的資料夾，預設 rust\target\release。裡面的其他檔案不管。

.EXAMPLE
    pwsh -File tools/release-package.ps1 -OutputDirectory $env:RUNNER_TEMP\release-files
#>

[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateNotNullOrEmpty()]
    [string]$OutputDirectory,
    [ValidateNotNullOrEmpty()]
    [string]$DistDirectory = (Join-Path $PSScriptRoot '..\dist'),
    [ValidateNotNullOrEmpty()]
    [string]$RustDirectory = (Join-Path $PSScriptRoot '..\rust\target\release'),
    [ValidateNotNullOrEmpty()]
    [string]$Root = (Join-Path $PSScriptRoot '..')
)

$ErrorActionPreference = 'Stop'
chcp 65001 > $null
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$exeNames = @(
    'IsItGreenYet.exe'
    'IsItGreenYet-cli.exe'
)
$licenseFile = 'LICENSE'
# 聲明檔在 zip 裡的檔名；兩個版本各有一份，來源不同。
$noticesEntry = 'THIRD-PARTY-NOTICES.md'
$checksumFile = 'SHA256SUMS.txt'
$checksumAlgorithm = 'SHA256'

$distFull = (Resolve-Path -LiteralPath $DistDirectory).Path
$rustFull = (Resolve-Path -LiteralPath $RustDirectory).Path
$rootFull = (Resolve-Path -LiteralPath $Root).Path
$outputFull = [System.IO.Path]::GetFullPath(
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory))

$packages = @(
    [pscustomobject]@{ Name = 'IsItGreenYet_dotnet.zip'; ExeDirectory = $distFull; Notices = Join-Path $rootFull 'THIRD-PARTY-NOTICES.md' }
    [pscustomobject]@{ Name = 'IsItGreenYet_rust.zip'; ExeDirectory = $rustFull; Notices = Join-Path $rootFull 'rust\THIRD-PARTY-NOTICES.md' }
)

$separator = [System.IO.Path]::DirectorySeparatorChar
$outputTrimmed = $outputFull.TrimEnd($separator)
foreach ($source in $distFull, $rustFull) {
    $sourceTrimmed = $source.TrimEnd($separator)
    if (($outputTrimmed -ieq $sourceTrimmed) -or
        $outputTrimmed.StartsWith($sourceTrimmed + $separator, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "輸出資料夾不能是 exe 的來源或它裡面的資料夾，沒有動任何東西：$outputFull"
    }
}

# publish.ps1 的輸出只能有兩個 exe；多了東西表示不是它剛建好的。
$expected = @($exeNames | Sort-Object)
$actual = @(Get-ChildItem -LiteralPath $distFull -Force | ForEach-Object { $_.Name } | Sort-Object)
if (($actual -join '|') -cne ($expected -join '|')) {
    throw "dist 內容不符預期：應該只有 $($expected -join '、')，實際是 $(if ($actual.Count) { $actual -join '、' } else { '空的' })。"
}

# 每個 zip 的內容：zip 裡的檔名 → 來源。
foreach ($package in $packages) {
    $entries = [ordered]@{}
    foreach ($name in $exeNames) {
        $entries[$name] = Join-Path $package.ExeDirectory $name
    }

    $entries[$licenseFile] = Join-Path $rootFull $licenseFile
    $entries[$noticesEntry] = $package.Notices
    foreach ($name in $entries.Keys) {
        if (-not (Test-Path -LiteralPath $entries[$name] -PathType Leaf)) {
            throw "找不到 $($package.Name) 要放的檔案：$($entries[$name])。"
        }
    }

    $package | Add-Member -NotePropertyName Entries -NotePropertyValue $entries
}

if (Test-Path -LiteralPath $outputFull) {
    if (Test-Path -LiteralPath $outputFull -PathType Leaf) {
        throw "輸出路徑是檔案，不是資料夾：$outputFull"
    }

    if (@(Get-ChildItem -LiteralPath $outputFull -Force).Count -gt 0) {
        throw "輸出資料夾不是空的，沒有動任何東西：$outputFull"
    }
}

New-Item -ItemType Directory -Path $outputFull -Force | Out-Null

function Get-StreamHash {
    param([System.IO.Stream]$Stream)

    return [Convert]::ToHexString([System.Security.Cryptography.SHA256]::HashData($Stream)).ToLowerInvariant()
}

$lines = foreach ($package in ($packages | Sort-Object Name)) {
    $zipPath = Join-Path $outputFull $package.Name
    $zip = [System.IO.Compression.ZipFile]::Open($zipPath, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($name in $package.Entries.Keys) {
            $null = [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $zip, $package.Entries[$name], $name, [System.IO.Compression.CompressionLevel]::Optimal)
        }
    }
    finally {
        $zip.Dispose()
    }

    # 打開剛寫好的 zip：檔名要剛好是這幾個，每個檔解出來的雜湊要等於來源。
    $zip = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        $names = @($zip.Entries | ForEach-Object { $_.FullName })
        if (($names -join '|') -cne (@($package.Entries.Keys) -join '|')) {
            throw "$($package.Name) 的內容不符預期：$($names -join '、')。"
        }

        foreach ($entry in $zip.Entries) {
            $stream = $entry.Open()
            try {
                $packed = Get-StreamHash $stream
            }
            finally {
                $stream.Dispose()
            }

            $source = (Get-FileHash -LiteralPath $package.Entries[$entry.FullName] -Algorithm $checksumAlgorithm).Hash
            if ($packed -ne $source) {
                throw "$($package.Name) 裡的 $($entry.FullName) 和來源不同。"
            }
        }
    }
    finally {
        $zip.Dispose()
    }

    $hash = (Get-FileHash -LiteralPath $zipPath -Algorithm $checksumAlgorithm).Hash.ToLowerInvariant()
    "$hash  $($package.Name)"
}

$checksumPath = Join-Path $outputFull $checksumFile
[System.IO.File]::WriteAllText($checksumPath, (($lines -join "`n") + "`n"), [System.Text.UTF8Encoding]::new($false))

$verified = 0
foreach ($line in Get-Content -LiteralPath $checksumPath -Encoding utf8) {
    $hash, $name = $line -split '\s+', 2
    $copy = Join-Path $outputFull $name
    if (-not (Test-Path -LiteralPath $copy -PathType Leaf) -or
        (Get-FileHash -LiteralPath $copy -Algorithm $checksumAlgorithm).Hash -ne $hash) {
        throw "$checksumFile 驗證失敗：$name。"
    }

    $verified++
}

if ($verified -ne $packages.Count) {
    throw "$checksumFile 應該有 $($packages.Count) 行，實際驗證了 $verified 行。"
}

Write-Host "✓ 完成：$outputFull"
Get-ChildItem -LiteralPath $outputFull -File | Sort-Object Name | Format-Table -AutoSize -Property Name, @{ N = 'Bytes'; E = { $_.Length } } | Out-Host
Get-Content -LiteralPath $checksumPath -Encoding utf8 | Out-Host
