// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Retained history through the real `warm-server` (`POST /api/v1/history`): at every position
//! recorded while documents are written, updated and deleted over HTTP, the server answers
//! exactly what `WarmCore::query_history` answers on the same journal. `time_travel.rs` shows
//! that answer equals a store that stopped at that position. A verified purge then refuses
//! every earlier position and leaves the deleted text nowhere in the tenant's files. The
//! Python and JavaScript SDK live tests replay `tests/fixtures/history_views_v1.json` and
//! compare each SDK with these HTTP replies.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::{EmbeddingSpace, HistoryOptions, HistoryRequest, WarmCore};

use crate::server_support::{Server, DIM};
use crate::support::files_containing;

const FIXTURE: &str = include_str!("../fixtures/history_views_v1.json");
const STORE_DIM: u32 = 2048;

fn unit(axis: &Value) -> Vec<f64> {
    let axis = axis.as_u64().unwrap() as usize;
    (0..DIM)
        .map(|i| if i == axis { 1.0 } else { 0.0 })
        .collect()
}

fn send(server: &Server, tenant: &str, method: &str, path: &str, body: &Value) -> (u16, Value) {
    let response = server.req(method, path).tenant(tenant).json(body).send();
    (response.status, response.json())
}

fn history(server: &Server, tenant: &str, request: &Value) -> (u16, Value) {
    send(server, tenant, "POST", "/api/v1/history", request)
}

fn latest(server: &Server, tenant: &str) -> Value {
    let (status, reply) = history(server, tenant, &json!({"kind": "bounds"}));
    assert_eq!(status, 200, "{reply}");
    reply["bounds"]["latest"].clone()
}

/// Applies one fixture step over HTTP; a `remember` step returns its ingest time.
fn apply(server: &Server, tenant: &str, step: &Value) -> Option<Value> {
    match step["op"].as_str().unwrap() {
        "add" => {
            let documents: Vec<Value> = step["documents"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| {
                    json!({"id": d["id"], "text": d["text"], "vector": unit(&d["axis"]),
                           "metadata": d.get("metadata").cloned().unwrap_or(json!({}))})
                })
                .collect();
            let (status, reply) = send(
                server,
                tenant,
                "POST",
                "/api/v1/documents/batch",
                &Value::Array(documents),
            );
            assert_eq!(status, 200, "{step}: {reply}");
            None
        }
        "remember" => {
            let (status, reply) = send(
                server,
                tenant,
                "POST",
                "/api/v1/memory/remember",
                &step["fact"],
            );
            assert_eq!(status, 200, "{step}: {reply}");
            Some(reply["remembered"][0]["ingestTime"].clone())
        }
        "delete" => {
            let path = format!("/api/v1/documents/{}", step["id"].as_str().unwrap());
            let (status, reply) = send(server, tenant, "DELETE", &path, &Value::Null);
            assert_eq!(status, 200, "{step}: {reply}");
            None
        }
        op => panic!("unknown fixture op {op}"),
    }
}

/// Every read the fixture names at one boundary.
fn reads(fixture: &Value, at: &Value) -> Vec<Value> {
    let at = json!({"position": at});
    let mut out = Vec::new();
    for id in fixture["documents"].as_array().unwrap() {
        out.push(json!({"kind": "document", "id": id, "at": at}));
    }
    for search in fixture["searches"].as_array().unwrap() {
        let mut options = search["options"].clone();
        if let Some(axis) = search.get("axis") {
            options["embedding"] = json!(unit(axis));
        }
        out.push(json!({"kind": "search", "at": at, "query": search["query"], "options": options}));
    }
    for id in fixture["vectors"].as_array().unwrap() {
        out.push(json!({"kind": "vector", "id": id, "at": at}));
    }
    out
}

fn tenant_dir(data: &Path, tenant: &str) -> PathBuf {
    let hex: String = tenant.bytes().map(|b| format!("{b:02x}")).collect();
    data.join("tenants").join(hex)
}

/// The same store the server holds, opened as a lock-free reader with the server's tenant
/// configuration (`--dim`, `--input-dim` and the default embedding identity). A reader does
/// not finish the purges the server's default deletes left pending.
fn reader(dir: &Path) -> WarmCore {
    let config = WarmConfig {
        embedding_space: Some(EmbeddingSpace {
            model: "client-supplied".into(),
            revision: "unversioned".into(),
            dimensions: DIM,
            normalization: "l2".into(),
            metric: "cosine".into(),
        }),
        ..WarmConfig::default()
    };
    WarmCore::open_read_only(STORE_DIM, Some(dir.display().to_string()), Some(config)).unwrap()
}

fn text_of(reply: &Value) -> Option<&str> {
    reply["document"]["text"].as_str()
}

