//! The page operations of the control stream. A request is read whole before
//! it is refused, so that the next one starts where it should.
use super::{
    ask, network,
    page::{
        self, Evaluated, Frame, Icon, LoginAnswer, Mode, Page, PdfAnswer, PdfDone, Pressed, Wanted,
    },
    pdf, post,
    slots::{FrameLease, PageSlots, SlotError},
};
use cate_protocol::browser_data_rpc::MAX_DOWNLOAD_URL_BYTES;
use cate_protocol::browser_host::{self as wire, *};
use serde_json::json;
use std::{
    io::{self, Read, Write},
    num::NonZeroU64,
    path::PathBuf,
    rc::Rc,
    sync::{
        PoisonError,
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant},
};

/// The page of slot zero.
const IMPLICIT: u64 = 0;
/// A page may take this long over a key the desktop waits for.
const PRESS_DEADLINE: Duration = Duration::from_secs(2);
/// Longer than a script may run.
const SCRIPT_DEADLINE: Duration = Duration::from_millis(4500);
/// A page that opened itself draws its first picture in this time.
const DRAW_DEADLINE: Duration = Duration::from_secs(2);

type Answer<T> = Result<T, ProbeFrameStatus>;

pub(super) struct Pages {
    profile: PathBuf,
    lease: FrameLease,
    /// The key of each slot's page.
    slots: PageSlots<u64>,
    implicit: u64,
    resources: Option<pdf::Resources>,
    /// The PDF the page of slot zero shows, and the address of its viewer.
    pdf: Option<([u8; PDF_ORIGIN_BYTES], String)>,
}

struct Frames {
    request: PageFrameRequest,
    url: String,
}

impl Pages {
    pub(super) fn new(profile: PathBuf, resources: Option<pdf::Resources>) -> Self {
        post(|| page::page(IMPLICIT).show_in(IMPLICIT));
        Self {
            profile,
            lease: FrameLease::default(),
            slots: PageSlots::default(),
            implicit: IMPLICIT,
            resources,
            pdf: None,
        }
    }
}

impl crate::Pages for Pages {
    const STATUS: RendererStatus = RendererStatus::PagePdfEvents;

