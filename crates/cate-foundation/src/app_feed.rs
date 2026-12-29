//! Where a published Rust beta lives. The app looks for its updates here and
//! `xtask` publishes them here, so both name it from this one place.

/// The repository whose rolling pre-release holds the beta.
pub const APP_RELEASE_REPOSITORY: &str = "0-AI-UG/cate";
/// No version, and never `v*`, which would read as a release of the Electron app.
pub const APP_RELEASE_TAG: &str = "rust-beta";
/// Where a person downloads the newest beta by hand.
pub const APP_DOWNLOAD_PAGE: &str = "https://github.com/0-AI-UG/cate/releases/tag/rust-beta";

/// The signed update feed of one target and its signature.
pub fn app_feed_names(target: &str) -> [String; 2] {
    ["json", "sig"].map(|kind| format!("cate-rust-feed-{target}.{kind}"))
}

/// Where a file of the rolling pre-release is downloaded from.
pub fn app_download_url(name: &str) -> String {
    format!(
        "https://github.com/{APP_RELEASE_REPOSITORY}/releases/download/{APP_RELEASE_TAG}/{name}"
    )
}
