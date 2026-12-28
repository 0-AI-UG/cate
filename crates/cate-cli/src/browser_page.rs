//! `cate browser click|snapshot|find|fill|attr|wait|select-text|screenshot|
//! hover|check|select|drag|upload|dialog|console|network|viewport`:
//! arguments, the page actions they send and how their results print.
use cate_protocol::{
    browser_data_rpc::{
        MAX_PAGE_LOG_ENTRIES, MAX_PAGE_WAIT_MS, MAX_SCROLL_MILLIPAGES, PageAction, PageClick,
        PageClickButton, PageConsoleLevel, PageElementState, PageImageFormat, PageLocator,
        PagePoint, PagePress, PageResult, PageTarget, PageWait, ScrollDirection, SelectionCursor,
    },
    browser_password_rpc::Secret,
    external_api::{self as api, ApiArguments},
};
use clap::{Arg, ArgAction, ArgMatches, Command};

const DIRECTION: &str = "direction";
const BUTTON: &str = "button";
const COUNT: &str = "count";
const URL: &str = "url";
const KEY: &str = "key";
const PAGES: &str = "pages";
const SCROLLED: &str = "target";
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
const CURSOR: &str = "cursor";
const NO_CHECKED: &str = "no-checked";
const DROP: &str = "drop";
const TEXT_ANSWER: &str = "text";
const LEVEL: &str = "level";
const LIMIT: &str = "limit";
const CLEAR: &str = "clear";
const USER: &str = "user";
const PASSWORD: &str = "password";
const FAILED: &str = "failed";
const FILTER: &str = "filter";
const WIDTH: &str = "width";
const HEIGHT: &str = "height";
const DEFAULT_WAIT_MS: u32 = 5000;
const WAIT_FOR: &str = "give one of --text, --url, --element or --role/--name";
const DEFAULT_LOG_LIMIT: u16 = 100;
/// Longer text goes to a file and the output keeps its head (legacy
/// `SPILL_CHARS` and `SPILL_HEAD_CHARS`).
const SPILL_BYTES: usize = 12_000;
const SPILL_HEAD_BYTES: usize = 6_000;

