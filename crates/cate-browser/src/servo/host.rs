use super::SurfaceMode;
use cate_protocol::browser_host::{
    ADOPT_PAGE_FRAME, ANSWER_PAGE_DIALOG, ANSWER_PAGE_FILES, ANSWER_PAGE_REQUEST, CAPTURE_PAGE,
    CLICK_PAGE, CLICK_PDF_LINK, COPY_PDF_TEXT, EVALUATE_PAGE_SCRIPT, FORCE_RELOAD_PAGE,
    GET_PAGE_FAVICON, GET_PAGE_HISTORY, KEY_PAGE, MAX_PAGE_ANSWER_BYTES, MAX_PAGE_FILE_NAME_BYTES,
    MAX_PAGE_FILES, MAX_PAGE_FILES_BYTES, MAX_PAGE_KEY_TEXT_BYTES, MAX_PAGE_MOUSE_EVENTS,
    MAX_PAGE_SCRIPT_BYTES, MAX_PAGE_SCRIPT_RESULT_BYTES, MOUSE_PAGE, OPEN_PAGE_SLOT,
    PAGE_CLICK_BYTES, PAGE_CONTROL, PAGE_FRAME_HEADER_BYTES, PAGE_KEY_HEADER_BYTES,
    PAGE_MOUSE_BYTES, PAGE_SCROLL_BYTES, PAGE_SLOT_BYTES, PAGE_STATE, PDF_ORIGIN_BYTES,
    POINTER_PAGE, PRESS_PAGE_KEY, PROBE_SURFACE, PULL_CHANGED_PAGE_FRAME, PULL_CHANGED_PDF_FRAME,
    PULL_PAGE_FRAME, PULL_PDF_FRAME, PULL_PROBE_FRAME, PageAnswer, PageClickRequest,
    PageFrameRequest, PageHistoryDirection, PageKey, PageKeyHeader, PageMouse, PagePointer,
    PageScrollRequest, ProbeFrameStatus, RELEASE_PROBE_FRAME, RELOAD_PAGE, RETIRE_PAGE_SLOT,
    SCROLL_PAGE, SELECT_PAGE_SLOT, SELECT_PDF_TEXT, SET_PAGE_ZOOM, STOP_PAGE, TAKE_OPENED_PAGE,
    TRAVERSE_PAGE_HISTORY,
};
use std::{
    cell::RefCell,
    ffi::OsString,
    io::{self, Read, Write},
    num::NonZeroU64,
    path::Path,
    rc::Rc,
};
use url::Url;

#[path = "page_slots.rs"]
mod page_slots;
use page_slots::{FrameLease, PageSlots, SlotError};

#[path = "pdf_interaction.rs"]
mod pdf_interaction;

#[path = "key_press.rs"]
mod key_press;

#[cfg(feature = "servo-test-probes")]
#[path = "test_reach.rs"]
mod test_reach;

#[cfg(feature = "servo-frame-probe")]
#[path = "frame.rs"]
mod frame;

#[cfg(any(
    all(test, feature = "servo-frame-probe"),
    all(target_os = "macos", feature = "servo-page-routing")
))]
#[path = "pdf_route.rs"]
mod pdf_route;

#[cfg(not(feature = "servo-frame-probe"))]
pub(super) fn run(_: impl Iterator<Item = OsString>) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the Servo frame probe requires an isolated renderer candidate",
    ))
}

#[cfg(feature = "servo-frame-probe")]
pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let profile = match (args.next(), args.next(), args.next()) {
        (Some(flag), Some(profile), None)
            if flag == "--profile" && Path::new(&profile).is_absolute() =>
        {
            profile
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--servo-frame-probe requires --profile with an absolute private directory",
            ));
        }
    };
    let profile = Path::new(&profile);
    let _lock = super::lock_profile(profile)?;
    frame::run(profile)
}

pub(super) const fn supports_transfer() -> bool {
    cfg!(all(target_os = "macos", feature = "servo-native-surface"))
}

/// The explicit surface-probe mode is a test hook, absent from release hosts.
pub(super) const fn supports_probe_transfer() -> bool {
    supports_transfer() && cfg!(feature = "servo-test-probes")
}

pub(super) const fn supports_page_transfer() -> bool {
    cfg!(all(target_os = "macos", feature = "servo-page-routing"))
}

