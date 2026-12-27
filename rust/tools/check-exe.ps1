#Requires -Version 7.0
<#
.SYNOPSIS
    檢查建好的 IsItGreenYet.exe：大小、只用到 Windows 內建的 DLL、版本資訊、圖示、manifest，以及打不打得開。

.DESCRIPTION
    前面幾項只讀檔案。檔名是 IsItGreenYet-cli.exe 時當成命令列檢查：要是主控台程式，不看圖示與 manifest，也不能加 -Start。

    -Start 會真的執行它，只收 preview 功能建出來的（資料夾、認證、單一實例與開機啟動都和安裝的那一份分開）：

    - 在自己建立、看不到的桌面上執行，不會出現在螢幕上，也不會搶焦點。
    - PATH 只留系統資料夾，找不到 gh，也就沒有 token；事先寫好的設定關掉檢查新版本。所以不會連網。
    - 主視窗出來之後請它關掉，要在時間內自己結束。資料夾是這裡建立的，做完就刪；原本就有的話不執行。

.PARAMETER Path
    要檢查的 exe。

.PARAMETER Start
    另外執行一次。

.EXAMPLE
    pwsh -File rust/tools/check-exe.ps1
.EXAMPLE
    cargo build -p iigy-app --release --features preview --target-dir target/preview
    pwsh -File rust/tools/check-exe.ps1 -Path rust/target/preview/release/IsItGreenYet.exe -Start
#>
[CmdletBinding()]
param(
    [string]$Path = (Join-Path $PSScriptRoot '..\target\release\IsItGreenYet.exe'),
    [switch]$Start
)

chcp 65001 > $null
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'

$exe = (Resolve-Path -LiteralPath $Path).Path
$cliName = 'IsItGreenYet-cli.exe'
$isCli = (Split-Path -Leaf $exe) -eq $cliName
if ($isCli -and $Start) { throw '-Start 只用在 App：命令列沒有視窗' }
$problems = [Collections.Generic.List[string]]::new()
$bytes = [IO.File]::ReadAllBytes($exe)
'{0}：{1:N0} 位元組（{2:N1} MB）' -f $exe, $bytes.Length, ($bytes.Length / 1MB)

# ── 匯入的 DLL ──────────────────────────────────────────────────────────

$stream = [IO.MemoryStream]::new($bytes)
$pe = [Reflection.PortableExecutable.PEReader]::new($stream)
$headers = $pe.PEHeaders

function Get-FileOffset([int]$Address) {
    foreach ($section in $headers.SectionHeaders) {
        if ($Address -ge $section.VirtualAddress -and $Address -lt $section.VirtualAddress + $section.SizeOfRawData) {
            return $Address - $section.VirtualAddress + $section.PointerToRawData
        }
    }
    throw "位址 $Address 不在任何區段裡"
}

function Read-Text([int]$Address) {
    $offset = Get-FileOffset $Address
    $end = [Array]::IndexOf($bytes, [byte]0, $offset)
    [Text.Encoding]::ASCII.GetString($bytes, $offset, $end - $offset)
}

# 一筆匯入描述的大小，以及 DLL 名稱的位址在裡面的位置：一般的（IMAGE_IMPORT_DESCRIPTOR）與延遲載入的。
$tables = @(
    [pscustomobject]@{ Directory = $headers.PEHeader.ImportTableDirectory; Size = 20; Name = 12 }
    [pscustomobject]@{ Directory = $headers.PEHeader.DelayImportTableDirectory; Size = 32; Name = 4 }
)
$imports = foreach ($table in $tables) {
    if ($table.Directory.Size -eq 0) { continue }
    for ($entry = Get-FileOffset $table.Directory.RelativeVirtualAddress; ; $entry += $table.Size) {
        $name = [BitConverter]::ToInt32($bytes, $entry + $table.Name)
        if ($name -eq 0) { break }
        Read-Text $name
    }
}
$imports = @($imports | ForEach-Object ToLowerInvariant | Sort-Object -Unique)
"匯入 $($imports.Count) 個 DLL：$($imports -join ' ')"
foreach ($dll in $imports) {
    # api-ms-win-…、ext-ms-… 是 Windows 自己對應的名稱，沒有檔案。
    if ($dll -match '^(api|ext)-ms-win-') {
        if ($dll -match 'crt') { $problems.Add("用到 C 執行階段（$dll）：應該靜態連結") }
    }
    elseif ($dll -match '^(vcruntime|msvcp|ucrtbase|concrt)') { $problems.Add("用到 Visual C++ 執行階段（$dll）：應該靜態連結") }
    elseif (-not (Test-Path (Join-Path ([Environment]::SystemDirectory) $dll))) { $problems.Add("$dll 不是 Windows 內建的") }
}

