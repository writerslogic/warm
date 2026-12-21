// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! WARM asset-signing engine. One c2pa-rs build signs PNG assets through an
//! external Keychain signer and validates PNG assets offline against named
//! claim-signing and timestamp trust lists.

use anyhow::{anyhow, bail, ensure, Context as _, Result};
use c2pa::{Builder, CallbackSigner, Context, Reader, SigningAlg};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    fs::File,
    io::{Cursor, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

const SDK_VERSION: &str = "0.91.7";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Profile `max_asset_bytes`, applied to inputs and signed outputs alike.
const MAX_ASSET: u64 = 16 * 1024 * 1024;
/// Profile `max_manifest_bytes`; it also bounds the manifest definition.
const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_TRUST: u64 = 4 * 1024 * 1024;
/// Anchor lists in one trust set, and the length of the URI that names each.
const MAX_TRUST_LISTS: usize = 8;
const MAX_TRUST_URI: usize = 512;
const MAX_CHAIN: u64 = 64 * 1024;
/// A raw ES256 signature (r || s).
const ES256_SIGNATURE: usize = 64;
/// The signer's own operator prompt gives up after 45 seconds.
const SIGNER_TIMEOUT: Duration = Duration::from_secs(60);
/// Claim signatures: C2PA claim signing or document signing.
const CLAIM_EKUS: &str = "1.3.6.1.4.1.62558.2.1\n1.3.6.1.5.5.7.3.36\n";
/// Timestamp tokens: time stamping only.
const TSA_EKUS: &str = "1.3.6.1.5.5.7.3.8\n";
/// The label that ties the `c2pa.opened` action to its parent ingredient.
const PARENT_LABEL: &str = "source";
const UNTRUSTED: &str = "signingCredential.untrusted";

const USAGE: &str = "usage: warm-c2pa-engine --version\n\
    \x20      warm-c2pa-engine validate ASSET TRUST_SET_JSON RFC3339_TIME|@now [--detailed]\n\
    \x20      warm-c2pa-engine sign SOURCE DEFINITION_JSON CHAIN_PEM TRUST_SET_JSON OUTPUT -- SIGNER [ARG...]\n\
    TRUST_SET_JSON: {\"anchors\": [{\"kind\": \"manifest\"|\"tsa\", \"uri\": URI, \"pem\": PEM}, ...]}";

/// Reads a regular, non-symlink file of at most `maximum` bytes, and rejects it
/// if it changed while being read.
fn public_input(path: &Path, maximum: u64) -> Result<Vec<u8>> {
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("open bounded input")?;
    let before = file.metadata()?;
    ensure!(
        before.is_file() && before.len() <= maximum,
        "input is not a regular file or exceeds its limit"
    );
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(maximum + 1)
        .read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    ensure!(
        bytes.len() as u64 == before.len()
            && before.len() == after.len()
            && before.mtime() == after.mtime()
            && before.mtime_nsec() == after.mtime_nsec()
            && before.ctime() == after.ctime()
            && before.ctime_nsec() == after.ctime_nsec(),
        "input changed or exceeds its limit"
    );
    Ok(bytes)
}

/// One named anchor list. The URI is what validation results cite as the list
/// a credential was found in, so it must name the list's published source.
struct TrustList {
    tsa: bool,
    uri: String,
    pem: String,
}

/// Reads a trust set: named claim-signing and timestamp anchor lists, each
/// either empty or PEM certificates.
fn trust_set(path: &Path) -> Result<Vec<TrustList>> {
    let set: Value = serde_json::from_slice(&public_input(path, MAX_TRUST)?)
        .context("trust set must be JSON")?;
    let lists = set
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get("anchors"))
        .and_then(Value::as_array)
        .context("trust set must be an object with only an anchors array")?;
    ensure!(
        !lists.is_empty() && lists.len() <= MAX_TRUST_LISTS,
        "trust set must name between 1 and {MAX_TRUST_LISTS} anchor lists"
    );
    let mut parsed = Vec::with_capacity(lists.len());
    for list in lists {
        let entry = list
            .as_object()
            .filter(|object| object.len() == 3)
            .context("each anchor list must have exactly kind, uri and pem")?;
        let field = |name: &str| entry.get(name).and_then(Value::as_str);
        let tsa = match field("kind") {
            Some("manifest") => false,
            Some("tsa") => true,
            _ => bail!("anchor list kind must be manifest or tsa"),
        };
        let uri = field("uri").context("anchor list uri must be a string")?;
        ensure!(
            !uri.is_empty()
                && uri.len() <= MAX_TRUST_URI
                && uri.bytes().all(|byte| byte.is_ascii_graphic()),
            "anchor list uri must be 1 to {MAX_TRUST_URI} visible ASCII characters"
        );
        ensure!(
            parsed.iter().all(|other: &TrustList| other.uri != uri),
            "anchor list uris must be distinct"
        );
        let pem = field("pem").context("anchor list pem must be a string")?;
        ensure!(
            pem.is_empty() || pem.contains("-----BEGIN CERTIFICATE-----"),
            "anchor list pem must be empty or PEM certificates"
        );
        parsed.push(TrustList {
            tsa,
            uri: uri.to_owned(),
            pem: pem.to_owned(),
        });
    }
    Ok(parsed)
}

