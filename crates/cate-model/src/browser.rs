use crate::{DocumentError, EpochId, Panel, PanelId, PanelKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const BROWSER_NEW_TAB_URL: &str = "cate://newtab";
pub const MAX_BROWSER_TABS: usize = 32;
pub const MAX_BROWSER_URL_BYTES: usize = 8192;
pub const MAX_BROWSER_VIEWPORT_SIDE: u16 = 4096;
pub const MAX_BROWSER_TITLE_BYTES: usize = 1024;
const STATE: &str = "browser";
/// The legacy page zoom steps; any factor between the ends is admitted.
pub const BROWSER_ZOOM_FACTORS: [f64; 17] = [
    0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserTab {
    pub id: u64,
    pub url: String,
    pub navigation: u64,
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Who opened the tab; none for the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opener: Option<BrowserTabOpener>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum BrowserTabOpener {
    /// An agent, by the panel it calls from.
    Caller(PanelId),
    /// A popup of the page in this tab.
    Page(u64),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserPanelState {
    pub tabs: Vec<BrowserTab>,
    pub active_tab: u64,
    #[serde(default, skip_serializing_if = "BrowserViewport::is_compact")]
    pub viewport: BrowserViewport,
    #[serde(default, skip_serializing_if = "BrowserZoom::is_default")]
    pub zoom: BrowserZoom,
    last_tab: u64,
}

/// A shared page zoom factor. Stored and admitted values are finite.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BrowserZoom(f64);

impl Eq for BrowserZoom {}

impl Default for BrowserZoom {
    fn default() -> Self {
        Self(1.0)
    }
}

impl BrowserZoom {
    pub fn new(factor: f64) -> Option<Self> {
        Some(Self(factor)).filter(|zoom| zoom.valid())
    }

    pub const fn factor(self) -> f64 {
        self.0
    }

    /// The rounded percentage the Browser menu shows.
    pub fn percent(self) -> u16 {
        (self.0 * 100.0).round() as u16
    }

    /// The next legacy step in `direction`, or this zoom at either end.
    pub fn step(self, increase: bool) -> Self {
        let next = if increase {
            BROWSER_ZOOM_FACTORS.iter().find(|factor| **factor > self.0)
        } else {
            BROWSER_ZOOM_FACTORS
                .iter()
                .rev()
                .find(|factor| **factor < self.0)
        };
        next.map_or(self, |factor| Self(*factor))
    }

    pub fn valid(self) -> bool {
        (BROWSER_ZOOM_FACTORS[0]..=BROWSER_ZOOM_FACTORS[BROWSER_ZOOM_FACTORS.len() - 1])
            .contains(&self.0)
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "preset", rename_all = "camelCase", deny_unknown_fields)]
pub enum BrowserViewport {
    #[default]
    Compact,
    Mobile,
    Desktop,
    Custom {
        width: u16,
        height: u16,
    },
}

impl BrowserViewport {
    pub const fn dimensions(self) -> Option<(u16, u16)> {
        match self {
            Self::Compact => None,
            Self::Mobile => Some((390, 844)),
            Self::Desktop => Some((1280, 800)),
            Self::Custom { width, height } => Some((width, height)),
        }
    }

    pub fn valid(self) -> bool {
        self.dimensions().is_none_or(|(width, height)| {
            (1..=MAX_BROWSER_VIEWPORT_SIDE).contains(&width)
                && (1..=MAX_BROWSER_VIEWPORT_SIDE).contains(&height)
        })
    }

    fn is_compact(&self) -> bool {
        *self == Self::Compact
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserTitleLease {
    pub epoch: EpochId,
    pub sequence: u64,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BrowserTabOperation {
    Open {
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opener: Option<BrowserTabOpener>,
    },
    /// Closes every tab this agent opened.
    CloseOpenedBy {
        caller: PanelId,
    },
    Select {
        tab: u64,
    },
    Close {
        tab: u64,
    },
    Navigate {
        tab: u64,
        expected_navigation: u64,
        url: String,
    },
    SetTitle {
        tab: u64,
        expected_navigation: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<BrowserTitleLease>,
        title: Option<String>,
    },
    SetPinned {
        tab: u64,
        pinned: bool,
    },
    SetViewport {
        expected: BrowserViewport,
        viewport: BrowserViewport,
    },
    SetZoom {
        zoom: BrowserZoom,
    },
}

impl BrowserPanelState {
    pub fn from_panel(panel: &Panel) -> Result<Self, DocumentError> {
        if panel.kind != PanelKind::Browser {
            return Err(invalid("browser tab command requires a browser panel"));
        }
        Self::from_fields(&panel.fields)
    }

    fn from_fields(fields: &BTreeMap<String, Value>) -> Result<Self, DocumentError> {
        let state = match fields.len() {
            0 => Self::initial(BROWSER_NEW_TAB_URL.to_owned()),
            1 => match fields.get(STATE) {
                Some(value) => serde_json::from_value(value.clone())
                    .map_err(|_| invalid("invalid browser panel state"))?,
                None => Self::initial(
                    fields
                        .get("url")
                        .and_then(Value::as_str)
                        .ok_or_else(|| invalid("invalid browser panel fields"))?
                        .to_owned(),
                ),
            },
            _ => return Err(invalid("invalid browser panel fields")),
        };
        state.validate()?;
        Ok(state)
    }

    fn initial(url: String) -> Self {
        Self {
            tabs: vec![BrowserTab {
                opener: None,
                id: 1,
                url,
                navigation: 0,
                pinned: false,
                title: None,
            }],
            active_tab: 1,
            viewport: BrowserViewport::Compact,
            zoom: BrowserZoom::default(),
            last_tab: 1,
        }
    }

    fn validate(&self) -> Result<(), DocumentError> {
        let mut seen = BTreeSet::new();
        if !self.viewport.valid() {
            return Err(invalid("invalid browser viewport dimensions"));
        }
        if !self.zoom.valid() {
            return Err(invalid("invalid browser page zoom"));
        }
        if self.tabs.is_empty()
            || self.tabs.len() > MAX_BROWSER_TABS
            || self.tabs.iter().any(|tab| {
                tab.id == 0
                    || tab.id > self.last_tab
                    || !seen.insert(tab.id)
                    || !valid_url(&tab.url)
                    || tab
                        .title
                        .as_deref()
                        .is_some_and(|title| !valid_browser_title(title))
            })
            || !seen.contains(&self.active_tab)
            || self
                .tabs
                .windows(2)
                .any(|pair| !pair[0].pinned && pair[1].pinned)
        {
            return Err(invalid("invalid browser tab collection"));
        }
        Ok(())
    }

    pub(crate) fn edit(
        panel: &mut Panel,
        operation: &BrowserTabOperation,
    ) -> Result<(), DocumentError> {
        let mut state = Self::from_panel(panel)?;
        match operation {
            BrowserTabOperation::Open { url, opener } => {
                let url = url.as_deref().unwrap_or(BROWSER_NEW_TAB_URL);
                state.open(url, opener.clone())?;
            }
            BrowserTabOperation::CloseOpenedBy { caller } => {
                let opener = Some(BrowserTabOpener::Caller(caller.clone()));
                let theirs: Vec<u64> = state
                    .tabs
                    .iter()
                    .filter(|tab| tab.opener == opener)
                    .map(|tab| tab.id)
                    .collect();
                for tab in theirs {
                    state.close(tab)?;
                }
            }
            BrowserTabOperation::Select { tab } => {
                state.tab_index(*tab)?;
                state.active_tab = *tab;
            }
            BrowserTabOperation::Close { tab } => state.close(*tab)?,
            BrowserTabOperation::Navigate {
                tab,
                expected_navigation,
                url,
            } => {
                let target = state.navigation_tab(*tab, *expected_navigation)?;
                if !valid_url(url) {
                    return Err(invalid("invalid browser navigation URL"));
                }
                target.navigation = target
                    .navigation
                    .checked_add(1)
                    .ok_or_else(|| invalid("browser navigation counter exhausted"))?;
                target.url.clone_from(url);
                target.title = None;
            }
            BrowserTabOperation::SetTitle {
                tab,
                expected_navigation,
                title,
                ..
            } => {
                let target = state.navigation_tab(*tab, *expected_navigation)?;
                if title
                    .as_deref()
                    .is_some_and(|title| !valid_browser_title(title))
                {
                    return Err(invalid("invalid browser tab title"));
                }
                target.title.clone_from(title);
            }
            BrowserTabOperation::SetPinned { tab, pinned } => {
                let index = state.tab_index(*tab)?;
                state.tabs[index].pinned = *pinned;
                state.tabs.sort_by_key(|tab| !tab.pinned);
            }
            BrowserTabOperation::SetViewport { expected, viewport } => {
                if state.viewport != *expected {
                    return Err(invalid("browser viewport changed"));
                }
                if !viewport.valid() {
                    return Err(invalid("invalid browser viewport dimensions"));
                }
                state.viewport = *viewport;
            }
            BrowserTabOperation::SetZoom { zoom } => {
                if !zoom.valid() {
                    return Err(invalid("browser page zoom is out of range"));
                }
                state.zoom = *zoom;
            }
        }
        let value =
            serde_json::to_value(state).map_err(|_| invalid("could not encode browser panel"))?;
        panel.fields = BTreeMap::from([(STATE.into(), value)]);
        Ok(())
    }

    fn tab_index(&self, id: u64) -> Result<usize, DocumentError> {
        self.tabs
            .iter()
            .position(|tab| tab.id == id)
            .ok_or_else(|| invalid("browser tab does not exist"))
    }

    fn navigation_tab(
        &mut self,
        id: u64,
        expected_navigation: u64,
    ) -> Result<&mut BrowserTab, DocumentError> {
        let index = self.tab_index(id)?;
        let tab = &mut self.tabs[index];
        if tab.navigation != expected_navigation {
            return Err(invalid("browser navigation changed"));
        }
        Ok(tab)
    }

    fn close(&mut self, tab: u64) -> Result<(), DocumentError> {
        let index = self.tab_index(tab)?;
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.open(BROWSER_NEW_TAB_URL, None)?;
        } else if self.active_tab == tab {
            self.active_tab = self.tabs[index.min(self.tabs.len() - 1)].id;
        }
        Ok(())
    }

    fn open(&mut self, url: &str, opener: Option<BrowserTabOpener>) -> Result<(), DocumentError> {
        if self.tabs.len() == MAX_BROWSER_TABS || !valid_url(url) {
            return Err(invalid("invalid browser URL or tab limit reached"));
        }
        let id = self
            .last_tab
            .checked_add(1)
            .ok_or_else(|| invalid("browser tab IDs exhausted"))?;
        self.last_tab = id;
        self.tabs.push(BrowserTab {
            id,
            url: url.to_owned(),
            navigation: 0,
            pinned: false,
            title: None,
            opener,
        });
        self.active_tab = id;
        Ok(())
    }
}

pub(crate) fn validate_initial_panel(panel: &Panel) -> Result<(), DocumentError> {
    if panel.kind == PanelKind::Browser {
        if panel.fields.contains_key(STATE) {
            return Err(invalid("browser panel creation requires initial fields"));
        }
        validate_fields(&panel.fields)?;
    }
    Ok(())
}

pub(crate) fn validate_fields(fields: &BTreeMap<String, Value>) -> Result<(), DocumentError> {
    BrowserPanelState::from_fields(fields).map(|_| ())
}

fn valid_url(url: &str) -> bool {
    if url.len() > MAX_BROWSER_URL_BYTES
        || url
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return false;
    }
    if matches!(
        url,
        BROWSER_NEW_TAB_URL | "chrome://history/" | "chrome://password-manager/passwords"
    ) {
        return true;
    }
    url.split_once("://").is_some_and(|(scheme, target)| {
        (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && target
                .split(['/', '?', '#'])
                .next()
                .is_some_and(|authority| !authority.is_empty())
    })
}

pub fn valid_browser_title(title: &str) -> bool {
    !title.is_empty()
        && title.len() <= MAX_BROWSER_TITLE_BYTES
        && !title.chars().any(char::is_control)
}

fn invalid(message: &'static str) -> DocumentError {
    DocumentError::InvalidOperation(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn browser_viewport_restores_legacy_compact_state_and_checks_encoded_dimensions() {
        let mut old = json!({
            "tabs": [{"id": 1, "url": BROWSER_NEW_TAB_URL, "navigation": 0, "pinned": false}],
            "activeTab": 1,
            "lastTab": 1,
        });
        let read =
            |stored| BrowserPanelState::from_fields(&BTreeMap::from([(STATE.into(), stored)]));
        let restored = read(old.clone()).unwrap();
        assert_eq!(restored.viewport, BrowserViewport::Compact);
        assert_eq!(serde_json::to_value(restored).unwrap(), old);
        assert_eq!(BrowserViewport::Desktop.dimensions(), Some((1280, 800)));
        old["viewport"] = json!({"preset": "custom", "width": 800, "height": 600});
        assert_eq!(
            read(old.clone()).unwrap().viewport.dimensions(),
            Some((800, 600))
        );
        old["viewport"]["width"] = json!(4097);
        assert!(read(old).is_err());
    }

    #[test]
    fn browser_page_zoom_is_shared_state_within_the_legacy_range() {
        let mut panel = Panel {
            kind: PanelKind::Browser,
            title: "Browser".into(),
            canvas: None,
            worktree: None,
            fields: BTreeMap::new(),
        };
        let set = |panel: &mut Panel, zoom: f64| {
            let operation: BrowserTabOperation =
                serde_json::from_value(json!({"kind": "setZoom", "zoom": zoom})).unwrap();
            BrowserPanelState::edit(panel, &operation)
        };
        set(&mut panel, 1.5).unwrap();
        let state = BrowserPanelState::from_panel(&panel).unwrap();
        assert_eq!((state.zoom.factor(), state.zoom.percent()), (1.5, 150));
        assert_eq!(state.zoom.step(false).factor(), 1.25);
        assert!(set(&mut panel, 9.0).is_err());
        assert!(set(&mut panel, 0.2).is_err());
        assert_eq!(
            BrowserPanelState::from_panel(&panel).unwrap().zoom,
            state.zoom
        );
        set(&mut panel, 1.0).unwrap();
        assert!(
            !panel.fields[STATE]
                .as_object()
                .unwrap()
                .contains_key("zoom")
        );
        let zoom = BrowserZoom::default();
        assert_eq!(BrowserZoom::new(5.0).unwrap().step(true).factor(), 5.0);
        assert_eq!(BrowserZoom::new(0.25).unwrap().step(false).factor(), 0.25);
        assert_eq!(zoom.step(true).percent(), 110);
    }
}
