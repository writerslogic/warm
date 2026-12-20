// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! ToIP TRQP 2.0 current-time authorization queries and response checks.

use anyhow::{anyhow, ensure, Result};
use serde::{Deserialize, Serialize};

use super::{status_list, vc};

/// HTTPS POST path for TRQP authorization.
pub const AUTHORIZATION_PATH: &str = "/authorization";
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

/// A current-time authorization query sent to a registry chosen by the application.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct AuthorizationQuery<'a> {
    authority_id: &'a str,
    entity_id: &'a str,
    action: &'a str,
    resource: &'a str,
}

#[derive(Deserialize)]
struct AuthorizationResponse {
    authority_id: String,
    entity_id: String,
    action: String,
    resource: String,
    authorized: bool,
    time_evaluated: String,
    time_requested: Option<String>,
    context: Option<serde_json::Map<String, serde_json::Value>>,
}

impl<'a> AuthorizationQuery<'a> {
    /// Build a query for an explicit authority, entity, action, and resource.
    ///
    /// # Errors
    /// Returns an error for empty or invalid identifiers or a non-absolute authority ID.
    pub fn new(
        authority_id: &'a str,
        entity_id: &'a str,
        action: &'a str,
        resource: &'a str,
    ) -> Result<Self> {
        let valid = [authority_id, entity_id, action, resource]
            .into_iter()
            .all(valid_identifier);
        let absolute_authority = authority_id.split_once(':').is_some_and(|(scheme, rest)| {
            !rest.is_empty()
                && scheme
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphabetic)
                && scheme
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
        });
        ensure!(
            valid && absolute_authority,
            "invalid TRQP identifier or authority URI"
        );
        Ok(Self {
            authority_id,
            entity_id,
            action,
            resource,
        })
    }

    /// Require a fresh affirmative decision for this exact query. The caller authenticates
    /// the configured registry endpoint and passes the body of its successful HTTPS response.
    ///
    /// # Errors
    /// Returns an error for denied, stale, future, malformed, or mismatched responses.
    pub fn require_authorized(&self, response: &[u8], max_age_seconds: u64) -> Result<()> {
        self.require_authorized_at(response, max_age_seconds, &status_list::current_time()?)
    }

    fn require_authorized_at(
        &self,
        response: &[u8],
        max_age_seconds: u64,
        now: &status_list::StatusTime,
    ) -> Result<()> {
        ensure!(
            response.len() <= MAX_RESPONSE_BYTES,
            "TRQP response is too large"
        );
        let answer: AuthorizationResponse = serde_json::from_slice(response)?;
        ensure!(
            self.authority_id == answer.authority_id
                && self.entity_id == answer.entity_id
                && self.action == answer.action
                && self.resource == answer.resource,
            "TRQP response does not match the query"
        );
        ensure!(
            answer.time_requested.as_deref().is_none_or(str::is_empty)
                && answer
                    .context
                    .as_ref()
                    .is_none_or(serde_json::Map::is_empty),
            "TRQP response has unexpected query conditions"
        );
        let evaluated = vc::parse_datetime_stamp(&answer.time_evaluated)?;
        let oldest = now
            .0
            .checked_sub(i64::try_from(max_age_seconds)?)
            .ok_or_else(|| anyhow!("invalid TRQP freshness interval"))?;
        ensure!(
            (&evaluated.0, &evaluated.1) >= (&oldest, &now.1) && &evaluated <= now,
            "TRQP decision is outside the freshness window"
        );
        ensure!(answer.authorized, "TRQP authority denied the request");
        Ok(())
    }
}

fn valid_identifier(value: &str) -> bool {
    if value.is_empty() || value.len() > 2048 {
        return false;
    }
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            if !bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                || !bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
            {
                return false;
            }
        } else if !byte.is_ascii_alphanumeric() && !b"-._~:/?#[]@!$&'()*+,;=".contains(&byte) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn authorization_is_bound_to_query_context_and_freshness() {
        let query = AuthorizationQuery::new(
            "did:web:registry.example",
            "did:web:issuer.example",
            "issue",
            "urn:example:credential",
        )
        .unwrap();
        let evaluated = "2026-01-01T00:00:00Z";
        let evaluation_time = vc::parse_datetime_stamp(evaluated).unwrap().0;
        let mut response = serde_json::to_value(query).unwrap();
        response["time_evaluated"] = json!(evaluated);
        response["authorized"] = json!(true);
        let payload = serde_json::to_vec(&response).unwrap();
        for age in [59, 60, 61] {
            let now = (evaluation_time + age, String::new());
            assert_eq!(
                query.require_authorized_at(&payload, 60, &now).is_ok(),
                age <= 60
            );
        }
        assert!(query
            .require_authorized_at(&payload, 60, &(evaluation_time - 1, String::new()))
            .is_err());
        let now = (evaluation_time, String::new());
        for (field, wrong) in [
            ("authority_id", json!("did:web:foreign.example")),
            ("entity_id", json!("did:web:foreign.example")),
            ("action", json!("read")),
            ("resource", json!("urn:example:other")),
            ("authorized", json!(false)),
            ("time_requested", json!(evaluated)),
            ("context", json!({"locator": "other"})),
        ] {
            let mut changed = response.clone();
            changed[field] = wrong;
            assert!(
                query
                    .require_authorized_at(&serde_json::to_vec(&changed).unwrap(), 60, &now)
                    .is_err(),
                "accepted altered {field}"
            );
        }
    }
}
