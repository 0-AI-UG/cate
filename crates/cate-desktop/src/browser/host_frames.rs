use super::{
    DEADLINE, FrameDemand,
    frame_admission::{FrameAdmission, FrameImport},
    verify_launch,
};
use cate_model::MAX_BROWSER_TITLE_BYTES;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
use cate_protocol::browser_data_rpc::MAX_DOWNLOAD_URL_BYTES;
use cate_protocol::browser_host::{
    ADOPT_PAGE_FRAME, CLICK_PAGE, KEY_PAGE, NONCE_BYTES, PAGE_CLICK_BYTES, PAGE_SCROLL_BYTES,
    PULL_CHANGED_PAGE_FRAME, PULL_CHANGED_PDF_FRAME, PULL_PAGE_FRAME, PULL_PDF_FRAME,
    PULL_PROBE_FRAME, PageClickRequest, PageFrameRequest, PageKey, PageScrollRequest,
    ProbeFrameStatus, RELEASE_PROBE_FRAME, SCROLL_PAGE, hello, valid_page_navigation_url,
    valid_page_title,
};
#[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
use cate_protocol::browser_host::{
    ANSWER_PAGE_REQUEST, CAPTURE_PAGE, EVALUATE_PAGE_SCRIPT, FORCE_RELOAD_PAGE,
    MAX_PAGE_ANSWER_BYTES, MAX_PAGE_CAPTURE_SIDE, MAX_PAGE_MOUSE_EVENTS, MAX_PAGE_SCALE_MILLIS,
    MAX_PAGE_SCRIPT_BYTES, MAX_PAGE_SCRIPT_RESULT_BYTES, MAX_PAGE_STATE_BYTES,
    MIN_PAGE_SCALE_MILLIS, MOUSE_PAGE, PAGE_STATE, PRESS_PAGE_KEY, PageAnswer, PageKeyPress,
    PageKeyUse, PageMouse, PageState, SET_PAGE_ZOOM, SHOW_PAGE, STOP_PAGE, TAKE_OPENED_PAGE,
    decode_copied_len,
};
#[cfg(all(target_os = "macos", feature = "native-ui"))]
use cate_protocol::browser_host::{
    CANCEL_PAGE_DOWNLOAD, DOWNLOAD_PAGE, GIVE_PAGE_FILES, MAX_PAGE_PROXY_BYTES, PAGE_DOWNLOADS,
    PAGE_TITLE, PageDownload, PageFilesUse, PageProxy, SAVE_DOWNLOADS_IN, SET_PAGE_PROXY,
};
#[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
use cate_protocol::browser_host::{
    GET_PAGE_FAVICON, GET_PAGE_HISTORY, MAX_PAGE_URL_BYTES, OPEN_PAGE_SLOT, PAGE_FAVICON_BYTES,
    PAGE_SLOT_BYTES, PageHistoryDirection, PageHistoryState, RELOAD_PAGE, RETIRE_PAGE_SLOT,
    SELECT_PAGE_SLOT, TRAVERSE_PAGE_HISTORY,
};
#[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
use std::num::NonZeroU64;
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

const FRAME_DEADLINE: Duration = Duration::from_secs(35);

#[cfg(all(target_os = "macos", feature = "native-ui"))]
async fn read_favicon_url(output: &mut (impl AsyncRead + Unpin)) -> io::Result<String> {
    let length = usize::from(output.read_u16().await?);
    if !(1..=MAX_PAGE_URL_BYTES).contains(&length) {
        return Err(invalid("invalid browser favicon URL length"));
    }
    let mut bytes = vec![0; length];
    output.read_exact(&mut bytes).await?;
    String::from_utf8(bytes)
        .ok()
        .filter(|url| valid_page_navigation_url(url))
        .ok_or_else(|| invalid("invalid browser favicon URL"))
}

#[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
mod pdf_interaction;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub use pdf_interaction::PdfInteractionOutcome;

/// One frame from the adopted browser host's authenticated native endpoint.
/// Verify the kernel sender and match this sequence to the native message.
pub struct ProbeFrame {
    sequence: u64,
    import: FrameImport,
    document_loaded: bool,
    document_title: Option<String>,
}

impl ProbeFrame {
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// The host reported a completed main document for this exact page frame.
    pub fn document_loaded(&self) -> bool {
        self.document_loaded
    }

    /// A title observed for this document. An empty string clears its title.
    pub fn document_title(&self) -> Option<&str> {
        self.document_title.as_deref()
    }
}

pub enum ProbePull {
    Frame(ProbeFrame),
    Busy,
    Unavailable,
    Unchanged,
    Navigation(String),
    Stale,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageScrollOutcome {
    Applied,
    Busy,
    Unavailable,
    Stale,
}

#[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PageSlotOpen {
    Opened(NonZeroU64),
    Busy,
    Unavailable,
}

#[cfg(all(target_os = "macos", feature = "native-ui"))]
pub struct PageFavicon {
    pub page_url: String,
    pub request_url: String,
    pub response_url: String,
    pub rgba: Vec<u8>,
}

enum PullResponse {
    Frame {
        sequence: u64,
        document_loaded: bool,
        document_title: Option<String>,
    },
    Busy,
    Unavailable,
    Unchanged,
    Navigation(String),
    Stale,
}

