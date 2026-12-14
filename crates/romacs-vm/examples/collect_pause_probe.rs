//! Full-collection pause against retained heap size, for the D1 receipt.
//!
//! Retains N conses in a declared special, then times five explicit
//! `collect_garbage` calls on that heap. The empty-heap row isolates the fixed root
//! cost (every symbol slot is a root). Output is one JSON line per size so
//! the numbers can be quoted beside load.
//!
//! Example: `collect_pause_probe` 0 250000 1000000 4000000
use romacs_vm::Vm;
use std::time::Instant;

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join("/"))
        .unwrap_or_default()
}

fn main() {
    let sizes: Vec<usize> = std::env::args()
        .skip(1)
        .map(|a| a.parse().expect("size"))
        .collect();
    assert!(!sizes.is_empty(), "usage: collect_pause_probe SIZE...");
    for &n in &sizes {
        let mut vm = Vm::new();
        vm.eval_source("(defvar pause-probe-big nil)").unwrap();
        let build = format!(
            "(setq pause-probe-big (let ((l nil) (i 0)) (while (< i {n}) (setq l (cons i l) i (1+ i))) l))"
        );
        vm.eval_source(&build).unwrap();
        let answer = vm.eval_source("(length pause-probe-big)").unwrap();
        assert_eq!(answer.display().unwrap(), n.to_string());
        let load_before = load();
        let pauses_ns: [u128; 5] = std::array::from_fn(|_| {
            let start = Instant::now();
            vm.collect_garbage();
            start.elapsed().as_nanos()
        });
        let stats = vm.heap_stats();
        let mut sorted = pauses_ns;
        sorted.sort_unstable();
        let median = sorted[sorted.len() / 2];
        let per_object = cost_per_object(median, stats.live_objects);
        println!(
            "{{\"retained_conses\":{n},\"live_objects\":{},\"live_bytes\":{},\"capacity_bytes\":{},\"collections\":{},\"pauses_ns\":{pauses_ns:?},\"median_ns\":{median},\"min_ns\":{},\"max_ns\":{},\"ns_per_live_object\":{per_object},\"load_before\":\"{load_before}\",\"load_after\":\"{}\"}}",
            stats.live_objects,
            stats.live_bytes,
            stats.capacity_bytes,
            stats.collections,
            sorted[0],
            sorted[sorted.len() - 1],
            load()
        );
    }
}

/// Decimal nanoseconds rounded to even at two places. Even `Duration::MAX`
/// in hundredths of a nanosecond fits in u128.
fn cost_per_object(nanos: u128, objects: usize) -> String {
    if objects == 0 { return "0.00".to_owned(); }
    let count = objects as u128;
    let scaled = nanos * 100;
    let mut cost = scaled / count;
    let twice_remainder = (scaled % count) * 2;
    if twice_remainder > count || (twice_remainder == count && cost % 2 == 1) {
        cost += 1;
    }
    format!("{}.{:02}", cost / 100, cost % 100)
}

#[test]
fn per_object_reports_wide_samples_and_rounds_once() {
    assert_eq!(cost_per_object(1, 0), "0.00");
    assert_eq!(cost_per_object(1, 8), "0.12");
    assert_eq!(cost_per_object(3, 8), "0.38");
    assert_eq!(cost_per_object(2, 3), "0.67");
    assert_eq!(cost_per_object(1_u128 << 64, 1), "18446744073709551616.00");
}