fn log_args(command: Command) -> Command {
    command
        .arg(
            Arg::new(LIMIT)
                .long(LIMIT)
                .value_name("N")
                .value_parser(clap::value_parser!(u16).range(1..=i64::from(MAX_PAGE_LOG_ENTRIES)))
                .help("How many of the newest to print (default 100)"),
        )
        .arg(
            Arg::new(CLEAR)
                .long(CLEAR)
                .action(ArgAction::SetTrue)
                .help("Forget them after printing"),
        )
}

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
        ApiArguments::BrowserClick => locator_args(command)
            .arg(
                Arg::new(VALUES)
                    .num_args(1..=2)
                    .value_name("ID_OR_POINT")
                    .help("Element id, [X,Y], or X Y in viewport pixels"),
            )
            .arg(
                Arg::new(BUTTON)
                    .long(BUTTON)
                    .value_parser(["left", "right", "middle"])
                    .help("Mouse button (default left)"),
            )
            .arg(
                Arg::new(COUNT)
                    .long(COUNT)
                    .value_name("N")
                    .value_parser(clap::value_parser!(u8).range(1..=3))
                    .help("2 for a double click"),
            )
            .arg(
                Arg::new(TIMEOUT)
                    .long(TIMEOUT)
                    .value_name("MS")
                    .value_parser(clap::value_parser!(u32).range(..=i64::from(MAX_PAGE_WAIT_MS)))
                    .help("How long to wait for the element (default 5000)"),
            ),
        ApiArguments::BrowserLogin => locator_args(command)
            .arg(
                Arg::new(VALUES)
                    .value_name("ID")
                    .help("A field of the sign-in form (default: the one the page shows)"),
            )
            .arg(user_arg().help("Which saved login, when the site has several")),
        ApiArguments::BrowserSignup => locator_args(command)
            .arg(
                Arg::new(VALUES)
                    .value_name("ID")
                    .help("A field of the sign-up form (default: the one the page shows)"),
            )
            .arg(user_arg().required(true).help("The username to save"))
            .arg(
                Arg::new(PASSWORD)
                    .long(PASSWORD)
                    .value_name("PASSWORD")
                    .help("The password to use (default: a generated one)"),
            ),
        ApiArguments::BrowserDownload => command.arg(
            Arg::new(URL)
                .value_name("URL")
                .help("URL to download, relative to the page (default: the page itself)"),
        ),
        ApiArguments::BrowserResize => command
            .arg(
                Arg::new(WIDTH)
                    .required(true)
                    .value_name("WIDTH")
                    .value_parser(clap::value_parser!(u32))
                    .help("Panel width"),
            )
            .arg(
                Arg::new(HEIGHT)
                    .required(true)
                    .value_name("HEIGHT")
                    .value_parser(clap::value_parser!(u32))
                    .help("Panel height"),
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
                Arg::new(URL)
                    .long(URL)
                    .value_name("GLOB")
                    .help("Wait until the URL matches this glob (**/done)"),
            )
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
            )
            .arg(
                Arg::new(CURSOR)
                    .long(CURSOR)
                    .value_parser(["before", "after"])
                    .help("Put the cursor there instead of selecting the text"),
            ),
        ApiArguments::BrowserHover => locator_args(command).arg(
            Arg::new(VALUES)
                .num_args(1..=2)
                .value_name("ID_OR_POINT")
                .help("Element id, [X,Y], or X Y; or use --role/--name"),
        ),
        ApiArguments::BrowserCheck => locator_args(command)
            .arg(
                Arg::new(VALUES)
                    .num_args(1)
                    .value_name("ID_OR_POINT")
                    .help("Element id or [X,Y]; or use --role/--name"),
            )
            .arg(
                Arg::new(NO_CHECKED)
                    .long(NO_CHECKED)
                    .action(ArgAction::SetTrue)
                    .help("Uncheck instead"),
            ),
        ApiArguments::BrowserSelect => locator_args(command).arg(
            Arg::new(VALUES)
                .num_args(1..)
                .required(true)
                .value_name("VALUE")
                .help("Element id, then option labels or values (or a JSON array); with --role/--name only the options"),
        ),
        ApiArguments::BrowserPress => command.arg(
            Arg::new(KEY)
                .value_name("KEY")
                .required(true)
                .value_parser(|key: &str| key.parse::<PagePress>())
                .help("Key to press, with modifiers in front (Enter, a, Shift+Tab, Meta+a)"),
        ),
        ApiArguments::BrowserScroll => command
            .arg(
                Arg::new(DIRECTION)
                    .value_name("DIRECTION")
                    .required(true)
                    .value_parser(["up", "down", "left", "right"])
                    .help("Direction to scroll"),
            )
            .arg(
                Arg::new(SCROLLED)
                    .long(SCROLLED)
                    .value_name("ID")
                    .help("Element (or [X,Y]) to scroll; default: the viewport"),
            )
            .arg(
                Arg::new(PAGES)
                    .long(PAGES)
                    .value_name("N")
                    .default_value("1")
                    .value_parser(clap::value_parser!(f64))
                    .help("Viewports to scroll"),
            ),
        ApiArguments::BrowserDrag => command.arg(
            Arg::new(VALUES)
                .num_args(2)
                .required(true)
                .value_name("FROM TO")
                .help("Where to press and where to release, each [X,Y]"),
        ),
        ApiArguments::BrowserUpload => locator_args(command)
            .arg(
                Arg::new(VALUES)
                    .num_args(1..)
                    .required(true)
                    .value_name("FILE")
                    .help("Optionally the file input, its label or opener (id, [X,Y] or chooser), then workspace files"),
            )
            .arg(
                Arg::new(DROP)
                    .long(DROP)
                    .action(ArgAction::SetTrue)
                    .help("Drop the files on the element instead"),
            ),
        ApiArguments::BrowserDialog => command
            .arg(
                Arg::new(VALUES)
                    .required(true)
                    .value_name("ACTION")
                    .value_parser(["accept", "dismiss"])
                    .help("accept (OK) or dismiss (Cancel)"),
            )
            .arg(
                Arg::new(TEXT_ANSWER)
                    .long(TEXT_ANSWER)
                    .value_name("TEXT")
                    .help("The answer to a prompt (default: its default text)"),
            ),
        ApiArguments::BrowserConsole => log_args(command).arg(
            Arg::new(LEVEL)
                .long(LEVEL)
                .value_parser(["all", "error", "warning"])
                .help("Only errors, or errors and warnings (default all)"),
        ),
        ApiArguments::BrowserNetwork => log_args(command)
            .arg(
                Arg::new(FAILED)
                    .long(FAILED)
                    .action(ArgAction::SetTrue)
                    .help("Only failed requests and error statuses (4xx, 5xx)"),
            )
            .arg(
                Arg::new(FILTER)
                    .long(FILTER)
                    .value_name("TEXT")
                    .help("Only URLs containing this text"),
            ),
        ApiArguments::BrowserViewport => command
            .arg(
                Arg::new(VALUES)
                    .required(true)
                    .value_name("PRESET")
                    .value_parser(["compact", "mobile", "desktop", "custom"])
                    .help("compact follows the panel size; custom takes --width and --height"),
            )
            .arg(
                Arg::new(WIDTH)
                    .long(WIDTH)
                    .value_parser(clap::value_parser!(u16).range(1..))
                    .help("Viewport width in CSS pixels"),
            )
            .arg(
                Arg::new(HEIGHT)
                    .long(HEIGHT)
                    .value_parser(clap::value_parser!(u16).range(1..))
                    .help("Viewport height in CSS pixels"),
            ),
        _ => command,
    }
}

