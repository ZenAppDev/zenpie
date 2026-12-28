#![forbid(unsafe_code)]

use std::fs;

use zenpie_host::discovery::{
    LEGACY_OFFICIAL_INDEX_URL, OFFICIAL_INDEX_URL, OFFICIAL_REPOSITORY, PluginDetailIndex,
    RegistryIndex, Source, Sources, compatibility,
};
use zenpie_host::{HostPolicy, Version, plugin_host_version};
use zenpie_verify::TempDir;

fn official() -> Source {
    let all = Sources::default();
    all.get("official").cloned().expect("the official source")
}

fn index(detail: &str, min_host: &str) -> Vec<u8> {
    format!(
        r#"{{"schema_version":2,"repository":"{OFFICIAL_REPOSITORY}","revision":1,
        "updated_at":"2026-12-24T07:44:11Z","plugins":[{{"id":"provider-a","name":"A",
        "description":"","path":"providers/a","version":"0.0.2","tag":"r52","abi_version":"1.1",
        "min_host_version":"{min_host}","kind":"wasm","targets":["*"],
        "slots":[{{"slot":"provider","cardinality":"multi"}}],"detail":"{detail}"}}]}}"#
    )
    .into_bytes()
}

#[test]
fn a_saved_official_source_moves_to_the_new_address() {
    let dir = TempDir::new("plugin-index");
    let path = dir.path().join("plugin-sources.toml");
    Sources::default().save(&path).expect("saved");
    let old = fs::read_to_string(&path)
        .expect("read back")
        .replace(OFFICIAL_INDEX_URL, LEGACY_OFFICIAL_INDEX_URL);
    assert!(old.contains(LEGACY_OFFICIAL_INDEX_URL));
    fs::write(&path, old).expect("an old file");

    let loaded = Sources::load(&path).expect("loaded");
    let index_url = loaded.get("official").map(|s| s.index_url.as_str());
    assert_eq!(index_url, Some(OFFICIAL_INDEX_URL));
    let kept = fs::read_to_string(&path).expect("read back");
    assert!(!kept.contains(LEGACY_OFFICIAL_INDEX_URL));
}

#[test]
fn an_index_cannot_point_outside_its_own_site() {
    let read = |detail| RegistryIndex::parse(&index(detail, "0.0.6"), &official());
    assert!(read("plugins/provider-a.json").is_ok());
    for bad in ["../secret.json", "/etc/passwd", "https://evil.example/a"] {
        assert!(read(bad).is_err(), "{bad}");
    }
}

#[test]
fn plugins_made_for_what_this_build_can_do_are_accepted_and_later_ones_are_not() {
    let fits = |min_host: &str| {
        let bytes = index("plugins/provider-a.json", min_host);
        let all = RegistryIndex::parse(&bytes, &official()).expect("a valid index");
        let entry = all.get("provider-a").expect("listed");
        compatibility(entry, plugin_host_version(), &HostPolicy::default()).is_ok()
    };
    assert!(fits("0.2.4"));
    assert!(!fits("99.0.0"));
}

#[test]
fn the_newest_release_that_fits_is_chosen() {
    let release = |version: &str, min_host: &str| {
        format!(
            r#"{{"version":"{version}","tag":"r1","abi_version":"1.1","kind":"wasm",
            "min_host_version":"{min_host}","targets":["*"],"slots":[],
            "download_url":"{OFFICIAL_REPOSITORY}/releases/download/r1/a.zenpie-plugin",
            "sha256":"{}"}}"#,
            "a".repeat(64)
        )
    };
    let versions = [
        release("0.0.9", "0.0.6"),
        release("0.0.10", "0.2.4"),
        release("0.0.11", "99.0.0"),
    ];
    let detail = format!(
        r#"{{"schema_version":2,"id":"provider-a","repository":"{OFFICIAL_REPOSITORY}",
        "versions":[{}]}}"#,
        versions.join(",")
    );
    let detail = PluginDetailIndex::parse(detail.as_bytes(), &official(), "provider-a")
        .expect("a valid detail file");
    let policy = HostPolicy::default();
    let best = |host| detail.best_compatible(host, &policy);
    let version = |host| best(host).map(|r| r.version.as_str());
    assert_eq!(version(Version::new(0, 2, 4)), Some("0.0.10"));
    assert_eq!(version(Version::new(0, 2, 2)), Some("0.0.9"));
}
