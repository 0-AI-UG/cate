//! The languages Electron's Editor knows by file extension and how each
//! one comments. The extensions and comments are Monaco's.

pub(super) struct Language {
    extensions: &'static str,
    pub line_comment: Option<&'static str>,
    pub block_comment: Option<(&'static str, &'static str)>,
}

const SLASH_STAR: Option<(&str, &str)> = Some(("/*", "*/"));
const MARKUP: Option<(&str, &str)> = Some(("<!--", "-->"));

const fn language(
    extensions: &'static str,
    line_comment: Option<&'static str>,
    block_comment: Option<(&'static str, &'static str)>,
) -> Language {
    Language {
        extensions,
        line_comment,
        block_comment,
    }
}

static PLAIN_TEXT: Language = language("txt", None, None);

/// The first entry with an extension wins.
static LANGUAGES: &[Language] = &[
    language("json jsonc json5 code-workspace", Some("//"), SLASH_STAR),
    language("abap", Some("*"), None),
    language("cls", Some("//"), SLASH_STAR),
    language("azcli", Some("#"), None),
    language("bat cmd", Some("REM"), None),
    language("bicep", Some("//"), SLASH_STAR),
    language("mligo", Some("//"), Some(("(*", "*)"))),
    language("clj cljs cljc edn", Some(";;"), None),
    language("coffee", Some("#"), Some(("###", "###"))),
    language("c h", Some("//"), SLASH_STAR),
    language("cpp cc cxx hpp hh hxx", Some("//"), SLASH_STAR),
    language("cs csx cake", Some("//"), SLASH_STAR),
    language("csp", None, None),
    language("css", None, SLASH_STAR),
    language("cypher cyp", Some("//"), SLASH_STAR),
    language("dart", Some("//"), SLASH_STAR),
    language("dockerfile", None, None),
    language("ecl", Some("//"), SLASH_STAR),
    language("ex exs", Some("#"), None),
    language("flow", Some("//"), SLASH_STAR),
    language("ftl ftlh ftlx", None, None),
    language("fs fsi ml mli fsx fsscript", Some("//"), Some(("(*", "*)"))),
    language("go", Some("//"), SLASH_STAR),
    language("graphql gql", Some("#"), None),
    language("handlebars hbs", None, Some(("{{!--", "--}}"))),
    language("tf tfvars hcl", Some("#"), SLASH_STAR),
    language("html htm shtml xhtml mdoc jsp asp aspx jshtm", None, MARKUP),
    language("ini properties gitconfig", Some("#"), None),
    language("java jav", Some("//"), SLASH_STAR),
    language("js es6 mjs cjs", Some("//"), SLASH_STAR),
    language("jsx", Some("//"), SLASH_STAR),
    language("jl", None, None),
    language("kt kts", Some("//"), SLASH_STAR),
    language("less", Some("//"), SLASH_STAR),
    language("lex", Some("COMMENT"), None),
    language("liquid", None, None),
    language("lua", Some("--"), Some(("--[[", "]]"))),
    language("m3 i3 mg ig", None, Some(("(*", "*)"))),
    language("md markdown mdown mkdn mkd mdwn mdtxt mdtext", None, MARKUP),
    language("mdx", None, Some(("{/*", "*/}"))),
    language("s", Some("#"), Some(("###", "###"))),
    language("dax msdax", Some("//"), SLASH_STAR),
    language("m", Some("//"), SLASH_STAR),
    language("pas p pp", Some("//"), Some(("{", "}"))),
    language("ligo", Some("//"), Some(("(*", "*)"))),
    language("pl pm", Some("#"), None),
    language("php php4 php5 phtml ctp", Some("//"), SLASH_STAR),
    language("pla", Some("#"), None),
    language("dats sats hats", Some("//"), Some(("(*", "*)"))),
    language("pq pqm", Some("//"), SLASH_STAR),
    language("ps1 psm1 psd1", Some("#"), Some(("<#", "#>"))),
    language("proto", Some("//"), SLASH_STAR),
    language("jade pug", Some("//"), None),
    language("py rpy pyw cpy gyp gypi", Some("#"), Some(("'''", "'''"))),
    language("qs", Some("//"), None),
    language("r rhistory rmd rprofile rt", Some("#"), None),
    language("cshtml", None, MARKUP),
    language("redis", None, None),
    language("rst", None, None),
    language("rb rbx rjs gemspec pp", Some("#"), Some(("=begin", "=end"))),
    language("rs rlib", Some("//"), SLASH_STAR),
    language("sb", Some("'"), None),
    language("scala sc sbt", Some("//"), SLASH_STAR),
    language("scm ss sch rkt", Some(";"), Some(("#|", "|#"))),
    language("scss", Some("//"), SLASH_STAR),
    language("sh bash zsh", Some("#"), None),
    language("sol", Some("//"), SLASH_STAR),
    language("aes", Some("//"), SLASH_STAR),
    language("rq", Some("#"), None),
    language("sql", Some("--"), SLASH_STAR),
    language("st iecst iecplc lc3lib", Some("//"), Some(("(*", "*)"))),
    language("swift", Some("//"), SLASH_STAR),
    language("sv svh", Some("//"), SLASH_STAR),
    language("v vh", Some("//"), SLASH_STAR),
    language("tcl", None, None),
    language("twig", None, Some(("{#", "#}"))),
    language("ts cts mts", Some("//"), SLASH_STAR),
    language("tsx", Some("//"), SLASH_STAR),
    language("tsp", Some("//"), SLASH_STAR),
    language("vb", Some("'"), SLASH_STAR),
    language("wgsl", Some("//"), SLASH_STAR),
    language(
        "xml xsd dtd ascx csproj config props targets wxi wxl wxs xaml svg svgz opf xslt xsl",
        None,
        MARKUP,
    ),
    language("yaml yml", Some("#"), None),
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