/// The control side of an explicitly launched surface-probe host.
/// The native caller supplies the control pipes and owns GPU import work.
pub struct BrowserFrameProbe<R, W, T> {
    input: Option<W>,
    output: R,
    frames: FrameAdmission<T>,
    pending: Option<FrameImport>,
    last_sequence: u64,
    /// The slot the host selected last.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    selected: Option<u64>,
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin, T> BrowserFrameProbe<R, W, T> {
    pub async fn connect(mut input: W, mut output: R) -> io::Result<Self> {
        let mut nonce = [0; NONCE_BYTES];
        cate_foundation::fill_random(&mut nonce)?;
        verify_launch(&mut input, &mut output, hello(nonce)).await?;
        Ok(Self::accepted(input, output))
    }

    pub(super) fn accepted(input: W, output: R) -> Self {
        Self {
            input: Some(input),
            output,
            frames: FrameAdmission::default(),
            pending: None,
            last_sequence: 0,
            #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
            selected: None,
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.input.is_some()
    }

    pub(super) fn close(&mut self) {
        self.input = None;
    }

    pub(super) fn pipes(&mut self) -> io::Result<(&mut W, &mut R)> {
        Ok((self.input.as_mut().ok_or_else(closed)?, &mut self.output))
    }

    pub fn set_demand(&mut self, demand: Option<FrameDemand>) -> bool {
        self.frames.set_demand(demand)
    }

    pub fn displayed(&self) -> Option<&T> {
        self.frames.displayed()
    }

    /// Dispatch wheel input without granting or retiring a frame.
    pub async fn scroll_page(
        &mut self,
        request: PageScrollRequest,
    ) -> io::Result<PageScrollOutcome> {
        let payload = request
            .encode()
            .ok_or_else(|| invalid("invalid browser wheel request"))?;
        let mut record = [SCROLL_PAGE; PAGE_SCROLL_BYTES + 1];
        record[1..].copy_from_slice(&payload);
        self.page_input(&record).await
    }

    /// Dispatch a complete primary click without granting or retiring a frame.
    pub async fn click_page(&mut self, request: PageClickRequest) -> io::Result<PageScrollOutcome> {
        let payload = request
            .encode()
            .ok_or_else(|| invalid("invalid browser click request"))?;
        let mut record = [CLICK_PAGE; PAGE_CLICK_BYTES + 1];
        record[1..].copy_from_slice(&payload);
        self.page_input(&record).await
    }

    pub async fn key_page(
        &mut self,
        navigation: u64,
        key: &PageKey,
    ) -> io::Result<PageScrollOutcome> {
        let (header, text) = key
            .encode(navigation)
            .ok_or_else(|| invalid("invalid browser key request"))?;
        let record = [&[KEY_PAGE], header.as_slice(), text].concat();
        self.page_input(&record).await
    }

    /// Dispatch a press with modifiers or an Edit command. The answer says
    /// what the page did with it and carries what the page copied.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn press_page(
        &mut self,
        navigation: u64,
        press: &PageKeyPress,
    ) -> io::Result<Result<(PageKeyUse, Option<String>), PageScrollOutcome>> {
        let request = press
            .encode(navigation)
            .ok_or_else(|| invalid("invalid browser key press"))?;
        if self.pending.is_some() {
            return Ok(Err(PageScrollOutcome::Busy));
        }
        self.exchange(
            DEADLINE,
            "browser key press deadline",
            async |input, output| {
                input.write_all(&[PRESS_PAGE_KEY]).await?;
                input.write_all(&request).await?;
                input.flush().await?;
                match status(output.read_u8().await?)? {
                    ProbeFrameStatus::Ok => {
                        let used = PageKeyUse::decode(output.read_u8().await?)
                            .ok_or_else(|| invalid("invalid browser key press answer"))?;
                        let copied = decode_copied_len(output.read_u32().await?)
                            .filter(|copied| copied.is_none() || press.copies())
                            .ok_or_else(|| invalid("invalid browser copy length"))?;
                        let Some(length) = copied else {
                            return Ok(Ok((used, None)));
                        };
                        let mut text = vec![0; length];
                        output.read_exact(&mut text).await?;
                        // The error must not carry the text.
                        String::from_utf8(text)
                            .map(|text| Ok((used, Some(text))))
                            .map_err(|_| invalid("browser copy is not UTF-8"))
                    }
                    ProbeFrameStatus::Busy => Ok(Err(PageScrollOutcome::Busy)),
                    ProbeFrameStatus::Unavailable => Ok(Err(PageScrollOutcome::Unavailable)),
                    ProbeFrameStatus::Stale => Ok(Err(PageScrollOutcome::Stale)),
                    _ => Err(invalid("unexpected browser key press status")),
                }
            },
        )
        .await
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn reload_page(&mut self, navigation: u64) -> io::Result<PageScrollOutcome> {
        let mut record = [RELOAD_PAGE; 1 + size_of::<u64>()];
        record[1..].copy_from_slice(&navigation.to_be_bytes());
        self.page_action(&record, "browser reload deadline").await
    }

    /// Reloads after the host drops its in-memory HTTP cache.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn force_reload_page(
        &mut self,
        navigation: u64,
    ) -> io::Result<PageScrollOutcome> {
        let mut record = [FORCE_RELOAD_PAGE; 1 + size_of::<u64>()];
        record[1..].copy_from_slice(&navigation.to_be_bytes());
        self.page_action(&record, "browser force reload deadline")
            .await
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn set_page_zoom(
        &mut self,
        navigation: u64,
        millis: u16,
    ) -> io::Result<PageScrollOutcome> {
        if !(MIN_PAGE_SCALE_MILLIS..=MAX_PAGE_SCALE_MILLIS).contains(&millis) {
            return Err(invalid("invalid browser page zoom"));
        }
        let mut record = [SET_PAGE_ZOOM; 11];
        record[1..9].copy_from_slice(&navigation.to_be_bytes());
        record[9..].copy_from_slice(&millis.to_be_bytes());
        self.page_action(&record, "browser page zoom deadline")
            .await
    }

    /// How pages of a host with this device's network reach the web.
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) async fn set_page_proxy(
        &mut self,
        proxy: &PageProxy,
    ) -> io::Result<PageScrollOutcome> {
        let proxy = zeroize::Zeroizing::new(serde_json::to_vec(proxy)?);
        if proxy.len() > MAX_PAGE_PROXY_BYTES {
            return Err(invalid("the proxy setting is too long"));
        }
        let mut record = zeroize::Zeroizing::new(vec![SET_PAGE_PROXY]);
        record.extend((proxy.len() as u16).to_be_bytes());
        record.extend(&*proxy);
        self.page_action(&record, "browser page proxy deadline")
            .await
    }

    /// Returns the script's JSON result, or why the host did not run it.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn evaluate_page_script(
        &mut self,
        navigation: u64,
        script: &str,
    ) -> io::Result<Result<String, PageScrollOutcome>> {
        if !(1..=MAX_PAGE_SCRIPT_BYTES).contains(&script.len()) {
            return Err(invalid("invalid browser page script"));
        }
        if self.pending.is_some() {
            return Ok(Err(PageScrollOutcome::Busy));
        }
        let mut header = [EVALUATE_PAGE_SCRIPT; 13];
        header[1..9].copy_from_slice(&navigation.to_be_bytes());
        header[9..].copy_from_slice(&(script.len() as u32).to_be_bytes());
        let record = [header.as_slice(), script.as_bytes()].concat();
        self.script_exchange(record).await
    }

