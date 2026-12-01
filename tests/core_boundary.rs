//! No crate of the core names a package (spec/packages/model.md R61): edom's check
//! (`edom_test_support::boundary`) run against every package of the distribution, as edom's
//! own boundary test ran against all of them before they left its repository (decision
//! 0182).

// spec: packages/model#R61
#[test]
fn no_crate_outside_the_packages_names_a_package() {
    crate::init();
    let here = edom_test_support::manifest_dir!();
    let mut ed = edom_dist::editor_with(crate::packages());
    let sources: Vec<(&str, std::path::PathBuf)> = crate::packages()
        .iter()
        .map(|p| {
            let name = (p.manifest)().name;
            let short = name.strip_prefix("edom-").unwrap_or(name);
            (short, crate::list::package_dir(&here, name).join("src"))
        })
        .collect();
    let found =
        edom_test_support::boundary::check(&edom_test_support::edom_root(), &mut ed, &sources);
    assert!(
        found.names > 500 && found.types > 20,
        "the denylist is too short to be the packages': {} names, {} types",
        found.names,
        found.types
    );
    assert!(
        found.places.is_empty(),
        "crates of the core name a package:\n{}",
        found.places.join("\n")
    );
}
