//! Windows-inspired original Zeld OS desktop shell with taskbar, start menu,
//! draggable windows, interactive `Zeld Terminal`, `Sistem Bilgisi`, and `Hakkinda`.

extern crate alloc;

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::drivers::ps2::{KeyEvent, MouseEvent};

use super::canvas::Canvas;
use super::font::{GLYPH_H, GLYPH_W};

const TASKBAR_H: i32 = 40;
const TITLEBAR_H: i32 = 28;
const CLOSE_BTN_W: i32 = 26;
const START_BTN_W: i32 = 96;
const START_MENU_W: i32 = 220;
const START_MENU_H: i32 = 152;
const MAX_TERM_LINES: usize = 16;

/// Hardware and memory telemetry displayed in the taskbar and `Sistem Bilgisi`.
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
            Self::SysInfo => "Sistem Bilgisi",
            Self::About => "Zeld OS Hakkinda",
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
}

/// Full interactive desktop compositor state.
pub struct DesktopState {
    width: i32,
    height: i32,
    snapshot: SystemSnapshot,
    windows: Vec<Window>,
    start_menu_open: bool,
    mouse_x: i32,
    mouse_y: i32,
    prev_left: bool,
    dragging: Option<(WindowId, i32, i32)>,
    term_lines: Vec<String>,
    term_input: String,
    uptime_secs: u64,
    dirty: bool,
}

impl DesktopState {
    /// Creates the initial desktop layout with `Zeld Terminal` and `Sistem Bilgisi` open.
    #[must_use]
    pub fn new(width: usize, height: usize, snapshot: SystemSnapshot) -> Self {
        let w = width.max(640) as i32;
        let h = height.max(480) as i32;

        let term_w = 560.min(w - 140);
        let term_h = 340.min(h - TASKBAR_H - 60);
        let info_w = 390.min(w - 180);
        let info_h = 280.min(h - TASKBAR_H - 80);

        let windows = vec![
            Window {
                id: WindowId::About,
                x: (w - 420).max(40) / 2,
                y: (h - TASKBAR_H - 220).max(40) / 2,
                w: 420,
                h: 210,
                open: false,
            },
            Window {
                id: WindowId::SysInfo,
                x: (w - info_w - 28).max(120),
                y: 44,
                w: info_w,
                h: info_h,
                open: true,
            },
            Window {
                id: WindowId::Terminal,
                x: 112,
                y: 68,
                w: term_w,
                h: term_h,
                open: true,
            },
        ];

        let term_lines = vec![
            "Zeld OS 0.1.0 (x86_64 Rust Microkernel)".to_owned(),
            "Komutlar icin 'help' yazin. Pencere basliklarindan surukleyebilirsiniz.".to_owned(),
            String::new(),
        ];

        Self {
            width: w,
            height: h,
            snapshot,
            windows,
            start_menu_open: false,
            mouse_x: w / 2,
            mouse_y: h / 2,
            prev_left: false,
            dragging: None,
            term_lines,
            term_input: String::new(),
            uptime_secs: 0,
            dirty: true,
        }
    }

    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Updates uptime counter (in seconds) and marks the taskbar dirty if changed.
    pub fn set_uptime_secs(&mut self, secs: u64) {
        if secs != self.uptime_secs {
            self.uptime_secs = secs;
            self.dirty = true;
        }
    }

    /// Processes one keyboard event and updates terminal / start menu state.
    pub fn handle_key(&mut self, key: KeyEvent) {
        match key {
            KeyEvent::Escape => {
                if self.start_menu_open {
                    self.start_menu_open = false;
                    self.dirty = true;
                }
            }
            KeyEvent::Backspace => {
                if self.is_window_open(WindowId::Terminal) && self.term_input.pop().is_some() {
                    self.dirty = true;
                }
            }
            KeyEvent::Enter => {
                if self.is_window_open(WindowId::Terminal) {
                    let cmd = core::mem::take(&mut self.term_input);
                    self.bring_to_front(WindowId::Terminal);
                    self.push_term_line(format!("zeld> {cmd}"));
                    self.execute_command(&cmd);
                    self.dirty = true;
                }
            }
            KeyEvent::Tab => {
                if self.is_window_open(WindowId::Terminal) && self.term_input.len() < 56 {
                    self.term_input.push_str("  ");
                    self.dirty = true;
                }
            }
            KeyEvent::Char(ch) => {
                if self.is_window_open(WindowId::Terminal) && self.term_input.len() < 58 {
                    self.term_input.push(ch);
                    self.dirty = true;
                }
            }
        }
    }

