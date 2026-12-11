#![allow(clippy::print_stdout)] // Ignored diagnostic tests print checksum and complexity tables.
//! Regenerate the `PINNED_G1_SHA256` table in `barretenberg/srs.rs`.
//!
//! For each canonical circuit, `circuit_stats` supplies the dyadic domain size.
//! The required SRS capacity is that size plus one G1 point.
//! These tests calculate the SHA-256 checksum of each required prefix from the local Aztec CRS.
//! They print entries for the checksum table without generating proofs.
//!
//! The tests require valid local CRS data and `libbb`. The test runner ignores them by default.
//! To regenerate the table:
//! 1. Run `cargo test -p outbe-zk-backend --test srs_pins -- --ignored --nocapture`.
//! 2. Copy the printed `(points, [..])` rows.
//! 3. Insert the rows into `PINNED_G1_SHA256`.

use sha2::{Digest, Sha256};

use outbe_zk::noir::demo_offer::DemoOffer;
use outbe_zk::noir::niflheim_offer::NiflheimOffer;
use outbe_zk::CircuitId;
use outbe_zk_backend::barretenberg::{acir_bytes, BarretenbergHandler};

const G1_POINT_SIZE: usize = 64;

fn acir(b64: &str) -> Vec<u8> {
    acir_bytes(b64).unwrap()
}

fn next_pow2(n: u32) -> u32 {
    2u32.pow((n as f64).log2().ceil() as u32)
}

fn cache_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("BB_CRS_PATH") {
        return p.into();
    }
    std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join(".bb-crs/bn254_g1.dat")
}

fn num_points(handler: &BarretenbergHandler, acir: &[u8]) -> u32 {
    let info = handler.circuit_stats(acir.to_vec()).unwrap();
    info.num_gates_dyadic.max(next_pow2(info.num_gates)) + 1
}

fn pin_row(label: &str, n: u32) -> String {
    let bytes = std::fs::read(cache_path()).unwrap();
    let need = n as usize * G1_POINT_SIZE;
    assert!(
        bytes.len() >= need,
        "local CRS too small for {label} ({need} bytes)"
    );
    let digest = Sha256::digest(&bytes[..need]);
    let body: Vec<String> = digest.iter().map(|b| format!("0x{b:02x}")).collect();
    format!("    // {label}\n    ({n}, [{}]),", body.join(", "))
}

/// Use this command:
/// ```sh
/// cargo test -p outbe-zk-backend --test srs_pins print_srs_pins -- --ignored --nocapture
/// ```
#[test]
#[ignore = "regen helper: needs valid local CRS + libbb; run with --ignored --nocapture"]
fn print_srs_pins() {
    BarretenbergHandler::init().unwrap();
    let handler = BarretenbergHandler::global();
    let circuits: &[(&str, &str)] = &[
        ("demo offer", DemoOffer::BYTECODE_B64),
        ("niflheim offer", NiflheimOffer::BYTECODE_B64),
    ];
    println!("\n--- paste into PINNED_G1_SHA256 ---");
    for (label, b64) in circuits {
        let n = num_points(handler, &acir(b64));
        println!("{}", pin_row(label, n));
    }
    println!("--- end ---\n");
}

fn gate_counts(handler: &BarretenbergHandler, acir: &[u8]) -> (u32, u32) {
    let info = handler.circuit_stats(acir.to_vec()).unwrap();
    (info.num_gates, info.num_gates_dyadic)
}

/// Print a Markdown table of gate counts with UltraHonkKeccak and zero knowledge enabled.
/// Record the table before a hash change. Record it again after the change to measure the difference.
/// Use this command:
/// ```sh
/// cargo test -p outbe-zk-backend --test srs_pins print_circuit_complexity -- --ignored --nocapture
/// ```
#[test]
#[ignore = "complexity capture: needs valid local CRS + libbb; run with --ignored --nocapture"]
fn print_circuit_complexity() {
    BarretenbergHandler::init().unwrap();
    let handler = BarretenbergHandler::global();
    let circuits: &[(&str, &str)] = &[
        ("demo offer", DemoOffer::BYTECODE_B64),
        ("niflheim offer", NiflheimOffer::BYTECODE_B64),
    ];
    println!("\n--- circuit complexity ---");
    println!("| circuit | num_gates | dyadic (2^k) |");
    println!("|---|---|---|");
    for (label, b64) in circuits {
        let (g, d) = gate_counts(handler, &acir(b64));
        println!("| {label} | {g} | {d} |");
    }
    println!("--- end ---\n");
}
