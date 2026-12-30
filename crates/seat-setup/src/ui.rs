use crate::hardware::{contains_ignore_ascii_case, Choice};

pub fn explain_text(
    name: &str,
    existing_users: &[String],
    knows_password: bool,
    was_user: Option<&str>,
) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        "Pick a local account, or type a new name and password to create one.".to_string()
    } else if !existing_users
        .iter()
        .any(|u| u.eq_ignore_ascii_case(trimmed))
    {
        format!(
            "There is no account called {trimmed} yet. \
             It will be created with the password you type."
        )
    } else if knows_password && was_user == Some(trimmed) {
        "Leave the password empty to keep the saved one.".to_string()
    } else {
        format!("Type the password {trimmed} signs in with.")
    }
}

pub fn find_choice_index(choices: &[Choice], chosen: &str) -> Option<usize> {
    choices.iter().position(|c| {
        if chosen.is_empty() {
            c.value.is_empty()
        } else {
            let combined = format!("{}{}", c.path, c.value);
            contains_ignore_ascii_case(&combined, chosen)
        }
    })
}

pub struct ValidationInput<'a> {
    pub screen: Option<&'a Choice>,
    pub ear: Option<&'a Choice>,
    pub mouse_id: Option<&'a str>,
    pub keyboard_id: Option<&'a str>,
    pub user: &'a str,
    pub password: &'a str,
    pub remembered: bool,
    pub duplicate_sound: bool,
}

pub fn validate_missing(input: &ValidationInput<'_>) -> Option<String> {
    if input.screen.is_none() {
        return Some("Choose the monitor.".to_string());
    }
    let Some(ear) = input.ear else {
        return Some("Choose the sound output.".to_string());
    };
    if input.mouse_id.is_none() {
        return Some("Find the mouse.".to_string());
    }
    if input.keyboard_id.is_none() {
        return Some("Find the keyboard.".to_string());
    }
    if input.user.trim().is_empty() {
        return Some("Choose the Windows account.".to_string());
    }
    if input.password.is_empty() && !input.remembered {
        return Some(
            "Type the password. Windows does not let an account without a password in.".to_string(),
        );
    }
    if !ear.value.is_empty() && input.duplicate_sound {
        return Some(format!(
            "Two sound outputs are called {}. Rename one in Settings > System > Sound.",
            ear.name
        ));
    }
    None
}

pub fn format_found_label(product_name: &str, id: &str) -> String {
    if product_name.is_empty() {
        format!("({id})")
    } else {
        format!("{product_name} ({id})")
    }
}

#[cfg(windows)]
mod win_ui {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::mem::size_of;
    use std::thread;

    use seat_win::{from_wide, to_wide};
    use serde_json::{json, Map, Value};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{
        COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateFontIndirectW, CreateSolidBrush, DeleteObject, DrawTextW, GetDC, GetSysColor,
        GetSysColorBrush, InvalidateRect, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
        CLEARTYPE_QUALITY, COLOR_BTNFACE, COLOR_GRAYTEXT, COLOR_WINDOWTEXT, DT_CALCRECT,
        DT_WORDBREAK, FONT_QUALITY, HBRUSH, HDC, HFONT, HGDIOBJ, LOGFONTW, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::SystemServices::{
        SS_CENTER, SS_CENTERIMAGE, SS_ENDELLIPSIS, SS_LEFT, SS_NOPREFIX,
    };
    use windows::Win32::UI::Controls::{
        InitCommonControlsEx, ICC_STANDARD_CLASSES, ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX,
    };
    use windows::Win32::UI::HiDpi::{
        GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
    use windows::Win32::UI::Input::{
        GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
        RAWINPUTHEADER, RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
        GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
        GetWindowTextW, IsDialogMessageW, KillTimer, LoadCursorW, LoadIconW, LoadImageW,
        PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow, SetTimer,
        SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW,
        TranslateMessage, BN_CLICKED, BS_PUSHBUTTON, CBN_DROPDOWN, CBN_EDITCHANGE, CBN_SELCHANGE,
        CBN_SELENDOK, CBS_AUTOHSCROLL, CBS_DROPDOWN, CBS_DROPDOWNLIST, CBS_HASSTRINGS,
        CB_ADDSTRING, CB_GETCURSEL, CB_RESETCONTENT, CB_SETCURSEL, ES_AUTOHSCROLL, ES_PASSWORD,
        GWLP_USERDATA, HICON, HMENU, IDC_ARROW, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTSIZE, MSG,
        NONCLIENTMETRICSW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETNONCLIENTMETRICS, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOZORDER, SW_SHOW, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CREATE,
        WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_SETFONT,
        WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPED, WS_POPUP, WS_SYSMENU, WS_TABSTOP,
        WS_VISIBLE, WS_VSCROLL,
    };

    use crate::account;
    use crate::hardware::{
        input_path, is_valid_usb_single_check_count, monitor_rect_for, product_name, sounds,
        spare_monitors, usb_id, Choice,
    };
    use crate::install::{
        current_settings, deduplicate_devices, install, installed, knows_password, setup_log_path,
    };

    use super::{
        explain_text, find_choice_index, format_found_label, validate_missing, ValidationInput,
    };

    const WM_APP_INSTALL_DONE: u32 = WM_APP + 10;
    const TIMER_FLASH: usize = 1;

    const ID_HEADER: u16 = 100;
    const ID_MONITOR: u16 = 101;
    const ID_SOUND: u16 = 102;
    const ID_MOUSE_TEXT: u16 = 103;
    const ID_FIND_MOUSE: u16 = 104;
    const ID_KEYBOARD_TEXT: u16 = 105;
    const ID_FIND_KEYBOARD: u16 = 106;
    const ID_USER: u16 = 107;
    const ID_PASSWORD: u16 = 108;
    const ID_GO: u16 = 109;
    const ID_LBL_MONITOR: u16 = 110;
    const ID_LBL_SOUND: u16 = 111;
    const ID_LBL_MOUSE: u16 = 112;
    const ID_LBL_KEYBOARD: u16 = 113;
    const ID_LBL_USER: u16 = 114;
    const ID_LBL_PASSWORD: u16 = 115;
    const ID_ABOUT: u16 = 116;
    const ID_SAID: u16 = 117;
    const ID_FLASH_LABEL: u16 = 201;

    const FIREBRICK_COLORREF: u32 = 0x0022_22B2;
    const FLASH_BG_COLORREF: u32 = 0x0028_3C18;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum FindTarget {
        Mouse,
        Keyboard,
    }

    #[derive(Clone, Copy)]
    struct SendHwnd(usize);

    #[derive(Clone, Copy)]
    struct LayoutSnapshot {
        hwnd: HWND,
        dpi: u32,
        big_font: HFONT,
        usual_font: HFONT,
        header_hwnd: HWND,
        monitor_lbl: HWND,
        monitor_hwnd: HWND,
        sound_lbl: HWND,
        sound_hwnd: HWND,
        mouse_lbl: HWND,
        mouse_hwnd: HWND,
        find_mouse_hwnd: HWND,
        keyboard_lbl: HWND,
        keyboard_hwnd: HWND,
        find_keyboard_hwnd: HWND,
        user_lbl: HWND,
        user_hwnd: HWND,
        password_lbl: HWND,
        password_hwnd: HWND,
        about_hwnd: HWND,
        said_hwnd: HWND,
        go_hwnd: HWND,
    }

    trait IntoFontField<T> {
        fn into_font_field(self) -> T;
    }

    impl<T> IntoFontField<T> for T {
        fn into_font_field(self) -> T {
            self
        }
    }

    impl IntoFontField<u8> for FONT_QUALITY {
        fn into_font_field(self) -> u8 {
            self.0
        }
    }

    struct FontSlot(HFONT);

    impl FontSlot {
        fn empty() -> Self {
            Self(HFONT::default())
        }

        fn replace(&mut self, next: HFONT) {
            if !self.0.is_invalid() && !self.0 .0.is_null() {
                // SAFETY: `self.0` was created by `CreateFontIndirectW`.
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(self.0 .0));
                }
            }
            self.0 = next;
        }
    }

