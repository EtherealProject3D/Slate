use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    UI::{Controls::*, WindowsAndMessaging::*},
};

use super::layout;

// Pixel Forge's dark palette. COLORREF stores components in BGR order.
const fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    red as u32 | (green as u32) << 8 | (blue as u32) << 16
}

const CANVAS: COLORREF = rgb(18, 22, 29);
const PANEL: COLORREF = rgb(30, 36, 46);
const INPUT: COLORREF = rgb(22, 28, 37);
const TEXT: COLORREF = rgb(224, 231, 241);
const MUTED: COLORREF = rgb(166, 180, 199);
const BORDER: COLORREF = rgb(68, 83, 103);
const BUTTON: COLORREF = rgb(43, 53, 68);
const PRESSED: COLORREF = rgb(42, 88, 137);
const ACCENT: COLORREF = rgb(49, 113, 185);
const ACCENT_BORDER: COLORREF = rgb(87, 149, 218);
const FOCUS: COLORREF = rgb(116, 183, 255);
const WHITE: COLORREF = rgb(255, 255, 255);
const RAIL: COLORREF = rgb(24, 31, 41);
const NAV_ACTIVE: COLORREF = rgb(32, 57, 85);

fn brush(dc: HDC, color: COLORREF) -> HBRUSH {
    unsafe {
        SetDCBrushColor(dc, color);
        GetStockObject(DC_BRUSH)
    }
}

fn fill(dc: HDC, rect: &RECT, color: COLORREF) {
    unsafe {
        FillRect(dc, rect, brush(dc, color));
    }
}

fn rounded(dc: HDC, rect: &RECT, fill: COLORREF, border: COLORREF) {
    unsafe {
        let saved = SaveDC(dc);
        if saved != 0 {
            SelectObject(dc, brush(dc, fill));
            SelectObject(dc, GetStockObject(DC_PEN));
            SetDCPenColor(dc, border);
            RoundRect(dc, rect.left, rect.top, rect.right, rect.bottom, 12, 12);
            RestoreDC(dc, saved);
        }
    }
}

pub(super) fn rail(dc: HDC, area: RECT) {
    fill(dc, &layout::rect(0, 0, layout::RAIL, area.bottom), RAIL);
    fill(
        dc,
        &layout::rect(layout::RAIL - 1, 0, 1, area.bottom),
        BUTTON,
    );
    fill(
        dc,
        &layout::rect(15, area.bottom - 72, layout::RAIL - 30, 1),
        BORDER,
    );
}

pub(super) fn viewer_bar(dc: HDC, area: RECT) {
    fill(
        dc,
        &layout::rect(0, 0, area.right, layout::VIEWER_BAR),
        PANEL,
    );
    fill(
        dc,
        &layout::rect(0, layout::VIEWER_BAR - 1, area.right, 1),
        BUTTON,
    );
}

pub(super) fn pin_dots(dc: HDC, card: RECT, digits: i32) {
    let center = (card.left + card.right) / 2;
    unsafe {
        let saved = SaveDC(dc);
        if saved != 0 {
            SelectObject(dc, GetStockObject(DC_PEN));
            for index in 0..4 {
                let color = if index < digits { TEXT } else { BORDER };
                SelectObject(dc, brush(dc, if index < digits { TEXT } else { PANEL }));
                SetDCPenColor(dc, color);
                let x = center - 40 + index * 26;
                Ellipse(dc, x, card.top + 91, x + 10, card.top + 101);
            }
            RestoreDC(dc, saved);
        }
    }
}

pub(super) fn center_static(control: HWND, center: bool) {
    unsafe {
        let style = GetWindowLongPtrW(control, GWL_STYLE);
        let updated = (style & !0x1f) | isize::from(center); // SS_LEFT or SS_CENTER.
        if updated != style {
            SetWindowLongPtrW(control, GWL_STYLE, updated);
        }
    }
}

pub(super) fn paint_background(dc: HDC, dirty: &RECT, panel: Option<RECT>) {
    let heading_mark = RECT {
        left: 17,
        top: 20,
        right: 20,
        bottom: 47,
    };
    unsafe {
        FillRect(dc, dirty, brush(dc, CANVAS));
        if let Some(panel) = panel {
            FillRect(dc, &panel, brush(dc, PANEL));
            FillRect(dc, &heading_mark, brush(dc, FOCUS));
        }
    }
}

pub(super) fn paint_frame(dc: HDC, dirty: RECT, draw: impl Fn(HDC)) {
    let width = dirty.right - dirty.left;
    let height = dirty.bottom - dirty.top;
    if width <= 0 || height <= 0 {
        return;
    }
    unsafe {
        let buffer = CreateCompatibleDC(dc);
        if buffer.is_null() {
            draw(dc);
            return;
        }
        let bitmap = CreateCompatibleBitmap(dc, width, height);
        if bitmap.is_null() {
            DeleteDC(buffer);
            draw(dc);
            return;
        }
        let original = SelectObject(buffer, bitmap);
        SetViewportOrgEx(buffer, -dirty.left, -dirty.top, std::ptr::null_mut());
        draw(buffer);
        BitBlt(
            dc, dirty.left, dirty.top, width, height, buffer, dirty.left, dirty.top, SRCCOPY,
        );
        SelectObject(buffer, original);
        DeleteObject(bitmap);
        DeleteDC(buffer);
    }
}

