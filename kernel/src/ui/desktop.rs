//! Modern Windows 11 & Linux (KDE/GNOME) inspired Zeld OS glass desktop shell.
//! Uses precomputed aurora wallpaper + dirty-rect VRAM flushing for smooth cursor
//! tracking and responsive window dragging.

extern crate alloc;

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::drivers::ps2::{KeyEvent, MouseEvent};

use super::canvas::{Canvas, Rect, generate_aurora_wallpaper};
use super::font::{GLYPH_H, GLYPH_W};

const DOCK_H: i32 = 48;
const DOCK_MARGIN_B: i32 = 10;
const TITLEBAR_H: i32 = 34;
const BTN_R: i32 = 8;
const START_MENU_W: i32 = 320;
const START_MENU_H: i32 = 254;
const MAX_TERM_LINES: usize = 15;
const CURSOR_W: i32 = 14;
const CURSOR_H: i32 = 18;
const SHADOW_PAD: i32 = 10;

/// Hardware and memory telemetry displayed in the floating tray and `Sistem Monitoru`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemSnapshot {
    pub total_ram_mib: u64,
    pub free_ram_mib: u64,
    pub heap_total_kib: usize,
    pub heap_free_kib: usize,
    pub online_cpus: usize,
    pub fb_width: u64,
    pub fb_height: u64,
    pub lapic_addr: u64,
    pub ioapic_redirs: usize,
}

/// Logical identifier for each built-in desktop window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowId {
    Terminal,
    SysInfo,
    About,
}

impl WindowId {
    const fn title(self) -> &'static str {
        match self {
            Self::Terminal => "Zeld Terminal",
            Self::SysInfo => "Sistem Monitoru",
            Self::About => "Zeld OS Hakkinda",
        }
    }

    const fn accent(self) -> u32 {
        match self {
            Self::Terminal => 0x38BDF8,
            Self::SysInfo => 0x14B8A6,
            Self::About => 0x818CF8,
        }
    }

    const fn badge(self) -> &'static str {
        match self {
            Self::Terminal => ">_",
            Self::SysInfo => "MON",
            Self::About => "Z",
        }
    }
}

/// Floating window geometry and visibility state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub id: WindowId,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub open: bool,
    pub minimized: bool,
}

