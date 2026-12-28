//! What Chromium calls about a page. Each callback only knows the page's key,
//! as Chromium may keep it longer than the page.
use super::{
    Page,
    downloads::Saves,
    get,
    load::Icon,
    requests::{Pending, message},
};
use cate_protocol::browser_host::{PAGE_FAVICON_SIDE, PageAsk, page_icon_allowed};
use cef::{rc::Rc as _, *};
use std::rc::Rc;

pub(super) fn text(value: Option<&CefString>) -> String {
    value.map(CefString::to_string).unwrap_or_default()
}

fn main_page(key: u64, frame: Option<&mut Frame>) -> Option<Rc<Page>> {
    (frame?.is_main() == 1).then(|| get(key)).flatten()
}

pub(super) fn client(key: u64) -> Client {
    PageClient::new(key)
}

wrap_client! {
    struct PageClient {
        page: u64,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(Render::new(self.page))
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(Display::new(self.page))
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(Load::new(self.page))
        }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(Life::new(self.page))
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(Requests::new(self.page))
        }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(Dialogs::new(self.page))
        }
        fn dialog_handler(&self) -> Option<DialogHandler> {
            Some(Files::new(self.page))
        }
        fn keyboard_handler(&self) -> Option<KeyboardHandler> {
            Some(Keyboard::new(self.page))
        }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(NoMenu::new())
        }
        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(Permissions::new())
        }
        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(Saves::new(self.page))
        }
    }
}

wrap_render_handler! {
    struct Render {
        page: u64,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                let (width, height, _) = get(self.page).map_or((800, 600, 1.0), |page| page.view());
                *rect = Rect { x: 0, y: 0, width, height };
            }
        }

        fn screen_info(
            &self,
            _browser: Option<&mut Browser>,
            info: Option<&mut ScreenInfo>,
        ) -> std::os::raw::c_int {
            let (Some(info), Some(page)) = (info, get(self.page)) else {
                return 0;
            };
            let (width, height, scale) = page.view();
            info.device_scale_factor = scale;
            info.depth = 24;
            info.depth_per_component = 8;
            info.rect = Rect { x: 0, y: 0, width, height };
            info.available_rect = info.rect.clone();
            1
        }

        fn screen_point(
            &self,
            _browser: Option<&mut Browser>,
            view_x: std::os::raw::c_int,
            view_y: std::os::raw::c_int,
            screen_x: Option<&mut std::os::raw::c_int>,
            screen_y: Option<&mut std::os::raw::c_int>,
        ) -> std::os::raw::c_int {
            if let (Some(x), Some(y)) = (screen_x, screen_y) {
                (*x, *y) = (view_x, view_y);
            }
            1
        }

        fn start_dragging(
            &self,
            _browser: Option<&mut Browser>,
            data: Option<&mut DragData>,
            allowed: DragOperationsMask,
            _x: std::os::raw::c_int,
            _y: std::os::raw::c_int,
        ) -> std::os::raw::c_int {
            let (Some(page), Some(data)) = (get(self.page), data) else {
                return 0;
            };
            page.drag_started(data, allowed).into()
        }

        fn update_drag_cursor(
            &self,
            _browser: Option<&mut Browser>,
            operation: DragOperationsMask,
        ) {
            if let Some(page) = get(self.page) {
                page.drag_offered(operation);
            }
        }

        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: std::os::raw::c_int) {
            if let Some(page) = get(self.page) {
                if show == 1 {
                    page.popup_opened();
                } else {
                    page.popup_closed();
                }
            }
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            if let (Some(page), Some(rect)) = (get(self.page), rect) {
                page.popup_at(rect.x, rect.y);
            }
        }

        fn on_accelerated_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            info: Option<&AcceleratedPaintInfo>,
        ) {
            let (Some(page), Some(info)) = (get(self.page), info) else {
                return;
            };
            let size = &info.extra.coded_size;
            let (surface, size) = (info.shared_texture_io_surface.cast(), (size.width, size.height));
            if type_ == PaintElementType::POPUP {
                page.paint_popup(surface, size);
            } else {
                page.paint(surface, size);
            }
        }
    }
}