/// Whether any claim-signing anchor is present; without one nothing can be
/// trusted.
fn has_claim_anchors(lists: &[TrustList]) -> bool {
    lists.iter().any(|list| !list.tsa && !list.pem.is_empty())
}

/// Claim and timestamp anchors stay in separate roles (the SDK patch enforces
/// the split), and validation never reaches the network. Each list keeps its
/// own URI, which validation results cite.
fn context(lists: &[TrustList]) -> Result<Context> {
    let anchors: Vec<Value> = lists
        .iter()
        .map(|list| {
            json!({"trust_anchors": list.pem, "trust_uri": list.uri,
                   "trust_kind": if list.tsa { "tsa" } else { "manifest" },
                   "trust_config": if list.tsa { TSA_EKUS } else { CLAIM_EKUS }})
        })
        .collect();
    let settings = json!({
        "trust": {"trust_config": CLAIM_EKUS, "anchors": anchors},
        "verify": {"verify_after_reading": true, "verify_trust": true,
                   "verify_timestamp_trust": true, "remote_manifest_fetch": false, "ocsp_fetch": false}
    });
    Ok(Context::new().with_settings(settings.to_string())?)
}

fn utf8(argument: &OsString) -> Result<&str> {
    argument.to_str().context("arguments must be UTF-8")
}

async fn validate(arguments: &[OsString]) -> Result<()> {
    ensure!(
        arguments.len() == 3 || (arguments.len() == 4 && arguments[3] == "--detailed"),
        "{USAGE}"
    );
    let time = utf8(&arguments[2])?;
    if time != "@now" {
        let requested = DateTime::parse_from_rfc3339(time)?.with_timezone(&Utc);
        ensure!(
            Utc::now() == requested,
            "validation clock adapter is absent or did not honor the requested time"
        );
    }
    let asset = public_input(Path::new(&arguments[0]), MAX_ASSET)?;
    ensure!(asset.starts_with(PNG_SIGNATURE), "the profile is PNG only");
    let trust = trust_set(Path::new(&arguments[1]))?;
    let reader = Reader::from_context(context(&trust)?)
        .with_stream_async("image/png", Cursor::new(asset))
        .await
        .context("C2PA SDK rejected the asset")?;
    let output = if arguments.len() == 4 {
        reader.detailed_json_checked()
    } else {
        reader.crjson_checked()
    }
    .context("C2PA SDK could not export validation JSON")?;
    println!("{output}");
    Ok(())
}

