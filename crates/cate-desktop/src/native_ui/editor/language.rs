//! The languages the code editor knows: which file has which, and how each
//! one comments, pairs brackets and indents. Detection goes by file name, as
//! legacy `detectLanguage` does; the editing rules are Monaco's.

use gpui_kit::{
    App,
    component::input::{
        AutoClosingPair, BracketPair, SyntaxContext,
        language_config::LanguageConfig, set_language_config,
    },
};

pub(super) struct Language {
    /// Monaco's id where it has one.
    pub id: &'static str,
    /// The bundled grammar's name; without one the text has no colors.
    pub grammar: Option<&'static str>,
    /// File extensions and, with a leading `=`, whole file names.
    files: &'static str,
    pub line_comment: Option<&'static str>,
    pub block_comment: Option<(&'static str, &'static str)>,
    pairs: &'static [Pair],
    /// The lines after which Enter indents one step deeper, besides an open
    /// bracket.
    indent_after: Option<fn(&str) -> bool>,
    /// Enter continues a `/** */` comment with ` * `.
    pub doc_comments: bool,
    /// A fold ends before its trailing blank lines (Monaco's `offSide`).
    pub off_side: bool,
}

/// Opening and closing text, and whether it stays single in strings and in
/// comments.
type Pair = (&'static str, &'static str, bool, bool);

pub(super) const BRACKETS: [(char, char); 3] = [('{', '}'), ('[', ']'), ('(', ')')];

const OPEN: [Pair; 3] = [
    ("{", "}", false, false),
    ("[", "]", false, false),
    ("(", ")", false, false),
];
const ONLY_BRACKETS: &[Pair] = &OPEN;
/// Both quotes close wherever they are typed.
const QUOTES: &[Pair] = &[
    OPEN[0],
    OPEN[1],
    OPEN[2],
    ("\"", "\"", false, false),
    ("'", "'", false, false),
];
const DOUBLE_QUOTE: &[Pair] = &[OPEN[0], OPEN[1], OPEN[2], ("\"", "\"", true, false)];
const CODE_QUOTES: &[Pair] = &[
    OPEN[0],
    OPEN[1],
    OPEN[2],
    ("\"", "\"", true, false),
    ("'", "'", true, true),
];
const BACKTICKS: &[Pair] = &[
    OPEN[0],
    OPEN[1],
    OPEN[2],
    ("\"", "\"", true, false),
    ("'", "'", true, true),
    ("`", "`", true, true),
];
const SHELL: &[Pair] = &[
    OPEN[0],
    OPEN[1],
    OPEN[2],
    ("\"", "\"", false, false),
    ("'", "'", false, false),
    ("`", "`", false, false),
];
const JSON: &[Pair] = &[OPEN[0], OPEN[1], ("\"", "\"", true, false)];
const STYLE: &[Pair] = &[
    ("{", "}", true, true),
    ("[", "]", true, true),
    ("(", ")", true, true),
    ("\"", "\"", true, true),
    ("'", "'", true, true),
];
const MARKUP: &[Pair] = &[
    ("<", ">", false, false),
    ("\"", "\"", false, false),
    ("'", "'", false, false),
];
const MARKDOWN: &[Pair] = &[OPEN[0], OPEN[1], OPEN[2], ("<", ">", true, false)];

fn first_word(line: &str) -> &str {
    let line = line.trim_start();
    line.split(|character: char| !character.is_alphanumeric() && character != '_')
        .next()
        .unwrap_or_default()
}

fn last_word(line: &str) -> &str {
    line.trim_end()
        .rsplit(|character: char| !character.is_alphanumeric() && character != '_')
        .next()
        .unwrap_or_default()
}

fn python_block(line: &str) -> bool {
    line.trim_end().ends_with(':')
        && matches!(
            first_word(line),
            "def"
                | "class"
                | "for"
                | "if"
                | "elif"
                | "else"
                | "while"
                | "try"
                | "with"
                | "finally"
                | "except"
                | "async"
                | "match"
                | "case"
        )
}

fn yaml_block(line: &str) -> bool {
    line.trim_end().ends_with(':') && !line.trim_start().starts_with('#')
}