wrap_display_handler! {
    struct Display {
        page: u64,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            if let Some(page) = main_page(self.page, frame) {
                page.went_to(text(url));
            }
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(page) = get(self.page) {
                page.titled(&text(title));
            }
        }

        fn on_favicon_urlchange(
            &self,
            _browser: Option<&mut Browser>,
            icon_urls: Option<&mut CefStringList>,
        ) {
            if let (Some(page), Some(urls)) = (get(self.page), icon_urls) {
                page.icons(std::mem::take(urls).into_iter().collect());
            }
        }

        fn on_console_message(
            &self,
            _browser: Option<&mut Browser>,
            level: LogSeverity,
            message: Option<&CefString>,
            source: Option<&CefString>,
            line: std::os::raw::c_int,
        ) -> std::os::raw::c_int {
            if let Some(page) = get(self.page) {
                page.log
                    .borrow_mut()
                    .console(level, &text(message), &text(source), line);
            }
            1
        }

        fn on_cursor_change(
            &self,
            _browser: Option<&mut Browser>,
            _cursor: *mut u8,
            type_: CursorType,
            _custom_cursor_info: Option<&CursorInfo>,
        ) -> std::os::raw::c_int {
            if let Some(page) = get(self.page) {
                page.state().cursor = cursor_name(type_);
                page.changed();
            }
            1
        }
    }
}

wrap_load_handler! {
    struct Load {
        page: u64,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: std::os::raw::c_int,
            can_go_back: std::os::raw::c_int,
            can_go_forward: std::os::raw::c_int,
        ) {
            if let Some(page) = get(self.page) {
                page.loading(is_loading == 1, can_go_back == 1, can_go_forward == 1);
            }
        }

        fn on_load_start(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: TransitionType,
        ) {
            if let Some(page) = main_page(self.page, frame) {
                page.document_started();
            }
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            error_code: Errorcode,
            _error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            if let Some(page) = main_page(self.page, frame) {
                page.failed(error_code, &text(failed_url));
            }
        }
    }
}

wrap_life_span_handler! {
    struct Life {
        page: u64,
    }

    impl LifeSpanHandler {
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: std::os::raw::c_int,
            _target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            user_gesture: std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            window_info: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut std::os::raw::c_int>,
        ) -> std::os::raw::c_int {
            let (Some(info), Some(client), Some(settings), Some(page)) =
                (window_info, client, settings, get(self.page))
            else {
                return 1;
            };
            // Only a click or key opens a page.
            if user_gesture == 0 {
                return 1;
            }
            match page.open_popup(info, settings) {
                Some(opened) => {
                    *client = Some(opened);
                    0
                }
                None => 1,
            }
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let (Some(page), Some(browser)) = (get(self.page), browser) {
                page.created(browser.clone());
            }
        }

        fn do_close(&self, _browser: Option<&mut Browser>) -> std::os::raw::c_int {
            0
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            if let Some(page) = get(self.page) {
                page.ended();
            }
        }
    }
}

wrap_resource_request_handler! {
    struct IconRequests;

    impl ResourceRequestHandler {
        /// Every address an icon is asked for at, so also where a redirect
        /// leads, is one the page could have named. Chromium does not let a
        /// redirect be rewritten to another origin, only the next request
        /// be refused.
        fn on_before_resource_load(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let page = browser
                .and_then(|browser| browser.main_frame())
                .map(|frame| CefString::from(&frame.url()).to_string())
                .unwrap_or_default();
            match request {
                Some(request) if page_icon_allowed(&page, &CefString::from(&request.url()).to_string()) => {
                    ReturnValue::CONTINUE
                }
                _ => ReturnValue::CANCEL,
            }
        }
    }
}