pub(super) const fn supports_document_titles() -> bool {
    cfg!(all(
        target_os = "macos",
        feature = "servo-main-resource-outcome"
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PageFrameMode {
    Snapshot,
    Changed,
    Adopt,
}

#[derive(Clone, PartialEq, Eq)]
enum PageTarget {
    Web(Url),
    Pdf([u8; PDF_ORIGIN_BYTES]),
}

enum PageFrameOutcome {
    Published,
    Stale,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    Unchanged,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    Navigation(Url),
}

#[derive(Default)]
struct PageState {
    request: Option<(u64, PageTarget)>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    renderer: frame::LivePage,
}

impl PageState {
    fn reject_input(&self, navigation: u64) -> Option<ProbeFrameStatus> {
        match &self.request {
            Some((current, _)) if *current == navigation => None,
            Some(_) => Some(ProbeFrameStatus::Stale),
            None => Some(ProbeFrameStatus::Unavailable),
        }
    }
}

#[derive(Default)]
pub(super) struct Transfer {
    legacy: bool,
    lease: FrameLease,
    page: PageState,
    slots: PageSlots<PageState>,
    slots_enabled: bool,
    #[cfg(all(target_os = "macos", feature = "servo-native-surface"))]
    renderer: frame::LiveProbe,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    dial: Option<super::page_dial::Endpoint>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    environment: Option<Rc<frame::RenderEnvironment>>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    pdf: Option<Rc<RefCell<super::pdf::PdfResources>>>,
}

impl Transfer {
    pub(super) fn for_mode(
        mode: SurfaceMode,
        pdf: Option<Rc<RefCell<super::pdf::PdfResources>>>,
    ) -> Self {
        if let SurfaceMode::Pages(dial) = mode {
            #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
            return Self {
                dial: Some(dial),
                pdf,
                slots_enabled: supports_document_titles(),
                ..Self::default()
            };
            #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
            let _ = dial;
        }
        let _ = pdf;
        Self::default()
    }

    pub(super) fn retire_closed_pdf(&mut self) {
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        if let Some((_, PageTarget::Pdf(origin))) = &self.page.request
            && !self.has_pdf(origin)
        {
            self.page.renderer.retire_pdf();
        }
    }

    fn has_pdf(&self, origin: &[u8; PDF_ORIGIN_BYTES]) -> bool {
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        return self
            .pdf
            .as_ref()
            .is_some_and(|pdf| pdf.borrow().matches_origin(origin));
        #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
        {
            let _ = origin;
            false
        }
    }

    pub(super) fn handles(mode: SurfaceMode, opcode: u8) -> bool {
        match mode {
            SurfaceMode::Disabled => false,
            SurfaceMode::Probe => {
                supports_probe_transfer()
                    && matches!(
                        opcode,
                        PROBE_SURFACE | PULL_PROBE_FRAME | RELEASE_PROBE_FRAME
                    )
            }
            SurfaceMode::Pages(_) => matches!(
                opcode,
                PULL_PAGE_FRAME
                    | PULL_CHANGED_PAGE_FRAME
                    | PULL_PDF_FRAME
                    | PULL_CHANGED_PDF_FRAME
                    | RELEASE_PROBE_FRAME
                    | SCROLL_PAGE
                    | CLICK_PAGE
                    | ADOPT_PAGE_FRAME
                    | KEY_PAGE
                    | PRESS_PAGE_KEY
                    | RELOAD_PAGE
                    | FORCE_RELOAD_PAGE
                    | SET_PAGE_ZOOM
                    | EVALUATE_PAGE_SCRIPT
                    | CAPTURE_PAGE
                    | POINTER_PAGE
                    | PAGE_CONTROL
                    | ANSWER_PAGE_DIALOG
                    | ANSWER_PAGE_FILES
                    | MOUSE_PAGE
                    | PAGE_STATE
                    | ANSWER_PAGE_REQUEST
                    | TAKE_OPENED_PAGE
                    | STOP_PAGE
                    | GET_PAGE_HISTORY
                    | GET_PAGE_FAVICON
                    | TRAVERSE_PAGE_HISTORY
                    | SELECT_PDF_TEXT
                    | COPY_PDF_TEXT
                    | CLICK_PDF_LINK
                    | OPEN_PAGE_SLOT
                    | SELECT_PAGE_SLOT
                    | RETIRE_PAGE_SLOT
            ),
        }
    }

    pub(super) fn control(
        &mut self,
        profile: &Path,
        opcode: u8,
        input: &mut impl Read,
        output: &mut impl Write,
    ) -> io::Result<()> {
        use ProbeFrameStatus::{Busy, Ok, Stale, Unavailable};
        if matches!(opcode, OPEN_PAGE_SLOT | SELECT_PAGE_SLOT | RETIRE_PAGE_SLOT) {
            return self.control_slot(opcode, input, output);
        }
        if opcode == STOP_PAGE {
            let mut navigation = [0; 8];
            input.read_exact(&mut navigation)?;
            let status = if self.lease.outstanding() {
                Busy
            } else {
                self.stop_page(u64::from_be_bytes(navigation))
            };
            return output.write_all(&[status as u8]);
        }
        if opcode == TAKE_OPENED_PAGE {
            let mut id = [0; 8];
            input.read_exact(&mut id)?;
            let status = if self.lease.outstanding() {
                Busy
            } else {
                self.take_opened_page(u64::from_be_bytes(id))
            };
            return output.write_all(&[status as u8]);
        }
        if matches!(opcode, SELECT_PDF_TEXT | COPY_PDF_TEXT | CLICK_PDF_LINK) {
            return self.control_pdf_interaction(opcode, input, output);
        }
        if opcode == RELEASE_PROBE_FRAME {
            let mut bytes = [0; 8];
            input.read_exact(&mut bytes)?;
            let matches = self.lease.release(u64::from_be_bytes(bytes));
            return output.write_all(&[if matches { Ok } else { Stale } as u8]);
        }
        if opcode == SCROLL_PAGE {
            let mut bytes = [0; PAGE_SCROLL_BYTES];
            input.read_exact(&mut bytes)?;
            let status = if self.lease.outstanding() {
                Busy
            } else {
                let request = PageScrollRequest::decode(bytes).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid page scroll record")
                })?;
                self.reject_selected_input(request.navigation)
                    .unwrap_or_else(|| self.scroll_page(request))
            };
            return output.write_all(&[status as u8]);
        }
        if opcode == CLICK_PAGE {
            let mut bytes = [0; PAGE_CLICK_BYTES];
            input.read_exact(&mut bytes)?;
            let status = if self.lease.outstanding() {
                Busy
            } else {
                let request = PageClickRequest::decode(bytes).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid page click record")
                })?;
                self.reject_selected_input(request.navigation)
                    .unwrap_or_else(|| self.click_page(request))
            };
            return output.write_all(&[status as u8]);
        }
        if opcode == KEY_PAGE {
            let mut bytes = [0; PAGE_KEY_HEADER_BYTES];
            input.read_exact(&mut bytes)?;
            let header = PageKeyHeader::decode(bytes).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid page key header")
            })?;
            let mut payload = [0; MAX_PAGE_KEY_TEXT_BYTES];
            let payload = &mut payload[..usize::from(header.len)];
            input.read_exact(payload)?;
            let status = if self.lease.outstanding() {
                Busy
            } else {
                let key = header.decode_key(payload).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid page key payload")
                })?;
                self.reject_selected_input(header.navigation)
                    .unwrap_or_else(|| self.key_page(header.navigation, key))
            };
            return output.write_all(&[status as u8]);
        }
        if opcode == PRESS_PAGE_KEY {
            return self.control_key_press(input, output);
        }
        if matches!(opcode, RELOAD_PAGE | FORCE_RELOAD_PAGE) {
            let mut bytes = [0; 8];
            input.read_exact(&mut bytes)?;
            let status = if self.lease.outstanding() {
                Busy
            } else {
                self.reload_page(u64::from_be_bytes(bytes), opcode == FORCE_RELOAD_PAGE)
            };
            return output.write_all(&[status as u8]);
        }
        if opcode == SET_PAGE_ZOOM {
            let mut bytes = [0; 10];
            input.read_exact(&mut bytes)?;
            let navigation = u64::from_be_bytes(bytes[..8].try_into().expect("navigation"));
            let zoom = cate_protocol::browser_host::page_zoom_factor(u16::from_be_bytes([
                bytes[8], bytes[9],
            ]))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid page zoom"))?;
            let status = if self.lease.outstanding() {
                Busy
            } else {
                self.set_page_zoom(navigation, zoom)
            };
            return output.write_all(&[status as u8]);
        }
        if opcode == EVALUATE_PAGE_SCRIPT {
            let mut header = [0; 12];
            input.read_exact(&mut header)?;
            let navigation = u64::from_be_bytes(header[..8].try_into().expect("navigation"));
            let length = u32::from_be_bytes(header[8..].try_into().expect("length")) as usize;
            if !(1..=MAX_PAGE_SCRIPT_BYTES).contains(&length) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid page script length",
                ));
            }
            let mut script = vec![0; length];
            input.read_exact(&mut script)?;
            let script = String::from_utf8(script).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "page script is not UTF-8")
            })?;
            let result = if self.lease.outstanding() {
                Err(Busy)
            } else {
                self.evaluate_page_script(navigation, &script)
            };
            return match result {
                Result::Ok(json) if json.len() <= MAX_PAGE_SCRIPT_RESULT_BYTES => {
                    output.write_all(&[Ok as u8])?;
                    output.write_all(&(json.len() as u32).to_be_bytes())?;
                    output.write_all(json.as_bytes())
                }
                Result::Ok(_) => output.write_all(&[Unavailable as u8]),
                Err(status) => output.write_all(&[status as u8]),
            };
        }
        if matches!(
            opcode,
            POINTER_PAGE
                | PAGE_CONTROL
                | ANSWER_PAGE_DIALOG
                | ANSWER_PAGE_FILES
                | MOUSE_PAGE
                | PAGE_STATE
                | ANSWER_PAGE_REQUEST
        ) {
            return self.control_page_controls(profile, opcode, input, output);
        }
        if opcode == CAPTURE_PAGE {
            let mut navigation = [0; 8];
            input.read_exact(&mut navigation)?;
            let result = if self.lease.outstanding() {
                Err(Busy)
            } else {
                self.capture_page(u64::from_be_bytes(navigation))
            };
            return match result {
                Result::Ok((width, height, pixels)) => {
                    output.write_all(&[Ok as u8])?;
                    output.write_all(&width.to_be_bytes())?;
                    output.write_all(&height.to_be_bytes())?;
                    output.write_all(&pixels)
                }
                Err(status) => output.write_all(&[status as u8]),
            };
        }
        if matches!(opcode, GET_PAGE_HISTORY | TRAVERSE_PAGE_HISTORY) {
            let mut navigation = [0; 8];
            input.read_exact(&mut navigation)?;
            let navigation = u64::from_be_bytes(navigation);
            let direction = if opcode == TRAVERSE_PAGE_HISTORY {
                let mut direction = [0];
                input.read_exact(&mut direction)?;
                Some(PageHistoryDirection::decode(direction[0]).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid history direction")
                })?)
            } else {
                None
            };
            if self.lease.outstanding() {
                return output.write_all(&[Busy as u8]);
            }
            let Some(state) = self.slots.selected_mut(&mut self.page) else {
                return output.write_all(&[Stale as u8]);
            };
            if let Some(status) = state.reject_input(navigation) {
                return output.write_all(&[status as u8]);
            }
            if matches!(state.request, Some((_, PageTarget::Web(_)))) {
                #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
                {
                    if let Some(direction) = direction {
                        return output
                            .write_all(&[state.renderer.traverse(navigation, direction) as u8]);
                    }
                    if let Some(history) = state.renderer.history(navigation) {
                        return output.write_all(&[Ok as u8, history.encode()]);
                    }
                }
            }
            let _ = direction;
            return output.write_all(&[Unavailable as u8]);
        }
        if opcode == GET_PAGE_FAVICON {
            let mut record = [0; 16];
            input.read_exact(&mut record)?;
            if self.lease.outstanding() {
                return output.write_all(&[Busy as u8]);
            }
            let navigation = u64::from_be_bytes(record[..8].try_into().expect("navigation"));
            if let Some(status) = self.reject_selected_input(navigation) {
                return output.write_all(&[status as u8]);
            }
            #[cfg(all(target_os = "macos", feature = "servo-scoped-favicon"))]
            if let Some(state) = self.slots.selected(&self.page) {
                let revision = u64::from_be_bytes(record[8..].try_into().expect("revision"));
                let (current, icon) = match state.renderer.favicon(navigation) {
                    Result::Ok(observation) => observation,
                    Err(status) => return output.write_all(&[status as u8]),
                };
                if current == revision || current == 0 {
                    return output.write_all(&[ProbeFrameStatus::Unchanged as u8]);
                }
                let icon = icon.filter(|icon| {
                    icon.rgba.len() == cate_protocol::browser_host::PAGE_FAVICON_BYTES
                        && [&icon.page_url, &icon.request_url, &icon.response_url]
                            .into_iter()
                            .all(|url| {
                                cate_protocol::browser_host::valid_page_navigation_url(url.as_str())
                            })
                });
                output.write_all(&[Ok as u8])?;
                output.write_all(&current.to_be_bytes())?;
                output.write_all(&[u8::from(icon.is_some())])?;
                if let Some(icon) = icon {
                    for url in [&icon.page_url, &icon.request_url, &icon.response_url] {
                        let bytes = url.as_str().as_bytes();
                        let size = u16::try_from(bytes.len()).expect("bounded favicon URL");
                        output.write_all(&size.to_be_bytes())?;
                        output.write_all(bytes)?;
                    }
                    output.write_all(&icon.rgba)?;
                }
                return io::Result::Ok(());
            }
            return output.write_all(&[Unavailable as u8]);
        }
        let page_mode = match opcode {
            PULL_PAGE_FRAME | PULL_PDF_FRAME => Some(PageFrameMode::Snapshot),
            PULL_CHANGED_PAGE_FRAME | PULL_CHANGED_PDF_FRAME => Some(PageFrameMode::Changed),
            ADOPT_PAGE_FRAME => Some(PageFrameMode::Adopt),
            _ => None,
        };
        let page = if matches!(opcode, PULL_PDF_FRAME | PULL_CHANGED_PDF_FRAME) {
            let (request, origin) = read_pdf_page(input)?;
            Some((request, PageTarget::Pdf(origin), true))
        } else {
            page_mode
                .map(|_| {
                    read_page(input)
                        .map(|(request, url, canonical)| (request, PageTarget::Web(url), canonical))
                })
                .transpose()?
        };
        let legacy = opcode == PROBE_SURFACE;
        if self.legacy || self.lease.outstanding() || (legacy && self.lease.last_sequence() != 0) {
            return output.write_all(&[Busy as u8]);
        }
        if let Some((request, target, canonical)) = &page {
            if let PageTarget::Pdf(origin) = target
                && (!self.slots.implicit_selected() || !self.has_pdf(origin))
            {
                return output.write_all(&[Stale as u8]);
            }
            let Some(state) = self.slots.selected_mut(&mut self.page) else {
                return output.write_all(&[Stale as u8]);
            };
            if page_mode == Some(PageFrameMode::Adopt)
                && (!*canonical
                    || state
                        .request
                        .as_ref()
                        .and_then(|(generation, _)| generation.checked_add(1))
                        != Some(request.navigation))
            {
                return output.write_all(&[Stale as u8]);
            }
            if let Some((navigation, current)) = &state.request
                && (request.navigation < *navigation
                    || (request.navigation == *navigation && target != current))
            {
                return output.write_all(&[Stale as u8]);
            }
            if page_mode != Some(PageFrameMode::Adopt)
                && state
                    .request
                    .as_ref()
                    .is_none_or(|(navigation, _)| request.navigation > *navigation)
            {
                state.request = Some((request.navigation, target.clone()));
            }
        }
        let sequence = self
            .lease
            .next_sequence()
            .ok_or_else(|| io::Error::other("probe frame sequence exhausted"))?;
        self.legacy = legacy;
        let published = match (&page, page_mode) {
            (Some((request, target, _)), Some(mode)) => {
                self.publish_page(profile, *request, target, sequence.get(), mode)
            }
            _ => self
                .publish(profile, (!legacy).then_some(sequence.get()))
                .map(|()| PageFrameOutcome::Published),
        };
        let (success, title) = match published {
            Result::Ok(PageFrameOutcome::Published) => {
                let loaded = matches!(&page, Some((request, PageTarget::Web(url), true))
                    if self.document_loaded(request.navigation, url));
                if let (Some((request, target, _)), Some(PageFrameMode::Adopt)) = (page, page_mode)
                    && let Some(state) = self.slots.selected_mut(&mut self.page)
                {
                    state.request = Some((request.navigation, target));
                }
                let title = if loaded { self.document_title() } else { None };
                let status = if title.is_some() {
                    ProbeFrameStatus::DocumentTitle
                } else if loaded {
                    ProbeFrameStatus::DocumentLoaded
                } else {
                    Ok
                };
                (status, title)
            }
            Result::Ok(PageFrameOutcome::Stale) => return output.write_all(&[Stale as u8]),
            #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
            Result::Ok(PageFrameOutcome::Unchanged) => {
                return output.write_all(&[ProbeFrameStatus::Unchanged as u8]);
            }
            #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
            Result::Ok(PageFrameOutcome::Navigation(url)) => {
                let length = u16::try_from(url.as_str().len()).expect("bounded navigation URL");
                output.write_all(&[ProbeFrameStatus::Navigation as u8])?;
                output.write_all(&length.to_be_bytes())?;
                return output.write_all(url.as_str().as_bytes());
            }
            Err(error) => {
                eprintln!("cate-browser-host: IOSurface publication failed: {error}");
                return output.write_all(&[Unavailable as u8]);
            }
        };
        output.write_all(&[success as u8])?;
        if !legacy {
            output.write_all(&sequence.get().to_be_bytes())?;
            if let Some(title) = title {
                let length = u16::try_from(title.len()).expect("bounded page title");
                output.write_all(&length.to_be_bytes())?;
                output.write_all(title.as_bytes())?;
            }
            if !self.lease.publish(sequence) {
                return Err(io::Error::other(
                    "probe frame lease changed during publication",
                ));
            }
        }
        io::Result::Ok(())
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn stop_page(&mut self, navigation: u64) -> ProbeFrameStatus {
        match self.slots.selected_mut(&mut self.page) {
            Some(state) => state.renderer.stop(navigation),
            None => ProbeFrameStatus::Stale,
        }
    }

    #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
    fn stop_page(&mut self, _: u64) -> ProbeFrameStatus {
        ProbeFrameStatus::Unavailable
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn take_opened_page(&mut self, id: u64) -> ProbeFrameStatus {
        let page = self
            .slots
            .pages()
            .find_map(|state| state.renderer.give_opened(id));
        let Some(page) = page.or_else(|| self.page.renderer.give_opened(id)) else {
            return ProbeFrameStatus::Stale;
        };
        match self.slots.selected_mut(&mut self.page) {
            Some(state) => state.renderer.take_opened(page),
            None => ProbeFrameStatus::Stale,
        }
    }

    #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
    fn take_opened_page(&mut self, _: u64) -> ProbeFrameStatus {
        ProbeFrameStatus::Unavailable
    }

    fn control_slot(
        &mut self,
        opcode: u8,
        input: &mut impl Read,
        output: &mut impl Write,
    ) -> io::Result<()> {
        use ProbeFrameStatus::{Busy, Ok, Stale, Unavailable};
        let mut bytes = [0; PAGE_SLOT_BYTES];
        if opcode != OPEN_PAGE_SLOT {
            input.read_exact(&mut bytes)?;
        }
        if !self.slots_enabled {
            return output.write_all(&[Unavailable as u8]);
        }
        if self.lease.outstanding() {
            return output.write_all(&[Busy as u8]);
        }
        if opcode == OPEN_PAGE_SLOT {
            return match self.slots.open(&self.lease, PageState::default) {
                Result::Ok(id) => {
                    output.write_all(&[Ok as u8])?;
                    output.write_all(&id.get().to_be_bytes())
                }
                Err(error) => output.write_all(&[slot_status(error) as u8]),
            };
        }
        let id = NonZeroU64::new(u64::from_be_bytes(bytes));
        let result = match (opcode, id) {
            (SELECT_PAGE_SLOT, Some(id)) => self.slots.select(&self.lease, id),
            (SELECT_PAGE_SLOT, None) => self.slots.select_implicit(&self.lease),
            (RETIRE_PAGE_SLOT, Some(id)) => self.slots.retire(&self.lease, id).map(drop),
            _ => return output.write_all(&[Stale as u8]),
        };
        output.write_all(&[result.map_or_else(slot_status, |()| Ok) as u8])
    }

    fn reject_selected_input(&self, navigation: u64) -> Option<ProbeFrameStatus> {
        self.slots
            .selected(&self.page)
            .map_or(Some(ProbeFrameStatus::Stale), |state| {
                state.reject_input(navigation)
            })
    }

    fn document_title(&self) -> Option<&str> {
        #[cfg(all(target_os = "macos", feature = "servo-main-resource-outcome"))]
        {
            self.slots.selected(&self.page)?.renderer.document_title()
        }
        #[cfg(not(all(target_os = "macos", feature = "servo-main-resource-outcome")))]
        {
            None
        }
    }

    fn document_loaded(&self, navigation: u64, url: &Url) -> bool {
        #[cfg(all(target_os = "macos", feature = "servo-main-resource-outcome"))]
        {
            self.slots
                .selected(&self.page)
                .is_some_and(|state| state.renderer.document_loaded(navigation, url))
        }
        #[cfg(not(all(target_os = "macos", feature = "servo-main-resource-outcome")))]
        {
            let _ = (navigation, url);
            false
        }
    }

    #[cfg(all(target_os = "macos", feature = "servo-native-surface"))]
    fn publish(&mut self, profile: &Path, sequence: Option<u64>) -> io::Result<()> {
        self.renderer.transfer(profile, sequence)
    }

    #[cfg(not(all(target_os = "macos", feature = "servo-native-surface")))]
    fn publish(&mut self, _: &Path, _: Option<u64>) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn publish_page(
        &mut self,
        profile: &Path,
        request: PageFrameRequest,
        target: &PageTarget,
        sequence: u64,
        mode: PageFrameMode,
    ) -> io::Result<PageFrameOutcome> {
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        {
            let Some(dial) = self.dial else {
                return if mode == PageFrameMode::Adopt {
                    Ok(PageFrameOutcome::Stale)
                } else {
                    Err(io::ErrorKind::NotConnected.into())
                };
            };
            let (url, route) = match target {
                PageTarget::Web(url) => (url.clone(), None),
                PageTarget::Pdf(origin) => {
                    let resources = self.pdf.as_ref().ok_or(io::ErrorKind::NotConnected)?;
                    let route = pdf_route::PdfRoute::new(resources.clone(), *origin)?;
                    (route.url().clone(), Some(route))
                }
            };
            if mode == PageFrameMode::Adopt && self.environment.is_none() {
                return Ok(PageFrameOutcome::Stale);
            }
            let environment = self.environment.get_or_insert_with(|| {
                #[cfg(feature = "servo-test-probes")]
                test_reach::attempt(profile);
                frame::RenderEnvironment::routed(profile, dial)
            });
            let Some(state) = self.slots.selected_mut(&mut self.page) else {
                return Ok(PageFrameOutcome::Stale);
            };
            state
                .renderer
                .transfer_in(environment, request, &url, sequence, mode, route)
        }
        #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
        {
            let _ = (profile, request, target, sequence);
            if mode == PageFrameMode::Adopt {
                Ok(PageFrameOutcome::Stale)
            } else {
                Err(io::ErrorKind::Unsupported.into())
            }
        }
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn scroll_page(&self, request: PageScrollRequest) -> ProbeFrameStatus {
        self.slots
            .selected(&self.page)
            .map_or(ProbeFrameStatus::Stale, |state| {
                state.renderer.scroll(request)
            })
    }

    #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
    fn scroll_page(&self, _: PageScrollRequest) -> ProbeFrameStatus {
        ProbeFrameStatus::Unavailable
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn click_page(&self, request: PageClickRequest) -> ProbeFrameStatus {
        self.slots
            .selected(&self.page)
            .map_or(ProbeFrameStatus::Stale, |state| {
                state.renderer.click(request)
            })
    }

    #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
    fn click_page(&self, _: PageClickRequest) -> ProbeFrameStatus {
        ProbeFrameStatus::Unavailable
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn key_page(&self, navigation: u64, key: PageKey) -> ProbeFrameStatus {
        self.slots
            .selected(&self.page)
            .map_or(ProbeFrameStatus::Stale, |state| {
                state.renderer.key(navigation, key)
            })
    }

    #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
    fn key_page(&self, _: u64, _: PageKey) -> ProbeFrameStatus {
        ProbeFrameStatus::Unavailable
    }

    fn reload_page(&mut self, navigation: u64, bypass_cache: bool) -> ProbeFrameStatus {
        let Some(state) = self.slots.selected_mut(&mut self.page) else {
            return ProbeFrameStatus::Stale;
        };
        if let Some(status) = state.reject_input(navigation) {
            return status;
        }
        if !matches!(&state.request, Some((_, PageTarget::Web(_)))) {
            return ProbeFrameStatus::Unavailable;
        }
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        return state.renderer.reload(navigation, bypass_cache);
        #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
        {
            let _ = bypass_cache;
            ProbeFrameStatus::Unavailable
        }
    }

    /// Applies to the selected web page now and to its later documents.
    fn set_page_zoom(&mut self, navigation: u64, zoom: f32) -> ProbeFrameStatus {
        let Some(state) = self.slots.selected_mut(&mut self.page) else {
            return ProbeFrameStatus::Stale;
        };
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        if navigation == 0 {
            state.renderer.zoom_next_frame(zoom);
            return ProbeFrameStatus::Ok;
        }
        if let Some(status) = state.reject_input(navigation) {
            return status;
        }
        if !matches!(&state.request, Some((_, PageTarget::Web(_)))) {
            return ProbeFrameStatus::Unavailable;
        }
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        return state.renderer.set_zoom(navigation, zoom);
        #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
        {
            let _ = zoom;
            ProbeFrameStatus::Unavailable
        }
    }

    fn evaluate_page_script(
        &mut self,
        navigation: u64,
        script: &str,
    ) -> Result<String, ProbeFrameStatus> {
        let Some(state) = self.slots.selected_mut(&mut self.page) else {
            return Err(ProbeFrameStatus::Stale);
        };
        if let Some(status) = state.reject_input(navigation) {
            return Err(status);
        }
        if !matches!(&state.request, Some((_, PageTarget::Web(_)))) {
            return Err(ProbeFrameStatus::Unavailable);
        }
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        return state.renderer.evaluate(navigation, script);
        #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
        {
            let _ = script;
            Err(ProbeFrameStatus::Unavailable)
        }
    }
}

impl Transfer {
    fn control_page_controls(
        &mut self,
        profile: &Path,
        opcode: u8,
        input: &mut impl Read,
        output: &mut impl Write,
    ) -> io::Result<()> {
        use ProbeFrameStatus::{Busy, Unavailable};
        let invalid = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
        let mut navigation = [0; 8];
        input.read_exact(&mut navigation)?;
        let navigation = u64::from_be_bytes(navigation);
        fn be_u32(input: &mut impl Read) -> io::Result<u32> {
            let mut bytes = [0; 4];
            input.read_exact(&mut bytes)?;
            Result::Ok(u32::from_be_bytes(bytes))
        }
        #[cfg_attr(
            not(all(target_os = "macos", feature = "servo-page-routing")),
            allow(dead_code)
        )]
        enum Request {
            Pointer(u16, u16, PagePointer),
            Controls(bool),
            Dialog(bool, Option<String>),
            Files(Vec<(String, Vec<u8>)>),
            Mouse(Vec<PageMouse>),
            State,
            Answer(PageAnswer),
        }
        let request = match opcode {
            POINTER_PAGE => {
                let mut bytes = [0; 5];
                input.read_exact(&mut bytes)?;
                let pointer =
                    PagePointer::decode(bytes[4]).ok_or_else(|| invalid("invalid pointer"))?;
                Request::Pointer(
                    u16::from_be_bytes([bytes[0], bytes[1]]),
                    u16::from_be_bytes([bytes[2], bytes[3]]),
                    pointer,
                )
            }
            MOUSE_PAGE => {
                let mut count = [0];
                input.read_exact(&mut count)?;
                if !(1..=MAX_PAGE_MOUSE_EVENTS).contains(&usize::from(count[0])) {
                    return Err(invalid("invalid page mouse event count"));
                }
                let events = (0..count[0])
                    .map(|_| {
                        let mut record = [0; PAGE_MOUSE_BYTES];
                        input.read_exact(&mut record)?;
                        PageMouse::decode(record).ok_or_else(|| invalid("invalid page mouse event"))
                    })
                    .collect::<io::Result<_>>()?;
                Request::Mouse(events)
            }
            PAGE_STATE => Request::State,
            ANSWER_PAGE_REQUEST => {
                let length = be_u32(input)? as usize;
                if length > MAX_PAGE_ANSWER_BYTES {
                    return Err(invalid("invalid page answer length"));
                }
                let mut json = vec![0; length];
                input.read_exact(&mut json)?;
                Request::Answer(
                    serde_json::from_slice(&json).map_err(|_| invalid("invalid page answer"))?,
                )
            }
            PAGE_CONTROL => {
                let mut clear = [0];
                input.read_exact(&mut clear)?;
                Request::Controls(clear[0] == 1)
            }
            ANSWER_PAGE_DIALOG => {
                let mut accept = [0];
                input.read_exact(&mut accept)?;
                let length = be_u32(input)?;
                let text = if length == u32::MAX {
                    None
                } else {
                    if length as usize > MAX_PAGE_SCRIPT_BYTES {
                        return Err(invalid("invalid dialog answer length"));
                    }
                    let mut text = vec![0; length as usize];
                    input.read_exact(&mut text)?;
                    Some(
                        String::from_utf8(text)
                            .map_err(|_| invalid("dialog answer is not UTF-8"))?,
                    )
                };
                Request::Dialog(accept[0] == 1, text)
            }
            _ => {
                let mut count = [0];
                input.read_exact(&mut count)?;
                if usize::from(count[0]) > MAX_PAGE_FILES {
                    return Err(invalid("too many page files"));
                }
                let mut files = Vec::with_capacity(usize::from(count[0]));
                let mut total = 0_usize;
                for _ in 0..count[0] {
                    let mut name_length = [0; 2];
                    input.read_exact(&mut name_length)?;
                    let name_length = usize::from(u16::from_be_bytes(name_length));
                    if !(1..=MAX_PAGE_FILE_NAME_BYTES).contains(&name_length) {
                        return Err(invalid("invalid page file name length"));
                    }
                    let mut name = vec![0; name_length];
                    input.read_exact(&mut name)?;
                    let name = String::from_utf8(name)
                        .map_err(|_| invalid("page file name is not UTF-8"))?;
                    let length = be_u32(input)? as usize;
                    total = total.saturating_add(length);
                    if total > MAX_PAGE_FILES_BYTES {
                        return Err(invalid("page files exceed their bound"));
                    }
                    let mut bytes = vec![0; length];
                    input.read_exact(&mut bytes)?;
                    files.push((name, bytes));
                }
                Request::Files(files)
            }
        };
        if self.lease.outstanding() {
            return output.write_all(&[Busy as u8]);
        }
        let Some(state) = self.slots.selected_mut(&mut self.page) else {
            return output.write_all(&[ProbeFrameStatus::Stale as u8]);
        };
        if let Some(status) = state.reject_input(navigation) {
            return output.write_all(&[status as u8]);
        }
        if !matches!(&state.request, Some((_, PageTarget::Web(_)))) {
            return output.write_all(&[Unavailable as u8]);
        }
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        {
            let status = match request {
                Request::Mouse(events) => state.renderer.mouse(navigation, &events),
                Request::Answer(answer) => state.renderer.answer(navigation, answer),
                Request::State => {
                    return match state.renderer.state(navigation) {
                        Result::Ok(state) => {
                            let json = serde_json::to_vec(&state)?;
                            output.write_all(&[ProbeFrameStatus::Ok as u8])?;
                            output.write_all(&(json.len() as u32).to_be_bytes())?;
                            output.write_all(&json)
                        }
                        Err(status) => output.write_all(&[status as u8]),
                    };
                }
                Request::Pointer(x, y, pointer) => {
                    state.renderer.pointer(navigation, x, y, pointer)
                }
                Request::Controls(clear) => {
                    return match state.renderer.controls(navigation, clear) {
                        Result::Ok(json) => {
                            output.write_all(&[ProbeFrameStatus::Ok as u8])?;
                            output.write_all(&(json.len() as u32).to_be_bytes())?;
                            output.write_all(json.as_bytes())
                        }
                        Err(status) => output.write_all(&[status as u8]),
                    };
                }
                Request::Dialog(accept, text) => {
                    state.renderer.answer_dialog(navigation, accept, text)
                }
                Request::Files(files) => {
                    state
                        .renderer
                        .answer_files(navigation, &profile.join("page-files"), files)
                }
            };
            output.write_all(&[status as u8])
        }
        #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
        {
            let _ = (profile, request);
            output.write_all(&[Unavailable as u8])
        }
    }

    fn capture_page(&mut self, navigation: u64) -> Result<(u16, u16, Vec<u8>), ProbeFrameStatus> {
        let Some(state) = self.slots.selected_mut(&mut self.page) else {
            return Err(ProbeFrameStatus::Stale);
        };
        if let Some(status) = state.reject_input(navigation) {
            return Err(status);
        }
        if !matches!(&state.request, Some((_, PageTarget::Web(_)))) {
            return Err(ProbeFrameStatus::Unavailable);
        }
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        return state.renderer.capture(navigation);
        #[cfg(not(all(target_os = "macos", feature = "servo-page-routing")))]
        Err(ProbeFrameStatus::Unavailable)
    }
}

fn slot_status(error: SlotError) -> ProbeFrameStatus {
    match error {
        SlotError::Busy => ProbeFrameStatus::Busy,
        SlotError::Stale => ProbeFrameStatus::Stale,
        SlotError::Full | SlotError::IdExhausted => ProbeFrameStatus::Unavailable,
    }
}

fn read_frame_header(input: &mut impl Read) -> io::Result<PageFrameRequest> {
    let mut header = [0; PAGE_FRAME_HEADER_BYTES];
    input.read_exact(&mut header)?;
    PageFrameRequest::decode(header)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid page frame header"))
}

fn read_pdf_page(input: &mut impl Read) -> io::Result<(PageFrameRequest, [u8; PDF_ORIGIN_BYTES])> {
    let request = read_frame_header(input)?;
    let mut origin = [0; PDF_ORIGIN_BYTES];
    if usize::from(request.url_bytes) != origin.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid PDF capture token length",
        ));
    }
    input.read_exact(&mut origin)?;
    Ok((request, origin))
}

