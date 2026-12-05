"""Software regression tests; does not exercise D3D11 or NVENC."""
import importlib.util
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    "encoder_age", Path(__file__).with_name("measure-encoder-age.py"))
bench = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bench)


class EncoderAgeTests(unittest.TestCase):
    def test_nvenc_pair_uses_same_output_settings_and_no_gpu_readback(self):
        cpu, gpu = (bench.encoder_args(f"nvenc-{mode}", 120, 1, 2, 3, "ffmpeg")
                    for mode in ("cpu", "d3d11"))
        filter_index = cpu.index("-filter_complex") + 1
        self.assertEqual(cpu[:filter_index], gpu[:filter_index])
        self.assertIn("d3d11va=cap:2", gpu)
        self.assertTrue(gpu[filter_index].startswith("ddagrab=output_idx=1:"))
        self.assertIn("hwdownload", cpu[filter_index])
        self.assertIn("out_range=tv:out_color_matrix=bt709", cpu[filter_index])
        self.assertIn("scale_d3d11=w=2560:h=1440:format=nv12", gpu[filter_index])
        self.assertNotIn("hwdownload", gpu[filter_index])
        index = cpu.index("-gpu")
        self.assertEqual(cpu[index + 1], "3")
        self.assertEqual(cpu[filter_index + 1:index] + cpu[index + 2:], gpu[filter_index + 1:])

    def test_vbv_experiment_changes_only_buffer_size(self):
        two = bench.encoder_args("nvenc-cpu", 120, 1, 2, 3, "ffmpeg")
        one = bench.encoder_args("nvenc-cpu-vbv1", 120, 1, 2, 3, "ffmpeg")
        pos = two.index("-bufsize") + 1
        self.assertEqual((two[pos], one[pos]), ("1000000", "500000"))
        self.assertEqual(two[:pos] + two[pos + 1:], one[:pos] + one[pos + 1:])

    def test_trace_keeps_real_arrival_spacing_and_key_flags(self):
        rows = [
            {"receive_qpc_us": 10, "packet_bytes": 485144, "keyframe": True},
            {"receive_qpc_us": 10, "packet_bytes": 555, "keyframe": False},
            {"receive_qpc_us": 1110, "packet_bytes": 1234, "keyframe": True},
        ]
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp, "trace.csv")
            bench.write_sender_trace(rows, file)
            self.assertEqual(file.read_bytes(), b"0,485144,1\n0,555,0\n1100,1234,1\n")
        sizes = bench.au_sizes(rows, 1000)
        self.assertEqual(sizes["startup_idr_bytes"], 485144)
        self.assertEqual(sizes["steady_idr"]["max_bytes"], 1234)
        self.assertIsNone(sizes["steady_non_idr"])

    def test_known_709_codes(self):
        self.assertEqual(bench.limited_709(bench.SWATCHES["black"]), [16, 128, 128])
        self.assertEqual(bench.limited_709(bench.SWATCHES["white"]), [235, 128, 128])
        self.assertEqual(bench.limited_709(bench.SWATCHES["red"]), [63, 102, 240])
        with self.assertRaises(ValueError):
            bench.assess_swatches(b"", 2560, 1440)

    def test_duplicate_cadence_uses_the_entire_steady_window(self):
        rows = [
            {"receive_qpc_us": 0, "source_frame": 1},
            {"receive_qpc_us": 1_000_000, "source_frame": 1},  # warm-up duplicate
            {"receive_qpc_us": 1_100_000, "source_frame": 2},
            {"receive_qpc_us": 1_200_000, "source_frame": 2},
            {"receive_qpc_us": 1_300_000},  # invalid barcode
            {"receive_qpc_us": 1_400_000, "source_frame": 2},
            {"receive_qpc_us": 1_600_000, "source_frame": 3},
            {"receive_qpc_us": 2_000_000, "source_frame": 3},
        ]
        report = bench.fresh_cadence(rows, 1_000_000, 2_000_000)
        self.assertEqual(report["access_units"], 7)
        self.assertEqual(report["verified_access_units"], 6)
        self.assertEqual(report["duplicate_source_access_units"], 4)
        self.assertEqual(report["distinct_source_ids"], 2)
        self.assertEqual(report["verified_fresh_ids_per_second"], 2)
        self.assertEqual(report["longest_without_verified_fresh_id_ms"], 500)

    def test_no_fresh_id_never_claims_a_short_gap(self):
        self.assertIsNone(bench.fresh_cadence([], 1000, 1000))
        rows = [{"receive_qpc_us": 1, "source_frame": 1},
                {"receive_qpc_us": 500, "source_frame": 1}]
        report = bench.fresh_cadence(rows, 100, 1100)
        self.assertEqual(report["verified_fresh_ids_per_second"], 0)
        self.assertEqual(report["longest_without_verified_fresh_id_ms"], 1)

    @unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"),
                         "requires FFmpeg/FFprobe and libx265")
    def test_hevc_vui_is_checked_independently_of_raw_swatches(self):
        capabilities = subprocess.check_output(["ffmpeg", "-hide_banner", "-encoders"], text=True)
        if "libx265" not in capabilities:
            self.skipTest("requires libx265")
        width, height = 320, 180
        colors = [(0, 0, 0), *bench.SWATCHES.values(), (0, 0, 0)]
        rgb = b"".join(bytes(color) * (width // 10) for color in colors) * height
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp, "good.nut")
            bad = Path(tmp, "bad.nut")
            cmd = ["ffmpeg", "-v", "error", "-filter_threads", "1", "-f", "rawvideo",
                   "-pixel_format", "rgb24", "-video_size", f"{width}x{height}", "-i", "pipe:0",
                   "-vf", "scale=in_range=full:out_range=tv:out_color_matrix=bt709",
                   "-pix_fmt", "yuv420p", "-c:v", "libx265", "-profile:v", "main",
                   "-x265-params", "lossless=1:pools=none:frame-threads=1:repeat-headers=1:colorprim=bt709:transfer=bt709:colormatrix=bt709:range=limited",
                   "-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709",
                   "-color_trc", "bt709", str(file)]
            subprocess.run(cmd, input=rgb * 2, check=True, capture_output=True, timeout=20)
            # Change only the SPS matrix to BT.470BG, never re-encode the pixels.
            subprocess.run(["ffmpeg", "-v", "error", "-i", str(file), "-map", "0:v",
                            "-c:v", "copy", "-bsf:v", "hevc_metadata=matrix_coefficients=5",
                            str(bad)], check=True, capture_output=True, timeout=20)
            first = bench.vui_report("ffmpeg", "ffprobe", file, width, height)
            second = bench.vui_report("ffmpeg", "ffprobe", bad, width, height)
            self.assertTrue(first["passed"], first)
            self.assertFalse(second["passed"], second)
            self.assertEqual(second["mismatches"]["color_space"]["observed"], "bt470bg")
            for candidate in (file, bad):
                swatches = bench.swatch_report("ffmpeg", candidate, width, height)
                self.assertTrue(swatches["passed"], swatches)

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires software FFmpeg/swscale")
    def test_swatches_detect_601_and_full_range(self):
        width, height = 320, 180
        # 10 equal RGB stripes with black margins around the eight swatches.
        colors = [(0, 0, 0), *bench.SWATCHES.values(), (0, 0, 0)]
        rgb = b"".join(bytes(color) * (width // 10) for color in colors) * height
        for matrix, levels, passed in [("bt709", "tv", True), ("bt601", "tv", False),
                                        ("bt709", "full", False)]:
            with self.subTest(matrix=matrix, levels=levels):
                plane = subprocess.run(
                    ["ffmpeg", "-v", "error", "-filter_threads", "1", "-f", "rawvideo",
                     "-pixel_format", "rgb24", "-video_size", f"{width}x{height}", "-i", "pipe:0",
                     "-vf", f"scale=in_range=full:out_range={levels}:out_color_matrix={matrix}",
                     "-pix_fmt", "yuv420p", "-frames:v", "1", "-f", "rawvideo", "pipe:1"],
                    input=rgb, capture_output=True, check=True, timeout=10).stdout
                report = bench.assess_swatches(plane, width, height)
                self.assertEqual(report["passed"], passed, report)


if __name__ == "__main__":
    unittest.main()
