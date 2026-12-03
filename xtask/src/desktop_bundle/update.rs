use super::{OsString, Result, native_result as shared};
use cate_foundation::macos_app_update as updater;
use std::{future::Future, path::Path};
use updater::{Action, INSTALLED, Installation, Phase, Pins, STAGED, valid_hash};

mod archive;
mod feed;
mod fixture;
mod fixture_https;
mod stage;
pub(crate) use fixture::{test_app_update, test_welcome_restart};

/// Archive a signed app for the update feed and return its code directory hash.
pub(crate) fn archive_app(source: &Path, output: &Path) -> Result<String> {
    archive::create(source, output)
}

const JOURNAL: &str = ".cate-app-update.json";

fn transfer_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

fn run_transfer<T>(transfer: impl Future<Output = Result<T>>) -> Result<T> {
    transfer_runtime()?.block_on(async {
        tokio::select! {
            biased;
            signal = tokio::signal::ctrl_c() => {
                signal?;
                Err("desktop app update transfer cancelled".into())
            }
            result = transfer => result,
        }
    })
}

pub(crate) fn app_update(args: &[OsString]) -> Result {
    if let [action, source, output] = args
        && action == "archive"
    {
        let hash = archive::create(Path::new(source), Path::new(output))?;
        println!(
            "{}",
            serde_json::json!({"phase": "archived", "codeDirectoryHash": hash})
        );
        return Ok(());
    }
    if let [action, channel, manifest_url, signature_url, key, output] = args
        && action == "fetch-feed"
    {
        let manifest = run_transfer(feed::fetch(
            channel,
            manifest_url.to_str().ok_or("invalid app feed URL")?,
            signature_url
                .to_str()
                .ok_or("invalid app feed signature URL")?,
            Path::new(key),
            Path::new(output),
            Path::new("/usr/bin/curl"),
        ))?;
        println!(
            "{}",
            serde_json::json!({"phase": "fetched", "feed": manifest})
        );
        return Ok(());
    }
    if let [
        action,
        root,
        channel,
        manifest_url,
        signature_url,
        key,
        records,
    ] = args
        && action == "discover-and-stage"
    {
        return run_transfer(feed::discover_and_stage(
            Path::new(root),
            channel,
            manifest_url.to_str().ok_or("invalid app feed URL")?,
            signature_url
                .to_str()
                .ok_or("invalid app feed signature URL")?,
            Path::new(key),
            Path::new(records),
            Path::new("/usr/bin/curl"),
        ));
    }
    if let [action, root, channel, previous, candidate] = args
        && action == "prepare-feed"
    {
        return feed::prepare(
            Path::new(root),
            channel,
            parse_pins(previous, candidate)?,
            None,
        );
    }
    if let [action, root, channel, previous, candidate, url, archive] = args
        && action == "prepare-feed"
    {
        return feed::prepare(
            Path::new(root),
            channel,
            parse_pins(previous, candidate)?,
            Some((
                url.to_str().ok_or("invalid desktop archive URL")?,
                Path::new(archive),
            )),
        );
    }
    if let [action, root, channel, manifest, signature, feed_key] = args
        && action == "stage-feed"
    {
        let manifest = feed::load(
            Path::new(manifest),
            Path::new(signature),
            Path::new(feed_key),
            channel,
        )?;
        return run_transfer(stage::run(
            Path::new(root),
            manifest,
            Path::new("/usr/bin/curl"),
        ));
    }
    if let [
        action,
        root,
        channel,
        manifest,
        signature,
        feed_key,
        data,
        engines,
        engine_key,
    ] = args
        && action == "activate-feed"
    {
        let manifest = feed::load(
            Path::new(manifest),
            Path::new(signature),
            Path::new(feed_key),
            channel,
        )?;
        let activation = shared(transfer_runtime()?.block_on(updater::activate_feed(
            Path::new(root),
            manifest,
            Path::new(data),
            Path::new(engines),
            Path::new(engine_key),
        )))?;
        println!("{}", serde_json::to_string(&activation)?);
        return Ok(());
    }
    if let [action, root, previous, candidate, data, engines, key] = args
        && action == "activate"
    {
        let pins = parse_pins(previous, candidate)?;
        let activation = shared(transfer_runtime()?.block_on(updater::activate(
            Path::new(root),
            pins,
            Path::new(data),
            Path::new(engines),
            Path::new(key),
        )))?;
        println!("{}", serde_json::to_string(&activation)?);
        return Ok(());
    }
    let [action, root, previous, candidate] = args else {
        return Err(concat!(
            "expected <replace|accept|rollback> <root> <previous-cdhash> <candidate-cdhash>, ",
            "activate with additional <data-root> <engine-root> <release-key>, ",
            "archive <signed-app> <new.tar.gz>, ",
            "prepare-feed <root> <channel> <previous-cdhash> <candidate-cdhash> [<archive-url> <archive>], ",
            "fetch-feed <channel> <manifest-url> <signature-url> <feed-key> <new-directory>, ",
            "discover-and-stage <root> <channel> <manifest-url> <signature-url> <feed-key> <new-directory>, ",
            "stage-feed <root> <channel> <manifest> <signature> <feed-key>, or ",
            "activate-feed <root> <channel> <manifest> <signature> <feed-key> ",
            "<data-root> <engine-root> <release-key>"
        )
        .into());
    };
    let action = match action.to_str() {
        Some("replace") => Action::Replace,
        Some("accept") => Action::Accept,
        Some("rollback") => Action::Rollback,
        _ => return Err("unknown desktop app update action".into()),
    };
    let pins = parse_pins(previous, candidate)?;
    let installation = shared(Installation::open(Path::new(root)))?;
    let phase = shared(installation.apply(action, pins))?;
    println!("{}", serde_json::json!({"phase": phase}));
    Ok(())
}

fn parse_pins(previous: &OsString, candidate: &OsString) -> Result<Pins> {
    let pins = Pins {
        previous: previous.to_str().unwrap_or_default().to_ascii_lowercase(),
        candidate: candidate.to_str().unwrap_or_default().to_ascii_lowercase(),
    };
    if !pins.valid() {
        return Err("expected two different 40-digit hexadecimal code directory hashes".into());
    }
    Ok(pins)
}