    /// `script` in the frame of this number, or `function` on the elements of
    /// the frames without one.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn frame_script(
        &mut self,
        navigation: u64,
        frame: Option<u32>,
        script: &str,
    ) -> io::Result<Result<String, PageScrollOutcome>> {
        use cate_protocol::browser_host::{EVALUATE_FRAME_SCRIPT, PAGE_FRAMES};
        if !(1..=MAX_PAGE_SCRIPT_BYTES).contains(&script.len()) {
            return Err(invalid("invalid browser page script"));
        }
        if self.pending.is_some() {
            return Ok(Err(PageScrollOutcome::Busy));
        }
        let mut record = vec![match frame {
            Some(_) => EVALUATE_FRAME_SCRIPT,
            None => PAGE_FRAMES,
        }];
        record.extend(navigation.to_be_bytes());
        record.extend(frame.iter().flat_map(|frame| frame.to_be_bytes()));
        record.extend((script.len() as u32).to_be_bytes());
        record.extend(script.as_bytes());
        self.script_exchange(record).await
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    async fn script_exchange(
        &mut self,
        record: Vec<u8>,
    ) -> io::Result<Result<String, PageScrollOutcome>> {
        self.exchange(
            DEADLINE,
            "browser page script deadline",
            async |input, output| {
                input.write_all(&record).await?;
                input.flush().await?;
                match status(output.read_u8().await?)? {
                    ProbeFrameStatus::Ok => {
                        let length = output.read_u32().await? as usize;
                        if length > MAX_PAGE_SCRIPT_RESULT_BYTES {
                            return Err(invalid("oversized browser page script result"));
                        }
                        let mut json = vec![0; length];
                        output.read_exact(&mut json).await?;
                        String::from_utf8(json)
                            .map(Ok)
                            .map_err(|_| invalid("browser page script result is not UTF-8"))
                    }
                    ProbeFrameStatus::Busy => Ok(Err(PageScrollOutcome::Busy)),
                    ProbeFrameStatus::Unavailable => Ok(Err(PageScrollOutcome::Unavailable)),
                    ProbeFrameStatus::Stale => Ok(Err(PageScrollOutcome::Stale)),
                    _ => Err(invalid("unexpected browser page script status")),
                }
            },
        )
        .await
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn pointer_page(
        &mut self,
        navigation: u64,
        x: u16,
        y: u16,
        pointer: cate_protocol::browser_host::PagePointer,
    ) -> io::Result<PageScrollOutcome> {
        let mut record = vec![cate_protocol::browser_host::POINTER_PAGE];
        record.extend_from_slice(&navigation.to_be_bytes());
        record.extend_from_slice(&x.to_be_bytes());
        record.extend_from_slice(&y.to_be_bytes());
        record.push(pointer as u8);
        self.page_input(&record).await
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn answer_page_dialog(
        &mut self,
        navigation: u64,
        accept: bool,
        text: Option<&str>,
    ) -> io::Result<PageScrollOutcome> {
        if text.is_some_and(|text| text.len() > MAX_PAGE_SCRIPT_BYTES) {
            return Err(invalid("invalid browser dialog answer"));
        }
        let mut record = vec![cate_protocol::browser_host::ANSWER_PAGE_DIALOG];
        record.extend_from_slice(&navigation.to_be_bytes());
        record.push(u8::from(accept));
        match text {
            Some(text) => {
                record.extend_from_slice(&(text.len() as u32).to_be_bytes());
                record.extend_from_slice(text.as_bytes());
            }
            None => record.extend_from_slice(&u32::MAX.to_be_bytes()),
        }
        self.page_action(&record, "browser dialog deadline").await
    }

    /// Hands chosen files to the page's pending file chooser as bytes.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn answer_page_files(
        &mut self,
        navigation: u64,
        files: &[(String, Vec<u8>)],
    ) -> io::Result<PageScrollOutcome> {
        let mut record = vec![cate_protocol::browser_host::ANSWER_PAGE_FILES];
        record.extend_from_slice(&navigation.to_be_bytes());
        push_files(&mut record, files)?;
        self.page_action(&record, "browser file chooser deadline")
            .await
    }

    /// Files the person drags over the page, drops there or pastes.
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) async fn give_page_files(
        &mut self,
        navigation: u64,
        used: PageFilesUse,
        (x, y): (u16, u16),
        files: &[(String, Vec<u8>)],
    ) -> io::Result<PageScrollOutcome> {
        let mut record = vec![GIVE_PAGE_FILES];
        record.extend_from_slice(&navigation.to_be_bytes());
        record.push(used as u8);
        record.extend_from_slice(&x.to_be_bytes());
        record.extend_from_slice(&y.to_be_bytes());
        push_files(&mut record, files)?;
        self.page_action(&record, "browser page files deadline")
            .await
    }

    /// The pending dialog or file chooser and new console messages, as JSON.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn page_controls(
        &mut self,
        navigation: u64,
        flags: u8,
    ) -> io::Result<Result<String, PageScrollOutcome>> {
        let mut record = [cate_protocol::browser_host::PAGE_CONTROL; 10];
        record[1..9].copy_from_slice(&navigation.to_be_bytes());
        record[9] = flags;
        self.page_json(&record, MAX_PAGE_SCRIPT_RESULT_BYTES).await
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn page_login(
        &mut self,
        navigation: u64,
        command: &cate_protocol::browser_host::LoginCommand,
    ) -> io::Result<Result<String, PageScrollOutcome>> {
        let command = zeroize::Zeroizing::new(
            serde_json::to_vec(command).map_err(|_| invalid("invalid page login"))?,
        );
        if command.len() > cate_protocol::browser_host::MAX_PAGE_LOGIN_BYTES {
            return Err(invalid("invalid page login"));
        }
        let mut header = [cate_protocol::browser_host::LOGIN_PAGE; 13];
        header[1..9].copy_from_slice(&navigation.to_be_bytes());
        header[9..].copy_from_slice(&(command.len() as u32).to_be_bytes());
        let record = zeroize::Zeroizing::new([header.as_slice(), &command].concat());
        self.page_json(&record, MAX_PAGE_SCRIPT_RESULT_BYTES).await
    }

    /// What the page shows outside its picture.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn page_state(&mut self, navigation: u64) -> io::Result<Option<PageState>> {
        let mut record = [PAGE_STATE; 9];
        record[1..].copy_from_slice(&navigation.to_be_bytes());
        self.page_json(&record, MAX_PAGE_STATE_BYTES)
            .await?
            .ok()
            .map(|json| {
                serde_json::from_str(&json).map_err(|_| invalid("invalid browser page state"))
            })
            .transpose()
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn answer_page_request(
        &mut self,
        navigation: u64,
        answer: &PageAnswer,
    ) -> io::Result<PageScrollOutcome> {
        let json = serde_json::to_vec(answer)?;
        if json.len() > MAX_PAGE_ANSWER_BYTES {
            return Err(invalid("invalid browser page answer"));
        }
        let mut record = vec![ANSWER_PAGE_REQUEST];
        record.extend_from_slice(&navigation.to_be_bytes());
        record.extend_from_slice(&(json.len() as u32).to_be_bytes());
        record.extend_from_slice(&json);
        self.page_action(&record, "browser page answer deadline")
            .await
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn stop_page(&mut self, navigation: u64) -> io::Result<PageScrollOutcome> {
        let mut record = [STOP_PAGE; 9];
        record[1..].copy_from_slice(&navigation.to_be_bytes());
        self.page_action(&record, "browser stop deadline").await
    }

    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) async fn download_page(
        &mut self,
        navigation: u64,
        url: &str,
    ) -> io::Result<PageScrollOutcome> {
        if url.len() > MAX_DOWNLOAD_URL_BYTES {
            return Err(invalid("invalid browser download address"));
        }
        let mut record = vec![DOWNLOAD_PAGE];
        record.extend_from_slice(&navigation.to_be_bytes());
        record.extend_from_slice(&(url.len() as u32).to_be_bytes());
        record.extend_from_slice(url.as_bytes());
        self.page_action(&record, "browser download deadline").await
    }

    /// A page nobody sees draws nothing.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn show_page(
        &mut self,
        slot: u64,
        visible: bool,
    ) -> io::Result<PageScrollOutcome> {
        let mut record = [SHOW_PAGE; 10];
        record[1..9].copy_from_slice(&slot.to_be_bytes());
        record[9] = visible.into();
        self.page_action(&record, "browser page visibility deadline")
            .await
    }

    /// The title of a page in the back, once it is loaded.
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) async fn page_title(&mut self, slot: u64) -> io::Result<Option<String>> {
        let mut record = [PAGE_TITLE; 9];
        record[1..].copy_from_slice(&slot.to_be_bytes());
        match self.page_json(&record, MAX_PAGE_STATE_BYTES).await? {
            Ok(json) => {
                serde_json::from_str(&json).map_err(|_| invalid("invalid browser page title"))
            }
            Err(_) => Ok(None),
        }
    }

    /// Pages save their files in this folder.
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) async fn save_downloads_in(
        &mut self,
        folder: &std::path::Path,
    ) -> io::Result<PageScrollOutcome> {
        let folder = folder.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
        let length = u16::try_from(folder.len()).map_err(io::Error::other)?;
        let mut record = vec![SAVE_DOWNLOADS_IN];
        record.extend(length.to_be_bytes());
        record.extend(folder.as_bytes());
        self.page_action(&record, "browser download folder deadline")
            .await
    }

    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) async fn page_downloads(&mut self) -> io::Result<Vec<PageDownload>> {
        match self
            .page_json(&[PAGE_DOWNLOADS], MAX_PAGE_STATE_BYTES)
            .await?
        {
            Ok(json) => {
                serde_json::from_str(&json).map_err(|_| invalid("invalid browser downloads"))
            }
            Err(_) => Ok(Vec::new()),
        }
    }

    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) async fn cancel_page_download(&mut self, id: u64) -> io::Result<PageScrollOutcome> {
        let mut record = [CANCEL_PAGE_DOWNLOAD; 9];
        record[1..].copy_from_slice(&id.to_be_bytes());
        self.page_action(&record, "browser download deadline").await
    }

    /// Puts a page that another one opened into the selected slot.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn take_opened_page(&mut self, id: u64) -> io::Result<PageScrollOutcome> {
        let mut record = [TAKE_OPENED_PAGE; 9];
        record[1..].copy_from_slice(&id.to_be_bytes());
        self.page_action(&record, "browser opened page deadline")
            .await
    }

    /// Hands the page these mouse events in order.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn mouse_page(
        &mut self,
        navigation: u64,
        events: &[PageMouse],
    ) -> io::Result<PageScrollOutcome> {
        if !(1..=MAX_PAGE_MOUSE_EVENTS).contains(&events.len()) {
            return Err(invalid("invalid browser mouse event count"));
        }
        let mut record = vec![MOUSE_PAGE];
        record.extend_from_slice(&navigation.to_be_bytes());
        record.push(events.len() as u8);
        for event in events {
            record.extend_from_slice(&event.encode());
        }
        self.page_input(&record).await
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    async fn page_json(
        &mut self,
        record: &[u8],
        limit: usize,
    ) -> io::Result<Result<String, PageScrollOutcome>> {
        if self.pending.is_some() {
            return Ok(Err(PageScrollOutcome::Busy));
        }
        self.exchange(
            DEADLINE,
            "browser page controls deadline",
            async |input, output| {
                input.write_all(record).await?;
                input.flush().await?;
                match status(output.read_u8().await?)? {
                    ProbeFrameStatus::Ok => {
                        let length = output.read_u32().await? as usize;
                        if length > limit {
                            return Err(invalid("oversized browser page controls"));
                        }
                        let mut json = vec![0; length];
                        output.read_exact(&mut json).await?;
                        String::from_utf8(json)
                            .map(Ok)
                            .map_err(|_| invalid("browser page controls are not UTF-8"))
                    }
                    ProbeFrameStatus::Busy => Ok(Err(PageScrollOutcome::Busy)),
                    ProbeFrameStatus::Unavailable => Ok(Err(PageScrollOutcome::Unavailable)),
                    ProbeFrameStatus::Stale => Ok(Err(PageScrollOutcome::Stale)),
                    _ => Err(invalid("unexpected browser page controls status")),
                }
            },
        )
        .await
    }

    /// The viewport as the page last painted it: width, height and RGBA.
    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn capture_page(
        &mut self,
        navigation: u64,
    ) -> io::Result<Result<(u16, u16, Vec<u8>), PageScrollOutcome>> {
        if self.pending.is_some() {
            return Ok(Err(PageScrollOutcome::Busy));
        }
        let mut record = [CAPTURE_PAGE; 9];
        record[1..].copy_from_slice(&navigation.to_be_bytes());
        self.exchange(
            DEADLINE,
            "browser page capture deadline",
            async |input, output| {
                input.write_all(&record).await?;
                input.flush().await?;
                match status(output.read_u8().await?)? {
                    ProbeFrameStatus::Ok => {
                        let width = output.read_u16().await?;
                        let height = output.read_u16().await?;
                        let side = 1..=MAX_PAGE_CAPTURE_SIDE;
                        if !side.contains(&width) || !side.contains(&height) {
                            return Err(invalid("invalid browser page capture size"));
                        }
                        let mut rgba = vec![0; usize::from(width) * usize::from(height) * 4];
                        output.read_exact(&mut rgba).await?;
                        Ok(Ok((width, height, rgba)))
                    }
                    ProbeFrameStatus::Busy => Ok(Err(PageScrollOutcome::Busy)),
                    ProbeFrameStatus::Unavailable => Ok(Err(PageScrollOutcome::Unavailable)),
                    ProbeFrameStatus::Stale => Ok(Err(PageScrollOutcome::Stale)),
                    _ => Err(invalid("unexpected browser page capture status")),
                }
            },
        )
        .await
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn traverse_page(
        &mut self,
        navigation: u64,
        direction: PageHistoryDirection,
    ) -> io::Result<PageScrollOutcome> {
        let mut record = [TRAVERSE_PAGE_HISTORY; 10];
        record[1..9].copy_from_slice(&navigation.to_be_bytes());
        record[9] = direction as u8;
        self.page_action(&record, "browser traversal deadline")
            .await
    }

    #[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
    pub(crate) async fn page_history(
        &mut self,
        navigation: u64,
    ) -> io::Result<Option<PageHistoryState>> {
        if self.pending.is_some() {
            return Ok(None);
        }
        let mut record = [GET_PAGE_HISTORY; 9];
        record[1..].copy_from_slice(&navigation.to_be_bytes());
        self.exchange(
            DEADLINE,
            "browser history deadline",
            async |input, output| {
                input.write_all(&record).await?;
                input.flush().await?;
                match status(output.read_u8().await?)? {
                    ProbeFrameStatus::Ok => PageHistoryState::decode(output.read_u8().await?)
                        .map(Some)
                        .ok_or_else(|| invalid("invalid browser history state")),
                    ProbeFrameStatus::Busy
                    | ProbeFrameStatus::Stale
                    | ProbeFrameStatus::Unavailable => Ok(None),
                    _ => Err(invalid("unexpected browser history status")),
                }
            },
        )
        .await
    }

    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) async fn page_favicon(
        &mut self,
        navigation: u64,
        revision: u64,
    ) -> io::Result<Option<(u64, Option<PageFavicon>)>> {
        if self.pending.is_some() {
            return Ok(None);
        }
        let mut record = [GET_PAGE_FAVICON; 17];
        record[1..9].copy_from_slice(&navigation.to_be_bytes());
        record[9..].copy_from_slice(&revision.to_be_bytes());
        self.exchange(
            DEADLINE,
            "browser favicon deadline",
            async |input, output| {
                input.write_all(&record).await?;
                input.flush().await?;
                match status(output.read_u8().await?)? {
                    ProbeFrameStatus::Ok => {
                        let current = output.read_u64().await?;
                        if current == 0 || current == revision {
                            return Err(invalid("invalid browser favicon revision"));
                        }
                        let icon = match output.read_u8().await? {
                            0 => None,
                            1 => {
                                let page_url = read_favicon_url(output).await?;
                                let request_url = read_favicon_url(output).await?;
                                let response_url = read_favicon_url(output).await?;
                                let mut rgba = vec![0; PAGE_FAVICON_BYTES];
                                output.read_exact(&mut rgba).await?;
                                Some(PageFavicon {
                                    page_url,
                                    request_url,
                                    response_url,
                                    rgba,
                                })
                            }
                            _ => return Err(invalid("invalid browser favicon presence")),
                        };
                        Ok(Some((current, icon)))
                    }
                    ProbeFrameStatus::Busy
                    | ProbeFrameStatus::Stale
                    | ProbeFrameStatus::Unavailable
                    | ProbeFrameStatus::Unchanged => Ok(None),
                    _ => Err(invalid("unexpected browser favicon status")),
                }
            },
        )
        .await
    }

    async fn page_input(&mut self, record: &[u8]) -> io::Result<PageScrollOutcome> {
        self.page_action(record, "browser input deadline").await
    }

    async fn page_action(
        &mut self,
        record: &[u8],
        deadline_message: &'static str,
    ) -> io::Result<PageScrollOutcome> {
        if self.pending.is_some() {
            return Ok(PageScrollOutcome::Busy);
        }
        self.exchange(DEADLINE, deadline_message, async |input, output| {
            input.write_all(record).await?;
            input.flush().await?;
            match status(output.read_u8().await?)? {
                ProbeFrameStatus::Ok => Ok(PageScrollOutcome::Applied),
                ProbeFrameStatus::Busy => Ok(PageScrollOutcome::Busy),
                ProbeFrameStatus::Unavailable => Ok(PageScrollOutcome::Unavailable),
                ProbeFrameStatus::Stale => Ok(PageScrollOutcome::Stale),
                ProbeFrameStatus::Unchanged
                | ProbeFrameStatus::Navigation
                | ProbeFrameStatus::DocumentTitle
                | ProbeFrameStatus::DocumentLoaded => {
                    Err(invalid("unexpected browser page action status"))
                }
            }
        })
        .await
    }

    /// Request one frame. An outstanding import still holds capacity after
    /// demand changes, until the caller reports that its GPU work drained.
    pub async fn pull(&mut self, demand: &FrameDemand) -> io::Result<ProbePull> {
        self.pull_request(demand, &[PULL_PROBE_FRAME]).await
    }

    /// Ask the application browser host for the current page at a physical size.
    pub async fn pull_page(
        &mut self,
        demand: &FrameDemand,
        width: u16,
        height: u16,
        url: &str,
    ) -> io::Result<ProbePull> {
        self.pull_page_generation(demand, demand.navigation, width, height, url, false)
            .await
    }

    pub(super) async fn pull_page_generation(
        &mut self,
        demand: &FrameDemand,
        navigation: u64,
        width: u16,
        height: u16,
        url: &str,
        changed_only: bool,
    ) -> io::Result<ProbePull> {
        let opcode = if changed_only {
            PULL_CHANGED_PAGE_FRAME
        } else {
            PULL_PAGE_FRAME
        };
        self.pull_page_record(demand, navigation, width, height, url, opcode)
            .await
    }

    pub(super) async fn pull_page_record(
        &mut self,
        demand: &FrameDemand,
        navigation: u64,
        width: u16,
        height: u16,
        url: &str,
        opcode: u8,
    ) -> io::Result<ProbePull> {
        let header = PageFrameRequest {
            navigation,
            width,
            height,
            url_bytes: u16::try_from(url.len()).unwrap_or(0),
        }
        .encode()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid page frame demand"))?;
        let mut record = Vec::with_capacity(1 + header.len() + url.len());
        record.push(opcode);
        record.extend_from_slice(&header);
        record.extend_from_slice(url.as_bytes());
        let result = self.pull_request(demand, &record).await?;
        if matches!(opcode, PULL_PAGE_FRAME | PULL_PDF_FRAME)
            && matches!(result, ProbePull::Unavailable)
        {
            // An unavailable snapshot carries no frame grant. Let the same
            // WebView finish painting under a second bounded exchange.
            return self.pull_request(demand, &record).await;
        }
        Ok(result)
    }

    async fn pull_request(&mut self, demand: &FrameDemand, record: &[u8]) -> io::Result<ProbePull> {
        self.set_demand(Some(demand.clone()));
        if self.input.is_none() {
            return Err(closed());
        }
        if self.pending.is_some() {
            return Ok(ProbePull::Busy);
        }
        let last_sequence = self.last_sequence;
        let opcode = record[0];
        let response = self
            .exchange(
                FRAME_DEADLINE,
                "browser frame deadline",
                async |input, output| {
                    input.write_all(record).await?;
                    input.flush().await?;
                    match status(output.read_u8().await?)? {
                        ProbeFrameStatus::Busy => Ok(PullResponse::Busy),
                        ProbeFrameStatus::Unavailable => Ok(PullResponse::Unavailable),
                        ProbeFrameStatus::Unchanged
                            if matches!(
                                opcode,
                                PULL_PAGE_FRAME
                                    | PULL_CHANGED_PAGE_FRAME
                                    | PULL_PDF_FRAME
                                    | PULL_CHANGED_PDF_FRAME
                            ) =>
                        {
                            Ok(PullResponse::Unchanged)
                        }
                        ProbeFrameStatus::Stale
                            if matches!(
                                opcode,
                                ADOPT_PAGE_FRAME | PULL_PDF_FRAME | PULL_CHANGED_PDF_FRAME
                            ) =>
                        {
                            Ok(PullResponse::Stale)
                        }
                        ProbeFrameStatus::Navigation
                            if matches!(opcode, PULL_PAGE_FRAME | PULL_CHANGED_PAGE_FRAME) =>
                        {
                            let len = usize::from(output.read_u16().await?);
                            if !(1..=cate_model::MAX_BROWSER_URL_BYTES).contains(&len) {
                                return Err(invalid("invalid browser navigation length"));
                            }
                            let mut bytes = vec![0; len];
                            output.read_exact(&mut bytes).await?;
                            let url = String::from_utf8(bytes)
                                .ok()
                                .filter(|url| valid_page_navigation_url(url))
                                .ok_or_else(|| invalid("invalid browser navigation URL"))?;
                            Ok(PullResponse::Navigation(url))
                        }
                        frame_status @ (ProbeFrameStatus::Ok
                        | ProbeFrameStatus::DocumentLoaded
                        | ProbeFrameStatus::DocumentTitle)
                            if !matches!(
                                opcode,
                                PULL_PROBE_FRAME | PULL_PDF_FRAME | PULL_CHANGED_PDF_FRAME
                            ) || frame_status == ProbeFrameStatus::Ok =>
                        {
                            let sequence = output.read_u64().await?;
                            if sequence <= last_sequence {
                                return Err(invalid("out-of-order browser frame sequence"));
                            }
                            let document_title = if frame_status == ProbeFrameStatus::DocumentTitle
                            {
                                let len = usize::from(output.read_u16().await?);
                                if len > MAX_BROWSER_TITLE_BYTES {
                                    return Err(invalid("invalid browser title length"));
                                }
                                let mut bytes = vec![0; len];
                                output.read_exact(&mut bytes).await?;
                                Some(
                                    String::from_utf8(bytes)
                                        .ok()
                                        .filter(|title| valid_page_title(title))
                                        .ok_or_else(|| invalid("invalid browser title"))?,
                                )
                            } else {
                                None
                            };
                            Ok(PullResponse::Frame {
                                sequence,
                                document_loaded: frame_status != ProbeFrameStatus::Ok,
                                document_title,
                            })
                        }
                        ProbeFrameStatus::Ok
                        | ProbeFrameStatus::DocumentLoaded
                        | ProbeFrameStatus::DocumentTitle
                        | ProbeFrameStatus::Stale
                        | ProbeFrameStatus::Unchanged
                        | ProbeFrameStatus::Navigation => {
                            Err(invalid("unexpected browser frame status"))
                        }
                    }
                },
            )
            .await?;
        let (sequence, document_loaded, document_title) = match response {
            PullResponse::Frame {
                sequence,
                document_loaded,
                document_title,
            } => (sequence, document_loaded, document_title),
            PullResponse::Busy => return Ok(ProbePull::Busy),
            PullResponse::Unavailable => return Ok(ProbePull::Unavailable),
            PullResponse::Unchanged => return Ok(ProbePull::Unchanged),
            PullResponse::Navigation(url) => return Ok(ProbePull::Navigation(url)),
            PullResponse::Stale => return Ok(ProbePull::Stale),
        };
        let import = self
            .frames
            .begin(demand, sequence)
            .expect("the current demand and new sequence have available capacity");
        self.last_sequence = sequence;
        self.pending = Some(import.clone());
        Ok(ProbePull::Frame(ProbeFrame {
            sequence,
            import,
            document_loaded,
            document_title,
        }))
    }

    /// Release the source only when the native work has drained. A retired
    /// demand still releases the source but discards the completed image.
    pub async fn finish(&mut self, frame: ProbeFrame, surface: Option<T>) -> io::Result<bool> {
        if !self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.matches(&frame.import))
        {
            return Ok(false);
        }
        let mut request = [RELEASE_PROBE_FRAME; 9];
        request[1..].copy_from_slice(&frame.sequence.to_be_bytes());
        let release = self
            .exchange(DEADLINE, "browser frame deadline", async |input, output| {
                input.write_all(&request).await?;
                input.flush().await?;
                if status(output.read_u8().await?)? != ProbeFrameStatus::Ok {
                    return Err(invalid("browser host refused the exact frame release"));
                }
                Ok(())
            })
            .await;
        self.pending = None;
        match release {
            Ok(()) => Ok(self.frames.complete(frame.import, surface)),
            Err(error) => {
                self.frames.complete(frame.import, None);
                Err(error)
            }
        }
    }

    pub(super) async fn exchange<V>(
        &mut self,
        deadline: Duration,
        timeout_message: &'static str,
        exchange: impl AsyncFnOnce(&mut W, &mut R) -> io::Result<V>,
    ) -> io::Result<V> {
        let mut input = self.input.take().ok_or_else(closed)?;
        // Cancellation and framing errors retire the write side.
        let result = timeout(deadline, exchange(&mut input, &mut self.output))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, timeout_message))??;
        self.input = Some(input);
        Ok(result)
    }
}

