//! Limit the ASR worker and its newly created ONNX Runtime threads to the
//! fastest permitted pair when Android exposes heterogeneous CPU topology.

use std::ffi::c_int;

const WORD_BITS: usize = usize::BITS as usize;
type Mask = [usize; 1024 / WORD_BITS];

unsafe extern "C" {
    fn sched_getaffinity(pid: c_int, size: usize, mask: *mut Mask) -> c_int;
    fn sched_setaffinity(pid: c_int, size: usize, mask: *const Mask) -> c_int;
}

pub fn pin_big_pair() -> Option<[usize; 2]> {
    let mut mask: Mask = [0; 1024 / WORD_BITS];
    // SAFETY: zero addresses the calling thread and mask is a writable cpu_set_t.
    if unsafe { sched_getaffinity(0, size_of::<Mask>(), &mut mask) } != 0 {
        return None;
    }
    let cpus: Vec<_> = (0..1024)
        .filter(|cpu| mask[cpu / WORD_BITS] & (1 << (cpu % WORD_BITS)) != 0)
        .collect();
    if cpus.len() <= 2 {
        return None;
    }
    let ranked = |file: &str| {
        let mut ranks = cpus
            .iter()
            .map(|&cpu| {
                let score =
                    std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{cpu}/{file}"))
                        .ok()?
                        .trim()
                        .parse::<u32>()
                        .ok()?;
                Some((score, cpu))
            })
            .collect::<Option<Vec<_>>>()?;
        ranks.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        // Keep the scheduler's full mask on symmetric systems.
        (ranks.first()?.0 > ranks.last()?.0).then_some([ranks[0].1, ranks[1].1])
    };
    let pair = ranked("cpu_capacity").or_else(|| ranked("cpufreq/cpuinfo_max_freq"))?;
    mask.fill(0);
    for cpu in pair {
        mask[cpu / WORD_BITS] |= 1 << (cpu % WORD_BITS);
    }
    // SAFETY: mask contains only CPUs allowed by sched_getaffinity.
    (unsafe { sched_setaffinity(0, size_of::<Mask>(), &mask) } == 0).then_some(pair)
}