impl Window {
    const fn bounds(self) -> Rect {
        Rect::new(
            self.x - SHADOW_PAD,
            self.y - SHADOW_PAD,
            self.w + SHADOW_PAD * 2,
            self.h + SHADOW_PAD * 2,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoverTarget {
    None,
    StartBtn,
    DockApp(WindowId),
    StartItem(WindowId),
    CloseBtn(WindowId),
    MinBtn(WindowId),
    DesktopIcon(WindowId),
}

/// Interactive Zeld glass desktop compositor state.
pub struct DesktopState {
    width: i32,
    height: i32,
    snapshot: SystemSnapshot,
    wallpaper: Vec<u32>,
    windows: Vec<Window>,
    start_menu_open: bool,
    mouse_x: i32,
    mouse_y: i32,
    prev_left: bool,
    hover: HoverTarget,
    dragging: Option<(WindowId, i32, i32)>,
    term_lines: Vec<String>,
    term_input: String,
    uptime_secs: u64,
    dirty_rect: Option<Rect>,
}

impl DesktopState {
    /// Creates the modern desktop layout with precomputed aurora wallpaper.
    #[must_use]
    pub fn new(width: usize, height: usize, snapshot: SystemSnapshot) -> Self {
        let w = width.max(640) as i32;
        let h = height.max(480) as i32;
        let wallpaper = generate_aurora_wallpaper(w as usize, h as usize);

        let term_w = 500.min(w - 150);
        let term_h = 340.min(h - DOCK_H - 96);
        let info_w = 368.min(w - 180);
        let info_h = 310.min(h - DOCK_H - 104);

        let windows = vec![
            Window {
                id: WindowId::About,
                x: (w - 410).max(40) / 2,
                y: (h - DOCK_H - 240).max(40) / 2,
                w: 410,
                h: 224,
                open: false,
                minimized: false,
            },
            Window {
                id: WindowId::SysInfo,
                x: (w - info_w - 24).max(120),
                y: 38,
                w: info_w,
                h: info_h,
                open: true,
                minimized: false,
            },
            Window {
                id: WindowId::Terminal,
                x: 112,
                y: 58,
                w: term_w,
                h: term_h,
                open: true,
                minimized: false,
            },
        ];

        let term_lines = vec![
            "Zeld OS 0.2.0 Aurora Glass (x86_64 Rust)".to_owned(),
            "Komutlar icin 'help' veya 'neofetch' yazin.".to_owned(),
            String::new(),
        ];

        Self {
            width: w,
            height: h,
            snapshot,
            wallpaper,
            windows,
            start_menu_open: false,
            mouse_x: w / 2,
            mouse_y: h / 2,
            prev_left: false,
            hover: HoverTarget::None,
            dragging: None,
            term_lines,
            term_input: String::new(),
            uptime_secs: 0,
            dirty_rect: Some(Rect::new(0, 0, w, h)),
        }
    }

    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty_rect.is_some()
    }

    fn mark_dirty_rect(&mut self, rect: Rect) {
        let Some(clamped) = rect.clamp(self.width as usize, self.height as usize) else {
            return;
        };
        self.dirty_rect = Some(match self.dirty_rect {
            Some(prev) => prev.union(clamped),
            None => clamped,
        });
    }

    fn mark_dirty_all(&mut self) {
        self.dirty_rect = Some(Rect::new(0, 0, self.width, self.height));
    }

    /// Updates uptime counter (in seconds) and marks only the right tray pill dirty.
    pub fn set_uptime_secs(&mut self, secs: u64) {
        if secs != self.uptime_secs {
            self.uptime_secs = secs;
            let dock_y = self.height - DOCK_H - DOCK_MARGIN_B;
            self.mark_dirty_rect(Rect::new(self.width - 260, dock_y - 4, 260, DOCK_H + 8));
            if self.is_visible(WindowId::SysInfo)
                && let Some(w) = self.windows.iter().find(|w| w.id == WindowId::SysInfo)
            {
                self.mark_dirty_rect(w.bounds());
            }
        }
    }

    /// Processes one keyboard event and updates terminal / start menu state.
    pub fn handle_key(&mut self, key: KeyEvent) {
        match key {
            KeyEvent::Escape => {
                if self.start_menu_open {
                    self.start_menu_open = false;
                    self.mark_dirty_rect(self.start_menu_bounds());
                    self.mark_dirty_rect(self.dock_bounds());
                }
            }
            KeyEvent::Backspace => {
                if self.is_visible(WindowId::Terminal) && self.term_input.pop().is_some() {
                    self.mark_window_dirty(WindowId::Terminal);
                }
            }
            KeyEvent::Enter => {
                if self.is_visible(WindowId::Terminal) {
                    let cmd = core::mem::take(&mut self.term_input);
                    self.bring_to_front(WindowId::Terminal);
                    self.push_term_line(format!("zeld@os ~ $ {cmd}"));
                    self.execute_command(&cmd);
                    self.mark_dirty_all();
                }
            }
            KeyEvent::Tab => {
                if self.is_visible(WindowId::Terminal) && self.term_input.len() < 50 {
                    self.term_input.push_str("  ");
                    self.mark_window_dirty(WindowId::Terminal);
                }
            }
            KeyEvent::Char(ch) => {
                if self.is_visible(WindowId::Terminal) && self.term_input.len() < 52 {
                    self.term_input.push(ch);
                    self.mark_window_dirty(WindowId::Terminal);
                }
            }
        }
    }

    /// Processes relative mouse movement and left-button clicks / drags.
    pub fn handle_mouse(&mut self, ev: MouseEvent) {
        let old_cursor = Rect::new(
            self.mouse_x - 2,
            self.mouse_y - 2,
            CURSOR_W + 4,
            CURSOR_H + 4,
        );
        let new_x = (self.mouse_x + i32::from(ev.dx)).clamp(0, self.width - 1);
        let new_y = (self.mouse_y + i32::from(ev.dy)).clamp(0, self.height - 1);
        let moved = new_x != self.mouse_x || new_y != self.mouse_y;

        if moved {
            self.mouse_x = new_x;
            self.mouse_y = new_y;
            let new_cursor = Rect::new(new_x - 2, new_y - 2, CURSOR_W + 4, CURSOR_H + 4);
            self.mark_dirty_rect(old_cursor.union(new_cursor));
        }

        let pressed = ev.left && !self.prev_left;
        let released = !ev.left && self.prev_left;
        self.prev_left = ev.left;

        if released && self.dragging.take().is_some() {
            self.mark_dirty_all();
        }

        if ev.left
            && let Some((win_id, off_x, off_y)) = self.dragging
            && let Some(idx) = self.windows.iter().position(|w| w.id == win_id)
        {
            let old_bounds = self.windows[idx].bounds();
            let win = &mut self.windows[idx];
            let max_x = (self.width - win.w).max(0);
            let max_y = (self.height - DOCK_H - DOCK_MARGIN_B - TITLEBAR_H - 4).max(0);
            let nx = (self.mouse_x - off_x).clamp(0, max_x);
            let ny = (self.mouse_y - off_y).clamp(0, max_y);
            if nx != win.x || ny != win.y {
                win.x = nx;
                win.y = ny;
                let new_bounds = win.bounds();
                self.mark_dirty_rect(old_bounds.union(new_bounds));
            }
        }

        if pressed {
            self.on_left_click(self.mouse_x, self.mouse_y);
        }

        let new_hover = if self.dragging.is_some() {
            HoverTarget::None
        } else {
            self.hit_hover(self.mouse_x, self.mouse_y)
        };
        if new_hover != self.hover {
            self.hover = new_hover;
            self.mark_dirty_rect(self.dock_bounds());
            if self.start_menu_open {
                self.mark_dirty_rect(self.start_menu_bounds());
            }
            for idx in 0..self.windows.len() {
                let w = self.windows[idx];
                if w.open && !w.minimized {
                    self.mark_dirty_rect(Rect::new(w.x + w.w - 64, w.y, 64, TITLEBAR_H));
                }
            }
        }
    }

    fn dock_bounds(&self) -> Rect {
        let dock_w = 276;
        let dock_x = (self.width - dock_w) / 2;
        let dock_y = self.height - DOCK_H - DOCK_MARGIN_B;
        Rect::new(
            dock_x - SHADOW_PAD,
            dock_y - SHADOW_PAD,
            dock_w + SHADOW_PAD * 2,
            DOCK_H + SHADOW_PAD * 2,
        )
    }

    fn start_menu_bounds(&self) -> Rect {
        let mx = (self.width - START_MENU_W) / 2;
        let my = self.height - DOCK_H - DOCK_MARGIN_B - START_MENU_H - 10;
        Rect::new(
            mx - SHADOW_PAD,
            my - SHADOW_PAD,
            START_MENU_W + SHADOW_PAD * 2,
            START_MENU_H + SHADOW_PAD * 2,
        )
    }

    fn mark_window_dirty(&mut self, id: WindowId) {
        if let Some(w) = self.windows.iter().find(|w| w.id == id) {
            self.mark_dirty_rect(w.bounds());
        }
    }

    fn hit_hover(&self, px: i32, py: i32) -> HoverTarget {
        let dock_w = 276;
        let dock_x = (self.width - dock_w) / 2;
        let dock_y = self.height - DOCK_H - DOCK_MARGIN_B;

        if self.start_menu_open {
            let mx = (self.width - START_MENU_W) / 2;
            let my = dock_y - START_MENU_H - 10;
            if let Some(id) = self.hit_start_menu_item(px, py, mx, my) {
                return HoverTarget::StartItem(id);
            }
        }

        if (dock_y..dock_y + DOCK_H).contains(&py) && (dock_x..dock_x + dock_w).contains(&px) {
            let start_x = dock_x + 14;
            if (start_x..start_x + 38).contains(&px) {
                return HoverTarget::StartBtn;
            }
            let apps = [WindowId::Terminal, WindowId::SysInfo, WindowId::About];
            for (i, id) in apps.into_iter().enumerate() {
                let ax = dock_x + 70 + (i as i32) * 58;
                if (ax..ax + 44).contains(&px) {
                    return HoverTarget::DockApp(id);
                }
            }
        }

        for win in self.windows.iter().rev() {
            if !win.open || win.minimized {
                continue;
            }
            if (win.x..win.x + win.w).contains(&px) && (win.y..win.y + win.h).contains(&py) {
                if py < win.y + TITLEBAR_H {
                    let close_cx = win.x + win.w - 20;
                    let min_cx = win.x + win.w - 44;
                    let cy = win.y + TITLEBAR_H / 2;
                    if (px - close_cx).abs() <= BTN_R + 2 && (py - cy).abs() <= BTN_R + 2 {
                        return HoverTarget::CloseBtn(win.id);
                    }
                    if (px - min_cx).abs() <= BTN_R + 2 && (py - cy).abs() <= BTN_R + 2 {
                        return HoverTarget::MinBtn(win.id);
                    }
                }
                return HoverTarget::None;
            }
        }

        for (slot, id) in [WindowId::Terminal, WindowId::SysInfo, WindowId::About]
            .into_iter()
            .enumerate()
        {
            let ix = 20;
            let iy = 24 + (slot as i32) * 92;
            if (ix..ix + 72).contains(&px) && (iy..iy + 74).contains(&py) {
                return HoverTarget::DesktopIcon(id);
            }
        }

        HoverTarget::None
    }

    fn hit_start_menu_item(&self, px: i32, py: i32, mx: i32, my: i32) -> Option<WindowId> {
        if !(mx + 14..mx + START_MENU_W - 14).contains(&px) {
            return None;
        }
        let items = [
            (72, WindowId::Terminal),
            (116, WindowId::SysInfo),
            (160, WindowId::About),
        ];
        for (dy, id) in items {
            if (my + dy..my + dy + 38).contains(&py) {
                return Some(id);
            }
        }
        None
    }

    fn on_left_click(&mut self, px: i32, py: i32) {
        let dock_w = 276;
        let dock_x = (self.width - dock_w) / 2;
        let dock_y = self.height - DOCK_H - DOCK_MARGIN_B;

        // 1. Centered Start button.
        let start_x = dock_x + 14;
        if (dock_y..dock_y + DOCK_H).contains(&py) && (start_x..start_x + 38).contains(&px) {
            self.start_menu_open = !self.start_menu_open;
            self.mark_dirty_rect(self.start_menu_bounds());
            self.mark_dirty_rect(self.dock_bounds());
            return;
        }

        // 2. Start menu items (if open).
        if self.start_menu_open {
            let mx = (self.width - START_MENU_W) / 2;
            let my = dock_y - START_MENU_H - 10;
            if (mx..mx + START_MENU_W).contains(&px) && (my..my + START_MENU_H).contains(&py) {
                if let Some(id) = self.hit_start_menu_item(px, py, mx, my) {
                    self.open_and_focus(id);
                    self.start_menu_open = false;
                    self.mark_dirty_all();
                }
                return;
            }
            self.start_menu_open = false;
            self.mark_dirty_rect(self.start_menu_bounds());
            self.mark_dirty_rect(self.dock_bounds());
        }

        // 3. Dock application buttons (toggle minimize/restore or open).
        if (dock_y..dock_y + DOCK_H).contains(&py) && (dock_x..dock_x + dock_w).contains(&px) {
            let apps = [WindowId::Terminal, WindowId::SysInfo, WindowId::About];
            for (i, id) in apps.into_iter().enumerate() {
                let ax = dock_x + 70 + (i as i32) * 58;
                if (ax..ax + 44).contains(&px) {
                    self.toggle_or_focus_from_dock(id);
                    self.mark_dirty_all();
                    return;
                }
            }
            return;
        }

        // 4. Floating windows from topmost to bottommost.
        for idx in (0..self.windows.len()).rev() {
            let win = self.windows[idx];
            if !win.open || win.minimized {
                continue;
            }
            if (win.x..win.x + win.w).contains(&px) && (win.y..win.y + win.h).contains(&py) {
                if py < win.y + TITLEBAR_H {
                    let close_cx = win.x + win.w - 20;
                    let min_cx = win.x + win.w - 44;
                    let cy = win.y + TITLEBAR_H / 2;
                    if (px - close_cx).abs() <= BTN_R + 2 && (py - cy).abs() <= BTN_R + 2 {
                        self.windows[idx].open = false;
                        self.windows[idx].minimized = false;
                        self.dragging = None;
                        self.mark_dirty_all();
                        return;
                    }
                    if (px - min_cx).abs() <= BTN_R + 2 && (py - cy).abs() <= BTN_R + 2 {
                        self.windows[idx].minimized = true;
                        self.dragging = None;
                        self.mark_dirty_all();
                        return;
                    }
                    self.bring_to_front(win.id);
                    self.dragging = Some((win.id, px - win.x, py - win.y));
                    self.mark_dirty_all();
                    return;
                }
                self.bring_to_front(win.id);
                self.mark_dirty_all();
                return;
            }
        }

        // 5. Desktop icons on the left column.
        for (slot, id) in [WindowId::Terminal, WindowId::SysInfo, WindowId::About]
            .into_iter()
            .enumerate()
        {
            let ix = 20;
            let iy = 24 + (slot as i32) * 92;
            if (ix..ix + 72).contains(&px) && (iy..iy + 74).contains(&py) {
                self.open_and_focus(id);
                self.mark_dirty_all();
                return;
            }
        }
    }

    fn toggle_or_focus_from_dock(&mut self, id: WindowId) {
        let top_visible = self
            .windows
            .iter()
            .rfind(|w| w.open && !w.minimized)
            .map(|w| w.id);
        if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
            if !w.open || w.minimized {
                w.open = true;
                w.minimized = false;
                self.bring_to_front(id);
            } else if top_visible == Some(id) {
                w.minimized = true;
            } else {
                self.bring_to_front(id);
            }
        }
    }

    fn execute_command(&mut self, raw: &str) {
        let cmd = raw.trim();
        if cmd.is_empty() {
            return;
        }
        if cmd == "help" {
            self.push_term_line("Komutlar: help, neofetch, info, mem, uptime,".to_owned());
            self.push_term_line("  clear, echo <metin>, open info, open about".to_owned());
        } else if cmd == "neofetch" {
            let cpus = self.snapshot.online_cpus;
            let w = self.snapshot.fb_width;
            let h = self.snapshot.fb_height;
            let free = self.snapshot.free_ram_mib;
            let total = self.snapshot.total_ram_mib;
            self.push_term_line("  /\\   Zeld OS 0.2.0 Aurora Glass".to_owned());
            self.push_term_line(format!(" /ZZ\\  Kernel: Rust x86_64 | CPU: {cpus}"));
            self.push_term_line(format!(" \\__/  GOP: {w}x{h} | RAM: {free}/{total} MiB"));
            self.push_term_line(format!(
                "       Uptime: {} sn | Shell: Zeld Glass",
                self.uptime_secs
            ));
        } else if cmd == "info" {
            let cpus = self.snapshot.online_cpus;
            let w = self.snapshot.fb_width;
            let h = self.snapshot.fb_height;
            self.push_term_line(format!(
                "Zeld OS v0.2 | x86_64 | CPU: {cpus} | GOP: {w}x{h}"
            ));
        } else if cmd == "mem" {
            let free = self.snapshot.free_ram_mib;
            let total = self.snapshot.total_ram_mib;
            let h_free = self.snapshot.heap_free_kib;
            let h_tot = self.snapshot.heap_total_kib;
            self.push_term_line(format!(
                "RAM: {free}/{total} MiB bos | Heap: {h_free}/{h_tot} KiB"
            ));
        } else if cmd == "uptime" {
            self.push_term_line(format!("Calisma suresi: {} saniye", self.uptime_secs));
        } else if cmd == "clear" {
            self.term_lines.clear();
        } else if let Some(rest) = cmd.strip_prefix("echo ") {
            self.push_term_line(rest.to_owned());
        } else if cmd == "open info" {
            self.open_and_focus(WindowId::SysInfo);
            self.push_term_line("Sistem Monitoru acildi.".to_owned());
        } else if cmd == "open about" {
            self.open_and_focus(WindowId::About);
            self.push_term_line("Hakkinda penceresi acildi.".to_owned());
        } else {
            self.push_term_line(format!("Bilinmeyen komut: '{cmd}' ('help' yazin)"));
        }
    }

    fn push_term_line(&mut self, line: String) {
        self.term_lines.push(line);
        if self.term_lines.len() > MAX_TERM_LINES {
            let extra = self.term_lines.len() - MAX_TERM_LINES;
            self.term_lines.drain(..extra);
        }
    }

    fn is_visible(&self, id: WindowId) -> bool {
        self.windows
            .iter()
            .any(|w| w.id == id && w.open && !w.minimized)
    }

    fn open_and_focus(&mut self, id: WindowId) {
        if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
            win.open = true;
            win.minimized = false;
        }
        self.bring_to_front(id);
    }

