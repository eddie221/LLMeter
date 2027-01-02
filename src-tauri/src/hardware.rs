//! What this machine can give a local model: the memory a model may occupy, the memory
//! bandwidth decode speed is bound by, and the backends that run here. The Import Model
//! page combines it with each model's structure to judge whether it runs (see
//! `src/lib/modelFit.ts`). Detection only reads `sysctl` and `nvidia-smi`; nothing is
//! benchmarked.

use serde::Serialize;
use std::process::Command;

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GpuInfo {
    pub name: String,
    pub memory_total_bytes: u64,
    pub memory_free_bytes: u64,
    /// The GPU has no memory of its own; the two fields above are the system's.
    pub shares_ram: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HardwareProfile {
    /// `macos`, `linux` or `windows`.
    pub os: String,
    /// `aarch64`, `x86_64`, ...
    pub arch: String,
    /// The chip or CPU name, e.g. "Apple M4 Pro".
    pub chip: String,
    pub cpu_cores: usize,
    pub gpu_cores: Option<u32>,
    pub total_memory_bytes: u64,
    pub available_memory_bytes: u64,
    /// True on Apple Silicon and NVIDIA GB10: the GPU uses system RAM.
    pub unified_memory: bool,
    pub gpus: Vec<GpuInfo>,
    /// `metal`, `cuda` or `cpu`: where llama.cpp runs a model's layers.
    pub accelerator: String,
    /// The bytes a loaded model (weights, KV cache, buffers) can occupy.
    pub model_capacity_bytes: u64,
    /// How `model_capacity_bytes` was decided, shown in the UI.
    pub capacity_source: String,
    /// Memory bandwidth decode reads weights at, GB/s (10^9 bytes per second).
    pub bandwidth_gbps: f64,
    /// Whether the bandwidth came from the chip table (`table`) or a fallback (`estimate`).
    pub bandwidth_source: String,
    /// Backends that can run here: `llama.cpp` always, `mlx` on Apple Silicon.
    pub backends: Vec<String>,
}

/// Published unified-memory bandwidth of Apple Silicon chips, GB/s. Chips sold in two
/// GPU configurations list the higher-bandwidth one with its minimum GPU core count.
const APPLE_BANDWIDTH: &[(&str, u32, f64)] = &[
    ("M1 Ultra", 0, 800.0),
    ("M1 Max", 0, 400.0),
    ("M1 Pro", 0, 200.0),
    ("M1", 0, 68.25),
    ("M2 Ultra", 0, 800.0),
    ("M2 Max", 0, 400.0),
    ("M2 Pro", 0, 200.0),
    ("M2", 0, 100.0),
    ("M3 Ultra", 0, 819.0),
    ("M3 Max", 40, 400.0),
    ("M3 Max", 0, 300.0),
    ("M3 Pro", 0, 150.0),
    ("M3", 0, 100.0),
    ("M4 Max", 40, 546.0),
    ("M4 Max", 0, 410.0),
    ("M4 Pro", 0, 273.0),
    ("M4", 0, 120.0),
    ("M5 Max", 0, 546.0),
    ("M5 Pro", 0, 273.0),
    ("M5", 0, 153.0),
];

/// The bandwidth of an Apple chip named like "Apple M4 Pro", or `None` when unknown.
pub fn apple_bandwidth(chip: &str, gpu_cores: Option<u32>) -> Option<f64> {
    let name = chip.trim_start_matches("Apple").trim();
    let cores = gpu_cores.unwrap_or(0);
    // Longest names first so "M4" does not match "M4 Pro".
    let mut best: Option<(usize, f64)> = None;
    for (model, min_cores, gbps) in APPLE_BANDWIDTH {
        let matches = name == *model || name.starts_with(&format!("{model} "));
        if !matches || cores < *min_cores {
            continue;
        }
        let rank = model.len() * 100 + *min_cores as usize;
        if best.map(|(r, _)| rank > r).unwrap_or(true) {
            best = Some((rank, *gbps));
        }
    }
    best.map(|(_, gbps)| gbps)
}

/// Published memory bandwidth of common NVIDIA GPUs, GB/s, matched as a substring of the
/// name `nvidia-smi` reports.
const NVIDIA_BANDWIDTH: &[(&str, f64)] = &[
    ("RTX 5090", 1792.0),
    ("RTX 5080", 960.0),
    ("RTX 5070 Ti", 896.0),
    ("RTX 5070", 672.0),
    ("RTX 5060 Ti", 448.0),
    ("RTX 4090", 1008.0),
    ("RTX 4080", 717.0),
    ("RTX 4070 Ti", 504.0),
    ("RTX 4070", 504.0),
    ("RTX 4060 Ti", 288.0),
    ("RTX 4060", 272.0),
    ("RTX 3090", 936.0),
    ("RTX 3080", 760.0),
    ("RTX 3070", 448.0),
    ("RTX 3060", 360.0),
    ("A100", 1555.0),
    ("H100", 3350.0),
    ("L40", 864.0),
    ("A6000", 768.0),
    ("GB10", 273.0),
];

pub fn nvidia_bandwidth(name: &str) -> Option<f64> {
    NVIDIA_BANDWIDTH
        .iter()
        .filter(|(model, _)| name.contains(model))
        .max_by_key(|(model, _)| model.len())
        .map(|(_, gbps)| *gbps)
}

/// The memory Metal lets one process keep resident: the `iogpu.wired_limit_mb` override
/// when set, otherwise about two thirds of RAM up to 36 GB and three quarters above
/// (Metal's `recommendedMaxWorkingSetSize`).
pub fn apple_capacity(total_bytes: u64, wired_limit_mb: Option<u64>) -> (u64, String) {
    if let Some(mb) = wired_limit_mb.filter(|mb| *mb > 0) {
        return (mb * 1024 * 1024, "iogpu.wired_limit_mb".into());
    }
    let ratio = if total_bytes <= 36 * GIB { 0.67 } else { 0.75 };
    ((total_bytes as f64 * ratio) as u64, format!("{}% of unified memory (Metal working set)", (ratio * 100.0) as u32))
}

/// System RAM a CPU-only model can use: what is available now minus 2 GB for the system.
pub fn cpu_capacity(available_bytes: u64) -> u64 {
    available_bytes.saturating_sub(2 * GIB)
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn sysctl(name: &str) -> Option<String> {
    command_output("sysctl", &["-n", name]).filter(|value| !value.is_empty())
}

fn apple_gpu_cores() -> Option<u32> {
    let text = command_output("system_profiler", &["SPDisplaysDataType"])?;
    text.lines()
        .find_map(|line| line.trim().strip_prefix("Total Number of Cores:"))
        .and_then(|value| value.trim().parse().ok())
}

/// By name too, because some drivers report the system's memory for a GB10.
fn shares_ram(name: &str, memory_total: &str) -> bool {
    name.contains("GB10") || memory_total.contains("N/A") || memory_total.contains("Not Supported")
}

/// Parses `nvidia-smi --query-gpu=name,memory.total,memory.free --format=csv,noheader,nounits`.
/// A GPU without memory of its own (GB10, as in DGX Spark) reports `[N/A]`; it gets the system's.
pub fn parse_nvidia_smi(text: &str, ram_total: u64, ram_available: u64) -> Vec<GpuInfo> {
    text.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split(',').map(str::trim).collect();
            if parts.len() < 3 {
                return None;
            }
            if shares_ram(parts[0], parts[1]) {
                return Some(GpuInfo {
                    name: parts[0].to_string(),
                    memory_total_bytes: ram_total,
                    memory_free_bytes: ram_available,
                    shares_ram: true,
                });
            }
            let mib = |value: &str| value.parse::<u64>().ok().map(|v| v * 1024 * 1024);
            Some(GpuInfo {
                name: parts[0].to_string(),
                memory_total_bytes: mib(parts[1])?,
                memory_free_bytes: mib(parts[2])?,
                shares_ram: false,
            })
        })
        .collect()
}

