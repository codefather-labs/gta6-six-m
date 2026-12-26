$prevPid = 0
$logPath = "$env:LOCALAPPDATA\LeonidaRP\staging\crashes.log"
$lastCrashLen = if (Test-Path $logPath) { (Get-Item $logPath).Length } else { 0 }

while ($true) {
    $p = Get-Process -Name vodka -ErrorAction SilentlyContinue | Select-Object -First 1
    $curPid = if ($p) { $p.Id } else { 0 }
    if ($curPid -ne 0 -and $curPid -ne $prevPid) {
        Write-Output ("VODKA_STARTED pid=" + $curPid)
        [Console]::Out.Flush()
        $prevPid = $curPid
    } elseif ($curPid -eq 0 -and $prevPid -ne 0) {
        Write-Output ("VODKA_EXITED pid=" + $prevPid)
        [Console]::Out.Flush()
        $prevPid = 0
    }
    if (Test-Path $logPath) {
        $len = (Get-Item $logPath).Length
        if ($len -gt $lastCrashLen) {
            $tail = (Get-Content $logPath -Tail 15) -join ' | '
            Write-Output ("VODKA_CRASH: " + $tail)
            [Console]::Out.Flush()
            $lastCrashLen = $len
        }
    }
    Start-Sleep -Seconds 2
}
