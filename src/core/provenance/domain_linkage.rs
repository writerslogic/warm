// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Offline verification of the Ed25519 JWT profile of DIF DID Configuration v1.

use anyhow::{anyhow, ensure, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;

use super::{did, status_list, trust::TrustStore, vc};

const CONTEXT: &str = "https://identity.foundation/.well-known/did-configuration/v1";
const VC_CONTEXT: &str = "https://www.w3.org/2018/credentials/v1";
const MAX_CONFIGURATION_BYTES: usize = 64 * 1024;
const MAX_ENTRIES: usize = 64;

/// The HTTPS path from which the host obtains a DID Configuration resource.
pub const CONFIGURATION_PATH: &str = "/.well-known/did-configuration.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configuration {
    #[serde(rename = "@context")]
    context: String,
    linked_dids: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    alg: String,
    kid: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    iss: String,
    sub: String,
    nbf: i64,
    exp: i64,
    vc: Credential,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Credential {
    #[serde(rename = "@context")]
    context: [String; 2],
    #[serde(rename = "type")]
    types: [String; 2],
    issuer: String,
    issuance_date: String,
    expiration_date: String,
    credential_subject: Subject,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Subject {
    id: String,
    origin: String,
}

/// Verify a DID's Domain Linkage Credential in a DIF well-known resource.
/// The caller obtains the resource over authenticated HTTPS from `origin` and
/// supplies authenticated `did:web` documents through `trust`. A successful
/// link conveys domain control evidence; issuer authorization is a separate decision.
///
/// # Errors
/// Returns an error when the origin or resource is invalid or contains no current,
/// matching Ed25519 JWT signed by an assertion key of the expected DID.
pub fn verify(origin: &str, expected_did: &str, json: &[u8], trust: &TrustStore) -> Result<()> {
    verify_at(
        origin,
        expected_did,
        json,
        trust,
        status_list::current_time()?.0,
    )
}

fn verify_at(
    origin: &str,
    expected_did: &str,
    json: &[u8],
    trust: &TrustStore,
    now: i64,
) -> Result<()> {
    ensure!(origin.len() <= 2048, "HTTPS origin is too long");
    let uri: http::Uri = origin.parse()?;
    let authority = uri
        .authority()
        .ok_or_else(|| anyhow!("missing HTTPS origin authority"))?;
    ensure!(
        origin == format!("https://{authority}") && !authority.as_str().contains('@'),
        "expected a serialized HTTPS origin"
    );
    ensure!(
        expected_did.len() <= 2048 && json.len() <= MAX_CONFIGURATION_BYTES,
        "DID Configuration input is too large"
    );
    let configuration: Configuration = serde_json::from_slice(json)?;
    ensure!(
        configuration.context == CONTEXT,
        "unsupported DID Configuration context"
    );
    ensure!(
        configuration.linked_dids.len() <= MAX_ENTRIES,
        "too many DID Configuration entries"
    );
    configuration
        .linked_dids
        .iter()
        .filter_map(serde_json::Value::as_str)
        .find(|token| verify_jwt(token, origin, expected_did, trust, now).is_ok())
        .map(|_| ())
        .ok_or_else(|| {
            anyhow!("no valid Ed25519 Domain Linkage Credential for the requested origin and DID")
        })
}

fn verify_jwt(token: &str, origin: &str, did: &str, trust: &TrustStore, now: i64) -> Result<()> {
    let (signed, encoded_signature) = token
        .rsplit_once('.')
        .ok_or_else(|| anyhow!("invalid JWT"))?;
    let (encoded_header, encoded_claims) = signed
        .split_once('.')
        .ok_or_else(|| anyhow!("invalid JWT"))?;
    ensure!(
        encoded_signature.len() == 86,
        "invalid Ed25519 JWT signature length"
    );
    let header_bytes = URL_SAFE_NO_PAD.decode(encoded_header)?;
    let header: Header = serde_json::from_slice(&header_bytes)?;
    ensure!(header.alg == "EdDSA", "JWT algorithm is not EdDSA");
    let claims_bytes = URL_SAFE_NO_PAD.decode(encoded_claims)?;
    let claims: Claims = serde_json::from_slice(&claims_bytes)?;
    let credential = claims.vc;
    ensure!(
        claims.iss == did
            && claims.sub == did
            && credential.issuer == did
            && credential.credential_subject.id == did,
        "domain linkage issuer or subject differs"
    );
    ensure!(
        credential.credential_subject.origin == origin,
        "domain linkage origin differs"
    );
    ensure!(
        credential.context == [VC_CONTEXT, CONTEXT]
            && credential
                .types
                .iter()
                .any(|kind| kind == "VerifiableCredential")
            && credential
                .types
                .iter()
                .any(|kind| kind == "DomainLinkageCredential"),
        "unsupported domain linkage credential"
    );
    ensure!(
        claims.nbf <= now
            && now < claims.exp
            && vc::parse_datetime_stamp(&credential.issuance_date)? == (claims.nbf, String::new())
            && vc::parse_datetime_stamp(&credential.expiration_date)?
                == (claims.exp, String::new()),
        "domain linkage credential has an invalid validity interval"
    );

    let key = if let Some(multikey) = did.strip_prefix("did:key:") {
        ensure!(
            header.kid == format!("{did}#{multikey}"),
            "incorrect did:key assertion method"
        );
        VerifyingKey::from_bytes(&did::ed25519_from_did_key(did)?)?
    } else {
        *trust.did_web_assertion_key(did, &header.kid)?
    };
    let signature = Signature::from_slice(&URL_SAFE_NO_PAD.decode(encoded_signature)?)?;
    key.verify_strict(signed.as_bytes(), &signature)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{json, Value};

    fn resource(key: &SigningKey, kid: &str, claims: &Value) -> Vec<u8> {
        let header = URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&json!({"alg": "EdDSA", "kid": kid})).unwrap());
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
        let signed = format!("{header}.{payload}");
        let signature = URL_SAFE_NO_PAD.encode(key.sign(signed.as_bytes()).to_bytes());
        serde_json::to_vec(&json!({"@context": CONTEXT,
            "linked_dids": ["independent-invalid-entry", format!("{signed}.{signature}")]}))
        .unwrap()
    }

    #[test]
    fn domain_linkage_binds_signature_origin_subject_and_expiry() {
        let key = SigningKey::from_bytes(&[17; 32]);
        let issuer = did::did_key_from_ed25519(&key.verifying_key().to_bytes());
        let kid = format!("{issuer}#{}", issuer.strip_prefix("did:key:").unwrap());
        let origin = "https://issuer.example";
        let issuance = "2025-05-15T00:00:00Z";
        let expiration = "2025-05-15T00:01:00Z";
        let nbf = vc::parse_datetime_stamp(issuance).unwrap().0;
        let exp = vc::parse_datetime_stamp(expiration).unwrap().0;
        let mut claims = json!({"iss": issuer, "sub": issuer, "nbf": nbf, "exp": exp,
            "vc": {"@context": [VC_CONTEXT, CONTEXT], "type": ["VerifiableCredential", "DomainLinkageCredential"],
                "issuer": issuer, "issuanceDate": issuance, "expirationDate": expiration,
                "credentialSubject": {"id": issuer, "origin": origin}}});
        let trust = TrustStore::new();
        let json = resource(&key, &kid, &claims);
        for now in [exp - 1, exp, exp + 1] {
            assert_eq!(
                verify_at(origin, &issuer, &json, &trust, now).is_ok(),
                now < exp
            );
        }
        assert!(verify_at("https://another.example", &issuer, &json, &trust, nbf).is_err());
        assert!(verify_at(
            origin,
            &issuer,
            &resource(&SigningKey::from_bytes(&[18; 32]), &kid, &claims),
            &trust,
            nbf
        )
        .is_err());
        claims["sub"] = json!("did:web:someone-else.example");
        assert!(verify_at(origin, &issuer, &resource(&key, &kid, &claims), &trust, nbf).is_err());
    }
}
