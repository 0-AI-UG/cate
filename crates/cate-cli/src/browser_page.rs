//! `cate browser click|snapshot|find|fill|attr|wait|select-text|screenshot`:
//! arguments, the page actions they send and how their results print.
use cate_protocol::{
    browser_data_rpc::{
        MAX_PAGE_WAIT_MS, PageAction, PageElementState, PageImageFormat, PageLocator, PagePoint,
        PageResult, PageTarget, PageWait,
    },
    external_api::{self as api, ApiArguments},
};
use clap::{Arg, ArgAction, ArgMatches, Command};

const ROLE: &str = "role";
const NAME: &str = "name";
const EXACT: &str = "exact";
const VALUES: &str = "values";
const ELEMENT: &str = "element";
const TEXT: &str = "text";
const STATE: &str = "state";
const TIMEOUT: &str = "timeout";
const OBSERVATION: &str = "observation-id";
const SCREENSHOT: &str = "screenshot";
const PREFIX: &str = "prefix";
const SUFFIX: &str = "suffix";
const DEFAULT_WAIT_MS: u32 = 5000;

fn locator_args(command: Command) -> Command {
    command
        .arg(
            Arg::new(ROLE)
                .long(ROLE)
                .value_name("ROLE")
                .help("Role as a snapshot prints it (button, link, textbox)"),
        )
        .arg(
            Arg::new(NAME)
                .long(NAME)
                .value_name("NAME")
                .help("Accessible name, matched as contained text in any case"),
        )
        .arg(
            Arg::new(EXACT)
                .long(EXACT)
                .action(ArgAction::SetTrue)
                .help("Match the whole name, same case"),
        )
}

pub fn arguments(command: Command, arguments: ApiArguments) -> Command {
    let command = command.arg(
        Arg::new(api::TARGET_ARG)
            .long(api::TARGET_ARG)
            .value_name("ID_OR_PREFIX")
            .help("Browser panel ID or unique prefix"),
    );
    match arguments {
        ApiArguments::BrowserClick => locator_args(command).arg(
            Arg::new(VALUES)
                .num_args(1..=2)
                .value_name("ID_OR_POINT")
                .help("Element id, [X,Y], or X Y in viewport pixels"),
        ),
        ApiArguments::BrowserSnapshot => command
            .arg(
                Arg::new(ELEMENT)
                    .value_name("ID")
                    .value_parser(clap::value_parser!(u32).range(1..))
                    .help("Print only this element and what is inside it"),
            )
            .arg(
                Arg::new(OBSERVATION)
                    .long(OBSERVATION)
                    .value_name("ID")
                    .help("Also print what changed since this earlier observation"),
            )
            .arg(
                Arg::new(SCREENSHOT)
                    .long(SCREENSHOT)
                    .action(ArgAction::SetTrue)
                    .help("Also save a screenshot"),
            ),
        ApiArguments::BrowserFind => locator_args(command),
        ApiArguments::BrowserFill => locator_args(command).arg(
            Arg::new(VALUES)
                .num_args(1..=2)
                .required(true)
                .value_name("ID TEXT")
                .help("Element id and text, or only the text with --role/--name"),
        ),
        ApiArguments::BrowserAttribute => locator_args(command).arg(
            Arg::new(VALUES)
                .num_args(1..=2)
                .required(true)
                .value_name("ID NAME")
                .help("Element id and attribute name (href, src, value)"),
        ),
        ApiArguments::BrowserWait => locator_args(command)
            .arg(
                Arg::new(TEXT)
                    .long(TEXT)
                    .value_name("TEXT")
                    .help("Wait until the page shows this text"),
            )
            .arg(
                Arg::new(ELEMENT)
                    .long(ELEMENT)
                    .value_name("ID")
                    .value_parser(clap::value_parser!(u32).range(1..))
                    .help("Wait for this element to reach --state"),
            )
            .arg(
                Arg::new(STATE)
                    .long(STATE)
                    .value_parser([
                        "visible",
                        "hidden",
                        "enabled",
                        "disabled",
                        "checked",
                        "unchecked",
                    ])
                    .help("State the element must reach (default visible)"),
            )
            .arg(
                Arg::new(TIMEOUT)
                    .long(TIMEOUT)
                    .value_name("MS")
                    .value_parser(clap::value_parser!(u32).range(1..=i64::from(MAX_PAGE_WAIT_MS)))
                    .help("How long to wait (default 5000)"),
            ),
        ApiArguments::BrowserSelectText => command
            .arg(
                Arg::new(VALUES)
                    .num_args(2)
                    .required(true)
                    .value_name("ID TEXT")
                    .help("Element id and the exact text to select"),
            )
            .arg(
                Arg::new(PREFIX)
                    .long(PREFIX)
                    .value_name("TEXT")
                    .help("Text directly before the selection"),
            )
            .arg(
                Arg::new(SUFFIX)
                    .long(SUFFIX)
                    .value_name("TEXT")
                    .help("Text directly after the selection"),
            ),
        _ => command,
    }
}

fn locator(args: &ArgMatches) -> Option<PageLocator> {
    let text = |id| args.try_get_one::<String>(id).ok().flatten().cloned();
    let (role, name) = (text(ROLE), text(NAME));
    (role.is_some() || name.is_some()).then(|| PageLocator {
        role,
        name,
        exact: args.try_get_one::<bool>(EXACT).ok().flatten() == Some(&true),
    })
}

fn element(value: &str) -> Result<u32, String> {
    value
        .parse::<u32>()
        .ok()
        .filter(|id| *id != 0)
        .ok_or_else(|| format!("{value} is not an element id from a snapshot"))
}

