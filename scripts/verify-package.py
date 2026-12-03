#!/usr/bin/env python3
"""Verify a portable Mi Streaming Windows ZIP without extracting or running it."""
import argparse
import hashlib
import json
import re
import zipfile

ROOT = "MiStreaming"
MANIFEST = "manifest.json"
REQUIRED = {
    "mi-stream-desktop.exe", "mi-stream-host.exe", "artifacts/mi-stream-tv-debug.apk",
    "tools/ffmpeg/bin/ffmpeg.exe", "tools/ffmpeg/bin/ffprobe.exe",
    "tools/adb/adb.exe", "tools/adb/AdbWinApi.dll", "tools/adb/AdbWinUsbApi.dll",
    "START-HERE.txt", "start.cmd",
}
MAX_MANIFEST = 4 * 1024 * 1024


def checked_path(path):
    parts = path.split("/")
    if any(not part or part in (".", "..") or "\\" in part or ":" in part
           or part.endswith((" ", ".")) or any(ord(c) < 32 for c in part) for part in parts):
        raise ValueError(f"Invalid package path: {path!r}")
    return path


def verify(archive):
    with zipfile.ZipFile(archive) as package:
        files = {}
        seen = set()
        for info in package.infolist():
            # Windows PowerShell archives can contain backslashes.
            path = info.filename.replace("\\", "/")
            is_directory = path.endswith("/")
            path = checked_path(path[:-1] if is_directory else path)
            if path != ROOT and not path.startswith(ROOT + "/"):
                raise ValueError(f"Unexpected path outside {ROOT}: {path!r}")
            if path.casefold() in seen:
                raise ValueError(f"Duplicate ZIP path: {path!r}")
            seen.add(path.casefold())
            if not is_directory:
                if path == ROOT:
                    raise ValueError("Expected a package directory, not a file")
                files[path[len(ROOT) + 1:]] = info
        manifest_info = files.pop(MANIFEST, None)
        if manifest_info is None or manifest_info.file_size > MAX_MANIFEST:
            raise ValueError("Missing or oversized package manifest")
        manifest = json.loads(package.read(manifest_info).decode("utf-8-sig"))
        if not isinstance(manifest, dict) or manifest.get("package") != ROOT or not isinstance(manifest.get("files"), list):
            raise ValueError("Invalid package manifest")
        entries = {}
        seen = {MANIFEST.casefold()}
        for entry in manifest["files"]:
            if not isinstance(entry, dict) or not isinstance(entry.get("path"), str):
                raise ValueError("Expected a manifest file entry with a path")
            path = checked_path(entry["path"])
            if path.casefold() in seen:
                raise ValueError(f"Duplicate manifest path: {path!r}")
            if type(entry.get("size")) is not int or entry["size"] < 0:
                raise ValueError(f"Invalid manifest size: {path!r}")
            if not isinstance(entry.get("sha256"), str) or not re.fullmatch(r"[0-9a-fA-F]{64}", entry["sha256"]):
                raise ValueError(f"Invalid manifest SHA-256: {path!r}")
            seen.add(path.casefold())
            entries[path] = entry
        missing = (entries.keys() | REQUIRED) - files.keys()
        extra = files.keys() - entries.keys()
        if missing or extra:
            raise ValueError(f"ZIP file list mismatch: missing={sorted(missing)!r}, extra={sorted(extra)!r}")
        for path, entry in entries.items():
            parents = path.split("/")[:-1]
            if any("/".join(parents[:i]).casefold() in seen for i in range(1, len(parents) + 1)):
                raise ValueError(f"Package file also used as a directory: {path!r}")
            if files[path].file_size != entry["size"]:
                raise ValueError(f"Size mismatch: {path!r}")
            sha256 = hashlib.sha256()
            with package.open(files[path]) as payload:
                for block in iter(lambda: payload.read(1024 * 1024), b""):
                    sha256.update(block)
            if sha256.hexdigest() != entry["sha256"].lower():
                raise ValueError(f"SHA-256 mismatch: {path!r}")
    return len(entries)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", help="MiStreaming-windows-x64.zip from scripts/package.ps1 -Zip")
    args = parser.parse_args()
    try:
        count = verify(args.archive)
    except (OSError, ValueError, RuntimeError, zipfile.BadZipFile) as error:
        parser.exit(1, f"Package verification failed: {error}\n")
    print(f"Package verified: {count} files matched the bundled manifest.")


if __name__ == "__main__":
    main()