    fn control(
        &mut self,
        opcode: u8,
        input: &mut impl Read,
        output: &mut impl Write,
    ) -> io::Result<()> {
        match opcode {
            OPEN_PAGE_SLOT => {
                let opened = self.slots.open(&self.lease, NonZeroU64::get);
                let id = match opened {
                    Ok(id) => id.get(),
                    Err(error) => return status(output, Err(refusal(error))),
                };
                post(move || page::page(id).show_in(id));
                status(output, Ok(()))?;
                output.write_all(&id.to_be_bytes())
            }
            SELECT_PAGE_SLOT => {
                let selected = match NonZeroU64::new(number(input)?) {
                    Some(id) => self.slots.select(&self.lease, id),
                    None => self.slots.select_implicit(&self.lease),
                };
                status(output, selected.map_err(refusal))
            }
            RETIRE_PAGE_SLOT => {
                let retired = NonZeroU64::new(number(input)?)
                    .ok_or(SlotError::Stale)
                    .and_then(|id| self.slots.retire(&self.lease, id));
                if let Ok(key) = retired {
                    post(move || page::close(key));
                }
                status(output, retired.map(drop).map_err(refusal))
            }
            SHOW_PAGE => {
                let id = number(input)?;
                let hidden = byte(input)? == 0;
                let key = match NonZeroU64::new(id) {
                    Some(id) => self.slots.get(id).copied(),
                    None => Some(self.implicit),
                };
                if let Some(key) = key {
                    post(move || page::page(key).set_hidden(hidden));
                }
                status(output, key.map(drop).ok_or(ProbeFrameStatus::Stale))
            }
            PAGE_TITLE => {
                let page = NonZeroU64::new(number(input)?)
                    .and_then(|id| self.slots.get(id).copied())
                    .ok_or(ProbeFrameStatus::Stale);
                let title = match page {
                    Ok(key) => ask(move || Ok(page::page(key).title()))?,
                    Err(refused) => Err(refused),
                };
                reply_long(output, title.map(|title| json!(title).to_string().into()))
            }
            SET_PAGE_PROXY => {
                let length = usize::from(short(input)?);
                if length > MAX_PAGE_PROXY_BYTES {
                    return Err(invalid("page proxy length"));
                }
                let proxy = serde_json::from_slice(&payload(input, length)?)
                    .map_err(|_| invalid("page proxy"))?;
                let followed = network::follow(proxy);
                status(
                    output,
                    followed.then_some(()).ok_or(ProbeFrameStatus::Unavailable),
                )
            }
            SAVE_DOWNLOADS_IN => {
                let length = usize::from(short(input)?);
                let folder = PathBuf::from(text(payload(input, length)?)?);
                if !folder.is_absolute() || !folder.is_dir() {
                    return status(output, Err(ProbeFrameStatus::Unavailable));
                }
                ask(move || page::save_in(folder))?;
                status(output, Ok(()))
            }
            PAGE_DOWNLOADS => {
                let downloads = ask(page::downloads)?;
                reply_long(output, Ok(serde_json::to_vec(&downloads)?))
            }
            CANCEL_PAGE_DOWNLOAD => {
                let id = number(input)?;
                status(output, ask(move || page::cancel_download(id))?)
            }
            TAKE_OPENED_PAGE => {
                let id = number(input)?;
                let taken = self.take_opened(id)?;
                status(output, taken)
            }
            RELEASE_PROBE_FRAME => {
                let released = self.lease.release(number(input)?);
                status(
                    output,
                    released.then_some(()).ok_or(ProbeFrameStatus::Stale),
                )
            }
            PULL_PAGE_FRAME => self.pull(Mode::Snapshot, input, output),
            PULL_CHANGED_PAGE_FRAME => self.pull(Mode::Changed, input, output),
            ADOPT_PAGE_FRAME => self.pull(Mode::Adopt, input, output),
            STOP_PAGE => {
                let navigation = number(input)?;
                self.reply(output, move |page| page.stop(navigation))
            }
            DOWNLOAD_PAGE => {
                let navigation = number(input)?;
                let length = long(input)? as usize;
                if length > MAX_DOWNLOAD_URL_BYTES {
                    return Err(invalid("download address length"));
                }
                let url = text(payload(input, length)?)?;
                self.reply(output, move |page| page.download(navigation, &url))
            }
            RELOAD_PAGE | FORCE_RELOAD_PAGE => {
                let navigation = number(input)?;
                self.reply(output, move |page| {
                    page.reload(navigation, opcode == FORCE_RELOAD_PAGE)
                })
            }
            SET_PAGE_ZOOM => {
                let navigation = number(input)?;
                let scale = page_zoom_factor(short(input)?).ok_or_else(|| invalid("page zoom"))?;
                self.reply(output, move |page| page.set_scale(navigation, scale))
            }
            SCROLL_PAGE => {
                let request = PageScrollRequest::decode(bytes(input)?)
                    .ok_or_else(|| invalid("page scroll record"))?;
                self.reply(output, move |page| page.scroll(request))
            }
            CLICK_PAGE => {
                let request = PageClickRequest::decode(bytes(input)?)
                    .ok_or_else(|| invalid("page click record"))?;
                self.reply(output, move |page| page.click(request))
            }
            POINTER_PAGE => {
                let navigation = number(input)?;
                let (x, y) = (short(input)?, short(input)?);
                let pointer =
                    PagePointer::decode(byte(input)?).ok_or_else(|| invalid("page pointer"))?;
                self.reply(output, move |page| page.pointer(navigation, x, y, pointer))
            }
            MOUSE_PAGE => {
                let navigation = number(input)?;
                let count = usize::from(byte(input)?);
                if !(1..=MAX_PAGE_MOUSE_EVENTS).contains(&count) {
                    return Err(invalid("page mouse event count"));
                }
                let events = (0..count)
                    .map(|_| {
                        PageMouse::decode(bytes(input)?).ok_or_else(|| invalid("page mouse event"))
                    })
                    .collect::<io::Result<Vec<_>>>()?;
                self.reply(output, move |page| page.mouse(navigation, &events))
            }
            KEY_PAGE => {
                let header = PageKeyHeader::decode(bytes(input)?)
                    .ok_or_else(|| invalid("page key header"))?;
                let text = payload(input, usize::from(header.len))?;
                let key = header
                    .decode_key(&text)
                    .ok_or_else(|| invalid("page key payload"))?;
                self.reply(output, move |page| page.key(header.navigation, key))
            }
            PRESS_PAGE_KEY => {
                let pressed = self.press(input)?;
                reply_press(pressed, output)
            }
            EVALUATE_PAGE_SCRIPT => {
                let navigation = number(input)?;
                let length = long(input)? as usize;
                if !(1..=MAX_PAGE_SCRIPT_BYTES).contains(&length) {
                    return Err(invalid("page script length"));
                }
                let script = text(payload(input, length)?)?;
                let result: Evaluated = self.wait(SCRIPT_DEADLINE, move |page, reply| {
                    page.evaluate(navigation, &script, reply);
                })?;
                let fits = result.and_then(|json| {
                    (json.len() <= MAX_PAGE_SCRIPT_RESULT_BYTES)
                        .then_some(json)
                        .ok_or(ProbeFrameStatus::Unavailable)
                });
                reply_long(output, fits.map(String::into_bytes))
            }
            EVALUATE_FRAME_SCRIPT | PAGE_FRAMES => {
                let navigation = number(input)?;
                let frame = if opcode == EVALUATE_FRAME_SCRIPT {
                    Some(long(input)?)
                } else {
                    None
                };
                let length = long(input)? as usize;
                if !(1..=MAX_PAGE_SCRIPT_BYTES).contains(&length) {
                    return Err(invalid("page script length"));
                }
                let script = text(payload(input, length)?)?;
                let result: Evaluated =
                    self.wait(SCRIPT_DEADLINE, move |page, reply| match frame {
                        Some(frame) => page.evaluate_frame(navigation, frame, &script, reply),
                        None => page.list_frames(navigation, script, reply),
                    })?;
                let fits = result.and_then(|json| {
                    (json.len() <= MAX_PAGE_SCRIPT_RESULT_BYTES)
                        .then_some(json)
                        .ok_or(ProbeFrameStatus::Unavailable)
                });
                reply_long(output, fits.map(String::into_bytes))
            }
            CAPTURE_PAGE => {
                let navigation = number(input)?;
                let captured = self.wait(SCRIPT_DEADLINE, move |page, reply| {
                    page.capture(navigation, reply);
                })?;
                let pixels = match captured {
                    Ok(png) => {
                        ask(move || page::pixels(&png))?.map_err(|_| ProbeFrameStatus::Unavailable)
                    }
                    Err(refused) => Err(refused),
                };
                let (width, height, rgba) = match pixels {
                    Ok(pixels) => pixels,
                    Err(refused) => return status(output, Err(refused)),
                };
                status(output, Ok(()))?;
                output.write_all(&width.to_be_bytes())?;
                output.write_all(&height.to_be_bytes())?;
                output.write_all(&rgba)
            }
            LOGIN_PAGE => {
                let navigation = number(input)?;
                let length = long(input)? as usize;
                if length > MAX_PAGE_LOGIN_BYTES {
                    return Err(invalid("page login length"));
                }
                let command: LoginCommand = serde_json::from_slice(&payload(input, length)?)
                    .map_err(|_| invalid("page login"))?;
                let done: LoginAnswer = self.wait(SCRIPT_DEADLINE, move |page, reply| {
                    page.login(navigation, command, reply);
                })?;
                let json = match done {
                    Ok(done) => Ok(serde_json::to_vec(&done)?),
                    Err(refused) => Err(refused),
                };
                reply_long(output, json)
            }
            PAGE_STATE => {
                let navigation = number(input)?;
                let state = self.on_page(move |page| page.report(navigation))?;
                let json = match state {
                    Ok(state) => Ok(serde_json::to_vec(&state)?),
                    Err(refused) => Err(refused),
                };
                reply_long(output, json)
            }
            ANSWER_PAGE_REQUEST => {
                let navigation = number(input)?;
                let length = long(input)? as usize;
                if length > MAX_PAGE_ANSWER_BYTES {
                    return Err(invalid("page answer length"));
                }
                let answer: PageAnswer = serde_json::from_slice(&payload(input, length)?)
                    .map_err(|_| invalid("page answer"))?;
                self.reply(output, move |page| page.answer(navigation, answer))
            }
            PAGE_CONTROL => {
                let navigation = number(input)?;
                let flags = byte(input)?;
                let json = self.on_page(move |page| page.controls(navigation, flags))?;
                reply_long(output, json.map(String::into_bytes))
            }
            ANSWER_PAGE_DIALOG => {
                let navigation = number(input)?;
                let accept = byte(input)? == 1;
                let answer = match long(input)? {
                    u32::MAX => None,
                    length if length as usize > MAX_PAGE_SCRIPT_BYTES => {
                        return Err(invalid("dialog answer length"));
                    }
                    length => Some(text(payload(input, length as usize)?)?),
                };
                self.reply(output, move |page| {
                    page.answer_dialog(navigation, accept, answer)
                })
            }
            ANSWER_PAGE_FILES => {
                let navigation = number(input)?;
                let files = read_files(input)?;
                let folder = self.profile.join("page-files");
                self.reply(output, move |page| {
                    page.answer_files(navigation, &folder, files)
                })
            }
            GIVE_PAGE_FILES => {
                let navigation = number(input)?;
                let used = PageFilesUse::decode(byte(input)?)
                    .ok_or_else(|| invalid("use of page files"))?;
                let at = (short(input)?, short(input)?);
                let files = read_files(input)?;
                let folder = self.profile.join("page-files");
                self.reply(output, move |page| {
                    page.give_files(navigation, used, at, &folder, files)
                })
            }
            GET_PAGE_HISTORY => {
                let navigation = number(input)?;
                match self.on_page(move |page| page.history(navigation))? {
                    Ok(history) => {
                        output.write_all(&[ProbeFrameStatus::Ok as u8, history.encode()])
                    }
                    Err(refused) => status(output, Err(refused)),
                }
            }
            TRAVERSE_PAGE_HISTORY => {
                let navigation = number(input)?;
                let direction = PageHistoryDirection::decode(byte(input)?)
                    .ok_or_else(|| invalid("history direction"))?;
                self.reply(output, move |page| page.traverse(navigation, direction))
            }
            GET_PAGE_FAVICON => {
                let navigation = number(input)?;
                let known = number(input)?;
                let icon = self.on_page(move |page| page.favicon(navigation, known))?;
                reply_icon(icon, output)
            }
            PULL_PDF_FRAME | PULL_CHANGED_PDF_FRAME => {
                let request = PageFrameRequest::decode(bytes(input)?)
                    .filter(|request| usize::from(request.url_bytes) == PDF_ORIGIN_BYTES)
                    .ok_or_else(|| invalid("PDF frame header"))?;
                let origin = bytes(input)?;
                let mode = if opcode == PULL_PDF_FRAME {
                    Mode::Snapshot
                } else {
                    Mode::Changed
                };
                match self.show_pdf(origin)? {
                    Ok(url) => self.draw(mode, Frames { request, url }, output),
                    Err(refused) => status(output, Err(refused)),
                }
            }
            SELECT_PDF_TEXT | COPY_PDF_TEXT | CLICK_PDF_LINK => {
                let malformed = || invalid("PDF interaction");
                let length = PdfInteractionRequest::payload_len(opcode).ok_or_else(malformed)?;
                let request = PdfInteractionRequest::decode(opcode, &payload(input, length)?)
                    .ok_or_else(malformed)?;
                let done = if self.lease.outstanding() {
                    Err(ProbeFrameStatus::Busy)
                } else if self.slots.selected_id() != Some(IMPLICIT)
                    || self.pdf.as_ref().map(|(origin, _)| *origin) != Some(request.target().origin)
                {
                    Err(ProbeFrameStatus::Stale)
                } else {
                    self.wait(SCRIPT_DEADLINE, move |page, reply| page.pdf(request, reply))?
                };
                reply_pdf(done, output)
            }
            _ => Err(io::ErrorKind::Unsupported.into()),
        }
    }

