param(
    [switch]$SkipBuild,
    [switch]$ExitAfterVerify,
    [int]$TimeoutSeconds = 180
)
$ErrorActionPreference = 'Stop'

$repoRoot    = 'D:\gta6\Grand Theft Auto VI'
$framework   = Join-Path $repoRoot 'framework'
$dllSrc      = Join-Path $framework 'target\release\sixm_adapter_vodka.dll'
$asiDst      = Join-Path $repoRoot 'VodkaLauncher\mods\sixm_adapter_vodka.asi'
$vodkaDir    = Join-Path $repoRoot 'VodkaLauncher'
$vodkaExe    = Join-Path $vodkaDir 'vodka-launcher.exe'
$launcherExe = Join-Path $framework 'target\debug\sixm-launcher.exe'
$logFile     = Join-Path $env:LOCALAPPDATA 'LeonidaRP\staging\mods\sixm_adapter_vodka.log'
$spawnFile   = Join-Path $repoRoot 'examples\rp\config\spawn_points.json'

Write-Output '=== [1/6] Clean stop existing GTA VI / VODKA / SIXM processes ==='
Get-Process vodka, vodka-launcher, sixm-launcher -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 2

if (-not $SkipBuild) {
    Write-Output '=== [2/6] Build sixm-launcher & release sixm-adapter-vodka ==='
    Push-Location $framework
    try {
        cargo build -p sixm-launcher
        if ($LASTEXITCODE -ne 0) { throw "cargo build -p sixm-launcher failed ($LASTEXITCODE)" }
        cargo build --release -p sixm-adapter-vodka
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release -p sixm-adapter-vodka failed ($LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
}

Write-Output '=== [3/6] Deploy sixm_adapter_vodka.asi & reset log ==='
Copy-Item -Path $dllSrc -Destination $asiDst -Force
if (Test-Path $logFile) { Remove-Item -Path $logFile -Force -ErrorAction SilentlyContinue }
Write-Output ("DEPLOYED_ASI bytes=" + (Get-Item $asiDst).Length)

Write-Output '=== [4/6] Start sixm-launcher --dev-slice & vodka-launcher ==='
$srvProc = Start-Process -FilePath $launcherExe -ArgumentList '--dev-slice' -WorkingDirectory $repoRoot -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 2
$vlProc  = Start-Process -FilePath $vodkaExe -WorkingDirectory $vodkaDir -PassThru

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class WinFocus {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
}
"@

$clicked = $false
for ($i = 1; $i -le 20; $i++) {
    $p = Get-Process vodka-launcher -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
    if ($p) {
        $win = [System.Windows.Automation.AutomationElement]::FromHandle($p.MainWindowHandle)
        if ($win) {
            $c = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::NameProperty, 'PLAY')
            $b = $win.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $c)
            if ($b) {
                $b.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
                Write-Output ("INVOKED_PLAY_OK attempt=" + $i + " pid=" + $p.Id)
                $clicked = $true
                break
            }
        }
    }
    Start-Sleep -Seconds 1
}
if (-not $clicked) { throw 'PLAY button not found in vodka-launcher within 20s' }

Write-Output '=== [5/6] Monitor boot, auto-press title confirm (Enter/Space), wait for OnIdle + Auto-Teleport ==='
$sp = (Get-Content $spawnFile -Raw | ConvertFrom-Json).spawn_points[0]
$targetX = [double]$sp.position.x
$targetY = [double]$sp.position.y
$targetZ = [double]$sp.position.z
$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
$sawSpawn = $false
$sawIdle = $false
$teleported = $false
$titlePresses = 0
$wiggleCount = 0

