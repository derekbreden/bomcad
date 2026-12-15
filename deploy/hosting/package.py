"""Fetch one version of the standalone server and check its release digest."""
import argparse
import hashlib
from pathlib import Path
import platform
import re
import shutil
import tarfile
import tempfile
from urllib.request import urlopen


def unpack(archive, checksums, target):
    name = archive.name
    matches = [line.split()[0] for line in checksums.splitlines()
               if len(line.split()) == 2 and line.split()[1] == name]
    with archive.open('rb') as source:
        if matches != [hashlib.file_digest(source, 'sha256').hexdigest()]:
            raise ValueError("The downloaded package failed verification")
    with tempfile.TemporaryDirectory(dir=target.parent) as tmp:
        with tarfile.open(archive) as bundle:
            bundle.extractall(tmp, filter="data")
        folder = Path(tmp) / name.removesuffix(".tar.gz")
        if not (folder / "bomcad").is_file() or not (folder / "step/convert.cjs").is_file():
            raise ValueError("Missing server or STEP converter")
        folder.rename(target)


def download(version, target):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version) or target.exists():
        raise ValueError("Specify the exact release and an unused path")
    arch = {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x86_64"}[platform.machine()]
    system = {"Linux": "linux", "Darwin": "macos"}[platform.system()]
    url = f"https://github.com/derekbreden/bomcad/releases/download/v{version}/"
    with tempfile.TemporaryDirectory(dir=target.parent) as tmp:
        archive = Path(tmp) / f"bomcad-server-{system}-{arch}.tar.gz"
        with urlopen(url + "SHA256SUMS.txt", timeout=60) as response:
            checksums = response.read().decode()
        with urlopen(url + archive.name, timeout=120) as response, archive.open("xb") as dest:
            shutil.copyfileobj(response, dest)
        unpack(archive, checksums, target)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version")
    parser.add_argument("target", type=Path)
    args = parser.parse_args()
    download(args.version, args.target)