    fn bring_to_front(&mut self, id: WindowId) {
        if let Some(pos) = self.windows.iter().position(|w| w.id == id) {
            let win = self.windows.remove(pos);
            self.windows.push(win);
        }
    }

    /// Renders only the dirty region into `canvas` and returns the flushed screen rect.
    pub fn render_dirty(&mut self, canvas: &mut Canvas) -> Option<Rect> {
        let dirty = self.dirty_rect.take()?;

        // Fast wallpaper restore over dirty region only (microseconds for cursor/drag!).
        canvas.blit_wallpaper_rect(&self.wallpaper, dirty);

        // Subtle wallpaper branding at top-right.
        canvas.draw_text(self.width - 148, 16, "ZELD OS 0.2", 0x47688F);

        // Desktop icons on left.
        self.draw_desktop_icon(canvas, 20, 24, WindowId::Terminal);
        self.draw_desktop_icon(canvas, 20, 116, WindowId::SysInfo);
        self.draw_desktop_icon(canvas, 20, 208, WindowId::About);

        // Floating windows in z-order.
        let active_id = self
            .windows
            .iter()
            .rfind(|w| w.open && !w.minimized)
            .map(|w| w.id);
        for win in &self.windows {
            if win.open && !win.minimized {
                self.draw_window(canvas, *win, active_id == Some(win.id));
            }
        }

        // Floating centered Win11/Linux glass dock + right system pill.
        self.draw_dock_and_tray(canvas, active_id);

        // Floating centered start menu overlay.
        if self.start_menu_open {
            self.draw_start_menu(canvas);
        }

        // Hardware cursor always on top.
        canvas.draw_cursor(self.mouse_x, self.mouse_y);
        Some(dirty)
    }

