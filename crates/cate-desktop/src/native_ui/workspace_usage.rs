use super::{
    WorkspacesView,
    agent_spawn::agent_logo,
    bind_button_action,
    design::{
        self, ActiveCateTheme, Glyph,
        metrics::{TEXT_MD, TEXT_XS},
    },
    worker::Request,
};
use crate::native_ui::design::ui_px;
use cate_client::{DocumentConnectionId, ReconnectState};
use cate_desktop::{DesktopWorkspace, LocalReconnectSession};
use cate_model::{AgentProvider, EpochId};
use cate_protocol::{
    RpcErrorCode,
    agent_rpc::{
        HISTORICAL_USAGE_PROVIDERS, HistoricalUsageBucket, HistoricalUsageReply,
        HistoricalUsageRequest,
    },
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement, IntoElement, SharedString, Window,
    base::{Disableable, Selectable},
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    div, img,
    prelude::*,
    px, relative,
};
use jiff::{Timestamp, tz::TimeZone};
use std::{rc::Rc, sync::Arc};
use summary::{
    Metric, Summary, Totals, format_day_short, format_percent, format_sessions, format_tokens,
    format_usd, micros_to_usd,
};
#[path = "workspace_usage_chart.rs"]
mod chart;
#[path = "workspace_usage_limits.rs"]
mod limits;
#[cfg(test)]
#[path = "phase2_usage_overview.rs"]
mod phase2_usage_overview;
#[path = "workspace_usage_prices.rs"]
mod prices;
#[path = "workspace_usage_summary.rs"]
mod summary;
use super::workspace_settings::{WorkspaceSettingsIntent, WorkspaceSettingsScreen};
pub(super) use prices::PriceEditor;
use prices::{PriceController, PriceIntent, PriceScreen};

type Attachment = (DocumentConnectionId, EpochId);
const SECONDS_PER_DAY: i64 = 86_400;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum UsagePeriod {
    /// The 24 hours up to now, as one bucket.
    Day,
    #[default]
    Week,
    Month,
    Quarter,
}

impl UsagePeriod {
    fn days(self) -> u8 {
        match self {
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::Quarter => 90,
        }
    }
}

#[derive(Clone)]
pub(super) enum UsageIntent {
    Toggle,
    Period(UsagePeriod),
    Refresh,
    Prices(PriceIntent),
    /// Show the subscription limits instead of the history (legacy Limits).
    ShowLimits(bool),
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct UsageScreen {
    pub open: bool,
    period: UsagePeriod,
    state: State,
    prices: PriceScreen,
    limits_shown: bool,
    limits: limits::LimitsState,
}

/// What the overview has read so far: every agent's buckets, totalled.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct UsageData {
    summary: Summary,
    /// Agents whose history could not be read.
    unavailable: Vec<AgentProvider>,
    /// Kiro's credits and the sessions that spent them, once Kiro was read.
    kiro_credits: Option<(u64, u64)>,
}

#[derive(Clone, Default, PartialEq, Eq)]
enum State {
    #[default]
    Connecting,
    TrustRequired,
    /// Agents are still being read; the data covers those already read.
    Scanning(Arc<UsageData>),
    Complete(Arc<UsageData>),
    Failed(RpcErrorCode),
}

impl UsageScreen {
    #[cfg(test)]
    fn data(&self) -> Option<&UsageData> {
        match &self.state {
            State::Scanning(data) | State::Complete(data) => Some(data),
            _ => None,
        }
    }
}

/// One overview read: the runtime answers one agent at a time, so the agents
/// are read in turn and their buckets collected.
struct Scan {
    /// Index into `HISTORICAL_USAGE_PROVIDERS` of the agent being read.
    agent: usize,
    first: HistoricalUsageRequest,
    buckets: Vec<(AgentProvider, HistoricalUsageBucket)>,
    sessions: Vec<(AgentProvider, u64)>,
    unavailable: Vec<AgentProvider>,
    kiro_credits: Option<(u64, u64)>,
}

impl Scan {
    fn data(&self) -> Arc<UsageData> {
        let end = self.first.end_day;
        Arc::new(UsageData {
            summary: Summary::new(
                end - i64::from(self.first.days)..end,
                self.first
                    .boundaries_ms
                    .as_ref()
                    .filter(|_| self.first.hourly())
                    .map(|boundaries| boundaries[0]),
                &self.buckets,
                &self.sessions,
            ),
            unavailable: self.unavailable.clone(),
            kiro_credits: self.kiro_credits,
        })
    }
}

#[derive(Default)]
pub(super) struct WorkspaceUsage {
    screen: UsageScreen,
    attachment: Option<Attachment>,
    pending: Option<HistoricalUsageRequest>,
    scan: Option<Scan>,
    prices: PriceController,
}

impl WorkspaceUsage {
    pub(super) fn screen(&self) -> &UsageScreen {
        &self.screen
    }

