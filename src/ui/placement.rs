use super::*;

/// Where the main window was, in screen coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The size and position of the window when it isn't maximized.
    pub rect: RECT,
    pub maximized: bool,
}

impl Placement {
    pub fn capture(window: HWND) -> Option<Self> {
        let mut state = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        unsafe { GetWindowPlacement(window, &mut state) }.ok()?;
        let minimized = unsafe { IsIconic(window) }.as_bool();
        let maximized = if minimized {
            state.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0
        } else {
            unsafe { IsZoomed(window) }.as_bool()
        };
        if !minimized && !maximized {
            // The normal position of a snapped window is where it was before snapping.
            let mut rect = RECT::default();
            unsafe { GetWindowRect(window, &mut rect) }.ok()?;
            return Some(Self { rect, maximized });
        }
        let mut rect = state.rcNormalPosition;
        // Normal positions are relative to the work area, which a taskbar or
        // docked toolbar can move away from the corner of the monitor.
        let home = monitor(unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) })?;
        offset(
            &mut rect,
            home.rcWork.left - home.rcMonitor.left,
            home.rcWork.top - home.rcMonitor.top,
        );
        // A window maximized by dragging it to another monitor keeps its old normal position.
        let current = monitor(unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) })?;
        offset(
            &mut rect,
            current.rcWork.left - home.rcWork.left,
            current.rcWork.top - home.rcWork.top,
        );
        Some(Self { rect, maximized })
    }

    /// Moves the hidden window into place. Returns the command that shows it.
    pub fn restore(self, window: HWND) -> SHOW_WINDOW_CMD {
        let mut rect = self.rect;
        if let Some(monitor) = monitor(unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) })
        {
            bring_into_reach(&mut rect, &monitor.rcWork);
        }
        // Moving to a monitor with another scale resizes the window, so set the size again there.
        for _ in 0..2 {
            unsafe {
                let _ = SetWindowPos(
                    window,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        if self.maximized {
            SW_SHOWMAXIMIZED
        } else {
            SW_SHOW
        }
    }

    pub fn encode(self) -> String {
        let RECT {
            left,
            top,
            right,
            bottom,
        } = self.rect;
        format!(
            "{left},{top},{right},{bottom},{}",
            i32::from(self.maximized)
        )
    }

    pub fn decode(text: &str) -> Option<Self> {
        let values = text
            .split(',')
            .map(|value| value.parse::<i32>().ok())
            .collect::<Option<Vec<_>>>()?;
        let [left, top, right, bottom, maximized @ 0..=1] = values[..] else {
            return None;
        };
        // Windows keeps window coordinates within 16 bits.
        let valid = values.iter().all(|value| value.abs() <= 32768);
        (valid && left < right && top < bottom).then_some(Self {
            rect: RECT {
                left,
                top,
                right,
                bottom,
            },
            maximized: maximized == 1,
        })
    }
}

fn monitor(handle: HMONITOR) -> Option<MONITORINFO> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(handle, &mut info) }
        .as_bool()
        .then_some(info)
}

fn offset(rect: &mut RECT, x: i32, y: i32) {
    rect.left += x;
    rect.right += x;
    rect.top += y;
    rect.bottom += y;
}

/// Moves a window fully into the work area if its title bar can't be grabbed,
/// for example because its monitor was disconnected.
fn bring_into_reach(rect: &mut RECT, work: &RECT) {
    let across = rect.right.min(work.right) - rect.left.max(work.left);
    // Snapped and borderless edges can sit a few pixels above the work area.
    if across >= 120 && rect.top >= work.top - 16 && rect.top <= work.bottom - 32 {
        return;
    }
    let width = (rect.right - rect.left).min(work.right - work.left);
    let height = (rect.bottom - rect.top).min(work.bottom - work.top);
    rect.left = rect.left.clamp(work.left, work.right - width);
    rect.top = rect.top.clamp(work.top, work.bottom - height);
    rect.right = rect.left + width;
    rect.bottom = rect.top + height;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn placements_round_trip_and_reject_damage() {
        let placement = Placement {
            rect: rect(-1900, -20, -700, 800),
            maximized: true,
        };
        assert_eq!(Placement::decode(&placement.encode()), Some(placement));
        for damaged in ["", "1,2,3", "0,0,0,10,0", "0,0,9,9,2", "0,0,99999,9,0"] {
            assert_eq!(Placement::decode(damaged), None, "{damaged}");
        }
    }

    #[test]
    fn only_unreachable_windows_are_moved() {
        let work = rect(0, 0, 1920, 1040);
        let moved = |mut window: RECT| {
            bring_into_reach(&mut window, &work);
            window
        };
        for reachable in [rect(-900, 100, 300, 800), rect(-7, -7, 960, 1047)] {
            assert_eq!(moved(reachable), reachable);
        }
        assert_eq!(moved(rect(2500, 200, 3500, 900)), rect(920, 200, 1920, 900));
        assert_eq!(moved(rect(100, -900, 2500, 300)), rect(0, 0, 1920, 1040));
    }

    #[test]
    fn a_new_window_opens_where_the_last_one_closed() -> Result<()> {
        let _apartment = shell::Apartment::enter()?;
        let open = || -> Result<(HWND, Box<App>)> {
            let window = create_window()?;
            Ok((window, attach(window, &Workspace::default())?))
        };
        let (first, _first_app) = open()?;
        let work = monitor(unsafe { MonitorFromWindow(first, MONITOR_DEFAULTTOPRIMARY) })
            .unwrap()
            .rcWork;
        let (left, top) = (work.left + 30, work.top + 20);
        unsafe { SetWindowPos(first, None, left, top, 2000, 1000, SWP_NOZORDER)? };
        let normal = Placement::capture(first).unwrap();
        assert!(!normal.maximized);
        assert_eq!((normal.rect.left, normal.rect.top), (left, top));

        for (show, maximized) in [
            (SW_SHOWNA, false),
            (SW_SHOWMAXIMIZED, true),
            (SW_SHOWMINNOACTIVE, true),
        ] {
            unsafe {
                let _ = ShowWindow(first, show);
            }
            let saved = Placement::capture(first).unwrap();
            assert_eq!(saved.rect, normal.rect);
            assert_eq!(saved.maximized, maximized);
            let (second, _second_app) = open()?;
            unsafe {
                let _ = ShowWindow(second, saved.restore(second));
                assert_eq!(IsZoomed(second).as_bool(), maximized);
            }
            assert_eq!(Placement::capture(second), Some(saved));
            unsafe { DestroyWindow(second)? };
        }
        unsafe { DestroyWindow(first)? };
        Ok(())
    }
}
