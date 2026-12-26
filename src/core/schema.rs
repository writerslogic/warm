// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

#[cfg(not(target_arch = "wasm32"))]
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

#[cfg(not(target_arch = "wasm32"))]
use super::config::WarmConfig;
#[cfg(not(target_arch = "wasm32"))]
use super::documents::Analyzer;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EmbeddingSpace {
    pub model: String,
    pub revision: String,
    pub dimensions: usize,
    pub normalization: String,
    pub metric: String,
}

#[cfg(any(feature = "local-embed", feature = "local-models"))]
impl EmbeddingSpace {
    pub(crate) fn effective(
        model: String,
        dimensions: usize,
        normalization: &str,
        descriptor: &impl Serialize,
    ) -> Result<Self> {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(serde_json::to_vec(descriptor)?);
        Ok(Self {
            model,
            revision: format!("hms-embedding-v1:{}", crate::core::hash::hex(&digest)),
            dimensions,
            normalization: normalization.into(),
            metric: "cosine".into(),
        })
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[cfg(not(target_arch = "wasm32"))]
struct StoreSchema {
    version: u32,
    dimensions: usize,
    text_encoder: String,
    vector_encoder: String,
    metric: String,
    encrypted: bool,
    meaning_enabled: bool,
    embedding_space: Option<EmbeddingSpace>,
    /// Absent for the legacy analyzer, so default stores keep their bytes and older releases
    /// open them; any other analyzer also marks each chunk it wrote (binary flag bit 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lexical_analyzer: Option<String>,
    /// `"master-key"` for a store sealed under a random master key; absent for plaintext
    /// stores and for passphrase stores (key derived with Argon2 from `encryption.salt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key_scheme: Option<String>,
}

/// How a store's frames and checkpoints are protected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum Protection {
    Plaintext,
    Passphrase,
    MasterKey,
}

/// The protection chosen for a store and whether the store is being created.
#[derive(Clone, Copy, Debug)]
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Resolved {
    pub(crate) protection: Protection,
    #[cfg_attr(not(feature = "security"), allow(dead_code))]
    pub(crate) new_store: bool,
}

pub(crate) const MASTER_KEY_SCHEME: &str = "master-key";

/// Decides the protection of the store at `path`. An existing store keeps the protection its
/// `store.json` records, so a plaintext store written by an earlier release opens unchanged
/// under the default configuration; asking for the other protection is an error. A new store
/// is sealed under a master key unless `security.plaintext` (or `WARM_ENCRYPTION=off`) opts
/// out, or `security.encryption_enabled` selects a passphrase.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resolve_protection(path: &Path, config: &WarmConfig) -> Result<Resolved> {
    let security = &config.security;
    let schema_path = path.join("store.json");
    if !schema_path.exists() {
        let passphrase = security.encryption_passphrase.is_some()
            || security.encryption_passphrase_env.is_some();
        // An explicit encryption request outranks the plaintext opt-out, which only declines
        // the default.
        let protection = if security.plaintext && !security.encryption_enabled {
            Protection::Plaintext
        } else if security.encryption_enabled && passphrase {
            Protection::Passphrase
        } else if security.encryption_enabled
            || super::sealed::default_mode()? == super::sealed::Mode::Aes256Gcm
        {
            Protection::MasterKey
        } else {
            Protection::Plaintext
        };
        return Ok(Resolved {
            protection,
            new_store: true,
        });
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(schema_path)?)?;
    let recorded = if !value["encrypted"].as_bool().unwrap_or(false) {
        Protection::Plaintext
    } else if value["key_scheme"].as_str() == Some(MASTER_KEY_SCHEME) {
        Protection::MasterKey
    } else {
        Protection::Passphrase
    };
    let incompatible =
        (security.plaintext && !security.encryption_enabled && recorded != Protection::Plaintext)
            || (security.encryption_enabled && recorded == Protection::Plaintext);
    if incompatible {
        bail!("incompatible store schema: dimensions, encoder, embedding model, encryption, or meaning configuration changed; reopen with the original configuration or re-encode source documents into a new store");
    }
    Ok(Resolved {
        protection: recorded,
        new_store: false,
    })
}