    /// Act on `intent`; model prices answer with the workspace settings
    /// change they ask for.
    pub(super) fn act(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        intent: UsageIntent,
    ) -> Option<WorkspaceSettingsIntent> {
        let mut settings = None;
        match intent {
            UsageIntent::Toggle => {
                self.screen.open = !self.screen.open;
                if !self.screen.open && self.screen.prices.open {
                    settings = self
                        .prices
                        .act(&mut self.screen.prices, PriceIntent::Toggle);
                }
                self.screen.limits = limits::LimitsState::Idle;
                self.retire(client);
            }
            UsageIntent::ShowLimits(shown) if self.screen.open => {
                self.screen.limits_shown = shown;
            }
            UsageIntent::Refresh
                if self.screen.open
                    && self.screen.limits_shown
                    && self.screen.limits != limits::LimitsState::Reading =>
            {
                self.screen.limits = limits::LimitsState::Idle;
            }
            UsageIntent::Period(period) if self.screen.open && self.screen.period != period => {
                self.screen.period = period;
                self.retire(client);
            }
            UsageIntent::Refresh
                if self.screen.open && !matches!(self.screen.state, State::Scanning(_)) =>
            {
                self.retire(client)
            }
            UsageIntent::Prices(intent) if self.screen.open => {
                settings = self.prices.act(&mut self.screen.prices, intent);
            }
            _ => {}
        }
        settings
    }

    /// Follow the model prices in the workspace settings. Saved prices
    /// change every cost: read again.
    pub(super) fn observe_prices(
        &mut self,
        settings: &WorkspaceSettingsScreen,
        client: Option<&mut LocalReconnectSession>,
    ) {
        if self.prices.observe(&mut self.screen.prices, settings) && self.screen.open {
            self.retire(client);
        }
    }

    pub(super) fn reconcile(&mut self, mut client: Option<&mut LocalReconnectSession>) {
        let attachment = client
            .as_deref()
            .and_then(LocalReconnectSession::agent_notification_connection);
        if self.attachment != attachment {
            self.screen.limits = limits::LimitsState::Idle;
            self.retire(client.as_deref_mut());
            self.attachment = attachment;
        }
        if !self.screen.open {
            return;
        }
        let Some(client) = client else {
            self.screen.state = State::Connecting;
            return;
        };
        if self.attachment.is_none() {
            self.screen.state = if matches!(client.state(), ReconnectState::Live { .. }) {
                State::TrustRequired
            } else {
                State::Connecting
            };
            return;
        }
        self.reconcile_limits(client);
        let mut next = None;
        if let Some(result) = client.take_historical_usage_reply() {
            next = self.complete(result);
        }
        if self.screen.state == State::Connecting {
            let Some(first) = fresh_request(
                HISTORICAL_USAGE_PROVIDERS[0],
                self.screen.period,
                Timestamp::now(),
                TimeZone::system(),
            ) else {
                self.screen.state = State::Failed(RpcErrorCode::InvalidRequest);
                return;
            };
            let scan = Scan {
                agent: 0,
                first: first.clone(),
                buckets: Vec::new(),
                sessions: Vec::new(),
                unavailable: Vec::new(),
                kiro_credits: None,
            };
            self.screen.state = State::Scanning(scan.data());
            self.scan = Some(scan);
            next = Some(first);
        }
        if let Some(request) = next {
            if client.request_historical_usage(request.clone()) {
                self.pending = Some(request);
            } else {
                self.scan = None;
                self.screen.state = State::Failed(RpcErrorCode::Conflict);
            }
        }
    }

    /// Read the limits while they show; a reply is judged when it arrives.
    fn reconcile_limits(&mut self, client: &mut LocalReconnectSession) {
        match &self.screen.limits {
            limits::LimitsState::Reading => {
                if let Some(result) = client.take_agent_limits() {
                    self.screen.limits = limits_state(result, Timestamp::now());
                }
            }
            limits::LimitsState::Idle if self.screen.limits_shown => {
                // An answer to a read the view no longer waits for is stale.
                let _ = client.take_agent_limits();
                self.screen.limits = if client.request_agent_limits() {
                    limits::LimitsState::Reading
                } else {
                    limits::LimitsState::Failed(RpcErrorCode::Conflict)
                };
            }
            _ => {}
        }
    }

    fn retire(&mut self, client: Option<&mut LocalReconnectSession>) {
        if let Some(client) = client {
            client.cancel_historical_usage();
        }
        self.pending = None;
        self.scan = None;
        self.screen.state = State::Connecting;
    }

    /// Take a reply and return the next request of the read, if any. A scan
    /// the runtime paused continues at once; the overview shows it as still
    /// scanning.
    fn complete(
        &mut self,
        result: Result<HistoricalUsageReply, RpcErrorCode>,
    ) -> Option<HistoricalUsageRequest> {
        let mut request = self.pending.take()?;
        let scan = self.scan.as_mut()?;
        match result {
            Ok(HistoricalUsageReply::Progress { scan: handle }) => {
                request.scan = Some(handle);
                return Some(request);
            }
            // Kiro records credits, not tokens.
            Ok(HistoricalUsageReply::Complete {
                sessions,
                credit_micros,
                ..
            }) if request.provider == AgentProvider::Kiro => {
                scan.kiro_credits = Some((credit_micros, sessions));
            }
            Ok(HistoricalUsageReply::Complete {
                buckets, sessions, ..
            }) => {
                scan.buckets
                    .extend(buckets.into_iter().map(|bucket| (request.provider, bucket)));
                scan.sessions.push((request.provider, sessions));
            }
            Err(RpcErrorCode::Unauthorized) => {
                self.scan = None;
                self.screen.state = State::Failed(RpcErrorCode::Unauthorized);
                return None;
            }
            // The agent has no history on this runtime.
            Err(RpcErrorCode::Gone) => {}
            Err(_) => scan.unavailable.push(request.provider),
        }
        scan.agent += 1;
        let data = scan.data();
        match HISTORICAL_USAGE_PROVIDERS.get(scan.agent) {
            Some(provider) => {
                self.screen.state = State::Scanning(data);
                Some(HistoricalUsageRequest {
                    provider: *provider,
                    ..scan.first.clone()
                })
            }
            None => {
                self.scan = None;
                self.screen.state = State::Complete(data);
                None
            }
        }
    }
}

