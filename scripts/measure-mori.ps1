param(
    [switch]$SkipBuild,
    [switch]$SkipTimings,
    [ValidateRange(1, 9)][int]$Runs = 3,
    [ValidateRange(10, 120)][int]$IdleSeconds = 20,
    [ValidateRange(5, 120)][int]$StreamSeconds = 10,
    [string]$JsonPath,
    [string]$Before,
    [string]$Screenshots
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$appPort = 4200
$windowPlace = @{ x = 120; y = 60; width = 1440; height = 900; maximized = $false }
$firstChatRow = @{ x = 120; y = 188 }
$settleSeconds = 6
$chatsStreaming = 4
$deltasPerSecond = 60
$cores = [Environment]::ProcessorCount
$programs = @('kratos-app', 'kratos-engine', 'kratos-client', 'fake-codex', 'fake-claude', 'fake-acp', 'fake-gh')

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Drawing;
using System.Runtime.InteropServices;

public static class MoriProbe {
    [StructLayout(LayoutKind.Sequential)]
    public struct Accounting {
        public long UserTime, KernelTime, PeriodUserTime, PeriodKernelTime;
        public uint PageFaults, Processes, ActiveProcesses, TerminatedProcesses;
    }
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern IntPtr CreateJobObject(IntPtr security, string name);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool QueryInformationJobObject(IntPtr job, int kind, out Accounting info, int size, IntPtr returned);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool QueryProcessCycleTime(IntPtr process, out ulong cycles);
    [DllImport("kernel32.dll")] static extern bool QueryThreadCycleTime(IntPtr thread, out ulong cycles);
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentThread();
    [DllImport("user32.dll", SetLastError = true)] static extern bool PostMessage(IntPtr window, uint message, IntPtr word, IntPtr place);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr window, IntPtr target, uint flags);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window, int command);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr window);

    public static IntPtr Contain(IntPtr process) {
        IntPtr job = CreateJobObject(IntPtr.Zero, null);
        if (job == IntPtr.Zero || !AssignProcessToJobObject(job, process)) throw new Win32Exception();
        return job;
    }
    public static Accounting Account(IntPtr job) {
        Accounting info;
        if (!QueryInformationJobObject(job, 1, out info, Marshal.SizeOf(typeof(Accounting)), IntPtr.Zero)) throw new Win32Exception();
        return info;
    }
    static readonly double CyclesPerSecond = Calibrate();
    static double Calibrate() {
        double fastest = 0;
        for (int round = 0; round < 10; round++) {
            ulong before, after;
            Stopwatch clock = Stopwatch.StartNew();
            QueryThreadCycleTime(GetCurrentThread(), out before);
            while (clock.ElapsedMilliseconds < 50) { }
            QueryThreadCycleTime(GetCurrentThread(), out after);
            fastest = Math.Max(fastest, (after - before) / clock.Elapsed.TotalSeconds);
        }
        return fastest;
    }
    public static double BusySeconds(IntPtr process) {
        ulong cycles;
        if (!QueryProcessCycleTime(process, out cycles)) throw new Win32Exception();
        return cycles / CyclesPerSecond;
    }
    public static double Scale(IntPtr window) { return GetDpiForWindow(window) / 96.0; }
    public static void Click(IntPtr window, double x, double y) {
        double scale = Scale(window);
        IntPtr place = (IntPtr)(((int)(y * scale) << 16) | ((int)(x * scale) & 0xFFFF));
        PostMessage(window, 0x0200, IntPtr.Zero, place);
        PostMessage(window, 0x0201, (IntPtr)1, place);
        PostMessage(window, 0x0202, IntPtr.Zero, place);
    }
    public static void Capture(IntPtr window, string path) {
        Rect rect;
        GetClientRect(window, out rect);
        using (Bitmap picture = new Bitmap(Math.Max(1, rect.Right), Math.Max(1, rect.Bottom)))
        using (Graphics canvas = Graphics.FromImage(picture)) {
            IntPtr target = canvas.GetHdc();
            PrintWindow(window, target, 3);
            canvas.ReleaseHdc(target);
            picture.Save(path);
        }
    }
}
'@

function Invoke-Cargo([string[]]$Arguments) {
    & cargo @Arguments
    if ($LASTEXITCODE -ne 0) { throw "cargo $($Arguments -join ' ') failed" }
}

