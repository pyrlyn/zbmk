//! Human-readable durations, sizes and rates for the HTML report and the terminal summary.

const NANOS_PER_MICRO: f64 = 1e3;
const NANOS_PER_MILLI: f64 = 1e6;
const NANOS_PER_SEC: f64 = 1e9;
const BYTES_PER_KIB: f64 = 1024.0;
const BYTES_PER_MIB: f64 = BYTES_PER_KIB * BYTES_PER_KIB;
const BYTES_PER_GIB: f64 = BYTES_PER_MIB * BYTES_PER_KIB;
const THOUSAND: f64 = 1e3;
const MILLION: f64 = 1e6;

/// `1.23 ms`, `4.56 s`, `789 ns`.
pub fn duration(nanos: f64) -> String {
    if nanos >= NANOS_PER_SEC {
        format!("{:.3} s", nanos / NANOS_PER_SEC)
    } else if nanos >= NANOS_PER_MILLI {
        format!("{:.3} ms", nanos / NANOS_PER_MILLI)
    } else if nanos >= NANOS_PER_MICRO {
        format!("{:.3} µs", nanos / NANOS_PER_MICRO)
    } else {
        format!("{nanos:.0} ns")
    }
}

/// `12.3 MiB`, `512 B`.
pub fn bytes(value: f64) -> String {
    if value >= BYTES_PER_GIB {
        format!("{:.2} GiB", value / BYTES_PER_GIB)
    } else if value >= BYTES_PER_MIB {
        format!("{:.1} MiB", value / BYTES_PER_MIB)
    } else if value >= BYTES_PER_KIB {
        format!("{:.1} KiB", value / BYTES_PER_KIB)
    } else {
        format!("{value:.0} B")
    }
}

/// `1.5M/s`, `2.3k/s`, `4.20/s`.
pub fn rate(per_second: f64) -> String {
    if per_second >= MILLION {
        format!("{:.2}M/s", per_second / MILLION)
    } else if per_second >= THOUSAND {
        format!("{:.2}k/s", per_second / THOUSAND)
    } else {
        format!("{per_second:.2}/s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_pick_the_largest_whole_unit() {
        assert_eq!(duration(500.0), "500 ns");
        assert_eq!(duration(1_500.0), "1.500 µs");
        assert_eq!(duration(2_500_000.0), "2.500 ms");
        assert_eq!(duration(3_000_000_000.0), "3.000 s");
    }

    #[test]
    fn sizes_use_binary_units() {
        assert_eq!(bytes(512.0), "512 B");
        assert_eq!(bytes(2048.0), "2.0 KiB");
        assert_eq!(bytes(3.0 * BYTES_PER_MIB), "3.0 MiB");
    }

    #[test]
    fn rates_scale_to_thousands_and_millions() {
        assert_eq!(rate(4.2), "4.20/s");
        assert_eq!(rate(2_300.0), "2.30k/s");
        assert_eq!(rate(1_500_000.0), "1.50M/s");
    }
}