/// `[X,Y]` as a viewport point.
fn point(value: &str) -> Option<PagePoint> {
    let inner = value.trim().strip_prefix('[')?.strip_suffix(']')?;
    let (x, y) = inner.split_once(',')?;
    Some(PagePoint {
        x: x.trim().parse().ok()?,
        y: y.trim().parse().ok()?,
    })
}

/// An element by id (first of two values) or by locator (one value).
fn target(args: &ArgMatches, values: &[String]) -> Result<(PageTarget, String), String> {
    match (values, locator(args)) {
        ([id, value], None) => Ok((PageTarget::Element { id: element(id)? }, value.clone())),
        ([value], Some(locator)) => Ok((PageTarget::Locator { locator }, value.clone())),
        _ => Err("give an element id, or --role/--name, before the value".into()),
    }
}

/// The page actions a command sends, in order.
pub fn actions(args: &ArgMatches, arguments: ApiArguments) -> Result<Vec<PageAction>, String> {
    let values: Vec<String> = args
        .try_get_many::<String>(VALUES)
        .ok()
        .flatten()
        .map(|values| values.cloned().collect())
        .unwrap_or_default();
    let action = match arguments {
        ApiArguments::BrowserClick => match (values.as_slice(), locator(args)) {
            ([], Some(locator)) => PageAction::ClickElement {
                target: PageTarget::Locator { locator },
            },
            ([x, y], None) => PageAction::Click {
                at: PagePoint {
                    x: x.parse().map_err(|_| format!("invalid viewport X {x}"))?,
                    y: y.parse().map_err(|_| format!("invalid viewport Y {y}"))?,
                },
            },
            ([value], None) => match point(value) {
                Some(at) => PageAction::Click { at },
                None => PageAction::ClickElement {
                    target: PageTarget::Element {
                        id: element(value)?,
                    },
                },
            },
            _ => return Err("give an element id, [X,Y], X Y, or --role/--name".into()),
        },
        ApiArguments::BrowserSnapshot => {
            let snapshot = PageAction::Snapshot {
                element: args.get_one::<u32>(ELEMENT).copied(),
                baseline: args.get_one::<String>(OBSERVATION).cloned(),
            };
            return Ok(if args.get_flag(SCREENSHOT) {
                vec![snapshot, PageAction::Screenshot]
            } else {
                vec![snapshot]
            });
        }
        ApiArguments::BrowserFind => PageAction::Find {
            locator: locator(args).ok_or("give --role, --name or both")?,
        },
        ApiArguments::BrowserFill => {
            let (target, text) = target(args, &values)?;
            PageAction::Fill { target, text }
        }
        ApiArguments::BrowserAttribute => {
            let (target, name) = target(args, &values)?;
            PageAction::Attribute { target, name }
        }
        ApiArguments::BrowserWait => {
            let state = match args.get_one::<String>(STATE).map(String::as_str) {
                None | Some("visible") => PageElementState::Visible,
                Some("hidden") => PageElementState::Hidden,
                Some("enabled") => PageElementState::Enabled,
                Some("disabled") => PageElementState::Disabled,
                Some("checked") => PageElementState::Checked,
                _ => PageElementState::Unchecked,
            };
            let element = args.get_one::<u32>(ELEMENT).copied();
            let condition = match (args.get_one::<String>(TEXT), element, locator(args)) {
                (Some(text), None, None) => PageWait::Text { text: text.clone() },
                (None, Some(id), None) => PageWait::Element {
                    target: PageTarget::Element { id },
                    state,
                },
                (None, None, Some(locator)) => PageWait::Element {
                    target: PageTarget::Locator { locator },
                    state,
                },
                _ => return Err("give one of --text, --element or --role/--name".into()),
            };
            PageAction::Wait {
                condition,
                timeout_ms: args
                    .get_one::<u32>(TIMEOUT)
                    .copied()
                    .unwrap_or(DEFAULT_WAIT_MS),
            }
        }
        ApiArguments::BrowserSelectText => {
            let [id, text] = values.as_slice() else {
                return Err("give an element id and the text".into());
            };
            PageAction::SelectText {
                target: PageTarget::Element { id: element(id)? },
                text: text.clone(),
                prefix: args.get_one::<String>(PREFIX).cloned(),
                suffix: args.get_one::<String>(SUFFIX).cloned(),
            }
        }
        _ => PageAction::Screenshot,
    };
    Ok(vec![action])
}

/// Prints a returned text, or saves a returned image and prints its path.
pub fn print_result(panel: &str, tab: u64, result: &PageResult) -> Result<(), String> {
    match result {
        PageResult::Text { text } => {
            println!("{}", text.trim_end());
            Ok(())
        }
        PageResult::Image {
            format,
            width,
            height,
            ..
        } => {
            let bytes = result.image_bytes().ok_or("invalid screenshot encoding")?;
            let directory = std::env::temp_dir().join("cate-screenshots");
            std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis());
            let extension = match format {
                PageImageFormat::Png => "png",
                PageImageFormat::Jpeg => "jpg",
            };
            let path = directory.join(format!("{panel}-t{tab}-{stamp}.{extension}"));
            std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
            println!("screenshot {width}x{height} saved to {}", path.display());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_parse_as_bracketed_pairs() {
        assert_eq!(point("[400,300]"), Some(PagePoint { x: 400, y: 300 }));
        assert_eq!(point("[ 4 , 3 ]"), Some(PagePoint { x: 4, y: 3 }));
        assert_eq!(point("42"), None);
        assert_eq!(point("[1,2,3]"), None);
        assert!(element("0").is_err());
        assert_eq!(element("42"), Ok(42));
    }
}
