use crate::ProgressStyle;
use std::sync::atomic::{AtomicU8, Ordering};
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug)]
pub enum TrayEvent {
    Exit,
    SetProgressStyle(ProgressStyle),
}

static PROGRESS_STYLE: AtomicU8 = AtomicU8::new(0);

fn current_style() -> ProgressStyle {
    if PROGRESS_STYLE.load(Ordering::Relaxed) == 1 {
        ProgressStyle::Elapsed
    } else {
        ProgressStyle::Bar
    }
}

fn set_style(style: ProgressStyle) {
    let value = match style {
        ProgressStyle::Bar => 0,
        ProgressStyle::Elapsed => 1,
    };
    PROGRESS_STYLE.store(value, Ordering::Relaxed);
}

pub fn init_tray(tx: mpsc::UnboundedSender<TrayEvent>, style: ProgressStyle) {
    set_style(style);
    platform::init(tx);
}

pub fn update_tip(text: &str) {
    platform::update_tip(text);
}

pub fn shutdown() {
    platform::shutdown();
}

#[cfg(windows)]
mod platform {
    use super::{current_style, set_style, ProgressStyle, TrayEvent};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};
    use tokio::sync::mpsc;

    type HWND = *mut c_void;
    type HINSTANCE = *mut c_void;
    type HICON = *mut c_void;
    type HMENU = *mut c_void;
    type WPARAM = usize;
    type LPARAM = isize;
    type LRESULT = isize;

    const WM_NULL: u32 = 0x0000;
    const WM_CLOSE: u32 = 0x0010;
    const WM_DESTROY: u32 = 0x0002;
    const WM_CONTEXTMENU: u32 = 0x007B;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_APP: u32 = 0x8000;
    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_TRAY_UPDATE: u32 = WM_APP + 2;
    const NIM_ADD: u32 = 0;
    const NIM_MODIFY: u32 = 1;
    const NIM_DELETE: u32 = 2;
    const NIF_MESSAGE: u32 = 0x0001;
    const NIF_ICON: u32 = 0x0002;
    const NIF_TIP: u32 = 0x0004;
    const MF_STRING: u32 = 0x0000;
    const MF_GRAYED: u32 = 0x0001;
    const MF_CHECKED: u32 = 0x0008;
    const MF_POPUP: u32 = 0x0010;
    const MF_SEPARATOR: u32 = 0x0800;
    const TPM_RIGHTBUTTON: u32 = 0x0002;
    const TPM_NONOTIFY: u32 = 0x0080;
    const TPM_RETURNCMD: u32 = 0x0100;
    const IMAGE_ICON: u32 = 1;
    const LR_LOADFROMFILE: u32 = 0x0010;
    const SM_CXSMICON: i32 = 49;
    const SM_CYSMICON: i32 = 50;
    const IDI_APPLICATION: usize = 32512;
    const ID_EXIT: usize = 1;
    const ID_AUTOSTART: usize = 2;
    const ID_PROGRESS_BAR: usize = 3;
    const ID_PROGRESS_TIME: usize = 4;
    const TRAY_UID: u32 = 1;
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const RUN_VALUE: &str = "SpotifyLyricsRpc";

    #[repr(C)]
    struct GUID {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct MSG {
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        time: u32,
        pt: POINT,
    }

    #[repr(C)]
    struct WNDCLASSEXW {
        cb_size: u32,
        style: u32,
        wnd_proc: Option<
            unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        >,
        cls_extra: i32,
        wnd_extra: i32,
        instance: HINSTANCE,
        icon: HICON,
        cursor: *mut c_void,
        background: *mut c_void,
        menu_name: *const u16,
        class_name: *const u16,
        icon_sm: HICON,
    }

    #[repr(C)]
    struct NOTIFYICONDATAW {
        cb_size: u32,
        hwnd: HWND,
        uid: u32,
        flags: u32,
        callback_message: u32,
        icon: HICON,
        tip: [u16; 128],
        state: u32,
        state_mask: u32,
        info: [u16; 256],
        version: u32,
        info_title: [u16; 64],
        info_flags: u32,
        guid: GUID,
        balloon_icon: HICON,
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(class: *const WNDCLASSEXW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: HWND,
            menu: HMENU,
            instance: HINSTANCE,
            param: *mut c_void,
        ) -> HWND;
        fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
        fn GetMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const MSG) -> i32;
        fn DispatchMessageW(msg: *const MSG) -> LRESULT;
        fn PostQuitMessage(code: i32);
        fn PostMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> i32;
        fn LoadImageW(
            instance: HINSTANCE,
            name: *const u16,
            image_type: u32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> *mut c_void;
        fn LoadIconW(instance: HINSTANCE, name: *const u16) -> HICON;
        fn CreatePopupMenu() -> HMENU;
        fn AppendMenuW(menu: HMENU, flags: u32, item: usize, text: *const u16) -> i32;
        fn TrackPopupMenu(
            menu: HMENU,
            flags: u32,
            x: i32,
            y: i32,
            reserved: i32,
            hwnd: HWND,
            rect: *const c_void,
        ) -> u32;
        fn DestroyMenu(menu: HMENU) -> i32;
        fn SetForegroundWindow(hwnd: HWND) -> i32;
        fn GetCursorPos(point: *mut POINT) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
        fn RegisterWindowMessageW(name: *const u16) -> u32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(message: u32, data: *const NOTIFYICONDATAW) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    }

    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    static TRAY_ICON: AtomicIsize = AtomicIsize::new(0);
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
    static TIP: OnceLock<Mutex<String>> = OnceLock::new();
    static EVENT_TX: OnceLock<mpsc::UnboundedSender<TrayEvent>> = OnceLock::new();

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn truncate(text: &str, limit: usize) -> String {
        let mut out = String::new();
        let mut used = 0usize;
        for ch in text.chars() {
            let units = ch.len_utf16();
            if used + units > limit {
                break;
            }
            out.push(ch);
            used += units;
        }
        out
    }

    fn current_tip() -> String {
        TIP.get()
            .and_then(|m| m.lock().ok().map(|v| v.clone()))
            .unwrap_or_else(|| "Spotify Lyrics RPC".to_string())
    }

    fn set_tip_text(dst: &mut [u16; 128], text: &str) {
        dst.fill(0);
        let clipped = truncate(text, 127);
        for (i, unit) in clipped.encode_utf16().take(127).enumerate() {
            dst[i] = unit;
        }
    }

    fn add_icon(hwnd: HWND) -> bool {
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cb_size = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hwnd = hwnd;
            nid.uid = TRAY_UID;
            nid.flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.callback_message = WM_TRAY_CALLBACK;
            nid.icon = TRAY_ICON.load(Ordering::Relaxed) as HICON;
            set_tip_text(&mut nid.tip, &current_tip());
            Shell_NotifyIconW(NIM_ADD, &nid) != 0
        }
    }

    fn reg_command(args: &[&str]) -> bool {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        std::process::Command::new("reg")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn autostart_enabled() -> bool {
        reg_command(&["query", RUN_KEY, "/v", RUN_VALUE])
    }

    fn set_autostart(enable: bool) {
        if enable {
            if let Ok(exe) = std::env::current_exe() {
                let value = format!("\"{}\"", exe.display());
                reg_command(&[
                    "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &value, "/f",
                ]);
            }
        } else {
            reg_command(&["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]);
        }
    }

    fn modify_tip(hwnd: HWND) {
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cb_size = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hwnd = hwnd;
            nid.uid = TRAY_UID;
            nid.flags = NIF_TIP;
            set_tip_text(&mut nid.tip, &current_tip());
            Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn show_menu(hwnd: HWND) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let status = current_tip().replace('\n', " — ");
            let status = truncate(&status, 120);
            let status_w = wide(&status);
            AppendMenuW(
                menu,
                MF_STRING | MF_GRAYED,
                0,
                status_w.as_ptr(),
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            let version = format!("v{}", env!("CARGO_PKG_VERSION"));
            let version_w = wide(&version);
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, version_w.as_ptr());
            let autostart_flags = MF_STRING | if autostart_enabled() { MF_CHECKED } else { 0 };
            let autostart_w = wide("Start with Windows");
            AppendMenuW(menu, autostart_flags, ID_AUTOSTART, autostart_w.as_ptr());
            let progress_menu = CreatePopupMenu();
            if !progress_menu.is_null() {
                let style = current_style();
                let bar_flags = MF_STRING
                    | if style == ProgressStyle::Bar {
                        MF_CHECKED
                    } else {
                        0
                    };
                let bar_w = wide("Progress bar");
                AppendMenuW(progress_menu, bar_flags, ID_PROGRESS_BAR, bar_w.as_ptr());
                let time_flags = MF_STRING
                    | if style == ProgressStyle::Elapsed {
                        MF_CHECKED
                    } else {
                        0
                    };
                let time_w = wide("Elapsed time");
                AppendMenuW(progress_menu, time_flags, ID_PROGRESS_TIME, time_w.as_ptr());
                let progress_w = wide("Progress display");
                AppendMenuW(
                    menu,
                    MF_POPUP,
                    progress_menu as usize,
                    progress_w.as_ptr(),
                );
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            let exit_w = wide("Exit");
            AppendMenuW(menu, MF_STRING, ID_EXIT, exit_w.as_ptr());
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                hwnd,
                std::ptr::null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            let cmd = cmd as usize;
            if cmd == ID_EXIT {
                if let Some(tx) = EVENT_TX.get() {
                    let _ = tx.send(TrayEvent::Exit);
                }
            } else if cmd == ID_AUTOSTART {
                set_autostart(!autostart_enabled());
            } else if cmd == ID_PROGRESS_BAR || cmd == ID_PROGRESS_TIME {
                let style = if cmd == ID_PROGRESS_BAR {
                    ProgressStyle::Bar
                } else {
                    ProgressStyle::Elapsed
                };
                set_style(style);
                if let Some(tx) = EVENT_TX.get() {
                    let _ = tx.send(TrayEvent::SetProgressStyle(style));
                }
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_TRAY_UPDATE {
            modify_tip(hwnd);
            return 0;
        }
        if msg == WM_TRAY_CALLBACK {
            let event = (lparam & 0xFFFF) as u32;
            if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_menu(hwnd);
            }
            return 0;
        }
        if msg == WM_DESTROY {
            unsafe {
                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cb_size = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hwnd = hwnd;
                nid.uid = TRAY_UID;
                Shell_NotifyIconW(NIM_DELETE, &nid);
                PostQuitMessage(0);
            }
            return 0;
        }
        let taskbar_msg = TASKBAR_CREATED.load(Ordering::Relaxed);
        if taskbar_msg != 0 && msg == taskbar_msg {
            add_icon(hwnd);
            return 0;
        }
        let _ = wparam;
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    unsafe fn run_loop() {
        let instance = GetModuleHandleW(std::ptr::null());
        let class_name = wide("SpotifyLyricsRpcTrayClass");
        let class = WNDCLASSEXW {
            cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            wnd_proc: Some(wnd_proc),
            cls_extra: 0,
            wnd_extra: 0,
            instance,
            icon: std::ptr::null_mut(),
            cursor: std::ptr::null_mut(),
            background: std::ptr::null_mut(),
            menu_name: std::ptr::null(),
            class_name: class_name.as_ptr(),
            icon_sm: std::ptr::null_mut(),
        };
        RegisterClassExW(&class);
        let title = wide("Spotify Lyrics RPC");
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        TRAY_HWND.store(hwnd as isize, Ordering::Relaxed);
        let icon_path = std::env::temp_dir().join(format!(
            "spotify-lyrics-rpc-icon-{}.ico",
            std::process::id()
        ));
        let mut icon: HICON = std::ptr::null_mut();
        if std::fs::write(&icon_path, include_bytes!("../icon.ico")).is_ok() {
            let path_w = wide(&icon_path.to_string_lossy());
            let size = GetSystemMetrics(SM_CXSMICON);
            let size = if size > 0 {
                size
            } else {
                GetSystemMetrics(SM_CYSMICON).max(16)
            };
            let loaded = LoadImageW(
                instance,
                path_w.as_ptr(),
                IMAGE_ICON,
                size,
                size,
                LR_LOADFROMFILE,
            );
            if !loaded.is_null() {
                icon = loaded as HICON;
            }
        }
        if icon.is_null() {
            icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION as usize as *const u16);
        }
        TRAY_ICON.store(icon as isize, Ordering::Relaxed);
        let created_msg = {
            let name = wide("TaskbarCreated");
            RegisterWindowMessageW(name.as_ptr())
        };
        TASKBAR_CREATED.store(created_msg, Ordering::Relaxed);
        if !add_icon(hwnd) {
            let hwnd_addr = hwnd as isize;
            std::thread::spawn(move || {
                for _ in 0..120 {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    if add_icon(hwnd_addr as HWND) {
                        break;
                    }
                }
            });
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    pub fn init(tx: mpsc::UnboundedSender<TrayEvent>) {
        let _ = EVENT_TX.set(tx);
        let _ = TIP.set(Mutex::new("Spotify Lyrics RPC".to_string()));
        std::thread::spawn(|| unsafe {
            run_loop();
        });
    }

    pub fn update_tip(text: &str) {
        if let Some(m) = TIP.get() {
            if let Ok(mut t) = m.lock() {
                *t = truncate(text, 127);
            }
        }
        let h = TRAY_HWND.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                PostMessageW(h as HWND, WM_TRAY_UPDATE, 0, 0);
            }
        }
    }

    pub fn shutdown() {
        let h = TRAY_HWND.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                PostMessageW(h as HWND, WM_CLOSE, 0, 0);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{current_style, set_style, ProgressStyle, TrayEvent};
    use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
    use ksni::{MenuItem, ToolTip, Tray, TrayMethods};
    use std::sync::{Arc, Mutex, OnceLock};
    use tokio::sync::mpsc;

    static TIP: OnceLock<Mutex<String>> = OnceLock::new();
    static HANDLE: OnceLock<Arc<ksni::Handle<LinuxTray>>> = OnceLock::new();

    fn current_tip() -> String {
        TIP.get()
            .and_then(|m| m.lock().ok().map(|v| v.clone()))
            .unwrap_or_else(|| "Spotify Lyrics RPC".to_string())
    }

    struct LinuxTray {
        tx: mpsc::UnboundedSender<TrayEvent>,
    }

    impl Tray for LinuxTray {
        const MENU_ON_ACTIVATE: bool = true;

        fn id(&self) -> String {
            "spotify-lyrics-rpc".to_string()
        }

        fn title(&self) -> String {
            "Spotify Lyrics RPC".to_string()
        }

        fn icon_name(&self) -> String {
            "audio-x-generic".to_string()
        }

        fn tool_tip(&self) -> ToolTip {
            ToolTip {
                icon_name: "audio-x-generic".to_string(),
                title: "Spotify Lyrics RPC".to_string(),
                description: current_tip(),
                ..Default::default()
            }
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let status = StandardItem {
                label: current_tip().replace('\n', " — "),
                enabled: false,
                ..Default::default()
            };
            let version = StandardItem {
                label: format!("v{}", env!("CARGO_PKG_VERSION")),
                enabled: false,
                ..Default::default()
            };
            let style = current_style();
            let progress_bar = CheckmarkItem {
                label: "Progress bar".to_string(),
                checked: style == ProgressStyle::Bar,
                activate: Box::new(|this: &mut Self| {
                    set_style(ProgressStyle::Bar);
                    let _ = this
                        .tx
                        .send(TrayEvent::SetProgressStyle(ProgressStyle::Bar));
                }),
                ..Default::default()
            };
            let elapsed_time = CheckmarkItem {
                label: "Elapsed time".to_string(),
                checked: style == ProgressStyle::Elapsed,
                activate: Box::new(|this: &mut Self| {
                    set_style(ProgressStyle::Elapsed);
                    let _ = this
                        .tx
                        .send(TrayEvent::SetProgressStyle(ProgressStyle::Elapsed));
                }),
                ..Default::default()
            };
            let progress = SubMenu {
                label: "Progress display".to_string(),
                submenu: vec![progress_bar.into(), elapsed_time.into()],
                ..Default::default()
            };
            let exit = StandardItem {
                label: "Exit".to_string(),
                icon_name: "application-exit".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayEvent::Exit);
                }),
                ..Default::default()
            };
            vec![
                status.into(),
                MenuItem::Separator,
                version.into(),
                progress.into(),
                MenuItem::Separator,
                exit.into(),
            ]
        }
    }

    pub fn init(tx: mpsc::UnboundedSender<TrayEvent>) {
        let _ = TIP.set(Mutex::new("Spotify Lyrics RPC".to_string()));
        tokio::spawn(async move {
            let tray = LinuxTray { tx };
            match tray.spawn().await {
                Ok(handle) => {
                    let _ = HANDLE.set(Arc::new(handle));
                }
                Err(err) => {
                    crate::log(&format!("[tray] failed to start: {}", err));
                }
            }
        });
    }

    pub fn update_tip(text: &str) {
        if let Some(m) = TIP.get() {
            if let Ok(mut t) = m.lock() {
                *t = text.chars().take(200).collect();
            }
        }
        if let Some(handle) = HANDLE.get() {
            let handle = handle.clone();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let _ = handle.update(|_| {}).await;
                });
            }
        }
    }

    pub fn shutdown() {
        if let Some(handle) = HANDLE.get() {
            let _ = handle.shutdown();
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::TrayEvent;
    use tokio::sync::mpsc;

    pub fn init(_tx: mpsc::UnboundedSender<TrayEvent>) {
        crate::log("[tray] tray icon is only available on Windows and Linux");
    }

    pub fn update_tip(_text: &str) {}

    pub fn shutdown() {}
}
