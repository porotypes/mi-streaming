#!/usr/bin/env python3
import hashlib
import math
from pathlib import Path
import tempfile
import unittest

from analyze import COUNT, STEP, paired_region_metrics, parse_psnr, region_metrics, validate_fixture


class AnalysisChecks(unittest.TestCase):
    def test_pooled_not_average_db(self):
        scores = [math.inf] * COUNT
        scores[STEP + 2] = 20
        values = region_metrics(scores)
        self.assertEqual(values["worst_first_30_frame"], STEP + 2)
        self.assertEqual(values["worst_first_30_psnr_y_db"], 20)
        self.assertAlmostEqual(values["pooled_first_30_psnr_y_db_approx"], 20 + 10 * math.log10(30), 3)

    def test_frame_matched_infinity(self):
        rate, forced = [math.inf] * COUNT, [math.inf] * COUNT
        rate[STEP + 3] = 30
        forced[STEP + 5] = 25
        values = paired_region_metrics(rate, forced)
        self.assertEqual(values["switch_delta_psnr_y_db"], 0)
        self.assertEqual(values["min_delta_first_30_psnr_y_db"], "-inf")
        self.assertEqual(values["min_delta_first_30_frame"], STEP + 3)

    def test_regenerated_reference(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            source = root / "fixture.nv12"
            source.write_bytes(b"same frame")
            self.assertIsNone(validate_fixture(source, root))
            (root / "build.txt").write_text("portable")
            with self.assertRaisesRegex(ValueError, "missing fixture"):
                validate_fixture(source, root)
            claim = root / "fixture-sha256.txt"
            sha = hashlib.sha256(source.read_bytes()).hexdigest()
            claim.write_text(sha.upper() + "\r\n")
            self.assertEqual(validate_fixture(source, root), sha)
            # Keep size identical: file length is not an identity check.
            source.write_bytes(b"same shape")
            with self.assertRaisesRegex(ValueError, "refusing PSNR"):
                validate_fixture(source, root)
            claim.write_text("not a digest")
            with self.assertRaisesRegex(ValueError, "Invalid fixture"):
                validate_fixture(source, root)

    def test_missing_or_wrong_stats(self):
        lines = [f"n:{n + 1} mse_y:1.00 psnr_avg:57.00 psnr_y:48.13" for n in range(COUNT)]
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "region.log"
            path.write_text("\n".join(lines))
            self.assertEqual(parse_psnr(path, "psnr_y"), [48.13] * COUNT)
            path.write_text("\n".join(lines[:-1]))
            with self.assertRaisesRegex(ValueError, "239 frames"):
                parse_psnr(path, "psnr_y")
            path.write_text("\n".join(lines[:2] + lines[1:]))
            with self.assertRaisesRegex(ValueError, "frame number"):
                parse_psnr(path, "psnr_y")


if __name__ == "__main__":
    unittest.main()
