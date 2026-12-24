"""Audit the five output files without running or extracting any executables."""
import hashlib
import io
import struct
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "target" / "dist"
CPUS = {"aarch64": (183, 0x100000C), "x86_64": (62, 0x1000007)}


def require(ok, label):
    if not ok:
        raise ValueError(label)


def payload(data):
    header, marker, body = data.partition(b"\n__LOCKER_PAYLOAD__\n")
    require(marker and b"id='" + hashlib.sha256(body).hexdigest().encode() + b"'" in header,
            "invalid self-extractor checksum")
    return body


def member(archive, path):
    item = archive.getmember("./" + path)
    require(item.isfile(), path)
    return archive.extractfile(item).read()


def check_linux(data, cpu):
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for name in ("locker", "locker-images", "locker-project", "locker-runtime-v1",
                     "net/ld-musl.so.1", "net/slirp4netns", "rootfs/bin/busybox"):
            binary = member(archive, name)
            require(binary.startswith(b"\x7fELF\x02\x01")
                    and struct.unpack_from("<H", binary, 18)[0] == CPUS[cpu][0]
                    and archive.getmember("./" + name).mode & 0o111, name)
        return member(archive, "welcome/locker.toml")


def check_macos(data, linux, demo, cpu):
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        require(member(archive, "linux.tgz") == linux, "guest payload mismatch")
        require(member(archive, "welcome/locker.toml") == demo, "different Mac starter")
        config = member(archive, "locker.yaml")
        require(b"system: false" in config and b"user: false" in config and
                b"mounts: []" in config and config.count(b"sha512:") == 2, "guest config")
        binary = member(archive, "locker")
        require(struct.unpack_from("<II", binary) == (0xFEEDFACF, CPUS[cpu][1]), "Mach-O CPU")
        cursor = 32
        signed = False
        for _ in range(struct.unpack_from("<I", binary, 16)[0]):
            cmd, size = struct.unpack_from("<II", binary, cursor)
            if cmd == 0x1D:
                signed = True
            if cmd == 0xC:
                path = binary[cursor + 24:cursor + size].rstrip(b"\0")
                require(path.startswith(b"/usr/lib/"), "unexpected macOS dependency")
            cursor += size
        require(signed or cpu == "x86_64", "missing ARM64 code signature")


def main():
    files = {}
    for line in (DIST / "SHA256SUMS").read_text().splitlines():
        digest, name = line.split("  ")
        require(Path(name).name == name and name not in files, "invalid manifest")
        files[name] = (DIST / name).read_bytes()
        require(hashlib.sha256(files[name]).hexdigest() == digest, name)
    require(len(files) == 5, "expected five artifacts")
    for cpu in CPUS:
        linux = payload(files[f"locker-linux-{cpu}.run"])
        demo = check_linux(linux, cpu)
        check_macos(payload(files[f"locker-macos-{cpu}.run"]), linux, demo, cpu)
        print(cpu, "Linux and macOS payloads OK")
    windows = files["locker-windows-x86_64.exe"]
    pe = struct.unpack_from("<I", windows, 0x3C)[0]
    require(windows[pe:pe+6] == b"PE\0\0\x64\x86", "PE architecture")
    guest = (ROOT / "target/package/x86_64/windows.tgz").read_bytes()
    require(guest in windows, "missing WSL guest payload")
    with tarfile.open(fileobj=io.BytesIO(guest), mode="r:gz") as archive:
        require(b"default=locker" in member(archive, "etc/wsl.conf"), "WSL account")
        for exe in ("locker-images", "locker-project", "locker-runtime-v1"):
            require(member(archive, "usr/local/bin/" + exe).startswith(b"\x7fELF"), exe)
    print("Windows installer and embedded WSL2 guest OK")


if __name__ == "__main__":
    main()
