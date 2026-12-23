//! `cate panel list|set|current|clear|title|close`: arguments and output as
//! Electron's `cate` has them.
use crate::{Input, api};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};

const PANEL: &str = "panel-word";
const TITLE: &str = "title";
const DISCARD: &str = "discard";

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

/// `None` for a selector or title no runtime takes.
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

/// Rows under a header, each column padded to its widest cell. Ids are whole:
/// they begin with the panel type, so their first letters tell nothing apart.
pub fn table(rows: &[api::PanelRow]) -> String {
    if rows.is_empty() {
        return "(no panels)".into();
    }
    let printed = |text: &str| text.replace(char::is_control, " ");
    let mut cells = vec![["", "ID", "TYPE", "TITLE"].map(str::to_owned)];
    cells.extend(rows.iter().map(|row| {
        let shown = row.file.as_deref().or(row.url.as_deref());
        [
            if row.focused { "*" } else { "" }.to_owned(),
            row.id.as_str().to_owned(),
            api::panel_type(row.kind).to_owned(),
            printed(shown.unwrap_or(&row.title)),
        ]
    }));
    let width = |column: usize| {
        cells
            .iter()
            .map(|line| line[column].chars().count())
            .max()
            .unwrap_or_default()
    };
    let widths = [width(0), width(1), width(2), width(3)];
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
