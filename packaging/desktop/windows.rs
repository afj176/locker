//! Per-user Desktop activation. A mapped WebView binary can be renamed while
//! the old window is still open. Restore the previous pair if CLI setup fails.
use super::*;
use std::fs::File;

#[path = "registry.rs"]
pub(super) mod registry;
#[path = "window.rs"]
pub(super) mod window;

const APP: &[u8] = include_bytes!(env!("LOCKER_DESKTOP"));
const LICENSES: &[u8] = include_bytes!(env!("LOCKER_DESKTOP_LICENSES"));

struct Entry {
    target: PathBuf,
    staged: PathBuf,
    previous: PathBuf,
    moved: bool,
    replaced: bool,
}

pub(super) struct Stage {
    files: Vec<Entry>,
    committed: bool,
    _lock: File,
}

impl Stage {
    pub fn prepare(base: &Path) -> io::Result<Self> {
        let programs = PathBuf::from(
            env::var_os("APPDATA").ok_or_else(|| io::Error::other("Missing APPDATA"))?,
        )
        .join(r"Microsoft\Windows\Start Menu\Programs");
        let bin = base.join("bin");
        fs::create_dir_all(&bin)?;
        fs::create_dir_all(&programs)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(base.join("desktop-install.lock"))?;
        lock.try_lock()
            .map_err(|_| io::Error::other("Desktop setup is already running"))?;
        let mut stage = Self {
            files: vec![],
            committed: false,
            _lock: lock,
        };
        let exe = bin.join("locker-desktop.exe");
        let link = programs.join("Locker Desktop.lnk");
        let app_hash = base.join("desktop.sha256");
        let link_hash = base.join("shortcut.sha256");
        let new_exe = stage.add(&exe)?;
        let new_link = stage.add(&link)?;
        let new_hash = stage.add(&app_hash)?;
        let new_shortcut_hash = stage.add(&link_hash)?;
        let notices = stage.add(&base.join("desktop-licenses.txt"))?;
        File::create_new(&new_exe)?.write_all(APP)?;
        File::create_new(notices)?.write_all(LICENSES)?;
        check(powershell(r#"
            $ErrorActionPreference='Stop'
            $webview = 'Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
            $runtime = @("HKLM:\SOFTWARE\WOW6432Node\$webview","HKCU:\SOFTWARE\$webview") |
                ForEach-Object { (Get-ItemProperty -LiteralPath $_ -ErrorAction SilentlyContinue).pv } |
                Where-Object { $_ -and $_ -ne '0.0.0.0' }
            if (!$runtime) {
                Write-Host 'Installing the Microsoft WebView2 Runtime...'
                $bootstrap = Join-Path ([IO.Path]::GetTempPath()) ("locker-webview-" + [guid]::NewGuid() + '.exe')
                try {
                    Invoke-WebRequest -UseBasicParsing -Uri 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $bootstrap
                    $signature = Get-AuthenticodeSignature -LiteralPath $bootstrap
                    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') { throw 'WebView2 publisher check failed' }
                    $result = Start-Process -FilePath $bootstrap -ArgumentList '/silent','/install' -WindowStyle Hidden -PassThru -Wait
                    if ($result.ExitCode -ne 0) { throw 'Install WebView2 and rerun Locker setup' }
                } finally { Remove-Item -LiteralPath $bootstrap -ErrorAction SilentlyContinue }
            }
            function Get-LockerHash([string]$Path) {
                $sha = [Security.Cryptography.SHA256]::Create()
                try { [BitConverter]::ToString($sha.ComputeHash([IO.File]::ReadAllBytes($Path))).Replace('-','') }
                finally { $sha.Dispose() }
            }
            if (Test-Path -LiteralPath $env:LOCKER_APP) {
                if ((Get-LockerHash $env:LOCKER_APP) -ne (Get-Content -LiteralPath $env:LOCKER_HASH -Raw).Trim()) {
                    throw 'The existing Desktop executable has local changes'
                }
            }
            if ((Get-LockerHash $env:LOCKER_NEW) -ne $env:LOCKER_EXPECTED) { throw 'Desktop checksum mismatch' }
            $shell = New-Object -ComObject WScript.Shell
            if ((Test-Path -LiteralPath $env:LOCKER_LINK) -and
                $shell.CreateShortcut($env:LOCKER_LINK).TargetPath -ne $env:LOCKER_APP) {
                throw 'Another application owns this Start menu shortcut'
            }
            $s = $shell.CreateShortcut($env:LOCKER_NEW_LINK)
            $s.TargetPath = $env:LOCKER_APP
            $s.WorkingDirectory = Split-Path -Parent $env:LOCKER_APP
            $s.Description = 'Manage local Locker projects'
            $s.Save()
            [IO.File]::WriteAllText($env:LOCKER_LINK_HASH,(Get-LockerHash $env:LOCKER_NEW_LINK))
        "#)
        .env("LOCKER_APP",&exe).env("LOCKER_HASH",app_hash)
        .env("LOCKER_LINK",link).env("LOCKER_NEW_LINK",new_link)
        .env("LOCKER_LINK_HASH",new_shortcut_hash)
        .env("LOCKER_NEW",new_exe).env("LOCKER_EXPECTED",env!("LOCKER_DESKTOP_HASH")),
        "Could not stage the verified Desktop application and Start menu shortcut")?;
        File::create_new(new_hash)?.write_all(env!("LOCKER_DESKTOP_HASH").as_bytes())?;
        Ok(stage)
    }

    fn add(&mut self, target: &Path) -> io::Result<PathBuf> {
        let id = std::process::id();
        let staged = target.with_extension(format!(
            "stage-{id}.{}",
            target.extension().unwrap().to_string_lossy()
        ));
        // Mapped windows cannot be unlinked on all Windows versions. Give
        // the retired image a digest the new CLI can verify on next launch.
        let previous =
            if target.extension().is_some_and(|ext| ext == "exe") && target.try_exists()? {
                let base = target.parent().unwrap().parent().unwrap();
                let saved = fs::read_to_string(base.join("desktop.sha256"))?;
                let hash = saved.trim();
                if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(io::Error::other("Invalid installed Desktop marker"));
                }
                base.join(format!("retired-{hash}-{id}.exe"))
            } else {
                target.with_extension(format!("previous-{id}"))
            };
        if target.is_symlink()
            || staged.is_symlink()
            || previous.is_symlink()
            || staged.try_exists()?
            || previous.try_exists()?
        {
            return Err(io::Error::other("An installation path is in use"));
        }
        self.files.push(Entry {
            target: target.to_owned(),
            staged: staged.clone(),
            previous,
            moved: false,
            replaced: false,
        });
        Ok(staged)
    }

    pub fn activate(&mut self) -> io::Result<()> {
        for f in &mut self.files {
            if f.target.try_exists()? {
                fs::rename(&f.target, &f.previous)?;
                f.moved = true;
            }
            fs::rename(&f.staged, &f.target)?;
            f.replaced = true;
        }
        Ok(())
    }

    pub fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        for f in self.files.iter().rev() {
            if self.committed {
                if f.moved {
                    let _ = fs::remove_file(&f.previous);
                }
            } else {
                if f.replaced {
                    let _ = fs::remove_file(&f.target);
                }
                if f.moved {
                    let _ = fs::rename(&f.previous, &f.target);
                }
                let _ = fs::remove_file(&f.staged);
            }
        }
    }
}