fn click(args: &ArgMatches) -> PageClick {
    let default = PageClick::default();
    PageClick {
        button: match args.get_one::<String>(BUTTON).map(String::as_str) {
            Some("right") => PageClickButton::Right,
            Some("middle") => PageClickButton::Middle,
            _ => default.button,
        },
        count: args.get_one::<u8>(COUNT).copied().unwrap_or(default.count),
        timeout_ms: args.get_one::<u32>(TIMEOUT).copied(),
    }
}

/// `cate browser resize`: the document edit it sends.
pub fn resize(args: &ArgMatches) -> Result<api::BrowserEditAction, String> {
    let side = |name| *args.get_one::<u32>(name).expect("required side");
    Ok(api::BrowserEditAction::Resize {
        width: side(WIDTH),
        height: side(HEIGHT),
    })
}

/// `cate browser viewport`: the document edit it sends.
pub fn viewport(args: &ArgMatches) -> Result<api::BrowserEditAction, String> {
    use cate_model::BrowserViewport;
    let size = (
        args.get_one::<u16>(WIDTH).copied(),
        args.get_one::<u16>(HEIGHT).copied(),
    );
    let viewport = match (args.get_one::<String>(VALUES).map(String::as_str), size) {
        (Some("custom"), (Some(width), Some(height))) => BrowserViewport::Custom { width, height },
        (Some("custom"), _) => return Err("custom takes --width and --height".into()),
        (_, (Some(_), _) | (_, Some(_))) => {
            return Err("--width and --height go with custom".into());
        }
        (Some("mobile"), _) => BrowserViewport::Mobile,
        (Some("desktop"), _) => BrowserViewport::Desktop,
        _ => BrowserViewport::Compact,
    };
    Ok(api::BrowserEditAction::SetViewport { viewport })
}

/// An element id, `[X,Y]` point, or `None` for anything else.
fn target_word(value: &str) -> Option<PageTarget> {
    point(value)
        .map(|at| PageTarget::Point { at })
        .or_else(|| element(value).ok().map(|id| PageTarget::Element { id }))
}

/// A target from one optional positional word or the locator options.
fn optional_target(args: &ArgMatches, values: &[String]) -> Result<PageTarget, String> {
    match (values, locator(args)) {
        ([], Some(locator)) => Ok(PageTarget::Locator { locator }),
        ([value], None) => {
            target_word(value).ok_or_else(|| format!("{value} is not an element id or [X,Y]"))
        }
        ([x, y], None) => Ok(PageTarget::Point {
            at: PagePoint {
                x: x.parse().map_err(|_| format!("invalid viewport X {x}"))?,
                y: y.parse().map_err(|_| format!("invalid viewport Y {y}"))?,
            },
        }),
        _ => Err("give an element id, [X,Y], or --role/--name".into()),
    }
}

