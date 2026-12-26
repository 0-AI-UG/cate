//! `cate panel list|set|current|clear|create|title|close`: arguments and output as
//! Electron's `cate` has them.
use crate::{Input, api};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};

const PANEL: &str = "panel-word";
const TITLE: &str = "title";
const DISCARD: &str = "discard";
const TYPE: &str = "type";
const URL: &str = "url";
const FILE: &str = "file";

pub fn arguments(command: Command, arguments: api::ApiArguments) -> Command {
    let flag = Arg::new(api::TARGET_ARG)
        .long(api::TARGET_ARG)
        .value_name("PANEL");
    match arguments {
        api::ApiArguments::PanelSet | api::ApiArguments::PanelClose => {
            let help = "Panel id or unique prefix, from cate panel list";
            let command = command
                .arg(Arg::new(PANEL).value_name("PANEL").help(help))
                .arg(flag.help(help))
                .group(
                    ArgGroup::new("panel-choice")
                        .args([PANEL, api::TARGET_ARG])
                        .required(true),
                );
            if arguments == api::ApiArguments::PanelSet {
                return command;
            }
            command.arg(
                Arg::new(DISCARD)
                    .long(DISCARD)
                    .action(ArgAction::SetTrue)
                    .help("Discard unsaved changes instead of failing with dirty"),
            )
        }
        api::ApiArguments::PanelCreate => {
            let types: Vec<_> = api::PANEL_TYPES.iter().map(|(name, _)| *name).collect();
            command
                .arg(
                    Arg::new(TYPE)
                        .value_name("TYPE")
                        .required(true)
                        .help(format!("The panel type: {}", types.join(", "))),
                )
                .arg(
                    Arg::new(URL)
                        .value_name("URL")
                        .help("Browser panels: the page to open"),
                )
                .arg(
                    Arg::new(FILE)
                        .long(FILE)
                        .visible_alias("path")
                        .value_name("PATH")
                        .help("Editor panels: the file to open"),
                )
        }
        api::ApiArguments::PanelTitle => command
            .arg(
                Arg::new(TITLE)
                    .value_name("TITLE")
                    .num_args(1..)
                    .required(true)
                    .help("The new title"),
            )
            .arg(
                flag.visible_alias("id")
                    .help("Panel to rename (default: the calling panel)"),
            ),
        _ => command,
    }
}

/// `None` for a selector, title, address or file no runtime takes.
pub fn input(args: &ArgMatches, arguments: api::ApiArguments) -> Option<Input> {
    let flag = || args.get_one::<String>(api::TARGET_ARG).cloned();
    let chosen = || {
        flag()
            .or_else(|| args.get_one::<String>(PANEL).cloned())
            .filter(|panel| api::valid_selector(panel))
    };
    Some(match arguments {
        api::ApiArguments::PanelSet => Input::PanelSelect(Some(chosen()?)),
        api::ApiArguments::PanelClose => Input::PanelClose(api::PanelCloseRequest {
            target: chosen()?,
            discard: args.get_flag(DISCARD),
        }),
        api::ApiArguments::PanelCreate => {
            let request = api::PanelCreateRequest {
                kind: args.get_one::<String>(TYPE)?.clone(),
                url: match args.get_one::<String>(URL) {
                    Some(url) => Some(api::browser_address(url)?),
                    None => None,
                },
                file: match args.get_one::<String>(FILE) {
                    Some(file) => Some(crate::editor_request(file, None, None)?.path),
                    None => None,
                },
            };
            Input::PanelCreate(request.valid().then_some(request)?)
        }
        api::ApiArguments::PanelTitle => {
            let words: Vec<_> = args
                .get_many::<String>(TITLE)?
                .map(String::as_str)
                .collect();
            let request = api::PanelTitleRequest {
                target: flag(),
                title: words.join(" "),
            };
            Input::PanelTitle(request.valid().then_some(request)?)
        }
        _ => Input::PanelSelect(None),
    })
}

pub fn json(row: &api::PanelRow) -> serde_json::Value {
    let mut value = serde_json::json!({
        "panelId": row.id,
        "type": api::panel_type(row.kind),
        "title": row.title,
        "focused": row.focused,
    });
    if let Some(worktree) = &row.worktree {
        value["worktreeId"] = serde_json::json!(worktree);
    }
    if let Some(file) = &row.file {
        value["filePath"] = file.as_str().into();
    }
    if let Some(url) = &row.url {
        value["url"] = url.as_str().into();
    }
    value
}

/// Ids are whole: they begin with the panel type, so their first letters tell
/// nothing apart.
pub fn table(rows: &[api::PanelRow]) -> String {
    if rows.is_empty() {
        return "(no panels)".into();
    }
    let cells = rows.iter().map(|row| {
        let shown = row.file.as_deref().or(row.url.as_deref());
        [
            if row.focused { "*" } else { "" }.to_owned(),
            row.id.as_str().to_owned(),
            api::panel_type(row.kind).to_owned(),
            shown.unwrap_or(&row.title).to_owned(),
        ]
    });
    columns(["", "ID", "TYPE", "TITLE"], cells)
}

/// Rows under a header, each column padded to its widest cell.
pub fn columns<const N: usize>(
    header: [&str; N],
    rows: impl Iterator<Item = [String; N]>,
) -> String {
    let printed = |row: [String; N]| row.map(|cell| cell.replace(char::is_control, " "));
    let mut cells = vec![header.map(str::to_owned)];
    cells.extend(rows.map(printed));
    let width = |column: usize| {
        cells
            .iter()
            .map(|line| line[column].chars().count())
            .max()
            .unwrap_or_default()
    };
    let widths: [usize; N] = std::array::from_fn(width);
    let lines: Vec<_> = cells
        .iter()
        .map(|line| {
            let padded: Vec<_> = line
                .iter()
                .zip(widths)
                .map(|(cell, width)| format!("{cell:<width$}"))
                .collect();
            padded.join("  ").trim_end().to_owned()
        })
        .collect();
    lines.join("\n")
}