#[test]
fn every_position_over_http_matches_the_rust_history_api() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let tenant = fixture["tenant"].as_str().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let data = scratch.path().join("data");
    let server = Server::start_in(&data, &["--no-auth"], &[]);

    let mut positions = vec![latest(&server, tenant)];
    let mut anchor_time = None;
    for step in fixture["steps"].as_array().unwrap() {
        if let Some(time) = apply(&server, tenant, step) {
            anchor_time = Some(time);
        }
        positions.push(latest(&server, tenant));
    }
    let offsets: Vec<u64> = positions
        .iter()
        .map(|p| p["offset"].as_u64().unwrap())
        .collect();
    assert!(offsets.windows(2).all(|w| w[0] < w[1]), "{offsets:?}");

    // Every read at every position, each interval from the start, and the ingest-time anchor.
    let mut exchanges = Vec::new();
    for at in &positions {
        for request in reads(&fixture, at) {
            exchanges.push(request);
        }
        exchanges.push(json!({"kind": "revisions", "from": positions[0], "to": at}));
    }
    let anchor = &fixture["anchor"];
    let anchor_time = anchor_time.expect("the fixture remembers an anchor fact");
    exchanges.push(json!({"kind": "document", "id": anchor["id"], "at": {"timeMs": anchor_time}}));
    let replies: Vec<Value> = exchanges
        .iter()
        .map(|request| {
            let (status, reply) = history(&server, tenant, request);
            assert_eq!(status, 200, "{request}: {reply}");
            reply
        })
        .collect();

    let core = reader(&tenant_dir(&data, tenant));
    for (request, reply) in exchanges.iter().zip(&replies) {
        let parsed: HistoryRequest = serde_json::from_value(request.clone()).unwrap();
        let native = core
            .query_history(&parsed, &HistoryOptions::default(), None)
            .unwrap_or_else(|e| panic!("{request}: {e:#}"));
        assert_eq!(&serde_json::to_value(native).unwrap(), reply, "{request}");
    }
    drop(core);

    // The replies describe the writes: spot checks so equality is not equality of nothing.
    let read = |position: usize, id: &str| {
        history(
            &server,
            tenant,
            &json!({"kind": "document", "id": id, "at": {"position": positions[position]}}),
        )
        .1
    };
    assert!(read(0, "a")["document"].is_null());
    assert_eq!(
        text_of(&read(1, "a")),
        Some("Rust ownership rules prevent data races across threads")
    );
    assert!(text_of(&read(3, "b")).unwrap().starts_with("Holographic"));
    assert!(text_of(&read(4, "b")).unwrap().starts_with("Revised"));
    assert!(read(6, "a")["document"].is_null());
    assert!(text_of(&read(7, "a"))
        .unwrap()
        .starts_with("Ownership returns"));
    assert!(text_of(&read(7, "c")).unwrap().contains("tomatoes"));
    assert!(read(8, "c")["document"].is_null());
    let by_time = replies.last().unwrap();
    let anchored = anchor["step"].as_u64().unwrap() as usize + 1;
    assert_eq!(by_time["position"], positions[anchored]);
    assert!(text_of(by_time).unwrap().starts_with("Holographic"));
    let (_, all) = history(
        &server,
        tenant,
        &json!({"kind": "revisions", "from": positions[0], "to": positions.last().unwrap()}),
    );
    let b_versions = all["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["id"] == "b")
        .count();
    assert_eq!(b_versions, 2, "{all}");
    // No route writes raw hypervectors, so the vector read is absent at every position.
    for (request, reply) in exchanges.iter().zip(&replies) {
        if request["kind"] == "vector" {
            assert!(reply["vector"].is_null(), "{request}: {reply}");
        }
    }

    // A verified purge: every earlier position is refused and the deleted text is gone.
    let purge = &fixture["purge"];
    let marker = purge["marker"].as_str().unwrap();
    let path = format!(
        "/api/v1/documents/{}?synchronous=true",
        purge["id"].as_str().unwrap()
    );
    let (status, reply) = send(&server, tenant, "DELETE", &path, &Value::Null);
    assert_eq!(status, 200, "{reply}");
    for at in &positions {
        let request = json!({"kind": "document", "id": purge["deleted"], "at": {"position": at}});
        let (status, reply) = history(&server, tenant, &request);
        assert_eq!(status, 409, "{request}: {reply}");
        assert_eq!(reply["code"], "history_unavailable", "{reply}");
    }
    let now = latest(&server, tenant);
    for request in reads(&fixture, &now) {
        let (status, reply) = history(&server, tenant, &request);
        assert_eq!(status, 200, "{request}: {reply}");
        assert!(!reply.to_string().contains(marker), "{request}: {reply}");
    }
    let mut leaked = Vec::new();
    files_containing(&tenant_dir(&data, tenant), marker.as_bytes(), &mut leaked);
    assert!(leaked.is_empty(), "purge left {marker:?} in {leaked:?}");
}