    /// Renders the full screen into `canvas` (used for initial boot presentation).
    pub fn render(&mut self, canvas: &mut Canvas) {
        self.mark_dirty_all();
        let _ = self.render_dirty(canvas);
    }

    fn draw_desktop_icon(&self, canvas: &mut Canvas, x: i32, y: i32, id: WindowId) {
        let hovered = self.hover == HoverTarget::DesktopIcon(id);
        if hovered {
            canvas.fill_rounded_rect(x, y, 72, 74, 12, 0x38BDF8, 42);
            canvas.draw_rounded_outline(x, y, 72, 74, 12, 0x7DD3FC, 110);
        }

        let accent = id.accent();
        canvas.fill_rounded_rect(x + 14, y + 6, 44, 42, 12, 0x0F172A, 215);
        canvas.fill_rounded_rect(x + 14, y + 6, 44, 12, 12, accent, 140);
        canvas.draw_rounded_outline(x + 14, y + 6, 44, 42, 12, accent, 190);

        let badge = id.badge();
        let bx = x + 14 + (44 - badge.len() as i32 * GLYPH_W as i32) / 2;
        canvas.draw_text(bx, y + 24, badge, 0xF8FAFC);

        let label = match id {
            WindowId::Terminal => "Terminal",
            WindowId::SysInfo => "Monitor",
            WindowId::About => "Hakkinda",
        };
        let lx = x + (72 - label.len() as i32 * GLYPH_W as i32) / 2;
        canvas.draw_text(lx, y + 56, label, 0xE2E8F0);
    }

