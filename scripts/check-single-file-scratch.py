#!/usr/bin/env python3
"""Run both PowerShell package entry points against disposable Linux fixtures.

Only the Windows compiler and ADB/WebView2 preparation are stubbed. The
payload ZIP is real; the mock EXE is just a copy of the ZIP, not a launcher.
"""

import argparse
import hashlib
import io
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import zipfile

if not sys.platform.startswith("linux"):
    raise SystemExit(
        "Run this fixture on Linux with PowerShell 7; it uses a POSIX compiler stub."
    )

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--pwsh", default="pwsh", help="Path to PowerShell 7")
args = parser.parse_args()
pwsh = shutil.which(args.pwsh)
if not pwsh:
    parser.error("PowerShell 7 is not available. Pass its executable with --pwsh.")
repo = pathlib.Path(__file__).resolve().parent.parent


def write(path, data=b"fixture components\n"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def hexdigest(blob):
    return hashlib.sha256(blob).hexdigest()


def fixture(work):
    scripts = work / "scripts"
    scripts.mkdir(parents=True)
    for name in [
        "package.ps1",
        "package-single.ps1",
        "copy-release-docs.ps1",
        "SingleFileLauncher.cs",
        "SingleFileLauncher.manifest",
    ]:
        shutil.copy(repo / "scripts" / name, scripts / name)
    for name in ["setup-adb.ps1", "setup-webview2.ps1"]:
        write(
            scripts / name,
            b"# Hardware and redistributable setup excluded from local fixture\n",
        )
    for rel in [
        "artifacts/mi-stream-host.exe",
        "artifacts/mi-stream-desktop.exe",
        "artifacts/mi-stream-tv-debug.apk",
        "tools/ffmpeg/bin/ffmpeg.exe",
        "tools/ffmpeg/bin/ffprobe.exe",
        "tools/ffmpeg/LICENSE",
        "tools/ffmpeg/README.txt",
        "tools/adb/adb.exe",
        "tools/webview2/msedgewebview2.exe",
        "tools/webview2/MICROSOFT-WEBVIEW2-LICENSE.html",
        "LICENSE",
        "THIRD_PARTY.md",
        "README.md",
        "docs/desktop.md",
        "docs/audio.md",
        "docs/protocol.md",
        "desktop-ui/SHADCN-LICENSE",
        "desktop-ui/SHADCN.md",
        "desktop-ui/package-lock.json",
        "Cargo.lock",
    ]:
        write(work / rel)
    for category, lock in [
        ("ui", "desktop-ui/package-lock.json"),
        ("rust", "Cargo.lock"),
    ]:
        write(
            work / f"tools/{category}-licenses/manifest.json",
            json.dumps({"lock_sha256": hexdigest((work / lock).read_bytes())}).encode(),
        )
    fake = work / "windows/Microsoft.NET/Framework64/v4.0.30319/csc.exe"
    write(
        fake,
        b"""#!/usr/bin/env python3
import os, pathlib, shutil, sys, zipfile
out=pathlib.Path(next(a[5:] for a in sys.argv[1:] if a.startswith('/out:')))
res=pathlib.Path(next(a[10:].rsplit(',',1)[0] for a in sys.argv[1:] if a.startswith('/resource:')))
assert zipfile.is_zipfile(res), res
mode=os.environ.get('PACKAGE_CASE', '')
if mode in ('link', 'linkfail'):
    (out.parent/'payload'/'external').symlink_to(os.environ['PACKAGE_EXTERNAL'],target_is_directory=True)
if mode == 'marker':
    (out.parent/'.scratch-owner').write_text('different owner')
if mode in ('fail','linkfail'):
    sys.exit(63)
shutil.copyfile(res,out)
""",
    )
    fake.chmod(0o700)


def check_outputs(work):
    a = work / "artifacts"
    data = (a / "MiStreaming.exe").read_bytes()
    m = json.loads((a / "single-file-manifest.json").read_text(encoding="utf-8-sig"))
    assert (m["size"], m["sha256"], m["payload_sha256"]) == (
        len(data),
        hexdigest(data),
        hexdigest(data),
    ), m
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        internal = json.loads(z.read("manifest.json").decode("utf-8-sig"))
        assert set(z.namelist()) == {"manifest.json"} | {
            row["path"] for row in internal["files"]
        }
        assert (
            len(internal["files"]) == m["files"]
            and ".scratch-owner" not in z.namelist()
        )
        for row in internal["files"]:
            blob = z.read(row["path"])
            assert (len(blob), hexdigest(blob)) == (row["size"], row["sha256"]), row
    return data


with tempfile.TemporaryDirectory(prefix="mi-pack-test-") as temp:
    sandbox = pathlib.Path(temp)
    common = {
        **os.environ,
        **{
            f"XDG_{name}_HOME": str(sandbox / name.lower())
            for name in ("CACHE", "CONFIG", "DATA")
        },
    }
    work = sandbox / "用于打包 [fixture]"
    fixture(work)
    a = work / "artifacts"
    sibling = a / ("single-file-build-" + "a" * 32)
    outside = work / "outside"
    write(sibling / "do-not-touch", b"sibling")
    write(outside / "do-not-touch", b"outside")

    def run(args, mode="", success=True):
        r = subprocess.run(
            [
                pwsh,
                "-NoProfile",
                "-NonInteractive",
                "-File",
                str(work / "scripts" / args[0]),
                *args[1:],
            ],
            cwd=temp,
            env={
                **common,
                "WINDIR": str(work / "windows"),
                "PACKAGE_CASE": mode,
                "PACKAGE_EXTERNAL": str(outside),
            },
            text=True,
            capture_output=True,
            timeout=35,
        )
        assert (r.returncode == 0) == success, r.stdout + r.stderr
        assert (sibling / "do-not-touch").read_bytes() == b"sibling"
        assert (outside / "do-not-touch").read_bytes() == b"outside"
        return r.stdout + r.stderr

    def dirs():
        return set(a.glob("single-file-build-*"))

    keep = {sibling}
    direct = [
        "package-single.ps1",
        "-PackageRoot",
        str(a / "MiStreaming"),
        "-WarningAction",
        "Stop",
    ]
    run(["package.ps1", "-Force"])
    before = check_outputs(work)
    assert dirs() == keep, dirs()
    run(["package.ps1", "-Force"])
    assert check_outputs(work) == before
    assert dirs() == keep, dirs()
    (a / "MiStreaming" / "docs").rename(a / "MiStreaming" / "missing-docs")
    err = run(direct, success=False)
    assert "docs" in err and dirs() == keep
    (a / "MiStreaming" / "missing-docs").rename(a / "MiStreaming" / "docs")
    err = run(direct, "fail", success=False)
    assert "Single-file launcher compilation failed." in err and dirs() == keep
    assert check_outputs(work) == before
    for args in [
        direct + ["-KeepScratch"],
        ["package.ps1", "-Force", "-KeepSingleFileScratch"],
    ]:
        out = run(args)
        new = dirs() - keep
        assert "Retained single-file build scratch" in out and len(new) == 1
        assert next(iter(new)).joinpath("payload.zip").is_file()
        keep |= new
        check_outputs(work)
    for mode in ["link", "marker", "linkfail"]:
        out = run(direct, mode, success=mode != "linkfail")
        new = dirs() - keep
        assert (
            len(new) == 1 and "Could not remove single-file build scratch" in out
        ), out
        d = next(iter(new))
        assert d.joinpath("payload.zip").is_file()
        if mode.startswith("link"):
            assert d.joinpath("payload/external").is_symlink()
        if mode == "linkfail":
            assert "Single-file launcher compilation failed." in out
        keep |= new
        check_outputs(work)
    direct_external = [
        "package-single.ps1",
        "-PackageRoot",
        str(work / "preserved-artifacts" / "MiStreaming"),
    ]
    a.rename(work / "preserved-artifacts")
    a.symlink_to(outside, target_is_directory=True)
    r = subprocess.run(
        [
            pwsh,
            "-NoProfile",
            "-NonInteractive",
            "-File",
            str(work / "scripts" / direct_external[0]),
            *direct_external[1:],
        ],
        env={**common, "WINDIR": str(work / "windows")},
        text=True,
        capture_output=True,
        timeout=35,
    )
    assert r.returncode and "Not a plain directory" in r.stderr
    assert list(outside.iterdir()) == [outside / "do-not-touch"]
    print(
        "10 package invocations passed: repeat, copy error, compiler error, direct/wrapper retain, subtree link, changed owner, cleanup warning with build error, linked artifacts refusal; checked payload and manifest hashes."
    )
