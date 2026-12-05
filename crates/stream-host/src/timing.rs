//! Summarize selected FFmpeg 9.0.2 debug timestamps; never emit raw diagnostics.
use serde::Serialize;

const MAX_MS: f64 = 1000.0; // Reject implausible spans/large clock jumps, counting them below.

#[derive(Default, Serialize)]
pub struct Stage {
    pub samples: usize,
    pub missing: usize,
    pub invalid: usize,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
}

#[derive(Serialize)]
pub struct Trace {
    pub mux_rows: usize,
    pub prep_rows: usize,
    pub prepare_readback_scale: Stage,
    pub mux_total_first_probe_to_pre_mux: Stage,
    pub encode_reported: Stage,
}

#[derive(Default)]
struct Values {
    samples: Vec<f64>,
    invalid: usize,
}

impl Values {
    fn record(&mut self, sample: Option<&str>, multiplier: f64) {
        if let Some(token) = sample {
            match token.parse::<f64>().ok().map(|value| value * multiplier) {
                Some(value) if value > 0.0 && value <= MAX_MS => self.samples.push(value),
                _ => self.invalid += 1,
            }
        }
    }

    fn finish(mut self, requested: usize) -> Stage {
        self.samples.sort_by(f64::total_cmp);
        let at = |p: usize| {
            let rank = (self.samples.len() * p).div_ceil(100);
            rank.checked_sub(1).map(|i| self.samples[i])
        };
        Stage {
            missing: requested - self.samples.len() - self.invalid,
            invalid: self.invalid,
            samples: self.samples.len(),
            p50_ms: at(50),
            p95_ms: at(95),
            p99_ms: at(99),
        }
    }
}

pub fn summarize(log: &[u8], frames: usize, warmup: usize) -> Trace {
    let mut mux_rows = 0;
    let mut prep_rows = 0;
    let (mut prep, mut total, mut encode) =
        (Values::default(), Values::default(), Values::default());
    for line in String::from_utf8_lossy(log).lines() {
        // Names are scoped to the two explicitly inserted filters, not other timings.
        if line.starts_with("[bench@mi_prep_end @ ") {
            if let Some((_, rest)) = line.split_once("] t:") {
                prep_rows += 1;
                if (warmup + 1..=frames).contains(&prep_rows) {
                    prep.record(rest.split_ascii_whitespace().next(), 1000.0);
                }
            }
        }
        if let Some((_, rest)) = line.split_once("muxer <- pts:") {
            if let Some(body) = rest
                .split_once(" latency(")
                .and_then(|(_, s)| s.strip_suffix(')'))
            {
                mux_rows += 1;
                if (warmup + 1..=frames).contains(&mux_rows) {
                    let mut parts = body.split(", ");
                    total.record(
                        parts
                            .next()
                            .and_then(|s| s.strip_prefix("total:"))
                            .and_then(|s| s.strip_suffix("ms")),
                        1.0,
                    );
                    // "filter-encode:" and "encode-mux:" are not encode-only.
                    // FFmpeg intentionally omits spans below a fraction of total.
                    let sample = parts.find_map(|p| {
                        p.strip_prefix("encode ")
                            .and_then(|v| v.split_once("ms/"))
                            .filter(|(_, pct)| {
                                pct.strip_suffix('%')
                                    .is_some_and(|n| n.parse::<u32>().is_ok())
                            })
                            .map(|(ms, _)| ms)
                    });
                    encode.record(sample, 1.0);
                }
            }
        }
    }
    let wanted = frames.saturating_sub(warmup);
    Trace {
        mux_rows,
        prep_rows,
        prepare_readback_scale: prep.finish(wanted),
        mux_total_first_probe_to_pre_mux: total.finish(wanted),
        encode_reported: encode.finish(wanted),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_omissions_and_bad_values_never_become_zero() {
        let log = b"[bench@mi_prep_end @ 0xaf] t:0.999999 avg:0\n\
[bench@mi_prep_end @ 0xaf] t:0.0042 avg:0\n\
[bench@mi_prep_end @ 0xaf] t:-1.0000 avg:0\n\
[bench@mi_prep_end @ 0xaf] t:20 avg:0\n\
[bench @ 0xff] t:0.001 avg:0\n\
muxer <- pts:0 dummy latency(total:900ms, encode 90ms/10%)\n\
muxer <- pts:1 dummy latency(total:8ms, filter-encode: 6ms/75%, encode 1ms/12%)\n\
muxer <- pts:2 dummy latency(total:1.23ms, encode-mux: 1ms/81%)\n\
muxer <- pts:3 dummy latency(total:-5ms, encode nanms/12%)\n\
muxer <- pts:4 dummy latency(total:3s, encode 2s/12%)\n\
muxer <- pts:5 dummy latency(total:2e-1ms, encode 0.1ms/50%)\n";
        let r = summarize(log, 5, 1);
        assert_eq!((r.mux_rows, r.prep_rows), (6, 4));
        assert_eq!(
            (
                r.prepare_readback_scale.samples,
                r.prepare_readback_scale.invalid,
                r.prepare_readback_scale.missing
            ),
            (1, 2, 1)
        );
        assert_eq!(r.prepare_readback_scale.p95_ms, Some(4.2));
        assert_eq!(
            (
                r.encode_reported.samples,
                r.encode_reported.invalid,
                r.encode_reported.missing
            ),
            (1, 1, 2)
        );
        assert_eq!(
            (
                r.mux_total_first_probe_to_pre_mux.samples,
                r.mux_total_first_probe_to_pre_mux.invalid,
                r.mux_total_first_probe_to_pre_mux.missing
            ),
            (2, 1, 1)
        );
        assert_eq!(r.mux_total_first_probe_to_pre_mux.p95_ms, Some(8.0));
        let empty = summarize(b"muxer <- pts:1 dummy latency()", 1, 0);
        assert_eq!(empty.encode_reported.p95_ms, None);
        assert_eq!(empty.encode_reported.missing, 1);
        assert_eq!(empty.mux_total_first_probe_to_pre_mux.samples, 0);
    }
}
