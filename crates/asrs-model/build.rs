use std::fs;

const PIN: &str = "../../parity/pin.toml";

fn main() {
    println!("cargo:rerun-if-changed={PIN}");
    let pin = fs::read_to_string(PIN).expect("read parity/pin.toml");
    let version = pin
        .lines()
        .find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"'))
        .expect("parity/pin.toml needs a line `version = \"...\"`");
    println!("cargo:rustc-env=ASRS_UPSTREAM_VERSION={version}");
}
