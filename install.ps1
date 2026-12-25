# Install the standalone Locker CLI for the current Windows user.
& {
    $ErrorActionPreference = 'Stop'
    $cpu = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    if ($cpu -ne 'AMD64') {
        throw 'Locker requires Windows x64.'
    }
    $file = Join-Path ([IO.Path]::GetTempPath()) ("locker-" + [guid]::NewGuid() + ".exe")
    try {
        $url = 'https://github.com/afj176/locker/releases/download/v0.2.2/locker-bootstrap-windows-x86_64.exe'
        Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $file
        $sha = [Security.Cryptography.SHA256]::Create()
        try {
            $hex = [BitConverter]::ToString($sha.ComputeHash([IO.File]::ReadAllBytes($file))).Replace('-', '')
        } finally { $sha.Dispose() }
        if ($hex -ne '515e3abe7ce1ebde8bff6f342e12d426e5478341e4ab98ba066f4e76f94f1c02') {
            throw 'Locker bootstrap checksum mismatch'
        }
        & $file install --install-only
        if ($LASTEXITCODE -ne 0) { throw "Locker setup exited with code $LASTEXITCODE" }
    } finally {
        Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue
    }
}