pub(super) fn card(dc: HDC, rect: &RECT, selected: bool, focused: bool) {
    rounded(
        dc,
        rect,
        if selected { PRESSED } else { PANEL },
        if selected || focused { FOCUS } else { BORDER },
    );
}

pub(super) fn clip_card(dc: HDC, rect: &RECT, paint: impl FnOnce()) {
    unsafe {
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        let clip = CreateRoundRectRgn(
            rect.left + 1,
            rect.top + 1,
            rect.right - 1,
            rect.bottom - 1,
            11,
            11,
        );
        if !clip.is_null() {
            ExtSelectClipRgn(dc, clip, RGN_AND);
            paint();
            DeleteObject(clip);
        }
        RestoreDC(dc, saved);
    }
}

pub(super) fn folder(dc: HDC, rect: &RECT) {
    let x = (rect.left + rect.right) / 2;
    let y = (rect.top + rect.bottom) / 2 - 30;
    let tab = RECT {
        left: x - 18,
        top: y - 4,
        right: x - 3,
        bottom: y + 5,
    };
    let body = RECT {
        left: x - 18,
        top: y + 1,
        right: x + 18,
        bottom: y + 21,
    };
    unsafe {
        FillRect(dc, &tab, brush(dc, ACCENT));
        FillRect(dc, &body, brush(dc, BUTTON));
        FrameRect(dc, &body, brush(dc, ACCENT_BORDER));
    }
}

pub(super) fn ui_font(height: i32, weight: u32) -> HFONT {
    let mut font = LOGFONTW {
        lfHeight: height,
        lfWeight: weight as i32,
        ..Default::default()
    };
    let name = super::wide("Segoe UI");
    font.lfFaceName[..name.len()].copy_from_slice(&name);
    unsafe { CreateFontIndirectW(&font) }
}

pub(super) fn caption(dc: HDC, mut rect: RECT, text: &str) {
    rect.left += 4;
    rect.right -= 4;
    draw_label(dc, rect, text, TEXT, DT_CENTER);
}

pub(super) fn album_label(dc: HDC, mut rect: RECT, text: &str, secondary: bool) {
    rect.left += 14;
    rect.right -= 12;
    draw_label(
        dc,
        rect,
        text,
        if secondary { MUTED } else { TEXT },
        DT_LEFT,
    );
}

fn draw_label(dc: HDC, mut rect: RECT, text: &str, color: COLORREF, align: DRAW_TEXT_FORMAT) {
    let wide = super::wide(text);
    unsafe {
        let font = SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
        SetTextColor(dc, color);
        SetBkMode(dc, TRANSPARENT as i32);
        DrawTextW(
            dc,
            wide.as_ptr(),
            (wide.len() - 1) as i32,
            &mut rect,
            align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(dc, font);
    }
}

pub(super) fn style_caption(window: HWND) {
    let dark = 1_i32;
    unsafe {
        DwmSetWindowAttribute(
            window,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const dark).cast(),
            size_of_val(&dark) as u32,
        );
        for (attribute, color) in [(DWMWA_CAPTION_COLOR, PANEL), (DWMWA_TEXT_COLOR, TEXT)] {
            DwmSetWindowAttribute(
                window,
                attribute as u32,
                (&raw const color).cast(),
                size_of::<COLORREF>() as u32,
            );
        }
    }
}

pub(super) fn window_message(message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    match message {
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX => {
            let dc = w as HDC;
            let background = if message == WM_CTLCOLORLISTBOX {
                RAIL
            } else if message == WM_CTLCOLOREDIT {
                INPUT
            } else if unsafe { GetWindowLongPtrW(l as HWND, GWLP_USERDATA) } == 1 {
                CANVAS
            } else {
                PANEL
            };
            unsafe {
                SetTextColor(dc, TEXT);
                SetBkColor(dc, background);
            }
            Some(brush(dc, background) as LRESULT)
        }
        WM_DRAWITEM => {
            let item = unsafe { &*(l as *const DRAWITEMSTRUCT) };
            if item.CtlID as usize == super::onboarding::ALBUM_LIST_ID {
                draw_album_row(item);
            } else {
                draw_button(item);
            }
            Some(1)
        }
        _ => None,
    }
}

