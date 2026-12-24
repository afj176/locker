#Requires -Version 7.2
# Report Linux time separately from Windows process creation and WSL startup.
[CmdletBinding()]
param([ValidateRange(10,1000)][int]$Runs=100, [ValidateRange(3,100)][int]$WindowsRuns=10,
    [string]$Image='')
$ErrorActionPreference = 'Stop'
$locker = Join-Path (Split-Path -Parent $PSScriptRoot) 'target\release\locker.exe'
$inner = @'
set -eu
launch() {
    if [ -n "$1" ]; then
        /usr/local/bin/locker-images run never measure "$1" true
    else
        /usr/local/bin/locker-runtime-v1 measure true
    fi
}
launch "$2"
start=$(cut -d ' ' -f1 /proc/uptime)
i=0
while [ "$i" -lt "$1" ]; do
    launch "$2"
    i=$((i + 1))
done
end=$(cut -d ' ' -f1 /proc/uptime)
awk -v start="$start" -v end="$end" -v n="$1" 'BEGIN {printf "Linux mean over %d isolated true launches: %.2f ms\n", n, (end-start)*1000/n}'
'@
wsl.exe -d Locker --user locker --cd / --exec /bin/sh -c ($inner.Replace([string][char]13,'')) measure $Runs $Image
if ($LASTEXITCODE -ne 0) { throw 'Linux measurement failed.' }
[string[]]$options = if ($Image) { @('--pull','never',$Image) } else { @('--builtin') }
& $locker run @options true
if ($LASTEXITCODE -ne 0) { throw 'Warm-up failed.' }
$samples = foreach ($i in 1..$WindowsRuns) {
    $timer=[Diagnostics.Stopwatch]::StartNew()
    & $locker run @options true
    if ($LASTEXITCODE -ne 0) { throw "Launch $i failed." }
    $timer.Elapsed.TotalMilliseconds
}
$sorted = $samples | Sort-Object
$median = ($sorted[[Math]::Floor(($WindowsRuns-1)/2)] + $sorted[[Math]::Floor($WindowsRuns/2)]) / 2
'Windows CLI (including WSL) over {0} launches, median {1:N2} ms, p95 {2:N2} ms' -f $WindowsRuns, $median, $sorted[[Math]::Ceiling(0.95*$WindowsRuns)-1]