#[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin, T> BrowserFrameProbe<R, W, T> {
    pub(super) async fn open_page_slot(&mut self) -> io::Result<PageSlotOpen> {
        if self.pending.is_some() {
            return Ok(PageSlotOpen::Busy);
        }
        self.exchange(
            DEADLINE,
            "browser page slot deadline",
            async |input, output| {
                input.write_u8(OPEN_PAGE_SLOT).await?;
                input.flush().await?;
                match status(output.read_u8().await?)? {
                    ProbeFrameStatus::Ok => NonZeroU64::new(output.read_u64().await?)
                        .map(PageSlotOpen::Opened)
                        .ok_or_else(|| invalid("browser host returned the implicit page slot ID")),
                    ProbeFrameStatus::Busy => Ok(PageSlotOpen::Busy),
                    ProbeFrameStatus::Unavailable => Ok(PageSlotOpen::Unavailable),
                    _ => Err(invalid("unexpected browser page slot open status")),
                }
            },
        )
        .await
    }

    /// No explicit slot selects the legacy page used for PDF.
    pub(super) async fn select_page_slot(
        &mut self,
        slot: Option<NonZeroU64>,
    ) -> io::Result<PageScrollOutcome> {
        let slot = slot.map_or(0, NonZeroU64::get);
        if self.selected == Some(slot) {
            return Ok(PageScrollOutcome::Applied);
        }
        let outcome = self.page_slot_action(SELECT_PAGE_SLOT, slot).await?;
        if outcome == PageScrollOutcome::Applied {
            self.selected = Some(slot);
        }
        Ok(outcome)
    }

    pub(super) async fn retire_page_slot(
        &mut self,
        slot: NonZeroU64,
    ) -> io::Result<PageScrollOutcome> {
        self.selected.take_if(|selected| *selected == slot.get());
        self.page_slot_action(RETIRE_PAGE_SLOT, slot.get()).await
    }

    async fn page_slot_action(&mut self, opcode: u8, slot: u64) -> io::Result<PageScrollOutcome> {
        let mut record = [opcode; 1 + PAGE_SLOT_BYTES];
        record[1..].copy_from_slice(&slot.to_be_bytes());
        self.page_action(&record, "browser page slot deadline")
            .await
    }
}

