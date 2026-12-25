# Install Locker

[Download Locker Desktop](https://locker.wiki/#downloads) to get the app, CLI and runtime together. See the [setup guide](desktop-install.md) for platform details.

## Install just the CLI

**Windows PowerShell**

```powershell
Invoke-RestMethod https://locker.wiki/install.ps1 | Invoke-Expression
```

**Linux and macOS**

```sh
curl -fsSL https://locker.wiki/install.sh | sh
```

These commands run a script from locker.wiki as your regular user. You can inspect the [PowerShell script](../website/src/install.ps1) or [shell script](../website/src/install.sh) first. Both pin the initial v0.2.2 bootstrap download by SHA-256 and use it to verify the signed standalone CLI release. They install the tools without starting a project. For an independent check, follow the [offline verification instructions](releases.md#verification-and-trust).

Windows x64 needs WSL2. Restart and repeat if required, then open a fresh terminal. On Linux and macOS the script selects x64 or ARM64. Use curl, tar and a SHA-256 utility. Add `~/.local/bin` to your PATH if necessary. See [host requirements](install.md).

## Run a project

In a directory with a trusted `locker.toml` or `compose.yaml` file, run the following commands.

```sh
locker --version
locker preview
locker up
locker ps
```

Use `locker down` to stop the project. Named volumes persist. Use `locker update --status` to see which release channel you have. [Updates and removal](releases.md)