    /// Processes relative mouse movement and left-button clicks / drags.
    pub fn handle_mouse(&mut self, ev: MouseEvent) {
        let new_x = (self.mouse_x + i32::from(ev.dx)).clamp(0, self.width - 1);
        let new_y = (self.mouse_y + i32::from(ev.dy)).clamp(0, self.height - 1);
        if new_x != self.mouse_x || new_y != self.mouse_y {
            self.mouse_x = new_x;
            self.mouse_y = new_y;
            self.dirty = true;
        }

        let pressed = ev.left && !self.prev_left;
        let released = !ev.left && self.prev_left;
        self.prev_left = ev.left;

        if released && self.dragging.take().is_some() {
            self.dirty = true;
        }

        if ev.left
            && let Some((win_id, off_x, off_y)) = self.dragging
            && let Some(win) = self.windows.iter_mut().find(|w| w.id == win_id)
        {
            let max_x = (self.width - win.w).max(0);
            let max_y = (self.height - TASKBAR_H - TITLEBAR_H).max(0);
            win.x = (self.mouse_x - off_x).clamp(0, max_x);
            win.y = (self.mouse_y - off_y).clamp(0, max_y);
            self.dirty = true;
        }

        if pressed {
            self.on_left_click(self.mouse_x, self.mouse_y);
        }
    }

    fn on_left_click(&mut self, px: i32, py: i32) {
        let taskbar_y = self.height - TASKBAR_H;

        // 1. Start button in bottom-left taskbar.
        if py >= taskbar_y && px < START_BTN_W {
            self.start_menu_open = !self.start_menu_open;
            self.dirty = true;
            return;
        }

        // 2. Start menu items (if open).
        if self.start_menu_open {
            let menu_y = taskbar_y - START_MENU_H;
            if (6..6 + START_MENU_W).contains(&px) && (menu_y..taskbar_y).contains(&py) {
                let rel_y = py - menu_y;
                let target = if (40..74).contains(&rel_y) {
                    Some(WindowId::Terminal)
                } else if (76..110).contains(&rel_y) {
                    Some(WindowId::SysInfo)
                } else if (112..146).contains(&rel_y) {
                    Some(WindowId::About)
                } else {
                    None
                };
                if let Some(id) = target {
                    self.open_and_focus(id);
                }
                self.start_menu_open = false;
                self.dirty = true;
                return;
            }
            self.start_menu_open = false;
            self.dirty = true;
        }

        // 3. Taskbar window buttons.
        if py >= taskbar_y {
            let open_ids: Vec<WindowId> = self
                .windows
                .iter()
                .filter(|w| w.open)
                .map(|w| w.id)
                .collect();
            let mut tx = START_BTN_W + 10;
            for id in open_ids {
                if px >= tx && px < tx + 136 {
                    self.bring_to_front(id);
                    self.dirty = true;
                    return;
                }
                tx += 142;
            }
            return;
        }

        // 4. Floating windows from topmost to bottommost.
        for idx in (0..self.windows.len()).rev() {
            let win = self.windows[idx];
            if !win.open {
                continue;
            }
            if px >= win.x && px < win.x + win.w && py >= win.y && py < win.y + win.h {
                let close_x0 = win.x + win.w - CLOSE_BTN_W - 2;
                if py < win.y + TITLEBAR_H && px >= close_x0 {
                    self.windows[idx].open = false;
                    self.dragging = None;
                    self.dirty = true;
                    return;
                }
                self.bring_to_front(win.id);
                if py < win.y + TITLEBAR_H {
                    self.dragging = Some((win.id, px - win.x, py - win.y));
                }
                self.dirty = true;
                return;
            }
        }

        // 5. Desktop icons on the left column.
        for (slot, id) in [WindowId::Terminal, WindowId::SysInfo, WindowId::About]
            .into_iter()
            .enumerate()
        {
            let ix = 18;
            let iy = 22 + (slot as i32) * 86;
            if px >= ix && px < ix + 72 && py >= iy && py < iy + 70 {
                self.open_and_focus(id);
                self.dirty = true;
                return;
            }
        }
    }