/// Option values: each word, or the items of one JSON array word.
fn option_values(values: &[String]) -> Result<Vec<String>, String> {
    match values {
        [array] if array.starts_with('[') => serde_json::from_str::<Vec<String>>(array)
            .map_err(|_| format!("invalid JSON array of values: {array}")),
        _ => Ok(values.to_vec()),
    }
}

fn workspace_file(value: &str) -> Result<String, String> {
    let path = std::path::Path::new(value);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| error.to_string())?
            .join(path)
    };
    path.into_os_string()
        .into_string()
        .map_err(|_| format!("{value} is not a UTF-8 path"))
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

fn user_arg() -> Arg {
    Arg::new(USER).long(USER).value_name("USERNAME")
}

/// The field a sign-in or sign-up command names, if it names one.
fn login_target(args: &ArgMatches, values: &[String]) -> Result<Option<PageTarget>, String> {
    Ok(match (values, locator(args)) {
        ([], None) => None,
        ([], Some(locator)) => Some(PageTarget::Locator { locator }),
        ([id], None) => Some(PageTarget::Element { id: element(id)? }),
        _ => return Err("give one field, as an element id or with --role/--name".into()),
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
        ApiArguments::BrowserDownload => PageAction::Download {
            url: args.get_one::<String>(URL).cloned(),
        },
        ApiArguments::BrowserDownloads => PageAction::Downloads,
        ApiArguments::BrowserLogin => PageAction::Login {
            target: login_target(args, &values)?,
            username: args.get_one::<String>(USER).cloned(),
        },
        ApiArguments::BrowserSignup => PageAction::Signup {
            target: login_target(args, &values)?,
            username: args.get_one::<String>(USER).cloned().ok_or("give --user")?,
            password: args.get_one::<String>(PASSWORD).cloned().map(Secret),
        },
        ApiArguments::BrowserClick => match (values.as_slice(), locator(args)) {
            ([], Some(locator)) => PageAction::ClickElement {
                target: PageTarget::Locator { locator },
                options: click(args),
            },
            ([x, y], None) => PageAction::Click {
                at: PagePoint {
                    x: x.parse().map_err(|_| format!("invalid viewport X {x}"))?,
                    y: y.parse().map_err(|_| format!("invalid viewport Y {y}"))?,
                },
                options: click(args),
            },
            ([value], None) => match point(value) {
                Some(at) => PageAction::Click {
                    at,
                    options: click(args),
                },
                None => PageAction::ClickElement {
                    target: PageTarget::Element {
                        id: element(value)?,
                    },
                    options: click(args),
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
        ApiArguments::BrowserPress => PageAction::Press {
            press: args
                .get_one::<PagePress>(KEY)
                .cloned()
                .ok_or("give a key")?,
        },
        ApiArguments::BrowserScroll => {
            let direction = match args.get_one::<String>(DIRECTION).map(String::as_str) {
                Some("up") => ScrollDirection::Up,
                Some("left") => ScrollDirection::Left,
                Some("right") => ScrollDirection::Right,
                _ => ScrollDirection::Down,
            };
            let millipages = args.get_one::<f64>(PAGES).copied().unwrap_or(1.0) * 1000.0;
            if !(1.0..=f64::from(MAX_SCROLL_MILLIPAGES)).contains(&millipages) {
                return Err("--pages takes more than 0 and at most 100 viewports".into());
            }
            PageAction::Scroll {
                direction,
                millipages: millipages.round() as u32,
                target: match args.get_one::<String>(SCROLLED) {
                    Some(word) => Some(
                        target_word(word)
                            .ok_or_else(|| format!("{word} is not an element id or [X,Y]"))?,
                    ),
                    None => None,
                },
            }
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
            let url = args.get_one::<String>(URL);
            let condition = match (args.get_one::<String>(TEXT), element, locator(args)) {
                (None, None, None) if url.is_some() => PageWait::Url {
                    pattern: url.expect("given").clone(),
                },
                _ if url.is_some() => return Err(WAIT_FOR.into()),
                (Some(text), None, None) => PageWait::Text { text: text.clone() },
                (None, Some(id), None) => PageWait::Element {
                    target: PageTarget::Element { id },
                    state,
                },
                (None, None, Some(locator)) => PageWait::Element {
                    target: PageTarget::Locator { locator },
                    state,
                },
                _ => return Err(WAIT_FOR.into()),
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
                cursor: args
                    .get_one::<String>(CURSOR)
                    .map(|side| match side.as_str() {
                        "before" => SelectionCursor::Before,
                        _ => SelectionCursor::After,
                    }),
            }
        }
        ApiArguments::BrowserHover => PageAction::Hover {
            target: optional_target(args, &values)?,
        },
        ApiArguments::BrowserCheck => PageAction::Check {
            target: optional_target(args, &values)?,
            checked: !args.get_flag(NO_CHECKED),
        },
        ApiArguments::BrowserSelect => {
            let (target, options) = match (values.split_first(), locator(args)) {
                (Some(_), Some(locator)) => (PageTarget::Locator { locator }, &values[..]),
                (Some((first, rest)), None) if !rest.is_empty() => (
                    target_word(first)
                        .ok_or_else(|| format!("{first} is not an element id or [X,Y]"))?,
                    rest,
                ),
                _ => return Err("give an element id or --role/--name, then the options".into()),
            };
            PageAction::Select {
                target,
                values: option_values(options)?,
            }
        }
        ApiArguments::BrowserDrag => {
            let [from, to] = values.as_slice() else {
                return Err("give FROM and TO as [X,Y]".into());
            };
            let at = |value: &String| point(value).ok_or_else(|| format!("{value} is not [X,Y]"));
            PageAction::Drag {
                from: at(from)?,
                to: at(to)?,
            }
        }
        ApiArguments::BrowserUpload => {
            let (target, files) = match (values.split_first(), locator(args)) {
                (Some(_), Some(locator)) => (Some(PageTarget::Locator { locator }), &values[..]),
                (Some((first, rest)), None) if !rest.is_empty() && first == "chooser" => {
                    (None, rest)
                }
                (Some((first, rest)), None) if !rest.is_empty() && target_word(first).is_some() => {
                    (target_word(first), rest)
                }
                _ => (None, &values[..]),
            };
            let drop = args.get_flag(DROP);
            if drop && target.is_none() {
                return Err("--drop needs the element (or [X,Y]) to drop on".into());
            }
            PageAction::Upload {
                target,
                files: files
                    .iter()
                    .map(|file| workspace_file(file))
                    .collect::<Result<_, _>>()?,
                drop,
            }
        }
        ApiArguments::BrowserDialog => PageAction::Dialog {
            accept: args.get_one::<String>(VALUES).map(String::as_str) == Some("accept"),
            text: args.get_one::<String>(TEXT_ANSWER).cloned(),
        },
        ApiArguments::BrowserConsole => PageAction::Console {
            level: match args.get_one::<String>(LEVEL).map(String::as_str) {
                Some("error") => PageConsoleLevel::Error,
                Some("warning") => PageConsoleLevel::Warning,
                _ => PageConsoleLevel::All,
            },
            limit: log_limit(args),
            clear: args.get_flag(CLEAR),
        },
        ApiArguments::BrowserNetwork => PageAction::Network {
            failed: args.get_flag(FAILED),
            filter: args.get_one::<String>(FILTER).cloned(),
            limit: log_limit(args),
            clear: args.get_flag(CLEAR),
        },
        _ => PageAction::Screenshot,
    };
    Ok(vec![action])
}

fn log_limit(args: &ArgMatches) -> u16 {
    args.get_one::<u16>(LIMIT)
        .copied()
        .unwrap_or(DEFAULT_LOG_LIMIT)
}

/// How an action is named where what it changed is printed, and whether the
/// page was seen to take it.
pub fn acted(action: &PageAction) -> Option<(&'static str, &'static str)> {
    Some(match action {
        PageAction::Click { .. } | PageAction::ClickElement { .. } => ("click", "dispatched"),
        PageAction::Hover { .. } => ("hover", "dispatched"),
        PageAction::Fill { .. } => ("setValue", "verified"),
        PageAction::Type { .. } => ("typeText", "dispatched"),
        PageAction::Press { .. } => ("pressKey", "dispatched"),
        PageAction::Scroll { .. } => ("scroll", "dispatched"),
        PageAction::Drag { .. } => ("drag", "dispatched"),
        PageAction::SelectText { .. } => ("selectText", "verified"),
        PageAction::Check { .. } => ("setChecked", "verified"),
        PageAction::Select { .. } => ("selectOption", "verified"),
        PageAction::Upload { drop: true, .. } => ("upload", "dispatched"),
        PageAction::Upload { .. } => ("upload", "verified"),
        PageAction::Dialog { .. } => ("dialog", "verified"),
        PageAction::Wait { .. } => ("waitFor", "verified"),
        PageAction::Login { .. } => ("login", "verified"),
        PageAction::Signup { .. } => ("signup", "verified"),
        _ => return None,
    })
}

/// Keeps what is too big or binary to print through the runtime, and answers
/// with its path.
pub type Store<'a> = &'a dyn Fn(&str, &[u8]) -> Result<String, String>;

/// Text longer than the spill bound: its head up to a line end, then where
/// the full text was saved.
fn spill(text: &str, store: Store) -> Result<String, String> {
    if text.len() <= SPILL_BYTES {
        return Ok(text.to_owned());
    }
    let mut end = SPILL_HEAD_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let head = match text[..end].rfind('\n') {
        Some(cut) if cut > 0 => &text[..cut],
        _ => &text[..end],
    };
    let path = store("page.txt", text.as_bytes())?;
    let more = text.split('\n').count() - head.split('\n').count();
    Ok(format!(
        "{head}\n... {more} more lines. Search it (rg, grep) for what you need instead of printing it all. The full text is in {path}"
    ))
}

/// Prints a returned text, or saves a returned image and prints its path.
pub fn print_result(result: &PageResult, store: Store) -> Result<(), String> {
    match result {
        PageResult::Text { text } => {
            println!("{}", spill(text, store)?.trim_end());
            Ok(())
        }
        PageResult::Image {
            format,
            width,
            height,
            ..
        } => {
            let bytes = result.image_bytes().ok_or("invalid screenshot encoding")?;
            let name = match format {
                PageImageFormat::Png => "screenshot.png",
                PageImageFormat::Jpeg => "screenshot.jpg",
            };
            let path = store(name, &bytes)?;
            println!("screenshot {width}x{height} saved to {path}");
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

    #[test]
    fn option_values_accept_words_or_one_json_array() {
        let words = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        assert_eq!(
            option_values(&words(&["de", "fr"])),
            Ok(words(&["de", "fr"]))
        );
        assert_eq!(
            option_values(&words(&[r#"["a b","c"]"#])),
            Ok(words(&["a b", "c"]))
        );
        assert!(option_values(&words(&["[oops"])).is_err());
        assert_eq!(
            target_word("[3,4]"),
            Some(PageTarget::Point {
                at: PagePoint { x: 3, y: 4 }
            })
        );
        assert_eq!(target_word("a.pdf"), None);
    }

    #[test]
    fn short_text_prints_whole_and_long_text_spills_its_tail_to_a_file() {
        let stored = std::cell::RefCell::new(Vec::new());
        let store = |name: &str, bytes: &[u8]| {
            stored.borrow_mut().push((name.to_owned(), bytes.to_vec()));
            Ok("/w/.cate/tmp/page.txt".to_owned())
        };
        assert_eq!(spill("short", &store).unwrap(), "short");
        let long: String = (0..2000)
            .map(|row| format!("- link \"Article {row}\" [id={row}]\n"))
            .collect();
        let printed = spill(&long, &store).unwrap();
        assert!(printed.len() < 7000);
        assert!(printed.ends_with("The full text is in /w/.cate/tmp/page.txt"));
        assert_eq!(
            *stored.borrow(),
            [("page.txt".to_owned(), long.into_bytes())]
        );
    }
}
