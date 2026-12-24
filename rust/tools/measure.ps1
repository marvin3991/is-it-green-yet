#Requires -Version 7.0
<#
.SYNOPSIS
    量 Rust 版 App 的啟動時間、記憶體與 CPU，整理成 Markdown 表格。電腦閒著的時候跑：旁邊在編譯的話，數字沒有意義。

.DESCRIPTION
    建置並執行 crates/app/examples/demo.rs：完整的 App 接上假的 GitHub，在看不到的桌面上跑，不會打擾使用電腦的人，
    也不連網、不讀帳號。每一輪是一個新的行程，依序：

        主視窗開著 → 收到系統匣 → 主視窗再打開 → 連續捲動 → 收到系統匣

    每秒取樣一次。每一段開頭幾秒不算（剛換狀態，還在配置或歸還記憶體），其餘取中位數；CPU 是整段（不含開頭）用掉的時間
    除以經過的時間，100% 是一個核心用滿。最後的表格是每一輪的中位數，記憶體單位是 MB（1024 × 1024 位元組）：

    - 私有位元組（Private Bytes）：這個行程自己配置的，不管現在在不在實體記憶體裡。
    - 工作管理員：「詳細資料」頁預設顯示的那一個，私有而且現在在實體記憶體裡的部分。

    啟動時間從 Windows 建立行程算起；最多晚 5 毫秒（demo 每 5 毫秒看一次）。第一輪可能含防毒軟體掃描新建的 exe，所以另外列出。

.PARAMETER Runs
    清單有幾筆 run。

.PARAMETER Rounds
    跑幾輪。

.PARAMETER Seconds
    每一段多久。

.PARAMETER Output
    結果存在哪個檔案；預設是 target\measure-<時間>.md。

.PARAMETER SkipBuild
    直接用上次建好的 demo.exe。

.EXAMPLE
    pwsh -File rust/tools/measure.ps1
#>
[CmdletBinding()]
param(
    [ValidateRange(1, 5000)]
    [int]$Runs = 200,
    [ValidateRange(1, 20)]
    [int]$Rounds = 3,
    [ValidateRange(10, 3600)]
    [int]$Seconds = 60,
    [string]$Output,
    [switch]$SkipBuild
)

chcp 65001 > $null
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'

# 每一段開頭這麼多秒不算。
$Settling = 4
# 一段結束之後最多再等這麼久，demo 還沒結束就當成卡住。
$ExitLimitSeconds = 60
# 電腦閒著時整體的 CPU 使用率低於這個（%）；超過就提醒數字不準。
$QuietPercent = 15

$Phases = @(
    [pscustomobject]@{ Name = '主視窗開著'; Step = 'window' }
    [pscustomobject]@{ Name = '收在系統匣'; Step = 'tray' }
    [pscustomobject]@{ Name = '主視窗再打開'; Step = 'window' }
    [pscustomobject]@{ Name = '連續捲動'; Step = 'scroll' }
    [pscustomobject]@{ Name = '再收到系統匣'; Step = 'tray' }
)

$Workspace = Split-Path -Parent $PSScriptRoot
$Demo = Join-Path $Workspace 'target\release\examples\demo.exe'
if (-not $Output) {
    $Output = Join-Path $Workspace ('target\measure-{0:yyyyMMdd-HHmmss}.md' -f (Get-Date))
}

if (-not $SkipBuild) {
    Push-Location $Workspace
    try {
        cargo build -p iigy-app --release --locked --example demo
        if ($LASTEXITCODE -ne 0) { throw "建置失敗（結束碼 $LASTEXITCODE）" }
    }
    finally { Pop-Location }
}
if (-not (Test-Path -LiteralPath $Demo)) { throw "找不到 $Demo，請不要加 -SkipBuild" }

# 目前這個行程的記憶體。PROCESS_MEMORY_COUNTERS_EX2 要 Windows 10 22H2 以後；效能計數器也查得到，但問一次要好幾百毫秒。
Add-Type -Namespace Iigy -Name Memory -MemberDefinition @'
[StructLayout(LayoutKind.Sequential)]
public struct Counters {
    public uint Size, PageFaults;
    public UIntPtr PeakWorkingSet, WorkingSet, PeakPagedPool, PagedPool, PeakNonPagedPool, NonPagedPool, Pagefile, PeakPagefile;
    public UIntPtr Private, PrivateWorkingSet;
    public ulong SharedCommit;
}
[DllImport("kernel32", SetLastError = true)]
public static extern bool K32GetProcessMemoryInfo(IntPtr process, ref Counters counters, uint size);
'@

function Get-Median([double[]]$Values) {
    if (-not $Values) { return [double]::NaN }
    $sorted = @($Values | Sort-Object)
    $middle = [Math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2) { return $sorted[$middle] }
    ($sorted[$middle - 1] + $sorted[$middle]) / 2
}

# 目前的記憶體與用掉的 CPU 時間；行程已經結束時是 $null。
function Get-Sample([Diagnostics.Process]$Process) {
    $Process.Refresh()
    if ($Process.HasExited) { return }
    $counters = [Iigy.Memory+Counters]::new()
    $counters.Size = [Runtime.InteropServices.Marshal]::SizeOf($counters)
    if (-not [Iigy.Memory]::K32GetProcessMemoryInfo($Process.Handle, [ref]$counters, $counters.Size)) {
        if ($Process.HasExited) { return }
        throw '問不到記憶體用量（要 Windows 10 22H2 以後）'
    }
    [pscustomobject]@{
        Private = [double]$counters.Private.ToUInt64() / 1MB
        TaskManager = [double]$counters.PrivateWorkingSet.ToUInt64() / 1MB
        Handles = $Process.HandleCount
        CpuSeconds = $Process.TotalProcessorTime.TotalSeconds
        At = [Diagnostics.Stopwatch]::GetTimestamp() / [double][Diagnostics.Stopwatch]::Frequency
    }
}