    fn resources_changed(&mut self) {
        let open = |origin: &[u8; PDF_ORIGIN_BYTES]| {
            self.resources.as_ref().is_some_and(|resources| {
                resources
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .matches_origin(origin)
            })
        };
        if let Some((origin, _)) = self.pdf.take_if(|(origin, _)| !open(origin)) {
            self.replace_implicit();
            post(move || pdf::withdraw(&origin));
        }
    }

    fn handles(opcode: u8) -> bool {
        matches!(
            opcode,
            RELEASE_PROBE_FRAME..=ADOPT_PAGE_FRAME
                | PULL_PDF_FRAME
                | PULL_CHANGED_PDF_FRAME
                | KEY_PAGE
                | SELECT_PDF_TEXT
                | COPY_PDF_TEXT
                | CLICK_PDF_LINK
                | OPEN_PAGE_SLOT..=RELOAD_PAGE
                | GET_PAGE_FAVICON..=PAGE_FRAMES
        )
    }
}

impl Pages {
    /// Slot zero gets a new page, as the old one has another use.
    fn replace_implicit(&mut self) {
        let next = page::next_request();
        let old = std::mem::replace(&mut self.implicit, next);
        post(move || {
            let scale = page::page(old).scale();
            page::close(old);
            let page = page::page(next);
            page.show_in(IMPLICIT);
            let _ = page.set_scale(0, scale);
        });
    }

