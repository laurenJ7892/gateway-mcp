use std::path::{Path, PathBuf};
use std::process::Command;

pub fn build_gateway() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gateway/rust/Cargo.toml");
    let manifest = manifest
        .canonicalize()
        .expect("gateway/rust/Cargo.toml exists");
    let status = Command::new("cargo")
        .args(["build", "--bin", "gateway", "--manifest-path"])
        .arg(&manifest)
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .expect("cargo build gateway");
    assert!(status.success(), "gateway build failed");
    manifest
        .parent()
        .expect("gateway/rust")
        .join("target/debug/gateway")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_gateway_returns_the_debug_binary() {
        let path = build_gateway();
        assert!(path.is_file(), "{}", path.display());
        assert!(path.ends_with("target/debug/gateway"), "{}", path.display());
    }
}
