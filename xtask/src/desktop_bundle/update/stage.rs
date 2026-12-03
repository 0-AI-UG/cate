use super::{Result, shared, updater};
use std::path::Path;

pub(super) async fn run(root: &Path, feed: updater::VerifiedFeed, curl: &Path) -> Result {
    shared(updater::stage(root, feed, curl).await)?;
    staged();
    Ok(())
}

pub(super) fn staged() {
    println!("{}", serde_json::json!({"phase": "staged"}));
}
