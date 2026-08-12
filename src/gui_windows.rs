#![allow(unsafe_code)]

#[path = "ds_framerate_webview.rs"]
mod ds_framerate_webview;

use std::{
    env, fs, io,
    path::PathBuf,
    process::Command,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, COLOR_WINDOWTEXT, CreateFontW,
        DEFAULT_CHARSET, DEFAULT_GUI_FONT, DEFAULT_PITCH, DeleteObject, FF_DONTCARE, FW_SEMIBOLD,
        GetStockObject, GetSysColor, GetSysColorBrush, HDC, HFONT, OUT_DEFAULT_PRECIS, SetBkColor,
        SetTextColor, UpdateWindow,
    },
    System::{
        Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        Console::FreeConsole,
        LibraryLoader::GetModuleHandleW,
    },
    UI::{
        Input::KeyboardAndMouse::EnableWindow,
        WindowsAndMessaging::{
            BN_CLICKED, BS_DEFPUSHBUTTON, BS_GROUPBOX, BS_PUSHBUTTON, CW_USEDEFAULT,
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
            GetClientRect, GetMessageW, GetWindowLongPtrW, HMENU, IDC_ARROW, IDYES, KillTimer,
            LoadCursorW, MB_DEFBUTTON2, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK,
            MB_YESNO, MSG, MessageBoxW, MoveWindow, PostMessageW, PostQuitMessage, RegisterClassW,
            SW_SHOW, SendMessageW, SetTimer, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
            TranslateMessage, WM_APP, WM_CLOSE, WM_COMMAND, WM_CTLCOLORSTATIC, WM_DESTROY,
            WM_SETFONT, WM_SIZE, WM_TIMER, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_DISABLED,
            WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE,
        },
    },
};

use crate::{
    ds_framerate::{configured_panel_url, panel_url, should_monitor_map},
    launcher::{
        GameLogEvent, GameLogTail, GameProcess, GameSessionInfo, LauncherPaths, LiveProbeMetrics,
        find_game_process, format_game_reported_ping, format_live_probe_metrics, game_log_path,
    },
    local_data::{delete_monitoring_data, monitoring_data_exists},
    platform,
    recorder::{RecordConfig, record_icmp_session_until_with_progress},
    report::write_html_report,
    storage::{EventRecord, append_session_events},
};

use self::ds_framerate_webview::DsFramerateWebView;

const WINDOW_CLASS: &str = "NetDogLauncherWindow";
const WINDOW_TITLE: &str = "NetDog 网络质量监控";
const START_BUTTON_ID: usize = 1001;
const OPEN_BUTTON_ID: usize = 1002;
const DELETE_BUTTON_ID: usize = 1003;
const POLL_TIMER_ID: usize = 1;
const RECORD_DONE_MESSAGE: u32 = WM_APP + 1;
const LIVE_METRICS_MESSAGE: u32 = WM_APP + 2;
const LIVE_METRICS_WINDOW: usize = 60;

struct WorkerCompletion {
    pid: u32,
    executable: String,
    session: GameSessionInfo,
    result: Result<PathBuf, String>,
}

struct GuiState {
    hwnd: HWND,
    title_label: HWND,
    subtitle_label: HWND,
    status_group: HWND,
    status_label: HWND,
    metrics_group: HWND,
    metrics_label: HWND,
    chart_title_label: HWND,
    chart_hint_label: HWND,
    storage_label: HWND,
    start_button: HWND,
    open_button: HWND,
    delete_button: HWND,
    title_font: HFONT,
    section_font: HFONT,
    base_dir: PathBuf,
    local_app_data: PathBuf,
    game_log_override: Option<PathBuf>,
    monitoring: bool,
    recording: bool,
    closing: bool,
    cancellation: Arc<AtomicBool>,
    completion: Arc<Mutex<Option<WorkerCompletion>>>,
    live_metrics: Arc<Mutex<LiveProbeMetrics>>,
    watched_game: Option<GameProcess>,
    log_tail: Option<GameLogTail>,
    active_session: Option<GameSessionInfo>,
    pending_session: Option<GameSessionInfo>,
    latest_game_ping_ms: Option<u32>,
    framerate_panel_base_url: Option<String>,
    framerate_view: Option<DsFramerateWebView>,
    recording_started: Option<Instant>,
    buffered_game_events: Arc<Mutex<Vec<EventRecord>>>,
    last_report: Option<PathBuf>,
}

