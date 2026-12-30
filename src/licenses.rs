//! The licenses of this program and of everything it contains.

const OWN: &str = include_str!("../LICENSE");
/// Written by `scripts/licenses.ps1`.
const OTHERS: &str = include_str!("../THIRD-PARTY-LICENSES.txt");

pub fn lines() -> Vec<&'static str> {
    let own = ["FerroSharp", ""].into_iter().chain(OWN.lines());
    own.chain(["", ""]).chain(OTHERS.lines()).collect()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn third_party_licenses_are_complete() {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args(["tree", "--locked", "--offline", "--prefix", "none"])
            .args(["--target", "x86_64-pc-windows-msvc"])
            .args(["-e", "normal,no-proc-macro", "-f", "{p}"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let tree = String::from_utf8(output.stdout).unwrap();
        // "egui v0.38.1", possibly followed by more
        let used: BTreeSet<String> = tree
            .lines()
            .filter_map(|line| line.split_once(" v"))
            .map(|(name, rest)| format!("{name} {}", rest.split(' ').next().unwrap()))
            .filter(|package| !package.starts_with("ferrosharp "))
            .collect();
        let list = OTHERS.split("\n=====").next().unwrap();
        let listed: BTreeSet<String> = list
            .lines()
            .filter_map(|line| line.strip_prefix("  ")?.split_once("  ("))
            .map(|(package, _)| package.to_owned())
            .filter(|package| package != "Rust-Standardbibliothek")
            .collect();
        assert!(!used.is_empty());
        assert_eq!(used, listed, "Bitte scripts/licenses.ps1 ausführen");
    }
}