    /// Slot zero shows this PDF. The address of its viewer.
    fn show_pdf(&mut self, origin: [u8; PDF_ORIGIN_BYTES]) -> io::Result<Answer<String>> {
        if self.lease.outstanding() {
            return Ok(Err(ProbeFrameStatus::Busy));
        }
        let (Some(IMPLICIT), Some(resources)) = (self.slots.selected_id(), &self.resources) else {
            return Ok(Err(ProbeFrameStatus::Stale));
        };
        if let Some((_, url)) = self.pdf.as_ref().filter(|(shown, _)| *shown == origin) {
            return Ok(Ok(url.clone()));
        }
        let resources = resources.clone();
        let Some(url) = ask(move || pdf::serve(&resources, origin))? else {
            return Ok(Err(ProbeFrameStatus::Stale));
        };
        self.replace_implicit();
        let (key, address) = (self.implicit, url.clone());
        post(move || page::page(key).keep_to_pdf(address));
        self.pdf = Some((origin, url.clone()));
        Ok(Ok(url))
    }

    /// The key of the page the next operation is for.
    fn selected(&self) -> Answer<u64> {
        self.slots
            .selected(&self.implicit)
            .copied()
            .ok_or(ProbeFrameStatus::Stale)
    }

    /// While the desktop holds a picture no page is touched.
    fn ready(&self) -> Answer<u64> {
        if self.lease.outstanding() {
            return Err(ProbeFrameStatus::Busy);
        }
        self.selected()
    }