pub fn run() -> io::Result<()> {
    // SAFETY: Detaching an optional inherited console has no memory-safety effect.
    unsafe {
        FreeConsole();
    }
    // SAFETY: NetDog's main GUI thread owns all WebView2 COM objects and uses a single-threaded apartment.
    let com_result = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    if com_result < 0 {
        return Err(io::Error::from_raw_os_error(com_result));
    }
    let result = run_window();
    // SAFETY: This balances the successful CoInitializeEx call on the same thread after UI teardown.
    unsafe {
        CoUninitialize();
    }
    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            show_error(null_mut(), &format!("NetDog 无法启动：\n{error}"));
            Err(error)
        }
    }
}

fn run_window() -> io::Result<()> {
    let base_dir = launcher_base_dir()?;
    let local_app_data = local_app_data_dir()?;
    let game_log_override = env::var_os("NETDOG_GAME_LOG").map(PathBuf::from);

    // SAFETY: A null module name asks Win32 for this executable's module handle.
    let instance = unsafe { GetModuleHandleW(null()) };
    if instance.is_null() {
        return Err(io::Error::last_os_error());
    }

    let class_name = wide(WINDOW_CLASS);
    let title = wide(WINDOW_TITLE);
    let window_class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        // SAFETY: IDC_ARROW is a predefined system resource and requires a null instance.
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        hbrBackground: (COLOR_WINDOW + 1) as usize as _,
        lpszClassName: class_name.as_ptr(),
        ..WNDCLASSW::default()
    };
    // SAFETY: window_class points to initialized data that remains alive for the call.
    if unsafe { RegisterClassW(&window_class) } == 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: All strings are NUL-terminated and instance owns the registered class.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1080,
            900,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(io::Error::last_os_error());
    }

    let mut state = Box::new(GuiState {
        hwnd,
        title_label: null_mut(),
        subtitle_label: null_mut(),
        status_group: null_mut(),
        status_label: null_mut(),
        metrics_group: null_mut(),
        metrics_label: null_mut(),
        chart_title_label: null_mut(),
        chart_hint_label: null_mut(),
        storage_label: null_mut(),
        start_button: null_mut(),
        open_button: null_mut(),
        delete_button: null_mut(),
        title_font: null_mut(),
        section_font: null_mut(),
        base_dir,
        local_app_data,
        game_log_override,
        monitoring: true,
        recording: false,
        closing: false,
        cancellation: Arc::new(AtomicBool::new(false)),
        completion: Arc::new(Mutex::new(None)),
        live_metrics: Arc::new(Mutex::new(LiveProbeMetrics::new(LIVE_METRICS_WINDOW))),
        watched_game: None,
        log_tail: None,
        active_session: None,
        pending_session: None,
        latest_game_ping_ms: None,
        framerate_panel_base_url: configured_panel_url(),
        framerate_view: None,
        recording_started: None,
        buffered_game_events: Arc::new(Mutex::new(Vec::new())),
        last_report: None,
    });
    // SAFETY: The Box remains alive and pinned in memory until after the message loop exits.
    unsafe {
        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            state.as_mut() as *mut GuiState as isize,
        );
    }

    if let Err(error) = create_controls(&mut state, instance) {
        // SAFETY: hwnd is a valid top-level window owned by this thread.
        unsafe {
            DestroyWindow(hwnd);
        }
        return Err(error);
    }
    state.set_status("正在等待游戏启动；识别后将自动监听匹配日志……");
    state.refresh_live_metrics();
    state.refresh_controls();
    state.layout_controls();

    // SAFETY: hwnd is valid; no callback means WM_TIMER is delivered to the window procedure.
    if unsafe { SetTimer(hwnd, POLL_TIMER_ID, 1_000, None) } == 0 {
        let error = io::Error::last_os_error();
        // SAFETY: hwnd is a live top-level window and state still owns its callback data.
        unsafe {
            DestroyWindow(hwnd);
        }
        return Err(error);
    }
    // SAFETY: hwnd is a valid, fully initialized window.
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
    }

    let mut message = MSG::default();
    loop {
        // SAFETY: message is writable and the filter accepts messages for this thread.
        let result = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if result == -1 {
            let error = io::Error::last_os_error();
            // SAFETY: hwnd is still owned by this UI thread and state remains alive here.
            unsafe {
                DestroyWindow(hwnd);
            }
            return Err(error);
        }
        if result == 0 {
            break;
        }
        // SAFETY: GetMessageW initialized message.
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

fn create_controls(state: &mut GuiState, instance: HINSTANCE) -> io::Result<()> {
    state.title_font = create_ui_font(25, FW_SEMIBOLD as i32)?;
    state.section_font = create_ui_font(16, FW_SEMIBOLD as i32)?;

    state.title_label = create_control(
        state.hwnd,
        instance,
        "STATIC",
        "NetDog 网络质量监控",
        WS_CHILD | WS_VISIBLE,
        0,
        0,
        10,
        10,
        0,
    )?;
    state.subtitle_label = create_control(
        state.hwnd,
        instance,
        "STATIC",
        "自动识别游戏与战场 DS，在本机持续记录网络质量",
        WS_CHILD | WS_VISIBLE,
        0,
        0,
        10,
        10,
        0,
    )?;
    state.status_group = create_control(
        state.hwnd,
        instance,
        "BUTTON",
        "监控状态",
        WS_CHILD | WS_VISIBLE | BS_GROUPBOX as u32,
        0,
        0,
        10,
        10,
        0,
    )?;
    state.status_label = create_control(
        state.hwnd,
        instance,
        "STATIC",
        "",
        WS_CHILD | WS_VISIBLE,
        0,
        0,
        10,
        10,
        0,
    )?;
    state.metrics_group = create_control(
        state.hwnd,
        instance,
        "BUTTON",
        "实时网络指标",
        WS_CHILD | WS_VISIBLE | BS_GROUPBOX as u32,
        0,
        0,
        10,
        10,
        0,
    )?;
    state.metrics_label = create_control(
        state.hwnd,
        instance,
        "STATIC",
        "",
        WS_CHILD | WS_VISIBLE,
        0,
        0,
        10,
        10,
        0,
    )?;
    state.start_button = create_control(
        state.hwnd,
        instance,
        "BUTTON",
        "停止监控",
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        0,
        0,
        148,
        36,
        START_BUTTON_ID,
    )?;
    state.open_button = create_control(
        state.hwnd,
        instance,
        "BUTTON",
        "打开最近报告",
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_DISABLED | BS_PUSHBUTTON as u32,
        0,
        0,
        160,
        36,
        OPEN_BUTTON_ID,
    )?;
    state.delete_button = create_control(
        state.hwnd,
        instance,
        "BUTTON",
        "删除本地监控数据",
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
        0,
        0,
        184,
        36,
        DELETE_BUTTON_ID,
    )?;
    state.storage_label = create_control(
        state.hwnd,
        instance,
        "STATIC",
        &format!("本地数据：{}", state.base_dir.join("sessions").display()),
        WS_CHILD | WS_VISIBLE,
        0,
        0,
        10,
        10,
        0,
    )?;
    state.chart_title_label = create_control(
        state.hwnd,
        instance,
        "STATIC",
        "DS 帧率曲线",
        WS_CHILD | WS_VISIBLE,
        0,
        0,
        10,
        10,
        0,
    )?;
    state.chart_hint_label = create_control(
        state.hwnd,
        instance,
        "STATIC",
        "最近 15 分钟 · 每 10 秒刷新",
        WS_CHILD | WS_VISIBLE,
        0,
        0,
        10,
        10,
        0,
    )?;
    state.framerate_view = Some(DsFramerateWebView::create(
        state.hwnd, instance, 0, 0, 10, 10,
    )?);

    set_control_font(state.title_label, state.title_font);
    for control in [
        state.status_group,
        state.metrics_group,
        state.chart_title_label,
    ] {
        set_control_font(control, state.section_font);
    }
    state.layout_controls();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn create_control(
    parent: HWND,
    instance: HINSTANCE,
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    id: usize,
) -> io::Result<HWND> {
    let class = wide(class);
    let text = wide(text);
    // SAFETY: Strings are NUL-terminated; parent and instance remain valid.
    let control = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            text.as_ptr(),
            style,
            x,
            y,
            width,
            height,
            parent,
            id as HMENU,
            instance,
            null(),
        )
    };
    if control.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: DEFAULT_GUI_FONT is a process-lifetime stock object and control is valid.
    unsafe {
        SendMessageW(
            control,
            WM_SETFONT,
            GetStockObject(DEFAULT_GUI_FONT) as usize,
            1,
        );
    }
    Ok(control)
}

