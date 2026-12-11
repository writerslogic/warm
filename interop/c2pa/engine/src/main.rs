// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! WARM asset-signing engine. One c2pa-rs build signs PNG assets through an
//! external Keychain signer and validates PNG assets offline against separate
//! claim-signing and timestamp trust lists.

use anyhow::{anyhow, bail, ensure, Context as _, Result};
use c2pa::{Builder, CallbackSigner, Context, Reader, SigningAlg};
use chrono::{DateTime, Utc};
use serde_json::json;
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
    \x20      warm-c2pa-engine validate ASSET CLAIM_TRUST_PEM TSA_TRUST_PEM RFC3339_TIME|@now [--detailed]\n\
    \x20      warm-c2pa-engine sign SOURCE DEFINITION_JSON CHAIN_PEM CLAIM_TRUST_PEM TSA_TRUST_PEM OUTPUT -- SIGNER [ARG...]";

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

fn trust_list(path: &Path) -> Result<String> {
    let anchors = String::from_utf8(public_input(path, MAX_TRUST)?)?;
    ensure!(
        anchors.is_empty() || anchors.contains("-----BEGIN CERTIFICATE-----"),
        "trust input must be an empty or PEM trust list"
    );
    Ok(anchors)
}

/// Claim and timestamp anchors stay in separate roles (the SDK patch enforces
/// the split), and validation never reaches the network.
fn context(claim_trust: &str, tsa_trust: &str) -> Result<Context> {
    let settings = json!({
        "trust": {"trust_config": CLAIM_EKUS, "anchors": [
            {"trust_anchors": claim_trust, "trust_kind": "manifest", "trust_config": CLAIM_EKUS},
            {"trust_anchors": tsa_trust, "trust_kind": "tsa", "trust_config": TSA_EKUS}
        ]},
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
        arguments.len() == 4 || (arguments.len() == 5 && arguments[4] == "--detailed"),
        "{USAGE}"
    );
    let time = utf8(&arguments[3])?;
    if time != "@now" {
        let requested = DateTime::parse_from_rfc3339(time)?.with_timezone(&Utc);
        ensure!(
            Utc::now() == requested,
            "validation clock adapter is absent or did not honor the requested time"
        );
    }
    let asset = public_input(Path::new(&arguments[0]), MAX_ASSET)?;
    ensure!(asset.starts_with(PNG_SIGNATURE), "the profile is PNG only");
    let claim_trust = trust_list(Path::new(&arguments[1]))?;
    let tsa_trust = trust_list(Path::new(&arguments[2]))?;
    let reader = Reader::from_context(context(&claim_trust, &tsa_trust)?)
        .with_stream_async("image/png", Cursor::new(asset))
        .await
        .context("C2PA SDK rejected the asset")?;
    let output = if arguments.len() == 5 {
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
    ensure!(separator == 6 && arguments.len() > 7, "{USAGE}");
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
    let claim_trust = trust_list(path(3))?;
    let tsa_trust = trust_list(path(4))?;
    let command = arguments[separator + 1..].to_vec();

    // Incoming Content Credentials must validate before anything is signed over
    // them. Without a claim trust list nothing can be trusted, so only then is
    // an untrusted signer tolerated.
    match Reader::from_context(context(&claim_trust, &tsa_trust)?)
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
                .filter(|code| !(claim_trust.is_empty() && *code == UNTRUSTED))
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

    let mut builder = Builder::from_context(context(&claim_trust, &tsa_trust)?)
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
    write_new(path(5), &signed)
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