fn ruby_block(line: &str) -> bool {
    let code = line.split('#').next().unwrap_or_default().trim_end();
    // `do |item|` keeps its arguments.
    let without_arguments = code.strip_suffix('|').map_or(code, |code| {
        code.rsplit_once('|').map_or(code, |(code, _)| code)
    });
    last_word(without_arguments) == "do"
        || !code.contains(';')
            && (matches!(
                first_word(code),
                "begin"
                    | "class"
                    | "def"
                    | "else"
                    | "elsif"
                    | "ensure"
                    | "for"
                    | "if"
                    | "module"
                    | "rescue"
                    | "unless"
                    | "until"
                    | "when"
                    | "while"
                    | "case"
            ) || ["private def", "protected def", "= case", "= if", "= unless"]
                .iter()
                .any(|opening| code.contains(opening)))
}

fn elixir_block(line: &str) -> bool {
    let code = line.trim_end();
    !code.contains('#')
        && (last_word(code) == "do"
            || ["<-", "->", "="].iter().any(|end| code.ends_with(end))
            || matches!(code.trim(), "after" | "else" | "catch" | "rescue" | "fn"))
}

fn lua_block(line: &str) -> bool {
    matches!(last_word(line), "then" | "do" | "else" | "repeat")
        || line.contains("function") && line.trim_end().ends_with(')')
}

fn shell_block(line: &str) -> bool {
    matches!(last_word(line), "then" | "do" | "else")
}

/// The name of a tag that is open at the end of `line`.
pub(super) fn open_tag(line: &str) -> Option<&str> {
    let start = line.rfind('<')?;
    let tag = &line[start + 1..];
    let end = tag.find('>')?;
    let name = tag[..end]
        .split(|character: char| character.is_whitespace())
        .next()
        .filter(|name| {
            name.starts_with(|first: char| first.is_alphabetic() || first == '_')
        })?;
    let void = matches!(
        name,
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "keygen" | "link"
            | "menuitem" | "meta" | "param" | "source" | "track" | "wbr"
    );
    (!void && !tag[..end].ends_with('/')).then_some(name)
}

fn markup_block(line: &str) -> bool {
    open_tag(line).is_some()
}

const C_BLOCK: Option<(&str, &str)> = Some(("/*", "*/"));
const HTML_BLOCK: Option<(&str, &str)> = Some(("<!--", "-->"));

const fn language(id: &'static str, grammar: &'static str, files: &'static str) -> Language {
    Language {
        id,
        grammar: Some(grammar),
        files,
        line_comment: None,
        block_comment: None,
        pairs: QUOTES,
        indent_after: None,
        doc_comments: false,
        off_side: false,
    }
}

impl Language {
    const fn line(mut self, comment: &'static str) -> Self {
        self.line_comment = Some(comment);
        self
    }
    const fn block(mut self, comment: Option<(&'static str, &'static str)>) -> Self {
        self.block_comment = comment;
        self
    }
    /// `//` and `/* */`.
    const fn slashes(self) -> Self {
        self.line("//").block(C_BLOCK)
    }
    const fn pairs(mut self, pairs: &'static [Pair]) -> Self {
        self.pairs = pairs;
        self
    }
    const fn indents(mut self, after: fn(&str) -> bool) -> Self {
        self.indent_after = Some(after);
        self
    }
    const fn doc_comments(mut self) -> Self {
        self.doc_comments = true;
        self
    }
    const fn off_side(mut self) -> Self {
        self.off_side = true;
        self
    }
    /// Monaco edits this language, but no bundled grammar colors it.
    const fn plain(mut self) -> Self {
        self.grammar = None;
        self
    }
}

pub(super) static PLAIN_TEXT: Language = language("plaintext", "", "txt")
    .pairs(ONLY_BRACKETS)
    .off_side()
    .plain();

