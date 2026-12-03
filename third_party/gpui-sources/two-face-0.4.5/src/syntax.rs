//! Contains extra syntax definitions

use syntect::{dumps, parsing::SyntaxSet};

/// Akin to [`SyntaxSet::load_defaults_nonewlines()`], but with extra syntax definitions
///
/// # Example
///
/// ```
/// // TOML and TypeScript and Dockerfiles oh my!
/// let syn_set = two_face::syntax::extra_no_newlines();
/// let toml = syn_set.find_syntax_by_name("TOML").unwrap();
/// let type_script = syn_set.find_syntax_by_name("TypeScript").unwrap();
/// let dockerfile = syn_set.find_syntax_by_name("Dockerfile").unwrap();
/// ```
pub fn extra_no_newlines() -> SyntaxSet {
    #[cfg(feature = "syntect-onig")]
    let bytes = include_bytes!("../generated/syntaxes-onig-no-newlines.bin");
    #[cfg(not(any(feature = "syntect-onig", feature = "syntect-fancy-json")))]
    let bytes = include_bytes!("../generated/syntaxes-fancy-no-newlines.bin");
    #[cfg(feature = "syntect-fancy-json")]
    let bytes = include_bytes!("../generated/syntaxes-fancy-no-newlines.bin.json");

    dumps::from_uncompressed_data(bytes).unwrap()
}

/// Akin to [`SyntaxSet::load_defaults_newlines()`], but with extra syntax definitions
///
/// # Example
///
/// ```
/// // TOML and TypeScript and Dockerfiles oh my!
/// let syn_set = two_face::syntax::extra_newlines();
/// let toml = syn_set.find_syntax_by_name("TOML").unwrap();
/// let type_script = syn_set.find_syntax_by_name("TypeScript").unwrap();
/// let dockerfile = syn_set.find_syntax_by_name("Dockerfile").unwrap();
/// ```
pub fn extra_newlines() -> SyntaxSet {
    #[cfg(feature = "syntect-onig")]
    let bytes = include_bytes!("../generated/syntaxes-onig-newlines.bin");
    #[cfg(not(any(feature = "syntect-onig", feature = "syntect-fancy-json")))]
    let bytes = include_bytes!("../generated/syntaxes-fancy-newlines.bin");
    #[cfg(feature = "syntect-fancy-json")]
    let bytes = include_bytes!("../generated/syntaxes-fancy-newlines.bin.json");

    dumps::from_uncompressed_data(bytes).unwrap()
}