/// Checks the store's `store.json` against `config` (writing it for a new store) and returns
/// its schema version, which fixes the journal format the store is written in, and its lexical
/// analyzer: the one recorded, else `config.analyzer` for a new store, else the legacy one.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn validate_store(
    path: &Path,
    dimensions: usize,
    config: &WarmConfig,
) -> Result<(u32, Analyzer)> {
    let resolved = resolve_protection(path, config)?;
    validate_store_resolved(path, dimensions, config, resolved)
}

/// [`validate_store`] with the protection already resolved by [`resolve_protection`].
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn validate_store_resolved(
    path: &Path,
    dimensions: usize,
    config: &WarmConfig,
    resolved: Resolved,
) -> Result<(u32, Analyzer)> {
    let mut expected = StoreSchema {
        version: if config.vector_records {
            super::format::VECTOR_RECORDS_SCHEMA_VERSION
        } else {
            super::format::STORE_SCHEMA_DEFAULT_VERSION
        },
        dimensions,
        text_encoder: config.text_encoder.name().into(),
        vector_encoder: "signed-projection-v2".into(),
        metric: "jaccard".into(),
        encrypted: resolved.protection != Protection::Plaintext,
        meaning_enabled: config.meaning.enabled,
        embedding_space: config.embedding_space.clone(),
        lexical_analyzer: None,
        key_scheme: (resolved.protection == Protection::MasterKey)
            .then(|| MASTER_KEY_SCHEME.to_owned()),
    };
    let schema_path = path.join("store.json");
    if schema_path.exists() {
        let bytes = std::fs::read(schema_path)?;
        if let Some(version) = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v["version"].as_u64())
            .filter(|&v| v > u64::from(super::format::STORE_SCHEMA_VERSION))
        {
            bail!(
                "store schema version {version} is newer than the supported version {}; open it with a release that supports it",
                super::format::STORE_SCHEMA_VERSION
            );
        }
        let actual: StoreSchema = serde_json::from_slice(&bytes)?;
        let recorded = match &actual.lexical_analyzer {
            Some(name) => name.parse::<Analyzer>()?,
            None => Analyzer::Legacy,
        };
        if let Some(wanted) = config.analyzer.filter(|&wanted| wanted != recorded) {
            bail!("store was created with the {recorded} lexical analyzer, not {wanted}; reopen without an analyzer or with {recorded}");
        }
        expected.lexical_analyzer = actual.lexical_analyzer.clone();
        if config.vector_records && actual.version < super::format::VECTOR_RECORDS_SCHEMA_VERSION {
            bail!("vector records require store schema 7; use warm-format upgrade to create an upgraded copy before opening with vectorRecords");
        }
        // Every schema from the oldest supported one opens; only the version differs between
        // them (it selects the journal format).
        if (super::format::STORE_SCHEMA_OLDEST..=super::format::STORE_SCHEMA_VERSION)
            .contains(&actual.version)
        {
            expected.version = actual.version;
        }
        if actual != expected {
            bail!("incompatible store schema: dimensions, encoder, embedding model, encryption, or meaning configuration changed; reopen with the original configuration or re-encode source documents into a new store");
        }
        Ok((expected.version, recorded))
    } else {
        if path.join("vectors_data.bin").exists() {
            bail!("legacy store has no embedding schema; preserve it and use warm-admin reencode with original source documents to create a new store");
        }
        super::audit_effects::AuditEffectStream::open(path)?;
        super::audit_effects::crash_point("initialized");
        let analyzer = config.analyzer.unwrap_or_default();
        expected.lexical_analyzer = (!analyzer.is_legacy()).then(|| analyzer.name().to_owned());
        // The key exists before `store.json` says it must, so a crash between the two leaves a
        // directory the next open still treats as new.
        #[cfg(feature = "security")]
        if resolved.protection == Protection::MasterKey {
            super::security::EncryptionManager::open_master(
                path,
                config.security.master_key_file.as_deref(),
                true,
            )?;
        }
        super::durable_file::atomic_write(&schema_path, &serde_json::to_vec_pretty(&expected)?)?;
        Ok((expected.version, analyzer))
    }
}