fn read_page(input: &mut impl Read) -> io::Result<(PageFrameRequest, Url, bool)> {
    let request = read_frame_header(input)?;
    let mut bytes = vec![0; usize::from(request.url_bytes)];
    input.read_exact(&mut bytes)?;
    let url = std::str::from_utf8(&bytes)
        .ok()
        .filter(|text| !text.chars().any(|c| c.is_control() || c.is_whitespace()))
        .and_then(|text| Url::parse(text).ok())
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid page frame URL"))?;
    let canonical = url.as_str().as_bytes() == bytes;
    Ok((request, url, canonical))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(transfer: &mut Transfer, opcode: u8, bytes: &[u8]) -> Vec<u8> {
        let mut input = bytes;
        let mut output = Vec::new();
        transfer
            .control(Path::new("/unused"), opcode, &mut input, &mut output)
            .unwrap();
        assert!(input.is_empty());
        output
    }

    fn open_slot(transfer: &mut Transfer) -> [u8; PAGE_SLOT_BYTES] {
        let reply = command(transfer, OPEN_PAGE_SLOT, &[]);
        assert_eq!(reply[0], ProbeFrameStatus::Ok as u8);
        let id: [u8; PAGE_SLOT_BYTES] = reply[1..].try_into().unwrap();
        assert_ne!(id, [0; PAGE_SLOT_BYTES]);
        id
    }

    fn transfer_with_outstanding_frame() -> Transfer {
        let mut transfer = Transfer::default();
        let sequence = transfer.lease.next_sequence().unwrap();
        assert!(transfer.lease.publish(sequence));
        transfer
    }

    fn request(url: &str) -> Vec<u8> {
        let header = PageFrameRequest {
            navigation: 7,
            width: 390,
            height: 844,
            url_bytes: url.len().try_into().unwrap(),
        }
        .encode()
        .unwrap();
        [header.as_slice(), url.as_bytes()].concat()
    }

    #[test]
    fn slot_commands_keep_page_generations_separate_and_retirement_has_no_implicit_fallback() {
        use ProbeFrameStatus::{Ok, Stale, Unavailable};
        let mut transfer = Transfer {
            slots_enabled: true,
            ..Transfer::default()
        };
        let a = open_slot(&mut transfer);
        let b = open_slot(&mut transfer);
        assert_ne!(a, b);
        let one = request("https://example.test/one");
        let two = request("https://example.test/two");

        assert_eq!(command(&mut transfer, SELECT_PAGE_SLOT, &a), [Ok as u8]);
        assert_eq!(
            command(&mut transfer, PULL_PAGE_FRAME, &one),
            [Unavailable as u8]
        );
        assert_eq!(command(&mut transfer, SELECT_PAGE_SLOT, &b), [Ok as u8]);
        assert_eq!(
            command(&mut transfer, PULL_PAGE_FRAME, &two),
            [Unavailable as u8]
        );
        assert_eq!(command(&mut transfer, SELECT_PAGE_SLOT, &a), [Ok as u8]);
        assert_eq!(command(&mut transfer, PULL_PAGE_FRAME, &two), [Stale as u8]);

        assert_eq!(command(&mut transfer, RETIRE_PAGE_SLOT, &a), [Ok as u8]);
        assert_eq!(command(&mut transfer, SELECT_PAGE_SLOT, &a), [Stale as u8]);
        assert_eq!(command(&mut transfer, PULL_PAGE_FRAME, &one), [Stale as u8]);
        assert_eq!(
            command(&mut transfer, RELOAD_PAGE, &7_u64.to_be_bytes()),
            [Stale as u8]
        );
        let implicit = [0; PAGE_SLOT_BYTES];
        assert_eq!(
            command(&mut transfer, RETIRE_PAGE_SLOT, &implicit),
            [Stale as u8]
        );
        assert_eq!(
            command(&mut transfer, SELECT_PAGE_SLOT, &implicit),
            [Ok as u8]
        );
        assert_eq!(
            command(&mut transfer, PULL_PAGE_FRAME, &one),
            [Unavailable as u8]
        );
        assert_eq!(command(&mut transfer, SELECT_PAGE_SLOT, &b), [Ok as u8]);
        assert_eq!(command(&mut transfer, PULL_PAGE_FRAME, &one), [Stale as u8]);
    }

    #[test]
    fn slot_commands_drain_records_without_claiming_an_outstanding_frame() {
        use ProbeFrameStatus::{Busy, Ok, Stale, Unavailable};
        let mut transfer = Transfer::default();
        let implicit = [0; PAGE_SLOT_BYTES];
        assert_eq!(
            command(&mut transfer, OPEN_PAGE_SLOT, &[]),
            [Unavailable as u8]
        );
        assert_eq!(
            command(&mut transfer, SELECT_PAGE_SLOT, &implicit),
            [Unavailable as u8]
        );
        transfer.slots_enabled = true;
        let id = open_slot(&mut transfer);
        let sequence = transfer.lease.next_sequence().unwrap();
        assert!(transfer.lease.publish(sequence));
        assert_eq!(command(&mut transfer, OPEN_PAGE_SLOT, &[]), [Busy as u8]);
        assert_eq!(command(&mut transfer, SELECT_PAGE_SLOT, &id), [Busy as u8]);
        assert_eq!(command(&mut transfer, RETIRE_PAGE_SLOT, &id), [Busy as u8]);
        assert_eq!(
            command(
                &mut transfer,
                RELEASE_PROBE_FRAME,
                &(sequence.get() + 1).to_be_bytes()
            ),
            [Stale as u8]
        );
        assert_eq!(
            command(
                &mut transfer,
                RELEASE_PROBE_FRAME,
                &sequence.get().to_be_bytes()
            ),
            [Ok as u8]
        );
        assert_eq!(command(&mut transfer, SELECT_PAGE_SLOT, &id), [Ok as u8]);
    }

    #[test]
    fn page_records_require_bounded_geometry_and_http_without_credentials() {
        let url = "https://example.test/path?q=1";
        let (geometry, decoded, canonical) = read_page(&mut request(url).as_slice()).unwrap();
        assert_eq!(
            (geometry.navigation, geometry.width, geometry.height),
            (7, 390, 844)
        );
        assert_eq!(decoded.as_str(), url);
        assert!(canonical);
        let alias = request("https://EXAMPLE.test:443/path?q=1");
        let (_, canonicalized, canonical) = read_page(&mut alias.as_slice()).unwrap();
        assert_eq!(canonicalized.as_str(), url);
        assert!(!canonical);
        for invalid in [
            "file:///tmp/page",
            "https://user@example.test",
            "https://exam\tple.test",
        ] {
            assert_eq!(
                read_page(&mut request(invalid).as_slice())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        let mut oversized = request(url);
        oversized[8..10].copy_from_slice(&u16::MAX.to_be_bytes());
        assert_eq!(
            read_page(&mut oversized.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn page_pulls_reject_retired_generations_and_reassigned_urls() {
        use ProbeFrameStatus::{Stale, Unavailable};

        let mut transfer = Transfer::default();
        for (opcode, navigation, width, url, expected) in [
            (
                PULL_PAGE_FRAME,
                7_u64,
                390_u16,
                "https://example.test/a",
                Unavailable,
            ),
            (
                PULL_CHANGED_PAGE_FRAME,
                7,
                640,
                "https://EXAMPLE.test:443/a",
                Unavailable,
            ),
            (PULL_PAGE_FRAME, 7, 390, "https://example.test/b", Stale),
            (
                PULL_CHANGED_PAGE_FRAME,
                6,
                390,
                "https://example.test/a",
                Stale,
            ),
            (ADOPT_PAGE_FRAME, 8, 390, "https://example.test/b", Stale),
            (
                PULL_PAGE_FRAME,
                7,
                390,
                "https://example.test/a",
                Unavailable,
            ),
            (
                PULL_PAGE_FRAME,
                8,
                390,
                "https://example.test/b",
                Unavailable,
            ),
            (PULL_PAGE_FRAME, 7, 390, "https://example.test/a", Stale),
        ] {
            let mut record = request(url);
            record[..8].copy_from_slice(&navigation.to_be_bytes());
            record[8..10].copy_from_slice(&width.to_be_bytes());
            let mut input = record.as_slice();
            let mut output = Vec::new();
            // No renderer is launched in this fixture. Unavailable is the
            // exact response after an eligible request reaches publication.
            transfer
                .control(Path::new("/unused"), opcode, &mut input, &mut output)
                .unwrap();
            assert_eq!(output, [expected as u8]);
            assert!(input.is_empty());
            assert_eq!(transfer.lease.last_sequence(), 0);
            assert!(!transfer.lease.outstanding());
        }
    }

    #[test]
    fn busy_page_drains_the_request_before_the_release() {
        for opcode in [PULL_PAGE_FRAME, PULL_CHANGED_PAGE_FRAME, ADOPT_PAGE_FRAME] {
            let mut transfer = transfer_with_outstanding_frame();
            let next = request("https://example.test/next");
            let bytes = [next.as_slice(), &1_u64.to_be_bytes()].concat();
            let mut input = bytes.as_slice();
            let mut output = Vec::new();
            transfer
                .control(Path::new("/unused"), opcode, &mut input, &mut output)
                .unwrap();
            transfer
                .control(
                    Path::new("/unused"),
                    RELEASE_PROBE_FRAME,
                    &mut input,
                    &mut output,
                )
                .unwrap();
            assert_eq!(
                output,
                [ProbeFrameStatus::Busy as u8, ProbeFrameStatus::Ok as u8]
            );
            assert!(input.is_empty());
            assert!(transfer.page.request.is_none());
            assert!(!Transfer::handles(SurfaceMode::Probe, opcode));
        }
    }

    #[test]
    fn pdf_pulls_drain_busy_records_and_reject_unowned_captures() {
        let origin = "cate-pdf://0123456789abcdef0123456789abcdef";
        let record = request(origin);
        let bytes = [record.as_slice(), &1_u64.to_be_bytes(), &record].concat();
        let mut input = bytes.as_slice();
        let mut output = Vec::new();
        let mut transfer = transfer_with_outstanding_frame();
        for opcode in [PULL_PDF_FRAME, RELEASE_PROBE_FRAME, PULL_CHANGED_PDF_FRAME] {
            transfer
                .control(Path::new("/unused"), opcode, &mut input, &mut output)
                .unwrap();
        }
        assert_eq!(
            output,
            [
                ProbeFrameStatus::Busy as u8,
                ProbeFrameStatus::Ok as u8,
                ProbeFrameStatus::Stale as u8
            ]
        );
        assert!(input.is_empty());
        assert!(transfer.page.request.is_none());
        assert!(read_pdf_page(&mut request("https://example.test/").as_slice()).is_err());
    }

    #[test]
    fn busy_page_input_drains_its_request_before_the_release() {
        let scroll = PageScrollRequest {
            navigation: 7,
            x: 8,
            y: 16,
            delta_x: 0,
            delta_y: 24,
        }
        .encode()
        .unwrap();
        let click = PageClickRequest {
            navigation: 7,
            x: 8,
            y: 16,
        }
        .encode()
        .unwrap();
        let key = PageKey::Text("e\u{301}🙂".into());
        let (header, text) = key.encode(7).unwrap();
        let key = [header.as_slice(), text].concat();
        let reload = 7_u64.to_be_bytes();
        for (opcode, request) in [
            (SCROLL_PAGE, &scroll[..]),
            (CLICK_PAGE, &click[..]),
            (KEY_PAGE, &key[..]),
            (RELOAD_PAGE, &reload[..]),
        ] {
            let mut transfer = transfer_with_outstanding_frame();
            let bytes = [request, &1_u64.to_be_bytes(), request].concat();
            let mut input = bytes.as_slice();
            let mut output = Vec::new();
            for command in [opcode, RELEASE_PROBE_FRAME, opcode] {
                transfer
                    .control(Path::new("/unused"), command, &mut input, &mut output)
                    .unwrap();
            }
            assert_eq!(
                output,
                [
                    ProbeFrameStatus::Busy as u8,
                    ProbeFrameStatus::Ok as u8,
                    ProbeFrameStatus::Unavailable as u8,
                ]
            );
            assert!(input.is_empty());
            assert!(!Transfer::handles(SurfaceMode::Probe, opcode));
        }
    }

    #[test]
    #[cfg_attr(
        not(all(target_os = "macos", feature = "servo-page-routing")),
        expect(
            clippy::needless_update,
            reason = "PageState has a renderer field with servo-page-routing on macOS"
        )
    )]
    fn page_input_rejects_stale_navigation_without_draining_the_next_record() {
        let mut transfer = Transfer {
            page: PageState {
                request: Some((
                    14,
                    PageTarget::Web(Url::parse("https://example.test/").unwrap()),
                )),
                ..PageState::default()
            },
            ..Transfer::default()
        };
        let requests = |navigation: u64| {
            [
                PageScrollRequest {
                    navigation,
                    x: 8,
                    y: 16,
                    delta_x: 0,
                    delta_y: 24,
                }
                .encode()
                .unwrap()
                .to_vec(),
                PageClickRequest {
                    navigation,
                    x: 8,
                    y: 16,
                }
                .encode()
                .unwrap()
                .to_vec(),
                PageKey::Tab.encode(navigation).unwrap().0.to_vec(),
                navigation.to_be_bytes().to_vec(),
            ]
        };
        for ((command, stale), current) in [SCROLL_PAGE, CLICK_PAGE, KEY_PAGE, RELOAD_PAGE]
            .into_iter()
            .zip(requests(13))
            .zip(requests(14))
        {
            let bytes = [stale, current].concat();
            let mut input = bytes.as_slice();
            let mut output = Vec::new();
            for _ in 0..2 {
                transfer
                    .control(Path::new("/unused"), command, &mut input, &mut output)
                    .unwrap();
            }
            assert_eq!(
                output,
                [
                    ProbeFrameStatus::Stale as u8,
                    ProbeFrameStatus::Unavailable as u8
                ]
            );
            assert!(input.is_empty());
        }
    }

    #[test]
    #[cfg_attr(
        not(all(target_os = "macos", feature = "servo-page-routing")),
        expect(
            clippy::needless_update,
            reason = "PageState has a renderer field with servo-page-routing on macOS"
        )
    )]
    fn reload_refuses_the_current_pdf_even_with_a_matching_navigation() {
        let mut transfer = Transfer {
            page: PageState {
                request: Some((7, PageTarget::Pdf([b'a'; PDF_ORIGIN_BYTES]))),
                ..PageState::default()
            },
            ..Transfer::default()
        };
        assert_eq!(
            command(&mut transfer, RELOAD_PAGE, &7_u64.to_be_bytes()),
            [ProbeFrameStatus::Unavailable as u8]
        );
        assert!(matches!(
            transfer.page.request,
            Some((7, PageTarget::Pdf(_)))
        ));
    }
}
