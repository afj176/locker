# Install and run Locker

Choose your machine and paste its line into a terminal in a directory with a trusted `locker.toml`. **No project yet?** Replace `./locker.toml` at the end with `--demo` to start [the welcome server](http://127.0.0.1:8090/). Use `--install-only` for just the tools.

Each command downloads a versioned Locker bootstrap, checks its pinned SHA-256, and uses it to verify the signed release before executing the installer. The bootstrap fetches the latest stable release, so it can install a newer version than its own. Use a terminal with curl and a SHA-256 tool on Unix. Run as your regular user.

## Windows x64 · PowerShell

```powershell
$p=Join-Path $env:TEMP ("locker-"+[guid]::NewGuid()+".exe"); try { Invoke-WebRequest -UseBasicParsing 'https://github.com/afj176/locker/releases/download/v0.2.2/locker-bootstrap-windows-x86_64.exe' -OutFile $p -ErrorAction Stop; if ([BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash([IO.File]::ReadAllBytes($p))).Replace('-','') -ne '515e3abe7ce1ebde8bff6f342e12d426e5478341e4ab98ba066f4e76f94f1c02') {throw 'Locker checksum mismatch'}; & $p install ./locker.toml } finally { Remove-Item -LiteralPath $p -ErrorAction SilentlyContinue }
```

## Linux x64

```sh
(set -eu; p=$(mktemp); trap 'rm -f "$p"' EXIT; curl -fsSL --proto '=https' --proto-redir '=https' 'https://github.com/afj176/locker/releases/download/v0.2.2/locker-bootstrap-linux-x86_64' -o "$p"; echo "411650d62b9c3cc7357e1207c3f1a061677d5e20792d394ac7b1353bc11a7b74  $p" | sha256sum -c -; chmod 700 "$p"; "$p" install ./locker.toml)
```

## Linux ARM64

```sh
(set -eu; p=$(mktemp); trap 'rm -f "$p"' EXIT; curl -fsSL --proto '=https' --proto-redir '=https' 'https://github.com/afj176/locker/releases/download/v0.2.2/locker-bootstrap-linux-aarch64' -o "$p"; echo "d0ed9a38fee032fcd2914a3e98f38014c570c93ed99128f7d8d70fa1125e61e6  $p" | sha256sum -c -; chmod 700 "$p"; "$p" install ./locker.toml)
```

## Mac with Apple silicon

```sh
(set -eu; p=$(mktemp); trap 'rm -f "$p"' EXIT; curl -fsSL --proto '=https' --proto-redir '=https' 'https://github.com/afj176/locker/releases/download/v0.2.2/locker-bootstrap-macos-aarch64' -o "$p"; echo "3dba8b02ba58499970290d6a660bb3919c946c8b04605a05f6f130d6cc06ee34  $p" | shasum -a 256 -c -; chmod 700 "$p"; "$p" install ./locker.toml)
```

## Intel Mac

```sh
(set -eu; p=$(mktemp); trap 'rm -f "$p"' EXIT; curl -fsSL --proto '=https' --proto-redir '=https' 'https://github.com/afj176/locker/releases/download/v0.2.2/locker-bootstrap-macos-x86_64' -o "$p"; echo "0bb555ef149a2c05618ce1add46f61c0130f1b7a9ab383a226010e3e730e4ccf  $p" | shasum -a 256 -c -; chmod 700 "$p"; "$p" install ./locker.toml)
```

## After installation

Windows uses a dedicated WSL2 guest. Enabling WSL can require approval and a reboot. Repeat the command if prompted. Start a new terminal for PATH changes. Linux runs directly on a compatible kernel. Mac builds download a private Lima VM on the first run and await native Mac testing. On Unix the CLI is at `~/.local/bin/locker`.

Use `locker ps` and `locker down` from the project directory. For the demo use `locker ps -p welcome` and `locker down -p welcome`. Run `locker update --status` to see your release channel. [Updates, uninstall and signature verification](releases.md) · [Requirements](install.md)
