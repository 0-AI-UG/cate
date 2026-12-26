//! `cate canvas note add|list|edit|remove`, `skill add|list|remove` and `area
//! list`: arguments and output as Electron's `cate` has them.
use crate::{Input, api, panel::columns};
use clap::{Arg, ArgMatches, Command};

const NOTE: &str = "id";
const TEXT: &str = "text";
const NAME: &str = "name";

pub fn arguments(command: Command, arguments: api::ApiArguments) -> Command {
    let id = Arg::new(NOTE)
        .value_name("ID")
        .required(true)
        .help("Note id or unique prefix, from cate canvas note list");
    let text = Arg::new(TEXT)
        .value_name("TEXT")
        .num_args(1..)
        .required(true)
        .trailing_var_arg(true);
    match arguments {
        api::ApiArguments::NoteAdd => command.arg(text.help("The note")),
        api::ApiArguments::NoteEdit => command.arg(id).arg(text.help("The new text")),
        api::ApiArguments::NoteRemove => command.arg(id),
        api::ApiArguments::CanvasSkillAdd => command.arg(
            Arg::new(NAME)
                .value_name("NAME")
                .required(true)
                .help("A skill in .cate/skills"),
        ),
        api::ApiArguments::CanvasSkillRemove => {
            command.arg(id.help("Skill id or unique prefix, from cate canvas skill list"))
        }
        _ => command,
    }
}

/// `None` for an id or text no runtime takes.
pub fn input(args: &ArgMatches, arguments: api::ApiArguments) -> Option<Input> {
    let note = || args.get_one::<String>(NOTE).cloned();
    let text = || {
        let words = args.get_many::<String>(TEXT)?;
        Some(words.map(String::as_str).collect::<Vec<_>>().join(" "))
    };
    Some(match arguments {
        api::ApiArguments::NoteAdd => {
            let request = api::NoteAddRequest { text: text()? };
            Input::NoteAdd(request.valid().then_some(request)?)
        }
        api::ApiArguments::NoteEdit => {
            let request = api::NoteEditRequest {
                note: note()?,
                text: text()?,
            };
            Input::NoteEdit(request.valid().then_some(request)?)
        }
        api::ApiArguments::NoteRemove => {
            let request = api::NoteRemoveRequest { note: note()? };
            Input::NoteRemove(request.valid().then_some(request)?)
        }
        api::ApiArguments::CanvasSkillAdd => {
            let name = args.get_one::<String>(NAME)?.clone();
            let request = api::CanvasSkillAddRequest { name };
            Input::CanvasSkillAdd(request.valid().then_some(request)?)
        }
        api::ApiArguments::CanvasSkillRemove => {
            let request = api::CanvasSkillRemoveRequest { skill: note()? };
            Input::CanvasSkillRemove(request.valid().then_some(request)?)
        }
        api::ApiArguments::CanvasSkillList => Input::CanvasSkillList,
        api::ApiArguments::AreaList => Input::AreaList,
        _ => Input::NoteList,
    })
}

pub fn note_json(row: &api::NoteRow) -> serde_json::Value {
    let mut value = serde_json::json!({ "noteId": row.id, "text": row.text });
    if let Some(author) = &row.author {
        value["author"] = author.as_str().into();
    }
    if let Some(area) = &row.area {
        value["area"] = area.as_str().into();
    }
    value
}

pub fn skill_json(row: &api::CanvasSkillRow) -> serde_json::Value {
    let mut value = serde_json::json!({ "skillId": row.id, "names": row.names });
    if let Some(area) = &row.area {
        value["area"] = area.as_str().into();
    }
    value
}

pub fn area_json(row: &api::AreaRow) -> serde_json::Value {
    let mut value = serde_json::json!({ "areaId": row.id, "title": row.title, "here": row.here });
    if let Some(worktree) = &row.worktree {
        value["worktreeId"] = serde_json::json!(worktree);
    }
    value
}

/// The start of an id: the kind of thing and enough to tell it from the others.
fn short(id: &str) -> String {
    let kind = id.find('-').map_or(0, |dash| dash + 1);
    id.chars().take(kind.min("skill-".len()) + 8).collect()
}

pub fn note_table(rows: &[api::NoteRow]) -> String {
    if rows.is_empty() {
        return "(no notes)".into();
    }
    let cells = rows.iter().map(|row| {
        [
            short(row.id.as_str()),
            row.area.clone().unwrap_or_default(),
            row.author.clone().unwrap_or_default(),
            row.text.lines().next().unwrap_or_default().to_owned(),
        ]
    });
    columns(["ID", "AREA", "AUTHOR", "TEXT"], cells)
}

pub fn skill_table(rows: &[api::CanvasSkillRow]) -> String {
    if rows.is_empty() {
        return "(no skills on the canvas)".into();
    }
    let cells = rows.iter().map(|row| {
        [
            short(row.id.as_str()),
            row.area.clone().unwrap_or_default(),
            row.names.join(", "),
        ]
    });
    columns(["ID", "AREA", "SKILLS"], cells)
}

pub fn area_table(rows: &[api::AreaRow]) -> String {
    if rows.is_empty() {
        return "(no areas)".into();
    }
    let cells = rows.iter().map(|row| {
        let worktree = row.worktree.as_ref().map(|id| id.as_str().to_owned());
        [
            if row.here { "*" } else { "" }.to_owned(),
            short(row.id.as_str()),
            worktree.unwrap_or_default(),
            row.title.clone(),
        ]
    });
    columns(["", "ID", "WORKTREE", "TITLE"], cells)
}
