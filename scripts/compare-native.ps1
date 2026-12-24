#Requires -Version 7.2
# Compare the retained last source-edit snapshots on the same Locker disk.
[CmdletBinding()]
param(
    [string]$Baseline = "$PSScriptRoot\..\docs\benchmarks\phase-4.9.json",
    [string]$Candidate = "$PSScriptRoot\..\docs\benchmarks\phase-4.10.json"
)
$ErrorActionPreference='Stop'
$before = @(Get-Content -LiteralPath $Baseline -Raw | ConvertFrom-Json | ForEach-Object { $_ })
$after = @(Get-Content -LiteralPath $Candidate -Raw | ConvertFrom-Json | ForEach-Object { $_ })
if ($before[0].baseImage -ne $after[0].baseImage) {throw 'Base image mismatch'}
$rows = foreach ($run in $after) {
    foreach ($scenario in $run.summary) {
        $baselineRow = @($before.summary | Where-Object scenario -eq $scenario.scenario)[0]
        if (!$baselineRow) {throw "Missing baseline for $($scenario.scenario)"}
        $group = @($run.samples | Where-Object scenario -eq $scenario.scenario)
        $times = if ($scenario.scenario -eq 'build-only') { $group.buildMs } else { $group.readyMs }
        $times = @($times | Sort-Object)
        $n = $times.Count
        $median = ($times[[Math]::Floor(($n-1)/2)] + $times[[Math]::Floor($n/2)])/2
        $p95 = $times[[Math]::Ceiling(0.95*$n)-1]
        if ($n -ne $scenario.samples -or [Math]::Abs($median-$scenario.medianMs) -gt 0.006 -or
            [Math]::Abs($p95-$scenario.p95Ms) -gt 0.006) {throw 'Summary does not match raw data'}
        [pscustomobject]@{
            scenario=$scenario.scenario; n=$n; baselineMs=$baselineRow.medianMs; medianMs=$scenario.medianMs
            p95Ms=$scenario.p95Ms; speedup=[Math]::Round($baselineRow.medianMs/$scenario.medianMs,2)
        }
    }
}
$rows | Format-Table
$base = ($before[0].baseImage -split 'sha256:')[-1]
$old = $before[0].samples[-1].digest -replace '^sha256:',''
$new = $after[0].samples[-1].digest -replace '^sha256:',''
foreach ($id in @($base,$old,$new)) {if ($id -cnotmatch '^[0-9a-f]{64}$') {throw 'Invalid snapshot ID'}}
# Count each physical inode once. Match only files shared with this exact
# base snapshot, regardless of other checkpoints or identical file contents.
$inspect=@'
set -eu
cd "$HOME/.local/share/locker/v1/snapshots"
for id in "$1" "$2" "$3"; do
    test -d "$id/rootfs" || { echo "Snapshot $id no longer retained" >&2; exit 1; }
done
for id in "$2" "$3"; do
    {
        find "$1/rootfs" -type f -exec stat -c 'base %d:%i %s' {} +
        find "$id/rootfs" -type f -exec stat -c 'image %d:%i %s' {} +
    } | awk -v id="$id" '
        $1=="base" {base[$2]=1; next}
        !seen[$2]++ {total+=$3; if ($2 in base) shared+=$3}
        END {printf "%s regularBytes=%d sharedWithBase=%d outsideBase=%d\n",id,total,shared,total-shared}'
done
'@
wsl.exe -d Locker -u locker --cd / --exec /bin/sh -ec ($inspect.Replace("`r",'')) sh $base $old $new
if ($LASTEXITCODE -ne 0) {throw 'Failed to compare retained snapshots.'}