/// The first entry that names a file wins.
static LANGUAGES: &[Language] = &[
    language("typescript", "TypeScript", "ts mts cts")
        .slashes()
        .doc_comments()
        .pairs(BACKTICKS),
    // TypeScript's JSX grammar also reads plain JavaScript with tags.
    language("typescriptreact", "TypeScriptReact", "tsx")
        .slashes()
        .doc_comments()
        .pairs(BACKTICKS),
    language("javascriptreact", "TypeScriptReact", "jsx")
        .slashes()
        .doc_comments()
        .pairs(BACKTICKS),
    language("javascript", "JavaScript", "js es6 mjs cjs")
        .slashes()
        .doc_comments()
        .pairs(BACKTICKS),
    language(
        "json",
        "JSON",
        "json jsonc json5 code-workspace webmanifest geojson ipynb",
    )
    .slashes()
    .pairs(JSON),
    language("markdown", "Markdown", "md markdown mdown mkdn mkd mdwn mdtxt mdtext mdx")
        .block(HTML_BLOCK)
        .pairs(MARKDOWN),
    language("python", "Python", "py rpy pyw pyi cpy gyp gypi bzl =SConstruct =SConscript")
        .line("#")
        .pairs(CODE_QUOTES)
        .indents(python_block)
        .off_side(),
    language("rust", "Rust", "rs rlib").slashes().pairs(DOUBLE_QUOTE),
    language("go", "Go", "go").slashes().pairs(BACKTICKS),
    language("c", "C", "c h").slashes().pairs(CODE_QUOTES),
    language("cpp", "C++", "cpp cc cxx hpp hh hxx c++ h++ inl ipp ino")
        .slashes()
        .pairs(CODE_QUOTES),
    language("objective-c", "Objective-C", "m").slashes(),
    language("objective-cpp", "Objective-C++", "mm").slashes(),
    language("csharp", "C#", "cs csx cake").slashes().pairs(CODE_QUOTES),
    language("java", "Java", "java jav").slashes(),
    language("kotlin", "Kotlin", "kt kts").slashes(),
    language("swift", "Swift", "swift").slashes(),
    language("scala", "Scala", "scala sc sbt").slashes(),
    language("groovy", "Groovy", "groovy gradle gvy =Jenkinsfile").slashes(),
    language("dart", "Dart", "dart").slashes().pairs(BACKTICKS),
    language("zig", "Zig", "zig zon").line("//").pairs(CODE_QUOTES),
    language(
        "ruby",
        "Ruby",
        "rb rbx rjs gemspec pp rake ru =Gemfile =Rakefile =Podfile =Fastfile =Brewfile =Vagrantfile =Guardfile",
    )
    .line("#")
    .indents(ruby_block),
    language("php", "PHP", "php php4 php5 phtml ctp").slashes().pairs(CODE_QUOTES),
    language("perl", "Perl", "pl pm").line("#").pairs(SHELL),
    language("lua", "Lua", "lua")
        .line("--")
        .block(Some(("--[[", "]]")))
        .indents(lua_block),
    language(
        "shell",
        "Bourne Again Shell (bash)",
        "sh bash zsh ash bashrc zshrc zshenv zprofile bash_profile profile envrc =PKGBUILD",
    )
    .line("#")
    .pairs(SHELL)
    .indents(shell_block),
    language("fish", "Fish", "fish").line("#"),
    language("bat", "Batch File", "bat cmd").line("REM").pairs(DOUBLE_QUOTE),
    language("powershell", "", "ps1 psm1 psd1")
        .line("#")
        .block(Some(("<#", "#>")))
        .pairs(CODE_QUOTES)
        .plain(),
    language("yaml", "YAML", "yaml yml =.clang-format =.clangd")
        .line("#")
        .indents(yaml_block)
        .off_side(),
    language("toml", "TOML", "toml =Cargo.lock =Pipfile =poetry.lock =uv.lock =pdm.lock").line("#"),
    language(
        "ini",
        "INI",
        "ini cfg inf desktop editorconfig pylintrc =.hgrc npmrc",
    )
    .line("#"),
    language("properties", "Java Properties", "properties").line("#"),
    language("gitconfig", "Git Config", "gitconfig gitmodules").line("#"),
    language("gitignore", "Git Ignore", "gitignore dockerignore npmignore prettierignore eslintignore")
        .line("#")
        .pairs(ONLY_BRACKETS),
    language("gitattributes", "Git Attributes", "gitattributes").line("#").pairs(ONLY_BRACKETS),
    language(
        "dotenv",
        "DotENV",
        "env =.env.local =.env.example =.env.sample =.env.template =.env.test =.env.development =.env.production =.env.staging",
    )
    .line("#"),
    language("dockerfile", "Dockerfile", "dockerfile =Dockerfile =Containerfile").line("#"),
    language("makefile", "Makefile", "mk mak make =Makefile =makefile =GNUmakefile =Makefile.am")
        .line("#"),
    language("cmake", "CMake", "cmake =CMakeLists.txt").line("#"),
    language("ninja", "Ninja", "ninja").line("#"),
    language("nix", "Nix", "nix").line("#").block(C_BLOCK).pairs(DOUBLE_QUOTE),
    language("hcl", "Terraform", "tf tfvars hcl").line("#").block(C_BLOCK).pairs(DOUBLE_QUOTE),
    language("html", "HTML", "html htm shtml xhtml mdoc jshtm hbs handlebars liquid cshtml")
        .block(HTML_BLOCK)
        .indents(markup_block),
    language("jsp", "Java Server Page (JSP)", "jsp").block(HTML_BLOCK).indents(markup_block),
    language("asp", "HTML (ASP)", "asp aspx").block(HTML_BLOCK).indents(markup_block),
    language("twig", "HTML (Twig)", "twig").block(Some(("{#", "#}"))).indents(markup_block),
    language("jinja", "Jinja2", "j2 jinja jinja2").block(Some(("{#", "#}"))),
    language("erb", "HTML (Rails)", "erb rhtml").block(HTML_BLOCK).indents(markup_block),
    language("vue", "Vue Component", "vue").block(HTML_BLOCK).indents(markup_block),
    language("svelte", "Svelte", "svelte").block(HTML_BLOCK).indents(markup_block),
    language(
        "xml",
        "XML",
        "xml xsd dtd ascx csproj fsproj vbproj config props targets wxi wxl wxs xaml svg opf xslt xsl plist storyboard xib entitlements rss",
    )
    .block(HTML_BLOCK)
    .pairs(MARKUP)
    .indents(markup_block),
    language("css", "CSS", "css").block(C_BLOCK).pairs(STYLE),
    language("scss", "SCSS", "scss").slashes().pairs(STYLE),
    language("sass", "Sass", "sass").line("//").pairs(STYLE),
    language("less", "Less", "less").slashes().pairs(STYLE),
    language("stylus", "Stylus", "styl stylus").slashes().pairs(STYLE),
    language("sql", "SQL", "sql ddl dml").line("--").block(C_BLOCK),
    language("graphql", "GraphQL", "graphql gql graphqls")
        .line("#")
        .pairs(DOUBLE_QUOTE)
        .off_side(),
    language("proto", "Protocol Buffer", "proto").slashes().pairs(CODE_QUOTES),
    language("solidity", "Solidity", "sol").slashes().pairs(DOUBLE_QUOTE),
    language("clojure", "Clojure", "clj cljs cljc edn").line(";;").pairs(DOUBLE_QUOTE),
    language("scheme", "Lisp", "scm ss sch lisp cl el lsp")
        .line(";")
        .block(Some(("#|", "|#")))
        .pairs(DOUBLE_QUOTE),
    language("racket", "Racket", "rkt")
        .line(";")
        .block(Some(("#|", "|#")))
        .pairs(DOUBLE_QUOTE),
    language("coffeescript", "CoffeeScript", "coffee cson")
        .line("#")
        .block(Some(("###", "###"))),
    language("elixir", "Elixir", "ex exs").line("#").pairs(CODE_QUOTES).indents(elixir_block),
    language("erlang", "Erlang", "erl hrl").line("%"),
    language("haskell", "Haskell", "hs").line("--").block(Some(("{-", "-}"))).pairs(DOUBLE_QUOTE),
    language("ocaml", "OCaml", "ml mli").block(Some(("(*", "*)"))).pairs(DOUBLE_QUOTE),
    language("fsharp", "F#", "fs fsi fsx fsscript")
        .line("//")
        .block(Some(("(*", "*)")))
        .pairs(DOUBLE_QUOTE),
    language("elm", "Elm", "elm").line("--").block(Some(("{-", "-}"))).pairs(DOUBLE_QUOTE),
    language("purescript", "PureScript", "purs")
        .line("--")
        .block(Some(("{-", "-}")))
        .pairs(DOUBLE_QUOTE),
    language("julia", "Julia", "jl").line("#"),
    language("r", "R", "r rhistory rmd rprofile rt").line("#").pairs(DOUBLE_QUOTE),
    language("matlab", "MATLAB", "matlab").line("%"),
    language("nim", "Nim", "nim nims nimble").line("#"),
    language("crystal", "Crystal", "cr").line("#").indents(ruby_block),
    language("d", "D", "d di").slashes(),
    language("pascal", "Pascal", "pas p dpr").line("//").block(Some(("{", "}"))),
    language("fortran", "Fortran (Modern)", "f90 f95 f03 f08").line("!"),
    language("ada", "Ada", "adb ads gpr").line("--").pairs(DOUBLE_QUOTE),
    language("asm", "Assembly (x86_64)", "asm nasm yasm s").line(";"),
    language("systemverilog", "SystemVerilog", "sv svh").slashes().pairs(CODE_QUOTES),
    language("verilog", "Verilog", "v vh").slashes().pairs(CODE_QUOTES),
    language("wgsl", "WGSL", "wgsl").slashes().pairs(ONLY_BRACKETS),
    language("glsl", "GLSL", "glsl vert frag geom comp vsh fsh").slashes(),
    language("tcl", "Tcl", "tcl").line("#"),
    language("awk", "AWK", "awk").line("#"),
    language("viml", "VimL", "vim vimrc").line("\"").pairs(ONLY_BRACKETS),
    language("restructuredtext", "reStructuredText", "rst rest").pairs(MARKDOWN),
    language("asciidoc", "AsciiDoc (Asciidoctor)", "adoc asciidoc").line("//").pairs(MARKDOWN),
    language("org", "orgmode", "org").line("#").pairs(MARKDOWN),
    language("latex", "LaTeX", "tex ltx").line("%").pairs(ONLY_BRACKETS),
    language("bibtex", "BibTeX", "bib").line("%").pairs(ONLY_BRACKETS),
    language("diff", "Diff", "diff patch").pairs(ONLY_BRACKETS),
    language("jsonnet", "jsonnet", "jsonnet libsonnet").slashes(),
    language("puppet", "Puppet", "epp").line("#"),
    language("rego", "Rego", "rego").line("#"),
    language("qml", "QML", "qml").slashes(),
    language("nginx", "nginx", "conf =nginx.conf").line("#"),
    language("apache", "Apache Conf", "htaccess").line("#"),
    language("ssh", "SSH Config", "=ssh_config").line("#"),
    language("http", "HTTP Request and Response", "http").line("#"),
    language("log", "log", "log").pairs(ONLY_BRACKETS),
    language("csv", "Comma Separated Values", "csv tsv").pairs(ONLY_BRACKETS),
    language("applescript", "AppleScript", "applescript").line("--").block(Some(("(*", "*)"))),
    // Monaco colors these; no bundled grammar does. Their editing rules stay.
    language("vb", "", "vb").line("'").pairs(DOUBLE_QUOTE).plain(),
    language("bicep", "", "bicep").slashes().plain(),
    language("pug", "", "pug jade").line("//").off_side().plain(),
    language("apex", "", "cls").slashes().plain(),
    language("typespec", "", "tsp").slashes().pairs(DOUBLE_QUOTE).plain(),
    language("cypher", "", "cypher cyp").slashes().plain(),
    language("sparql", "", "rq").line("#").plain(),
    language("azcli", "", "azcli").line("#").plain(),
    language("qsharp", "", "qs").line("//").pairs(DOUBLE_QUOTE).plain(),
    language("abap", "", "abap").line("*").pairs(ONLY_BRACKETS).plain(),
];