while ((Get-Date) -lt $deadline) {
    $v = Get-Process vodka -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($v) {
        if (-not $sawSpawn -and (Test-Path $logFile)) {
            $logText = Get-Content $logFile -Raw -ErrorAction SilentlyContinue
            # Phase A: Post-shader-compile title screen ("Press X / Continue") -> send confirm keys
            if ($logText -match 'hooked script_tick!' -and -not ($logText -match 'kind=on_spawn')) {
                if ($v.MainWindowHandle -ne 0 -and ($titlePresses -lt 20)) {
                    [WinFocus]::ShowWindow($v.MainWindowHandle, 9) | Out-Null
                    [WinFocus]::SetForegroundWindow($v.MainWindowHandle) | Out-Null
                    Start-Sleep -Milliseconds 120
                    [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
                    Start-Sleep -Milliseconds 120
                    [System.Windows.Forms.SendKeys]::SendWait(' ')
                    Start-Sleep -Milliseconds 120
                    [System.Windows.Forms.SendKeys]::SendWait('x')
                    $titlePresses++
                    Write-Output ("TITLE_CONFIRM_SENT count=" + $titlePresses + " title='" + $v.MainWindowTitle + "'")
                }
            }
        }
        # Phase B: Spawned in home activity (bed / sofa / TV / toilet) -> wiggle Left/Right to stand up into OnIdle
        if ($sawSpawn -and -not $sawIdle -and $v.MainWindowHandle -ne 0 -and ($wiggleCount -lt 25)) {
            [WinFocus]::ShowWindow($v.MainWindowHandle, 9) | Out-Null
            [WinFocus]::SetForegroundWindow($v.MainWindowHandle) | Out-Null
            Start-Sleep -Milliseconds 100
            [System.Windows.Forms.SendKeys]::SendWait('a')
            Start-Sleep -Milliseconds 150
            [System.Windows.Forms.SendKeys]::SendWait('d')
            Start-Sleep -Milliseconds 150
            [System.Windows.Forms.SendKeys]::SendWait('{LEFT}')
            Start-Sleep -Milliseconds 150
            [System.Windows.Forms.SendKeys]::SendWait('{RIGHT}')
            $wiggleCount++
            Write-Output ("ACTIVITY_BREAKOUT_WIGGLE count=" + $wiggleCount)
        }
    }

    try {
        $ev = Invoke-RestMethod -Uri 'http://127.0.0.1:7777/api/events' -TimeoutSec 2
        foreach ($e in $ev.recent) {
            if ($e.kind -eq 'on_spawn' -and -not $sawSpawn) {
                $sawSpawn = $true
                Write-Output ("CALLBACK_OK kind=on_spawn pos=(" + $e.payload.position.x + "," + $e.payload.position.y + "," + $e.payload.position.z + ")")
            }
            if ($e.kind -eq 'on_idle' -and -not $sawIdle) {
                $sawIdle = $true
                Write-Output ("CALLBACK_OK kind=on_idle pos=(" + $e.payload.position.x + "," + $e.payload.position.y + "," + $e.payload.position.z + ")")
            }
        }
    } catch {}

    if ($sawIdle -and (Test-Path $logFile)) {
        $tail = Get-Content $logFile -Tail 5 -ErrorAction SilentlyContinue
        foreach ($line in $tail) {
            if ($line -match 'pos=\(([-\d\.]+),\s*([-\d\.]+),\s*([-\d\.]+)\)') {
                $dx = [math]::Abs([double]$Matches[1] - $targetX)
                $dy = [math]::Abs([double]$Matches[2] - $targetY)
                if ($dx -lt 2.0 -and $dy -lt 2.0) {
                    $teleported = $true
                    Write-Output ("SPAWN_TELEPORT_VERIFIED " + $line)
                    break
                }
            }
        }
    }

    if ($teleported) { break }
    Start-Sleep -Seconds 3
}

if (-not $teleported) {
    Write-Output ("PIPELINE_INCOMPLETE sawSpawn=" + $sawSpawn + " sawIdle=" + $sawIdle + " teleported=" + $teleported)
    exit 3
}

if ($ExitAfterVerify) {
    Write-Output '=== [6/6] Clean exit GTA VI & VODKA Launcher after verification ==='
    Get-Process vodka, vodka-launcher -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Write-Output 'CLEAN_EXIT_OK'
} else {
    Write-Output '=== [6/6] Verification complete; GTA VI left running at Spawn Point #1 ==='
}