function Measure-Round([int]$Round) {
    $steps = $Phases | ForEach-Object { '{0}={1}' -f $_.Step, $Seconds }
    $start = [Diagnostics.ProcessStartInfo]::new($Demo, "$Runs $($steps -join ' ')")
    $start.RedirectStandardOutput = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $start.UseShellExecute = $false
    $process = [Diagnostics.Process]::Start($start)
    $lines = [Collections.Concurrent.ConcurrentQueue[string]]::new()
    $reader = Register-ObjectEvent $process OutputDataReceived -MessageData $lines -Action {
        if ($null -ne $EventArgs.Data) { $Event.MessageData.Enqueue($EventArgs.Data) }
    }
    try {
        $process.BeginOutputReadLine()
        $result = [ordered]@{ Round = $Round; Shown = [double]::NaN; Loaded = [double]::NaN; Phases = @() }
        $samples = @($Phases | ForEach-Object { , [Collections.Generic.List[object]]::new() })
        $phase = -1
        $phaseStarted = [Diagnostics.Stopwatch]::StartNew()
        $limit = [Diagnostics.Stopwatch]::StartNew()
        while (-not $process.HasExited) {
            if ($limit.Elapsed.TotalSeconds -gt $Seconds * $Phases.Count + $ExitLimitSeconds) {
                $process.Kill()
                throw "第 $Round 輪沒有在時間內結束"
            }
            $line = $null
            while ($lines.TryDequeue([ref]$line)) {
                if ($line -match '^啟動 (\d+) 毫秒  主視窗露出來') { $result.Shown = [double]$Matches[1] }
                elseif ($line -match '^啟動 (\d+) 毫秒  第一份快照畫好') { $result.Loaded = [double]$Matches[1] }
                elseif ($line -match '^\s*[\d.]+ 秒  (Window|Tray|Scroll)\(') {
                    $phase++
                    $phaseStarted.Restart()
                    Write-Verbose "第 $Round 輪：$($Phases[$phase].Name)"
                }
            }
            if ($phase -ge 0 -and $phaseStarted.Elapsed.TotalSeconds -ge $Settling) {
                $sample = Get-Sample $process
                if ($sample) { $samples[$phase].Add($sample) }
            }
            Start-Sleep -Milliseconds 1000
        }
        if ($process.ExitCode -ne 0) { throw "第 $Round 輪失敗（結束碼 $($process.ExitCode)）" }
        for ($index = 0; $index -lt $Phases.Count; $index++) {
            $taken = $samples[$index]
            if ($taken.Count -lt 2) { throw "第 $Round 輪「$($Phases[$index].Name)」取樣不夠" }
            $first, $last = $taken[0], $taken[$taken.Count - 1]
            $result.Phases += [pscustomobject]@{
                Name = $Phases[$index].Name
                Private = Get-Median $taken.Private
                TaskManager = Get-Median $taken.TaskManager
                Handles = Get-Median $taken.Handles
                Cpu = 100 * ($last.CpuSeconds - $first.CpuSeconds) / ($last.At - $first.At)
            }
        }
        [pscustomobject]$result
    }
    finally {
        Unregister-Event -SourceIdentifier $reader.Name
        Remove-Job $reader -Force
        if (-not $process.HasExited) { $process.Kill() }
        $process.Dispose()
    }
}

$load = (Get-CimInstance Win32_Processor | Measure-Object LoadPercentage -Average).Average
$system = Get-CimInstance Win32_OperatingSystem
if ($load -gt $QuietPercent) {
    Write-Warning ('電腦現在很忙（CPU {0:N0}%），量出來的數字不準。' -f $load)
}

$results = 1..$Rounds | ForEach-Object { Measure-Round $_ }

$report = [Collections.Generic.List[string]]::new()
$report.Add("# IsItGreenYet Rust 版：$Runs 筆 run，$Rounds 輪，每段 $Seconds 秒")
$report.Add('')
$report.Add(('{0:yyyy-MM-dd HH:mm}，{1}（組建 {2}），demo.exe {3:N1} MB，開始前 CPU {4:N0}%、可用記憶體 {5:N1} GB。' -f
        (Get-Date), $system.Caption, $system.BuildNumber, ((Get-Item $Demo).Length / 1MB), $load,
        ($system.FreePhysicalMemory / 1MB)))
$report.Add('')
$report.Add('| 狀態 | 私有位元組 | 工作管理員 | CPU（一個核心） | 控制代碼 |')
$report.Add('|---|---|---|---|---|')
for ($index = 0; $index -lt $Phases.Count; $index++) {
    $phase = @($results | ForEach-Object { $_.Phases[$index] })
    $report.Add(('| {0} | {1:N1} MB | {2:N1} MB | {3:N2}% | {4:N0} |' -f $Phases[$index].Name,
            (Get-Median $phase.Private), (Get-Median $phase.TaskManager), (Get-Median $phase.Cpu), (Get-Median $phase.Handles)))
}
$report.Add('')
$report.Add('| 啟動，毫秒 | 主視窗露出來 | 第一份快照畫好 |')
$report.Add('|---|---|---|')
foreach ($result in $results) {
    $report.Add(('| 第 {0} 輪 | {1:N0} | {2:N0} |' -f $result.Round, $result.Shown, $result.Loaded))
}

[IO.File]::WriteAllLines($Output, $report, [Text.UTF8Encoding]::new($false))
$report
"`n存在 $Output"