/// The language of a file named `name` (a path's last part).
pub(super) fn detect(name: &str) -> &'static Language {
    let lower = name.to_lowercase();
    let named = |language: &&Language| {
        language
            .files
            .split(' ')
            .any(|file| file.strip_prefix('=') == Some(name))
    };
    // Longest ending first, so that `.env.local` style names need no entry
    // per language. Legacy asks for a dot: a bare `rs` is no Rust file.
    let extension = lower.rsplit_once('.').map(|(_, extension)| extension);
    LANGUAGES
        .iter()
        .find(named)
        .or_else(|| {
            let extension = extension?;
            LANGUAGES
                .iter()
                .find(|language| language.files.split(' ').any(|file| file == extension))
        })
        .unwrap_or(&PLAIN_TEXT)
}

pub(super) fn by_id(id: &str) -> &'static Language {
    LANGUAGES
        .iter()
        .find(|language| language.id == id)
        .unwrap_or(&PLAIN_TEXT)
}

/// Gives the text component every language's editing rules.
pub(super) fn install(cx: &mut App) {
    for language in LANGUAGES.iter().chain([&PLAIN_TEXT]) {
        set_language_config(language.id, language.config(), cx);
    }
}

impl Language {
    fn config(&self) -> LanguageConfig {
        let pairs = self.pairs.iter().map(|(open, close, string, comment)| {
            AutoClosingPair::new(*open, *close).not_in(
                [
                    string.then_some(SyntaxContext::String),
                    comment.then_some(SyntaxContext::Comment),
                ]
                .into_iter()
                .flatten(),
            )
        });
        LanguageConfig::default()
            .brackets(
                BRACKETS
                    .iter()
                    .map(|(open, close)| BracketPair::new(open.to_string(), close.to_string())),
            )
            .auto_closing_pairs(pairs)
            .auto_close_before(";:.,=}])> \n\t")
    }