fn create_ui_font(pixel_height: i32, weight: i32) -> io::Result<HFONT> {
    let face = wide("Segoe UI");
    // SAFETY: face is NUL-terminated and all remaining values are documented font attributes.
    let font = unsafe {
        CreateFontW(
            -pixel_height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
            face.as_ptr(),
        )
    };
    if font.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(font)
}

fn set_control_font(control: HWND, font: HFONT) {
    if control.is_null() || font.is_null() {
        return;
    }
    // SAFETY: Both handles are live and owned by this UI thread.
    unsafe {
        SendMessageW(control, WM_SETFONT, font as usize, 1);
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Win32 invokes this callback only with HWND/message values following the window-proc ABI.
    unsafe {
        let state_pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut GuiState;
        if !state_pointer.is_null() {
            let state = &mut *state_pointer;
            match message {
                WM_COMMAND => {
                    let control_id = wparam & 0xffff;
                    let notification = (wparam >> 16) & 0xffff;
                    if notification == BN_CLICKED as usize {
                        match control_id {
                            START_BUTTON_ID => state.toggle_monitoring(),
                            OPEN_BUTTON_ID => state.open_report(),
                            DELETE_BUTTON_ID => state.delete_local_data(),
                            _ => {}
                        }
                    }
                    return 0;
                }
                WM_TIMER if wparam == POLL_TIMER_ID => {
                    state.poll_processes();
                    return 0;
                }
                WM_CTLCOLORSTATIC => {
                    let drawing_context = wparam as HDC;
                    let control = lparam as HWND;
                    SetBkColor(drawing_context, GetSysColor(COLOR_WINDOW));
                    let secondary_text = [
                        state.subtitle_label,
                        state.storage_label,
                        state.chart_hint_label,
                    ]
                    .contains(&control);
                    SetTextColor(
                        drawing_context,
                        if secondary_text {
                            0x00666666
                        } else {
                            GetSysColor(COLOR_WINDOWTEXT)
                        },
                    );
                    return GetSysColorBrush(COLOR_WINDOW) as LRESULT;
                }
                WM_SIZE => {
                    state.layout_controls();
                    return 0;
                }
                RECORD_DONE_MESSAGE => {
                    state.recording_finished();
                    return 0;
                }
                LIVE_METRICS_MESSAGE => {
                    state.refresh_live_metrics();
                    return 0;
                }
                WM_CLOSE => {
                    state.close_requested();
                    return 0;
                }
                WM_DESTROY => {
                    KillTimer(hwnd, POLL_TIMER_ID);
                    PostQuitMessage(0);
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

impl GuiState {
    fn toggle_monitoring(&mut self) {
        if self.monitoring {
            self.monitoring = false;
            self.pending_session = None;
            self.cancellation.store(true, Ordering::Relaxed);
            self.set_status(if self.recording {
                "正在安全结束当前记录……"
            } else {
                "自动监控已停止。"
            });
            if !self.recording {
                self.watched_game = None;
                self.log_tail = None;
                self.active_session = None;
            }
            self.refresh_controls();
            return;
        }

        self.monitoring = true;
        self.watched_game = None;
        self.log_tail = None;
        self.active_session = None;
        self.pending_session = None;
        self.set_status("正在等待游戏启动；识别后将自动监听匹配日志……");
        self.refresh_controls();
        self.poll_processes();
    }

    fn poll_processes(&mut self) {
        if !self.monitoring || self.closing {
            return;
        }
        let processes = match platform::running_processes() {
            Ok(processes) => processes,
            Err(error) => {
                self.set_status(&format!("暂时无法读取进程列表：{error}"));
                return;
            }
        };

        if let Some(watched) = self.watched_game.as_ref()
            && !processes.iter().any(|process| process.pid == watched.pid)
        {
            self.watched_game = None;
            self.log_tail = None;
            self.active_session = None;
            self.pending_session = None;
            if self.recording {
                self.cancellation.store(true, Ordering::Relaxed);
                self.set_status("游戏已经退出，正在完成报告……");
                return;
            }
        }

        let candidate = find_game_process(&processes, Some(std::process::id()));
        let needs_new_watcher = candidate.as_ref().is_some_and(|candidate| {
            self.watched_game.as_ref().map(|game| game.pid) != Some(candidate.pid)
        });
        if needs_new_watcher && !self.recording {
            self.watch_game(candidate.expect("candidate was checked as present"));
        } else if candidate.is_none() && self.watched_game.is_none() && !self.recording {
            self.set_status("正在等待游戏启动；识别后将自动监听匹配日志……");
        }

        let events = match self.log_tail.as_mut() {
            Some(tail) => match tail.read_new_events() {
                Ok(events) => events,
                Err(error) => {
                    self.set_status(&format!("读取游戏日志失败，将自动重试：{error}"));
                    return;
                }
            },
            None => return,
        };
        for event in events {
            self.handle_log_event(event);
        }
    }

    fn watch_game(&mut self, process: GameProcess) {
        let log_path = self
            .game_log_override
            .clone()
            .or_else(|| game_log_path(&self.local_app_data, &process.executable));
        let Some(log_path) = log_path else {
            self.set_status(&format!("无法推导 {} 的游戏日志路径。", process.executable));
            return;
        };
        self.log_tail = Some(GameLogTail::new(log_path.clone()));
        self.watched_game = Some(process.clone());
        self.active_session = None;
        self.pending_session = None;
        self.set_status(&format!(
            "已识别 {}（PID {}）\n正在等待匹配成功日志……\n日志：{}",
            process.executable,
            process.pid,
            log_path.display()
        ));
    }

    fn handle_log_event(&mut self, event: GameLogEvent) {
        match event {
            GameLogEvent::Connected(session) => {
                self.update_framerate_panel(&session);
                if self.active_session.as_ref().is_some_and(|active| {
                    active.endpoint == session.endpoint && active.match_id == session.match_id
                }) {
                    self.active_session = Some(session.clone());
                    if self.recording {
                        self.set_status(&recording_status(&session));
                    }
                    return;
                }
                if self.recording {
                    self.pending_session = Some(session.clone());
                    self.active_session = Some(session);
                    self.cancellation.store(true, Ordering::Relaxed);
                    self.set_status("检测到新的战场 DS，正在切换记录……");
                } else if let Some(process) = self.watched_game.clone() {
                    self.start_recording(process, session);
                }
            }
            GameLogEvent::LocalMapLoaded => {
                self.pending_session = None;
                self.active_session = None;
                if self.recording {
                    self.cancellation.store(true, Ordering::Relaxed);
                    self.set_status("已离开战场，正在完成报告……");
                } else {
                    self.set_status("游戏已进入大厅，正在等待下一次匹配……");
                }
                self.refresh_live_metrics();
                if let Some(view) = self.framerate_view.as_ref() {
                    view.show_waiting();
                }
            }
            GameLogEvent::Ping { rtt_ms } => {
                self.latest_game_ping_ms = Some(rtt_ms);
                self.buffer_game_event("game_reported_ping", format!("{{\"rtt_ms\":{rtt_ms}}}"));
                if self.active_session.is_some() {
                    self.refresh_live_metrics();
                }
            }
            GameLogEvent::NetworkWarning(warning) => self.buffer_game_event(
                "game_network_warning",
                format!("{{\"code\":\"{}\"}}", warning.as_str()),
            ),
        }
    }

    fn start_recording(&mut self, process: GameProcess, session: GameSessionInfo) {
        if self.recording {
            return;
        }
        let target = std::net::SocketAddr::new(session.endpoint.ip(), 0);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let paths = LauncherPaths::new(self.base_dir.clone(), timestamp);
        if let Err(error) = fs::create_dir_all(&paths.sessions) {
            self.set_status(&format!("无法创建记录目录：{error}"));
            return;
        }

        self.recording = true;
        self.recording_started = Some(Instant::now());
        self.active_session = Some(session.clone());
        self.cancellation = Arc::new(AtomicBool::new(false));
        self.live_metrics = Arc::new(Mutex::new(LiveProbeMetrics::new(LIVE_METRICS_WINDOW)));
        self.buffered_game_events = Arc::new(Mutex::new(Vec::new()));
        let cancellation = Arc::clone(&self.cancellation);
        let completion = Arc::clone(&self.completion);
        let live_metrics = Arc::clone(&self.live_metrics);
        let buffered_game_events = Arc::clone(&self.buffered_game_events);
        let hwnd = self.hwnd as usize;
        let executable = process.executable.clone();
        self.set_status(&recording_status(&session));
        self.refresh_live_metrics();
        self.refresh_controls();

        thread::spawn(move || {
            let result = record_icmp_session_until_with_progress(
                RecordConfig {
                    target,
                    game_endpoint: Some(session.endpoint),
                    output: paths.ndog.clone(),
                    parent_pid: Some(process.pid),
                    duration: None,
                    interval: Duration::from_secs(1),
                    timeout: Duration::from_secs(1),
                    high_latency_threshold: Duration::from_millis(150),
                },
                |observation| {
                    if let Ok(mut metrics) = live_metrics.lock() {
                        metrics.observe(observation.outcome);
                    }
                    // SAFETY: hwnd is used only as an opaque value; failure is harmless if the window closed.
                    unsafe {
                        PostMessageW(hwnd as HWND, LIVE_METRICS_MESSAGE, 0, 0);
                    }
                },
                || cancellation.load(Ordering::Relaxed),
            )
            .map_err(|error| error.to_string())
            .and_then(|_| {
                let events = buffered_game_events
                    .lock()
                    .map_err(|_| "无法读取已缓存的游戏日志指标".to_owned())?;
                append_session_events(&paths.ndog, &events).map_err(|error| error.to_string())
            })
            .and_then(|_| {
                write_html_report(&paths.ndog, &paths.report)
                    .map_err(|error| error.to_string())
                    .map(|_| paths.report)
            });
            if let Ok(mut slot) = completion.lock() {
                *slot = Some(WorkerCompletion {
                    pid: process.pid,
                    executable,
                    session,
                    result,
                });
            }
            // SAFETY: hwnd is used only as an opaque value; failure is harmless if the window closed.
            unsafe {
                PostMessageW(hwnd as HWND, RECORD_DONE_MESSAGE, 0, 0);
            }
        });
    }

    fn recording_finished(&mut self) {
        let completion = self.completion.lock().ok().and_then(|mut slot| slot.take());
        let Some(completion) = completion else {
            return;
        };
        self.recording = false;
        self.recording_started = None;
        self.live_metrics = Arc::new(Mutex::new(LiveProbeMetrics::new(LIVE_METRICS_WINDOW)));
        self.refresh_live_metrics();
        if !platform::is_process_alive(completion.pid).unwrap_or(false) {
            self.watched_game = None;
            self.log_tail = None;
            self.active_session = None;
        }
        match completion.result {
            Ok(report) => {
                self.last_report = Some(report.clone());
                if !self.monitoring {
                    self.set_status(&format!("记录已停止。报告：{}", report.display()));
                } else if self.active_session.is_none() {
                    self.set_status(&format!(
                        "{} 已离开战场，报告已生成。\n正在等待下一次匹配……\n{}",
                        completion.executable,
                        report.display()
                    ));
                } else {
                    self.set_status(&format!(
                        "战场记录已完成：{}\nDS：{}\n报告：{}",
                        completion.session.map_name.as_deref().unwrap_or("未知地图"),
                        completion.session.endpoint,
                        report.display()
                    ));
                }
            }
            Err(error) => self.set_status(&format!(
                "{} 的记录未能完成：{}",
                completion.executable, error
            )),
        }
        self.refresh_controls();
        if self.closing {
            // SAFETY: The worker has completed, so the state can now be destroyed safely.
            unsafe {
                DestroyWindow(self.hwnd);
            }
            return;
        }
        if self.monitoring
            && let Some(session) = self.pending_session.take()
            && let Some(process) = self.watched_game.clone()
        {
            self.start_recording(process, session);
        }
    }

    fn open_report(&mut self) {
        let Some(report) = self.last_report.as_ref() else {
            return;
        };
        if let Err(error) = Command::new("explorer.exe").arg(report).spawn() {
            self.set_status(&format!("无法打开报告：{error}"));
        }
    }

    fn delete_local_data(&mut self) {
        if self.recording || self.closing {
            return;
        }
        let sessions_dir = self.base_dir.join("sessions");
        let prompt = format!(
            concat!(
                "确定删除全部 NetDog 本地监控数据吗？\n\n",
                "目录：{}\n\n",
                "将删除自动生成的 .ndog 会话和 HTML 报告，此操作无法撤销。"
            ),
            sessions_dir.display()
        );
        if !confirm_warning(self.hwnd, &prompt) {
            return;
        }

        match delete_monitoring_data(&sessions_dir) {
            Ok(summary) => {
                self.last_report = None;
                self.refresh_controls();
                let message = if summary.files_removed == 0 {
                    "没有找到可删除的本地监控数据。".to_owned()
                } else {
                    format!(
                        "已删除 {} 个本地监控文件，释放 {}。",
                        summary.files_removed,
                        format_file_size(summary.bytes_removed)
                    )
                };
                self.set_status(&message);
                show_information(self.hwnd, &message);
            }
            Err(error) => show_error(self.hwnd, &format!("删除本地监控数据失败：\n{error}")),
        }
    }

    fn close_requested(&mut self) {
        self.monitoring = false;
        if self.recording {
            self.closing = true;
            self.cancellation.store(true, Ordering::Relaxed);
            self.set_status("正在安全结束记录并生成报告……");
            self.refresh_controls();
        } else {
            // SAFETY: hwnd is a valid top-level window owned by this thread.
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
    }

    fn refresh_controls(&self) {
        let start_text = if self.monitoring {
            "停止监控"
        } else {
            "开始监控"
        };
        set_window_text(self.start_button, start_text);
        let has_local_data = monitoring_data_exists(self.base_dir.join("sessions")).unwrap_or(true);
        // SAFETY: All handles refer to controls created for this live window.
        unsafe {
            EnableWindow(self.start_button, (!self.closing) as i32);
            EnableWindow(self.open_button, self.last_report.is_some() as i32);
            EnableWindow(
                self.delete_button,
                (!self.recording && !self.closing && has_local_data) as i32,
            );
        }
    }

    fn set_status(&self, status: &str) {
        set_window_text(self.status_label, status);
    }

    fn refresh_live_metrics(&self) {
        let icmp_text = self.live_metrics.lock().map_or_else(
            |_| "当前 ICMP RTT：--    近 60 次 ICMP 丢包：--".to_owned(),
            |metrics| format_live_probe_metrics(metrics.snapshot()),
        );
        let game_ping = self.active_session.as_ref().and(self.latest_game_ping_ms);
        let text = format!("{icmp_text}\n{}", format_game_reported_ping(game_ping));
        set_window_text(self.metrics_label, &text);
    }

    fn update_framerate_panel(&self, session: &GameSessionInfo) {
        let Some(view) = self.framerate_view.as_ref() else {
            return;
        };
        if !should_monitor_map(session.map_name.as_deref()) {
            view.show_camp();
            return;
        }
        let url = panel_url(session.endpoint, self.framerate_panel_base_url.as_deref());
        if let Err(error) = view.navigate(url) {
            self.set_status(&format!("DS 帧率图表加载失败，将继续记录网络：{error}"));
        }
    }

    fn layout_controls(&self) {
        let mut client = RECT::default();
        // SAFETY: hwnd is a live top-level window and client is writable.
        if unsafe { GetClientRect(self.hwnd, &mut client) } == 0 {
            return;
        }
        let margin = 24;
        let content_width = (client.right - client.left - margin * 2).max(520);
        move_control(self.title_label, margin, 18, content_width, 34);
        move_control(self.subtitle_label, margin, 56, content_width, 24);

        move_control(self.status_group, margin, 92, content_width, 134);
        move_control(self.status_label, margin + 20, 120, content_width - 40, 90);

        move_control(self.metrics_group, margin, 238, content_width, 84);
        move_control(self.metrics_label, margin + 20, 266, content_width - 40, 42);

        move_control(self.start_button, margin, 338, 148, 36);
        move_control(self.open_button, margin + 160, 338, 160, 36);
        move_control(self.delete_button, margin + 332, 338, 184, 36);
        move_control(self.storage_label, margin, 386, content_width, 22);

        move_control(self.chart_title_label, margin, 422, 260, 26);
        move_control(
            self.chart_hint_label,
            margin + content_width - 230,
            424,
            230,
            24,
        );
        if let Some(view) = self.framerate_view.as_ref() {
            let chart_top = 454;
            let chart_height = (client.bottom - client.top - chart_top - margin).max(180);
            view.set_bounds(margin, chart_top, content_width, chart_height);
        }
    }

    fn buffer_game_event(&self, kind: &str, details_json: String) {
        if !self.recording {
            return;
        }
        let Some(started) = self.recording_started else {
            return;
        };
        if let Ok(mut events) = self.buffered_game_events.lock() {
            events.push(EventRecord {
                elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                observed_at_utc_ms: utc_now_ms(),
                kind: kind.to_owned(),
                details_json,
            });
        }
    }
}

impl Drop for GuiState {
    fn drop(&mut self) {
        // SAFETY: These fonts were created by this UI thread and the window has finished using them.
        unsafe {
            if !self.title_font.is_null() {
                DeleteObject(self.title_font);
            }
            if !self.section_font.is_null() {
                DeleteObject(self.section_font);
            }
        }
    }
}

fn move_control(control: HWND, x: i32, y: i32, width: i32, height: i32) {
    if control.is_null() {
        return;
    }
    // SAFETY: control is a live child window and the coordinates are in its parent's client area.
    unsafe {
        MoveWindow(control, x, y, width.max(0), height.max(0), 1);
    }
}

fn format_file_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let bytes = bytes as f64;
    if bytes >= GIB {
        format!("{:.1} GB", bytes / GIB)
    } else if bytes >= MIB {
        format!("{:.1} MB", bytes / MIB)
    } else if bytes >= KIB {
        format!("{:.1} KB", bytes / KIB)
    } else {
        format!("{} B", bytes as u64)
    }
}

fn launcher_base_dir() -> io::Result<PathBuf> {
    if let Some(path) = env::var_os("NETDOG_HOME").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    if let Some(path) = env::var_os("LOCALAPPDATA").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path).join("NetDog"));
    }
    Ok(env::current_dir()?.join("NetDog"))
}

fn local_app_data_dir() -> io::Result<PathBuf> {
    if let Some(path) = env::var_os("LOCALAPPDATA").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    env::current_dir()
}

fn utc_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

fn recording_status(session: &GameSessionInfo) -> String {
    format!(
        concat!(
            "正在记录战场网络\n",
            "DS：{}    测量：客户端 ICMP\n",
            "玩家 ID：{}\n",
            "Match ID：{}    Level ID：{}\n",
            "地图：{}"
        ),
        session.endpoint,
        session.player_id.as_deref().unwrap_or("未知"),
        session.match_id.as_deref().unwrap_or("未知"),
        session.level_id.as_deref().unwrap_or("未知"),
        session.map_name.as_deref().unwrap_or("未知"),
    )
}

fn set_window_text(hwnd: HWND, text: &str) {
    if hwnd.is_null() {
        return;
    }
    let text = wide(text);
    // SAFETY: text is NUL-terminated and hwnd is a live control.
    unsafe {
        SetWindowTextW(hwnd, text.as_ptr());
    }
}

fn show_error(hwnd: HWND, message: &str) {
    let message = wide(message);
    let title = wide(WINDOW_TITLE);
    // SAFETY: Both strings are NUL-terminated; a null hwnd is permitted.
    unsafe {
        MessageBoxW(hwnd, message.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

fn show_information(hwnd: HWND, message: &str) {
    let message = wide(message);
    let title = wide(WINDOW_TITLE);
    // SAFETY: Both strings are NUL-terminated and hwnd is either null or a live window.
    unsafe {
        MessageBoxW(
            hwnd,
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

fn confirm_warning(hwnd: HWND, message: &str) -> bool {
    let message = wide(message);
    let title = wide("删除本地监控数据");
    // SAFETY: Both strings are NUL-terminated and hwnd is a live owner window.
    unsafe {
        MessageBoxW(
            hwnd,
            message.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        ) == IDYES
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}
