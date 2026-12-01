//! Per-estimate cost of WARM's 8-bit traversal estimate (`VGraph::est` / `est4`) on SIFT-1M codes.
//! usage: kcost-warm <sift_train.f32> <sift_test.f32> <regime hot1|hot2|cold> <kernel est|est4|dot>
//!        <prefetch own|none> [--icount <batches>]
#![allow(dead_code)]
use std::hint::black_box;
use std::time::Instant;

mod kernels;
#[path = "../../../../../src/core/qgraph/vnni.rs"]
mod vnni;
mod compatibility {
    pub fn var(k: &str) -> Result<String, std::env::VarError> {
        std::env::var(k)
    }
}

use kernels::{dot_i8_query, dot_i8_query_x4, prefetch_bytes};

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn getpid() -> i32;
}

const D: usize = 128;
const BATCH: usize = 32; // neighbours per expansion (degree-sized)
const IDS: usize = 1 << 16; // id stream length, a multiple of BATCH

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Core clock from a chain of dependent register adds (1 cycle each, 8 per iteration); immediate adds are
/// folded at rename on Golden Cove and later and would read as several adds per cycle.
fn ghz() -> f64 {
    let n: u64 = 1_000_000;
    let t = Instant::now();
    // SAFETY: register-only loop.
    unsafe {
        std::arch::asm!(
            "2:", "add {a}, {b}", "add {a}, {b}", "add {a}, {b}", "add {a}, {b}",
            "add {a}, {b}", "add {a}, {b}", "add {a}, {b}", "add {a}, {b}",
            "dec {c}", "jnz 2b",
            a = inout(reg) 0u64 => _, b = in(reg) black_box(1u64), c = inout(reg) n => _, options(nostack)
        );
    }
    (n * 8) as f64 / t.elapsed().as_nanos() as f64
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (train, test, regime, kernel, pf) =
        (&a[1], &a[2], a[3].as_str(), a[4].as_str(), a[5].as_str());
    let icount: Option<usize> = a
        .iter()
        .position(|x| x == "--icount")
        .map(|i| a[i + 1].parse().unwrap());
    let rows = match regime {
        "hot1" => 32,
        "hot2" => 2048,
        "cold" => 1_000_000,
        _ => panic!("regime"),
    };
    let raw = std::fs::read(train).unwrap();
    let f = |b: &[u8], i: usize| f32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap());
    // 64-byte aligned code rows (stride 128 = d, as the 8-bit vertex layout), separate scale and norm arrays.
    let mut codes_buf = vec![0i8; rows * D + 64];
    let off = codes_buf.as_ptr().align_offset(64);
    let codes = &mut codes_buf[off..off + rows * D];
    let mut scales = vec![0f32; rows];
    let mut half_norms = vec![0f32; rows];
    for v in 0..rows {
        let mut n2 = 0f32;
        for j in 0..D {
            let x = f(&raw, v * D + j);
            codes[v * D + j] = (x / 2.0) as i8;
            n2 += x * x;
        }
        scales[v] = 2.0;
        half_norms[v] = n2 / 2.0;
    }
    drop(raw);
    let traw = std::fs::read(test).unwrap();
    let qc: Vec<i8> = (0..D).map(|j| (f(&traw, j) / 2.0) as i8).collect();
    let qsum = vnni::query_sum(&qc);
    let w = 0.5f32;
    let mut rng = Rng(7);
    let ids: Vec<u32> = (0..IDS)
        .map(|_| (rng.next() % rows as u64) as u32)
        .collect();
    let zero = black_box(0u32);
    let prefetch_on = pf == "own";
    let code = |v: u32| &codes[v as usize * D..v as usize * D + D];

    // One batch of BATCH estimates; the first id depends on `acc` (through an opaque zero) so
    // consecutive batches cannot overlap, as consecutive expansions of a traversal cannot.
    let run = |batches: usize, mut acc: u32| -> u32 {
        let mut p = 0;
        for _ in 0..batches {
            let mut b = [0u32; BATCH];
            b.copy_from_slice(&ids[p..p + BATCH]);
            b[0] = (b[0] + (acc & zero)) % rows as u32;
            if prefetch_on {
                for &u in &b {
                    prefetch_bytes(code(u));
                    prefetch_bytes(unsafe {
                        std::slice::from_raw_parts(scales.as_ptr().add(u as usize) as *const i8, 1)
                    });
                    prefetch_bytes(unsafe {
                        std::slice::from_raw_parts(
                            half_norms.as_ptr().add(u as usize) as *const i8,
                            1,
                        )
                    });
                }
            }
            match kernel {
                "est" => {
                    for &v in &b {
                        let dot = dot_i8_query(&qc, code(v), qsum) as f32;
                        let e = half_norms[v as usize] * w - scales[v as usize] * dot;
                        acc = acc.wrapping_add(e.to_bits());
                    }
                }
                "dot" => {
                    for &v in &b {
                        acc = acc.wrapping_add(dot_i8_query(&qc, code(v), qsum) as u32);
                    }
                }
                "est4" => {
                    for g in b.chunks_exact(4) {
                        let rs = [code(g[0]), code(g[1]), code(g[2]), code(g[3])];
                        let d4 = dot_i8_query_x4(&qc, rs, qsum);
                        for i in 0..4 {
                            let v = g[i] as usize;
                            let e = half_norms[v] * w - scales[v] * d4[i] as f32;
                            acc = acc.wrapping_add(e.to_bits());
                        }
                    }
                }
                _ => panic!("kernel"),
            }
            p += BATCH;
            if p + BATCH > IDS {
                p = 0;
            }
        }
        acc
    };

    let mut acc = run(IDS / BATCH, 0); // warm: tier detection, page faults, caches
    if let Some(r) = icount {
        // SAFETY: signals the tracing parent (icount) to start and stop counting.
        unsafe { kill(getpid(), 12) };
        acc = run(r, acc);
        unsafe { kill(getpid(), 12) };
        println!("{}", black_box(acc));
        return;
    }
    // Lines touched per estimate over the actual id stream.
    let mut lines = 0usize;
    let span = |addr: usize, len: usize| (addr + len - 1) / 64 - addr / 64 + 1;
    for &v in &ids[..4096] {
        let v = v as usize;
        lines += span(codes.as_ptr() as usize + v * D, D);
        if kernel != "dot" {
            lines += span(scales.as_ptr() as usize + v * 4, 4)
                + span(half_norms.as_ptr() as usize + v * 4, 4);
        }
    }
    // Trial length ~3 ms by a probe, then 200 trials, each bracketed by the clock calibration.
    let t = Instant::now();
    acc = run(200, acc);
    let per = t.elapsed().as_nanos() as f64 / 200.0;
    let batches = ((3e6 / per) as usize).max(50);
    let mut trials = Vec::new();
    for _ in 0..200 {
        let g0 = ghz();
        let t = Instant::now();
        acc = run(batches, acc);
        let ns = t.elapsed().as_nanos() as f64 / (batches * BATCH) as f64;
        let g1 = ghz();
        trials.push((ns, g0, g1));
    }
    black_box(acc);
    let tier = kernels::tier_id();
    let tr: Vec<String> = trials
        .iter()
        .map(|(n, a, b)| format!("[{n:.4},{a:.3},{b:.3}]"))
        .collect();
    println!(
        "{{\"system\":\"warm\",\"kernel\":\"{kernel}\",\"regime\":\"{regime}\",\"prefetch\":\"{pf}\",\"tier\":{tier},\"rows\":{rows},\"batch\":{BATCH},\"lines_per_est\":{:.3},\"payload_bytes_per_est\":{},\"trials_ns_ghz0_ghz1\":[{}]}}",
        lines as f64 / 4096.0,
        if kernel == "dot" { D } else { D + 8 },
        tr.join(",")
    );
}