pub fn detect() -> HardwareProfile {
    use sysinfo::System;
    let mut sys = System::new();
    sys.refresh_memory();
    sys.refresh_cpu_all();
    let total = sys.total_memory();
    let available = sys.available_memory();
    let os = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();
    let cpu_cores = sys.cpus().len().max(1);
    let cpu_brand = sys.cpus().first().map(|cpu| cpu.brand().trim().to_string()).unwrap_or_default();
    let apple_silicon = os == "macos" && arch == "aarch64";

    if apple_silicon {
        let chip = sysctl("machdep.cpu.brand_string").unwrap_or_else(|| cpu_brand.clone());
        let gpu_cores = apple_gpu_cores();
        let wired = sysctl("iogpu.wired_limit_mb").and_then(|v| v.parse().ok());
        let (capacity, capacity_source) = apple_capacity(total, wired);
        let (bandwidth, bandwidth_source) = match apple_bandwidth(&chip, gpu_cores) {
            Some(gbps) => (gbps, "table"),
            None => (100.0, "estimate"),
        };
        return HardwareProfile {
            os,
            arch,
            chip,
            cpu_cores,
            gpu_cores,
            total_memory_bytes: total,
            available_memory_bytes: available,
            unified_memory: true,
            gpus: Vec::new(),
            accelerator: "metal".into(),
            model_capacity_bytes: capacity,
            capacity_source,
            bandwidth_gbps: bandwidth,
            bandwidth_source: bandwidth_source.into(),
            backends: vec!["llama.cpp".into(), "mlx".into()],
        };
    }

    let gpus = command_output(
        "nvidia-smi",
        &["--query-gpu=name,memory.total,memory.free", "--format=csv,noheader,nounits"],
    )
    .map(|text| parse_nvidia_smi(&text, total, available))
    .unwrap_or_default();
    if let Some(gpu) = gpus.iter().max_by_key(|gpu| gpu.memory_total_bytes) {
        let (bandwidth, bandwidth_source) = match nvidia_bandwidth(&gpu.name) {
            Some(gbps) => (gbps, "table"),
            None => (300.0, "estimate"),
        };
        let (unified, capacity, capacity_source) = if gpu.shares_ram {
            (true, cpu_capacity(available), "available unified memory minus 2 GB".to_string())
        } else {
            let vram: u64 = gpus.iter().map(|gpu| gpu.memory_free_bytes).sum();
            (false, vram.saturating_sub(512 * 1024 * 1024), format!("free VRAM on {} GPU(s)", gpus.len()))
        };
        return HardwareProfile {
            os,
            arch,
            chip: gpu.name.clone(),
            cpu_cores,
            gpu_cores: None,
            total_memory_bytes: total,
            available_memory_bytes: available,
            unified_memory: unified,
            accelerator: "cuda".into(),
            model_capacity_bytes: capacity,
            capacity_source,
            gpus,
            bandwidth_gbps: bandwidth,
            bandwidth_source: bandwidth_source.into(),
            backends: vec!["llama.cpp".into()],
        };
    }

    HardwareProfile {
        os,
        arch,
        chip: if cpu_brand.is_empty() { "CPU".into() } else { cpu_brand },
        cpu_cores,
        gpu_cores: None,
        total_memory_bytes: total,
        available_memory_bytes: available,
        unified_memory: false,
        gpus,
        accelerator: "cpu".into(),
        model_capacity_bytes: cpu_capacity(available),
        capacity_source: "available RAM minus 2 GB".into(),
        // Dual-channel DDR4/DDR5 desktops land around 40-70 GB/s; take the low end.
        bandwidth_gbps: 40.0,
        bandwidth_source: "estimate".into(),
        backends: vec!["llama.cpp".into()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_bandwidth_prefers_the_most_specific_chip_name() {
        assert_eq!(apple_bandwidth("Apple M4", None), Some(120.0));
        assert_eq!(apple_bandwidth("Apple M4 Pro", None), Some(273.0));
        assert_eq!(apple_bandwidth("Apple M4 Max", Some(32)), Some(410.0));
        assert_eq!(apple_bandwidth("Apple M4 Max", Some(40)), Some(546.0));
        assert_eq!(apple_bandwidth("Apple M1", Some(8)), Some(68.25));
        assert_eq!(apple_bandwidth("Apple M9", None), None);
    }

    #[test]
    fn apple_capacity_follows_the_metal_working_set_or_the_override() {
        let (cap, _) = apple_capacity(16 * GIB, None);
        assert_eq!(cap, (16.0 * GIB as f64 * 0.67) as u64);
        let (cap, _) = apple_capacity(64 * GIB, None);
        assert_eq!(cap, 48 * GIB);
        let (cap, source) = apple_capacity(64 * GIB, Some(57344));
        assert_eq!(cap, 56 * GIB);
        assert_eq!(source, "iogpu.wired_limit_mb");
    }

    #[test]
    fn nvidia_smi_csv_is_parsed_in_mib() {
        let gpus = parse_nvidia_smi("NVIDIA GeForce RTX 4090, 24564, 23000\nbad line\n", 0, 0);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].memory_total_bytes, 24564 * 1024 * 1024);
        assert_eq!(nvidia_bandwidth(&gpus[0].name), Some(1008.0));
        assert_eq!(nvidia_bandwidth("NVIDIA GeForce RTX 4070 Ti SUPER"), Some(504.0));
    }

    #[test]
    fn a_gpu_that_shares_ram_gets_the_systems_memory() {
        for line in ["NVIDIA GB10, [N/A], [N/A]", "NVIDIA GB10, 124610, 90000", "NVIDIA Other, [Not Supported], [Not Supported]"] {
            let gpus = parse_nvidia_smi(line, 120 * GIB, 100 * GIB);
            assert_eq!((gpus[0].memory_total_bytes, gpus[0].memory_free_bytes, gpus[0].shares_ram), (120 * GIB, 100 * GIB, true), "{line}");
        }
        assert_eq!(nvidia_bandwidth("NVIDIA GB10"), Some(273.0));
    }

    #[test]
    fn cpu_capacity_keeps_two_gigabytes_for_the_system() {
        assert_eq!(cpu_capacity(10 * GIB), 8 * GIB);
        assert_eq!(cpu_capacity(GIB), 0);
    }
}
