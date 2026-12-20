// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use std::collections::{BTreeMap, HashSet};

use anyhow::{anyhow, ensure, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::VerifyingKey;
use serde::Deserialize;

use super::did;

const MAX_DOCUMENT_BYTES: usize = 64 * 1024;
const MAX_METHODS: usize = 64;
const MAX_ID_BYTES: usize = 2048;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    id: String,
    #[serde(default)]
    verification_method: Vec<Method>,
    assertion_method: Vec<AssertionMethod>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AssertionMethod {
    Reference(String),
    Embedded(Method),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Method {
    id: String,
    controller: String,
    #[serde(rename = "type")]
    kind: String,
    public_key_multibase: Option<String>,
    public_key_jwk: Option<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    crv: Option<String>,
    x: Option<String>,
    d: Option<serde::de::IgnoredAny>,
}

pub(super) type AssertionKeys = BTreeMap<String, VerifyingKey>;

pub(super) fn assertion_keys(expected_did: &str, json: &[u8]) -> Result<AssertionKeys> {
    ensure!(expected_did.len() <= MAX_ID_BYTES, "DID is too long");
    did::did_web_to_url(expected_did)?;
    ensure!(
        json.len() <= MAX_DOCUMENT_BYTES,
        "DID document is too large"
    );
    let Document {
        id,
        verification_method,
        assertion_method,
    } = serde_json::from_slice(json)?;
    ensure!(
        id == expected_did,
        "DID document subject does not match the expected issuer"
    );
    ensure!(
        verification_method.len() <= MAX_METHODS && assertion_method.len() <= MAX_METHODS,
        "DID document has too many verification methods"
    );

    let mut methods = BTreeMap::new();
    for method in &verification_method {
        let id = absolute_method_id(expected_did, &method.id)?;
        ensure!(
            methods.insert(id, method).is_none(),
            "DID document repeats a method ID"
        );
    }

    let mut seen = HashSet::new();
    let mut keys = AssertionKeys::new();
    for entry in &assertion_method {
        let (id, method) = match entry {
            AssertionMethod::Reference(id) => {
                let id = absolute_method_id(expected_did, id)?;
                let method = methods
                    .get(&id)
                    .ok_or_else(|| anyhow!("DID assertion method is unresolved"))?;
                (id, *method)
            }
            AssertionMethod::Embedded(method) => {
                let id = absolute_method_id(expected_did, &method.id)?;
                ensure!(
                    !methods.contains_key(&id),
                    "DID document repeats a method ID"
                );
                (id, method)
            }
        };
        ensure!(
            seen.insert(id.clone()),
            "DID document repeats an assertion method"
        );
        if method.controller == expected_did {
            if let Some(key) = ed25519_key(method)? {
                keys.insert(id, key);
            }
        }
    }
    ensure!(
        !keys.is_empty(),
        "DID document has no supported Ed25519 assertion method"
    );
    Ok(keys)
}

fn absolute_method_id(did: &str, id: &str) -> Result<String> {
    let fragment = id
        .strip_prefix('#')
        .or_else(|| id.strip_prefix(did)?.strip_prefix('#'))
        .ok_or_else(|| anyhow!("verification method ID is outside this DID document"))?;
    ensure!(
        !fragment.is_empty()
            && did.len() + 1 + fragment.len() <= MAX_ID_BYTES
            && fragment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte)),
        "invalid verification method fragment"
    );
    Ok(format!("{did}#{fragment}"))
}

fn ed25519_key(method: &Method) -> Result<Option<VerifyingKey>> {
    let bytes = match method.kind.as_str() {
        "JsonWebKey" | "JsonWebKey2020" => {
            let Some(jwk) = &method.public_key_jwk else {
                return Err(anyhow!("JWK verification method has no public key"));
            };
            ensure!(
                method.public_key_multibase.is_none() && jwk.d.is_none(),
                "invalid public JWK fields"
            );
            if jwk.kty != "OKP" || jwk.crv.as_deref() != Some("Ed25519") {
                return Ok(None);
            }
            let encoded = jwk
                .x
                .as_deref()
                .ok_or_else(|| anyhow!("Ed25519 JWK has no public key"))?;
            ensure!(encoded.len() == 43, "invalid Ed25519 JWK key length");
            URL_SAFE_NO_PAD
                .decode(encoded)?
                .try_into()
                .map_err(|_| anyhow!("invalid Ed25519 JWK key length"))?
        }
        "Multikey" | "Ed25519VerificationKey2020" => {
            ensure!(
                method.public_key_jwk.is_none(),
                "verification method carries multiple keys"
            );
            let encoded = method
                .public_key_multibase
                .as_deref()
                .ok_or_else(|| anyhow!("Multikey method has no public key"))?;
            if let Some(bytes) = did::ed25519_multikey(encoded) {
                bytes
            } else if method.kind == "Multikey" {
                return Ok(None);
            } else {
                return Err(anyhow!("invalid Ed25519 Multikey"));
            }
        }
        _ => return Ok(None),
    };
    let key = VerifyingKey::from_bytes(&bytes)?;
    ensure!(!key.is_weak(), "weak Ed25519 assertion key");
    Ok(Some(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use serde_json::json;

    #[test]
    fn document_size_limit_and_assertion_relationship() {
        let issuer = "did:web:issuer.example";
        let key = SigningKey::from_bytes(&[42; 32]).verifying_key();
        let document = did::create_did_document(issuer, &key.to_bytes());
        let mut bytes = serde_json::to_vec(&document).unwrap();
        for length in [
            MAX_DOCUMENT_BYTES - 1,
            MAX_DOCUMENT_BYTES,
            MAX_DOCUMENT_BYTES + 1,
        ] {
            bytes.resize(length, b' ');
            let outcome = assertion_keys(issuer, &bytes);
            assert_eq!(outcome.is_ok(), length <= MAX_DOCUMENT_BYTES);
        }

        let method = document["verificationMethod"][0].clone();
        let embedded = json!({"id": issuer, "assertionMethod": [method]});
        let verified = assertion_keys(issuer, &serde_json::to_vec(&embedded).unwrap()).unwrap();
        assert_eq!(verified.get(&format!("{issuer}#key-0")), Some(&key));
        let authenticated_only = json!({"id": issuer, "verificationMethod": [method],
            "authentication": ["#key-0"], "assertionMethod": []});
        assert!(assertion_keys(issuer, &serde_json::to_vec(&authenticated_only).unwrap()).is_err());
        let duplicate = json!({"id": issuer, "verificationMethod": [method.clone(), method],
            "assertionMethod": ["#key-0"]});
        assert!(assertion_keys(issuer, &serde_json::to_vec(&duplicate).unwrap()).is_err());
    }
}
