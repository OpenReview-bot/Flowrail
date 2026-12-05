use std::path::PathBuf;

fn workspace_root() -> PathBuf {
    // crates/flowrail-cli -> workspace root
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root must exist")
}

#[test]
fn test_npm_package_ships_demo_fixture() {
    let root = workspace_root();
    let package_json: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("package.json")).expect("package.json must be readable"),
    )
    .expect("package.json must be valid JSON");

    let files = package_json["files"]
        .as_array()
        .expect("package.json must declare a files allowlist");
    // npm includes a directory entry recursively, so "fixtures/" (or the fixture path itself) ships the fixture
    let covered = files.iter().filter_map(|f| f.as_str()).any(|entry| {
        let entry = entry.trim_end_matches('/');
        entry == "fixtures/sample-ts-ecommerce"
            || "fixtures/sample-ts-ecommerce".starts_with(&format!("{entry}/"))
    });

    assert!(
        covered,
        "package.json files allowlist must include fixtures/ so the npm package ships the demo fixture"
    );
}

#[test]
fn test_demo_fixture_present_at_manifest_relative_path() {
    // Commands::Demo resolves the fixture as CARGO_MANIFEST_DIR/../../fixtures/sample-ts-ecommerce,
    // which is the only candidate that can hit inside an installed npm package
    let fixture = workspace_root().join("fixtures/sample-ts-ecommerce");
    assert!(
        fixture.is_dir(),
        "demo fixture must exist at {}",
        fixture.display()
    );
    assert!(
        fixture
            .join("src/modules/checkout/checkout.controller.ts")
            .is_file(),
        "demo fixture must contain the checkout controller the demo slices"
    );
}