wrap_request_handler! {
    struct Requests {
        page: u64,
    }

    impl RequestHandler {
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: std::os::raw::c_int,
            _is_redirect: std::os::raw::c_int,
        ) -> std::os::raw::c_int {
            let url = request.map(|request| CefString::from(&request.url()).to_string()).unwrap_or_default();
            let may = get(self.page).map_or_else(|| opens_in_a_page(&url), |page| page.may_open(&url));
            (!may).into()
        }

        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            target_url: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            user_gesture: std::os::raw::c_int,
        ) -> std::os::raw::c_int {
            if target_disposition == WindowOpenDisposition::CURRENT_TAB {
                return 0;
            }
            let url = text(target_url);
            if user_gesture == 1
                && opens_in_a_page(&url)
                && let Some(page) = get(self.page)
            {
                page.open_link(&url);
            }
            1
        }

        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _is_navigation: std::os::raw::c_int,
            _is_download: std::os::raw::c_int,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            (request?.resource_type() == ResourceType::FAVICON).then(IconRequests::new)
        }

        fn on_certificate_error(
            &self,
            _browser: Option<&mut Browser>,
            _cert_error: Errorcode,
            _request_url: Option<&CefString>,
            _ssl_info: Option<&mut Sslinfo>,
            _callback: Option<&mut Callback>,
        ) -> std::os::raw::c_int {
            0
        }

        /// Sites get no login this way, only the proxy in use.
        fn auth_credentials(
            &self,
            _browser: Option<&mut Browser>,
            _origin_url: Option<&CefString>,
            is_proxy: std::os::raw::c_int,
            host: Option<&CefString>,
            port: std::os::raw::c_int,
            _realm: Option<&CefString>,
            _scheme: Option<&CefString>,
            callback: Option<&mut AuthCallback>,
        ) -> std::os::raw::c_int {
            let login = (is_proxy == 1)
                .then(|| crate::chromium::network::login(&text(host), port))
                .flatten();
            let (Some((name, password)), Some(callback)) = (login, callback) else {
                return 0;
            };
            callback.cont(Some(&name.as_str().into()), Some(&password.as_str().into()));
            1
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            _status: TerminationStatus,
            _error_code: std::os::raw::c_int,
            _error_string: Option<&CefString>,
        ) {
            if let Some(page) = get(self.page) {
                page.crashed();
            }
        }

        fn on_render_process_unresponsive(
            &self,
            _browser: Option<&mut Browser>,
            callback: Option<&mut UnresponsiveProcessCallback>,
        ) -> std::os::raw::c_int {
            if let (Some(page), Some(callback)) = (get(self.page), callback) {
                page.hangs(callback);
            }
            1
        }
    }
}

wrap_jsdialog_handler! {
    struct Dialogs {
        page: u64,
    }

    impl JsdialogHandler {
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            _origin_url: Option<&CefString>,
            dialog_type: JsdialogType,
            message_text: Option<&CefString>,
            default_prompt_text: Option<&CefString>,
            callback: Option<&mut JsdialogCallback>,
            _suppress_message: Option<&mut std::os::raw::c_int>,
        ) -> std::os::raw::c_int {
            let (Some(page), Some(callback)) = (get(self.page), callback) else {
                return 0;
            };
            if page.state().pdf.is_some() {
                return 0;
            }
            let message = message(&text(message_text));
            let ask = match dialog_type {
                JsdialogType::CONFIRM => PageAsk::Confirm { message },
                JsdialogType::PROMPT => PageAsk::Prompt {
                    message,
                    text: self::message(&text(default_prompt_text)),
                },
                _ => PageAsk::Alert { message },
            };
            page.ask(Pending::Dialog(ask, callback.clone()));
            page.end_agent_input();
            1
        }

        /// A page that would rather stay is left all the same.
        fn on_before_unload_dialog(
            &self,
            _browser: Option<&mut Browser>,
            _message_text: Option<&CefString>,
            _is_reload: std::os::raw::c_int,
            callback: Option<&mut JsdialogCallback>,
        ) -> std::os::raw::c_int {
            if let Some(callback) = callback {
                callback.cont(1, None);
            }
            1
        }
    }
}

wrap_dialog_handler! {
    struct Files {
        page: u64,
    }

    impl DialogHandler {
        fn on_file_dialog(
            &self,
            _browser: Option<&mut Browser>,
            mode: FileDialogMode,
            _title: Option<&CefString>,
            _default_file_path: Option<&CefString>,
            accept_filters: Option<&mut CefStringList>,
            _accept_extensions: Option<&mut CefStringList>,
            _accept_descriptions: Option<&mut CefStringList>,
            callback: Option<&mut FileDialogCallback>,
        ) -> std::os::raw::c_int {
            let (Some(page), Some(callback)) = (get(self.page), callback) else {
                return 0;
            };
            if !matches!(mode, FileDialogMode::OPEN | FileDialogMode::OPEN_MULTIPLE) {
                callback.cancel();
                return 1;
            }
            page.ask(Pending::Files {
                multiple: mode == FileDialogMode::OPEN_MULTIPLE,
                accept: accept_filters
                    .map(|filters| std::mem::take(filters).into_iter().collect())
                    .unwrap_or_default(),
                callback: callback.clone(),
            });
            1
        }
    }
}

