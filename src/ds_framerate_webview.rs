use std::{cell::RefCell, io, ptr::null_mut, rc::Rc};

use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        CreateCoreWebView2Environment, ICoreWebView2, ICoreWebView2Controller,
    },
};
use windows::{
    Win32::Foundation::{E_POINTER, HWND as WindowsHwnd, RECT as WindowsRect},
    core::PCWSTR,
};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND},
    Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject},
    UI::WindowsAndMessaging::{
        CreateWindowExW, HMENU, SW_HIDE, SW_SHOW, SendMessageW, ShowWindow, WM_SETFONT, WS_BORDER,
        WS_CHILD, WS_VISIBLE,
    },
};

struct Inner {
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    pending_url: Option<String>,
}

pub struct DsFramerateWebView {
    host: HWND,
    placeholder: HWND,
    inner: Rc<RefCell<Inner>>,
}

impl DsFramerateWebView {
    pub fn create(
        parent: HWND,
        instance: HINSTANCE,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> io::Result<Self> {
        let host = create_child(
            parent, instance, "STATIC", "", x, y, width, height, WS_BORDER,
        )?;
        let placeholder = create_child(
            host,
            instance,
            "STATIC",
            "进入战场后，将在这里显示对应 DS 的帧率曲线",
            12,
            12,
            width.saturating_sub(24),
            26,
            0,
        )?;
        let inner = Rc::new(RefCell::new(Inner {
            controller: None,
            webview: None,
            pending_url: None,
        }));
        let result = Self {
            host,
            placeholder,
            inner,
        };
        if let Err(error) = result.initialize(width, height) {
            result.show_message(&format!(
                "DS 帧率图表暂不可用：{error}\n请确认已安装 WebView2 Runtime。"
            ));
        }
        Ok(result)
    }

    pub fn navigate(&self, url: String) -> io::Result<()> {
        let mut inner = self.inner.borrow_mut();
        if let Some(webview) = inner.webview.as_ref() {
            navigate(webview, &url)?;
            if let Some(controller) = inner.controller.as_ref() {
                // SAFETY: The controller belongs to this UI thread.
                unsafe { controller.SetIsVisible(true) }.map_err(io::Error::other)?;
            }
            // SAFETY: The placeholder is a live child control on the same UI thread.
            unsafe {
                ShowWindow(self.placeholder, SW_HIDE);
            }
        } else {
            inner.pending_url = Some(url);
            self.show_message("正在初始化 DS 帧率图表……");
        }
        Ok(())
    }

    pub fn show_waiting(&self) {
        self.show_placeholder("进入战场后，将在这里显示对应 DS 的帧率曲线");
    }

    pub fn show_camp(&self) {
        self.show_placeholder("当前位于营地，进入战场后再加载 DS 帧率曲线");
    }

    fn show_placeholder(&self, message: &str) {
        self.inner.borrow_mut().pending_url = None;
        if let Some(webview) = self.inner.borrow().webview.as_ref() {
            let _ = navigate(webview, "about:blank");
        }
        let _ = self.set_webview_visible(false);
        self.show_message(message);
    }

    pub fn resize(&self, width: i32, height: i32) {
        if let Some(controller) = self.inner.borrow().controller.as_ref() {
            // SAFETY: The controller belongs to this UI thread and the rectangle contains client coordinates.
            let _ = unsafe {
                controller.SetBounds(WindowsRect {
                    left: 0,
                    top: 0,
                    right: width.max(0),
                    bottom: height.max(0),
                })
            };
        }
    }

    pub fn set_bounds(&self, x: i32, y: i32, width: i32, height: i32) {
        // SAFETY: Both handles are live child controls on the UI thread.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MoveWindow(
                self.host,
                x,
                y,
                width.max(0),
                height.max(0),
                1,
            );
            windows_sys::Win32::UI::WindowsAndMessaging::MoveWindow(
                self.placeholder,
                12,
                12,
                width.saturating_sub(24),
                height.saturating_sub(24),
                1,
            );
        }
        self.resize(width, height);
    }

    fn initialize(&self, width: i32, height: i32) -> io::Result<()> {
        let inner = Rc::clone(&self.inner);
        let host_address = self.host as usize;
        let placeholder_address = self.placeholder as usize;
        let environment_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |result, environment| {
                result?;
                let environment =
                    environment.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                let controller_inner = Rc::clone(&inner);
                let controller_handler = CreateCoreWebView2ControllerCompletedHandler::create(
                    Box::new(move |result, controller| {
                        result?;
                        let controller =
                            controller.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                        let webview = unsafe { controller.CoreWebView2()? };
                        unsafe {
                            controller.SetBounds(WindowsRect {
                                left: 0,
                                top: 0,
                                right: width.max(0),
                                bottom: height.max(0),
                            })?;
                            let settings = webview.Settings()?;
                            settings.SetAreDefaultContextMenusEnabled(false)?;
                            settings.SetAreDevToolsEnabled(false)?;
                            settings.SetIsStatusBarEnabled(false)?;
                        }
                        let pending_url = {
                            let mut state = controller_inner.borrow_mut();
                            state.controller = Some(controller);
                            state.webview = Some(webview.clone());
                            state.pending_url.take()
                        };
                        if let Some(url) = pending_url {
                            navigate(&webview, &url)?;
                            unsafe {
                                controller_inner
                                    .borrow()
                                    .controller
                                    .as_ref()
                                    .expect("controller was stored")
                                    .SetIsVisible(true)?;
                                // SAFETY: The placeholder is a live child control on the same UI thread.
                                ShowWindow(placeholder_address as HWND, SW_HIDE);
                            }
                        } else {
                            unsafe {
                                controller_inner
                                    .borrow()
                                    .controller
                                    .as_ref()
                                    .expect("controller was stored")
                                    .SetIsVisible(false)?;
                            }
                        }
                        Ok(())
                    }),
                );
                unsafe {
                    environment.CreateCoreWebView2Controller(
                        WindowsHwnd(host_address as HWND),
                        &controller_handler,
                    )?;
                }
                Ok(())
            },
        ));
        // SAFETY: The callback is a valid COM completion handler and is retained by WebView2.
        unsafe { CreateCoreWebView2Environment(&environment_handler) }.map_err(io::Error::other)
    }

    fn set_webview_visible(&self, visible: bool) -> io::Result<()> {
        if let Some(controller) = self.inner.borrow().controller.as_ref() {
            // SAFETY: The controller belongs to this UI thread.
            unsafe { controller.SetIsVisible(visible) }.map_err(io::Error::other)?;
        }
        Ok(())
    }

    fn show_message(&self, message: &str) {
        let text = wide(message);
        // SAFETY: The placeholder is a live child control and text is NUL-terminated.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowTextW(
                self.placeholder,
                text.as_ptr(),
            );
            ShowWindow(self.placeholder, SW_SHOW);
        }
    }
}

impl Drop for DsFramerateWebView {
    fn drop(&mut self) {
        if let Some(controller) = self.inner.borrow_mut().controller.take() {
            // SAFETY: Closing the controller releases its child WebView window.
            let _ = unsafe { controller.Close() };
        }
    }
}

fn navigate(webview: &ICoreWebView2, url: &str) -> io::Result<()> {
    let url = wide(url);
    // SAFETY: The URL is NUL-terminated and remains alive for the synchronous COM call.
    unsafe { webview.Navigate(PCWSTR(url.as_ptr())) }.map_err(io::Error::other)
}

#[allow(clippy::too_many_arguments)]
fn create_child(
    parent: HWND,
    instance: HINSTANCE,
    class: &str,
    text: &str,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    extra_style: u32,
) -> io::Result<HWND> {
    let class = wide(class);
    let text = wide(text);
    // SAFETY: Strings are NUL-terminated; parent and instance are live on this UI thread.
    let control = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            text.as_ptr(),
            WS_CHILD | WS_VISIBLE | extra_style,
            x,
            y,
            width,
            height,
            parent,
            null_mut::<core::ffi::c_void>() as HMENU,
            instance,
            null_mut(),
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

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}
