//! Native Windows notification-area balloons. The hidden owner window keeps
//! activation routing in this process, including for unpackaged dev builds.
use super::{ActivationSink, TEST_BODY, TEST_TITLE, deliver_activation};
use phase0_core::NotificationRoute;
use serde::Serialize;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{Shell::*, WindowsAndMessaging::*},
};
const WAKE: u32 = WM_APP + 11;
const BALLOON: u32 = WM_APP + 12;
#[derive(Clone)]
pub struct NativeNotifications {
    sender: mpsc::SyncSender<Request>,
    thread: Result<u32, String>,
}
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationReceipt {
    pub id: u32,
    pub actionable: bool,
}
struct Request {
    title: String,
    body: String,
    route: Option<NotificationRoute>,
    reply: mpsc::SyncSender<Result<NotificationReceipt, String>>,
}
struct State {
    activation: Arc<dyn ActivationSink>,
    routes: HashMap<u32, Option<NotificationRoute>>,
    next: u32,
}
impl NativeNotifications {
    pub fn new(activation: Arc<dyn ActivationSink>, _data_dir: Option<PathBuf>) -> Self {
        let (sender, receiver) = mpsc::sync_channel::<Request>(64);
        let (ready, started) = mpsc::sync_channel(1);
        let spawn = std::thread::Builder::new()
            .name("windows-notifications".into())
            .spawn(move || {
                let result = run(activation, receiver, &ready);
                if let Err(e) = result {
                    let _ = ready.send(Err(e));
                }
            });
        let thread = match spawn {
            Ok(_) => started
                .recv_timeout(Duration::from_secs(5))
                .map_err(|e| e.to_string())
                .and_then(|r| r),
            Err(e) => Err(e.to_string()),
        };
        Self { sender, thread }
    }
    pub fn notify(
        &self,
        title: &str,
        body: &str,
        route: NotificationRoute,
        request_action: bool,
        _present_in_foreground: bool,
    ) -> Result<NotificationReceipt, String> {
        self.send(title, body, request_action.then_some(route))
    }
    fn send(
        &self,
        title: &str,
        body: &str,
        route: Option<NotificationRoute>,
    ) -> Result<NotificationReceipt, String> {
        let thread = *self.thread.as_ref().map_err(Clone::clone)?;
        let (reply, result) = mpsc::sync_channel(1);
        self.sender
            .try_send(Request {
                title: title.into(),
                body: body.into(),
                route,
                reply,
            })
            .map_err(|e| e.to_string())?;
        if unsafe { PostThreadMessageW(thread, WAKE, 0, 0) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        result
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?
    }
    pub fn send_test_notification(&self) -> Result<NotificationReceipt, String> {
        self.send(TEST_TITLE, TEST_BODY, None)
    }
    pub fn request_authorization(&self) {}
    pub fn authorization_status(&self) -> Result<String, String> {
        self.thread
            .as_ref()
            .map(|_| "authorized".into())
            .map_err(Clone::clone)
    }
}
fn copy_text<const N: usize>(destination: &mut [u16; N], value: &str) {
    let mut end = 0;
    for character in value.chars().filter(|c| *c != '\0') {
        let mut units = [0u16; 2];
        let encoded = character.encode_utf16(&mut units);
        if end + encoded.len() >= N {
            break;
        }
        destination[end..end + encoded.len()].copy_from_slice(encoded);
        end += encoded.len();
    }
}
fn icon(window: HWND, id: u32) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of_val(&data) as u32;
    data.hWnd = window;
    data.uID = id;
    data
}
unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let state = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut State;
        if message == BALLOON && !state.is_null() {
            let id = wparam as u32;
            if matches!(
                lparam as u32,
                NIN_BALLOONUSERCLICK | NIN_BALLOONTIMEOUT | NIN_BALLOONHIDE
            ) {
                if let Some(route) = (*state).routes.remove(&id) {
                    if lparam as u32 == NIN_BALLOONUSERCLICK {
                        if let Some(route) = route {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                deliver_activation((*state).activation.as_ref(), route);
                            }));
                        }
                    }
                }
                Shell_NotifyIconW(NIM_DELETE, &icon(window, id));
            }
            return 0;
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}
fn run(
    activation: Arc<dyn ActivationSink>,
    receiver: mpsc::Receiver<Request>,
    ready: &mpsc::SyncSender<Result<u32, String>>,
) -> Result<(), String> {
    let class = crate::windows::wide(std::ffi::OsStr::new("MuxflowNotifications"))?;
    let mut state = Box::new(State {
        activation,
        routes: HashMap::new(),
        next: 1,
    });
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        // Class may already exist when another backend is created in tests.
        if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            instance,
            (&mut *state as *mut State).cast(),
        );
        if window.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let _ = ready.send(Ok(GetCurrentThreadId()));
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            if message.message == WAKE {
                while let Ok(request) = receiver.try_recv() {
                    if state.routes.len() >= 64 {
                        let _ = request
                            .reply
                            .send(Err("too many pending native notifications".into()));
                        continue;
                    }
                    let id = state.next;
                    state.next = state.next.wrapping_add(1).max(1);
                    let mut data = icon(window, id);
                    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO;
                    data.uCallbackMessage = BALLOON;
                    data.hIcon = LoadIconW(std::ptr::null_mut(), IDI_INFORMATION);
                    data.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
                    copy_text(&mut data.szTip, "Muxflow");
                    copy_text(&mut data.szInfoTitle, &request.title);
                    copy_text(&mut data.szInfo, &request.body);
                    let actionable = request.route.is_some();
                    let result = if Shell_NotifyIconW(NIM_ADD, &data) != 0 {
                        state.routes.insert(id, request.route);
                        Ok(NotificationReceipt { id, actionable })
                    } else {
                        Err("Windows refused the notification".into())
                    };
                    let _ = request.reply.send(result);
                }
            } else {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        for id in state.routes.keys() {
            Shell_NotifyIconW(NIM_DELETE, &icon(window, *id));
        }
        DestroyWindow(window);
    }
    Ok(())
}