fn draw_album_row(item: &DRAWITEMSTRUCT) {
    let rect = item.rcItem;
    let selected = item.itemState & ODS_SELECTED != 0;
    let focused = item.itemState & ODS_FOCUS != 0;
    fill(item.hDC, &rect, RAIL);
    if item.itemID == u32::MAX {
        return;
    }
    if selected || focused {
        rounded(
            item.hDC,
            &rect,
            NAV_ACTIVE,
            if focused { FOCUS } else { NAV_ACTIVE },
        );
    }
    if selected {
        fill(
            item.hDC,
            &layout::rect(rect.left, rect.top + 6, 3, 22),
            FOCUS,
        );
    }
    let row = item.itemID as usize;
    let length = unsafe { SendMessageW(item.hwndItem, LB_GETTEXTLEN, row, 0) };
    if length > 0 {
        let mut label = zeroize::Zeroizing::new(vec![0u16; length as usize + 1]);
        let read =
            unsafe { SendMessageW(item.hwndItem, LB_GETTEXT, row, label.as_mut_ptr() as isize) };
        if read > 0 {
            let name = zeroize::Zeroizing::new(String::from_utf16_lossy(&label[..read as usize]));
            album_label(item.hDC, rect, &name, false);
        }
    }
}

pub(super) fn action_row(dc: HDC, rect: RECT, label: &str, active: bool) {
    if active {
        rounded(dc, &rect, NAV_ACTIVE, FOCUS);
    }
    album_label(dc, rect, label, false);
}

pub(super) fn action_button(dc: HDC, rect: RECT, label: &str, focused: bool, destructive: bool) {
    let color = if destructive {
        rgb(106, 47, 52)
    } else {
        BUTTON
    };
    rounded(dc, &rect, color, if focused { FOCUS } else { BORDER });
    caption(dc, rect, label);
}

fn draw_button(item: &DRAWITEMSTRUCT) {
    let dc = item.hDC;
    let style = unsafe { GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) };
    let nav = matches!(item.CtlID, 4 | 14 | 17 | 27 | 39);
    let link = item.CtlID == 8 && style == 2;
    let primary = matches!(item.CtlID, 1 | 2 | 3 | 5 | 10 | 11 | 13 | 16 | 19);
    let disabled = item.itemState & ODS_DISABLED != 0;
    let (mut fill, mut border, text) = if nav {
        let color = if style == 1 { NAV_ACTIVE } else { RAIL };
        (color, color, TEXT)
    } else if link {
        (PANEL, PANEL, FOCUS)
    } else if disabled {
        (PANEL, BUTTON, MUTED)
    } else if primary {
        (ACCENT, ACCENT_BORDER, WHITE)
    } else {
        (BUTTON, BORDER, TEXT)
    };
    if item.itemState & ODS_SELECTED != 0 {
        fill = PRESSED;
    }
    if item.itemState & ODS_FOCUS != 0 {
        border = FOCUS;
    }
    let mut label = [0u16; 32];
    let mut rect = item.rcItem;
    unsafe {
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        let base = if nav {
            RAIL
        } else if style == 3 {
            CANVAS
        } else {
            PANEL
        };
        FillRect(dc, &rect, brush(dc, base));
        rounded(dc, &rect, fill, border);
        if nav {
            if style == 1 {
                let marker = layout::rect(rect.left, rect.top + 7, 3, rect.bottom - rect.top - 14);
                FillRect(dc, &marker, brush(dc, FOCUS));
            }
            if item.CtlID == 39 {
                rect.left += 14;
            } else {
                nav_icon(
                    dc,
                    item.CtlID,
                    rect.left + 15,
                    (rect.top + rect.bottom) / 2 - 9,
                );
                rect.left += 45;
            }
        }
        let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HFONT;
        if !font.is_null() {
            SelectObject(dc, font);
        }
        SetTextColor(dc, text);
        SetBkMode(dc, TRANSPARENT as i32);
        let len = GetWindowTextW(item.hwndItem, label.as_mut_ptr(), label.len() as i32);
        DrawTextW(
            dc,
            label.as_ptr(),
            len,
            &mut rect,
            DT_SINGLELINE | (if nav { DT_LEFT } else { DT_CENTER }) | DT_VCENTER | DT_NOPREFIX,
        );
        RestoreDC(dc, saved);
    }
}

fn nav_icon(dc: HDC, id: u32, x: i32, y: i32) {
    let line = |points: &[(i32, i32)]| {
        let points: Vec<_> = points
            .iter()
            .map(|&(dx, dy)| POINT {
                x: x + dx,
                y: y + dy,
            })
            .collect();
        unsafe {
            Polyline(dc, points.as_ptr(), points.len() as i32);
        }
    };
    unsafe {
        SelectObject(dc, GetStockObject(DC_PEN));
        SetDCPenColor(dc, TEXT);
        SelectObject(dc, GetStockObject(HOLLOW_BRUSH));
        match id {
            4 => {
                RoundRect(dc, x + 3, y + 8, x + 16, y + 18, 3, 3);
                line(&[(6, 8), (6, 4), (8, 2), (11, 2), (13, 4), (13, 8)]);
            }
            14 => line(&[
                (4, 15),
                (1, 12),
                (2, 8),
                (6, 7),
                (8, 3),
                (13, 3),
                (16, 7),
                (19, 8),
                (20, 12),
                (17, 15),
                (4, 15),
            ]),
            _ => {
                RoundRect(dc, x + 1, y + 2, x + 19, y + 17, 3, 3);
                Ellipse(dc, x + 4, y + 5, x + 8, y + 9);
                line(&[(2, 14), (7, 10), (10, 13), (14, 8), (18, 12)]);
            }
        }
    }
}