    fn draw_dock_and_tray(&self, canvas: &mut Canvas, active_id: Option<WindowId>) {
        let dock_w = 276;
        let dock_x = (self.width - dock_w) / 2;
        let dock_y = self.height - DOCK_H - DOCK_MARGIN_B;

        // Centered floating glass dock.
        canvas.draw_soft_shadow(dock_x, dock_y, dock_w, DOCK_H, 16, 4);
        canvas.fill_rounded_rect(dock_x, dock_y, dock_w, DOCK_H, 16, 0x0B1222, 218);
        canvas.draw_rounded_outline(dock_x, dock_y, dock_w, DOCK_H, 16, 0x94A3B8, 85);

        // Crystal Zeld Start button.
        let sx = dock_x + 14;
        let sy = dock_y + 5;
        let start_bg = if self.start_menu_open {
            0x0284C7
        } else if self.hover == HoverTarget::StartBtn {
            0x1E3A5F
        } else {
            0x162238
        };
        canvas.fill_rounded_rect(sx, sy, 38, 38, 11, start_bg, 235);
        canvas.draw_rounded_outline(sx, sy, 38, 38, 11, 0x38BDF8, 150);
        // Original 4-tile Zeld crystal glyph.
        canvas.fill_rect(sx + 11, sy + 11, 7, 7, 0x38BDF8);
        canvas.fill_rect(sx + 20, sy + 11, 7, 7, 0x818CF8);
        canvas.fill_rect(sx + 11, sy + 20, 7, 7, 0x14B8A6);
        canvas.fill_rect(sx + 20, sy + 20, 7, 7, 0x7DD3FC);

        // Divider line.
        canvas.fill_rect_alpha(dock_x + 60, dock_y + 10, 1, DOCK_H - 20, 0x64748B, 110);

        // Dock app icons with active pill indicator underneath.
        for (i, id) in [WindowId::Terminal, WindowId::SysInfo, WindowId::About]
            .into_iter()
            .enumerate()
        {
            let ax = dock_x + 70 + (i as i32) * 58;
            let ay = dock_y + 5;
            let win = self.windows.iter().find(|w| w.id == id);
            let is_open = win.is_some_and(|w| w.open);
            let is_active = active_id == Some(id);
            let is_hover = self.hover == HoverTarget::DockApp(id);

            let bg = if is_active {
                0x1E3A5F
            } else if is_hover {
                0x24344D
            } else {
                0x131D31
            };
            canvas.fill_rounded_rect(ax, ay, 44, 38, 11, bg, 230);
            let border_alpha = if is_active { 190 } else { 70 };
            canvas.draw_rounded_outline(ax, ay, 44, 38, 11, id.accent(), border_alpha);

            let badge = id.badge();
            let bx = ax + (44 - badge.len() as i32 * GLYPH_W as i32) / 2;
            canvas.draw_text(bx, ay + 14, badge, 0xF8FAFC);

            if is_open {
                let bar_w = if is_active { 18 } else { 8 };
                let bar_x = ax + (44 - bar_w) / 2;
                let bar_color = if is_active { 0x38BDF8 } else { 0x94A3B8 };
                canvas.fill_rounded_rect(bar_x, dock_y + DOCK_H - 5, bar_w, 3, 1, bar_color, 255);
            }
        }

        // Right floating system telemetry pill (Linux/Win11 style).
        let mins = (self.uptime_secs / 60) % 100;
        let secs = self.uptime_secs % 60;
        let tray = format!(
            "CPU:{}  {}M  {:02}:{:02}",
            self.snapshot.online_cpus, self.snapshot.free_ram_mib, mins, secs
        );
        let pill_w = (tray.len() as i32 * GLYPH_W as i32) + 38;
        let pill_x = self.width - pill_w - 14;
        if pill_x > dock_x + dock_w + 12 {
            canvas.draw_soft_shadow(pill_x, dock_y + 4, pill_w, DOCK_H - 8, 14, 3);
            canvas.fill_rounded_rect(pill_x, dock_y + 4, pill_w, DOCK_H - 8, 14, 0x0B1222, 212);
            canvas.draw_rounded_outline(pill_x, dock_y + 4, pill_w, DOCK_H - 8, 14, 0x64748B, 85);
            canvas.fill_circle_aa(pill_x + 15, dock_y + DOCK_H / 2, 4, 0x22C55E, 255);
            canvas.draw_text(pill_x + 26, dock_y + 20, &tray, 0xE2E8F0);
        }
    }