/// The legacy Kiro store note.
fn kiro_note(credit_micros: u64, sessions: u64) -> String {
    if sessions == 0 {
        return "Kiro records credits, not tokens.".to_owned();
    }
    format!(
        "Kiro records credits, not tokens: {:.2} credits across {}.",
        credit_micros as f64 / 1_000_000.0,
        format_sessions(sessions)
    )
}

fn limits_state(
    result: Result<Vec<cate_protocol::terminal_rpc::AgentLimits>, RpcErrorCode>,
    now: Timestamp,
) -> limits::LimitsState {
    match result {
        Ok(read) => limits::LimitsState::Ready {
            limits: Arc::new(read),
            checked_at_ms: now.as_millisecond(),
        },
        Err(code) => limits::LimitsState::Failed(code),
    }
}

fn fresh_request(
    provider: AgentProvider,
    period: UsagePeriod,
    now: Timestamp,
    time_zone: TimeZone,
) -> Option<HistoricalUsageRequest> {
    if period == UsagePeriod::Day {
        // The 24 hours up to the end of the current hour, one bucket per
        // hour, labelled with today's UTC date; the cutoffs stay within a
        // day of that date's.
        const HOUR_MS: i64 = 3_600_000;
        let now_ms = now.as_millisecond();
        let end_ms = (now_ms.div_euclid(HOUR_MS) + 1) * HOUR_MS;
        let request = HistoricalUsageRequest {
            provider,
            end_day: now_ms.div_euclid(SECONDS_PER_DAY * 1000) + 1,
            days: 1,
            boundaries_ms: Some(
                (0..=24)
                    .map(|hour| end_ms - (24 - hour) * HOUR_MS)
                    .collect(),
            ),
            scan: None,
        };
        return request.valid().then_some(request);
    }
    let end = now.to_zoned(time_zone.clone()).date().tomorrow().ok()?;
    let end_day = end.to_zoned(TimeZone::UTC).ok()?.timestamp().as_second() / SECONDS_PER_DAY;
    let mut day = end;
    let mut boundaries_ms = Vec::with_capacity(usize::from(period.days()) + 1);
    for _ in 0..=period.days() {
        boundaries_ms.push(
            day.to_zoned(time_zone.clone())
                .ok()?
                .timestamp()
                .as_millisecond(),
        );
        day = day.yesterday().ok()?;
    }
    boundaries_ms.reverse();
    let request = HistoricalUsageRequest {
        provider,
        end_day,
        days: period.days(),
        boundaries_ms: Some(boundaries_ms),
        scan: None,
    };
    request.valid().then_some(request)
}

/// What the overview shows: a history metric, or the subscription limits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    Cost,
    Tokens,
    Limits,
}

/// Presentation choices that do not change what is read (legacy uiState).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Breakdown {
    #[default]
    Model,
    Day,
}

struct ViewState {
    metric: Metric,
    breakdown: Breakdown,
    hover: Option<usize>,
}

type Pick<T> = Rc<dyn Fn(T, &mut WorkspacesView, &mut Window, &mut Context<WorkspacesView>)>;