    fn on_page<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Rc<Page>) -> Answer<T> + Send + 'static,
    ) -> io::Result<Answer<T>> {
        match self.ready() {
            Ok(key) => ask(move || job(&page::page(key))),
            Err(refused) => Ok(Err(refused)),
        }
    }

    fn reply(
        &self,
        output: &mut impl Write,
        job: impl FnOnce(&Rc<Page>) -> Answer<()> + Send + 'static,
    ) -> io::Result<()> {
        status(output, self.on_page(job)?)
    }

    /// For what the page itself has to answer. One that does not is busy.
    fn wait<T: Send + 'static>(
        &self,
        deadline: Duration,
        job: impl FnOnce(&Rc<Page>, SyncSender<Answer<T>>) + Send + 'static,
    ) -> io::Result<Answer<T>> {
        let key = match self.ready() {
            Ok(key) => key,
            Err(refused) => return Ok(Err(refused)),
        };
        let (reply, answer) = mpsc::sync_channel(1);
        post(move || job(&page::page(key), reply));
        Ok(match answer.recv_timeout(deadline) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Timeout) => Err(ProbeFrameStatus::Busy),
            Err(RecvTimeoutError::Disconnected) => Err(ProbeFrameStatus::Unavailable),
        })
    }

    fn press(&self, input: &mut impl Read) -> io::Result<Pressed> {
        let malformed = || invalid("page key press");
        let header = PageKeyPressHeader::decode(bytes(input)?).ok_or_else(malformed)?;
        let press = header
            .decode_press(payload(input, header.payload_len())?)
            .map_err(|_| malformed())?;
        let navigation = header.navigation;
        let pressed = self.wait(PRESS_DEADLINE, move |page, reply| {
            page.press(navigation, press, reply);
        })?;
        if pressed != Err(ProbeFrameStatus::Busy) {
            return Ok(pressed);
        }
        // Its text must not reach a page that comes to it later.
        self.on_page(|page| {
            page.give_up_press();
            Ok(())
        })?
        .map_or_else(
            |refused| Ok(Err(refused)),
            |()| Ok(Ok((PageKeyUse::Unknown, None))),
        )
    }

    fn take_opened(&mut self, id: u64) -> io::Result<Answer<()>> {
        let (before, Some(slot)) = (self.ready(), self.slots.selected_id()) else {
            return Ok(Err(ProbeFrameStatus::Stale));
        };
        let before = match before {
            Ok(before) => before,
            Err(refused) => return Ok(Err(refused)),
        };
        let taken = ask(move || {
            let taken = page::take_opened(id)?;
            page::close(before);
            page::page(taken).show_in(slot);
            Some(taken)
        })?;
        let Some(taken) = taken else {
            return Ok(Err(ProbeFrameStatus::Stale));
        };
        if let Some(page) = self.slots.selected_mut(&mut self.implicit) {
            *page = taken;
        }
        Ok(Ok(()))
    }

    fn pull(
        &mut self,
        mode: Mode,
        input: &mut impl Read,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let frames = read_frame(input)?;
        self.draw(mode, frames, output)
    }

    fn draw(&mut self, mode: Mode, frames: Frames, output: &mut impl Write) -> io::Result<()> {
        let Frames { request, url } = frames;
        let key = match self.ready() {
            Ok(key) => key,
            Err(refused) => return status(output, Err(refused)),
        };
        let sequence = self
            .lease
            .next_sequence()
            .ok_or_else(|| io::Error::other("page frame sequence exhausted"))?;
        let wanted = Wanted {
            navigation: request.navigation,
            url,
            width: request.width,
            height: request.height,
        };
        let deadline = Instant::now() + DRAW_DEADLINE;
        let frame = loop {
            let wanted = wanted.clone();
            let frame = ask(move || page::page(key).frame(wanted, mode, sequence.get()))?;
            if !matches!(frame, Frame::Waiting) || Instant::now() > deadline {
                break frame;
            }
            std::thread::sleep(Duration::from_millis(4));
        };
        let (loaded, title) = match frame {
            Frame::Published { loaded, title } => (loaded, title),
            Frame::Unchanged => return status(output, Err(ProbeFrameStatus::Unchanged)),
            Frame::Stale => return status(output, Err(ProbeFrameStatus::Stale)),
            Frame::Waiting | Frame::Failed => {
                return status(output, Err(ProbeFrameStatus::Unavailable));
            }
            Frame::Navigation(url) => {
                status(output, Err(ProbeFrameStatus::Navigation))?;
                return output.write_all(&counted(&url)?);
            }
        };
        let success = match (loaded, &title) {
            (_, Some(_)) => ProbeFrameStatus::DocumentTitle,
            (true, None) => ProbeFrameStatus::DocumentLoaded,
            (false, None) => ProbeFrameStatus::Ok,
        };
        output.write_all(&[success as u8])?;
        output.write_all(&sequence.get().to_be_bytes())?;
        if let Some(title) = title {
            output.write_all(&counted(&title)?)?;
        }
        if self.lease.publish(sequence) {
            Ok(())
        } else {
            Err(io::Error::other("the page frame lease changed"))
        }
    }
}