    fn draw_start_menu(&self, canvas: &mut Canvas) {
        let mx = (self.width - START_MENU_W) / 2;
        let my = self.height - DOCK_H - DOCK_MARGIN_B - START_MENU_H - 10;

        canvas.draw_soft_shadow(mx, my, START_MENU_W, START_MENU_H, 16, 5);
        canvas.fill_rounded_rect(mx, my, START_MENU_W, START_MENU_H, 16, 0x0D1528, 232);
        canvas.draw_rounded_outline(mx, my, START_MENU_W, START_MENU_H, 16, 0x38BDF8, 130);

        // Search-style header pill.
        canvas.fill_rounded_rect(mx + 14, my + 14, START_MENU_W - 28, 34, 10, 0x16223A, 240);
        canvas.draw_rounded_outline(mx + 14, my + 14, START_MENU_W - 28, 34, 10, 0x334155, 160);
        canvas.draw_text(mx + 26, my + 27, "Zeld OS 0.2  |  Uygulamalar", 0x94A3B8);

        let items = [
            (72, WindowId::Terminal, "Zeld Terminal", "Komut satiri"),
            (116, WindowId::SysInfo, "Sistem Monitoru", "RAM, Heap, APIC"),
            (
                160,
                WindowId::About,
                "Zeld OS Hakkinda",
                "Cekirdek & lisans",
            ),
        ];
        for (dy, id, title, sub) in items {
            let hovered = self.hover == HoverTarget::StartItem(id);
            let row_bg = if hovered { 0x1E3A5F } else { 0x152036 };
            canvas.fill_rounded_rect(mx + 14, my + dy, START_MENU_W - 28, 38, 10, row_bg, 225);
            if hovered {
                canvas.draw_rounded_outline(
                    mx + 14,
                    my + dy,
                    START_MENU_W - 28,
                    38,
                    10,
                    id.accent(),
                    170,
                );
            }
            canvas.fill_rounded_rect(mx + 22, my + dy + 7, 26, 24, 7, id.accent(), 220);
            canvas.draw_text(mx + 56, my + dy + 8, title, 0xF8FAFC);
            canvas.draw_text(mx + 56, my + dy + 22, sub, 0x94A3B8);
        }

        // Bottom session strip.
        canvas.fill_rect_alpha(
            mx + 14,
            my + START_MENU_H - 42,
            START_MENU_W - 28,
            1,
            0x334155,
            140,
        );
        canvas.fill_circle_aa(mx + 28, my + START_MENU_H - 22, 9, 0x0284C7, 255);
        canvas.draw_text(mx + 25, my + START_MENU_H - 26, "Z", 0xFFFFFF);
        canvas.draw_text(
            mx + 46,
            my + START_MENU_H - 26,
            "zeld@os  (x86_64)",
            0xCBD5E1,
        );
    }