    impl Drop for FontSlot {
        fn drop(&mut self) {
            self.replace(HFONT::default());
        }
    }

    struct BrushSlot(HBRUSH);

    impl Drop for BrushSlot {
        fn drop(&mut self) {
            if !self.0.is_invalid() && !self.0 .0.is_null() {
                // SAFETY: `self.0` was created by `CreateSolidBrush`.
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(self.0 .0));
                }
            }
        }
    }

    struct UiState {
        hwnd: HWND,
        hinst: HINSTANCE,
        big_font: FontSlot,
        usual_font: FontSlot,
        dpi: u32,
        owner_sid: String,
        settings: Map<String, Value>,
        monitors: Vec<Choice>,
        sounds_list: Vec<Choice>,
        users_list: Vec<String>,
        mouse_id: Option<String>,
        keyboard_id: Option<String>,
        clicked: Option<HANDLE>,
        wanted: Option<FindTarget>,
        moved: i32,
        done: bool,
        busy: bool,
        said_bad: bool,
        flash_hwnd: Option<HWND>,
        header_hwnd: HWND,
        monitor_lbl: HWND,
        monitor_hwnd: HWND,
        sound_lbl: HWND,
        sound_hwnd: HWND,
        mouse_lbl: HWND,
        mouse_hwnd: HWND,
        find_mouse_hwnd: HWND,
        keyboard_lbl: HWND,
        keyboard_hwnd: HWND,
        find_keyboard_hwnd: HWND,
        user_lbl: HWND,
        user_hwnd: HWND,
        password_lbl: HWND,
        password_hwnd: HWND,
        about_hwnd: HWND,
        said_hwnd: HWND,
        go_hwnd: HWND,
    }

    thread_local! {
        static UI: RefCell<Option<UiState>> = const { RefCell::new(None) };
    }

    fn scale_px(px: i32, dpi: u32) -> i32 {
        (px * dpi as i32 + 48) / 96
    }

    fn pt_height(pt: i32, dpi: u32) -> i32 {
        -((pt * dpi as i32 + 36) / 72)
    }

    fn create_segoe_font(pt: i32, dpi: u32) -> HFONT {
        let mut ncm = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        // SAFETY: queries system message font metrics for baseline `LOGFONTW` defaults.
        let _ = unsafe {
            SystemParametersInfoW(
                SPI_GETNONCLIENTMETRICS,
                ncm.cbSize,
                Some((&raw mut ncm).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        let mut lf: LOGFONTW = ncm.lfMessageFont;
        lf.lfHeight = pt_height(pt, dpi);
        lf.lfWidth = 0;
        lf.lfWeight = 400;
        lf.lfQuality = IntoFontField::into_font_field(CLEARTYPE_QUALITY);
        lf.lfFaceName.fill(0);
        let face_w = to_wide("Segoe UI");
        let n = face_w.len().min(lf.lfFaceName.len());
        lf.lfFaceName[..n].copy_from_slice(&face_w[..n]);
        // SAFETY: `lf` is a valid initialized `LOGFONTW`.
        unsafe { CreateFontIndirectW(&lf) }
    }

    fn load_app_icon(hinst: HINSTANCE) -> HICON {
        // SAFETY: loads embedded icon resource ID 1 (`assets/seat.ico`).
        if let Ok(handle) = unsafe {
            LoadImageW(
                hinst,
                PCWSTR(std::ptr::without_provenance::<u16>(1)),
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE,
            )
        } {
            if !handle.is_invalid() && !handle.0.is_null() {
                return HICON(handle.0);
            }
        }
        // SAFETY: falls back to default application icon.
        unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default()
    }

    fn set_text(hwnd: HWND, text: &str) {
        let w = to_wide(text);
        // SAFETY: `hwnd` is a valid window/control and `w` is NUL-terminated.
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
        }
    }

    fn get_text(hwnd: HWND) -> String {
        // SAFETY: `hwnd` is a valid window/control.
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        // SAFETY: `buf` holds `len + 1` wide characters.
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        from_wide(&buf[..(copied.max(0) as usize).min(buf.len())])
    }

    fn set_font(hwnd: HWND, font: HFONT) {
        // SAFETY: sends `WM_SETFONT` with redraw disabled until layout completes.
        unsafe {
            let _ = SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        }
    }

    fn measure_text_height(hwnd: HWND, font: HFONT, text: &str, width: i32) -> i32 {
        if text.is_empty() || width <= 0 {
            return 0;
        }
        // SAFETY: retrieves DC for `hwnd`, released before returning.
        let hdc = unsafe { GetDC(hwnd) };
        if hdc.0.is_null() {
            return 0;
        }
        // SAFETY: selects `font` temporarily for `DrawTextW(DT_CALCRECT)`.
        let prev = unsafe { SelectObject(hdc, HGDIOBJ(font.0)) };
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: 0,
        };
        let mut wide = to_wide(text);
        let cap = wide.len().saturating_sub(1);
        // SAFETY: `wide` is NUL-terminated UTF-16 and `rect` receives calculated height.
        unsafe {
            let _ = DrawTextW(hdc, &mut wide[..cap], &mut rect, DT_CALCRECT | DT_WORDBREAK);
            let _ = SelectObject(hdc, prev);
            let _ = ReleaseDC(hwnd, hdc);
        }
        rect.bottom - rect.top
    }

    fn create_ctrl(
        parent: HWND,
        hinst: HINSTANCE,
        class: PCWSTR,
        text: &str,
        style: WINDOW_STYLE,
        id: u16,
    ) -> HWND {
        let text_w = to_wide(text);
        // SAFETY: creates a child control owned by `parent`.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                PCWSTR(text_w.as_ptr()),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                100,
                24,
                parent,
                HMENU(std::ptr::without_provenance_mut(usize::from(id))),
                hinst,
                None,
            )
        }
        .unwrap_or_default()
    }

    fn move_ctrl(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
        // SAFETY: positions child control without activating or changing Z-order.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                x,
                y,
                w.max(1),
                h.max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn combo_cursel(combo: HWND) -> Option<usize> {
        // SAFETY: queries current combo box selection.
        let idx = unsafe { SendMessageW(combo, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 };
        usize::try_from(idx).ok()
    }

    fn compute_fill_combo(choices: &mut Vec<Choice>, chosen: Option<&str>) -> Option<usize> {
        if let Some(ch) = chosen {
            if let Some(idx) = find_choice_index(choices, ch) {
                Some(idx)
            } else {
                choices.insert(0, Choice::display_off(ch));
                Some(0)
            }
        } else if choices.len() == 1 {
            Some(0)
        } else {
            None
        }
    }

    fn fill_combo_ui(combo: HWND, choices: &[Choice], selected_idx: Option<usize>) {
        // SAFETY: populates combo box strings and sets initial selection.
        unsafe {
            let _ = SendMessageW(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
            for c in choices {
                let w = to_wide(&c.name);
                let _ = SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
            }
            let sel = selected_idx.map_or(-1isize, |i| i as isize);
            let _ = SendMessageW(combo, CB_SETCURSEL, WPARAM(sel as usize), LPARAM(0));
        }
    }

    impl UiState {
        fn was(&self, key: &str) -> Option<String> {
            self.settings
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
        }

        fn layout_snapshot(&self) -> LayoutSnapshot {
            LayoutSnapshot {
                hwnd: self.hwnd,
                dpi: self.dpi,
                big_font: self.big_font.0,
                usual_font: self.usual_font.0,
                header_hwnd: self.header_hwnd,
                monitor_lbl: self.monitor_lbl,
                monitor_hwnd: self.monitor_hwnd,
                sound_lbl: self.sound_lbl,
                sound_hwnd: self.sound_hwnd,
                mouse_lbl: self.mouse_lbl,
                mouse_hwnd: self.mouse_hwnd,
                find_mouse_hwnd: self.find_mouse_hwnd,
                keyboard_lbl: self.keyboard_lbl,
                keyboard_hwnd: self.keyboard_hwnd,
                find_keyboard_hwnd: self.find_keyboard_hwnd,
                user_lbl: self.user_lbl,
                user_hwnd: self.user_hwnd,
                password_lbl: self.password_lbl,
                password_hwnd: self.password_hwnd,
                about_hwnd: self.about_hwnd,
                said_hwnd: self.said_hwnd,
                go_hwnd: self.go_hwnd,
            }
        }

        fn font_targets(&self) -> [HWND; 17] {
            [
                self.monitor_lbl,
                self.monitor_hwnd,
                self.sound_lbl,
                self.sound_hwnd,
                self.mouse_lbl,
                self.mouse_hwnd,
                self.find_mouse_hwnd,
                self.keyboard_lbl,
                self.keyboard_hwnd,
                self.find_keyboard_hwnd,
                self.user_lbl,
                self.user_hwnd,
                self.password_lbl,
                self.password_hwnd,
                self.about_hwnd,
                self.said_hwnd,
                self.go_hwnd,
            ]
        }

        fn enabled_controls(&self) -> [HWND; 7] {
            [
                self.monitor_hwnd,
                self.sound_hwnd,
                self.find_mouse_hwnd,
                self.find_keyboard_hwnd,
                self.user_hwnd,
                self.password_hwnd,
                self.go_hwnd,
            ]
        }
    }

    fn apply_fonts_for_dpi(dpi: u32) {
        let new_big = create_segoe_font(15, dpi);
        let new_usual = create_segoe_font(10, dpi);
        let swapped = UI.with(|cell| {
            let mut guard = cell.borrow_mut();
            let st = guard.as_mut()?;
            st.dpi = dpi;
            let old_big = std::mem::replace(&mut st.big_font, FontSlot(new_big));
            let old_usual = std::mem::replace(&mut st.usual_font, FontSlot(new_usual));
            Some((old_big, old_usual, st.header_hwnd, st.font_targets()))
        });
        if let Some((_old_big, _old_usual, header, targets)) = swapped {
            set_font(header, new_big);
            for h in targets {
                set_font(h, new_usual);
            }
        } else {
            drop(FontSlot(new_big));
            drop(FontSlot(new_usual));
        }
    }

    fn relayout_window(layout: LayoutSnapshot, center: bool) {
        let dpi = layout.dpi;
        let pad_x = scale_px(20, dpi);
        let pad_y = scale_px(16, dpi);
        let lbl_w = scale_px(140, dpi);
        let ctrl_w = scale_px(400, dpi);
        let btn_w = scale_px(74, dpi);
        let gap = scale_px(10, dpi);
        let row_h = scale_px(28, dpi);
        let drop_h = scale_px(240, dpi);
        let row_gap = scale_px(8, dpi);
        let total_w = lbl_w + gap + ctrl_w;

        let mut y = pad_y;
        let header_text = get_text(layout.header_hwnd);
        let header_h = measure_text_height(layout.hwnd, layout.big_font, &header_text, total_w)
            .max(scale_px(28, dpi));
        move_ctrl(layout.header_hwnd, pad_x, y, total_w, header_h);
        y += header_h + scale_px(12, dpi);

        let ctrl_x = pad_x + lbl_w + gap;
        let find_w = btn_w;
        let dev_w = ctrl_w - find_w - gap;

        // Monitor
        move_ctrl(
            layout.monitor_lbl,
            pad_x,
            y + scale_px(3, dpi),
            lbl_w,
            row_h,
        );
        move_ctrl(layout.monitor_hwnd, ctrl_x, y, ctrl_w, drop_h);
        y += row_h + row_gap;

        // Sound
        move_ctrl(layout.sound_lbl, pad_x, y + scale_px(3, dpi), lbl_w, row_h);
        move_ctrl(layout.sound_hwnd, ctrl_x, y, ctrl_w, drop_h);
        y += row_h + row_gap;

        // Mouse
        move_ctrl(layout.mouse_lbl, pad_x, y + scale_px(3, dpi), lbl_w, row_h);
        move_ctrl(layout.mouse_hwnd, ctrl_x, y, dev_w, row_h);
        move_ctrl(
            layout.find_mouse_hwnd,
            ctrl_x + dev_w + gap,
            y,
            find_w,
            row_h,
        );
        y += row_h + row_gap;

        // Keyboard
        move_ctrl(
            layout.keyboard_lbl,
            pad_x,
            y + scale_px(3, dpi),
            lbl_w,
            row_h,
        );
        move_ctrl(layout.keyboard_hwnd, ctrl_x, y, dev_w, row_h);
        move_ctrl(
            layout.find_keyboard_hwnd,
            ctrl_x + dev_w + gap,
            y,
            find_w,
            row_h,
        );
        y += row_h + row_gap;

        // Windows account
        move_ctrl(layout.user_lbl, pad_x, y + scale_px(3, dpi), lbl_w, row_h);
        move_ctrl(layout.user_hwnd, ctrl_x, y, ctrl_w, drop_h);
        y += row_h + row_gap;

        // Password
        move_ctrl(
            layout.password_lbl,
            pad_x,
            y + scale_px(3, dpi),
            lbl_w,
            row_h,
        );
        move_ctrl(layout.password_hwnd, ctrl_x, y, ctrl_w, row_h);
        y += row_h + scale_px(6, dpi);

        // About
        let about_text = get_text(layout.about_hwnd);
        let about_h = measure_text_height(layout.hwnd, layout.usual_font, &about_text, total_w)
            .max(scale_px(20, dpi));
        move_ctrl(layout.about_hwnd, pad_x, y, total_w, about_h);
        y += about_h + scale_px(8, dpi);

        // Said (status / error)
        let said_text = get_text(layout.said_hwnd);
        let said_h = if said_text.is_empty() {
            scale_px(20, dpi)
        } else {
            measure_text_height(layout.hwnd, layout.usual_font, &said_text, total_w)
                .max(scale_px(20, dpi))
        };
        move_ctrl(layout.said_hwnd, pad_x, y, total_w, said_h);
        y += said_h + scale_px(10, dpi);

        // Go button
        let go_w = scale_px(96, dpi);
        let go_h = scale_px(30, dpi);
        move_ctrl(layout.go_hwnd, pad_x + total_w - go_w, y, go_w, go_h);
        y += go_h + pad_y;

        let client_w = pad_x * 2 + total_w;
        let client_h = y;

        let mut win_rect = RECT::default();
        let mut cli_rect = RECT::default();
        // SAFETY: queries current window/client rects to preserve non-client border delta.
        unsafe {
            let _ = GetWindowRect(layout.hwnd, &mut win_rect);
            let _ = GetClientRect(layout.hwnd, &mut cli_rect);
        }
        let frame_w = (win_rect.right - win_rect.left) - (cli_rect.right - cli_rect.left);
        let frame_h = (win_rect.bottom - win_rect.top) - (cli_rect.bottom - cli_rect.top);
        let full_w = client_w + frame_w.max(0);
        let full_h = client_h + frame_h.max(0);

        if center {
            // SAFETY: centers window on primary screen.
            let (sw, sh) =
                unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
            let x = ((sw - full_w) / 2).max(0);
            let y_pos = ((sh - full_h) / 2).max(0);
            // SAFETY: resizes and centers window.
            unsafe {
                let _ = SetWindowPos(
                    layout.hwnd,
                    None,
                    x,
                    y_pos,
                    full_w,
                    full_h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        } else {
            // SAFETY: resizes window keeping current position.
            unsafe {
                let _ = SetWindowPos(
                    layout.hwnd,
                    None,
                    0,
                    0,
                    full_w,
                    full_h,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn apply_say(text: &str, bad: bool) {
        let info = UI.with(|cell| {
            let mut guard = cell.borrow_mut();
            let st = guard.as_mut()?;
            st.said_bad = bad;
            Some((st.said_hwnd, st.layout_snapshot()))
        });
        let Some((said_hwnd, layout)) = info else {
            return;
        };
        set_text(said_hwnd, text);
        relayout_window(layout, false);
        // SAFETY: invalidates status label so `WM_CTLCOLORSTATIC` applies new color.
        unsafe {
            let _ = InvalidateRect(said_hwnd, None, true);
        }
    }

    fn apply_explain() {
        let info = UI.with(|cell| {
            let guard = cell.borrow();
            let st = guard.as_ref()?;
            Some((
                st.user_hwnd,
                st.about_hwnd,
                st.users_list.clone(),
                st.was("user"),
                st.layout_snapshot(),
            ))
        });
        let Some((user_hwnd, about_hwnd, users_list, was_user, layout)) = info else {
            return;
        };
        let name = get_text(user_hwnd);
        let msg = explain_text(&name, &users_list, knows_password(), was_user.as_deref());
        set_text(about_hwnd, &msg);
        relayout_window(layout, false);
    }

    fn set_controls_enabled(controls: [HWND; 7], enabled: bool) {
        for h in controls {
            // SAFETY: enables/disables child controls during background install.
            unsafe {
                let _ = EnableWindow(h, enabled);
            }
        }
    }

    fn refresh_monitors_ui(chosen: Option<&str>) {
        let monitor_hwnd = UI.with(|cell| cell.borrow().as_ref().map(|st| st.monitor_hwnd));
        let Some(monitor_hwnd) = monitor_hwnd else {
            return;
        };
        let target = if let Some(ch) = chosen {
            Some(ch.to_string())
        } else {
            let idx = combo_cursel(monitor_hwnd);
            UI.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .and_then(|st| idx.and_then(|i| st.monitors.get(i).map(|c| c.value.clone())))
            })
        };
        let mut next = spare_monitors();
        let sel = compute_fill_combo(&mut next, target.as_deref());
        let stored = UI.with(|cell| {
            if let Some(st) = cell.borrow_mut().as_mut() {
                st.monitors = next.clone();
                true
            } else {
                false
            }
        });
        if stored {
            fill_combo_ui(monitor_hwnd, &next, sel);
        }
    }

    fn refresh_sounds_ui(chosen: Option<&str>) {
        let sound_hwnd = UI.with(|cell| cell.borrow().as_ref().map(|st| st.sound_hwnd));
        let Some(sound_hwnd) = sound_hwnd else {
            return;
        };
        let target = if let Some(ch) = chosen {
            Some(ch.to_string())
        } else {
            let idx = combo_cursel(sound_hwnd);
            UI.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .and_then(|st| idx.and_then(|i| st.sounds_list.get(i).map(|c| c.value.clone())))
            })
        };
        let mut next = sounds();
        let sel = compute_fill_combo(&mut next, target.as_deref());
        let stored = UI.with(|cell| {
            if let Some(st) = cell.borrow_mut().as_mut() {
                st.sounds_list = next.clone();
                true
            } else {
                false
            }
        });
        if stored {
            fill_combo_ui(sound_hwnd, &next, sel);
        }
    }

    fn start_find_ui(target: FindTarget) {
        let info = UI.with(|cell| {
            let mut guard = cell.borrow_mut();
            let st = guard.as_mut()?;
            st.wanted = Some(target);
            st.moved = 0;
            let (label_hwnd, prompt) = match target {
                FindTarget::Mouse => {
                    st.mouse_id = None;
                    (
                        st.mouse_hwnd,
                        "Now move the mouse of the second person, not the one you are holding.",
                    )
                }
                FindTarget::Keyboard => {
                    st.keyboard_id = None;
                    (
                        st.keyboard_hwnd,
                        "Now press any key on the keyboard of the second person.",
                    )
                }
            };
            Some((st.hwnd, label_hwnd, prompt))
        });
        let Some((hwnd, label_hwnd, prompt)) = info else {
            return;
        };
        set_text(label_hwnd, "waiting…");
        apply_say(prompt, false);
        // SAFETY: moves keyboard focus off the Find button onto the main window.
        unsafe {
            let _ = SetFocus(hwnd);
        }
    }

    fn handle_raw_input_ui(lparam: LPARAM) {
        let mut raw = RAWINPUT::default();
        let mut size = size_of::<RAWINPUT>() as u32;
        let header_size = size_of::<RAWINPUTHEADER>() as u32;
        // SAFETY: `lparam` carries a valid `HRAWINPUT` from `WM_INPUT`.
        let got = unsafe {
            GetRawInputData(
                HRAWINPUT(lparam.0 as *mut c_void),
                RID_INPUT,
                Some((&raw mut raw).cast()),
                &mut size,
                header_size,
            )
        };
        if got == u32::MAX || got <= header_size {
            return;
        }
        let device = raw.header.hDevice;
        if device.0.is_null() {
            return;
        }

        let mouse_event = if raw.header.dwType == RIM_TYPEMOUSE.0 {
            // SAFETY: `dwType == RIM_TYPEMOUSE` selects `raw.data.mouse`.
            let mouse = unsafe { raw.data.mouse };
            // SAFETY: `usButtonFlags` is a valid `u16` in `RAWMOUSE_0_0`.
            let btn_flags = unsafe { mouse.Anonymous.Anonymous.usButtonFlags };
            Some((btn_flags, mouse.lLastX, mouse.lLastY))
        } else if raw.header.dwType == RIM_TYPEKEYBOARD.0 {
            None
        } else {
            return;
        };

        let matched = UI.with(|cell| {
            let mut guard = cell.borrow_mut();
            let st = guard.as_mut()?;
            if let Some((btn_flags, dx, dy)) = mouse_event {
                if (btn_flags & 1) != 0 && st.wanted != Some(FindTarget::Mouse) {
                    st.clicked = Some(device);
                }
                if st.wanted != Some(FindTarget::Mouse) || st.clicked == Some(device) {
                    return None;
                }
                st.moved = st.moved.saturating_add(dx.abs()).saturating_add(dy.abs());
                if st.moved < 40 {
                    return None;
                }
            } else if st.wanted != Some(FindTarget::Keyboard) {
                return None;
            }

            let target = st.wanted.take()?;
            let label_hwnd = match target {
                FindTarget::Mouse => st.mouse_hwnd,
                FindTarget::Keyboard => st.keyboard_hwnd,
            };
            Some((target, label_hwnd, st.clicked))
        });
        let Some((target, label_hwnd, clicked)) = matched else {
            return;
        };

        set_text(label_hwnd, "press Find");

        let path = input_path(device);
        let id = usb_id(&path);
        let name = product_name(&path);
        let count = id.as_deref().map_or(0, is_valid_usb_single_check_count);
        let clicked_id = clicked.and_then(|c| usb_id(&input_path(c)));

        if let Some(ref dev_id) = id {
            if count != 1 {
                apply_say(
                    &format!(
                        "Windows sees {count} devices of this model ({dev_id}) \
                         and cannot tell them apart. The second seat needs a different model."
                    ),
                    true,
                );
            } else if clicked_id.as_deref() == Some(dev_id.as_str()) {
                apply_say(
                    "This device shares a USB receiver with your own mouse, \
                     and the second seat takes the whole receiver.",
                    true,
                );
            } else {
                set_text(label_hwnd, &format_found_label(&name, dev_id));
                apply_say("", false);
                UI.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        match target {
                            FindTarget::Mouse => st.mouse_id = Some(dev_id.clone()),
                            FindTarget::Keyboard => st.keyboard_id = Some(dev_id.clone()),
                        }
                    }
                });
            }
        } else {
            let what_name = if name.is_empty() {
                "This device"
            } else {
                &name
            };
            apply_say(
                &format!(
                    "{what_name} is not connected through USB. \
                     Bluetooth does not work, a cable or a USB receiver does."
                ),
                true,
            );
        }
    }

    fn flash_monitor_ui() {
        let info = UI.with(|cell| {
            let mut guard = cell.borrow_mut();
            let st = guard.as_mut()?;
            let old_flash = st.flash_hwnd.take();
            Some((old_flash, st.hwnd, st.hinst, st.dpi, st.monitor_hwnd))
        });
        let Some((old_flash, owner_hwnd, hinst, dpi, monitor_hwnd)) = info else {
            return;
        };

        let mon_idx = combo_cursel(monitor_hwnd);
        let choice = UI.with(|cell| {
            cell.borrow()
                .as_ref()
                .and_then(|st| mon_idx.and_then(|i| st.monitors.get(i).cloned()))
        });
        if let Some(choice) = choice {
            if let Some(rect) = monitor_rect_for(&choice) {
                let w = (rect.right - rect.left).max(1);
                let h = (rect.bottom - rect.top).max(1);

                let title_w = to_wide("Second seat");
                let class_w = to_wide("SeatFlashWindow");
                // SAFETY: creates a borderless topmost popup over the selected monitor.
                if let Ok(flash) = unsafe {
                    CreateWindowExW(
                        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                        PCWSTR(class_w.as_ptr()),
                        PCWSTR(title_w.as_ptr()),
                        WS_POPUP | WS_VISIBLE,
                        rect.left,
                        rect.top,
                        w,
                        h,
                        owner_hwnd,
                        None,
                        hinst,
                        None,
                    )
                } {
                    let font = create_segoe_font(60, dpi);
                    // SAFETY: stores font handle on the flash window so it can paint and clean up.
                    unsafe {
                        SetWindowLongPtrW(flash, GWLP_USERDATA, font.0 as isize);
                    }

                    let label_w = to_wide("Second seat");
                    let lbl = unsafe {
                        CreateWindowExW(
                            WINDOW_EX_STYLE::default(),
                            w!("STATIC"),
                            PCWSTR(label_w.as_ptr()),
                            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_CENTER.0 | SS_CENTERIMAGE.0),
                            0,
                            0,
                            w,
                            h,
                            flash,
                            HMENU(std::ptr::without_provenance_mut(usize::from(
                                ID_FLASH_LABEL,
                            ))),
                            hinst,
                            None,
                        )
                    };
                    if let Ok(lbl_hwnd) = lbl {
                        set_font(lbl_hwnd, font);
                    }

                    // SAFETY: shows flash popup without activating it, sets 1500ms timer,
                    // and refocuses main window.
                    unsafe {
                        let _ = ShowWindow(flash, SW_SHOWNOACTIVATE);
                        let _ = SetTimer(flash, TIMER_FLASH, 1500, None);
                        let _ = SetForegroundWindow(owner_hwnd);
                    }
                    let superseded = UI.with(|cell| {
                        cell.borrow_mut()
                            .as_mut()
                            .and_then(|st| st.flash_hwnd.replace(flash))
                    });
                    if let Some(prev) = superseded {
                        // SAFETY: destroys superseded flash popup outside `UI` borrow.
                        unsafe {
                            let _ = DestroyWindow(prev);
                        }
                    }
                }
            }
        }

        if let Some(old) = old_flash {
            // SAFETY: destroys previous flash popup outside `UI` borrow.
            unsafe {
                let _ = DestroyWindow(old);
            }
        }
    }

    fn begin_install_ui() {
        let state = UI.with(|cell| {
            let guard = cell.borrow();
            let st = guard.as_ref()?;
            if st.busy {
                return Some(Err(None));
            }
            if st.done {
                return Some(Err(Some(st.hwnd)));
            }
            Some(Ok((
                st.monitor_hwnd,
                st.sound_hwnd,
                st.user_hwnd,
                st.password_hwnd,
                st.mouse_id.clone(),
                st.keyboard_id.clone(),
                st.was("user"),
            )))
        });
        let (monitor_hwnd, sound_hwnd, user_hwnd, password_hwnd, mouse_id, keyboard_id, was_user) =
            match state {
                Some(Ok(vals)) => vals,
                Some(Err(Some(hwnd))) => {
                    // SAFETY: destroys window outside `UI` borrow when install is already done.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return;
                }
                Some(Err(None)) | None => return,
            };

        let mon_idx = combo_cursel(monitor_hwnd);
        let sound_idx = combo_cursel(sound_hwnd);
        let (screen, ear) = UI.with(|cell| {
            let guard = cell.borrow();
            let Some(st) = guard.as_ref() else {
                return (None, None);
            };
            (
                mon_idx.and_then(|i| st.monitors.get(i).cloned()),
                sound_idx.and_then(|i| st.sounds_list.get(i).cloned()),
            )
        });

        let user_text = get_text(user_hwnd);
        let pass_text = get_text(password_hwnd);
        let remembered = knows_password() && was_user.as_deref() == Some(user_text.trim());
        let duplicate_sound = ear.as_ref().is_some_and(|e| {
            !e.value.is_empty() && sounds().iter().filter(|s| s.name.contains(&e.name)).count() > 1
        });

        if let Some(err) = validate_missing(&ValidationInput {
            screen: screen.as_ref(),
            ear: ear.as_ref(),
            mouse_id: mouse_id.as_deref(),
            keyboard_id: keyboard_id.as_deref(),
            user: &user_text,
            password: &pass_text,
            remembered,
            duplicate_sound,
        }) {
            apply_say(&err, true);
            return;
        }

        let (Some(screen), Some(ear), Some(mouse_id), Some(keyboard_id)) =
            (screen, ear, mouse_id, keyboard_id)
        else {
            return;
        };

        let launch = UI.with(|cell| {
            let mut guard = cell.borrow_mut();
            let st = guard.as_mut()?;
            if st.busy || st.done {
                return None;
            }
            if st.was("monitor").as_deref() != Some(screen.value.as_str()) {
                st.settings.insert(
                    "size".to_string(),
                    Value::String(format!("{}x{}", screen.width, screen.height)),
                );
                st.settings.insert("scale".to_string(), json!(screen.scale));
            }
            st.settings
                .insert("monitor".to_string(), Value::String(screen.value));
            st.settings
                .insert("sound".to_string(), Value::String(ear.value));
            st.settings.insert(
                "user".to_string(),
                Value::String(user_text.trim().to_string()),
            );
            let devs = deduplicate_devices(&mouse_id, &keyboard_id);
            st.settings.insert("devices".to_string(), json!(devs));

            let settings_clone = st.settings.clone();
            let target = SendHwnd(st.hwnd.0 as usize);
            st.busy = true;
            Some((settings_clone, target, st.enabled_controls()))
        });
        let Some((settings_clone, target, controls)) = launch else {
            return;
        };

        set_controls_enabled(controls, false);
        apply_say("Installing…", false);

        thread::spawn(move || {
            let res = install(Some(&settings_clone), &pass_text);
            let boxed = Box::into_raw(Box::new(res));
            let target_hwnd = HWND(std::ptr::without_provenance_mut(target.0));
            // SAFETY: `target_hwnd` is the live setup window; `boxed` is reclaimed on receipt.
            unsafe {
                let _ = PostMessageW(
                    target_hwnd,
                    WM_APP_INSTALL_DONE,
                    WPARAM(0),
                    LPARAM(boxed as isize),
                );
            }
        });
    }

    fn finish_install_ui(res: Result<(), String>) {
        let info = UI.with(|cell| {
            let mut guard = cell.borrow_mut();
            let st = guard.as_mut()?;
            st.busy = false;
            if res.is_ok() {
                st.done = true;
            }
            Some((st.enabled_controls(), st.go_hwnd))
        });
        let Some((controls, go_hwnd)) = info else {
            return;
        };
        set_controls_enabled(controls, true);
        match res {
            Ok(()) => {
                set_text(go_hwnd, "Close");
                apply_say(
                    "Done. The icon with two monitors next to the clock \
                     (look under ^ too) opens and closes the second seat.",
                    false,
                );
            }
            Err(msg) => {
                if let Ok(mut f) = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(setup_log_path())
                {
                    let _ = write!(f, "FAILED {msg}");
                }
                apply_say(&msg, true);
            }
        }
    }

    unsafe extern "system" fn flash_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CTLCOLORSTATIC => {
                let hdc = HDC(wparam.0 as *mut c_void);
                // SAFETY: draws white centered text over dark green background.
                unsafe {
                    SetBkMode(hdc, TRANSPARENT);
                    SetTextColor(hdc, COLORREF(0x00FF_FFFF));
                }
                thread_local! {
                    static FLASH_BRUSH: BrushSlot = BrushSlot(
                        // SAFETY: creates solid brush for `FLASH_BG_COLORREF`.
                        unsafe { CreateSolidBrush(COLORREF(FLASH_BG_COLORREF)) }
                    );
                }
                FLASH_BRUSH.with(|b| LRESULT(b.0 .0 as isize))
            }
            WM_TIMER => {
                if wparam.0 == TIMER_FLASH {
                    // SAFETY: stops timer and closes the flash window.
                    unsafe {
                        let _ = KillTimer(hwnd, TIMER_FLASH);
                        let _ = DestroyWindow(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                // SAFETY: frees the 60pt `HFONT` stored in `GWLP_USERDATA`.
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
                if ptr != 0 {
                    // SAFETY: `ptr` is an owned `HFONT` stored by `flash_monitor`.
                    unsafe {
                        let _ = DeleteObject(HGDIOBJ(ptr as *mut c_void));
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    }
                }
                UI.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            if st.flash_hwnd == Some(hwnd) {
                                st.flash_hwnd = None;
                            }
                        }
                    }
                });
                LRESULT(0)
            }
            _ => {
                // SAFETY: forwards unhandled messages to `DefWindowProcW`.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CREATE => {
                // SAFETY: queries window DPI and registers background raw input for mouse+keyboard.
                let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                let rid = [
                    RAWINPUTDEVICE {
                        usUsagePage: 1,
                        usUsage: 2,
                        dwFlags: RIDEV_INPUTSINK,
                        hwndTarget: hwnd,
                    },
                    RAWINPUTDEVICE {
                        usUsagePage: 1,
                        usUsage: 6,
                        dwFlags: RIDEV_INPUTSINK,
                        hwndTarget: hwnd,
                    },
                ];
                // SAFETY: registers raw input devices for `hwnd`.
                unsafe {
                    let _ = RegisterRawInputDevices(&rid, size_of::<RAWINPUTDEVICE>() as u32);
                }

                let init = UI.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let st = guard.as_mut()?;
                    st.hwnd = hwnd;
                    let devices: Vec<String> = st
                        .settings
                        .get("devices")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    Some((
                        st.hinst,
                        st.owner_sid.clone(),
                        st.was("monitor"),
                        st.was("sound"),
                        st.was("user"),
                        devices,
                    ))
                });
                let Some((hinst, owner_sid, was_mon, was_sound, was_user, devices)) = init else {
                    return LRESULT(0);
                };

                let ss = WINDOW_STYLE(SS_LEFT.0 | SS_NOPREFIX.0);
                let ss_dev =
                    WINDOW_STYLE(SS_LEFT.0 | SS_CENTERIMAGE.0 | SS_ENDELLIPSIS.0 | SS_NOPREFIX.0);
                let cb_list = WS_TABSTOP
                    | WS_VSCROLL
                    | WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_HASSTRINGS) as u32);
                let cb_edit = WS_TABSTOP
                    | WS_VSCROLL
                    | WINDOW_STYLE((CBS_DROPDOWN | CBS_AUTOHSCROLL | CBS_HASSTRINGS) as u32);
                let ed_pass =
                    WS_BORDER | WS_TABSTOP | WINDOW_STYLE((ES_PASSWORD | ES_AUTOHSCROLL) as u32);
                let btn = WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32);

                let header_hwnd = create_ctrl(
                    hwnd,
                    hinst,
                    w!("STATIC"),
                    "What belongs to the second person?",
                    ss,
                    ID_HEADER,
                );
                let monitor_lbl =
                    create_ctrl(hwnd, hinst, w!("STATIC"), "Monitor", ss, ID_LBL_MONITOR);
                let monitor_hwnd =
                    create_ctrl(hwnd, hinst, w!("COMBOBOX"), "", cb_list, ID_MONITOR);
                let sound_lbl = create_ctrl(hwnd, hinst, w!("STATIC"), "Sound", ss, ID_LBL_SOUND);
                let sound_hwnd = create_ctrl(hwnd, hinst, w!("COMBOBOX"), "", cb_list, ID_SOUND);
                let mouse_lbl = create_ctrl(hwnd, hinst, w!("STATIC"), "Mouse", ss, ID_LBL_MOUSE);
                let mouse_hwnd = create_ctrl(
                    hwnd,
                    hinst,
                    w!("STATIC"),
                    "press Find",
                    ss_dev,
                    ID_MOUSE_TEXT,
                );
                let find_mouse_hwnd =
                    create_ctrl(hwnd, hinst, w!("BUTTON"), "Find", btn, ID_FIND_MOUSE);
                let keyboard_lbl =
                    create_ctrl(hwnd, hinst, w!("STATIC"), "Keyboard", ss, ID_LBL_KEYBOARD);
                let keyboard_hwnd = create_ctrl(
                    hwnd,
                    hinst,
                    w!("STATIC"),
                    "press Find",
                    ss_dev,
                    ID_KEYBOARD_TEXT,
                );
                let find_keyboard_hwnd =
                    create_ctrl(hwnd, hinst, w!("BUTTON"), "Find", btn, ID_FIND_KEYBOARD);
                let user_lbl = create_ctrl(
                    hwnd,
                    hinst,
                    w!("STATIC"),
                    "Windows account",
                    ss,
                    ID_LBL_USER,
                );
                let user_hwnd = create_ctrl(hwnd, hinst, w!("COMBOBOX"), "", cb_edit, ID_USER);
                let password_lbl =
                    create_ctrl(hwnd, hinst, w!("STATIC"), "Password", ss, ID_LBL_PASSWORD);
                let password_hwnd = create_ctrl(hwnd, hinst, w!("EDIT"), "", ed_pass, ID_PASSWORD);
                let about_hwnd = create_ctrl(hwnd, hinst, w!("STATIC"), "", ss, ID_ABOUT);
                let said_hwnd = create_ctrl(hwnd, hinst, w!("STATIC"), "", ss, ID_SAID);
                let go_text = if installed() { "Update" } else { "Install" };
                let go_hwnd = create_ctrl(hwnd, hinst, w!("BUTTON"), go_text, btn, ID_GO);

                let device_pair = if devices.is_empty() {
                    None
                } else {
                    Some((devices[0].clone(), devices[devices.len() - 1].clone()))
                };
                UI.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.header_hwnd = header_hwnd;
                        st.monitor_lbl = monitor_lbl;
                        st.monitor_hwnd = monitor_hwnd;
                        st.sound_lbl = sound_lbl;
                        st.sound_hwnd = sound_hwnd;
                        st.mouse_lbl = mouse_lbl;
                        st.mouse_hwnd = mouse_hwnd;
                        st.find_mouse_hwnd = find_mouse_hwnd;
                        st.keyboard_lbl = keyboard_lbl;
                        st.keyboard_hwnd = keyboard_hwnd;
                        st.find_keyboard_hwnd = find_keyboard_hwnd;
                        st.user_lbl = user_lbl;
                        st.user_hwnd = user_hwnd;
                        st.password_lbl = password_lbl;
                        st.password_hwnd = password_hwnd;
                        st.about_hwnd = about_hwnd;
                        st.said_hwnd = said_hwnd;
                        st.go_hwnd = go_hwnd;
                        if let Some((ref first, ref last)) = device_pair {
                            st.mouse_id = Some(first.clone());
                            st.keyboard_id = Some(last.clone());
                        }
                    }
                });

                apply_fonts_for_dpi(dpi);
                refresh_monitors_ui(was_mon.as_deref());
                refresh_sounds_ui(was_sound.as_deref());

                let users_list = account::others(&owner_sid);
                UI.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.users_list = users_list.clone();
                    }
                });
                for u in &users_list {
                    let uw = to_wide(u);
                    // SAFETY: adds existing local username to user combo box.
                    unsafe {
                        let _ = SendMessageW(
                            user_hwnd,
                            CB_ADDSTRING,
                            WPARAM(0),
                            LPARAM(uw.as_ptr() as isize),
                        );
                    }
                }
                if let Some(was_u) = was_user {
                    set_text(user_hwnd, &was_u);
                } else if users_list.len() == 1 {
                    // SAFETY: selects the sole non-owner account if none configured yet.
                    unsafe {
                        let _ = SendMessageW(user_hwnd, CB_SETCURSEL, WPARAM(0), LPARAM(0));
                    }
                }

                if let Some((first, last)) = device_pair {
                    set_text(mouse_hwnd, &first);
                    set_text(keyboard_hwnd, &last);
                }

                let no_monitors = UI.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(st) = guard.as_mut() else {
                        return false;
                    };
                    if st.monitors.is_empty() {
                        st.said_bad = true;
                        true
                    } else {
                        false
                    }
                });
                if no_monitors {
                    set_text(
                        said_hwnd,
                        "No second monitor found. Plug it in and switch it on.",
                    );
                }

                apply_explain();
                if let Some(layout) =
                    UI.with(|cell| cell.borrow().as_ref().map(UiState::layout_snapshot))
                {
                    relayout_window(layout, true);
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let new_dpi = ((wparam.0 & 0xffff) as u32).max(96);
                apply_fonts_for_dpi(new_dpi);
                if let Some(layout) =
                    UI.with(|cell| cell.borrow().as_ref().map(UiState::layout_snapshot))
                {
                    relayout_window(layout, false);
                }
                LRESULT(0)
            }
            WM_INPUT => {
                handle_raw_input_ui(lparam);
                // SAFETY: forwards WM_INPUT to `DefWindowProcW`, required for foreground
                // `RIM_INPUT` cleanup.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xffff) as u16;
                let code = ((wparam.0 >> 16) & 0xffff) as u32;
                match (id, code) {
                    (ID_MONITOR, c) if c == CBN_DROPDOWN => refresh_monitors_ui(None),
                    (ID_SOUND, c) if c == CBN_DROPDOWN => refresh_sounds_ui(None),
                    (ID_MONITOR, c) if c == CBN_SELENDOK => flash_monitor_ui(),
                    (ID_USER, c) if c == CBN_EDITCHANGE || c == CBN_SELCHANGE => {
                        if c == CBN_SELCHANGE {
                            if let Some(user_hwnd) =
                                UI.with(|cell| cell.borrow().as_ref().map(|st| st.user_hwnd))
                            {
                                let idx = combo_cursel(user_hwnd);
                                let selected = UI.with(|cell| {
                                    cell.borrow().as_ref().and_then(|st| {
                                        idx.and_then(|i| st.users_list.get(i).cloned())
                                    })
                                });
                                if let Some(u) = selected {
                                    set_text(user_hwnd, &u);
                                }
                            }
                        }
                        apply_explain();
                    }
                    (ID_FIND_MOUSE, c) if c == BN_CLICKED => start_find_ui(FindTarget::Mouse),
                    (ID_FIND_KEYBOARD, c) if c == BN_CLICKED => {
                        start_find_ui(FindTarget::Keyboard);
                    }
                    (ID_GO, c) if c == BN_CLICKED => begin_install_ui(),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CTLCOLORSTATIC => {
                let ctrl = HWND(lparam.0 as *mut c_void);
                let hdc = HDC(wparam.0 as *mut c_void);
                // SAFETY: sets transparent background and appropriate static label text color.
                unsafe {
                    SetBkMode(hdc, TRANSPARENT);
                }
                let color = UI.with(|cell| {
                    let guard = cell.borrow();
                    let st = guard.as_ref()?;
                    let value = if ctrl == st.about_hwnd {
                        Ok(COLOR_GRAYTEXT)
                    } else if ctrl == st.said_hwnd && st.said_bad {
                        Err(FIREBRICK_COLORREF)
                    } else {
                        Ok(COLOR_WINDOWTEXT)
                    };
                    Some(value)
                });
                if let Some(c) = color {
                    let colorref = match c {
                        Ok(sys_color) => {
                            // SAFETY: queries standard system text color.
                            unsafe { GetSysColor(sys_color) }
                        }
                        Err(rgb) => rgb,
                    };
                    // SAFETY: sets text color on `hdc`.
                    unsafe {
                        SetTextColor(hdc, COLORREF(colorref));
                    }
                }
                // SAFETY: returns system dialog background brush.
                LRESULT(unsafe { GetSysColorBrush(COLOR_BTNFACE) }.0 as isize)
            }
            WM_APP_INSTALL_DONE => {
                let ptr = lparam.0 as *mut Result<(), String>;
                if !ptr.is_null() {
                    // SAFETY: `ptr` was allocated via `Box::into_raw` in `begin_install_ui`.
                    let res = unsafe { *Box::from_raw(ptr) };
                    finish_install_ui(res);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let busy = UI.with(|cell| cell.borrow().as_ref().is_some_and(|st| st.busy));
                if !busy {
                    // SAFETY: destroys window when not mid-install.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                let flash = UI.with(|cell| {
                    cell.borrow_mut()
                        .take()
                        .and_then(|mut st| st.flash_hwnd.take())
                });
                if let Some(flash_hwnd) = flash {
                    // SAFETY: destroys any open flash popup outside `UI.borrow_mut()`.
                    unsafe {
                        let _ = DestroyWindow(flash_hwnd);
                    }
                }
                // SAFETY: exits message loop.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => {
                // SAFETY: forwards unhandled messages to default window procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
    }

    pub fn run() -> Result<(), String> {
        // SAFETY: enables Per-Monitor DPI v2 awareness before creating any windows.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_WIN95_CLASSES,
        };
        // SAFETY: initializes Common Controls v6 classes.
        unsafe {
            let _ = InitCommonControlsEx(&icc);
        }

        let owner_sid = account::at_the_screen()?;
        let settings = current_settings();

        // SAFETY: retrieves current executable module handle.
        let hmod = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
        let hinst = HINSTANCE(hmod.0);
        let icon = load_app_icon(hinst);
        // SAFETY: loads standard arrow cursor and dialog background brush.
        let (cursor, bg_brush) = unsafe {
            (
                LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                GetSysColorBrush(COLOR_BTNFACE),
            )
        };

        let main_class = w!("SeatSetupWindow");
        let main_wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hIcon: icon,
            hCursor: cursor,
            hbrBackground: bg_brush,
            lpszClassName: main_class,
            ..Default::default()
        };
        // SAFETY: registers main setup window class.
        if unsafe { RegisterClassW(&main_wc) } == 0 {
            return Err("RegisterClassW(SeatSetupWindow) failed".to_string());
        }

        let flash_class = w!("SeatFlashWindow");
        let flash_brush = BrushSlot(
            // SAFETY: creates dark green background brush for flash popup.
            unsafe { CreateSolidBrush(COLORREF(FLASH_BG_COLORREF)) },
        );
        let flash_wc = WNDCLASSW {
            lpfnWndProc: Some(flash_wnd_proc),
            hInstance: hinst,
            hbrBackground: flash_brush.0,
            lpszClassName: flash_class,
            ..Default::default()
        };
        // SAFETY: registers flash overlay window class.
        if unsafe { RegisterClassW(&flash_wc) } == 0 {
            return Err("RegisterClassW(SeatFlashWindow) failed".to_string());
        }

        UI.with(|cell| {
            *cell.borrow_mut() = Some(UiState {
                hwnd: HWND::default(),
                hinst,
                big_font: FontSlot::empty(),
                usual_font: FontSlot::empty(),
                dpi: 96,
                owner_sid,
                settings,
                monitors: Vec::new(),
                sounds_list: Vec::new(),
                users_list: Vec::new(),
                mouse_id: None,
                keyboard_id: None,
                clicked: None,
                wanted: None,
                moved: 0,
                done: false,
                busy: false,
                said_bad: false,
                flash_hwnd: None,
                header_hwnd: HWND::default(),
                monitor_lbl: HWND::default(),
                monitor_hwnd: HWND::default(),
                sound_lbl: HWND::default(),
                sound_hwnd: HWND::default(),
                mouse_lbl: HWND::default(),
                mouse_hwnd: HWND::default(),
                find_mouse_hwnd: HWND::default(),
                keyboard_lbl: HWND::default(),
                keyboard_hwnd: HWND::default(),
                find_keyboard_hwnd: HWND::default(),
                user_lbl: HWND::default(),
                user_hwnd: HWND::default(),
                password_lbl: HWND::default(),
                password_hwnd: HWND::default(),
                about_hwnd: HWND::default(),
                said_hwnd: HWND::default(),
                go_hwnd: HWND::default(),
            });
        });

        // SAFETY: creates the main setup dialog window.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                main_class,
                w!("Second seat"),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                0,
                0,
                600,
                420,
                None,
                None,
                hinst,
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW: {e}"))?;

        // SAFETY: shows setup window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        let mut msg = MSG::default();
        // SAFETY: pumps Win32 message loop until `WM_QUIT`.
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            let finding_keyboard = UI.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .is_some_and(|st| st.wanted == Some(FindTarget::Keyboard))
            });
            if finding_keyboard
                && matches!(
                    msg.message,
                    WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP | WM_CHAR
                )
            {
                // In Find keyboard mode, the second keyboard must not press dialog buttons.
                continue;
            }
            // SAFETY: processes standard dialog Tab navigation and dispatches messages.
            if !unsafe { IsDialogMessageW(hwnd, &msg) }.as_bool() {
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use win_ui::run;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_account_selection_states() {
        let users = vec!["Alice".to_string(), "Bob".to_string()];
        assert_eq!(
            explain_text("  ", &users, true, Some("Alice")),
            "Pick a local account, or type a new name and password to create one."
        );
        assert_eq!(
            explain_text("Charlie", &users, true, Some("Alice")),
            "There is no account called Charlie yet. It will be created with the password you type."
        );
        assert_eq!(
            explain_text("Alice", &users, true, Some("Alice")),
            "Leave the password empty to keep the saved one."
        );
        assert_eq!(
            explain_text("alice", &users, true, Some("Alice")),
            "Type the password alice signs in with."
        );
        assert_eq!(
            explain_text("Bob", &users, false, Some("Bob")),
            "Type the password Bob signs in with."
        );
    }

    #[test]
    fn validates_missing_fields_in_exact_order() {
        let mon = Choice {
            name: "Mon".to_string(),
            value: "MON1".to_string(),
            path: "MON1#1#".to_string(),
            width: 1920,
            height: 1080,
            scale: 100,
        };
        let ear = Choice {
            name: "Headphones".to_string(),
            value: "Headphones".to_string(),
            path: String::new(),
            width: 0,
            height: 0,
            scale: 100,
        };
        let def_ear = Choice {
            name: "The default output of this PC".to_string(),
            value: String::new(),
            path: String::new(),
            width: 0,
            height: 0,
            scale: 100,
        };

        assert_eq!(
            validate_missing(&ValidationInput {
                screen: None,
                ear: Some(&ear),
                mouse_id: Some("1:2"),
                keyboard_id: Some("1:3"),
                user: "p2",
                password: "pw",
                remembered: false,
                duplicate_sound: false,
            }),
            Some("Choose the monitor.".to_string())
        );
        assert_eq!(
            validate_missing(&ValidationInput {
                screen: Some(&mon),
                ear: None,
                mouse_id: Some("1:2"),
                keyboard_id: Some("1:3"),
                user: "p2",
                password: "pw",
                remembered: false,
                duplicate_sound: false,
            }),
            Some("Choose the sound output.".to_string())
        );
        assert_eq!(
            validate_missing(&ValidationInput {
                screen: Some(&mon),
                ear: Some(&ear),
                mouse_id: None,
                keyboard_id: Some("1:3"),
                user: "p2",
                password: "pw",
                remembered: false,
                duplicate_sound: false,
            }),
            Some("Find the mouse.".to_string())
        );
        assert_eq!(
            validate_missing(&ValidationInput {
                screen: Some(&mon),
                ear: Some(&ear),
                mouse_id: Some("1:2"),
                keyboard_id: None,
                user: "p2",
                password: "pw",
                remembered: false,
                duplicate_sound: false,
            }),
            Some("Find the keyboard.".to_string())
        );
        assert_eq!(
            validate_missing(&ValidationInput {
                screen: Some(&mon),
                ear: Some(&ear),
                mouse_id: Some("1:2"),
                keyboard_id: Some("1:3"),
                user: " ",
                password: "pw",
                remembered: false,
                duplicate_sound: false,
            }),
            Some("Choose the Windows account.".to_string())
        );
        assert_eq!(
            validate_missing(&ValidationInput {
                screen: Some(&mon),
                ear: Some(&ear),
                mouse_id: Some("1:2"),
                keyboard_id: Some("1:3"),
                user: "p2",
                password: "",
                remembered: false,
                duplicate_sound: false,
            }),
            Some(
                "Type the password. Windows does not let an account without a password in."
                    .to_string()
            )
        );
        assert_eq!(
            validate_missing(&ValidationInput {
                screen: Some(&mon),
                ear: Some(&ear),
                mouse_id: Some("1:2"),
                keyboard_id: Some("1:3"),
                user: "p2",
                password: "",
                remembered: true,
                duplicate_sound: true,
            }),
            Some(
                "Two sound outputs are called Headphones. Rename one in Settings > System > Sound."
                    .to_string()
            )
        );
        assert_eq!(
            validate_missing(&ValidationInput {
                screen: Some(&mon),
                ear: Some(&def_ear),
                mouse_id: Some("1:2"),
                keyboard_id: Some("1:3"),
                user: "p2",
                password: "",
                remembered: true,
                duplicate_sound: true,
            }),
            None
        );
    }

    #[test]
    fn finds_choice_index_and_formats_device_label() {
        let choices = vec![
            Choice {
                name: "Speakers".to_string(),
                value: "Speakers".to_string(),
                path: String::new(),
                width: 0,
                height: 0,
                scale: 100,
            },
            Choice {
                name: "Default".to_string(),
                value: String::new(),
                path: String::new(),
                width: 0,
                height: 0,
                scale: 100,
            },
        ];
        assert_eq!(find_choice_index(&choices, ""), Some(1));
        assert_eq!(find_choice_index(&choices, "speak"), Some(0));
        assert_eq!(find_choice_index(&choices, "missing"), None);

        assert_eq!(format_found_label("", "1234:5678"), "(1234:5678)");
        assert_eq!(
            format_found_label("Logitech G502", "046D:C08B"),
            "Logitech G502 (046D:C08B)"
        );
    }
}
