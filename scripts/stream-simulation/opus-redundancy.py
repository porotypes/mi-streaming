#!/usr/bin/env python3
"""Offline 5 ms stereo Opus A/B with explicit previous-packet redundancy."""
import argparse
import ctypes as ct
from ctypes.util import find_library
import json
import math
import random

RATE, CHANNELS, SAMPLES, MS = 48000, 2, 240, 5
LOW_DELAY = 2051
SET_BITRATE, SET_VBR, GET_LOOKAHEAD = 4002, 4006, 4027
HEADER, COPY_LENGTHS = 40, 4
FRAME = ct.c_int16 * (SAMPLES * CHANNELS)
PACKETS = 600


def checked(value):
    if value < 0:
        raise RuntimeError(f"libopus error {value}")
    return value


class Opus:
    def __init__(self, library):
        self.lib = ct.CDLL(library)
        ptr, num = ct.c_void_p, ct.c_int
        prototypes = {
            "opus_encoder_create": ([num, num, num, ct.POINTER(num)], ptr),
            "opus_encoder_ctl": ([ptr, num], num),  # remaining arguments are variadic
            "opus_encoder_destroy": ([ptr], None),
            "opus_decoder_create": ([num, num, ct.POINTER(num)], ptr),
            "opus_decoder_destroy": ([ptr], None),
            "opus_encode": ([ptr, ct.POINTER(ct.c_int16), num, ptr, num], num),
            "opus_decode": ([ptr, ptr, num, ct.POINTER(ct.c_int16), num, num], num),
            "opus_get_version_string": ([], ct.c_char_p),
        }
        for name, (args, result) in prototypes.items():
            method = getattr(self.lib, name)
            method.argtypes, method.restype = args, result

    def encode(self, frames):
        error, ahead = ct.c_int(), ct.c_int()
        encoder = self.lib.opus_encoder_create(RATE, CHANNELS, LOW_DELAY, ct.byref(error))
        checked(error.value)
        try:
            checked(self.lib.opus_encoder_ctl(encoder, SET_BITRATE, ct.c_int(128000)))
            checked(self.lib.opus_encoder_ctl(encoder, SET_VBR, ct.c_int(0)))
            checked(self.lib.opus_encoder_ctl(encoder, GET_LOOKAHEAD, ct.byref(ahead)))
            output = ct.create_string_buffer(1275)
            result = []
            for frame in frames:
                size = checked(self.lib.opus_encode(encoder, frame, SAMPLES, output, len(output)))
                result.append(output.raw[:size])
            return result, ahead.value
        finally:
            self.lib.opus_encoder_destroy(encoder)

    def decode(self, packets):
        error = ct.c_int()
        decoder = self.lib.opus_decoder_create(RATE, CHANNELS, ct.byref(error))
        checked(error.value)
        try:
            out = FRAME()
            result = []
            for packet in packets:
                length = checked(self.lib.opus_decode(decoder, packet, len(packet or b""), out,
                                                      SAMPLES, 0))
                assert length == SAMPLES, length
                result.append(tuple(out))
            return result
        finally:
            self.lib.opus_decoder_destroy(decoder)


def fixture():
    rnd = random.Random(1410)
    frames = []
    for block in range(PACKETS):
        frame = []
        for i in range(SAMPLES):
            n = block * SAMPLES + i
            t = n / RATE
            phase = n % 7200
            burst = rnd.uniform(-0.24, 0.24) * math.exp(-phase / 130)
            for channel in range(CHANNELS):
                wave = (0.39 * math.sin(math.tau * (183 + 17 * channel) * t)
                        + 0.16 * math.sin(math.tau * (659 + 83 * channel) * t)
                        + 0.08 * math.sin(math.tau * (2327 - 313 * channel) * t)
                        + burst * (1 if channel == 0 else -0.8))
                frame.append(round(wave * 32767))
        frames.append(FRAME(*frame))
    return frames