/// A segmented toggle (the legacy `Segmented` look).
fn segmented<T: Copy + PartialEq + 'static>(
    id: &'static str,
    value: T,
    options: &[(T, &'static str)],
    disabled: bool,
    pick: Pick<T>,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let theme = &cx.cate().app;
    div()
        .flex()
        .flex_none()
        .gap(px(1.0))
        .p(ui_px(2.0))
        .rounded(ui_px(8.0))
        .border_1()
        .border_color(theme.text_primary.opacity(0.04))
        .bg(theme.canvas.blend(theme.text_primary.opacity(0.05)))
        .when(disabled, |group| group.opacity(0.5))
        .children(options.iter().map(|&(option, label)| {
            let pick = Rc::clone(&pick);
            bind_button_action(
                Button::new(SharedString::from(format!("{id}-{label}")))
                    .ghost()
                    .xsmall()
                    .label(label)
                    .selected(option == value)
                    .disabled(disabled),
                cx,
                move |view, window, cx| pick(option, view, window, cx),
            )
        }))
        .into_any_element()
}

fn request(folder: &DesktopWorkspace, intent: UsageIntent) -> Pick<()> {
    let folder = folder.clone();
    Rc::new(move |(), view, _, cx| {
        view.request(
            Request::HistoricalUsage {
                folder: folder.clone(),
                intent: intent.clone(),
            },
            cx,
        )
    })
}

pub(super) fn render(
    screen: &UsageScreen,
    folder: &DesktopWorkspace,
    price_editor: &mut Option<PriceEditor>,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> (AnyElement, Option<AnyElement>) {
    let state = window.use_keyed_state("usage-overview-view", cx, |_, _| ViewState {
        metric: Metric::Cost,
        breakdown: Breakdown::Model,
        hover: None,
    });
    let price_panel = prices::render(price_editor, &screen.prices, folder, window, cx);
    let (metric, breakdown, hover) = {
        let view = state.read(cx);
        (view.metric, view.breakdown, view.hover)
    };
    let theme = cx.cate().app.clone();
    let scanning = matches!(screen.state, State::Scanning(_));
    let limits_shown = screen.limits_shown;
    let shown_pick: Pick<Shown> = {
        let state = state.clone();
        let folder = folder.clone();
        Rc::new(move |shown, view, window, cx| {
            let metric = match shown {
                Shown::Cost => Metric::Cost,
                Shown::Tokens => Metric::Tokens,
                Shown::Limits => {
                    return request(&folder, UsageIntent::ShowLimits(true))((), view, window, cx);
                }
            };
            state.update(cx, |view, cx| {
                view.metric = metric;
                cx.notify();
            });
            request(&folder, UsageIntent::ShowLimits(false))((), view, window, cx)
        })
    };
    let breakdown_pick: Pick<Breakdown> = {
        let state = state.clone();
        Rc::new(move |breakdown, _, _, cx| {
            state.update(cx, |view, cx| {
                view.breakdown = breakdown;
                cx.notify();
            })
        })
    };
    let period_pick: Pick<UsagePeriod> = {
        let folder = folder.clone();
        Rc::new(move |period, view, window, cx| {
            request(&folder, UsageIntent::Period(period))((), view, window, cx)
        })
    };
    let window_label = screen_days(screen).filter(|_| !limits_shown).map(|days| {
        if screen.period == UsagePeriod::Day {
            return "Past 24 hours".to_owned();
        }
        format!(
            "{} to {}",
            format_day_short(days.start),
            format_day_short(days.end - 1)
        )
    });
    let prices_open = screen.prices.open;
    let toolbar = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .text_size(ui_px(TEXT_MD))
        .child({
            let toggle = request(folder, UsageIntent::Prices(PriceIntent::Toggle));
            bind_button_action(
                design::button("usage-model-prices", "Model prices")
                    .selected(prices_open)
                    .disabled(matches!(
                        screen.state,
                        State::Connecting | State::TrustRequired
                    )),
                cx,
                move |view, window, cx| toggle((), view, window, cx),
            )
        })
        .when(scanning && !limits_shown, |row| {
            row.child(
                div()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child("Still scanning…"),
            )
        })
        .when_some(window_label, |row, label| {
            row.child(
                div()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child(label),
            )
        })
        .child(div().flex_1())
        .child(segmented(
            "usage-metric",
            match (limits_shown, metric) {
                (true, _) => Shown::Limits,
                (false, Metric::Cost) => Shown::Cost,
                (false, Metric::Tokens) => Shown::Tokens,
            },
            &[
                (Shown::Cost, "Cost"),
                (Shown::Tokens, "Tokens"),
                (Shown::Limits, "Limits"),
            ],
            false,
            shown_pick,
            cx,
        ))
        .child(segmented(
            "usage-period",
            screen.period,
            &[
                (UsagePeriod::Day, "Past 24h"),
                (UsagePeriod::Week, "7 days"),
                (UsagePeriod::Month, "30 days"),
                (UsagePeriod::Quarter, "90 days"),
            ],
            // The period does not apply to Limits; it stays in place, disabled.
            limits_shown,
            period_pick,
            cx,
        ))
        .child({
            let refresh = request(folder, UsageIntent::Refresh);
            let (label, busy) = if limits_shown {
                (
                    "Refresh limits",
                    screen.limits == limits::LimitsState::Reading,
                )
            } else {
                ("Refresh usage", matches!(screen.state, State::Scanning(_)))
            };
            bind_button_action(
                design::icon_button("refresh-historical-usage", Glyph::RotateCw, label).disabled(
                    busy || matches!(screen.state, State::Connecting | State::TrustRequired),
                ),
                cx,
                move |view, window, cx| refresh((), view, window, cx),
            )
        });
    let on_hover = {
        let state = state.clone();
        move |day: Option<usize>, _: &mut Window, cx: &mut gpui_kit::App| {
            state.update(cx, |view, cx| {
                if view.hover != day {
                    view.hover = day;
                    cx.notify();
                }
            });
        }
    };
    let content = match &screen.state {
        State::Connecting | State::TrustRequired => div()
            .text_size(ui_px(TEXT_MD))
            .text_color(theme.text_muted)
            .child(status(&screen.state))
            .into_any_element(),
        _ if limits_shown => limits::render(&screen.limits, cx),
        State::Scanning(data) if data.summary.agents.is_empty() => skeleton(cx),
        State::Scanning(data) | State::Complete(data) => {
            overview(data, metric, breakdown, hover, on_hover, breakdown_pick, cx)
        }
        state => div()
            .text_size(ui_px(TEXT_MD))
            .text_color(theme.text_muted)
            .child(status(state))
            .into_any_element(),
    };
    let usage = div()
        .id("historical-usage")
        .aria_label("Usage overview")
        .flex()
        .flex_col()
        .gap_6()
        .pt_1()
        .text_color(theme.text_primary)
        .child(toolbar)
        .child(content)
        .into_any_element();
    (usage, price_panel)
}

fn screen_days(screen: &UsageScreen) -> Option<std::ops::Range<i64>> {
    match &screen.state {
        State::Scanning(data) | State::Complete(data) => {
            let days = &data.summary.days;
            Some(*days.first()?..*days.last()? + 1)
        }
        _ => None,
    }
}

fn status(state: &State) -> &'static str {
    match state {
        State::Connecting => "Waiting for the workspace connection…",
        State::TrustRequired | State::Failed(RpcErrorCode::Unauthorized) => {
            "Workspace trust is required to read usage."
        }
        State::Failed(RpcErrorCode::Conflict) => "Refresh to read usage again.",
        State::Failed(RpcErrorCode::ResourceExhausted) => {
            "The history exceeds the runtime’s scan limits."
        }
        State::Failed(RpcErrorCode::InvalidRequest) => {
            "Check the usage date range and workspace price file."
        }
        State::Failed(RpcErrorCode::MethodNotFound | RpcErrorCode::Incompatible) => {
            "This runtime does not report usage."
        }
        State::Failed(_) => "This workspace could not report usage.",
        State::Scanning(_) | State::Complete(_) => "",
    }
}

fn heading(text: &'static str) -> gpui_kit::Div {
    div()
        .text_size(ui_px(14.0))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .child(text)
}

fn metric_value(label: &'static str, value: String, cx: &App) -> gpui_kit::Div {
    let theme = &cx.cate().app;
    div()
        .flex()
        .flex_col()
        .gap(ui_px(2.0))
        .min_w(ui_px(120.0))
        .flex_1()
        .child(
            div()
                .text_size(ui_px(TEXT_XS))
                .text_color(theme.text_muted)
                .child(label),
        )
        .child(
            div()
                .text_size(ui_px(TEXT_MD))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(value),
        )
}

fn value_of(metric: Metric, totals: &Totals) -> String {
    match metric {
        Metric::Cost => format_usd(micros_to_usd(totals.cost_micros)),
        Metric::Tokens => format_tokens(totals.tokens() as f64),
    }
}

/// A table row: the first cell takes `lead` of the width, the rest share it.
fn table_row(
    lead: f32,
    first: impl IntoElement,
    cells: Vec<(String, bool)>,
    header: bool,
    cx: &App,
) -> gpui_kit::Div {
    let theme = &cx.cate().app;
    let rest = (1.0 - lead) / cells.len().max(1) as f32;
    div()
        .flex()
        .items_center()
        .py_2()
        .border_b_1()
        .border_color(theme.border_subtle)
        .when(header, |row| {
            row.text_size(ui_px(TEXT_XS)).text_color(theme.text_muted)
        })
        .when(!header, |row| row.hover(|row| row.bg(theme.hover)))
        .child(div().w(relative(lead)).min_w_0().truncate().child(first))
        .children(cells.into_iter().map(|(text, primary)| {
            div()
                .w(relative(rest))
                .flex()
                .justify_end()
                .when(!header, |cell| {
                    cell.text_color(if primary {
                        theme.text_primary
                    } else {
                        theme.text_muted
                    })
                })
                .child(text)
        }))
}

fn overview(
    data: &UsageData,
    metric: Metric,
    breakdown: Breakdown,
    hover: Option<usize>,
    on_hover: impl Fn(Option<usize>, &mut Window, &mut gpui_kit::App) + Clone + 'static,
    pick_breakdown: Pick<Breakdown>,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let theme = cx.cate().app.clone();
    let summary = &data.summary;
    let total = &summary.total;
    let agents = summary.agents.iter().map(|(agent, totals)| {
        let share = summary.share(metric, totals);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .text_size(ui_px(TEXT_MD))
                            .child(
                                div()
                                    .size(ui_px(8.0))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(chart::agent_color(*agent, cx)),
                            )
                            .child(img(agent_logo(*agent)).size(ui_px(16.0)).flex_none())
                            .child(div().truncate().child(agent.definition().display_name)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(ui_px(TEXT_MD))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .child(value_of(metric, totals)),
                    ),
            )
            .child(
                div()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child(match metric {
                        Metric::Cost => format!(
                            "{} of cost · {} tokens · {}",
                            format_percent(share),
                            format_tokens(totals.tokens() as f64),
                            format_sessions(totals.sessions)
                        ),
                        Metric::Tokens => format!(
                            "{} of tokens · {} · {}",
                            format_percent(share),
                            format_usd(micros_to_usd(totals.cost_micros)),
                            format_sessions(totals.sessions)
                        ),
                    }),
            )
    });
    let mut notes = Vec::new();
    if !data.unavailable.is_empty() {
        let names: Vec<_> = data
            .unavailable
            .iter()
            .map(|agent| agent.definition().display_name)
            .collect();
        notes.push(format!("{} could not report usage.", names.join(", ")));
    }
    if let Some((credit_micros, sessions)) = data.kiro_credits {
        notes.push(kiro_note(credit_micros, sessions));
    }
    if summary.unpriced_records > 0 || summary.unpriced_buckets > 0 {
        notes.push(
            "Some models have no known price and are left out of the cost. Set them in Model prices."
                .to_owned(),
        );
    }
    let headline = div()
        .flex()
        .flex_col()
        .gap_5()
        .w(ui_px(288.0))
        .flex_none()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(ui_px(32.0))
                        .line_height(ui_px(40.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(value_of(metric, total)),
                )
                .child(
                    div()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted)
                        .child(match metric {
                            Metric::Cost => {
                                format!("{} · API estimate", format_sessions(total.sessions))
                            }
                            Metric::Tokens => {
                                format!("{} · Processed tokens", format_sessions(total.sessions))
                            }
                        }),
                ),
        )
        .children(agents);
    let chart = div()
        .flex()
        .flex_col()
        .gap_3()
        .flex_1()
        .min_w(ui_px(320.0))
        .child(heading(match (summary.hour_start.is_some(), metric) {
            (false, Metric::Cost) => "Daily cost",
            (false, Metric::Tokens) => "Daily processed tokens",
            (true, Metric::Cost) => "Hourly cost",
            (true, Metric::Tokens) => "Hourly processed tokens",
        }))
        .child(chart::render(summary, metric, hover, on_hover, cx));
    let totals = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(heading("Totals"))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x_6()
                .gap_y_4()
                .py_1()
                .child(metric_value(
                    "Processed tokens",
                    format_tokens(total.tokens() as f64),
                    cx,
                ))
                .child(metric_value(
                    "Cached input",
                    format_tokens(total.cached_input as f64),
                    cx,
                ))
                .child(metric_value(
                    "Uncached input",
                    format_tokens(total.uncached_input as f64),
                    cx,
                ))
                .child(metric_value(
                    "Output",
                    format_tokens(total.output as f64),
                    cx,
                )),
        );
    let empty = || {
        div()
            .py_6()
            .flex()
            .justify_center()
            .text_color(theme.text_muted)
            .child("No activity in this window.")
    };
    let table = match breakdown {
        Breakdown::Model => {
            let mut models: Vec<_> = summary.models.iter().collect();
            if metric == Metric::Tokens {
                models.sort_by_key(|model| std::cmp::Reverse(model.totals.tokens()));
            }
            div()
                .flex()
                .flex_col()
                .text_size(ui_px(TEXT_MD))
                .child(table_row(
                    0.4,
                    "Model",
                    vec![
                        ("Cost".into(), false),
                        ("Share".into(), false),
                        ("Tokens".into(), false),
                    ],
                    true,
                    cx,
                ))
                .when(models.is_empty(), |table| table.child(empty()))
                .children(models.into_iter().map(|row| {
                    table_row(
                        0.4,
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(img(agent_logo(row.provider)).size(ui_px(14.0)).flex_none())
                            .child(div().truncate().child(row.model.clone())),
                        vec![
                            (format_usd(micros_to_usd(row.totals.cost_micros)), true),
                            (
                                format_percent(summary.share(Metric::Cost, &row.totals)),
                                false,
                            ),
                            (format_tokens(row.totals.tokens() as f64), false),
                        ],
                        false,
                        cx,
                    )
                }))
        }
        Breakdown::Day => {
            let mut header: Vec<(String, bool)> = summary
                .agents
                .iter()
                .map(|(agent, _)| (agent.definition().display_name.to_owned(), false))
                .collect();
            header.push(("Total".into(), false));
            header.push(("Tokens".into(), false));
            let days: Vec<_> = (0..summary.days.len())
                .zip(&summary.daily)
                .filter(|(_, row)| row.iter().any(|totals| *totals != Totals::default()))
                .rev()
                .collect();
            div()
                .flex()
                .flex_col()
                .text_size(ui_px(TEXT_MD))
                .child(table_row(
                    0.4,
                    if summary.hour_start.is_some() {
                        "Hour"
                    } else {
                        "Day"
                    },
                    header,
                    true,
                    cx,
                ))
                .when(days.is_empty(), |table| table.child(empty()))
                .children(days.into_iter().map(|(day, row)| {
                    let mut cells: Vec<(String, bool)> = row
                        .iter()
                        .map(|totals| (format_usd(micros_to_usd(totals.cost_micros)), false))
                        .collect();
                    let cost: u64 = row.iter().map(|totals| totals.cost_micros).sum();
                    let tokens: u64 = row.iter().map(Totals::tokens).sum();
                    cells.push((format_usd(micros_to_usd(cost)), true));
                    cells.push((format_tokens(tokens as f64), false));
                    table_row(0.4, summary.slot_label(day), cells, false, cx)
                }))
        }
    };
    div()
        .flex()
        .flex_col()
        .gap_8()
        .when(!notes.is_empty(), |page| {
            page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .children(notes),
            )
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_6()
                .child(headline)
                .child(chart),
        )
        .child(totals)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(heading("Breakdown"))
                        .child(segmented(
                            "usage-breakdown",
                            breakdown,
                            &[(Breakdown::Model, "Model"), (Breakdown::Day, "Day")],
                            false,
                            pick_breakdown,
                            cx,
                        )),
                )
                .child(table),
        )
        .into_any_element()
}

