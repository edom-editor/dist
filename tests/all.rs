//! The owner's app tested whole: the core, the Lisp runtime and the packages his
//! distribution names, together (edom decision 0182). One test binary for all of tests/
//! (edom decision 0153).

mod boundary;
mod core_boundary;
mod core_evil;
mod core_trust;
mod engine_parts;
mod eval;
mod guide_keys;
mod guides;
mod hooks_modes;
mod key_table;
mod keys_md;
mod list;
mod minibuffer;
mod mode_line;
mod mode_line_clicks;
mod owner_config;
mod remote_control;
mod remote_files;
mod trust;

/// The packages of the distribution: what `src/main.rs` names.
pub(crate) fn packages() -> Vec<edom_api::package::NativePackage> {
    vec![
        edom_vc::package(),
        edom_magit::package(),
        edom_majutsu::package(),
        edom_lsp::package(),
        edom_envrc::package(),
        edom_dired::package(),
        edom_jinx::package(),
        edom_bookmark::package(),
        edom_helia::package(),
        edom_agda::package(),
        edom_marginalia::package(),
        edom_wgrep::package(),
    ]
}

/// Name [`packages`] to edom's integration helpers, whose sessions are then made with them.
pub(crate) fn init() {
    edom_integration::use_packages(packages);
}

/// `src/main.rs` names the same packages as [`packages`].
#[test]
fn the_tests_run_the_packages_the_app_has() {
    let main = include_str!("../src/main.rs");
    let named: Vec<String> = packages()
        .iter()
        .map(|p| (p.manifest)().name.replace('-', "_"))
        .collect();
    for name in &named {
        assert!(main.contains(name.as_str()), "src/main.rs lacks {name}");
    }
    assert_eq!(main.matches("edom_").count(), named.len() + 1, "{main}");
}