    fn draw_window(&self, canvas: &mut Canvas, win: Window, active: bool) {
        canvas.draw_soft_shadow(win.x, win.y, win.w, win.h, 12, 5);
        let body_alpha = if active { 232 } else { 210 };
        canvas.fill_rounded_rect(win.x, win.y, win.w, win.h, 12, 0x0D1424, body_alpha);

        let title_bg = if active { 0x172947 } else { 0x121B2E };
        canvas.fill_rounded_rect(win.x, win.y, win.w, TITLEBAR_H, 12, title_bg, 242);
        canvas.fill_rect_alpha(win.x, win.y + TITLEBAR_H - 8, win.w, 8, title_bg, 242);
        canvas.fill_rect_alpha(win.x + 1, win.y + TITLEBAR_H, win.w - 2, 1, 0x475569, 95);

        let border = if active { 0x38BDF8 } else { 0x334155 };
        let border_alpha = if active { 145 } else { 90 };
        canvas.draw_rounded_outline(win.x, win.y, win.w, win.h, 12, border, border_alpha);

        // Accent dot + title.
        canvas.fill_circle_aa(win.x + 16, win.y + TITLEBAR_H / 2, 5, win.id.accent(), 255);
        canvas.draw_text(win.x + 28, win.y + 13, win.id.title(), 0xF8FAFC);

        // Round Linux/modern window buttons: Minimize (amber) + Close (coral red).
        let cy = win.y + TITLEBAR_H / 2;
        let min_cx = win.x + win.w - 44;
        let close_cx = win.x + win.w - 20;
        let min_col = if self.hover == HoverTarget::MinBtn(win.id) {
            0xFBBF24
        } else {
            0x475569
        };
        let close_col = if self.hover == HoverTarget::CloseBtn(win.id) {
            0xEF4444
        } else {
            0xDC2626
        };
        canvas.fill_circle_aa(min_cx, cy, BTN_R, min_col, 240);
        canvas.fill_rect(min_cx - 4, cy, 8, 2, 0xF8FAFC);
        canvas.fill_circle_aa(close_cx, cy, BTN_R, close_col, 240);
        canvas.draw_text(close_cx - 3, cy - 4, "x", 0xFFFFFF);

        let bx = win.x + 16;
        let by = win.y + TITLEBAR_H + 14;
        match win.id {
            WindowId::Terminal => {
                canvas.fill_rounded_rect(
                    win.x + 6,
                    win.y + TITLEBAR_H + 4,
                    win.w - 12,
                    win.h - TITLEBAR_H - 10,
                    8,
                    0x060A13,
                    235,
                );
                let line_step = (GLYPH_H + 7) as i32;
                let max_visible = ((win.h - TITLEBAR_H - 42) / line_step).max(1) as usize;
                let start = self.term_lines.len().saturating_sub(max_visible);
                let mut ly = by;
                for line in &self.term_lines[start..] {
                    let color = if line.starts_with("zeld@os") {
                        0x38BDF8
                    } else if line.starts_with(" /") || line.starts_with(" \\") {
                        0x14B8A6
                    } else {
                        0xCBD5E1
                    };
                    canvas.draw_text(bx, ly, line, color);
                    ly += line_step;
                }
                let prompt = format!("zeld@os ~ $ {}_", self.term_input);
                canvas.draw_text(bx, ly, &prompt, 0x4ADE80);
            }
            WindowId::SysInfo => {
                let used_ram = self
                    .snapshot
                    .total_ram_mib
                    .saturating_sub(self.snapshot.free_ram_mib);
                let ram_pct = (used_ram * 100)
                    .checked_div(self.snapshot.total_ram_mib)
                    .unwrap_or(0)
                    .min(100) as i32;
                let used_heap = self
                    .snapshot
                    .heap_total_kib
                    .saturating_sub(self.snapshot.heap_free_kib);
                let heap_pct = (used_heap * 100)
                    .checked_div(self.snapshot.heap_total_kib)
                    .unwrap_or(0)
                    .min(100) as i32;
                let bar_w = win.w - 32;

                canvas.draw_text(
                    bx,
                    by,
                    &format!(
                        "RAM ({used_ram}/{} MiB) - %{ram_pct}",
                        self.snapshot.total_ram_mib
                    ),
                    0xE2E8F0,
                );
                self.draw_progress_bar(
                    canvas,
                    Rect::new(bx, by + 14, bar_w, 12),
                    ram_pct,
                    0x38BDF8,
                );

                canvas.draw_text(
                    bx,
                    by + 38,
                    &format!(
                        "Heap ({used_heap}/{} KiB) - %{heap_pct}",
                        self.snapshot.heap_total_kib
                    ),
                    0xE2E8F0,
                );
                self.draw_progress_bar(
                    canvas,
                    Rect::new(bx, by + 52, bar_w, 12),
                    heap_pct,
                    0x14B8A6,
                );

                let rows = [
                    "Sistem  : Zeld OS 0.2.0 (x86_64)".to_owned(),
                    format!("CPU     : {} cekirdek aktif", self.snapshot.online_cpus),
                    format!(
                        "Ekran   : {}x{} GOP",
                        self.snapshot.fb_width, self.snapshot.fb_height
                    ),
                    format!("LAPIC   : 0x{:x}", self.snapshot.lapic_addr),
                    format!("IOAPIC  : {} IRQ hatti", self.snapshot.ioapic_redirs),
                    format!("Sure    : {} sn", self.uptime_secs),
                ];
                for (i, row) in rows.iter().enumerate() {
                    canvas.draw_text(bx, by + 82 + (i as i32) * 22, row, 0xCBD5E1);
                }
            }
            WindowId::About => {
                canvas.fill_rounded_rect(bx, by, 44, 44, 12, 0x0284C7, 235);
                canvas.draw_text_scaled(bx + 14, by + 14, "Z", 0xFFFFFF, 2);
                canvas.draw_text(bx + 56, by + 8, "Zeld OS 0.2.0 Aurora", 0x38BDF8);
                canvas.draw_text(bx + 56, by + 26, "Ozgun Rust Mikrocekirdek", 0xE2E8F0);

                let lines = [
                    "Lisans : MIT OR Apache-2.0 (Acik Kaynak)",
                    "Mimari : UEFI + W^X Paging + APIC + PS/2",
                    "Motor  : Alpha Glass + Dirty-Rect Compositor",
                    "Ipucu  : Basliktan surukleyin, [-] kucultun",
                ];
                for (i, line) in lines.iter().enumerate() {
                    canvas.draw_text(bx, by + 64 + (i as i32) * 22, line, 0xCBD5E1);
                }
            }
        }
    }

