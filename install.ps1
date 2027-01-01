# Install the Locker command and its runtime for the current Windows user,
# without the Desktop app. They come from the signed Locker Desktop setup of the
# release named below, and `locker update` keeps them current.
# The release pipeline writes the version and the digest when it publishes.
& {
    $ErrorActionPreference = 'Stop'
    $version = '0.2.24'
    $expected = 'e285f7942a5cd9a626349b5bbc2f905ab232cce026a4141c461f04fd5b0817bb'
    $cpu = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    if ($cpu -ne 'AMD64') {
        throw 'Locker requires Windows x64.'
    }
    $file = Join-Path ([IO.Path]::GetTempPath()) ("locker-" + [guid]::NewGuid() + ".exe")
    $asked = $env:LOCKER_CLI_ONLY
    try {
        # Windows PowerShell draws a progress bar that slows a download of this size.
        $ProgressPreference = 'SilentlyContinue'
        $url = "https://github.com/afj176/locker/releases/download/v$version/locker-desktop-windows-x86_64.exe"
        Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $file
        $sha = [Security.Cryptography.SHA256]::Create()
        try {
            $hex = [BitConverter]::ToString($sha.ComputeHash([IO.File]::ReadAllBytes($file))).Replace('-', '')
        } finally { $sha.Dispose() }
        if ($hex -ne $expected) {
            throw 'Locker setup checksum mismatch'
        }
        # The setup file holds the app too. Ask it for the command alone.
        $env:LOCKER_CLI_ONLY = '1'
        & $file --install-only
        if ($LASTEXITCODE -ne 0) { throw "Locker setup exited with code $LASTEXITCODE" }
    } finally {
        $env:LOCKER_CLI_ONLY = $asked
        Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue
    }
}