function Invoke-Client([string[]]$Arguments) {
    $said = & (Join-Path $bin 'kratos-client.exe') @Arguments
    if ($LASTEXITCODE -ne 0) { throw "kratos-client $($Arguments -join ' ') failed" }
    $said | Select-Object -Last 1 | ConvertFrom-Json
}

function Start-Engine([string]$EngineHome, [int]$Port) {
    New-Item -ItemType Directory -Path $EngineHome -Force | Out-Null
    $env:KRATOS_HOME = $EngineHome
    $env:KRATOS_PORT = "$Port"
    $env:FAKE_CODEX_CONTROL_FILE = Join-Path $EngineHome 'fake-codex-control'
    $stdout = Join-Path $EngineHome 'stdout.log'
    $stderr = Join-Path $EngineHome 'stderr.log'
    $process = Start-Process -FilePath (Join-Path $bin 'kratos-engine.exe') -WorkingDirectory $probeHome -WindowStyle Hidden -PassThru -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $script:started += $process
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    while ($true) {
        $announced = Get-Content -LiteralPath $stdout -Raw -ErrorAction SilentlyContinue
        if ($announced -match 'listening on (http://127.0.0.1:\d+)') { break }
        if ($process.HasExited -or [DateTime]::UtcNow -ge $deadline) { throw (Get-Content -LiteralPath $stderr -Raw) }
        Start-Sleep -Milliseconds 20
    }
    [pscustomobject]@{ Process = $process; Url = $Matches[1]; Control = $env:FAKE_CODEX_CONTROL_FILE }
}

function Start-App([string]$Wallpaper) {
    $settings = @{ window = $windowPlace; notices = @() }
    $arguments = @('--project', "`"$project`"")
    if ($Wallpaper) {
        $settings.wallpaperLook = @{ inChats = 'shown'; blur = 8 }
        $arguments += @('--wallpaper', "`"$Wallpaper`"")
    }
    $json = $settings | ConvertTo-Json -Depth 4
    [IO.File]::WriteAllText((Join-Path $env:KRATOS_HOME 'app-settings.json'), $json)
    $process = Start-Process -FilePath (Join-Path $bin 'kratos-app.exe') -ArgumentList $arguments -WorkingDirectory $probeHome -PassThru
    $script:started += $process
    $job = [MoriProbe]::Contain($process.Handle)
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    do {
        if ($process.HasExited -or [DateTime]::UtcNow -ge $deadline) { throw 'The Kratos window did not open' }
        Start-Sleep -Milliseconds 100
        $process.Refresh()
    } while ($process.MainWindowHandle -eq [IntPtr]::Zero)
    [MoriProbe]::SetForegroundWindow($process.MainWindowHandle) | Out-Null
    Start-Sleep -Seconds $settleSeconds
    [pscustomobject]@{ Process = $process; Window = $process.MainWindowHandle; Job = $job }
}

function Start-Stage([string]$StageHome) {
    $script:engine = Start-Engine $StageHome $appPort
    $workspace = (Invoke-Client @('--url', $engine.Url, 'create-workspace', 'Bench', $project)).body.id
    $made = @(foreach ($chat in 1..$chatsStreaming) { (Invoke-Client @('--url', $engine.Url, 'create-thread', $workspace, "Chat $chat", 'codex')).body.id })
    if (@($made | Where-Object { $_ }).Count -ne $chatsStreaming) { throw 'The chats were not made' }
    foreach ($chat in $made[($chatsStreaming - 1)..0]) {
        Invoke-Client @('--url', $engine.Url, 'bench-stream', $engine.Control, '--thread', $chat, '--seconds', '2', '--per-second', '400') | Out-Null
    }
    $made
}

function Stop-App($App) {
    $App.Process.CloseMainWindow() | Out-Null
    if (-not $App.Process.WaitForExit(5000)) { $App.Process.Kill(); $App.Process.WaitForExit() }
}

function Open-FirstChat($App) {
    $before = [MoriProbe]::Account($App.Job).Processes
    [MoriProbe]::Click($App.Window, $firstChatRow.x, $firstChatRow.y)
    Start-Sleep -Seconds $settleSeconds
    if ([MoriProbe]::Account($App.Job).Processes -le $before) { throw 'The chat did not open: no git reading started' }
}

