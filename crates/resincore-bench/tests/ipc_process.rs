//! `ipc.roundtrip_us` across processes: the `resincore-bench` binary starts itself as the
//! echoing child (`ipc-echo <pipe>`), measures, and stops it (phase-3 design §17, WP-BN).

use std::process::Command;

/// The `value` of metric `key` in the report JSON (a flat scan: the report has no nesting
/// inside a metric).
fn value(json: &str, key: &str) -> Option<f64> {
    let at = json.find(&format!("\"{key}\":{{"))?;
    let rest = &json[at..];
    let v = &rest[rest.find("\"value\":")? + 8..];
    let end = v.find([',', '}'])?;
    v[..end].parse().ok()
}

#[test]
fn ipc_scenario_measures_a_cross_process_round_trip() {
    let out = Command::new(env!("CARGO_BIN_EXE_resincore-bench"))
        .args(["ipc", "--runs", "2", "--warmup", "0"])
        .output()
        .expect("run resincore-bench");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{}\n{stderr}", out.status);
    let us = value(&stdout, "ipc.roundtrip_us")
        .unwrap_or_else(|| panic!("no ipc.roundtrip_us in {stdout}"));
    assert!(us > 0.0 && us < 100_000.0, "{us} us");
    assert!(value(&stdout, "ipc.roundtrip_loopback_us").is_some());
}

#[test]
fn echo_child_refuses_a_bad_pipe_token() {
    let out = Command::new(env!("CARGO_BIN_EXE_resincore-bench"))
        .args(["ipc-echo", "not-a-token"])
        .output()
        .expect("run resincore-bench");
    assert_eq!(out.status.code(), Some(3));
}
