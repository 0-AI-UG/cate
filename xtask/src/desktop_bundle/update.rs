use super::{Result, native_result as shared};
use cate_foundation::macos_app_update as updater;
use std::path::Path;

mod archive;

/// Archive a signed app for the update feed and return its code directory hash.
pub(crate) fn archive_app(source: &Path, output: &Path) -> Result<String> {
    archive::create(source, output)
}