function Get-Fakes {
    $children = Get-CimInstance Win32_Process -Filter "ParentProcessId=$($engine.Process.Id)"
    @($children | Where-Object Name -like 'fake-*' | ForEach-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue })
}

function Get-CpuSeconds($Processes) {
    $total = 0.0
    foreach ($process in $Processes) { $total += [MoriProbe]::BusySeconds($process.Handle) }
    $total
}

function Get-Usage($Processes, [double]$CpuSeconds, [double]$Seconds) {
    $working = 0; $private = 0
    foreach ($process in $Processes) { $process.Refresh(); $working += $process.WorkingSet64; $private += $process.PrivateMemorySize64 }
    [ordered]@{
        processes = @($Processes).Count
        cpuOneCorePercent = [math]::Round(100 * $CpuSeconds / $Seconds, 2)
        cpuTotalPercent = [math]::Round(100 * $CpuSeconds / $Seconds / $cores, 3)
        workingSetMb = [math]::Round($working / 1MB, 1)
        privateMb = [math]::Round($private / 1MB, 1)
    }
}

function Watch-Gpu([int]$ProcessId, [int]$Seconds) {
    $paths = @("\GPU Engine(pid_${ProcessId}_*engtype_3D)\Utilization Percentage", "\GPU Process Memory(pid_${ProcessId}_*)\Dedicated Usage")
    $clock = [Diagnostics.Stopwatch]::StartNew()
    try {
        $samples = (Get-Counter -Counter $paths -SampleInterval $Seconds -MaxSamples 1).CounterSamples
        $busy = ($samples | Where-Object Path -like '*utilization percentage' | Measure-Object CookedValue -Sum).Sum
        $memory = ($samples | Where-Object Path -like '*dedicated usage' | Measure-Object CookedValue -Sum).Sum
        [ordered]@{ busyPercent = [math]::Round($busy, 2); dedicatedMb = [math]::Round($memory / 1MB, 1) }
    } catch {
        $left = $Seconds * 1000 - $clock.ElapsedMilliseconds
        if ($left -gt 0) { Start-Sleep -Milliseconds $left }
        $null
    }
}

function Measure-Scenario([string]$Name, $App, [int]$Seconds = $IdleSeconds) {
    if ($Screenshots) { [MoriProbe]::Capture($App.Window, (Join-Path $Screenshots "$Name.png")) }
    $groups = @{ app = @($App.Process); engine = @($engine.Process); fakes = @(Get-Fakes) }
    $minimized = [MoriProbe]::IsIconic($App.Window)
    $focused = [MoriProbe]::GetForegroundWindow() -eq $App.Window
    $before = @{}
    foreach ($group in $groups.Keys) { $before[$group] = Get-CpuSeconds $groups[$group] }
    $App.Process.Refresh()
    $appTicks = $App.Process.TotalProcessorTime.TotalSeconds
    $jobBefore = [MoriProbe]::Account($App.Job)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $gpu = Watch-Gpu $App.Process.Id $Seconds
    $elapsed = $clock.Elapsed.TotalSeconds
    $spent = @{}
    foreach ($group in $groups.Keys) { $spent[$group] = (Get-CpuSeconds $groups[$group]) - $before[$group] }
    $jobAfter = [MoriProbe]::Account($App.Job)
    $App.Process.Refresh()
    $appTicks = $App.Process.TotalProcessorTime.TotalSeconds - $appTicks
    $treeSeconds = ($jobAfter.UserTime + $jobAfter.KernelTime - $jobBefore.UserTime - $jobBefore.KernelTime) / 1e7
    $helperSeconds = [math]::Max(0.0, $treeSeconds - $appTicks)
    $focusedAfter = [MoriProbe]::GetForegroundWindow() -eq $App.Window
    [ordered]@{
        scenario = $Name
        seconds = [math]::Round($elapsed, 1)
        window = [ordered]@{ minimized = $minimized; focused = ($focused -and $focusedAfter) }
        appTickCpuOneCorePercent = [math]::Round(100 * $appTicks / $elapsed, 2)
        app = Get-Usage $groups.app $spent.app $elapsed
        appChildren = [ordered]@{
            startedPerMinute = [math]::Round(60 * ($jobAfter.Processes - $jobBefore.Processes) / $elapsed, 1)
            cpuOneCorePercent = [math]::Round(100 * $helperSeconds / $elapsed, 2)
        }
        appGpu = $gpu
        engine = Get-Usage $groups.engine $spent.engine $elapsed
        fakeAgents = Get-Usage $groups.fakes $spent.fakes $elapsed
    }
}

