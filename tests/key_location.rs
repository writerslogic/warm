// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
#![cfg(feature = "security")]

//! Where the master key is: what `security_status` reports, and that a missing, wrong or moved
//! key is an error that leaves the store as it was, never a fresh key over an existing store.

use std::path::{Path, PathBuf};

use writerslogic_warm::core::{admin, WarmConfig};
use writerslogic_warm::WarmCore;

fn open(store: &Path, key: Option<&Path>) -> anyhow::Result<WarmCore> {
    let mut config = WarmConfig::default();
    config.security.master_key_file = key.map(|path| path.display().to_string());
    WarmCore::new(1024, Some(store.display().to_string()), Some(config))
}

fn beside(core: &WarmCore) -> Option<bool> {
    let reported = core.security_status()["keyBesideData"].as_bool();
    assert_eq!(reported, core.key_beside_data());
    reported
}

fn refused(store: &Path, key: Option<&Path>) -> String {
    let error = open(store, key).err().expect("the store must not open");
    format!("{error:#}")
}

#[test]
fn key_beside_data_is_reported_only_for_master_key_stores() {
    let root = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let store = |name: &str| root.path().join(name);

    assert_eq!(beside(&open(&store("default"), None).unwrap()), Some(true));
    let outside = keys.path().join("outside.key");
    assert_eq!(
        beside(&open(&store("outside"), Some(&outside)).unwrap()),
        Some(false)
    );
    let inside = store("inside").join("nested.key");
    assert_eq!(
        beside(&open(&store("inside"), Some(&inside)).unwrap()),
        Some(true)
    );

    let plain = WarmCore::new(
        1024,
        Some(store("plain").display().to_string()),
        Some(WarmConfig::unencrypted()),
    )
    .unwrap();
    assert_eq!(beside(&plain), None);
    let mut passphrase = WarmConfig::default();
    passphrase.security.encryption_enabled = true;
    passphrase.security.encryption_passphrase = Some("a long test passphrase".into());
    let core = WarmCore::new(
        1024,
        Some(store("passphrase").display().to_string()),
        Some(passphrase),
    )
    .unwrap();
    assert_eq!(beside(&core), None);
}

/// A key path that leads back into the store directory is beside the data.
#[cfg(unix)]
#[test]
fn a_key_reached_through_a_symlink_into_the_store_is_beside_the_data() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("store");
    std::fs::create_dir(&store).unwrap();
    let link = root.path().join("elsewhere");
    std::os::unix::fs::symlink(&store, &link).unwrap();
    let core = open(&store, Some(&link.join("linked.key"))).unwrap();
    assert_eq!(beside(&core), Some(true));
}

#[test]
fn a_missing_wrong_or_moved_key_is_an_error_and_no_key_is_made() {
    let root = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let store = root.path().join("store");
    let key = keys.path().join("store.key");
    drop(open(&store, Some(&key)).unwrap());
    let moved: PathBuf = keys.path().join("moved.key");

    std::fs::rename(&key, &moved).unwrap();
    assert!(refused(&store, Some(&key)).contains("master key is missing"));
    assert!(refused(&store, None).contains("master key is missing"));
    assert!(!key.exists() && !store.join("master.key").exists());

    let other = keys.path().join("other.key");
    drop(open(&root.path().join("other"), Some(&other)).unwrap());
    assert!(refused(&store, Some(&other)).contains("does not open this store"));

    drop(open(&store, Some(&moved)).unwrap());
    // A key moved back beside the data while the configuration still points outside.
    std::fs::rename(&moved, store.join("master.key")).unwrap();
    assert!(refused(&store, Some(&key)).contains("holds its own master.key"));
    assert!(!key.exists());
}

#[test]
fn verification_takes_the_key_of_a_store_that_keeps_it_elsewhere() {
    let root = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let store = root.path().join("store");
    let key = keys.path().join("store.key");
    drop(open(&store, Some(&key)).unwrap());
    assert!(admin::verify_store(&store, None).is_err());
    admin::verify_store_with_key_file(&store, key.to_str().unwrap()).unwrap();
    assert!(!store.join("master.key").exists());

    let missing = keys.path().join("absent.key");
    assert!(admin::verify_store_with_key_file(&store, missing.to_str().unwrap()).is_err());
    assert!(!missing.exists());
}

#[test]
fn a_key_directory_inside_the_data_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    assert!(admin::prepare_key_directory(&data.join("keys"), &data).is_err());
    assert!(admin::prepare_key_directory(&data, &data).is_err());
    let resolved = admin::prepare_key_directory(&root.path().join("keys"), &data).unwrap();
    assert!(resolved.is_dir());
}