    fn draw_progress_bar(&self, canvas: &mut Canvas, rect: Rect, pct: i32, color: u32) {
        let r = rect.h / 2;
        canvas.fill_rounded_rect(rect.x, rect.y, rect.w, rect.h, r, 0x1E293B, 220);
        let fill_w = ((rect.w * pct.clamp(0, 100)) / 100).max(rect.h);
        canvas.fill_rounded_rect(rect.x, rect.y, fill_w, rect.h, r, color, 240);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_snapshot() -> SystemSnapshot {
        SystemSnapshot {
            total_ram_mib: 512,
            free_ram_mib: 468,
            heap_total_kib: 16384,
            heap_free_kib: 12000,
            online_cpus: 1,
            fb_width: 1024,
            fb_height: 768,
            lapic_addr: 0xFEE0_0000,
            ioapic_redirs: 24,
        }
    }

    #[test]
    fn desktop_drags_minimizes_restores_and_runs_neofetch() {
        let mut desktop = DesktopState::new(1024, 768, test_snapshot());
        let mut canvas = Canvas::new(1024, 768);
        assert!(desktop.render_dirty(&mut canvas).is_some());
        assert!(!desktop.is_dirty());

        // Type `neofetch` + Enter into Zeld Terminal.
        for ch in "neofetch".chars() {
            desktop.handle_key(KeyEvent::Char(ch));
        }
        desktop.handle_key(KeyEvent::Enter);
        assert!(
            desktop
                .term_lines
                .iter()
                .any(|line| line.contains("Aurora Glass"))
        );

        // Drag `Terminal` window via title bar.
        let term = *desktop
            .windows
            .iter()
            .find(|w| w.id == WindowId::Terminal)
            .unwrap();
        desktop.mouse_x = term.x + 40;
        desktop.mouse_y = term.y + 12;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
        });
        desktop.handle_mouse(MouseEvent {
            dx: 36,
            dy: 24,
            left: true,
            right: false,
            middle: false,
        });
        let moved = *desktop
            .windows
            .iter()
            .find(|w| w.id == WindowId::Terminal)
            .unwrap();
        assert_eq!(moved.x, term.x + 36);
        assert_eq!(moved.y, term.y + 24);
        assert!(desktop.is_dirty());

        // Release mouse, then click minimize button.
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: false,
            right: false,
            middle: false,
        });
        desktop.mouse_x = moved.x + moved.w - 44;
        desktop.mouse_y = moved.y + TITLEBAR_H / 2;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
        });
        assert!(!desktop.is_visible(WindowId::Terminal));
    }

    #[test]
    fn start_menu_toggles_and_launches_about_window() {
        let mut desktop = DesktopState::new(1024, 768, test_snapshot());
        assert!(!desktop.start_menu_open);

        // Click centered Start button in dock.
        let dock_x = (1024 - 276) / 2;
        let dock_y = 768 - DOCK_H - DOCK_MARGIN_B;
        desktop.mouse_x = dock_x + 28;
        desktop.mouse_y = dock_y + 20;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
        });
        assert!(desktop.start_menu_open);

        // Release, then click "Zeld OS Hakkinda" item (dy=160..198).
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: false,
            right: false,
            middle: false,
        });
        let mx = (1024 - START_MENU_W) / 2;
        let my = dock_y - START_MENU_H - 10;
        desktop.mouse_x = mx + 60;
        desktop.mouse_y = my + 175;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
        });
        assert!(!desktop.start_menu_open);
        assert!(desktop.is_visible(WindowId::About));
    }
}
