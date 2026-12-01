//! Check workspace dependency direction when Cargo rebuilds a kernel.
use std::process::Command;

fn main() {
    let status = Command::new("python3")
        .args([
            "../../scripts/lint/check-cargo-dependencies.py",
            "--build-script",
        ])
        .status()
        .expect("run the workspace dependency check with python3");
    assert!(status.success(), "workspace dependency check failed");
}
