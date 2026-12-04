#!/usr/bin/env python3
"""Exercise portable and single-file packaging with synthetic data on POSIX.
Requires PowerShell 7. No Windows binaries, SDK, or downloads are used.
The fake compiler preserves the intended embedded ZIP verbatim, not a real EXE.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import tempfile
from zipfile import ZipFile


ROOT = Path(__file__).resolve().parent.parent
SENTINEL = b"FIXTURE_LOCAL_ONLY_-_NEVER_IN_DISTRIBUTABLE"
REPORTS = ("lan-smoke.json", "lan-fec-smoke.json", "audio-smoke.json",
           "package-smoke.json", "desktop-smoke.json")
GUIDES = ("protocol.md", "audio.md", "desktop.md")
CORE = {"mi-stream-host.exe", "mi-stream-desktop.exe", "artifacts/mi-stream-tv-debug.apk",
        "tools/ffmpeg/bin/ffmpeg.exe", "tools/ffmpeg/bin/ffprobe.exe", "tools/adb/adb.exe",
        "tools/ui-licenses/manifest.json", "tools/rust-licenses/manifest.json",
        "tools/ui-licenses/shadcn-ui/SHADCN-LICENSE", "LICENSE", "THIRD_PARTY.md",
        "README.md", "START-HERE.txt", "manifest.json", *(f"docs/{name}" for name in GUIDES)}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def write(root, name, data):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data if isinstance(data, bytes) else data.encode("utf-8"))
    return path


def fixture(source, repo):
    scripts = repo / "scripts"
    scripts.mkdir(parents=True)
    for name in ("package.ps1", "package-single.ps1", "copy-release-docs.ps1",
                 "SingleFileLauncher.cs", "SingleFileLauncher.manifest"):
        script = source / "scripts" / name
        if script.exists():
            shutil.copyfile(script, scripts / name)
    for name in CORE - {"START-HERE.txt", "manifest.json", "tools/ui-licenses/manifest.json",
                        "tools/rust-licenses/manifest.json", "tools/ui-licenses/shadcn-ui/SHADCN-LICENSE"}:
        if name in ("mi-stream-host.exe", "mi-stream-desktop.exe"):
            write(repo, "artifacts/" + name, f"synthetic runtime file: {name}\n")
        else:
            write(repo, name, f"synthetic runtime file: {name}\n")
    for path in ("tools/ffmpeg/LICENSE", "tools/ffmpeg/README.txt", "desktop-ui/SHADCN-LICENSE",
                 "desktop-ui/SHADCN.md", "tools/webview2/MICROSOFT-WEBVIEW2-LICENSE.html"):
        write(repo, path, f"synthetic license input: {path}\n")
    for area, lock in (("rust-licenses", "Cargo.lock"), ("ui-licenses", "desktop-ui/package-lock.json")):
        content = write(repo, lock, f"synthetic lock input: {lock}\n").read_bytes()
        write(repo, f"tools/{area}/manifest.json", json.dumps({"lock_sha256": sha(content)}))
    for name in ("setup-adb.ps1", "setup-webview2.ps1"):
        write(repo, "scripts/" + name, "# Stub: dependencies already staged.\n")
    csc = write(repo, "fake-win/Microsoft.NET/Framework64/v4.0.30319/csc.exe", """#!/bin/sh
