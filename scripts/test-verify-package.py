#!/usr/bin/env python3
import hashlib
import io
from importlib import import_module
import json
import unittest
import zipfile

verify = import_module("verify-package")


class PackageChecks(unittest.TestCase):
    def fixture(self, *, remove=None, tamper=None, extra=None, manifest_duplicate=False, windows=False):
        files = {p: b"original" for p in sorted(verify.REQUIRED)}
        entries = [{"path": p, "size": len(v), "sha256": hashlib.sha256(v).hexdigest()} for p, v in files.items()]
        if manifest_duplicate:
            entries += [entries[0]]
        if remove:
            files.pop(remove)
        if tamper:
            files[tamper] = b"tampered"
        result = io.BytesIO()
        with zipfile.ZipFile(result, "w") as archive:
            def add(path, data):
                if windows:
                    path = path.replace("/", "\\")
                archive.writestr(path, data)
            add("MiStreaming/manifest.json", json.dumps({"package": "MiStreaming", "files": entries}).encode("utf-8-sig"))
            for path, data in files.items():
                add("MiStreaming/" + path, data)
            if extra:
                add(extra, b"unexpected")
        result.seek(0)
        return result

    def test_valid(self):
        for windows in (True, False):
            self.assertEqual(verify.verify(self.fixture(windows=windows)), len(verify.REQUIRED))

    def test_modified_without_size_change(self):
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            verify.verify(self.fixture(tamper="mi-stream-host.exe"))

    def test_missing_or_extra(self):
        for fixture in (self.fixture(remove="mi-stream-host.exe"), self.fixture(extra="MiStreaming/extra")):
            with self.assertRaisesRegex(ValueError, "file list mismatch"):
                verify.verify(fixture)

    def test_duplicate(self):
        with self.assertRaisesRegex(ValueError, "Duplicate ZIP path"):
            verify.verify(self.fixture(extra="MiStreaming/MI-STREAM-HOST.exe"))
        with self.assertRaisesRegex(ValueError, "Duplicate manifest path"):
            verify.verify(self.fixture(manifest_duplicate=True))

    def test_unrelated_entry(self):
        with self.assertRaisesRegex(ValueError, "outside MiStreaming"):
            verify.verify(self.fixture(extra="notes.txt"))


if __name__ == "__main__":
    unittest.main()