fn refusal(error: SlotError) -> ProbeFrameStatus {
    match error {
        SlotError::Busy => ProbeFrameStatus::Busy,
        SlotError::Stale => ProbeFrameStatus::Stale,
        SlotError::Full | SlotError::IdExhausted => ProbeFrameStatus::Unavailable,
    }
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("invalid {what}"))
}

fn bytes<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn byte(input: &mut impl Read) -> io::Result<u8> {
    bytes(input).map(u8::from_be_bytes)
}

fn short(input: &mut impl Read) -> io::Result<u16> {
    bytes(input).map(u16::from_be_bytes)
}

fn long(input: &mut impl Read) -> io::Result<u32> {
    bytes(input).map(u32::from_be_bytes)
}

fn number(input: &mut impl Read) -> io::Result<u64> {
    bytes(input).map(u64::from_be_bytes)
}

/// Callers check `length` against its bound.
fn payload(input: &mut impl Read, length: usize) -> io::Result<Vec<u8>> {
    let mut payload = vec![0; length];
    input.read_exact(&mut payload)?;
    Ok(payload)
}

fn text(bytes: Vec<u8>) -> io::Result<String> {
    String::from_utf8(bytes).map_err(|_| invalid("text"))
}

fn read_frame(input: &mut impl Read) -> io::Result<Frames> {
    let request =
        PageFrameRequest::decode(bytes(input)?).ok_or_else(|| invalid("page frame header"))?;
    let url = text(payload(input, usize::from(request.url_bytes))?)?;
    if !valid_page_navigation_url(&url) {
        return Err(invalid("page frame URL"));
    }
    Ok(Frames { request, url })
}