/// Runs the external signer once: the to-be-signed bytes go to its stdin and
/// exactly one raw ES256 signature must come back on its stdout.
fn run_signer(command: &[OsString], data: &[u8]) -> Result<Vec<u8>> {
    let mut process = Command::new(&command[0]);
    process
        .args(&command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    for name in ["HOME", "USER", "LOGNAME", "TMPDIR"] {
        if let Some(value) = std::env::var_os(name) {
            process.env(name, value);
        }
    }
    let mut child = process.spawn().context("start the claim signer")?;
    let mut stdout = child.stdout.take().context("claim signer stdout")?;
    let reader = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut signature = Vec::new();
        stdout
            .by_ref()
            .take(ES256_SIGNATURE as u64 + 1)
            .read_to_end(&mut signature)?;
        Ok(signature)
    });
    let mut stdin = child.stdin.take().context("claim signer stdin")?;
    let input = data.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let deadline = Instant::now() + SIGNER_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("claim signer timed out");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let signature = reader
        .join()
        .map_err(|_| anyhow!("claim signer output reader failed"))??;
    ensure!(
        status.success(),
        "claim signer refused (exit {})",
        status
            .code()
            .map_or("signal".into(), |code| code.to_string())
    );
    writer
        .join()
        .map_err(|_| anyhow!("claim signer input writer failed"))?
        .context("send claim bytes to the signer")?;
    ensure!(
        signature.len() == ES256_SIGNATURE,
        "claim signer returned an invalid ES256 signature"
    );
    Ok(signature)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .context("create the signed output")?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn sign(arguments: &[OsString]) -> Result<()> {
    let separator = arguments
        .iter()
        .position(|argument| argument == "--")
        .context(USAGE)?;
    ensure!(separator == 5 && arguments.len() > 6, "{USAGE}");
    let path = |index: usize| Path::new(&arguments[index]);
    let source = public_input(path(0), MAX_ASSET)?;
    ensure!(source.starts_with(PNG_SIGNATURE), "the profile is PNG only");
    let definition = String::from_utf8(public_input(path(1), MAX_MANIFEST)?)
        .context("manifest definition must be UTF-8")?;
    let chain = public_input(path(2), MAX_CHAIN)?;
    ensure!(
        std::str::from_utf8(&chain).is_ok_and(|pem| pem.contains("-----BEGIN CERTIFICATE-----")),
        "signing chain must be PEM certificates"
    );
    let trust = trust_set(path(3))?;
    let tolerate_untrusted = !has_claim_anchors(&trust);
    let command = arguments[separator + 1..].to_vec();

    // Incoming Content Credentials must validate before anything is signed over
    // them. Without a claim trust list nothing can be trusted, so only then is
    // an untrusted signer tolerated.
    match Reader::from_context(context(&trust)?)
        .with_stream("image/png", Cursor::new(source.as_slice()))
    {
        Ok(reader) => {
            ensure!(
                reader.active_manifest().is_some(),
                "incoming Content Credentials have no active manifest"
            );
            let failures: Vec<&str> = reader
                .validation_status()
                .unwrap_or_default()
                .iter()
                .map(|status| status.code())
                .filter(|code| !(tolerate_untrusted && *code == UNTRUSTED))
                .collect();
            ensure!(
                failures.is_empty(),
                "incoming Content Credentials failed validation: {}",
                failures.join(", ")
            );
        }
        Err(c2pa::Error::JumbfNotFound) => {}
        Err(error) => return Err(error).context("C2PA SDK rejected the incoming manifest"),
    }

    let mut builder = Builder::from_context(context(&trust)?)
        .with_definition(definition.as_str())
        .context("C2PA SDK rejected the manifest definition")?;
    builder
        .add_ingredient_from_stream(
            json!({"relationship": "parentOf", "label": PARENT_LABEL}).to_string(),
            "image/png",
            &mut Cursor::new(source.as_slice()),
        )
        .context("C2PA SDK rejected the parent ingredient")?;

    let invocations = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&invocations);
    let signer = CallbackSigner::new(
        move |_context, data: &[u8]| {
            counted.fetch_add(1, Ordering::SeqCst);
            run_signer(&command, data).map_err(|error| c2pa::Error::OtherError(error.into()))
        },
        SigningAlg::Es256,
        chain,
    );
    let mut signed = Cursor::new(Vec::new());
    builder
        .sign(
            &signer,
            "image/png",
            &mut Cursor::new(source.as_slice()),
            &mut signed,
        )
        .context("C2PA SDK could not sign the asset")?;
    // One operator approval must correspond to exactly one claim signature.
    ensure!(
        invocations.load(Ordering::SeqCst) == 1,
        "the claim signer was not invoked exactly once"
    );
    let signed = signed.into_inner();
    ensure!(
        signed.len() as u64 <= MAX_ASSET,
        "signed PNG exceeds the profile asset limit"
    );
    write_new(path(4), &signed)
}

fn run() -> Result<()> {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    match arguments.first().and_then(|first| first.to_str()) {
        Some("--version") if arguments.len() == 1 => {
            println!(
                "warm-c2pa-engine {} SDK {SDK_VERSION}",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        Some("validate") => futures_lite::future::block_on(validate(&arguments[1..])),
        Some("sign") => sign(&arguments[1..]),
        _ => bail!("{USAGE}"),
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("WARM C2PA engine failed: {error:#}");
        std::process::exit(1);
    }
}