wrap_keyboard_handler! {
    struct Keyboard {
        page: u64,
    }

    impl KeyboardHandler {
        fn on_key_event(
            &self,
            _browser: Option<&mut Browser>,
            event: Option<&KeyEvent>,
            _os_event: *mut u8,
        ) -> std::os::raw::c_int {
            if let (Some(page), Some(event)) = (get(self.page), event)
                && event.type_ != KeyEventType::CHAR
            {
                page.key_came_back(event.type_ == KeyEventType::KEYUP);
            }
            1
        }
    }
}

wrap_context_menu_handler! {
    struct NoMenu {}

    impl ContextMenuHandler {
        fn on_before_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _params: Option<&mut ContextMenuParams>,
            model: Option<&mut MenuModel>,
        ) {
            if let Some(model) = model {
                model.clear();
            }
        }
    }
}

/// As in the Electron app: a page inside another may use its own cookies, and
/// one page may save several files, which nothing opens. The rest is refused.
fn allowed(requested: u32) -> bool {
    let granted = [
        sys::cef_permission_request_types_t::CEF_PERMISSION_TYPE_STORAGE_ACCESS,
        sys::cef_permission_request_types_t::CEF_PERMISSION_TYPE_MULTIPLE_DOWNLOADS,
    ]
    .into_iter()
    .fold(0, |granted, one| granted | one as u32);
    requested != 0 && requested & !granted == 0
}

wrap_permission_handler! {
    struct Permissions {}

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _requesting_origin: Option<&CefString>,
            _requested_permissions: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> std::os::raw::c_int {
            if let Some(callback) = callback {
                callback.cancel();
            }
            1
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            _prompt_id: u64,
            _requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> std::os::raw::c_int {
            if let Some(callback) = callback {
                callback.cont(if allowed(requested_permissions) {
                    PermissionRequestResult::ACCEPT
                } else {
                    PermissionRequestResult::DENY
                });
            }
            1
        }
    }
}

wrap_dev_tools_message_observer! {
    pub(super) struct DevToolsAnswers {
        page: u64,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_message(
            &self,
            _browser: Option<&mut Browser>,
            message: Option<&[u8]>,
        ) -> std::os::raw::c_int {
            let heard = get(self.page)
                .zip(message)
                .is_some_and(|(page, message)| page.heard(message));
            heard.into()
        }

        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut Browser>,
            message_id: std::os::raw::c_int,
            success: std::os::raw::c_int,
            result: Option<&[u8]>,
        ) {
            if let Some(page) = get(self.page) {
                page.answered(message_id, result.filter(|_| success == 1));
            }
        }

        fn on_dev_tools_agent_detached(&self, _browser: Option<&mut Browser>) {
            if let Some(page) = get(self.page) {
                page.hang_up();
            }
        }
    }
}

wrap_download_image_callback! {
    pub(super) struct IconArrived {
        page: u64,
        address: String,
    }

    impl DownloadImageCallback {
        fn on_download_image_finished(
            &self,
            image_url: Option<&CefString>,
            _http_status_code: std::os::raw::c_int,
            image: Option<&mut Image>,
        ) {
            let (Some(page), Some(image)) = (get(self.page), image) else {
                return;
            };
            if let Some(rgba) = icon_pixels(image) {
                page.icon_arrived(Icon {
                    page: self.address.clone(),
                    address: text(image_url),
                    rgba,
                });
            }
        }
    }
}

/// The icon at the one size the desktop takes.
fn icon_pixels(image: &Image) -> Option<Vec<u8>> {
    let (mut width, mut height) = (0, 0);
    let bitmap = image.as_bitmap(
        1.0,
        ColorType::RGBA_8888,
        AlphaType::POSTMULTIPLIED,
        Some(&mut width),
        Some(&mut height),
    )?;
    let mut pixels = vec![0; bitmap.size()];
    bitmap.data(Some(&mut pixels), 0);
    scale_icon(
        &pixels,
        usize::try_from(width).ok()?,
        usize::try_from(height).ok()?,
    )
}