function Measure-Streaming([string]$Name, $App, [string[]]$Chats) {
    $lasts = $StreamSeconds + 8
    $arguments = @('--url', $engine.Url, 'bench-stream', "`"$($engine.Control)`"", '--seconds', "$lasts", '--per-second', "$deltasPerSecond")
    foreach ($chat in $Chats) { $arguments += @('--thread', $chat) }
    $said = Join-Path $probeHome "$Name.json"
    $failed = Join-Path $probeHome "$Name.err"
    $driver = Start-Process -FilePath (Join-Path $bin 'kratos-client.exe') -ArgumentList $arguments -WindowStyle Hidden -PassThru -RedirectStandardOutput $said -RedirectStandardError $failed
    $driver.Handle | Out-Null
    $script:started += $driver
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    while ((Get-Content -LiteralPath $said -Raw) -notmatch 'streaming') {
        if ($driver.HasExited -or [DateTime]::UtcNow -ge $deadline) { throw "Streaming never began: $(Get-Content -LiteralPath $failed -Raw)" }
        Start-Sleep -Milliseconds 50
    }
    Start-Sleep -Seconds 2
    $result = Measure-Scenario $Name $App $StreamSeconds
    if ($driver.HasExited) { throw "The agents stopped before $Name was measured: $(Get-Content -LiteralPath $failed -Raw)" }
    if (-not $driver.WaitForExit(20000) -or $driver.ExitCode -ne 0) { throw "Streaming failed: $(Get-Content -LiteralPath $failed -Raw)" }
    $result.stream = Get-Content -LiteralPath $said | Select-Object -Last 1 | ConvertFrom-Json
    $result
}

function New-Project([string]$Folder) {
    New-Item -ItemType Directory -Path $Folder | Out-Null
    foreach ($number in 1..60) { [IO.File]::WriteAllText((Join-Path $Folder "file-$number.rs"), ("fn line() {}`n" * 40)) }
    $identity = @('-c', 'user.name=Bench', '-c', 'user.email=bench@example.invalid', '-c', 'commit.gpgsign=false', '-c', 'core.autocrlf=false')
    foreach ($step in @(@('init', '--quiet', '--initial-branch=main'), @('add', '.'), @('commit', '--quiet', '-m', 'first'), @('switch', '--quiet', '--create', 'side-work'))) {
        & git -C $Folder @identity @step
        if ($LASTEXITCODE -ne 0) { throw 'The synthetic project could not be made' }
    }
    foreach ($number in 1..5) { [IO.File]::AppendAllText((Join-Path $Folder "file-$number.rs"), "fn more() {}`n") }
    [IO.File]::WriteAllText((Join-Path $Folder 'untracked.rs'), "fn new() {}`n")
}

function New-Wallpaper([string]$Path) {
    $picture = New-Object Drawing.Bitmap 3840, 2160
    $canvas = [Drawing.Graphics]::FromImage($picture)
    $area = New-Object Drawing.Rectangle 0, 0, 3840, 2160
    $brush = New-Object Drawing.Drawing2D.LinearGradientBrush $area, ([Drawing.Color]::MidnightBlue), ([Drawing.Color]::DarkOrange), 35
    $canvas.FillRectangle($brush, $area)
    $picture.Save($Path)
    $brush.Dispose(); $canvas.Dispose(); $picture.Dispose()
}

function Invoke-PerfTests([string[]]$Which) {
    $lines = & cargo test --release -p kratos-app --locked @Which --nocapture --test-threads=1
    if ($LASTEXITCODE -ne 0) { throw "The perf tests failed: $($lines -join "`n")" }
    $lines
}

function Read-WorkCounts([string[]]$Lines) {
    foreach ($line in $Lines) {
        if ($line -notmatch 'work-count (.+): (.*)$') { continue }
        $counts = [ordered]@{ scenario = $Matches[1] }
        foreach ($pair in ($Matches[2] -split ' ' | Where-Object { $_ })) {
            $name, $number = $pair -split '='
            $counts[$name] = [int]$number
        }
        [pscustomobject]$counts
    }
}

function Read-Timings([string[]]$Lines) {
    @($Lines | Where-Object { $_ -match '^perf-result \{' } | ForEach-Object { $_.Substring(12) | ConvertFrom-Json })
}

function Get-Named($Rows, [string]$Name) {
    $found = @($Rows | Where-Object { $_.scenario -eq $Name })
    if ($found.Count -ne 1) { throw "Expected one result named '$Name', found $($found.Count)" }
    $found[0]
}

function Get-RunHeadlines($Run) {
    $labels = [ordered]@{
        'idle-home' = 'Idle on Home'; 'idle-chat' = 'Idle with a chat open'; 'minimized-chat' = 'Minimized with a chat open'
        'stream-1' = 'Streaming, 1 agent'; 'stream-4' = 'Streaming, 4 agents'
        'wallpaper-idle-chat' = 'Wallpaper on, idle chat'; 'wallpaper-stream-1' = 'Wallpaper on, 1 agent streaming'
    }
    foreach ($name in $labels.Keys) {
        $row = Get-Named $Run.processes $name
        $label = $labels[$name]
        [pscustomobject]@{ metric = "$label - app CPU"; unit = '% of one core'; value = $row.app.cpuOneCorePercent }
        [pscustomobject]@{ metric = "$label - app + git helpers CPU"; unit = '% of one core'; value = [math]::Round($row.app.cpuOneCorePercent + $row.appChildren.cpuOneCorePercent, 2) }
        [pscustomobject]@{ metric = "$label - helper processes started (git, its launcher and console)"; unit = 'per minute'; value = $row.appChildren.startedPerMinute }
        [pscustomobject]@{ metric = "$label - app RAM (working set)"; unit = 'MB'; value = $row.app.workingSetMb }
        [pscustomobject]@{ metric = "$label - app RAM (private)"; unit = 'MB'; value = $row.app.privateMb }
        [pscustomobject]@{ metric = "$label - engine CPU"; unit = '% of one core'; value = $row.engine.cpuOneCorePercent }
        [pscustomobject]@{ metric = "$label - engine RAM (private)"; unit = 'MB'; value = $row.engine.privateMb }
    }
    foreach ($timing in $Run.timings | Where-Object { $_.frames }) {
        foreach ($part in 'p50', 'p95', 'p99') {
            [pscustomobject]@{ metric = "$($timing.scenario) - frame $part"; unit = 'ms'; value = $timing."${part}Ms" }
        }
    }
    foreach ($soak in $Run.timings | Where-Object { $_.rounds }) {
        foreach ($moment in 'before', 'peak', 'backAtHome', 'chatsRemoved') {
            [pscustomobject]@{ metric = "memory soak - $moment (private)"; unit = 'MB'; value = $soak.$moment.privateMb }
        }
    }
    foreach ($part in 'p50', 'p95', 'p99') {
        [pscustomobject]@{ metric = "engine turn dispatch - $part"; unit = 'ms'; value = $Run.engineTurns.timing.dispatch."${part}Ms" }
    }
}

function Get-Headlines($AllRuns, $WorkCounts) {
    $values = @($AllRuns | ForEach-Object { Get-RunHeadlines $_ })
    $grouped = $values | Group-Object metric
    foreach ($metric in ($values | Select-Object -ExpandProperty metric -Unique)) {
        $rows = ($grouped | Where-Object Name -eq $metric).Group
        $sorted = @($rows | ForEach-Object { [double]$_.value } | Sort-Object)
        $middle = ($sorted[[math]::Floor(($sorted.Count - 1) / 2)] + $sorted[[math]::Ceiling(($sorted.Count - 1) / 2)]) / 2
        [pscustomobject]@{ metric = $metric; unit = $rows[0].unit; value = [math]::Round($middle, 3); lowest = $sorted[0]; highest = $sorted[-1] }
    }
    foreach ($counts in $WorkCounts) {
        foreach ($counted in $counts.PSObject.Properties | Where-Object Name -ne 'scenario') {
            [pscustomobject]@{ metric = "$($counts.scenario) - $($counted.Name)"; unit = 'count'; value = $counted.Value; lowest = $counted.Value; highest = $counted.Value }
        }
    }
}

function Compare-Headlines($Earlier, $Now) {
    $scenarios = @($Now.workCounts | ForEach-Object scenario)
    $repeated = $Earlier.settings.runs -gt 1 -and $Now.settings.runs -gt 1
    foreach ($old in $Earlier.headlines) {
        $new = $Now.headlines | Where-Object { $_.metric -eq $old.metric }
        if (-not $new) {
            $scenario = $old.metric -replace ' - [^-]+$'
            if ($old.unit -ne 'count' -or $scenarios -notcontains $scenario) { Write-Warning "No new value for '$($old.metric)'"; continue }
            $new = [pscustomobject]@{ value = 0; lowest = 0; highest = 0 }
        }
        $change = if ($old.value -ne 0) { '{0:+0.0;-0.0;0.0}%' -f (100 * ($new.value - $old.value) / $old.value) } else { '' }
        [pscustomobject]@{
            Metric = $old.metric; Unit = $old.unit; Before = $old.value; After = $new.value; Change = $change
            'Outside run-to-run range' = if ($repeated) { $new.highest -lt $old.lowest -or $new.lowest -gt $old.highest } else { 'needs 2+ runs' }
        }
    }
}

function Show-Summary($Report) {
    $machine = $Report.machine
    Write-Host "`nMori $($Report.commit) ($($Report.build.profile), $($Report.build.rustc)); $($Report.build.uncommittedFiles) uncommitted files"
    Write-Host "$($machine.cpu), $($machine.logicalCores) threads, $($machine.ramGb) GB RAM, $($machine.gpu), $($machine.display), $($machine.platform), power plan $($machine.powerPlan)"
    Write-Host "Median of $($Report.settings.runs) runs. Other programs used $($machine.cpuBusyBeforePercent)% of all cores before the run."
    foreach ($run in $Report.runs) {
        $run.processes | Format-Table -AutoSize @{ n = 'kratos-app'; e = { $_.scenario } },
            @{ n = 'Focused'; e = { $_.window.focused } }, @{ n = 'CPU%'; e = { $_.app.cpuOneCorePercent } },
            @{ n = 'CPU% of all cores'; e = { $_.app.cpuTotalPercent } }, @{ n = 'Working MB'; e = { $_.app.workingSetMb } },
            @{ n = 'Private MB'; e = { $_.app.privateMb } }, @{ n = 'GPU%'; e = { $_.appGpu.busyPercent } },
            @{ n = 'VRAM MB'; e = { $_.appGpu.dedicatedMb } }, @{ n = 'Git CPU%'; e = { $_.appChildren.cpuOneCorePercent } },
            @{ n = 'Helper starts/min'; e = { $_.appChildren.startedPerMinute } } | Out-String -Width 200 | Write-Host
        $run.processes | Format-Table -AutoSize @{ n = 'kratos-engine and fake agents'; e = { $_.scenario } },
            @{ n = 'Engine CPU%'; e = { $_.engine.cpuOneCorePercent } }, @{ n = 'Engine working MB'; e = { $_.engine.workingSetMb } },
            @{ n = 'Engine private MB'; e = { $_.engine.privateMb } }, @{ n = 'Fakes'; e = { $_.fakeAgents.processes } },
            @{ n = 'Fakes CPU%'; e = { $_.fakeAgents.cpuOneCorePercent } }, @{ n = 'Fakes working MB'; e = { $_.fakeAgents.workingSetMb } },
            @{ n = 'Fakes private MB'; e = { $_.fakeAgents.privateMb } } | Out-String -Width 200 | Write-Host
    }
    Write-Host 'Headlines. CPU% is of one core; frame times are CPU layout and paint, without the GPU.'
    $Report.headlines | Where-Object unit -ne 'count' | Format-Table metric, unit, value, lowest, highest -AutoSize | Out-String -Width 200 | Write-Host
    foreach ($counts in $Report.workCounts) {
        $done = $counts.PSObject.Properties | Where-Object Name -ne 'scenario' | ForEach-Object { "$($_.Name)=$($_.Value)" }
        Write-Host "$($counts.scenario): $($done -join ' ')"
    }
}

if (Get-NetTCPConnection -LocalPort $appPort -State Listen -ErrorAction SilentlyContinue) {
    throw "Something is listening on port $appPort. The window always talks to the engine there, so close Kratos first."
}
$onDisk = { param($Path) if ($Path) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path) } }
$JsonPath = & $onDisk $JsonPath
$Screenshots = & $onDisk $Screenshots
$earlier = if ($Before) { Get-Content -LiteralPath $Before -Raw | ConvertFrom-Json }
$rustc = & rustc --version
$powerPlan = (powercfg /getactivescheme) -replace '^.*\((.+)\)\s*$', '$1'
Push-Location $repo
$probeHome = Join-Path ([IO.Path]::GetTempPath()) ('kratos-mori-bench-' + [guid]::NewGuid())
$bin = Join-Path $probeHome 'bin'
$project = Join-Path $probeHome 'project'
$started = @()
$previous = @{}
$isolated = @('KRATOS_HOME', 'KRATOS_PORT', 'KRATOS_PROJECT', 'KRATOS_WALLPAPER', 'KRATOS_URL', 'FAKE_CODEX_CONTROL_FILE', 'CODEX_EXE', 'CLAUDE_EXE', 'AGY_EXE', 'GH_EXE', 'CODEX_HOME', 'CLAUDE_CONFIG_DIR', 'HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'PATH')
foreach ($name in $isolated) { $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process') }
try {
    $target = (& cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json).target_directory
    if (-not $SkipBuild) {
        Invoke-Cargo @('build', '--release', '--locked', '-p', 'kratos-app', '-p', 'kratos-engine', '-p', 'kratos-client', '-p', 'fake-agents')
        if (-not $SkipTimings) { Invoke-Cargo @('test', '--release', '--locked', '-p', 'kratos-app', '--no-run') }
    }
    New-Item -ItemType Directory -Path $bin -Force | Out-Null
    if ($Screenshots) { New-Item -ItemType Directory -Path $Screenshots -Force | Out-Null }
    foreach ($program in $programs) {
        $built = Join-Path $target "release/$program.exe"
        if (-not (Test-Path -LiteralPath $built)) { throw "Missing $built. Run without -SkipBuild first" }
        Copy-Item -LiteralPath $built -Destination $bin
    }
    $busy = (Get-Counter '\Processor(_Total)\% Processor Time' -SampleInterval 3).CounterSamples[0].CookedValue
    $timingRuns = @()
    $workCounts = @()
    if (-not $SkipTimings) {
        $workCounts = @(Read-WorkCounts (Invoke-PerfTests @('shell::perf::', '--')))
        foreach ($number in 1..$Runs) {
            $lines = Invoke-PerfTests @('perf::timings', '--', '--ignored')
            if ($number -eq 1) { $workCounts += @(Read-WorkCounts $lines) }
            $timingRuns += , (Read-Timings $lines)
        }
    }
    New-Project $project
    $picture = Join-Path $probeHome 'synthetic.png'
    New-Wallpaper $picture

    $userHome = Join-Path $probeHome 'user'
    New-Item -ItemType Directory -Path $userHome | Out-Null
    foreach ($name in @('HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'CODEX_HOME', 'CLAUDE_CONFIG_DIR')) { [Environment]::SetEnvironmentVariable($name, $userHome, 'Process') }
    foreach ($name in @('KRATOS_PROJECT', 'KRATOS_WALLPAPER', 'KRATOS_URL')) { [Environment]::SetEnvironmentVariable($name, $null, 'Process') }
    $env:CODEX_EXE = Join-Path $bin 'fake-codex.exe'
    $env:CLAUDE_EXE = Join-Path $bin 'fake-claude.exe'
    $env:AGY_EXE = Join-Path $bin 'fake-acp.exe'
    $env:GH_EXE = Join-Path $bin 'fake-gh.exe'
    $env:PATH = (Split-Path -Parent (Get-Command git).Source) + ";$env:SystemRoot\System32;$env:SystemRoot;$env:SystemRoot\System32\WindowsPowerShell\v1.0"

    $allRuns = @()
    foreach ($number in 1..$Runs) {
        Write-Host "Run $number of $Runs"
        $runHome = Join-Path $probeHome "run-$number"
        $turnEngine = Start-Engine (Join-Path $runHome 'turns') 0
        $turns = Invoke-Client @('--url', $turnEngine.Url, 'bench-turns', $turnEngine.Control)
        $turnEngine.Process.Refresh()
        $engineTurns = [ordered]@{ timing = $turns; engineWorkingSetMb = [math]::Round($turnEngine.Process.WorkingSet64 / 1MB, 1) }
        $turnEngine.Process.Kill(); $turnEngine.Process.WaitForExit()

        $scenarios = @()
        $chats = Start-Stage (Join-Path $runHome 'plain')
        $app = Start-App
        $scenarios += Measure-Scenario 'idle-home' $app
        Open-FirstChat $app
        $scenarios += Measure-Scenario 'idle-chat' $app
        [MoriProbe]::ShowWindow($app.Window, 6) | Out-Null
        Start-Sleep -Seconds 2
        $scenarios += Measure-Scenario 'minimized-chat' $app
        [MoriProbe]::ShowWindow($app.Window, 9) | Out-Null
        [MoriProbe]::SetForegroundWindow($app.Window) | Out-Null
        Start-Sleep -Seconds 2
        $scenarios += Measure-Streaming 'stream-1' $app $chats[0]
        $scenarios += Measure-Streaming 'stream-4' $app $chats
        Stop-App $app
        $engine.Process.Kill(); $engine.Process.WaitForExit()
        $chats = Start-Stage (Join-Path $runHome 'wallpaper')
        $app = Start-App $picture
        Open-FirstChat $app
        $scenarios += Measure-Scenario 'wallpaper-idle-chat' $app
        $scenarios += Measure-Streaming 'wallpaper-stream-1' $app $chats[0]
        Stop-App $app
        $engine.Process.Kill(); $engine.Process.WaitForExit()
        $allRuns += [ordered]@{ processes = $scenarios; timings = @($timingRuns)[$number - 1]; engineTurns = $engineTurns }
    }

    $graphics = Get-CimInstance Win32_VideoController | Select-Object -First 1
    $system = Get-CimInstance Win32_OperatingSystem
    $report = [ordered]@{
        commit = (& git -C $repo rev-parse --short=8 HEAD)
        measuredAt = [DateTime]::Now.ToString('s')
        build = [ordered]@{
            profile = 'cargo release profile'; rustc = $rustc
            uncommittedFiles = @(& git -C $repo status --porcelain).Count
        }
        settings = [ordered]@{ runs = $Runs; idleSeconds = $IdleSeconds; streamSeconds = $StreamSeconds; deltasPerSecond = $deltasPerSecond; window = '1440x900' }
        machine = [ordered]@{
            platform = "$($system.Caption) $($system.Version)"; logicalCores = $cores
            cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1 -ExpandProperty Name).Trim()
            ramGb = [math]::Round($system.TotalVisibleMemorySize / 1MB, 1)
            gpu = $graphics.Name
            display = "$($graphics.CurrentHorizontalResolution)x$($graphics.CurrentVerticalResolution) at $($graphics.CurrentRefreshRate) Hz"
            powerPlan = $powerPlan
            cpuBusyBeforePercent = [math]::Round($busy, 1)
        }
        runs = $allRuns; workCounts = $workCounts
    }
    $report = $report | ConvertTo-Json -Depth 10 | ConvertFrom-Json
    $report | Add-Member headlines @(Get-Headlines $report.runs $report.workCounts)
    $json = $report | ConvertTo-Json -Depth 10 -Compress
    if ($JsonPath) { [IO.File]::WriteAllText($JsonPath, $json) }
    Show-Summary $report
    if ($Before) {
        Write-Host 'Before and after'
        Compare-Headlines $earlier $report | Format-Table -AutoSize | Out-String -Width 200 | Write-Host
    }
    $json
} finally {
    Pop-Location
    foreach ($process in $started) {
        if (-not $process.HasExited) { $process.Kill(); $process.WaitForExit() }
    }
    foreach ($name in $isolated) { [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process') }
    $resolved = [IO.Path]::GetFullPath($probeHome)
    $tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
    if (-not $resolved.StartsWith($tempRoot, [StringComparison]::OrdinalIgnoreCase) -or
        -not (Split-Path -Leaf $resolved).StartsWith('kratos-mori-bench-')) { throw 'Unexpected benchmark cleanup path' }
    if (Test-Path -LiteralPath $resolved) {
        Start-Sleep -Milliseconds 500
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