/// A stand-in with the loaded page's shape.
fn skeleton(cx: &App) -> AnyElement {
    let theme = &cx.cate().app;
    let block = |width: f32, height: f32| {
        div()
            .w(ui_px(width))
            .h(ui_px(height))
            .rounded(ui_px(6.0))
            .bg(theme.surface[3])
    };
    div()
        .id("usage-loading")
        .aria_label("Reading usage")
        .flex()
        .flex_col()
        .gap_8()
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_6()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_5()
                        .w(ui_px(288.0))
                        .child(block(144.0, 40.0))
                        .child(block(128.0, 16.0))
                        .child(block(220.0, 16.0))
                        .child(block(220.0, 16.0)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .flex_1()
                        .min_w(ui_px(320.0))
                        .child(block(96.0, 20.0))
                        .child(
                            div()
                                .h(ui_px(224.0))
                                .ml(ui_px(64.0))
                                .rounded(ui_px(6.0))
                                .bg(theme.surface[3]),
                        ),
                ),
        )
        .child(
            div()
                .h(ui_px(176.0))
                .rounded(ui_px(6.0))
                .bg(theme.surface[3]),
        )
        .into_any_element()
}

#[cfg(test)]
fn date_label(day: i64) -> String {
    day.checked_mul(SECONDS_PER_DAY)
        .and_then(|seconds| Timestamp::from_second(seconds).ok())
        .map(|timestamp| timestamp.to_zoned(TimeZone::UTC).date().to_string())
        .unwrap_or_else(|| format!("Day {day}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_usage_uses_the_device_date_and_daylight_saving_boundaries() {
        let zone = TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        for (now, date, start, end) in [
            (
                "2026-03-09T02:30:00Z",
                "2026-03-08",
                "2026-03-08T05:00:00Z",
                "2026-03-09T04:00:00Z",
            ),
            (
                "2026-11-02T03:30:00Z",
                "2026-11-01",
                "2026-11-01T04:00:00Z",
                "2026-11-02T05:00:00Z",
            ),
        ] {
            let range = fresh_request(
                AgentProvider::ClaudeCode,
                UsagePeriod::Month,
                now.parse().unwrap(),
                zone.clone(),
            )
            .unwrap();
            assert_eq!(range.provider, AgentProvider::ClaudeCode);
            let today = range.end_day - 1;
            assert_eq!(date_label(today), date);
            let start = start.parse::<Timestamp>().unwrap().as_millisecond();
            let end = end.parse::<Timestamp>().unwrap().as_millisecond();
            let boundaries = range.boundaries_ms.as_ref().unwrap();
            assert_eq!(boundaries.len(), 31);
            assert_eq!(&boundaries[29..], &[start, end]);
            assert_eq!(range.day_at(start - 1), Some(today - 1));
            assert_eq!(range.day_at(start), Some(today));
            assert_eq!(range.day_at(end - 1), Some(today));
            assert_eq!(range.day_at(end), None);
        }
    }

    #[test]
    fn past_day_and_quarter_windows_are_admitted() {
        let now: Timestamp = "2026-11-30T10:15:00Z".parse().unwrap();
        let day =
            fresh_request(AgentProvider::Codex, UsagePeriod::Day, now, TimeZone::UTC).unwrap();
        let now_ms = now.as_millisecond();
        // 24 hourly cutoffs ending with the current hour (11:00 UTC).
        let end_ms: i64 = "2026-11-30T11:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        assert_eq!(day.days, 1);
        assert!(day.hourly());
        let boundaries = day.boundaries_ms.as_deref().unwrap();
        assert_eq!(boundaries.len(), 25);
        assert_eq!(
            (boundaries[0], boundaries[24]),
            (end_ms - 86_400_000, end_ms)
        );
        // The current hour is the last; yesterday's evening counts.
        assert_eq!(day.hour_at(now_ms), Some(23));
        assert!(day.day_at(now_ms - 12 * 3_600_000).is_some());
        assert_eq!(day.day_at(end_ms - 86_400_001), None);
        assert_eq!(day.day_at(end_ms), None);
        let quarter = fresh_request(
            AgentProvider::Codex,
            UsagePeriod::Quarter,
            now,
            TimeZone::UTC,
        )
        .unwrap();
        assert_eq!(quarter.days, 90);
        assert_eq!(quarter.boundaries_ms.unwrap().len(), 91);
    }

    fn reading(usage: &mut WorkspaceUsage) -> HistoricalUsageRequest {
        let first = HistoricalUsageRequest {
            provider: HISTORICAL_USAGE_PROVIDERS[0],
            end_day: 20_000,
            days: 7,
            boundaries_ms: None,
            scan: None,
        };
        usage.act(None, UsageIntent::Toggle);
        usage.scan = Some(Scan {
            agent: 0,
            first: first.clone(),
            buckets: Vec::new(),
            sessions: Vec::new(),
            unavailable: Vec::new(),
            kiro_credits: None,
        });
        usage.pending = Some(first.clone());
        first
    }

    fn bucket(day: i64, model: &str) -> HistoricalUsageBucket {
        HistoricalUsageBucket {
            day,
            hour: None,
            tokens: cate_protocol::agent_rpc::LiveUsageModel {
                model: model.into(),
                uncached_input: 10,
                cache_read: 0,
                cache_write: 0,
                output: 5,
                reasoning: 0,
            },
            cost: None,
        }
    }

    #[test]
    fn overview_reads_every_agent_in_turn_and_continues_paused_scans() {
        let mut usage = WorkspaceUsage::default();
        let first = reading(&mut usage);
        // A paused scan continues with the runtime's handle, same agent.
        let next = usage
            .complete(Ok(HistoricalUsageReply::Progress { scan: 41 }))
            .unwrap();
        assert_eq!(
            next,
            HistoricalUsageRequest {
                scan: Some(41),
                ..first.clone()
            }
        );
        usage.pending = Some(next);
        let mut providers = vec![first.provider];
        let mut next = usage.complete(Ok(HistoricalUsageReply::Complete {
            buckets: vec![bucket(19_995, "gpt")],
            sessions: 1,
            credit_micros: 0,
        }));
        assert!(matches!(usage.screen().state, State::Scanning(_)));
        assert_eq!(usage.screen().data().unwrap().summary.agents.len(), 1);
        let mut replies = vec![
            Err(RpcErrorCode::Gone),
            Err(RpcErrorCode::Internal),
            Ok(HistoricalUsageReply::Complete {
                buckets: vec![bucket(19_999, "glm")],
                sessions: 1,
                credit_micros: 0,
            }),
            Ok(HistoricalUsageReply::Complete {
                buckets: vec![],
                sessions: 0,
                credit_micros: 0,
            }),
            Ok(HistoricalUsageReply::Complete {
                buckets: vec![],
                sessions: 1,
                credit_micros: 500_000,
            }),
        ]
        .into_iter();
        while let Some(request) = next {
            assert_eq!(request.scan, None);
            assert_eq!((request.end_day, request.days), (first.end_day, first.days));
            providers.push(request.provider);
            usage.pending = Some(request);
            next = usage.complete(replies.next().unwrap());
        }
        assert_eq!(providers, HISTORICAL_USAGE_PROVIDERS);
        let State::Complete(data) = &usage.screen().state else {
            panic!("the read did not finish");
        };
        // No history (Gone) is not a failure; other errors are reported.
        assert_eq!(data.unavailable, vec![HISTORICAL_USAGE_PROVIDERS[2]]);
        let agents: Vec<_> = data
            .summary
            .agents
            .iter()
            .map(|(agent, _)| *agent)
            .collect();
        assert_eq!(agents, [AgentProvider::Codex, AgentProvider::Grok]);
        assert_eq!(data.summary.unpriced_buckets, 2);
        assert_eq!(data.kiro_credits, Some((500_000, 1)));
        assert_eq!(
            kiro_note(500_000, 1),
            "Kiro records credits, not tokens: 0.50 credits across 1 session."
        );
        assert_eq!(kiro_note(0, 0), "Kiro records credits, not tokens.");
    }

    #[test]
    fn limits_show_on_request_refresh_and_forget_on_close() {
        let mut usage = WorkspaceUsage::default();
        // Closed, the overview ignores the switch.
        usage.act(None, UsageIntent::ShowLimits(true));
        assert!(!usage.screen().limits_shown);
        usage.act(None, UsageIntent::Toggle);
        usage.act(None, UsageIntent::ShowLimits(true));
        assert!(usage.screen().limits_shown);
        usage.screen.limits = limits_state(
            Ok(vec![cate_protocol::terminal_rpc::AgentLimits {
                provider: AgentProvider::Codex,
                plan: None,
                windows: Vec::new(),
                reset_credits: None,
                unavailable: None,
            }]),
            Timestamp::from_millisecond(1_000).unwrap(),
        );
        assert!(matches!(
            usage.screen().limits,
            limits::LimitsState::Ready {
                checked_at_ms: 1_000,
                ..
            }
        ));
        // A refresh while limits show reads them again, not the history.
        let history = usage.screen().state.clone();
        usage.act(None, UsageIntent::Refresh);
        assert_eq!(usage.screen().limits, limits::LimitsState::Idle);
        assert!(usage.screen().state == history);
        // A read in flight is not restarted.
        usage.screen.limits = limits::LimitsState::Reading;
        usage.act(None, UsageIntent::ShowLimits(false));
        usage.act(None, UsageIntent::ShowLimits(true));
        assert_eq!(usage.screen().limits, limits::LimitsState::Reading);
        usage.screen.limits = limits_state(
            Err(RpcErrorCode::Unauthorized),
            Timestamp::from_millisecond(0).unwrap(),
        );
        assert_eq!(
            limits::status(&usage.screen().limits),
            Some("Workspace trust is required to read limits.")
        );
        usage.act(None, UsageIntent::Toggle);
        assert_eq!(usage.screen().limits, limits::LimitsState::Idle);
    }

    #[test]
    fn overview_stops_without_trust_and_drops_retired_replies() {
        let mut usage = WorkspaceUsage::default();
        reading(&mut usage);
        assert_eq!(usage.complete(Err(RpcErrorCode::Unauthorized)), None);
        assert!(usage.screen().state == State::Failed(RpcErrorCode::Unauthorized));
        assert_eq!(
            status(&usage.screen().state),
            "Workspace trust is required to read usage."
        );

        let mut usage = WorkspaceUsage::default();
        reading(&mut usage);
        usage.act(None, UsageIntent::Period(UsagePeriod::Month));
        assert_eq!(
            usage.complete(Ok(HistoricalUsageReply::Complete {
                buckets: vec![bucket(19_999, "gpt")],
                sessions: 1,
                credit_micros: 0,
            })),
            None
        );
        assert!(usage.screen().state == State::Connecting);
        assert_eq!(usage.screen().period, UsagePeriod::Month);
        usage.act(None, UsageIntent::Toggle);
        assert!(usage.screen().data().is_none());
    }
}
