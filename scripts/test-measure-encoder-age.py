"""Software regression tests; does not exercise D3D11 or NVENC."""
import importlib.util
from pathlib import Path
import shutil
import subprocess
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

    def test_known_709_codes(self):
        self.assertEqual(bench.limited_709(bench.SWATCHES["black"]), [16, 128, 128])
        self.assertEqual(bench.limited_709(bench.SWATCHES["white"]), [235, 128, 128])
        self.assertEqual(bench.limited_709(bench.SWATCHES["red"]), [63, 102, 240])
        with self.assertRaises(ValueError):
            bench.assess_swatches(b"", 2560, 1440)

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