fn status(value: u8) -> io::Result<ProbeFrameStatus> {
    ProbeFrameStatus::decode(value).ok_or_else(|| invalid("invalid browser frame status"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "browser frame control closed")
}

/// Names and contents, as `ANSWER_PAGE_FILES` ends.
#[cfg(any(test, all(target_os = "macos", feature = "native-ui")))]
fn push_files(record: &mut Vec<u8>, files: &[(String, Vec<u8>)]) -> io::Result<()> {
    use cate_protocol::browser_host::{
        MAX_PAGE_FILE_NAME_BYTES, MAX_PAGE_FILES, MAX_PAGE_FILES_BYTES,
    };
    let total: usize = files.iter().map(|(_, bytes)| bytes.len()).sum();
    if files.len() > MAX_PAGE_FILES
        || total > MAX_PAGE_FILES_BYTES
        || files
            .iter()
            .any(|(name, _)| !(1..=MAX_PAGE_FILE_NAME_BYTES).contains(&name.len()))
    {
        return Err(invalid("invalid files for a browser page"));
    }
    record.push(files.len() as u8);
    for (name, bytes) in files {
        record.extend_from_slice(&(name.len() as u16).to_be_bytes());
        record.extend_from_slice(name.as_bytes());
        record.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        record.extend_from_slice(bytes);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::PanelId;
    use cate_protocol::browser_host::{
        BootstrapStatus, MAX_PAGE_SCROLL_DELTA, PAGE_KEY_HEADER_BYTES, PageKeyHeader, RECORD_BYTES,
        bootstrap_reply,
    };
    use tokio::{io::DuplexStream, sync::oneshot};

    fn demand(tab: u64) -> FrameDemand {
        FrameDemand {
            attachment: 1,
            panel: PanelId::new("browser").unwrap(),
            tab,
            navigation: 1,
            viewport: 1,
            host: 1,
        }
    }

    async fn accept(input: &mut DuplexStream, output: &mut DuplexStream) {
        let mut opening = [0; RECORD_BYTES];
        input.read_exact(&mut opening).await.unwrap();
        output
            .write_all(&bootstrap_reply(opening, BootstrapStatus::Accepted).unwrap())
            .await
            .unwrap();
    }

    async fn send_frame(input: &mut DuplexStream, output: &mut DuplexStream, sequence: u64) {
        assert_eq!(input.read_u8().await.unwrap(), PULL_PROBE_FRAME);
        output.write_u8(ProbeFrameStatus::Ok as u8).await.unwrap();
        output.write_u64(sequence).await.unwrap();
    }

    async fn accept_release(input: &mut DuplexStream, output: &mut DuplexStream, sequence: u64) {
        assert_eq!(input.read_u8().await.unwrap(), RELEASE_PROBE_FRAME);
        assert_eq!(input.read_u64().await.unwrap(), sequence);
        output.write_u8(ProbeFrameStatus::Ok as u8).await.unwrap();
    }

    #[tokio::test]
    async fn a_key_press_lends_the_clipboard_once_and_takes_back_only_a_copy() {
        use cate_protocol::browser_host::{
            PAGE_KEY_PRESS_HEADER_BYTES, PageKeyModifiers, PageKeyPressHeader,
        };
        let press = |key: &str, clipboard: Option<&str>| PageKeyPress {
            modifiers: PageKeyModifiers {
                command: true,
                ..PageKeyModifiers::default()
            },
            repeat: false,
            answer: false,
            key: key.into(),
            code: String::new(),
            clipboard: clipboard.map(str::to_owned),
        };
        let sent = [
            press("v", Some("lent")),
            press("c", None),
            press("k", None),
            press("k", None),
        ];
        let expected = sent.clone();
        let (input, mut host_input) = tokio::io::duplex(256);
        let (output, mut host_output) = tokio::io::duplex(256);
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            let replies: [&[u8]; 4] = [
                &[0, 1, 255, 255, 255, 255],
                b"\0\x01\0\0\0\x04copy",
                &[ProbeFrameStatus::Stale as u8],
                // Text for a key that copies nothing ends the connection.
                b"\0\x01\0\0\0\x04copy",
            ];
            for (press, reply) in expected.into_iter().zip(replies) {
                assert_eq!(host_input.read_u8().await.unwrap(), PRESS_PAGE_KEY);
                let mut header = [0; PAGE_KEY_PRESS_HEADER_BYTES];
                host_input.read_exact(&mut header).await.unwrap();
                let header = PageKeyPressHeader::decode(header).unwrap();
                assert_eq!(header.navigation, 7);
                let mut payload = vec![0; header.payload_len()];
                host_input.read_exact(&mut payload).await.unwrap();
                assert_eq!(header.decode_press(payload), Ok(press));
                host_output.write_all(reply).await.unwrap();
            }
        });
        let mut frames = BrowserFrameProbe::<_, _, ()>::connect(input, output)
            .await
            .unwrap();
        let [paste, copy, stale, forged] = &sent;
        assert_eq!(
            frames.press_page(7, paste).await.unwrap(),
            Ok((PageKeyUse::Used, None))
        );
        assert_eq!(
            frames.press_page(7, copy).await.unwrap(),
            Ok((PageKeyUse::Used, Some("copy".into())))
        );
        assert_eq!(
            frames.press_page(7, stale).await.unwrap(),
            Err(PageScrollOutcome::Stale)
        );
        let error = frames.press_page(7, forged).await.unwrap_err();
        assert!(!error.to_string().contains("copy\0") && !frames.is_open());
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn page_controls_send_exact_records_and_read_bounded_script_results() {
        let (input, mut host_input) = tokio::io::duplex(256);
        let (output, mut host_output) = tokio::io::duplex(256);
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            assert_eq!(host_input.read_u8().await.unwrap(), SET_PAGE_ZOOM);
            assert_eq!(host_input.read_u64().await.unwrap(), 7);
            assert_eq!(host_input.read_u16().await.unwrap(), 1250);
            host_output
                .write_u8(ProbeFrameStatus::Ok as u8)
                .await
                .unwrap();
            assert_eq!(host_input.read_u8().await.unwrap(), FORCE_RELOAD_PAGE);
            assert_eq!(host_input.read_u64().await.unwrap(), 7);
            host_output
                .write_u8(ProbeFrameStatus::Stale as u8)
                .await
                .unwrap();
            for reply in [Some(br#"{"a":1}"#.as_slice()), None] {
                assert_eq!(host_input.read_u8().await.unwrap(), EVALUATE_PAGE_SCRIPT);
                assert_eq!(host_input.read_u64().await.unwrap(), 7);
                let length = host_input.read_u32().await.unwrap();
                let mut script = vec![0; length as usize];
                host_input.read_exact(&mut script).await.unwrap();
                assert_eq!(script, b"({a: 1})");
                match reply {
                    Some(json) => {
                        host_output
                            .write_u8(ProbeFrameStatus::Ok as u8)
                            .await
                            .unwrap();
                        host_output.write_u32(json.len() as u32).await.unwrap();
                        host_output.write_all(json).await.unwrap();
                    }
                    None => host_output
                        .write_u8(ProbeFrameStatus::Unavailable as u8)
                        .await
                        .unwrap(),
                }
            }
        });
        let mut frames = BrowserFrameProbe::<_, _, ()>::connect(input, output)
            .await
            .unwrap();
        assert_eq!(
            frames.set_page_zoom(7, 99).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            frames.set_page_zoom(7, 1250).await.unwrap(),
            PageScrollOutcome::Applied
        );
        assert_eq!(
            frames.force_reload_page(7).await.unwrap(),
            PageScrollOutcome::Stale
        );
        assert_eq!(
            frames.evaluate_page_script(7, "").await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            frames.evaluate_page_script(7, "({a: 1})").await.unwrap(),
            Ok(r#"{"a":1}"#.to_owned())
        );
        assert_eq!(
            frames.evaluate_page_script(7, "({a: 1})").await.unwrap(),
            Err(PageScrollOutcome::Unavailable)
        );
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn page_slot_wire_commands_drain_exact_status_and_respect_frame_capacity() {
        let (input, mut host_input) = tokio::io::duplex(128);
        let (output, mut host_output) = tokio::io::duplex(64);
        let slot = NonZeroU64::new(0x0102_0304_0506_0708).unwrap();
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            for reply in [
                ProbeFrameStatus::Busy,
                ProbeFrameStatus::Unavailable,
                ProbeFrameStatus::Ok,
            ] {
                assert_eq!(host_input.read_u8().await.unwrap(), OPEN_PAGE_SLOT);
                host_output.write_u8(reply as u8).await.unwrap();
            }
            host_output.write_u64(slot.get()).await.unwrap();
            for (opcode, expected, reply) in [
                (SELECT_PAGE_SLOT, slot.get(), ProbeFrameStatus::Ok),
                (SELECT_PAGE_SLOT, 0, ProbeFrameStatus::Ok),
                (RETIRE_PAGE_SLOT, slot.get(), ProbeFrameStatus::Stale),
            ] {
                assert_eq!(host_input.read_u8().await.unwrap(), opcode);
                assert_eq!(host_input.read_u64().await.unwrap(), expected);
                host_output.write_u8(reply as u8).await.unwrap();
            }
            send_frame(&mut host_input, &mut host_output, 1).await;
            // Local slot controls return Busy without interrupting this release.
            accept_release(&mut host_input, &mut host_output, 1).await;
        });
        let mut probe = BrowserFrameProbe::<_, _, ()>::connect(input, output)
            .await
            .unwrap();
        assert_eq!(probe.open_page_slot().await.unwrap(), PageSlotOpen::Busy);
        assert_eq!(
            probe.open_page_slot().await.unwrap(),
            PageSlotOpen::Unavailable
        );
        assert_eq!(
            probe.open_page_slot().await.unwrap(),
            PageSlotOpen::Opened(slot)
        );
        for target in [Some(slot), None] {
            assert_eq!(
                probe.select_page_slot(target).await.unwrap(),
                PageScrollOutcome::Applied
            );
        }
        assert_eq!(
            probe.retire_page_slot(slot).await.unwrap(),
            PageScrollOutcome::Stale
        );
        let ProbePull::Frame(frame) = probe.pull(&demand(1)).await.unwrap() else {
            panic!("expected a probe frame after the slot commands");
        };
        assert_eq!(probe.open_page_slot().await.unwrap(), PageSlotOpen::Busy);
        assert_eq!(
            probe.select_page_slot(Some(slot)).await.unwrap(),
            PageScrollOutcome::Busy
        );
        assert_eq!(
            probe.retire_page_slot(slot).await.unwrap(),
            PageScrollOutcome::Busy
        );
        assert!(probe.finish(frame, Some(())).await.unwrap());
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn malformed_open_page_slot_reply_closes_the_writer() {
        for (status, id) in [
            (ProbeFrameStatus::Ok, Some(0)),
            (ProbeFrameStatus::Unchanged, None),
        ] {
            let (input, mut host_input) = tokio::io::duplex(64);
            let (output, mut host_output) = tokio::io::duplex(64);
            let peer = tokio::spawn(async move {
                assert_eq!(host_input.read_u8().await.unwrap(), OPEN_PAGE_SLOT);
                host_output.write_u8(status as u8).await.unwrap();
                if let Some(id) = id {
                    host_output.write_u64(id).await.unwrap();
                }
            });
            let mut probe = BrowserFrameProbe::<_, _, ()>::accepted(input, output);
            assert_eq!(
                probe.open_page_slot().await.unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert!(!probe.is_open());
            peer.await.unwrap();
        }
    }

    #[tokio::test]
    async fn unavailable_snapshot_retries_once_and_busy_leaves_the_pipe_open() {
        use ProbeFrameStatus::{Busy, Ok, Unavailable};
        let (input, mut host_input) = tokio::io::duplex(128);
        let (output, mut host_output) = tokio::io::duplex(64);
        let url = "http://localhost/recover";
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            let header = PageFrameRequest {
                navigation: 1,
                width: 64,
                height: 64,
                url_bytes: url.len() as u16,
            }
            .encode()
            .unwrap();
            let mut expected = vec![PULL_PAGE_FRAME];
            expected.extend_from_slice(&header);
            expected.extend_from_slice(url.as_bytes());
            let mut record = vec![0; expected.len()];
            for reply in [Unavailable, Unavailable, Busy, Unavailable, Ok] {
                host_input.read_exact(&mut record).await.unwrap();
                assert_eq!(record, expected);
                host_output.write_u8(reply as u8).await.unwrap();
            }
            host_output.write_u64(1).await.unwrap();
            accept_release(&mut host_input, &mut host_output, 1).await;
        });
        let mut probe = BrowserFrameProbe::connect(input, output).await.unwrap();
        let demand = demand(1);
        assert!(matches!(
            probe.pull_page(&demand, 64, 64, url).await.unwrap(),
            ProbePull::Unavailable
        ));
        assert!(matches!(
            probe.pull_page(&demand, 64, 64, url).await.unwrap(),
            ProbePull::Busy
        ));
        let ProbePull::Frame(frame) = probe.pull_page(&demand, 64, 64, url).await.unwrap() else {
            panic!("expected the recovered snapshot");
        };
        assert_eq!(frame.sequence(), 1);
        assert!(probe.finish(frame, Some("recovered")).await.unwrap());
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn unchanged_page_keeps_the_copy_and_consumes_no_sequence() {
        let (input, mut host_input) = tokio::io::duplex(128);
        let (output, mut host_output) = tokio::io::duplex(64);
        let url = "http://localhost/animation";
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            for (opcode, sequence) in [
                (PULL_PAGE_FRAME, Some(1)),
                (PULL_CHANGED_PAGE_FRAME, None),
                (PULL_CHANGED_PAGE_FRAME, Some(2)),
            ] {
                assert_eq!(host_input.read_u8().await.unwrap(), opcode);
                let mut record =
                    vec![0; cate_protocol::browser_host::PAGE_FRAME_HEADER_BYTES + url.len()];
                host_input.read_exact(&mut record).await.unwrap();
                assert!(record.ends_with(url.as_bytes()));
                if let Some(sequence) = sequence {
                    host_output
                        .write_u8(ProbeFrameStatus::Ok as u8)
                        .await
                        .unwrap();
                    host_output.write_u64(sequence).await.unwrap();
                    accept_release(&mut host_input, &mut host_output, sequence).await;
                } else {
                    host_output
                        .write_u8(ProbeFrameStatus::Unchanged as u8)
                        .await
                        .unwrap();
                }
            }
        });
        let mut probe = BrowserFrameProbe::connect(input, output).await.unwrap();
        let demand = demand(1);
        let ProbePull::Frame(first) = probe.pull_page(&demand, 64, 64, url).await.unwrap() else {
            panic!("expected initial snapshot");
        };
        assert!(probe.finish(first, Some("initial")).await.unwrap());
        assert!(matches!(
            probe
                .pull_page_generation(&demand, 1, 64, 64, url, true)
                .await
                .unwrap(),
            ProbePull::Unchanged
        ));
        assert_eq!(probe.displayed(), Some(&"initial"));
        let ProbePull::Frame(second) = probe
            .pull_page_generation(&demand, 1, 64, 64, url, true)
            .await
            .unwrap()
        else {
            panic!("expected changed snapshot");
        };
        assert_eq!(second.sequence(), 2);
        assert!(probe.finish(second, Some("updated")).await.unwrap());
        assert_eq!(probe.displayed(), Some(&"updated"));
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn pdf_frame_records_use_the_capture_and_retire_without_web_receipts() {
        let (input, mut host_input) = tokio::io::duplex(128);
        let (output, mut host_output) = tokio::io::duplex(64);
        let origin = "cate-pdf://0123456789abcdef0123456789abcdef";
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            for (opcode, status) in [
                (PULL_PDF_FRAME, ProbeFrameStatus::Ok),
                (PULL_CHANGED_PDF_FRAME, ProbeFrameStatus::Unchanged),
                (PULL_CHANGED_PDF_FRAME, ProbeFrameStatus::Stale),
                (PULL_PDF_FRAME, ProbeFrameStatus::DocumentLoaded),
            ] {
                assert_eq!(host_input.read_u8().await.unwrap(), opcode);
                let mut header = [0; cate_protocol::browser_host::PAGE_FRAME_HEADER_BYTES];
                host_input.read_exact(&mut header).await.unwrap();
                let record = PageFrameRequest::decode(header).unwrap();
                assert_eq!(
                    (record.navigation, record.width, record.height),
                    (55, 900, 700)
                );
                let mut token = vec![0; usize::from(record.url_bytes)];
                host_input.read_exact(&mut token).await.unwrap();
                assert_eq!(token, origin.as_bytes());
                host_output.write_u8(status as u8).await.unwrap();
                if status == ProbeFrameStatus::Ok {
                    host_output.write_u64(1).await.unwrap();
                    accept_release(&mut host_input, &mut host_output, 1).await;
                }
            }
        });
        let mut frames = BrowserFrameProbe::connect(input, output).await.unwrap();
        let demand = demand(1);
        let ProbePull::Frame(frame) = frames
            .pull_page_record(&demand, 55, 900, 700, origin, PULL_PDF_FRAME)
            .await
            .unwrap()
        else {
            panic!("expected a PDF frame");
        };
        assert!(!frame.document_loaded());
        assert!(
            frames
                .finish(frame, Some("owned PDF surface"))
                .await
                .unwrap()
        );
        assert!(matches!(
            frames
                .pull_page_record(&demand, 55, 900, 700, origin, PULL_CHANGED_PDF_FRAME)
                .await
                .unwrap(),
            ProbePull::Unchanged
        ));
        assert!(matches!(
            frames
                .pull_page_record(&demand, 55, 900, 700, origin, PULL_CHANGED_PDF_FRAME)
                .await
                .unwrap(),
            ProbePull::Stale
        ));
        assert!(
            matches!(frames.pull_page_record(&demand, 55, 900, 700, origin, PULL_PDF_FRAME).await, Err(error) if error.kind() == io::ErrorKind::InvalidData)
        );
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn page_pull_binds_document_loaded_to_the_current_frame() {
        let (input, mut host_input) = tokio::io::duplex(128);
        let (output, mut host_output) = tokio::io::duplex(64);
        let url = "https://example.test/current";
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            for (sequence, title) in [(1, None), (2, Some("A café")), (3, Some(""))] {
                assert_eq!(host_input.read_u8().await.unwrap(), PULL_PAGE_FRAME);
                let mut header = [0; cate_protocol::browser_host::PAGE_FRAME_HEADER_BYTES];
                host_input.read_exact(&mut header).await.unwrap();
                let request = PageFrameRequest::decode(header).unwrap();
                assert_eq!(
                    (request.navigation, request.width, request.height),
                    (1, 390, 844)
                );
                let mut bytes = vec![0; usize::from(request.url_bytes)];
                host_input.read_exact(&mut bytes).await.unwrap();
                assert_eq!(bytes, url.as_bytes());
                let status = if title.is_some() {
                    ProbeFrameStatus::DocumentTitle
                } else {
                    ProbeFrameStatus::DocumentLoaded
                };
                host_output.write_u8(status as u8).await.unwrap();
                host_output.write_u64(sequence).await.unwrap();
                if let Some(title) = title {
                    host_output.write_u16(title.len() as u16).await.unwrap();
                    host_output.write_all(title.as_bytes()).await.unwrap();
                }
                accept_release(&mut host_input, &mut host_output, sequence).await;
            }
        });
        let mut frames = BrowserFrameProbe::connect(input, output).await.unwrap();
        for expected in [None, Some("A café"), Some("")] {
            let ProbePull::Frame(frame) =
                frames.pull_page(&demand(1), 390, 844, url).await.unwrap()
            else {
                panic!("expected a page frame");
            };
            assert!(frame.document_loaded());
            assert_eq!(frame.document_title(), expected);
            assert!(frames.finish(frame, Some("owned surface")).await.unwrap());
        }
        assert_eq!(frames.displayed(), Some(&"owned surface"));
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn navigation_and_stale_adoption_preserve_control_framing() {
        let (input, mut host_input) = tokio::io::duplex(128);
        let (output, mut host_output) = tokio::io::duplex(128);
        let first = "http://localhost/first";
        let next = "http://localhost/next";
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            for (op, url) in [(PULL_PAGE_FRAME, first), (ADOPT_PAGE_FRAME, next)] {
                assert_eq!(host_input.read_u8().await.unwrap(), op);
                let mut header = [0; cate_protocol::browser_host::PAGE_FRAME_HEADER_BYTES];
                host_input.read_exact(&mut header).await.unwrap();
                let request = PageFrameRequest::decode(header).unwrap();
                let mut bytes = vec![0; usize::from(request.url_bytes)];
                host_input.read_exact(&mut bytes).await.unwrap();
                assert_eq!(bytes, url.as_bytes());
                if op == PULL_PAGE_FRAME {
                    host_output
                        .write_u8(ProbeFrameStatus::Navigation as u8)
                        .await
                        .unwrap();
                    host_output
                        .write_u16(next.len().try_into().unwrap())
                        .await
                        .unwrap();
                    host_output.write_all(next.as_bytes()).await.unwrap();
                } else {
                    host_output
                        .write_u8(ProbeFrameStatus::Stale as u8)
                        .await
                        .unwrap();
                }
            }
            send_frame(&mut host_input, &mut host_output, 1).await;
            accept_release(&mut host_input, &mut host_output, 1).await;
        });
        let mut probe = BrowserFrameProbe::<_, _, ()>::connect(input, output)
            .await
            .unwrap();
        assert!(matches!(
            probe.pull_page(&demand(1), 64, 64, first).await.unwrap(),
            ProbePull::Navigation(url) if url == next
        ));
        assert!(matches!(
            probe
                .pull_page_record(&demand(1), 2, 64, 64, next, ADOPT_PAGE_FRAME)
                .await
                .unwrap(),
            ProbePull::Stale
        ));
        let ProbePull::Frame(frame) = probe.pull(&demand(1)).await.unwrap() else {
            panic!("expected a frame after the navigation responses");
        };
        assert_eq!(frame.sequence(), 1);
        probe.finish(frame, None).await.unwrap();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn input_replies_consume_no_frame_sequence() {
        let (input, mut host_input) = tokio::io::duplex(128);
        let (output, mut host_output) = tokio::io::duplex(64);
        let wheel = PageScrollRequest {
            navigation: 4,
            x: 16,
            y: 32,
            delta_x: -3,
            delta_y: MAX_PAGE_SCROLL_DELTA,
        };
        let click = PageClickRequest {
            navigation: 4,
            x: 48,
            y: 16,
        };
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            for status in [ProbeFrameStatus::Stale, ProbeFrameStatus::Ok] {
                assert_eq!(host_input.read_u8().await.unwrap(), SCROLL_PAGE);
                let mut record = [0; cate_protocol::browser_host::PAGE_SCROLL_BYTES];
                host_input.read_exact(&mut record).await.unwrap();
                assert_eq!(PageScrollRequest::decode(record), Some(wheel));
                host_output.write_u8(status as u8).await.unwrap();
            }
            assert_eq!(host_input.read_u8().await.unwrap(), CLICK_PAGE);
            let mut record = [0; PAGE_CLICK_BYTES];
            host_input.read_exact(&mut record).await.unwrap();
            assert_eq!(PageClickRequest::decode(record), Some(click));
            host_output
                .write_u8(ProbeFrameStatus::Ok as u8)
                .await
                .unwrap();
            assert_eq!(host_input.read_u8().await.unwrap(), KEY_PAGE);
            let mut header = [0; PAGE_KEY_HEADER_BYTES];
            host_input.read_exact(&mut header).await.unwrap();
            let header = PageKeyHeader::decode(header).unwrap();
            assert_eq!(header.navigation, 4);
            let mut text = vec![0; usize::from(header.len)];
            host_input.read_exact(&mut text).await.unwrap();
            assert_eq!(header.decode_key(&text), Some(PageKey::Text("é".into())));
            host_output
                .write_u8(ProbeFrameStatus::Ok as u8)
                .await
                .unwrap();
            assert_eq!(host_input.read_u8().await.unwrap(), RELOAD_PAGE);
            assert_eq!(host_input.read_u64().await.unwrap(), 4);
            host_output
                .write_u8(ProbeFrameStatus::Ok as u8)
                .await
                .unwrap();
            send_frame(&mut host_input, &mut host_output, 1).await;
            accept_release(&mut host_input, &mut host_output, 1).await;
        });
        let mut frames = BrowserFrameProbe::<_, _, ()>::connect(input, output)
            .await
            .unwrap();
        let invalid = PageScrollRequest {
            delta_y: MAX_PAGE_SCROLL_DELTA + 1,
            ..wheel
        };
        assert_eq!(
            frames.scroll_page(invalid).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            frames.scroll_page(wheel).await.unwrap(),
            PageScrollOutcome::Stale
        );
        assert_eq!(
            frames.scroll_page(wheel).await.unwrap(),
            PageScrollOutcome::Applied
        );
        assert_eq!(
            frames.click_page(click).await.unwrap(),
            PageScrollOutcome::Applied
        );
        assert_eq!(
            frames
                .key_page(4, &PageKey::Text("\n".into()))
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            frames
                .key_page(4, &PageKey::Text("é".into()))
                .await
                .unwrap(),
            PageScrollOutcome::Applied
        );
        assert_eq!(
            frames.reload_page(4).await.unwrap(),
            PageScrollOutcome::Applied
        );
        let ProbePull::Frame(frame) = frames.pull(&demand(1)).await.unwrap() else {
            panic!("expected a probe frame");
        };
        assert_eq!(frame.sequence(), 1);
        assert_eq!(
            frames.click_page(click).await.unwrap(),
            PageScrollOutcome::Busy
        );
        assert_eq!(
            frames.reload_page(4).await.unwrap(),
            PageScrollOutcome::Busy
        );
        frames.finish(frame, None).await.unwrap();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn retired_demand_drains_exact_frame_before_the_next_pull() {
        let (input, mut host_input) = tokio::io::duplex(64);
        let (output, mut host_output) = tokio::io::duplex(64);
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            for sequence in 1..=2 {
                send_frame(&mut host_input, &mut host_output, sequence).await;
                accept_release(&mut host_input, &mut host_output, sequence).await;
            }
        });
        let mut probe = BrowserFrameProbe::connect(input, output).await.unwrap();
        let ProbePull::Frame(first) = probe.pull(&demand(1)).await.unwrap() else {
            panic!("expected first probe frame");
        };
        assert_eq!(first.sequence(), 1);
        assert!(matches!(
            probe.pull(&demand(2)).await.unwrap(),
            ProbePull::Busy
        ));
        assert!(!probe.finish(first, Some("retired")).await.unwrap());
        assert_eq!(probe.displayed(), None);

        let ProbePull::Frame(second) = probe.pull(&demand(2)).await.unwrap() else {
            panic!("expected second probe frame");
        };
        assert_eq!(second.sequence(), 2);
        assert!(probe.finish(second, Some("current")).await.unwrap());
        assert_eq!(probe.displayed(), Some(&"current"));
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_partial_pull_closes_the_writer() {
        let (input, mut host_input) = tokio::io::duplex(64);
        let (output, mut host_output) = tokio::io::duplex(64);
        let (partial, observe_partial) = oneshot::channel();
        let peer = tokio::spawn(async move {
            accept(&mut host_input, &mut host_output).await;
            assert_eq!(host_input.read_u8().await.unwrap(), PULL_PROBE_FRAME);
            host_output
                .write_u8(ProbeFrameStatus::Ok as u8)
                .await
                .unwrap();
            partial.send(()).unwrap();
            assert_eq!(host_input.read(&mut [0]).await.unwrap(), 0);
        });
        let mut probe = BrowserFrameProbe::<_, _, ()>::connect(input, output)
            .await
            .unwrap();
        let demand = demand(1);
        tokio::select! {
            _ = probe.pull(&demand) => panic!("partial frame cannot complete"),
            result = observe_partial => result.unwrap(),
        }
        let Err(error) = probe.pull(&demand).await else {
            panic!("cancelled frame must retire the pipe");
        };
        assert_eq!(error.kind(), io::ErrorKind::NotConnected);
        peer.await.unwrap();
    }
}