    fn execute_command(&mut self, raw: &str) {
        let cmd = raw.trim();
        if cmd.is_empty() {
            return;
        }
        if cmd == "help" {
            self.push_term_line("Komutlar: help, info, mem, uptime, clear,".to_owned());
            self.push_term_line("  echo <metin>, open info, open about".to_owned());
        } else if cmd == "info" {
            let cpus = self.snapshot.online_cpus;
            let w = self.snapshot.fb_width;
            let h = self.snapshot.fb_height;
            self.push_term_line(format!(
                "Zeld OS v0.1 | x86_64 | CPU: {cpus} | GOP: {w}x{h}"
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
            let s = self.uptime_secs;
            self.push_term_line(format!("Calisma suresi: {s} saniye"));
        } else if cmd == "clear" {
            self.term_lines.clear();
        } else if let Some(rest) = cmd.strip_prefix("echo ") {
            self.push_term_line(rest.to_owned());
        } else if cmd == "open info" {
            self.open_and_focus(WindowId::SysInfo);
            self.push_term_line("Sistem Bilgisi acildi.".to_owned());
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

    fn is_window_open(&self, id: WindowId) -> bool {
        self.windows.iter().any(|w| w.id == id && w.open)
    }

    fn open_and_focus(&mut self, id: WindowId) {
        if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
            win.open = true;
        }
        self.bring_to_front(id);
    }

    fn bring_to_front(&mut self, id: WindowId) {
        if let Some(pos) = self.windows.iter().position(|w| w.id == id) {
            let win = self.windows.remove(pos);
            self.windows.push(win);
        }
    }

    /// Renders the complete desktop, open windows, taskbar, start menu, and cursor into `canvas`.
    pub fn render(&mut self, canvas: &mut Canvas) {
        let taskbar_y = self.height - TASKBAR_H;

        // 1. Original deep cobalt-slate gradient wallpaper + corner watermark.
        canvas.fill_gradient_v(0, 0, self.width, taskbar_y, 0x0B1528, 0x16325B);
        canvas.draw_text_scaled(self.width - 140, taskbar_y - 34, "ZELD OS", 0x264B7A, 2);

        // 2. Desktop icons.
        self.draw_desktop_icon(canvas, 18, 22, 0x0284C7, ">_", "Terminal");
        self.draw_desktop_icon(canvas, 18, 108, 0x0EA5E9, "SYS", "Sistem");
        self.draw_desktop_icon(canvas, 18, 194, 0x14B8A6, "Z!", "Hakkinda");

        // 3. Windows in z-order.
        let active_id = self.windows.iter().rfind(|w| w.open).map(|w| w.id);
        for win in &self.windows {
            if win.open {
                let is_active = active_id == Some(win.id);
                self.draw_window(canvas, *win, is_active);
            }
        }

        // 4. Bottom Windows-style taskbar.
        canvas.fill_rect(0, taskbar_y, self.width, TASKBAR_H, 0x0F172A);
        canvas.fill_rect(0, taskbar_y, self.width, 1, 0x38BDF8);

        let start_bg = if self.start_menu_open {
            0x0284C7
        } else {
            0x1E293B
        };
        canvas.fill_rect(4, taskbar_y + 5, START_BTN_W - 8, TASKBAR_H - 10, start_bg);
        canvas.draw_rect_outline(4, taskbar_y + 5, START_BTN_W - 8, TASKBAR_H - 10, 0x38BDF8);
        canvas.draw_text(16, taskbar_y + 16, "[Z] Zeld", 0xF8FAFC);

        let mut tx = START_BTN_W + 10;
        for win in &self.windows {
            if !win.open {
                continue;
            }
            let is_active = active_id == Some(win.id);
            let tab_bg = if is_active { 0x1E3A5F } else { 0x162032 };
            let tab_border = if is_active { 0x38BDF8 } else { 0x334155 };
            canvas.fill_rect(tx, taskbar_y + 5, 136, TASKBAR_H - 10, tab_bg);
            canvas.draw_rect_outline(tx, taskbar_y + 5, 136, TASKBAR_H - 10, tab_border);
            let label = match win.id {
                WindowId::Terminal => "Terminal",
                WindowId::SysInfo => "Sistem Bilgisi",
                WindowId::About => "Hakkinda",
            };
            canvas.draw_text(tx + 10, taskbar_y + 16, label, 0xE2E8F0);
            tx += 142;
        }

        // System tray clock & hardware summary on right side.
        let mins = (self.uptime_secs / 60) % 100;
        let secs = self.uptime_secs % 60;
        let tray = format!(
            "CPU:{} {}M {:02}:{:02}",
            self.snapshot.online_cpus, self.snapshot.free_ram_mib, mins, secs
        );
        let tray_x = (self.width - (tray.len() as i32 * GLYPH_W as i32) - 16).max(tx + 8);
        canvas.draw_text(tray_x, taskbar_y + 16, &tray, 0x94A3B8);

        // 5. Start menu overlay.
        if self.start_menu_open {
            self.draw_start_menu(canvas, taskbar_y);
        }

        // 6. Hardware arrow cursor always on top.
        canvas.draw_cursor(self.mouse_x, self.mouse_y);
        self.dirty = false;
    }

    fn draw_desktop_icon(
        &self,
        canvas: &mut Canvas,
        x: i32,
        y: i32,
        accent: u32,
        badge: &str,
        label: &str,
    ) {
        canvas.fill_rect(x + 12, y, 48, 44, 0x132642);
        canvas.draw_rect_outline(x + 12, y, 48, 44, accent);
        canvas.fill_rect(x + 12, y, 48, 6, accent);
        let badge_x = x + 12 + (48 - badge.len() as i32 * GLYPH_W as i32) / 2;
        canvas.draw_text(badge_x, y + 20, badge, 0xF8FAFC);

        let label_x = x + (72 - label.len() as i32 * GLYPH_W as i32) / 2;
        canvas.draw_text(label_x, y + 52, label, 0xE2E8F0);
    }

    fn draw_start_menu(&self, canvas: &mut Canvas, taskbar_y: i32) {
        let mx = 6;
        let my = taskbar_y - START_MENU_H;
        canvas.fill_rect(mx, my, START_MENU_W, START_MENU_H, 0x0F172A);
        canvas.draw_rect_outline(mx, my, START_MENU_W, START_MENU_H, 0x38BDF8);
        canvas.fill_rect(mx + 1, my + 1, START_MENU_W - 2, 34, 0x1E3A5F);
        canvas.draw_text(mx + 14, my + 14, "Zeld OS 0.1.0", 0xF8FAFC);

        let items = [
            (40, "Zeld Terminal", 0x38BDF8),
            (76, "Sistem Bilgisi", 0x14B8A6),
            (112, "Zeld OS Hakkinda", 0xF59E0B),
        ];
        for (dy, title, dot) in items {
            canvas.fill_rect(mx + 8, my + dy, START_MENU_W - 16, 30, 0x1E293B);
            canvas.fill_rect(mx + 16, my + dy + 10, 10, 10, dot);
            canvas.draw_text(mx + 34, my + dy + 11, title, 0xF1F5F9);
        }
    }

    fn draw_window(&self, canvas: &mut Canvas, win: Window, active: bool) {
        // Drop shadow + frame.
        canvas.fill_rect(win.x + 4, win.y + 4, win.w, win.h, 0x050914);
        canvas.fill_rect(win.x, win.y, win.w, win.h, 0x0F172A);

        let title_bg = if active { 0x1E3A5F } else { 0x1E293B };
        let border = if active { 0x38BDF8 } else { 0x334155 };
        canvas.fill_rect(win.x, win.y, win.w, TITLEBAR_H, title_bg);
        canvas.draw_rect_outline(win.x, win.y, win.w, win.h, border);
        canvas.draw_text(win.x + 10, win.y + 10, win.id.title(), 0xF8FAFC);

        // Close button [X] at top-right.
        let cx = win.x + win.w - CLOSE_BTN_W - 2;
        let cy = win.y + 3;
        canvas.fill_rect(cx, cy, CLOSE_BTN_W, TITLEBAR_H - 6, 0xDC2626);
        canvas.draw_text(cx + 9, cy + 7, "X", 0xFFFFFF);

        let bx = win.x + 12;
        let by = win.y + TITLEBAR_H + 12;
        match win.id {
            WindowId::Terminal => {
                canvas.fill_rect(
                    win.x + 2,
                    win.y + TITLEBAR_H,
                    win.w - 4,
                    win.h - TITLEBAR_H - 2,
                    0x070B14,
                );
                let line_step = (GLYPH_H + 6) as i32;
                let max_visible = ((win.h - TITLEBAR_H - 36) / line_step).max(1) as usize;
                let start = self.term_lines.len().saturating_sub(max_visible);
                let mut ly = by;
                for line in &self.term_lines[start..] {
                    canvas.draw_text(bx, ly, line, 0xCBD5E1);
                    ly += line_step;
                }
                let prompt = format!("zeld> {}_", self.term_input);
                canvas.draw_text(bx, ly, &prompt, 0x4ADE80);
            }
            WindowId::SysInfo => {
                let lines = [
                    "Isletim Sistemi : Zeld OS 0.1.0".to_owned(),
                    "Mimari          : x86_64 UEFI".to_owned(),
                    format!("Aktif CPU       : {}", self.snapshot.online_cpus),
                    format!(
                        "Fiziksel RAM    : {} / {} MiB bos",
                        self.snapshot.free_ram_mib, self.snapshot.total_ram_mib
                    ),
                    format!(
                        "Kernel Heap     : {} / {} KiB",
                        self.snapshot.heap_free_kib, self.snapshot.heap_total_kib
                    ),
                    format!(
                        "Ekran (GOP)     : {}x{}",
                        self.snapshot.fb_width, self.snapshot.fb_height
                    ),
                    format!("LAPIC Adresi    : 0x{:x}", self.snapshot.lapic_addr),
                    format!("IOAPIC IRQ      : {} hat", self.snapshot.ioapic_redirs),
                    format!("Calisma Suresi  : {} sn", self.uptime_secs),
                ];
                for (i, line) in lines.iter().enumerate() {
                    canvas.draw_text(bx, by + (i as i32) * 20, line, 0xE2E8F0);
                }
            }
            WindowId::About => {
                let lines = [
                    "Zeld OS — Ozgun Rust Mikrocekirdek",
                    "",
                    "Tamamen sifirdan Rust ile yazilmistir.",
                    "Lisans: MIT OR Apache-2.0 (Acik Kaynak)",
                    "Alt Sistem: UEFI + W^X Paging + APIC + PS/2",
                    "",
                    "Baslat menusu veya ikonlarla pencereleri acin.",
                ];
                for (i, line) in lines.iter().enumerate() {
                    let color = if i == 0 { 0x38BDF8 } else { 0xE2E8F0 };
                    canvas.draw_text(bx, by + (i as i32) * 20, line, color);
                }
            }
        }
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
            fb_width: 1280,
            fb_height: 800,
            lapic_addr: 0xFEE0_0000,
            ioapic_redirs: 24,
        }
    }

    #[test]
    fn desktop_opens_closes_drags_windows_and_runs_terminal_commands() {
        let mut desktop = DesktopState::new(1280, 800, test_snapshot());
        let mut canvas = Canvas::new(1280, 800);
        desktop.render(&mut canvas);
        assert!(!desktop.is_dirty());

        // Type `info` + Enter into Zeld Terminal.
        for ch in "info".chars() {
            desktop.handle_key(KeyEvent::Char(ch));
        }
        desktop.handle_key(KeyEvent::Enter);
        assert!(
            desktop
                .term_lines
                .iter()
                .any(|line| line.contains("Zeld OS v0.1"))
        );

        // Open `About` via `open about` command and verify it is open and topmost.
        for ch in "open about".chars() {
            desktop.handle_key(KeyEvent::Char(ch));
        }
        desktop.handle_key(KeyEvent::Enter);
        assert!(desktop.is_window_open(WindowId::About));
        assert_eq!(desktop.windows.last().map(|w| w.id), Some(WindowId::About));

        // Drag `About` window via title bar.
        let about = *desktop
            .windows
            .iter()
            .find(|w| w.id == WindowId::About)
            .unwrap();
        desktop.mouse_x = about.x + 20;
        desktop.mouse_y = about.y + 10;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
        });
        desktop.handle_mouse(MouseEvent {
            dx: 30,
            dy: 20,
            left: true,
            right: false,
            middle: false,
        });
        let moved = *desktop
            .windows
            .iter()
            .find(|w| w.id == WindowId::About)
            .unwrap();
        assert_eq!(moved.x, about.x + 30);
        assert_eq!(moved.y, about.y + 20);
    }

    #[test]
    fn start_menu_toggles_and_launches_about_window() {
        let mut desktop = DesktopState::new(1280, 800, test_snapshot());
        assert!(!desktop.start_menu_open);

        // Click Start button at bottom-left.
        desktop.mouse_x = 20;
        desktop.mouse_y = 800 - 20;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
        });
        assert!(desktop.start_menu_open);

        // Release, then click "Zeld OS Hakkinda" item (rel_y in 112..146).
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: false,
            right: false,
            middle: false,
        });
        desktop.mouse_x = 40;
        desktop.mouse_y = (800 - TASKBAR_H - START_MENU_H) + 125;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
        });
        assert!(!desktop.start_menu_open);
        assert!(desktop.is_window_open(WindowId::About));
    }
}
