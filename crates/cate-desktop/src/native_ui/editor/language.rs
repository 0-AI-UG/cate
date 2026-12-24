//! The languages Electron's Editor knows by file extension, their colors and how each
//! one comments. The extensions and comments are Monaco's.

pub(super) struct Language {
    /// The bundled grammar's name; without one the text has no colors.
    pub grammar: Option<&'static str>,
    extensions: &'static str,
    pub line_comment: Option<&'static str>,
    pub block_comment: Option<(&'static str, &'static str)>,
}

const SLASH_STAR: Option<(&str, &str)> = Some(("/*", "*/"));
const MARKUP: Option<(&str, &str)> = Some(("<!--", "-->"));

const fn language(
    grammar: Option<&'static str>,
    extensions: &'static str,
    line_comment: Option<&'static str>,
    block_comment: Option<(&'static str, &'static str)>,
) -> Language {
    Language {
        grammar,
        extensions,
        line_comment,
        block_comment,
    }
}

static PLAIN_TEXT: Language = language(None, "txt", None, None);

/// The first entry with an extension wins.
static LANGUAGES: &[Language] = &[
    language(
        Some("JSON"),
        "json jsonc json5 code-workspace",
        Some("//"),
        SLASH_STAR,
    ),
    language(None, "abap", Some("*"), None),
    language(None, "cls", Some("//"), SLASH_STAR),
    language(None, "azcli", Some("#"), None),
    language(Some("Batch File"), "bat cmd", Some("REM"), None),
    language(None, "bicep", Some("//"), SLASH_STAR),
    language(None, "mligo", Some("//"), Some(("(*", "*)"))),
    language(Some("Clojure"), "clj cljs cljc edn", Some(";;"), None),
    language(
        Some("CoffeeScript"),
        "coffee",
        Some("#"),
        Some(("###", "###")),
    ),
    language(Some("C"), "c h", Some("//"), SLASH_STAR),
    language(Some("C++"), "cpp cc cxx hpp hh hxx", Some("//"), SLASH_STAR),
    language(Some("C#"), "cs csx cake", Some("//"), SLASH_STAR),
    language(None, "csp", None, None),
    language(Some("CSS"), "css", None, SLASH_STAR),
    language(None, "cypher cyp", Some("//"), SLASH_STAR),
    language(Some("Dart"), "dart", Some("//"), SLASH_STAR),
    language(Some("Dockerfile"), "dockerfile", None, None),
    language(None, "ecl", Some("//"), SLASH_STAR),
    language(Some("Elixir"), "ex exs", Some("#"), None),
    language(None, "flow", Some("//"), SLASH_STAR),
    language(None, "ftl ftlh ftlx", None, None),
    language(
        Some("F#"),
        "fs fsi ml mli fsx fsscript",
        Some("//"),
        Some(("(*", "*)")),
    ),
    language(Some("Go"), "go", Some("//"), SLASH_STAR),
    language(Some("GraphQL"), "graphql gql", Some("#"), None),
    language(
        Some("HTML"),
        "handlebars hbs",
        None,
        Some(("{{!--", "--}}")),
    ),
    language(Some("Terraform"), "tf tfvars hcl", Some("#"), SLASH_STAR),
    language(
        Some("HTML"),
        "html htm shtml xhtml mdoc jsp asp aspx jshtm",
        None,
        MARKUP,
    ),
    language(Some("INI"), "ini properties gitconfig", Some("#"), None),
    language(Some("Java"), "java jav", Some("//"), SLASH_STAR),
    language(Some("JavaScript"), "js es6 mjs cjs", Some("//"), SLASH_STAR),
    language(Some("TypeScriptReact"), "jsx", Some("//"), SLASH_STAR),
    language(Some("Julia"), "jl", None, None),
    language(Some("Kotlin"), "kt kts", Some("//"), SLASH_STAR),
    language(Some("Less"), "less", Some("//"), SLASH_STAR),
    language(None, "lex", Some("COMMENT"), None),
    language(Some("HTML"), "liquid", None, None),
    language(Some("Lua"), "lua", Some("--"), Some(("--[[", "]]"))),
    language(None, "m3 i3 mg ig", None, Some(("(*", "*)"))),
    language(
        Some("Markdown"),
        "md markdown mdown mkdn mkd mdwn mdtxt mdtext",
        None,
        MARKUP,
    ),
    language(Some("Markdown"), "mdx", None, Some(("{/*", "*/}"))),
    language(
        Some("Assembly (x86_64)"),
        "s",
        Some("#"),
        Some(("###", "###")),
    ),
    language(None, "dax msdax", Some("//"), SLASH_STAR),
    language(Some("Objective-C"), "m", Some("//"), SLASH_STAR),
    language(Some("Pascal"), "pas p pp", Some("//"), Some(("{", "}"))),
    language(None, "ligo", Some("//"), Some(("(*", "*)"))),
    language(Some("Perl"), "pl pm", Some("#"), None),
    language(
        Some("PHP"),
        "php php4 php5 phtml ctp",
        Some("//"),
        SLASH_STAR,
    ),
    language(None, "pla", Some("#"), None),
    language(None, "dats sats hats", Some("//"), Some(("(*", "*)"))),
    language(None, "pq pqm", Some("//"), SLASH_STAR),
    language(None, "ps1 psm1 psd1", Some("#"), Some(("<#", "#>"))),
    language(Some("Protocol Buffer"), "proto", Some("//"), SLASH_STAR),
    language(None, "jade pug", Some("//"), None),
    language(
        Some("Python"),
        "py rpy pyw cpy gyp gypi",
        Some("#"),
        Some(("'''", "'''")),
    ),
    language(None, "qs", Some("//"), None),
    language(Some("R"), "r rhistory rmd rprofile rt", Some("#"), None),
    language(Some("HTML"), "cshtml", None, MARKUP),
    language(None, "redis", None, None),
    language(Some("reStructuredText"), "rst", None, None),
    language(
        Some("Ruby"),
        "rb rbx rjs gemspec pp",
        Some("#"),
        Some(("=begin", "=end")),
    ),
    language(Some("Rust"), "rs rlib", Some("//"), SLASH_STAR),
    language(None, "sb", Some("'"), None),
    language(Some("Scala"), "scala sc sbt", Some("//"), SLASH_STAR),
    language(
        Some("Lisp"),
        "scm ss sch rkt",
        Some(";"),
        Some(("#|", "|#")),
    ),
    language(Some("SCSS"), "scss", Some("//"), SLASH_STAR),
    language(
        Some("Bourne Again Shell (bash)"),
        "sh bash zsh",
        Some("#"),
        None,
    ),
    language(Some("Solidity"), "sol", Some("//"), SLASH_STAR),
    language(None, "aes", Some("//"), SLASH_STAR),
    language(None, "rq", Some("#"), None),
    language(Some("SQL"), "sql", Some("--"), SLASH_STAR),
    language(
        None,
        "st iecst iecplc lc3lib",
        Some("//"),
        Some(("(*", "*)")),
    ),
    language(Some("Swift"), "swift", Some("//"), SLASH_STAR),
    language(Some("SystemVerilog"), "sv svh", Some("//"), SLASH_STAR),
    language(Some("Verilog"), "v vh", Some("//"), SLASH_STAR),
    language(Some("Tcl"), "tcl", None, None),
    language(Some("HTML (Twig)"), "twig", None, Some(("{#", "#}"))),
    language(Some("TypeScript"), "ts cts mts", Some("//"), SLASH_STAR),
    language(Some("TypeScriptReact"), "tsx", Some("//"), SLASH_STAR),
    language(None, "tsp", Some("//"), SLASH_STAR),
    language(None, "vb", Some("'"), SLASH_STAR),
    language(Some("WGSL"), "wgsl", Some("//"), SLASH_STAR),
    language(
        Some("XML"),
        "xml xsd dtd ascx csproj config props targets wxi wxl wxs xaml svg svgz opf xslt xsl",
        None,
        MARKUP,
    ),
    language(Some("YAML"), "yaml yml", Some("#"), None),
];

/// The language of a file by its name. As in Electron a name without a dot,
/// such as `Makefile`, is plain text.
pub(super) fn detect(name: &str) -> &'static Language {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return &PLAIN_TEXT;
    };
    let extension = extension.to_lowercase();
    LANGUAGES
        .iter()
        .find(|language| {
            language
                .extensions
                .split(' ')
                .any(|known| known == extension)
        })
        .unwrap_or(&PLAIN_TEXT)
}