def recover(packets, absent, late, redundant):
    # Receiver-side model, not an AudioTrack buffer. Every slot has the same
    # deadline. A usable future datagram can deliver its previous-packet copy.
    arrivals = [None if i in absent else i * MS + 2 + (13 if i in late else 0)
                for i in range(len(packets))]
    result, used = [], 0
    for i, packet in enumerate(packets):
        deadline = i * MS + 2 + 10
        original = arrivals[i]
        copy = arrivals[i + 1] if redundant and i + 1 < len(packets) else None
        if original is not None and original <= deadline and (copy is None or original <= copy):
            result.append(packet)
        elif copy is not None and copy <= deadline:
            result.append(packet)
            used += 1
        else:
            result.append(None)
    return result, used


def audio_snr(ref, decoded, lag):
    original = [v for block in ref for v in block]
    audio = [v for block in decoded for v in block]
    offset = lag * CHANNELS
    pairs = zip(original[:len(original) - offset], audio[offset:])
    signal = noise = 0
    for sample, actual in pairs:
        signal += sample * sample
        noise += (sample - actual) ** 2
    return 10 * math.log10(signal / noise)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--opus-lib", help="path to the native libopus shared library")
    args = parser.parse_args()
    library = args.opus_lib or find_library("opus")
    if not library:
        parser.error("install libopus or pass --opus-lib")
    opus = Opus(library)
    frames = fixture()
    packets, delay = opus.encode(frames)
    pristine = opus.decode(packets)
    pulse = [FRAME() for _ in range(5)]
    pulse[2][0] = 25000
    encoded_pulse, _ = opus.encode(pulse)
    left = [v for block in opus.decode(encoded_pulse) for v in block[::2]]
    impulse_lag = max(range(len(left)), key=lambda i: abs(left[i])) - 2 * SAMPLES
    assert abs(impulse_lag - delay) < 4, (delay, impulse_lag)
    assert all(len(p) == 80 for p in packets)
    result = {"libopus": opus.lib.opus_get_version_string().decode(),
              "codec_lookahead_samples": delay, "codec_lookahead_ms": 1000 * delay / RATE,
              "impulse_peak_lag_samples": impulse_lag,
              "clean_stereo_snr_db": round(audio_snr(frames, pristine, delay), 2),
              "modeled_udp_mbps": {
                  "pcm": (ct.sizeof(FRAME) + HEADER) * 8 / MS / 1000,
                  "opus": sum(HEADER + len(p) for p in packets) * 8 / (PACKETS * MS) / 1000,
                  "copy": (sum(HEADER + COPY_LENGTHS + len(p) for p in packets)
                           + sum(map(len, packets[:-1]))) * 8 / (PACKETS * MS) / 1000,
              }, "trials": {}}
    for name, absent, late, expected in [
            ("clean", set(), set(), (0, 0)),
            ("isolated-loss", {120, 300, 450}, set(), (3, 0)),
            ("out-of-budget-late", set(), {120, 450}, (2, 0)),
            ("two-packet-burst", {300, 301}, set(), (2, 1)),
            ("two-packet-burst-and-late-tail", {300, 301}, {302}, (3, 2))]:
        plain, _ = recover(packets, absent, late, False)
        protected, copies = recover(packets, absent, late, True)
        gaps = plain.count(None), protected.count(None)
        assert gaps == expected, (name, gaps)
        plain_playback = opus.decode(plain)
        assert (plain_playback == pristine) == (gaps[0] == 0), name
        playback = opus.decode(protected)
        if gaps[1] == 0:
            assert playback == pristine, f"{name}: recovered decoder input was not exact"
        assert all(packet is None or packet == packets[i] for i, packet in enumerate(protected))
        result["trials"][name] = {
            "pcm_missing_slots": gaps[0], "opus_plc_slots": gaps[0],
            "copy_plc_slots": gaps[1], "recovered_before_deadline": copies,
            "copy_equals_clean_opus_samples": playback == pristine,
        }
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
