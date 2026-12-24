#Requires -Version 7.2
# End-to-end Windows CLI to HTTP readiness. The real example stays online.
[CmdletBinding()]
param(
    [switch]$BuildOnly,
    [switch]$Phase49Recipe,
    [ValidateRange(1,30)][int]$Fresh = 3,
    [ValidateRange(1,100)][int]$Starts = 10,
    [ValidateRange(1,200)][int]$Updates = 20,
    [ValidateRange(1,100)][int]$Edits = 10
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cli = Join-Path $root 'target\release\locker.exe'
$example = Join-Path $root 'examples\tagpress'
$id = 'native-' + [guid]::NewGuid().ToString('N').Substring(0,10)
$work = Join-Path $root "target\benchmarks\$id"
$null = New-Item -ItemType Directory -Path (Join-Path $work 'site')
foreach ($file in 'app.py','index.html','requirements.txt') {
    Copy-Item -LiteralPath (Join-Path $example "site\$file") -Destination (Join-Path $work 'site')
}
# Ensure forced dependency runs cannot invalidate another project's RUN generation.
[IO.File]::AppendAllText((Join-Path $work 'site\requirements.txt'), [Environment]::NewLine + "# $id" + [Environment]::NewLine)
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
$listener.Start()
try { $port = $listener.LocalEndpoint.Port } finally { $listener.Stop() }
$manifest = Join-Path $work 'locker.toml'
$recipe = [IO.File]::ReadAllText((Join-Path $example 'locker.toml')).Replace('8084:8000',"$port" + ':8000')
if ($Phase49Recipe) {
    $prefix = '"env", "-u", "PYTHONDONTWRITEBYTECODE", '
    if (!$recipe.Contains($prefix)) { throw 'The original build check could not be restored.' }
    $recipe = $recipe.Replace($prefix, '')
}
[IO.File]::WriteAllText($manifest,$recipe)
$source = Join-Path $work 'site\app.py'
$original = [IO.File]::ReadAllText($source)
$version = '1.0.0'
$handler = [Net.Http.HttpClientHandler]::new()
$handler.UseProxy = $false
$client = [Net.Http.HttpClient]::new($handler)
$client.Timeout = [TimeSpan]::FromSeconds(2)
$client.DefaultRequestHeaders.ConnectionClose = $true
$results = [Collections.Generic.List[object]]::new()

function Invoke-LockerCommand([string[]]$Arguments) {
    $output = & $cli @Arguments 2>&1
    if ($LASTEXITCODE -ne 0) {throw ($output -join [Environment]::NewLine)}
    return ($output -join [Environment]::NewLine)
}

function Get-PressPid {
    $table = Invoke-LockerCommand @('ps','-p',$id)
    if ($table -notmatch 'press\s+(\d+)\s+healthy') { throw $table }
    return [int]$Matches[1]
}

# Parse after timing. Counters describe regular files at the two snapshot
# boundaries. They exclude archive writes, application I/O and metadata.
function Get-FileStats([string]$Log) {
    $stats = [ordered]@{
        snapshots = 0; snapshotShared = 0L; snapshotCopied = 0L
        overlays = 0; publicationShared = 0L; publicationCopied = 0L
        fullCopies = [regex]::Matches($Log,'private copy \(overlay unavailable').Count
    }
    foreach ($item in [regex]::Matches($Log,'(snapshot|publication)\s+shared (\d+) bytes, copied (\d+) bytes')) {
        $key = $item.Groups[1].Value
        if ($key -eq 'publication') { $stats.overlays++ } else { $stats.snapshots++ }
        $stats[$key + 'Shared'] += [long]$item.Groups[2].Value
        $stats[$key + 'Copied'] += [long]$item.Groups[3].Value
    }
    return [pscustomobject]$stats
}

function Measure-PressRun([string]$Scenario,[int]$Index,[string]$Expected) {
    $cold = $Scenario -in 'fresh-build','cached-start'
    $oldPid = 0
    if ($cold) {
        $null = Invoke-LockerCommand @('down','-p',$id)
    } else {
        $oldPid = Get-PressPid
    }
    $arguments = @('up','-p',$id,'-f',$manifest,'--pull','never')
    if ($Scenario -eq 'fresh-build') { $arguments += '--no-cache' }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $log = Invoke-LockerCommand $arguments
    $upMs = $clock.Elapsed.TotalMilliseconds
    $deadline = $upMs + 8000
    do {
        try {
            $answer = $client.GetStringAsync("http://127.0.0.1:$port/health").GetAwaiter().GetResult()
            $elapsed = $clock.Elapsed.TotalMilliseconds
            $health = $answer | ConvertFrom-Json
            if ($health.status -eq 'ready' -and $health.version -ceq $Expected) {break}
        } catch [Net.Http.HttpRequestException] { }
        catch [OperationCanceledException] { }
        if ($clock.Elapsed.TotalMilliseconds -ge $deadline) {throw "HTTP readiness timeout for $Expected"}
        Start-Sleep -Milliseconds 20
    } while ($true)
    $clock.Stop()
    $newPid = Get-PressPid
    $packages = $log -match 'cached\s+\S+\s+\[packages\]'
    $release = $log -match 'cached\s+\S+\s+\[release\]'
    $install = $log -match 'execute\s+\S+\s+\[packages #3\] RUN'
    $check = $log -match 'execute\s+\S+\s+\[release #5\] RUN'
    $runs = [regex]::Matches($log,'execute\s+\S+\s+\[\w+ #\d+\] RUN').Count
    $ok = switch ($Scenario) {
        'fresh-build' { $install -and $check -and $runs -eq 2 -and $log -match 'create\s+press' }
        'cached-start' { $packages -and $release -and $runs -eq 0 -and $log -match 'create\s+press' }
        'unchanged' { $packages -and $release -and $runs -eq 0 -and $oldPid -eq $newPid -and $log -match 'unchanged\s+press' }
        'source-edit' { $packages -and $check -and $runs -eq 1 -and $oldPid -ne $newPid -and $log -match 'recreate\s+press' -and $log -match 'reuse\s+\S+\s+\[release #3\] COPY' }
    }
    if (!$ok) { throw "Unexpected $Scenario execution for sample $Index. $log" }
    if ($log -notmatch '\[release\]\s+(sha256:[0-9a-f]{64})') {throw 'Missing release digest'}
    $results.Add([pscustomobject]@{
        scenario=$Scenario; sample=$Index; version=$Expected; upMs=[Math]::Round($upMs,3)
        readyMs=[Math]::Round($elapsed,3); previousPid=$oldPid; pid=$newPid
        packagesCached=$packages; releaseCached=$release; install=$install; runs=$runs; digest=$Matches[1]
        files=(Get-FileStats $log)
    })
    Write-Host ("{0,-15} {1,2}   {2,8:N1} ms   PID {3}" -f $Scenario,$Index,$elapsed,$newPid)
}

function Measure-PressBuild([int]$Index,[string]$Expected) {
    $arguments = @('build','-p',$id,'-f',$manifest,'--pull','never')
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $log = Invoke-LockerCommand $arguments
    $clock.Stop()
    if ($log -notmatch 'cached\s+\S+\s+\[packages\]' -or
        $log -notmatch 'reuse\s+\S+\s+\[release #3\] COPY' -or
        $log -notmatch 'execute\s+\S+\s+\[release #5\] RUN' -or
        $log -match 'execute\s+\S+\s+\[packages' -or
        $log -notmatch '\[release\]\s+(sha256:[0-9a-f]{64})') { throw $log }
    $digest = $Matches[1]
    $expectedTag = 'locker-local/' + $id + '-press:latest'
    $result = Invoke-LockerCommand @('run','--pull','never',$expectedTag,'python','-c','import app; print(app.VERSION)')
    if ($result.Trim() -cne $Expected) { throw "Incorrect version $result" }
    $ms = [Math]::Round($clock.Elapsed.TotalMilliseconds,3)
    $results.Add([pscustomobject]@{
        scenario='build-only'; sample=$Index; version=$Expected; buildMs=$ms
        packagesCached=$true; releaseCached=$false; install=$false; runs=1; digest=$digest
        files=(Get-FileStats $log)
    })
    Write-Host "build-only $Index   $ms ms"
}

try {
    $images = Invoke-LockerCommand @('images')
    $base = ($images -split '\r?\n' | Where-Object {$_ -match 'python:3\.13-alpine\s|python:3\.13-alpine$'} | Select-Object -First 1)
    if (!$base) {throw 'Cache python:3.13-alpine with locker pull before benchmarking.'}
    Write-Host "Base image $base"
    if ($BuildOnly) {
        $null = Invoke-LockerCommand @('build','-p',$id,'-f',$manifest,'--pull','never')
    } else {
        for ($i=1;$i -le $Fresh;$i++) {Measure-PressRun 'fresh-build' $i $version}
        for ($i=1;$i -le $Starts;$i++) {Measure-PressRun 'cached-start' $i $version}
        for ($i=1;$i -le $Updates;$i++) {Measure-PressRun 'unchanged' $i $version}
    }
    for ($i=1;$i -le $Edits;$i++) {
        $version = "1.0.$i"
        [IO.File]::WriteAllText($source,$original.Replace('VERSION = "1.0.0"',('VERSION = "'+$version+'"')))
        if ($BuildOnly) {Measure-PressBuild $i $version} else {Measure-PressRun 'source-edit' $i $version}
    }
    $summary = foreach ($group in $results | Group-Object scenario) {
        $ms = if ($BuildOnly) { @($group.Group.buildMs | Sort-Object) } else { @($group.Group.readyMs | Sort-Object) }
        $ms = @($ms)
        $n = $ms.Count
        [pscustomobject]@{
            scenario=$group.Name; samples=$n
            medianMs=[Math]::Round(($ms[[Math]::Floor(($n-1)/2)]+$ms[[Math]::Floor($n/2)])/2,2)
            p95Ms=[Math]::Round($ms[[Math]::Ceiling($n*0.95)-1],2)
            installs=@($group.Group | Where-Object install).Count
        }
    }
    $summary | Format-Table
    $path=Join-Path $work 'results.json'
    $cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name
    [pscustomobject]@{
        timestamp=[DateTimeOffset]::UtcNow; baseImage=$base.Trim(); cpu=$cpu; project=$id
        recipe=$(if ($Phase49Recipe) {'4.9'} else {'4.10'})
        platform='Windows x64 + running Locker WSL2'; cpuLimit=0.5; memoryMiB=96; pids=32
        metric=$(if ($BuildOnly) {'Windows CLI build through image publication in milliseconds'} else {'Windows CLI launch through verified HTTP response in milliseconds'})
        summary=@($summary); samples=$results
    } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $path -Encoding utf8
    Write-Host "Report $path"
} finally {
    $client.Dispose()
    if (!$BuildOnly) { $null = Invoke-LockerCommand @('down','-p',$id) }
}
