"""Package explicitly unsigned manual builds from a strict public-file allowlist."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import subprocess
import tomllib
import zipfile


def revision(root):
    return subprocess.check_output(
        ["git", "-C", str(root), "rev-parse", "HEAD"], text=True
    ).strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--product", choices=("cli",), required=True)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--stable-cli", action="store_true")
    args = parser.parse_args()
    root = args.root.resolve()
    version = tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"]
    if args.stable_cli:
        if args.product != "cli" or version != "3.1.1":
            parser.error("Expected CLI 3.1.1")
    elif "-beta." not in version:
        parser.error("This tool only packages explicitly versioned beta previews")
    system = platform.system().lower()
    if system not in ("windows", "linux"):
        parser.error("Only Windows and Linux are supported")
    if platform.machine().lower() not in ("amd64", "x86_64"):
        parser.error("Only x86_64 beta binaries have been validated")
    suffix = ".exe" if system == "windows" else ""
    stem = binary = "fatrocu-cli"
    files = [(root / "target/release" / (binary + suffix), binary + suffix),
             (root / "README.md", "README.md"),
             (root / "LICENSE", "LICENSE"),
             (root / f"docs/releases/{version}.md", "RELEASE.md" if args.stable_cli else "BETA.md")]
    build = {"version": version, "product": args.product, "platform": system,
             "architecture": "x86_64", "commit": revision(root),
             "prerelease": not args.stable_cli, "signed": False,
             "extraction_benchmark": "NOT RUN (dataset pending)"}
    if args.product == "cli" and system == "windows":
        files.append((root / "target/release/fatrocu-updater.exe", "fatrocu-updater.exe"))
    for source, _ in files:
        if not source.is_file() or source.is_symlink():
            parser.error(f"Missing or unsafe package input: {source}")
    executable = files[0][0]
    observed = subprocess.check_output([str(executable), "--version"],
                                       text=True, timeout=20).strip()
    if observed.split()[-1] != version:
        parser.error("Executable version does not match the manifest")
    subprocess.run([str(executable), "--help"], check=True,
                   stdout=subprocess.DEVNULL, timeout=20)
    args.output.mkdir(parents=True, exist_ok=True)
    archive = args.output / f"{stem}-{version}-{system}-x86_64-unsigned.zip"
    with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED) as package:
        for source, name in files:
            package.write(source, name)
        package.writestr("BUILD.json", json.dumps(build, indent=2) + "\n")
    with zipfile.ZipFile(archive) as package:
        if package.testzip() is not None:
            raise RuntimeError("ZIP integrity check failed")
        if sorted(package.namelist()) != sorted([name for _, name in files] + ["BUILD.json"]):
            raise RuntimeError("Unexpected archive content")
    digest = hashlib.file_digest(archive.open("rb"), "sha256").hexdigest()
    checksum = args.output / f"{archive.name}.sha256"
    checksum.write_text(f"{digest}  {archive.name}\n", encoding="utf-8")
    print(f"{archive.name}: SHA-256 {digest}; unsigned manual build; {observed}")


if __name__ == "__main__":
    main()