    /// The text that closes `open`, unless it is typed in a string or comment
    /// where the language leaves it alone.
    pub fn closing(&self, open: char, context: SyntaxContext) -> Option<&'static str> {
        self.pairs
            .iter()
            .find(|(candidate, ..)| candidate.chars().eq([open]))
            .filter(|(_, _, string, comment)| match context {
                SyntaxContext::Code => true,
                SyntaxContext::String => !string,
                SyntaxContext::Comment => !comment,
            })
            .map(|(_, close, ..)| *close)
    }

    /// What typing `open` over a selection puts behind it.
    pub fn surrounding(&self, open: char) -> Option<char> {
        let loose = self.id == PLAIN_TEXT.id
            || self
                .pairs
                .iter()
                .any(|(open, ..)| *open == "`" || *open == "<");
        match open {
            '{' => Some('}'),
            '[' => Some(']'),
            '(' => Some(')'),
            '"' | '\'' => Some(open),
            '`' if loose => Some('`'),
            '<' if loose => Some('>'),
            _ => None,
        }
    }

    /// Whether the line after `line` starts one step deeper. Monaco does so
    /// after an open bracket in every language, also in plain text.
    pub fn opens_block(&self, line: &str) -> bool {
        line.trim_end().ends_with(['{', '[', '('])
            || self.indent_after.is_some_and(|opens| opens(line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_get_the_language_monaco_gives_them() {
        for (name, id) in [
            ("main.rs", "rust"),
            ("App.tsx", "typescriptreact"),
            ("a.b.ts", "typescript"),
            ("INDEX.HTML", "html"),
            ("tsconfig.json", "json"),
            (".zshrc", "shell"),
            ("Dockerfile", "dockerfile"),
            ("web.dockerfile", "dockerfile"),
            ("Makefile", "makefile"),
            ("Cargo.lock", "toml"),
            (".gitignore", "gitignore"),
            ("CMakeLists.txt", "cmake"),
            ("notes.txt", "plaintext"),
            ("rs", "plaintext"),
            ("LICENSE", "plaintext"),
            ("grüße.PY", "python"),
            ("setup.ps1", "powershell"),
            ("archive.unknown", "plaintext"),
        ] {
            assert_eq!(detect(name).id, id, "{name}");
        }
    }

    #[test]
    fn no_file_or_id_is_claimed_twice_and_every_grammar_exists() {
        let mut ids = std::collections::HashSet::new();
        let mut files = std::collections::HashMap::new();
        for language in LANGUAGES {
            assert!(ids.insert(language.id), "{}", language.id);
            for file in language.files.split(' ') {
                assert!(!file.is_empty(), "{}", language.id);
                if let Some(other) = files.insert(file, language.id) {
                    panic!("{file} belongs to {other} and {}", language.id);
                }
            }
            let _ = language.config();
        }
    }

    #[test]
    fn enter_indents_after_the_blocks_of_a_language() {
        let opens = |id: &str, line: &str| by_id(id).opens_block(line);
        assert!(opens("python", "    if größe > 1:"));
        assert!(!opens("python", "x = {1: 2}"));
        assert!(!opens("python", "print('a:')"));
        assert!(opens("python", "call("));
        assert!(opens("yaml", "jobs:"));
        assert!(!opens("yaml", "name: x"));
        assert!(opens("ruby", "items.each do |item|"));
        assert!(opens("ruby", "  def name"));
        assert!(!opens("ruby", "end"));
        assert!(opens("html", "<div class=\"a\">"));
        assert!(!opens("html", "<img src=\"a\" />"));
        assert!(!opens("html", "<b>done</b>"));
        assert!(!opens("html", "<br>"));
        assert!(opens("shell", "if true; then"));
        assert!(opens("lua", "local f = function(a, b)"));
    }
}