/// Each new pixel is the average of the old ones under it.
fn scale_icon(pixels: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    const SIDE: usize = PAGE_FAVICON_SIDE as usize;
    if width == 0 || height == 0 || pixels.len() != width * height * 4 {
        return None;
    }
    let part = |at: usize, side: usize| {
        let from = at * side / SIDE;
        from..((at + 1) * side).div_ceil(SIDE).max(from + 1)
    };
    let mut icon = Vec::with_capacity(SIDE * SIDE * 4);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let (mut color, mut alpha, mut count) = ([0_usize; 3], 0_usize, 0_usize);
            for row in part(y, height) {
                for column in part(x, width) {
                    let pixel = &pixels[(row * width + column) * 4..][..4];
                    let weight = usize::from(pixel[3]);
                    for (sum, value) in color.iter_mut().zip(pixel) {
                        *sum += usize::from(*value) * weight;
                    }
                    alpha += weight;
                    count += 1;
                }
            }
            icon.extend(color.map(|sum| (sum / alpha.max(1)) as u8));
            icon.push((alpha / count) as u8);
        }
    }
    Some(icon)
}

/// Whether a website may lead a page or a frame here. Files, the pages of
/// Chromium itself and Cate's own hosts stay closed.
pub(super) fn opens_in_a_page(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => true,
        "about" => matches!(rest.split(['?', '#']).next(), Some("blank" | "srcdoc")),
        "blob" | "data" | "javascript" => true,
        _ => false,
    }
}

fn cursor_name(cursor: CursorType) -> &'static str {
    match cursor {
        CursorType::NONE => "none",
        CursorType::HAND => "pointer",
        CursorType::CONTEXTMENU => "context-menu",
        CursorType::HELP => "help",
        CursorType::PROGRESS => "progress",
        CursorType::WAIT => "wait",
        CursorType::CELL => "cell",
        CursorType::CROSS => "crosshair",
        CursorType::IBEAM => "text",
        CursorType::VERTICALTEXT => "vertical-text",
        CursorType::ALIAS | CursorType::DND_LINK => "alias",
        CursorType::COPY | CursorType::DND_COPY => "copy",
        CursorType::MOVE | CursorType::DND_MOVE => "move",
        CursorType::NODROP | CursorType::DND_NONE => "no-drop",
        CursorType::NOTALLOWED => "not-allowed",
        CursorType::GRAB => "grab",
        CursorType::GRABBING => "grabbing",
        CursorType::EASTRESIZE => "e-resize",
        CursorType::NORTHRESIZE => "n-resize",
        CursorType::NORTHEASTRESIZE => "ne-resize",
        CursorType::NORTHWESTRESIZE => "nw-resize",
        CursorType::SOUTHRESIZE => "s-resize",
        CursorType::SOUTHEASTRESIZE => "se-resize",
        CursorType::SOUTHWESTRESIZE => "sw-resize",
        CursorType::WESTRESIZE => "w-resize",
        CursorType::EASTWESTRESIZE => "ew-resize",
        CursorType::NORTHSOUTHRESIZE => "ns-resize",
        CursorType::NORTHEASTSOUTHWESTRESIZE => "nesw-resize",
        CursorType::NORTHWESTSOUTHEASTRESIZE => "nwse-resize",
        CursorType::COLUMNRESIZE => "col-resize",
        CursorType::ROWRESIZE => "row-resize",
        CursorType::MIDDLEPANNING => "all-scroll",
        CursorType::ZOOMIN => "zoom-in",
        CursorType::ZOOMOUT => "zoom-out",
        _ => "default",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_leads_only_to_websites_and_what_it_made_itself() {
        for open in [
            "https://example.com/",
            "about:blank#at",
            "about:srcdoc",
            "blob:https://example.com/1",
            "data:text/html,1",
        ] {
            assert!(opens_in_a_page(open), "{open}");
        }
        for closed in [
            "file:///etc/hosts",
            "about:memory",
            "chrome://settings",
            "devtools://devtools",
            "view-source:https://example.com",
            "mailto:a@example.com",
            "",
        ] {
            assert!(!opens_in_a_page(closed), "{closed}");
        }
    }

    #[test]
    fn an_icon_is_drawn_at_the_size_the_desktop_takes() {
        let red = [200, 0, 0, 255].repeat(16 * 16);
        assert_eq!(
            scale_icon(&red, 16, 16).unwrap(),
            [200, 0, 0, 255].repeat(1024)
        );
        let mut halves = Vec::new();
        for _ in 0..64 {
            halves.extend([0, 0, 0, 0].repeat(32));
            halves.extend([0, 90, 0, 255].repeat(32));
        }
        let icon = scale_icon(&halves, 64, 64).unwrap();
        assert_eq!(
            (&icon[..4], &icon[31 * 4..][..4]),
            (&[0, 0, 0, 0][..], &[0, 90, 0, 255][..])
        );
        assert!(scale_icon(&red, 16, 15).is_none());
    }
}