# IMAGE_LOAD_CONFIG_DIRECTORY64.DependentLoadFlags；0x800 是 LOAD_LIBRARY_SEARCH_SYSTEM32。
$loadConfig = Get-FileOffset $headers.PEHeader.LoadConfigTableDirectory.RelativeVirtualAddress
if ([BitConverter]::ToUInt16($bytes, $loadConfig + 78) -ne 0x800) {
    $problems.Add('匯入的 DLL 會先從 exe 的資料夾找：沒有 /DEPENDENTLOADFLAG:0x800')
}

# ── 版本資訊、圖示、manifest ────────────────────────────────────────────

$workspace = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\Cargo.toml'))
$version = [regex]::Match($workspace, '(?m)^version = "([^"]+)"').Groups[1].Value
$info = [Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
"版本 $($info.FileVersion)｜$($info.ProductVersion)｜$($info.ProductName)｜$($info.FileDescription)｜$($info.LegalCopyright)"
if ($info.FileVersion -ne "$version.0") { $problems.Add("FileVersion 應該是 $version.0") }
if (-not $info.ProductVersion.StartsWith($version)) { $problems.Add("ProductVersion 應該以 $version 開頭") }
$originalName = $isCli ? $cliName : 'IsItGreenYet.exe'
if ($info.ProductName -ne 'IsItGreenYet' -or $info.OriginalFilename -ne $originalName) { $problems.Add('名稱不對') }
if ($isCli) {
    if ($headers.PEHeader.Subsystem -ne 'WindowsCui') { $problems.Add('不是主控台程式：輸出接不到主控台') }
}
elseif ($headers.PEHeader.Subsystem -ne 'WindowsGui') { $problems.Add('不是視窗程式：會多開一個主控台') }

Add-Type -Namespace Iigy -Name Exe -MemberDefinition @'
[DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern IntPtr LoadLibraryExW(string path, IntPtr file, uint flags);
[DllImport("kernel32", SetLastError = true)]
public static extern IntPtr FindResourceW(IntPtr module, IntPtr name, IntPtr type);
[DllImport("kernel32", SetLastError = true)]
public static extern uint SizeofResource(IntPtr module, IntPtr resource);
[DllImport("kernel32", SetLastError = true)]
public static extern IntPtr LoadResource(IntPtr module, IntPtr resource);
[DllImport("kernel32")]
public static extern IntPtr LockResource(IntPtr resource);
[DllImport("kernel32")]
public static extern bool FreeLibrary(IntPtr module);
'@
# LOAD_LIBRARY_AS_DATAFILE；RT_GROUP_ICON、RT_MANIFEST。
$module = [Iigy.Exe]::LoadLibraryExW($exe, [IntPtr]::Zero, 2)
function Read-Resource([int]$Type) {
    $resource = [Iigy.Exe]::FindResourceW($module, [IntPtr]1, [IntPtr]$Type)
    if ($resource -eq [IntPtr]::Zero) { return }
    $data = [byte[]]::new([Iigy.Exe]::SizeofResource($module, $resource))
    [Runtime.InteropServices.Marshal]::Copy([Iigy.Exe]::LockResource([Iigy.Exe]::LoadResource($module, $resource)), $data, 0, $data.Length)
    , $data
}
$icon = Read-Resource 14
$manifest = Read-Resource 24
[void][Iigy.Exe]::FreeLibrary($module)
# 命令列沒有視窗，build.rs 沒有放圖示與 manifest。
if (-not $isCli) {
    if ($icon) {
        # GRPICONDIR：數量在第 4 個位元組，之後每筆 14 個位元組，寬度在開頭，0 是 256。
        $sizes = 0..([BitConverter]::ToUInt16($icon, 4) - 1) | ForEach-Object { $side = $icon[6 + 14 * $_]; $side ? $side : 256 }
        "圖示 $($sizes -join '、')"
    }
    else { $problems.Add('沒有編號 1 的圖示') }
    $manifest = $manifest ? [Text.Encoding]::UTF8.GetString($manifest) : ''
    foreach ($needed in 'PerMonitorV2', 'asInvoker', 'Microsoft.Windows.Common-Controls') {
        if (-not $manifest.Contains($needed)) { $problems.Add("manifest 裡沒有 $needed") }
    }
}

# ── 執行一次 ────────────────────────────────────────────────────────────

if ($Start) {
    # 正式建置裡沒有這個字：preview 功能關著時編譯器整個拿掉。
    $isPreview = [Text.Encoding]::Latin1.GetString($bytes).Contains('-preview')
    if (-not $isPreview) { throw '只執行 preview 功能建出來的 exe：正式的會用到安裝的那一份的資料與認證' }
    $folder = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'IsItGreenYet-preview'
    if (Test-Path -LiteralPath $folder) { throw "$folder 已經存在，不是這裡建立的，不碰它" }

    Add-Type -Namespace Iigy -Name Desktop -UsingNamespace System.Text -MemberDefinition @'
[StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
public struct StartupInfo {
    public int Size; public string Reserved; public string Desktop; public string Title;
    public int X, Y, Width, Height, Columns, Rows, Fill, Flags; public short Show, ReservedSize;
    public IntPtr ReservedData, Input, Output, Error;
}
[StructLayout(LayoutKind.Sequential)]
public struct ProcessInfo { public IntPtr Process, Thread; public int ProcessId, ThreadId; }
public delegate bool EnumWindow(IntPtr window, IntPtr parameter);
[DllImport("user32", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern IntPtr CreateDesktopW(string name, IntPtr device, IntPtr mode, uint flags, uint access, IntPtr security);
[DllImport("user32")] public static extern bool CloseDesktop(IntPtr desktop);
[DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool CreateProcessW(string application, StringBuilder command, IntPtr processSecurity, IntPtr threadSecurity,
    bool inherit, uint flags, string environment, string folder, ref StartupInfo startup, out ProcessInfo information);
[DllImport("kernel32")] public static extern bool CloseHandle(IntPtr handle);
[DllImport("user32")] public static extern bool EnumDesktopWindows(IntPtr desktop, EnumWindow callback, IntPtr parameter);
[DllImport("user32", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr window, StringBuilder text, int length);
[DllImport("user32", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr window, StringBuilder text, int length);
[DllImport("user32")] public static extern bool IsWindowVisible(IntPtr window);
[DllImport("user32")] public static extern bool PostMessageW(IntPtr window, uint message, IntPtr wide, IntPtr low);

public static IntPtr FindVisible(IntPtr desktop, string wanted, out string title) {
    IntPtr found = IntPtr.Zero; string text = null;
    EnumDesktopWindows(desktop, (window, _) => {
        var name = new StringBuilder(256);
        GetClassNameW(window, name, name.Capacity);
        if (name.ToString() != wanted || !IsWindowVisible(window)) return true;
        GetWindowTextW(window, name, name.Capacity);
        text = name.ToString(); found = window;
        return false;
    }, IntPtr.Zero);
    title = text;
    return found;
}
'@
    # 只防止卡住；平常不到一秒。防毒軟體第一次看到新的 exe 時會慢一點。
    $limit = [TimeSpan]::FromSeconds(60)
    $name = "iigy-check-$PID"
    $genericAll = 0x10000000
    $createUnicodeEnvironment = 0x400
    $wmClose = 0x10
    $desktop = [Iigy.Desktop]::CreateDesktopW($name, [IntPtr]::Zero, [IntPtr]::Zero, 0, $genericAll, [IntPtr]::Zero)
    if ($desktop -eq [IntPtr]::Zero) { throw '建不了看不到的桌面' }
    [void](New-Item -ItemType Directory $folder)
    try {
        # ✕ 就是結束，不收到系統匣。
        [IO.File]::WriteAllText((Join-Path $folder 'settings.json'), '{ "checkForUpdates": false, "minimizeToTray": false }')
        $kept = Get-ChildItem Env: | Where-Object Name -NotMatch '^(PATH|GH_.*|GITHUB_.*)$' | ForEach-Object { "$($_.Name)=$($_.Value)" }
        $environment = (@($kept) + "PATH=$([Environment]::SystemDirectory)" | Sort-Object) -join "`0"
        $startup = [Iigy.Desktop+StartupInfo]::new()
        $startup.Size = [Runtime.InteropServices.Marshal]::SizeOf($startup)
        $startup.Desktop = $name
        $information = [Iigy.Desktop+ProcessInfo]::new()
        $started = [Iigy.Desktop]::CreateProcessW($exe, [Text.StringBuilder]::new("`"$exe`""), [IntPtr]::Zero, [IntPtr]::Zero, $false,
            $createUnicodeEnvironment, "$environment`0`0", $folder, [ref]$startup, [ref]$information)
        if (-not $started) { throw '啟動失敗' }
        [void][Iigy.Desktop]::CloseHandle($information.Thread)
        [void][Iigy.Desktop]::CloseHandle($information.Process)
        $process = [Diagnostics.Process]::GetProcessById($information.ProcessId)
        # 先拿著控制代碼，結束之後才讀得到結束碼。
        [void]$process.Handle
        try {
            $waited = [Diagnostics.Stopwatch]::StartNew()
            $title = $null
            do {
                Start-Sleep -Milliseconds 50
                $window = [Iigy.Desktop]::FindVisible($desktop, 'IsItGreenYet.Window', [ref]$title)
            } while ($window -eq [IntPtr]::Zero -and -not $process.HasExited -and $waited.Elapsed -lt $limit)
            if ($window -eq [IntPtr]::Zero) { $problems.Add('沒有出現視窗') }
            else {
                "執行：視窗「$title」出現"
                if ($title -ne 'IsItGreenYet (preview)') { $problems.Add("視窗的標題是「$title」") }
                [void][Iigy.Desktop]::PostMessageW($window, $wmClose, [IntPtr]::Zero, [IntPtr]::Zero)
            }
            if (-not $process.WaitForExit($limit)) { $problems.Add('沒有自己結束') }
            elseif ($process.ExitCode -ne 0) { $problems.Add("結束碼 $($process.ExitCode)") }
            else { '執行：請它關掉之後自己結束' }
        }
        finally {
            if (-not $process.HasExited) { $process.Kill() }
            [void]$process.WaitForExit($limit)
        }
        $log = Join-Path $folder 'error.log'
        if (Test-Path -LiteralPath $log) { $problems.Add("error.log：$([IO.File]::ReadAllText($log))") }
        # 沒有 token 就不會送出請求；有送的話記在這裡。
        $requests = Get-ChildItem (Join-Path $folder 'logs') -File -ErrorAction SilentlyContinue | Where-Object Length -GT 0
        if ($requests) { $problems.Add("送出了請求：$($requests.FullName -join '、')") }
    }
    finally {
        [void][Iigy.Desktop]::CloseDesktop($desktop)
        Remove-Item -LiteralPath $folder -Recurse -Force
    }
}

if ($problems.Count) {
    $problems | ForEach-Object { Write-Host "✗ $_" -ForegroundColor Red }
    exit 1
}
'都符合。'
