//! The owner's list of packages (what edom's `packages/builtin` checked before the
//! packages left the edom repository, decision 0182): the fourteen packages, each naming
//! the packages its crate depends on, and which are on in a new session.

use edom_api::package::NativePackage;

fn all() -> Vec<edom_core::NativePackage> {
    edom_dist::packages(crate::packages())
}

fn names(list: &[edom_core::NativePackage]) -> Vec<&'static str> {
    list.iter().map(|p| (p.manifest)().name).collect()
}

/// The core's package, then the distribution's thirteen, each once.
// spec: packages/dist#R1
#[test]
fn the_list_is_the_fourteen_packages_in_order() {
    crate::init();
    let list = all();
    assert_eq!(
        names(&list),
        [
            "remote-control",
            "edom-vc",
            "edom-magit",
            "edom-majutsu",
            "edom-lsp",
            "edom-envrc",
            "edom-dired",
            "edom-jinx",
            "edom-bookmark",
            "edom-helia",
            "edom-agda",
            "edom-marginalia",
            "edom-wgrep",
        ]
    );
    let mut unique = names(&list);
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 13, "no package twice");
}

/// Each package names in its manifest the packages whose crates it uses (its repository's
/// `Cargo.toml`, beside this one), and the core registers it after them.
// spec: packages/dist#R2, packages/dist#R3
#[test]
fn packages_come_after_those_they_need_and_name_them() {
    crate::init();
    let here = edom_test_support::manifest_dir!();
    for package in crate::packages() {
        let manifest = (package.manifest)();
        let dir = package_dir(&here, manifest.name);
        edom_test_support::facade::check_depends(&dir, &manifest.depends);
    }
    // In any order, every package is registered after what it needs.
    let mut reversed: Vec<NativePackage> = crate::packages();
    reversed.reverse();
    let ed = edom_dist::editor_with(reversed);
    for info in ed.packages() {
        assert!(info.error.is_none(), "{}: {:?}", info.name, info.error);
    }
}

/// A package's directory: beside this one when its repository is checked out there (path
/// dependencies), else where cargo put its git checkout, as `cargo metadata` says.
pub(crate) fn package_dir(here: &std::path::Path, name: &str) -> std::path::PathBuf {
    let sibling = here.join("..").join(name);
    if sibling.join("Cargo.toml").is_file() {
        return sibling;
    }
    let json = metadata(here);
    // A package object begins with its name and version (a dependency object with its name
    // and source); its manifest_path follows within it.
    let start = json
        .find(&format!("{{\"name\":\"{name}\",\"version\""))
        .unwrap_or_else(|| panic!("{name}: not in cargo metadata"));
    let rest = &json[start..];
    let key = "\"manifest_path\":\"";
    let at = rest.find(key).expect("a manifest_path") + key.len();
    let path = &rest[at..at + rest[at..].find('"').expect("its end")];
    std::path::Path::new(path)
        .parent()
        .expect("a manifest's directory")
        .to_path_buf()
}

/// `cargo metadata` of the distribution, read once for every package it is asked about.
fn metadata(here: &std::path::Path) -> &'static str {
    static METADATA: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    METADATA.get_or_init(|| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let out = std::process::Command::new(cargo)
            .args(["metadata", "--format-version", "1", "--manifest-path"])
            .arg(here.join("Cargo.toml"))
            .output()
            .expect("cargo metadata runs");
        assert!(
            out.status.success(),
            "cargo metadata: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("cargo metadata is UTF-8")
    })
}

/// Every package is enabled in a new session but those off by default (decision 0128),
/// and those enable without an error.
// spec: packages/dist#R4, packages/dist#R7
#[test]
fn every_package_but_those_off_by_default_is_enabled_in_a_new_session() {
    crate::init();
    let off = ["edom-agda", "edom-helia", "remote-control"];
    let mut by_manifest: Vec<&str> = all()
        .iter()
        .map(|p| (p.manifest)())
        .filter(|m| !m.enabled_by_default)
        .map(|m| m.name)
        .collect();
    by_manifest.sort();
    assert_eq!(by_manifest, off);
    let mut ed = edom_dist::editor_with(crate::packages());
    for info in ed.packages() {
        let want = !off.contains(&info.name.as_str());
        assert_eq!(info.enabled, want, "{}: {:?}", info.name, info.error);
    }
    for name in off {
        ed.package_enable(name).unwrap();
    }
    for info in ed.packages() {
        assert!(info.enabled, "{}: {:?}", info.name, info.error);
    }
}