set -eu
for flag do
  case "$flag" in
    /out:*) output=${flag#/out:} ;;
    /resource:*) payload=${flag#/resource:}; payload=${payload%,MiStreaming.Payload.zip} ;;
  esac
done
cp "$payload" "$output"
""")
    csc.chmod(0o700)
    return inject(repo, ("docs/validation.md", "docs/local-diagnostic.md", "docs/subdir/raw.md",
                         "artifacts/udp-capture.hevc", "artifacts/settings.json",
                         *(f"artifacts/{name}" for name in REPORTS)))


def inject(repo, names):
    return [write(repo, name, SENTINEL) for name in names]


def keep_inputs(paths):
    assert all(path.read_bytes() == SENTINEL for path in paths), "local diagnostic inputs changed"


def unpack(path, top=""):
    with ZipFile(path) as archive:
        assert archive.testzip() is None
        files = {}
        for info in archive.infolist():
            if info.is_dir():
                continue
            assert info.filename.startswith(top), info.filename
            name = info.filename[len(top):]
            assert name and name not in files and ".." not in PurePosixPath(name).parts, name
            files[name] = archive.read(info)
        return files


def read_tree(directory):
    return {p.relative_to(directory).as_posix(): p.read_bytes()
            for p in directory.rglob("*") if p.is_file()}


def verify(files):
    assert CORE <= files.keys(), f"missing release files: {sorted(CORE - files.keys())}"
    assert {name for name in files if name.startswith("docs/")} == {f"docs/{name}" for name in GUIDES}, "unexpected docs"
    assert {name for name in files if name.startswith("artifacts/")} == {"artifacts/mi-stream-tv-debug.apk"}, "unexpected artifacts"
    assert all(SENTINEL not in data for data in files.values()), "local diagnostic bytes found"
    manifest = json.loads(files["manifest.json"].decode("utf-8-sig"))
    names = [row["path"] for row in manifest["files"]]
    assert len(names) == len(set(names)) and set(names) == files.keys() - {"manifest.json"}
    for row in manifest["files"]:
        data = files[row["path"]]
        assert row["size"] == len(data) and row["sha256"] == sha(data), row["path"]


def ps(pwsh, repo, *args):
    env = dict(os.environ, WINDIR=str(repo / "fake-win"), XDG_CACHE_HOME=str(repo / ".cache"))
    result = subprocess.run([pwsh, "-NoLogo", "-NoProfile", "-NonInteractive", "-File", *map(str, args)],
                            cwd=repo, env=env, capture_output=True, text=True, timeout=90)
    if result.returncode:
        raise RuntimeError(result.stdout + result.stderr)


def verify_single(repo):
    # This file is intentionally a ZIP fixture standing in for the compiled launcher.
    exe = repo / "artifacts" / "MiStreaming.exe"
    data = exe.read_bytes()
    manifest = json.loads((exe.parent / "single-file-manifest.json").read_text(encoding="utf-8-sig"))
    assert manifest["size"] == len(data) and manifest["sha256"] == sha(data)
    assert manifest["payload_sha256"] == sha(data)
    files = unpack(exe)
    assert "tools/webview2/MICROSOFT-WEBVIEW2-LICENSE.html" in files
    verify(files)
    assert manifest["files"] == len(files) - 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pwsh", default=shutil.which("pwsh"))
    parser.add_argument("--repo", type=Path, default=ROOT)
    args = parser.parse_args()
    if os.name != "posix" or not args.pwsh:
        parser.error("The fixture compiler requires POSIX and PowerShell 7")
    with tempfile.TemporaryDirectory(prefix="mi release fixture ") as temp:
        repo = Path(temp)
        inputs = fixture(args.repo.resolve(), repo)
        portable = repo / "artifacts" / "MiStreaming"
        zip_path = portable.parent / "MiStreaming-windows-x64.zip"
        ps(args.pwsh, repo, "scripts/package.ps1", "-DirectoryOnly", "-Zip")
        contents = read_tree(portable)
        verify(contents)
        assert unpack(zip_path, "MiStreaming/") == contents
        keep_inputs(inputs)
        print("Portable directory and ZIP: only intended files and matching manifests")
        # Direct single-file packaging can use an older, previously produced package.
        stale = inject(portable, ("docs/validation.md", "docs/subdir/raw.md",
                                  "docs/local-diagnostic.md", *(f"artifacts/{name}" for name in REPORTS)))
        ps(args.pwsh, repo, "scripts/package-single.ps1", "-PackageRoot", portable)
        verify_single(repo)
        keep_inputs(stale + inputs)
        print("Single-file from stale stage: filtered; original stage and local reports untouched")
        # Retain the pre-existing error when the required docs directory is missing.
        missing_docs = portable / "missing-docs"
        (portable / "docs").rename(missing_docs)
        try:
            ps(args.pwsh, repo, "scripts/package-single.ps1", "-PackageRoot", portable)
        except RuntimeError as error:
            assert "Incomplete package: docs" in str(error)
        else:
            raise AssertionError("Single-file accepted a package without a docs directory")
        finally:
            missing_docs.rename(portable / "docs")
        verify_single(repo)
        # Also exercise the normal package.ps1 -> package-single.ps1 build chain.
        ps(args.pwsh, repo, "scripts/package.ps1", "-Force", "-Zip")
        contents = read_tree(portable)
        verify(contents)
        assert unpack(zip_path, "MiStreaming/") == contents
        verify_single(repo)
        keep_inputs(inputs)
        print("Full regeneration: portable directory, ZIP and intended EXE payload clean")


if __name__ == "__main__":
    main()
