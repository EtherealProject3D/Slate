use super::*;

pub(super) const RAIL: i32 = 184;
pub(super) const CONTENT: i32 = RAIL + 26;
pub(super) const GRID_TOP: i32 = 102;
pub(super) const VIEWER_BAR: i32 = 112;

pub(super) fn bounds(window: HWND) -> RECT {
    let mut area = RECT::default();
    unsafe {
        GetClientRect(window, &mut area);
    }
    area
}

pub(super) fn physical_pixel_ratio(window: HWND) -> f64 {
    use windows_sys::Win32::UI::HiDpi::LogicalToPhysicalPointForPerMonitorDPI;

    let mut rect = RECT::default();
    if unsafe { GetWindowRect(window, &mut rect) } == 0 || rect.right - rect.left < 64 {
        return 1.0;
    }
    let y = (rect.top + rect.bottom) / 2;
    let mut left = POINT {
        x: rect.left + 1,
        y,
    };
    let mut right = POINT {
        x: rect.right - 2,
        y,
    };
    let logical = right.x - left.x;
    if unsafe { LogicalToPhysicalPointForPerMonitorDPI(window, &mut left) } == 0
        || unsafe { LogicalToPhysicalPointForPerMonitorDPI(window, &mut right) } == 0
        || right.x <= left.x
    {
        return 1.0;
    }
    // Round the measured ratio to the nearest DPI to remove endpoint rounding.
    (96.0 * f64::from(right.x - left.x) / f64::from(logical)).round() / 96.0
}

pub(super) fn rect(x: i32, y: i32, width: i32, height: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + width.max(0),
        bottom: y + height.max(0),
    }
}

pub(super) fn contains(rect: RECT, x: i32, y: i32) -> bool {
    (rect.left..rect.right).contains(&x) && (rect.top..rect.bottom).contains(&y)
}

pub(super) fn pin_card(area: RECT) -> RECT {
    rect(
        (area.right - 322) / 2,
        ((area.bottom - 440) / 2).max(12),
        322,
        440,
    )
}

pub(super) fn tile(area: RECT, slot: usize, columns: usize, rows: usize) -> RECT {
    let (cols, rows) = (columns as i32, rows as i32);
    let gap = 14;
    let width = ((area.right - CONTENT - 26 - (cols - 1) * gap) / cols).max(1);
    let height = ((area.bottom - GRID_TOP - 54 - (rows - 1) * gap) / rows).max(1);
    rect(
        CONTENT + (slot % columns) as i32 * (width + gap),
        GRID_TOP + (slot / columns) as i32 * (height + gap),
        width,
        height,
    )
}

pub(super) fn viewer(area: RECT, fullscreen: bool) -> RECT {
    let (margin, top) = if fullscreen {
        (12, 12)
    } else {
        (74, VIEWER_BAR + 10)
    };
    rect(margin, top, area.right - margin * 2, area.bottom - top - 55)
}

pub(super) fn position(control: HWND, bounds: RECT, after: HWND, flags: u32) {
    unsafe {
        SetWindowPos(
            control,
            after,
            bounds.left,
            bounds.top,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            flags | SWP_NOACTIVATE,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mockup_layout_keeps_its_regions_separate_at_small_sizes() {
        let area = rect(0, 0, 810, 535);
        let first = tile(area, 0, 3, 2);
        let last = tile(area, 5, 3, 2);
        assert!(first.left > RAIL);
        assert!(first.right < tile(area, 1, 3, 2).left);
        assert!(first.bottom < last.top);
        assert!(last.right < area.right && last.bottom < area.bottom);
        let card = pin_card(area);
        assert_eq!(card.left, area.right - card.right);
        assert!(card.top > 0 && card.bottom < area.bottom);
        assert!(viewer(area, false).top > VIEWER_BAR);
    }
}