fn read_files(input: &mut impl Read) -> io::Result<Vec<(String, Vec<u8>)>> {
    let count = usize::from(byte(input)?);
    if count > MAX_PAGE_FILES {
        return Err(invalid("page file count"));
    }
    let mut total = 0_usize;
    (0..count)
        .map(|_| {
            let length = usize::from(short(input)?);
            if !(1..=MAX_PAGE_FILE_NAME_BYTES).contains(&length) {
                return Err(invalid("page file name length"));
            }
            let name = text(payload(input, length)?)?;
            let length = long(input)? as usize;
            total = total.saturating_add(length);
            if total > MAX_PAGE_FILES_BYTES {
                return Err(invalid("page file length"));
            }
            Ok((name, payload(input, length)?))
        })
        .collect()
}

fn status(output: &mut impl Write, result: Answer<()>) -> io::Result<()> {
    let status = result.err().unwrap_or(ProbeFrameStatus::Ok);
    output.write_all(&[status as u8])
}

/// A length of two bytes and the text.
fn counted(text: &str) -> io::Result<Vec<u8>> {
    let length = u16::try_from(text.len()).map_err(io::Error::other)?;
    Ok([&length.to_be_bytes(), text.as_bytes()].concat())
}

fn reply_long(output: &mut impl Write, answer: Answer<Vec<u8>>) -> io::Result<()> {
    let answer = match answer {
        Ok(answer) => answer,
        Err(refused) => return status(output, Err(refused)),
    };
    status(output, Ok(()))?;
    output.write_all(&(answer.len() as u32).to_be_bytes())?;
    output.write_all(&answer)
}

fn reply_icon(
    answer: Answer<Option<(u64, Option<Icon>)>>,
    output: &mut impl Write,
) -> io::Result<()> {
    let (revision, icon) = match answer {
        Ok(Some(news)) => news,
        Ok(None) => return status(output, Err(ProbeFrameStatus::Unchanged)),
        Err(refused) => return status(output, Err(refused)),
    };
    let icon = icon.filter(|icon| {
        icon.rgba.len() == PAGE_FAVICON_BYTES
            && valid_page_navigation_url(&icon.page)
            && valid_page_navigation_url(&icon.address)
    });
    status(output, Ok(()))?;
    output.write_all(&revision.to_be_bytes())?;
    output.write_all(&[icon.is_some().into()])?;
    if let Some(icon) = icon {
        for url in [&icon.page, &icon.address, &icon.address] {
            output.write_all(&counted(url)?)?;
        }
        output.write_all(&icon.rgba)?;
    }
    Ok(())
}

fn reply_pdf(done: PdfAnswer, output: &mut impl Write) -> io::Result<()> {
    match done {
        Ok(PdfDone::Done) => status(output, Ok(())),
        Ok(PdfDone::Text(Some(text))) => reply_long(output, Ok(text.into_bytes())),
        Ok(PdfDone::Text(None)) => status(output, Err(ProbeFrameStatus::Unchanged)),
        Ok(PdfDone::Link(url)) => {
            status(output, Err(ProbeFrameStatus::Navigation))?;
            output.write_all(&counted(&url)?)
        }
        Err(refused) => status(output, Err(refused)),
    }
}

fn reply_press(pressed: Pressed, output: &mut impl Write) -> io::Result<()> {
    let (used, copied) = match pressed {
        Ok(pressed) => pressed,
        Err(refused) => return status(output, Err(refused)),
    };
    let (used, copied, length) = match wire::encode_copied_len(copied.as_deref()) {
        Some(length) => (used, copied, length),
        None => (
            PageKeyUse::CopyTooLarge,
            None,
            wire::encode_copied_len(None).expect("no text has a length"),
        ),
    };
    output.write_all(&[ProbeFrameStatus::Ok as u8, used as u8])?;
    output.write_all(&length)?;
    output.write_all(copied.unwrap_or_default().as_bytes())
}
