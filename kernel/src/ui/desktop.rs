//! Windows 11 & Linux (KDE Plasma / GNOME) inspired Zeld OS Bloom desktop shell.
//! Features a full-width frosted taskbar with centered vector icons, centered
//! Start menu, custom drawn vector app glyphs, and smooth dirty-rect dragging.

extern crate alloc;

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::drivers::ps2::{KeyEvent, MouseEvent};

use super::canvas::{Canvas, Rect, generate_aurora_wallpaper};
use super::font::{GLYPH_H, GLYPH_W};
use super::menu::{MenuAction, MenuState, desktop_menu, taskbar_menu};

const TASKBAR_H: i32 = 48;
const TITLEBAR_H: i32 = 34;
const BTN_R: i32 = 7;
const START_MENU_W: i32 = 420;
const START_MENU_H: i32 = 470;
const START_TILE_Y: i32 = 88;
const START_TILE_STEP: i32 = 88;
const START_TILE_ROW_STEP: i32 = 88;
const START_TILE_W: i32 = 80;
const START_TILE_H: i32 = 84;
const START_REC_Y: i32 = 292;
const START_REC_STEP: i32 = 38;
const START_REC_H: i32 = 34;
const START_REC_W: i32 = 340;
const MAX_TERM_LINES: usize = 13;
const CURSOR_W: i32 = 14;
const CURSOR_H: i32 = 18;
const SHADOW_PAD: i32 = 8;
const FILES_W: i32 = 680;
const FILES_H: i32 = 430;
const FILES_SIDEBAR_W: i32 = 150;
const FILES_HEADER_H: i32 = 34;
const FILES_ROW_H: i32 = 30;
const FILES_SIDEBAR_ROW_H: i32 = 34;
const TAB_STRIP_H: i32 = 30;
const TAB_W: i32 = 170;
const TAB_GAP: i32 = 3;
const DRAG_THRESHOLD: i32 = 3;
const DOUBLE_CLICK_TICKS: u64 = 40;
const WHEEL_STEP: i32 = 2;

/// Mild pointer acceleration: fast flicks travel further, slow aiming stays precise.
#[inline]
fn accelerate_pointer(delta: i32) -> i32 {
    if delta.abs() <= 1 {
        delta
    } else {
        delta + delta.signum() * (delta.abs() / 4).min(6)
    }
}

/// Power action requested from the Start menu or terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Restart,
    Shutdown,
}

/// Hardware and memory telemetry displayed in the taskbar tray and `Sistem Monitoru`.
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
    pub ring3_procs: usize,
    pub ipc_msgs: u64,
}

/// Logical identifier for each built-in desktop window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowId {
    Terminal,
    Files,
    Notepad,
    Calculator,
    Settings,
    TaskManager,
    SysInfo,
    About,
}

/// Stable order used by the dock, desktop icons and Start menu.
const APP_ORDER: [WindowId; 8] = [
    WindowId::Terminal,
    WindowId::Files,
    WindowId::Notepad,
    WindowId::Calculator,
    WindowId::Settings,
    WindowId::TaskManager,
    WindowId::SysInfo,
    WindowId::About,
];

const DOCK_SLOT_W: i32 = 52;
const DOCK_CLUSTER_W: i32 = 56 + APP_ORDER.len() as i32 * DOCK_SLOT_W;

impl WindowId {
    const fn title(self) -> &'static str {
        match self {
            Self::Terminal => "Zeld Terminal",
            Self::Files => "Dosya Gezgini",
            Self::Notepad => "Not Defteri",
            Self::Calculator => "Hesap Makinesi",
            Self::Settings => "Ayarlar",
            Self::TaskManager => "Gorev Yoneticisi",
            Self::SysInfo => "Sistem Monitoru",
            Self::About => "Zeld OS Hakkinda",
        }
    }

    const fn accent(self) -> u32 {
        match self {
            Self::Terminal => 0x0284C7,
            Self::Files => 0xF59E0B,
            Self::Notepad => 0x2563EB,
            Self::Calculator => 0x7C3AED,
            Self::Settings => 0x64748B,
            Self::TaskManager => 0x0D9488,
            Self::SysInfo => 0x0D9488,
            Self::About => 0x2563EB,
        }
    }

    /// Short label used by dock tooltips, Start tiles and desktop icons.
    const fn short_title(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal",
            Self::Files => "Dosyalar",
            Self::Notepad => "Not Defteri",
            Self::Calculator => "Hesap",
            Self::Settings => "Ayarlar",
            Self::TaskManager => "Gorev",
            Self::SysInfo => "Monitor",
            Self::About => "Hakkinda",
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
    PowerBtn(PowerAction),
    CloseBtn(WindowId),
    MinBtn(WindowId),
    DesktopIcon(WindowId),
}

/// Hit-test result used by the double-click state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClickTarget {
    None,
    DesktopIcon(WindowId),
    DockApp(WindowId),
    WindowTitle(WindowId),
    WindowBody(WindowId),
    Taskbar,
}

/// Interactive Zeld Bloom desktop compositor state.
pub struct DesktopState {
    width: i32,
    height: i32,
    snapshot: SystemSnapshot,
    wallpaper: Vec<u32>,
    windows: Vec<Window>,
    start_menu_open: bool,
    pending_power: Option<PowerAction>,
    mouse_x: i32,
    mouse_y: i32,
    prev_left: bool,
    prev_middle: bool,
    hover: HoverTarget,
    dragging: Option<(WindowId, i32, i32)>,
    compositor: super::compositor::Compositor,
    term_lines: Vec<String>,
    term_input: String,
    notepad_filename: String,
    notepad_text: String,
    notepad_dirty: bool,
    notepad_selection: Option<(usize, usize)>,
    notepad_clipboard: String,
    notepad_context_open: bool,
    notepad_context_x: i32,
    notepad_context_y: i32,
    prev_right: bool,
    context_menu: Option<MenuState>,
    single_click_pending: bool,
    last_click_x: i32,
    last_click_y: i32,
    start_search: String,
    files_esp_entries: Vec<(String, bool)>,
    files_section: usize,
    files_selected: usize,
    calc_display: String,
    calc_acc: i64,
    calc_pending: Option<char>,
    calc_fresh: bool,
    settings_tab: usize,
    task_tab: usize,
    term_tabs: Vec<String>,
    term_active: usize,
    files_tabs: Vec<String>,
    files_active: usize,
    notepad_tabs: Vec<(String, String, bool)>,
    notepad_active: usize,
    icon_scale: i32,
    icon_positions: [(i32, i32); APP_ORDER.len()],
    files_sort: u8,
    last_file_click: Option<(usize, u64)>,
    uptime_secs: u64,
    dirty_rect: Option<Rect>,
    tick_now: u64,
    last_click_tick: u64,
    last_click_target: ClickTarget,
    pending_drag: Option<(WindowId, i32, i32, i32, i32)>,
    file_drag: Option<(usize, i32, i32, bool)>,
    icon_drag: Option<(WindowId, i32, i32, bool)>,
}

impl DesktopState {
    /// Current desktop-icon cell size `(width, height)` for the active scale.
    #[must_use]
    fn icon_cell(&self) -> (i32, i32) {
        if self.icon_scale >= 2 {
            (150, 116)
        } else {
            (92, 70)
        }
    }

    /// Top-left corner of desktop icon `slot`; honours drag-repositioning.
    #[must_use]
    fn icon_origin(&self, slot: usize) -> (i32, i32) {
        self.icon_positions
            .get(slot)
            .copied()
            .unwrap_or_else(|| self.default_icon_pos(slot))
    }

    /// Grid position for `slot` at the active icon scale (two columns).
    #[must_use]
    fn default_icon_pos(&self, slot: usize) -> (i32, i32) {
        let (cell_w, cell_h) = self.icon_cell();
        let col = (slot / 4) as i32;
        let row = (slot % 4) as i32;
        (14 + col * (cell_w + 12), 16 + row * (cell_h + 10))
    }

    /// Snaps every desktop icon back onto the grid.
    fn arrange_icons(&mut self) {
        for slot in 0..APP_ORDER.len() {
            self.icon_positions[slot] = self.default_icon_pos(slot);
        }
        self.mark_dirty_rect(Rect::new(0, 0, self.width, self.height));
    }

    /// Switches the desktop between large (2) and small (1) icons.
    fn set_icon_scale(&mut self, scale: i32) {
        let scale = if scale >= 2 { 2 } else { 1 };
        if self.icon_scale != scale {
            self.icon_scale = scale;
            self.arrange_icons();
        }
        self.mark_dirty_rect(Rect::new(0, 0, self.width, self.height));
    }

    /// Creates the modern desktop layout scaled cleanly for `width x height` (800x600+).
    #[must_use]
    pub fn new(width: usize, height: usize, snapshot: SystemSnapshot) -> Self {
        let w = width.max(640) as i32;
        let h = height.max(480) as i32;
        let wallpaper = generate_aurora_wallpaper(w as usize, h as usize);

        let term_w = 540.min(w - 150);
        let term_h = 350.min(h - TASKBAR_H - 72);
        let info_w = 356.min(w - 170);
        let info_h = 316.min(h - TASKBAR_H - 80);

        let windows = vec![
            Window {
                id: WindowId::About,
                x: (w - 376).max(40) / 2,
                y: (h - TASKBAR_H - 224).max(40) / 2,
                w: 376,
                h: 214,
                open: false,
                minimized: false,
            },
            Window {
                id: WindowId::SysInfo,
                x: (w - info_w - 18).max(120),
                y: 34,
                w: info_w,
                h: info_h,
                open: false,
                minimized: false,
            },
            Window {
                id: WindowId::Terminal,
                x: 96,
                y: 44,
                w: term_w,
                h: term_h,
                open: false,
                minimized: false,
            },
            Window {
                id: WindowId::Files,
                x: ((w - FILES_W) / 2 + 24).max(20),
                y: 96,
                w: FILES_W.min(w - 40),
                h: FILES_H.min(h - TASKBAR_H - 96),
                open: false,
                minimized: false,
            },
            Window {
                id: WindowId::Notepad,
                x: (w - 560).max(40) / 2,
                y: 70,
                w: 560.min(w - 40),
                h: 380.min(h - TASKBAR_H - 90),
                open: false,
                minimized: false,
            },
            Window {
                id: WindowId::Calculator,
                x: (w - 300) / 2 + 40,
                y: 150,
                w: 300.min(w - 40),
                h: 360.min(h - TASKBAR_H - 90),
                open: false,
                minimized: false,
            },
            Window {
                id: WindowId::Settings,
                x: (w - 640).max(30) / 2,
                y: 60,
                w: 640.min(w - 40),
                h: 440.min(h - TASKBAR_H - 80),
                open: false,
                minimized: false,
            },
            Window {
                id: WindowId::TaskManager,
                x: (w - 580).max(30) / 2,
                y: 80,
                w: 580.min(w - 40),
                h: 400.min(h - TASKBAR_H - 80),
                open: false,
                minimized: false,
            },
        ];

        let term_lines = vec![
            "Zeld OS 0.2.0 Bloom (x86_64 Rust)".to_owned(),
            "Komutlar: help, neofetch, info, mem".to_owned(),
            String::new(),
        ];
        let mut compositor = super::compositor::Compositor::new();
        for (index, window) in windows.iter().enumerate() {
            if window.open {
                compositor.add(
                    super::compositor::SurfaceId(index as u32 + 1),
                    window.bounds(),
                );
            }
        }

        Self {
            width: w,
            height: h,
            snapshot,
            wallpaper,
            windows,
            start_menu_open: false,
            pending_power: None,
            mouse_x: w / 2,
            mouse_y: h / 2,
            prev_left: false,
            prev_middle: false,
            hover: HoverTarget::None,
            dragging: None,
            compositor,
            term_lines,
            term_input: String::new(),
            notepad_filename: "notlar.txt".to_owned(),
            notepad_text: "Zeld Not Defteri\n\nYeni notunu yaz...".to_owned(),
            notepad_dirty: false,
            notepad_selection: None,
            notepad_clipboard: String::new(),
            notepad_context_open: false,
            notepad_context_x: 0,
            notepad_context_y: 0,
            prev_right: false,
            context_menu: None,
            single_click_pending: false,
            last_click_x: -1000,
            last_click_y: -1000,
            start_search: String::new(),
            files_esp_entries: Vec::new(),
            files_section: 1,
            files_selected: 0,
            calc_display: String::from("0"),
            calc_acc: 0,
            calc_pending: None,
            calc_fresh: true,
            settings_tab: 0,
            task_tab: 0,
            term_tabs: vec![String::from("Terminal 1")],
            term_active: 0,
            files_tabs: vec![String::from("ESP (/esp)")],
            files_active: 0,
            notepad_tabs: vec![(
                "notlar.txt".to_owned(),
                "Zeld Not Defteri\n\nYeni notunu yaz...".to_owned(),
                false,
            )],
            notepad_active: 0,
            icon_scale: 2,
            icon_positions: [
                (14, 16),
                (176, 16),
                (14, 142),
                (176, 142),
                (14, 268),
                (176, 268),
                (14, 394),
                (176, 394),
            ],
            files_sort: 0,
            last_file_click: None,
            uptime_secs: 0,
            dirty_rect: Some(Rect::new(0, 0, w, h)),
            tick_now: 0,
            last_click_tick: 0,
            last_click_target: ClickTarget::None,
            pending_drag: None,
            file_drag: None,
            icon_drag: None,
        }
    }

    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty_rect.is_some()
    }

    #[must_use]
    pub fn compositor_stats(&self) -> super::compositor::CompositorStats {
        self.compositor.stats()
    }

    /// Advances the 100 Hz desktop clock at a 60 Hz-frame cadence.
    /// `frame_tick` should be the monotonic APIC tick count.
    pub fn tick_compositor(&mut self, frame_tick: u64) {
        self.tick_now = frame_tick;
        if frame_tick % 6 == 0 {
            if self.dragging.is_none() {
                let new_hover = self.hit_hover(self.mouse_x, self.mouse_y);
                if new_hover != self.hover {
                    self.hover = new_hover;
                    self.mark_dirty_rect(self.taskbar_center_bounds());
                    if self.start_menu_open {
                        self.mark_dirty_rect(self.start_menu_bounds());
                    }
                    for idx in 0..self.windows.len() {
                        let w = self.windows[idx];
                        if w.open && !w.minimized {
                            self.mark_dirty_rect(Rect::new(w.x + w.w - 60, w.y, 60, TITLEBAR_H));
                        }
                    }
                    self.mark_dirty_rect(Rect::new(10, 14, 74, 280));
                }
            }
            self.compositor.present(None);
        }
    }

    /// Returns and clears the power action requested from the Start menu.
    pub fn take_power_action(&mut self) -> Option<PowerAction> {
        self.pending_power.take()
    }

    /// Fills the Dosya Gezgini app with a live listing of the FAT32 ESP root.
    pub fn set_esp_entries(&mut self, entries: Vec<(String, bool)>) {
        self.files_esp_entries = entries;
        self.mark_window_dirty(WindowId::Files);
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

    /// Updates uptime counter (in seconds) and marks only the tray & monitor dirty.
    pub fn set_uptime_secs(&mut self, secs: u64) {
        if secs != self.uptime_secs {
            self.uptime_secs = secs;
            let bar_y = self.height - TASKBAR_H;
            self.mark_dirty_rect(Rect::new(self.width - 240, bar_y, 240, TASKBAR_H));
            if self.is_visible(WindowId::SysInfo)
                && let Some(w) = self.windows.iter().find(|w| w.id == WindowId::SysInfo)
            {
                self.mark_dirty_rect(w.bounds());
            }
        }
    }

    /// Processes one keyboard event and updates terminal / start menu state.
    pub fn handle_key(&mut self, key: KeyEvent) {
        if self.context_menu.is_some() {
            let mut action = None;
            let mut closed = false;
            if let Some(menu) = &mut self.context_menu {
                action = menu.on_key(key);
                closed = menu.is_closed();
            }
            if closed {
                self.context_menu = None;
            }
            if let Some(action) = action {
                self.apply_menu_action(action);
            }
            self.mark_dirty_rect(Rect::new(0, 0, self.width, self.height));
            return;
        }
        // Ctrl chords drive tab management for the focused tabbed app.
        if let KeyEvent::Ctrl(ch) = key {
            if let Some(id) = self.active_tabbed_window() {
                match ch {
                    't' => self.add_tab(id),
                    'w' => {
                        let index = self.active_tab(id);
                        self.close_tab(id, index);
                    }
                    '\t' => {
                        let count = self.tab_titles(id).len();
                        if count > 0 {
                            let next = (self.active_tab(id) + 1) % count;
                            self.set_active_tab(id, next);
                        }
                    }
                    _ => {}
                }
                self.mark_window_dirty(id);
            }
            return;
        }
        // The calculator owns the keyboard while it is the active window.
        if self
            .windows
            .iter()
            .rev()
            .find(|w| w.open && !w.minimized)
            .is_some_and(|w| w.id == WindowId::Calculator)
            && self.handle_calculator_key(key)
        {
            return;
        }
        match key {
            KeyEvent::Ctrl(_) => {}
            KeyEvent::Escape => {
                if self.start_menu_open {
                    self.start_menu_open = false;
                    self.mark_dirty_rect(self.start_menu_bounds());
                    self.mark_dirty_rect(self.taskbar_bounds());
                }
            }
            KeyEvent::Backspace => {
                if self.is_visible(WindowId::Notepad)
                    && self
                        .windows
                        .iter()
                        .rev()
                        .find(|w| w.open && !w.minimized)
                        .is_some_and(|w| w.id == WindowId::Notepad)
                {
                    self.notepad_text.pop();
                    self.notepad_dirty = true;
                    self.mark_window_dirty(WindowId::Notepad);
                } else if self.is_visible(WindowId::Terminal) && self.term_input.pop().is_some() {
                    self.mark_window_dirty(WindowId::Terminal);
                } else if self.start_menu_open {
                    self.start_search.pop();
                    self.mark_dirty_rect(self.start_menu_bounds());
                }
            }
            KeyEvent::Enter => {
                if self.start_menu_open {
                    let query = self.start_search.to_lowercase();
                    let first = [
                        (WindowId::Terminal, "Terminal"),
                        (WindowId::Files, "Dosyalar"),
                        (WindowId::Notepad, "Not Defteri"),
                        (WindowId::SysInfo, "Monitor"),
                        (WindowId::About, "Hakkinda"),
                    ]
                    .into_iter()
                    .find(|(_, label)| query.is_empty() || label.to_lowercase().contains(&query))
                    .map(|(id, _)| id);
                    if let Some(id) = first {
                        self.open_and_focus(id);
                        self.start_menu_open = false;
                        self.start_search.clear();
                        self.mark_window_dirty(id);
                        self.mark_dirty_rect(self.start_menu_bounds());
                    }
                } else if self.is_visible(WindowId::Notepad)
                    && self
                        .windows
                        .iter()
                        .rev()
                        .find(|w| w.open && !w.minimized)
                        .is_some_and(|w| w.id == WindowId::Notepad)
                {
                    self.notepad_text.push('\n');
                    self.notepad_dirty = true;
                    self.mark_window_dirty(WindowId::Notepad);
                } else if self.is_visible(WindowId::Terminal) {
                    let cmd = core::mem::take(&mut self.term_input);
                    self.bring_to_front(WindowId::Terminal);
                    self.push_term_line(format!("zeld> {cmd}"));
                    self.execute_command(&cmd);
                    self.mark_window_dirty(WindowId::Terminal);
                    if let Some(w) = self.windows.iter().find(|w| w.open && !w.minimized) {
                        self.mark_dirty_rect(w.bounds());
                    }
                    self.mark_dirty_rect(self.taskbar_bounds());
                }
            }
            KeyEvent::Tab => {
                if self.is_visible(WindowId::Notepad)
                    && self
                        .windows
                        .iter()
                        .rev()
                        .find(|w| w.open && !w.minimized)
                        .is_some_and(|w| w.id == WindowId::Notepad)
                    && self.notepad_text.len() < 4096
                {
                    self.notepad_text.push_str("    ");
                    self.notepad_dirty = true;
                    self.mark_window_dirty(WindowId::Notepad);
                } else if self.is_visible(WindowId::Terminal) && self.term_input.len() < 36 {
                    self.term_input.push_str("  ");
                    self.mark_window_dirty(WindowId::Terminal);
                }
            }
            KeyEvent::Char(ch) => {
                if self.start_menu_open && self.start_search.len() < 32 {
                    self.start_search.push(ch);
                    self.mark_dirty_rect(self.start_menu_bounds());
                } else if self.is_visible(WindowId::Notepad)
                    && self
                        .windows
                        .iter()
                        .rev()
                        .find(|w| w.open && !w.minimized)
                        .is_some_and(|w| w.id == WindowId::Notepad)
                    && self.notepad_text.len() < 4096
                {
                    self.notepad_text.push(ch);
                    self.notepad_dirty = true;
                    self.mark_window_dirty(WindowId::Notepad);
                } else if self.is_visible(WindowId::Terminal) && self.term_input.len() < 38 {
                    self.term_input.push(ch);
                    self.mark_window_dirty(WindowId::Terminal);
                }
            }
        }
    }

    /// HiDPI cursor scale (2x on wide displays).
    fn cursor_scale(&self) -> i32 {
        if self.width >= 1024 { 2 } else { 1 }
    }

    /// Processes relative mouse movement and left-button clicks / drags using dirty rects.
    pub fn handle_mouse(&mut self, ev: MouseEvent) {
        self.compositor.record_mouse_packet();
        let scale = self.cursor_scale();
        let cursor_w = CURSOR_W * scale;
        let cursor_h = CURSOR_H * scale;
        let old_cursor = Rect::new(
            self.mouse_x - 4,
            self.mouse_y - 4,
            cursor_w + 8,
            cursor_h + 8,
        );
        self.handle_wheel(ev.wheel);
        // No acceleration while dragging or measuring the drag threshold: the
        // window must track the pointer 1:1.
        let precise = self.dragging.is_some() || self.pending_drag.is_some();
        let step_x = if precise {
            i32::from(ev.dx)
        } else {
            accelerate_pointer(i32::from(ev.dx))
        };
        let step_y = if precise {
            i32::from(ev.dy)
        } else {
            accelerate_pointer(i32::from(ev.dy))
        };
        let new_x = (self.mouse_x + step_x).clamp(0, self.width - 1);
        let new_y = (self.mouse_y + step_y).clamp(0, self.height - 1);
        let moved = new_x != self.mouse_x || new_y != self.mouse_y;

        if moved {
            self.mouse_x = new_x;
            self.mouse_y = new_y;
            let new_cursor = Rect::new(new_x - 4, new_y - 4, cursor_w + 8, cursor_h + 8);
            // Cursor is redrawn as part of the composited dirty region. Full-frame
            // repaint is intentionally avoided: software blotting 1280x720 is the
            // cause of low mouse-motion FPS and visible packet-jitter tails.
            self.mark_dirty_rect(old_cursor.union(new_cursor));
            let drag_ghost = matches!(self.file_drag, Some((_, _, _, true)))
                || matches!(self.icon_drag, Some((_, _, _, true)));
            if drag_ghost {
                // The label chip follows the pointer; erase its previous spot too.
                let ghost = Rect::new(old_cursor.x - 12, old_cursor.y - 12, 380, 90);
                let ghost_new = Rect::new(new_x - 12, new_y - 12, 380, 90);
                self.mark_dirty_rect(ghost.union(ghost_new));
            }
        }

        if moved && let Some(menu) = &mut self.context_menu {
            let _ = menu.on_move(self.mouse_x, self.mouse_y);
            self.mark_dirty_rect(Rect::new(0, 0, self.width, self.height));
        }

        let pressed = ev.left && !self.prev_left;
        let right_pressed = ev.right && !self.prev_right;
        self.prev_right = ev.right;
        let released = !ev.left && self.prev_left;
        self.prev_left = ev.left;
        let middle_pressed = ev.middle && !self.prev_middle;
        self.prev_middle = ev.middle;

        if middle_pressed {
            self.middle_click_tab(self.mouse_x, self.mouse_y);
        }

        if released {
            self.dragging = None;
            self.pending_drag = None;
            self.finish_drag();
        }

        // Track drag candidates for file rows and desktop icons.
        if let Some((index, sx, sy, active)) = self.file_drag
            && !active
            && ((self.mouse_x - sx).abs() >= DRAG_THRESHOLD
                || (self.mouse_y - sy).abs() >= DRAG_THRESHOLD)
        {
            self.file_drag = Some((index, sx, sy, true));
            self.mark_dirty_rect(Rect::new(0, 0, self.width, self.height));
        }
        if let Some((id, sx, sy, active)) = self.icon_drag
            && !active
            && ((self.mouse_x - sx).abs() >= DRAG_THRESHOLD
                || (self.mouse_y - sy).abs() >= DRAG_THRESHOLD)
        {
            self.icon_drag = Some((id, sx, sy, true));
            self.mark_dirty_rect(Rect::new(0, 0, self.width, self.height));
        }

        // Promote a press on a title bar to a real drag only after the pointer
        // has moved past the jitter threshold; a click therefore never nudges
        // the window.
        if ev.left
            && self.dragging.is_none()
            && let Some((win_id, off_x, off_y, start_x, start_y)) = self.pending_drag
            && ((self.mouse_x - start_x).abs() >= DRAG_THRESHOLD
                || (self.mouse_y - start_y).abs() >= DRAG_THRESHOLD)
        {
            self.dragging = Some((win_id, off_x, off_y));
            self.pending_drag = None;
        }

        if ev.left
            && let Some((win_id, off_x, off_y)) = self.dragging
            && let Some(idx) = self.windows.iter().position(|w| w.id == win_id)
        {
            let old_bounds = self.windows[idx].bounds();
            let win = &mut self.windows[idx];
            let max_x = (self.width - win.w).max(0);
            let max_y = (self.height - TASKBAR_H - TITLEBAR_H - 2).max(0);
            let nx = (self.mouse_x - off_x).clamp(0, max_x);
            let ny = (self.mouse_y - off_y).clamp(0, max_y);
            if nx != win.x || ny != win.y {
                win.x = nx;
                win.y = ny;
                let new_bounds = win.bounds();
                self.mark_dirty_rect(old_bounds.union(new_bounds));
            }
        }

        if right_pressed
            && let Some(win) = self
                .windows
                .iter()
                .rev()
                .find(|w| w.open && !w.minimized && w.id == WindowId::Notepad)
            && (win.x..win.x + win.w).contains(&self.mouse_x)
            && (win.y..win.y + win.h).contains(&self.mouse_y)
        {
            self.notepad_context_open = true;
            self.notepad_context_x = self.mouse_x;
            self.notepad_context_y = self.mouse_y;
            self.mark_window_dirty(WindowId::Notepad);
        } else if right_pressed {
            let bar_y = self.height - TASKBAR_H;
            let (menu, x, y) = if (bar_y..self.height).contains(&self.mouse_y) {
                (
                    taskbar_menu(!self.start_menu_open),
                    self.mouse_x,
                    self.mouse_y - 190,
                )
            } else {
                (
                    desktop_menu(self.icon_scale, self.files_sort),
                    self.mouse_x,
                    self.mouse_y,
                )
            };
            let mut state = MenuState::new(menu, x, y);
            state.clamp_to(self.width, self.height);
            self.context_menu = Some(state);
            // Menus are transient; repaint the whole frame so no stale pixels
            // from the previous flyout survive.
            self.mark_dirty_rect(Rect::new(0, 0, self.width, self.height));
        }

        // An open popup consumes the press: either it selects an action or it
        // closes and the click does not fall through to the desktop.
        if pressed && let Some(menu) = &mut self.context_menu {
            let action = menu.on_click(self.mouse_x, self.mouse_y);
            if menu.is_closed() {
                self.context_menu = None;
            }
            self.mark_dirty_rect(Rect::new(0, 0, self.width, self.height));
            if let Some(action) = action {
                self.apply_menu_action(action);
            }
            return;
        }

        if pressed {
            let same_click = (self.mouse_x - self.last_click_x).abs() < 8
                && (self.mouse_y - self.last_click_y).abs() < 8;
            let target = self.click_target(self.mouse_x, self.mouse_y);
            let within_time =
                self.tick_now.saturating_sub(self.last_click_tick) <= DOUBLE_CLICK_TICKS;
            let double = self.single_click_pending
                && same_click
                && within_time
                && target != ClickTarget::None
                && target == self.last_click_target;
            if double {
                match target {
                    ClickTarget::DesktopIcon(id) | ClickTarget::DockApp(id) => {
                        self.open_and_focus(id);
                        self.mark_window_dirty(id);
                        self.mark_dirty_rect(self.taskbar_center_bounds());
                    }
                    ClickTarget::WindowTitle(id) => {
                        self.bring_to_front(id);
                        self.mark_window_dirty(id);
                    }
                    _ => {}
                }
                self.single_click_pending = false;
            } else {
                self.single_click_pending = true;
                self.last_click_x = self.mouse_x;
                self.last_click_y = self.mouse_y;
                self.last_click_tick = self.tick_now;
                self.last_click_target = target;
            }
            if let ClickTarget::DesktopIcon(id) = target {
                self.icon_drag = Some((id, self.mouse_x, self.mouse_y, false));
            }
            if let Some(index) = self.files_row_hit(self.mouse_x, self.mouse_y) {
                self.file_drag = Some((index, self.mouse_x, self.mouse_y, false));
            }
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            if let Some(win) = self
                .windows
                .iter()
                .rev()
                .find(|w| w.open && !w.minimized && w.id == WindowId::Notepad)
                && (win.x..win.x + win.w).contains(&self.mouse_x)
                && (win.y..win.y + win.h).contains(&self.mouse_y)
            {
                let bx = win.x + 14;
                let top = win.y + TITLEBAR_H + TAB_STRIP_H + 10;
                if (bx..bx + 76).contains(&self.mouse_x) && (top..top + 24).contains(&self.mouse_y)
                {
                    if let Err(err) = self.open_notepad_from_fat32() {
                        self.push_term_line(err.to_owned());
                    } else {
                        self.push_term_line(format!("Dosya acildi: {}", self.notepad_filename));
                    }
                    self.mark_window_dirty(WindowId::Notepad);
                    return;
                }
                if (bx + 84..bx + 200).contains(&self.mouse_x)
                    && (top..top + 24).contains(&self.mouse_y)
                {
                    if let Err(err) = self.save_notepad_to_fat32() {
                        self.push_term_line(err.to_owned());
                    } else {
                        self.notepad_dirty = false;
                        self.push_term_line(format!("Not kaydedildi: {}", self.notepad_filename));
                    }
                    self.mark_window_dirty(WindowId::Notepad);
                    return;
                }
            }
            if self.notepad_context_open {
                let mx = self.notepad_context_x.min(
                    self.windows
                        .iter()
                        .find(|w| w.id == WindowId::Notepad)
                        .map_or(self.width - 150, |w| w.x + w.w - 150),
                );
                let my = self.notepad_context_y;
                if (mx..mx + 140).contains(&self.mouse_x) {
                    let row = self.mouse_y - my;
                    if (0..68).contains(&row) {
                        if (8..26).contains(&row) {
                            self.cut_notepad_selection();
                        } else if (26..44).contains(&row) {
                            self.copy_notepad_selection();
                        } else if (44..68).contains(&row) {
                            self.paste_notepad_selection();
                        }
                        self.notepad_context_open = false;
                        self.mark_window_dirty(WindowId::Notepad);
                        return;
                    }
                }
            }
            if let Some(win) = self
                .windows
                .iter()
                .rev()
                .find(|w| w.open && !w.minimized && w.id == WindowId::Notepad)
                && (win.x..win.x + win.w).contains(&self.mouse_x)
                && (win.y..win.y + win.h).contains(&self.mouse_y)
            {
                let index = self.notepad_index_from_point(self.mouse_x, self.mouse_y, *win);
                self.notepad_selection = Some((index, index));
                self.notepad_context_open = false;
                self.mark_window_dirty(WindowId::Notepad);
            }
            self.on_left_click(self.mouse_x, self.mouse_y);
        }

        if ev.left
            && self.dragging.is_none()
            && let Some(win) = self
                .windows
                .iter()
                .rev()
                .find(|w| w.open && !w.minimized && w.id == WindowId::Notepad)
            && (win.x..win.x + win.w).contains(&self.mouse_x)
            && (win.y..win.y + win.h).contains(&self.mouse_y)
            && let Some((start, _)) = self.notepad_selection
        {
            let end = self.notepad_index_from_point(self.mouse_x, self.mouse_y, *win);
            self.notepad_selection = Some((start, end));
            self.mark_window_dirty(WindowId::Notepad);
        }

        // Hover hit-testing is deliberately deferred to the 60 Hz compositor tick.
        // Running hit-testing for every PS/2 packet overloads the software compositor.
    }

    const fn taskbar_bounds(&self) -> Rect {
        Rect::new(0, self.height - TASKBAR_H, self.width, TASKBAR_H)
    }

    const fn taskbar_center_bounds(&self) -> Rect {
        let cluster_w = 216;
        let cx = (self.width - cluster_w) / 2;
        Rect::new(cx - 8, self.height - TASKBAR_H, cluster_w + 16, TASKBAR_H)
    }

    const fn start_menu_bounds(&self) -> Rect {
        let mx = (self.width - START_MENU_W) / 2;
        let my = self.height - TASKBAR_H - START_MENU_H - 10;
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

    /// Wheel scrolls the visible file list (and later terminal history).
    fn handle_wheel(&mut self, delta: i8) {
        if delta == 0 {
            return;
        }
        let direction = if delta < 0 { 1 } else { -1 };
        let Some(win) = self
            .windows
            .iter()
            .rev()
            .find(|w| w.open && !w.minimized && w.id == WindowId::Files)
            .copied()
        else {
            return;
        };
        if !(win.x..win.x + win.w).contains(&self.mouse_x)
            || !(win.y..win.y + win.h).contains(&self.mouse_y)
        {
            return;
        }
        let count = self.files_rows().len();
        if count == 0 {
            return;
        }
        let current = self.files_selected.min(count - 1) as i32;
        let next = (current + direction * WHEEL_STEP).clamp(0, count as i32 - 1);
        if next as usize != self.files_selected {
            self.files_selected = next as usize;
            self.mark_window_dirty(WindowId::Files);
        }
    }

    /// Classifies the widget under the cursor for double-click tracking.
    fn click_target(&self, px: i32, py: i32) -> ClickTarget {
        let bar_y = self.height - TASKBAR_H;
        let cluster_x = (self.width - DOCK_CLUSTER_W) / 2;
        if (bar_y..self.height).contains(&py) {
            for (i, id) in APP_ORDER.into_iter().enumerate() {
                let ax = cluster_x + 56 + (i as i32) * DOCK_SLOT_W;
                if (ax..ax + 44).contains(&px) {
                    return ClickTarget::DockApp(id);
                }
            }
            return ClickTarget::Taskbar;
        }
        for idx in (0..self.windows.len()).rev() {
            let win = self.windows[idx];
            if !win.open || win.minimized {
                continue;
            }
            if (win.x..win.x + win.w).contains(&px) && (win.y..win.y + win.h).contains(&py) {
                return if py < win.y + TITLEBAR_H {
                    ClickTarget::WindowTitle(win.id)
                } else {
                    ClickTarget::WindowBody(win.id)
                };
            }
        }
        let (cell_w, cell_h) = self.icon_cell();
        for (slot, id) in APP_ORDER.into_iter().enumerate() {
            let (ix, iy) = self.icon_origin(slot);
            if (ix..ix + cell_w).contains(&px) && (iy..iy + cell_h).contains(&py) {
                return ClickTarget::DesktopIcon(id);
            }
        }
        ClickTarget::None
    }

    fn hit_hover(&self, px: i32, py: i32) -> HoverTarget {
        let bar_y = self.height - TASKBAR_H;
        let cluster_x = (self.width - DOCK_CLUSTER_W) / 2;

        if self.start_menu_open {
            let mx = (self.width - START_MENU_W) / 2;
            let my = bar_y - START_MENU_H - 10;
            if let Some(id) = self.hit_start_menu_tile(px, py, mx, my) {
                return HoverTarget::StartItem(id);
            }
            if let Some(action) = self.hit_start_power(px, py, mx, my) {
                return HoverTarget::PowerBtn(action);
            }
        }

        if (bar_y..self.height).contains(&py) {
            if (cluster_x..cluster_x + 42).contains(&px) {
                return HoverTarget::StartBtn;
            }
            for (i, id) in APP_ORDER.into_iter().enumerate() {
                let ax = cluster_x + 56 + (i as i32) * DOCK_SLOT_W;
                if (ax..ax + 44).contains(&px) {
                    return HoverTarget::DockApp(id);
                }
            }
            return HoverTarget::None;
        }

        for win in self.windows.iter().rev() {
            if !win.open || win.minimized {
                continue;
            }
            if (win.x..win.x + win.w).contains(&px) && (win.y..win.y + win.h).contains(&py) {
                if py < win.y + TITLEBAR_H {
                    let close_cx = win.x + win.w - 18;
                    let min_cx = win.x + win.w - 40;
                    let cy = win.y + TITLEBAR_H / 2;
                    if (px - close_cx).abs() <= BTN_R + 3 && (py - cy).abs() <= BTN_R + 3 {
                        return HoverTarget::CloseBtn(win.id);
                    }
                    if (px - min_cx).abs() <= BTN_R + 3 && (py - cy).abs() <= BTN_R + 3 {
                        return HoverTarget::MinBtn(win.id);
                    }
                }
                return HoverTarget::None;
            }
        }

        let (cell_w, cell_h) = self.icon_cell();
        for (slot, id) in APP_ORDER.into_iter().enumerate() {
            let (ix, iy) = self.icon_origin(slot);
            if (ix..ix + cell_w).contains(&px) && (iy..iy + cell_h).contains(&py) {
                return HoverTarget::DesktopIcon(id);
            }
        }

        HoverTarget::None
    }

    fn tile_origin(&self, index: i32, mx: i32, my: i32) -> (i32, i32) {
        let col = index % 4;
        let row = index / 4;
        (
            mx + 22 + col * START_TILE_STEP,
            my + START_TILE_Y + row * START_TILE_ROW_STEP,
        )
    }

    fn hit_start_menu_tile(&self, px: i32, py: i32, mx: i32, my: i32) -> Option<WindowId> {
        let query = self.start_search.to_lowercase();
        let mut visible = 0i32;
        for id in APP_ORDER {
            let label = id.short_title();
            if !query.is_empty() && !label.to_lowercase().contains(&query) {
                continue;
            }
            let (tx, ty) = self.tile_origin(visible, mx, my);
            if (tx..tx + START_TILE_W).contains(&px) && (ty..ty + START_TILE_H).contains(&py) {
                return Some(id);
            }
            visible += 1;
            if visible >= 8 {
                break;
            }
        }
        None
    }

    fn hit_start_power(&self, px: i32, py: i32, mx: i32, my: i32) -> Option<PowerAction> {
        for (i, action) in [PowerAction::Restart, PowerAction::Shutdown]
            .into_iter()
            .enumerate()
        {
            let ry = my + START_REC_Y + (i as i32) * START_REC_STEP;
            if (mx + 22..mx + 22 + START_REC_W).contains(&px)
                && (ry..ry + START_REC_H).contains(&py)
            {
                return Some(action);
            }
        }
        None
    }

    fn on_files_click(&mut self, wx: i32, wy: i32, ww: i32, wh: i32, px: i32, py: i32) {
        let cy = wy + TITLEBAR_H + TAB_STRIP_H + 6;
        if (wx + 8..wx + 8 + FILES_SIDEBAR_W).contains(&px) && (cy..wy + wh - 8).contains(&py) {
            for slot in 0..3usize {
                let ry = cy + 34 + slot as i32 * FILES_SIDEBAR_ROW_H;
                if (ry..ry + FILES_SIDEBAR_ROW_H).contains(&py) {
                    self.files_section = slot;
                    self.files_selected = 0;
                    self.last_file_click = None;
                    self.mark_window_dirty(WindowId::Files);
                    return;
                }
            }
            return;
        }
        let lx = wx + 8 + FILES_SIDEBAR_W + 8;
        let rows_y = cy + FILES_HEADER_H + 6;
        let count = self.files_rows().len();
        if !(lx..wx + ww - 8).contains(&px) {
            return;
        }
        for index in 0..count {
            let ry = rows_y + index as i32 * FILES_ROW_H;
            if (ry..ry + FILES_ROW_H).contains(&py) {
                self.files_selected = index;
                let now = self.tick_now;
                let double = matches!(
                    self.last_file_click,
                    Some((last, tick))
                        if last == index && now.saturating_sub(tick) <= DOUBLE_CLICK_TICKS
                );
                self.last_file_click = Some((index, now));
                self.mark_window_dirty(WindowId::Files);
                if double
                    && let Some((name, _, is_dir)) = self.files_rows().get(index).cloned()
                    && !is_dir
                {
                    match self.open_file_in_notepad(&name) {
                        Ok(()) => {
                            self.open_and_focus(WindowId::Notepad);
                            self.push_term_line(format!("Açıldı: {name}"));
                            self.mark_window_dirty(WindowId::Notepad);
                        }
                        Err(err) => self.push_term_line(err.to_owned()),
                    }
                }
                return;
            }
        }
    }

    /// Returns `(name, kind, is_directory)` rows for the selected Dosya Gezgini section.
    fn files_rows(&self) -> Vec<(String, &'static str, bool)> {
        match self.files_section {
            0 | 1 => {
                let mut rows: Vec<(String, &'static str, bool)> = self
                    .files_esp_entries
                    .iter()
                    .filter(|(name, _)| {
                        self.files_section == 0 || !name.trim_end_matches('/').contains('/')
                    })
                    .map(|(name, is_dir)| {
                        (
                            name.trim_end_matches('/').to_owned(),
                            if *is_dir { "KLASOR" } else { "DOSYA" },
                            *is_dir,
                        )
                    })
                    .collect();
                match self.files_sort {
                    1 => rows.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0))),
                    _ => rows.sort_by(|a, b| a.0.cmp(&b.0)),
                }
                if rows.is_empty() {
                    rows.push(("(bos)".to_owned(), "", true));
                }
                rows
            }
            _ => vec![
                ("ZeldFS  /".to_owned(), "rw", true),
                ("FAT32   /esp".to_owned(), "ro", true),
                ("ATA     disk0".to_owned(), "ata", false),
            ],
        }
    }

    fn on_left_click(&mut self, px: i32, py: i32) {
        let bar_y = self.height - TASKBAR_H;
        let cluster_x = (self.width - DOCK_CLUSTER_W) / 2;

        // 1. Centered Start button.
        if (bar_y..self.height).contains(&py) && (cluster_x..cluster_x + 42).contains(&px) {
            self.start_menu_open = !self.start_menu_open;
            self.mark_dirty_rect(self.start_menu_bounds());
            self.mark_dirty_rect(self.taskbar_center_bounds());
            return;
        }

        // 2. Centered Start menu tiles (if open).
        if self.start_menu_open {
            let mx = (self.width - START_MENU_W) / 2;
            let my = bar_y - START_MENU_H - 10;
            if (mx..mx + START_MENU_W).contains(&px) && (my..my + START_MENU_H).contains(&py) {
                if let Some(id) = self.hit_start_menu_tile(px, py, mx, my) {
                    self.open_and_focus(id);
                    self.start_menu_open = false;
                    self.mark_dirty_rect(self.start_menu_bounds());
                    self.mark_window_dirty(id);
                    self.mark_dirty_rect(self.taskbar_center_bounds());
                } else if let Some(action) = self.hit_start_power(px, py, mx, my) {
                    self.pending_power = Some(action);
                    self.start_menu_open = false;
                    self.mark_dirty_rect(self.start_menu_bounds());
                    self.mark_dirty_rect(self.taskbar_center_bounds());
                }
                return;
            }
            self.start_menu_open = false;
            self.mark_dirty_rect(self.start_menu_bounds());
            self.mark_dirty_rect(self.taskbar_center_bounds());
        }

        // 3. Taskbar app icons.
        if (bar_y..self.height).contains(&py) {
            for (i, id) in APP_ORDER.into_iter().enumerate() {
                let ax = cluster_x + 56 + (i as i32) * DOCK_SLOT_W;
                if (ax..ax + 44).contains(&px) {
                    self.toggle_or_focus_from_dock(id);
                    self.mark_window_dirty(id);
                    self.mark_dirty_rect(self.taskbar_center_bounds());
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
                    let close_cx = win.x + win.w - 18;
                    let min_cx = win.x + win.w - 40;
                    let cy = win.y + TITLEBAR_H / 2;
                    if (px - close_cx).abs() <= BTN_R + 3 && (py - cy).abs() <= BTN_R + 3 {
                        self.windows[idx].open = false;
                        self.windows[idx].minimized = false;
                        self.dragging = None;
                        self.pending_drag = None;
                        self.mark_dirty_rect(win.bounds());
                        self.mark_dirty_rect(self.taskbar_center_bounds());
                        return;
                    }
                    if (px - min_cx).abs() <= BTN_R + 3 && (py - cy).abs() <= BTN_R + 3 {
                        self.windows[idx].minimized = true;
                        self.dragging = None;
                        self.pending_drag = None;
                        self.mark_dirty_rect(win.bounds());
                        self.mark_dirty_rect(self.taskbar_center_bounds());
                        return;
                    }
                    self.bring_to_front(win.id);
                    self.pending_drag = Some((win.id, px - win.x, py - win.y, px, py));
                    self.mark_dirty_rect(win.bounds());
                    self.mark_dirty_rect(self.taskbar_center_bounds());
                    return;
                }
                if matches!(
                    win.id,
                    WindowId::Terminal | WindowId::Files | WindowId::Notepad
                ) && let Some((index, close)) = self.tab_hit(&win, px, py)
                {
                    if close {
                        self.close_tab(win.id, index);
                    } else {
                        self.set_active_tab(win.id, index);
                    }
                    return;
                }
                if win.id == WindowId::Files {
                    self.on_files_click(win.x, win.y, win.w, win.h, px, py);
                }
                if win.id == WindowId::Calculator
                    && let Some(key) = self.calc_button_at(&win, px, py)
                {
                    let _ = self.handle_calculator_key(key);
                }
                if win.id == WindowId::Settings {
                    let tab_w = (win.w - 28) / 3;
                    let tab_y = win.y + TITLEBAR_H + 8;
                    if (tab_y..tab_y + 30).contains(&py) && px >= win.x + 14 {
                        let tab = ((px - win.x - 14) / tab_w.max(1)).clamp(0, 2) as usize;
                        self.settings_tab = tab;
                        self.mark_window_dirty(WindowId::Settings);
                    }
                }
                if win.id == WindowId::TaskManager {
                    let tab_w = (win.w - 28) / 2;
                    let tab_y = win.y + TITLEBAR_H + 8;
                    if (tab_y..tab_y + 30).contains(&py) && px >= win.x + 14 {
                        self.task_tab = ((px - win.x - 14) / tab_w.max(1)).clamp(0, 1) as usize;
                        self.mark_window_dirty(WindowId::TaskManager);
                    }
                }
                self.bring_to_front(win.id);
                self.mark_dirty_rect(win.bounds());
                self.mark_dirty_rect(self.taskbar_center_bounds());
                return;
            }
        }

        // 5. Desktop icons on the left column.
        let (cell_w, cell_h) = self.icon_cell();
        for (slot, id) in APP_ORDER.into_iter().enumerate() {
            let (ix, iy) = self.icon_origin(slot);
            if (ix..ix + cell_w).contains(&px) && (iy..iy + cell_h).contains(&py) {
                self.open_and_focus(id);
                self.mark_window_dirty(id);
                self.mark_dirty_rect(self.taskbar_center_bounds());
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

    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    fn notepad_format_83(name: &str) -> [u8; 11] {
        let mut out = *b"           ";
        let upper = name.to_uppercase();
        let (stem, ext) = upper.rsplit_once('.').unwrap_or((upper.as_str(), ""));
        let stem_len = stem.len().min(8);
        out[..stem_len].copy_from_slice(&stem.as_bytes()[..stem_len]);
        if !ext.is_empty() {
            let ext_len = ext.len().min(3);
            out[8..8 + ext_len].copy_from_slice(&ext.as_bytes()[..ext_len]);
        }
        out
    }

    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    fn save_notepad_to_fat32(&mut self) -> Result<(), &'static str> {
        if self.notepad_filename.contains('/') {
            return Err("salt okunur dosya");
        }
        let part = crate::fs::fat32::find_esp_partition().map_err(|_| "esp bulunamadi")?;
        let volume = crate::fs::fat32::mount(part).map_err(|_| "fat32 baglanamadi")?;
        let name = Self::notepad_format_83(&self.notepad_filename);
        if volume
            .find_in_directory(volume.root_cluster, &self.notepad_filename)
            .is_ok()
        {
            volume
                .delete_root_file(&self.notepad_filename)
                .map_err(|_| "eski dosya silinemedi")?;
        }
        volume
            .create_root_file(name, self.notepad_text.as_bytes())
            .map_err(|_| "dosya yazilamadi")?;
        Ok(())
    }

    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    fn open_notepad_from_fat32(&mut self) -> Result<(), &'static str> {
        let part = crate::fs::fat32::find_esp_partition().map_err(|_| "esp bulunamadi")?;
        let volume = crate::fs::fat32::mount(part).map_err(|_| "fat32 baglanamadi")?;
        let entry = crate::fs::fat32::resolve_path(&volume, &[self.notepad_filename.as_str()])
            .map_err(|_| "dosya bulunamadi")?;
        let mut data = alloc::vec![0u8; entry.size as usize];
        let read = volume
            .read_file(entry, &mut data)
            .map_err(|_| "dosya okunamadi")?;
        data.truncate(read);
        self.notepad_text = core::str::from_utf8(&data).unwrap_or("").to_owned();
        self.notepad_dirty = false;
        Ok(())
    }

    /// Reads a file from the ESP into a string (disk builds only).
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    fn read_file_from_disk(&self, path: &str) -> Result<String, &'static str> {
        let part = crate::fs::fat32::find_esp_partition().map_err(|_| "esp bulunamadi")?;
        let volume = crate::fs::fat32::mount(part).map_err(|_| "fat32 baglanamadi")?;
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let entry =
            crate::fs::fat32::resolve_path(&volume, &parts).map_err(|_| "dosya bulunamadi")?;
        let mut data = vec![0u8; entry.size as usize];
        let read = volume
            .read_file(entry, &mut data)
            .map_err(|_| "dosya okunamadi")?;
        data.truncate(read);
        Ok(String::from_utf8_lossy(&data).into_owned())
    }

    #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
    fn read_file_from_disk(&self, _path: &str) -> Result<String, &'static str> {
        Err("disk yok")
    }

    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    fn create_file_on_disk(&self, name: &str, data: &[u8]) -> Result<(), &'static str> {
        let part = crate::fs::fat32::find_esp_partition().map_err(|_| "esp bulunamadi")?;
        let volume = crate::fs::fat32::mount(part).map_err(|_| "fat32 baglanamadi")?;
        let entry_name = Self::notepad_format_83(name);
        volume
            .create_root_file(entry_name, data)
            .map(|_| ())
            .map_err(|_| "dosya olusturulamadi")
    }

    #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
    fn create_file_on_disk(&self, _name: &str, _data: &[u8]) -> Result<(), &'static str> {
        Err("disk yok")
    }

    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    fn create_folder_on_disk(&self, name: &str) -> Result<(), &'static str> {
        let part = crate::fs::fat32::find_esp_partition().map_err(|_| "esp bulunamadi")?;
        let volume = crate::fs::fat32::mount(part).map_err(|_| "fat32 baglanamadi")?;
        let entry_name = Self::notepad_format_83(name);
        volume
            .create_root_dir(entry_name)
            .map(|_| ())
            .map_err(|_| "klasor olusturulamadi")
    }

    #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
    fn create_folder_on_disk(&self, _name: &str) -> Result<(), &'static str> {
        Err("disk yok")
    }

    /// Re-reads the ESP tree from disk into the explorer list.
    fn refresh_files_from_disk(&mut self) {
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        if let Ok(part) = crate::fs::fat32::find_esp_partition()
            && let Ok(volume) = crate::fs::fat32::mount(part)
            && let Ok(entries) = volume.walk_tree(3)
        {
            self.files_esp_entries = entries;
        }
        let count = self.files_rows().len();
        self.files_selected = self.files_selected.min(count.saturating_sub(1));
        self.mark_window_dirty(WindowId::Files);
    }

    /// Loads `name` from the ESP into a fresh Notepad tab.
    fn open_file_in_notepad(&mut self, name: &str) -> Result<(), &'static str> {
        let content = self.read_file_from_disk(name)?;
        self.store_notepad_active();
        self.notepad_tabs
            .push((name.to_owned(), content.clone(), false));
        self.notepad_active = self.notepad_tabs.len() - 1;
        self.notepad_filename = name.to_owned();
        self.notepad_text = content;
        self.notepad_dirty = false;
        self.notepad_selection = None;
        self.mark_window_dirty(WindowId::Notepad);
        Ok(())
    }

    /// Picks the first free `STEM[.EXT]` name within FAT 8.3 limits.
    fn unique_esp_name(&self, stem: &str, ext: &str) -> String {
        for n in 0..1000u32 {
            let suffix = if n == 0 {
                String::new()
            } else {
                format!("{n}")
            };
            let base = format!("{stem}{suffix}");
            if base.len() > 8 {
                continue;
            }
            let name = if ext.is_empty() {
                base
            } else {
                format!("{base}.{ext}")
            };
            if !self
                .files_esp_entries
                .iter()
                .any(|(entry, _)| entry.trim_end_matches('/').eq_ignore_ascii_case(&name))
            {
                return name;
            }
        }
        format!("{stem}.{ext}")
    }

    fn create_new_folder(&mut self) {
        self.files_section = 1;
        let name = self.unique_esp_name("YENI", "");
        match self.create_folder_on_disk(&name) {
            Ok(()) => {
                self.refresh_files_from_disk();
                if let Some(index) = self
                    .files_rows()
                    .iter()
                    .position(|(row, _, _)| row.trim_end_matches('/').eq_ignore_ascii_case(&name))
                {
                    self.files_selected = index;
                }
                self.push_term_line(format!("Klasör oluşturuldu: {name}"));
                self.open_and_focus(WindowId::Files);
            }
            Err(err) => self.push_term_line(err.to_owned()),
        }
        self.mark_window_dirty(WindowId::Files);
    }

    fn create_new_text_file(&mut self) {
        self.files_section = 1;
        let name = self.unique_esp_name("YENI", "TXT");
        match self.create_file_on_disk(&name, b"") {
            Ok(()) => {
                self.refresh_files_from_disk();
                if let Some(index) = self
                    .files_rows()
                    .iter()
                    .position(|(row, _, _)| row.eq_ignore_ascii_case(&name))
                {
                    self.files_selected = index;
                }
                self.store_notepad_active();
                self.notepad_tabs.push((name.clone(), String::new(), false));
                self.notepad_active = self.notepad_tabs.len() - 1;
                self.notepad_filename = name.clone();
                self.notepad_text.clear();
                self.notepad_dirty = false;
                self.notepad_selection = None;
                self.push_term_line(format!("Dosya oluşturuldu: {name}"));
                self.open_and_focus(WindowId::Notepad);
                self.mark_window_dirty(WindowId::Notepad);
            }
            Err(err) => self.push_term_line(err.to_owned()),
        }
        self.mark_window_dirty(WindowId::Files);
    }

    fn notepad_index_from_point(&self, px: i32, py: i32, win: Window) -> usize {
        let lx = px - (win.x + 22);
        let ly = py - (win.y + TITLEBAR_H + TAB_STRIP_H + 20);
        if lx < 0 || ly < 0 {
            return 0;
        }
        let row = (ly / 20).clamp(0, 15) as usize;
        let col = (lx / (GLYPH_W as i32 * 2)).clamp(0, 120) as usize;
        let mut index = 0usize;
        for (line_index, line) in self.notepad_text.lines().enumerate() {
            if line_index == row {
                return index.saturating_add(col.min(line.len()));
            }
            index = index.saturating_add(line.len()).saturating_add(1);
        }
        self.notepad_text.len()
    }

    fn selected_notepad_text(&self) -> String {
        if let Some((start, end)) = self.notepad_selection {
            let low = start.min(end).min(self.notepad_text.len());
            let high = start.max(end).min(self.notepad_text.len());
            return self.notepad_text[low..high].to_owned();
        }
        String::new()
    }

    fn copy_notepad_selection(&mut self) {
        self.notepad_clipboard = self.selected_notepad_text();
    }

    fn cut_notepad_selection(&mut self) {
        self.copy_notepad_selection();
        if let Some((start, end)) = self.notepad_selection {
            let low = start.min(end).min(self.notepad_text.len());
            let high = start.max(end).min(self.notepad_text.len());
            if low < high {
                self.notepad_text.replace_range(low..high, "");
                self.notepad_selection = Some((low, low));
                self.notepad_dirty = true;
            }
        }
    }

    fn paste_notepad_selection(&mut self) {
        if self.notepad_clipboard.is_empty() {
            return;
        }
        let at = self
            .notepad_selection
            .map_or(self.notepad_text.len(), |(start, end)| start.min(end));
        if at <= self.notepad_text.len() {
            self.notepad_text.insert_str(at, &self.notepad_clipboard);
            self.notepad_selection = Some((
                at + self.notepad_clipboard.len(),
                at + self.notepad_clipboard.len(),
            ));
            self.notepad_dirty = true;
        }
    }

    fn execute_command(&mut self, raw: &str) {
        let cmd = raw.trim();
        if cmd.is_empty() {
            return;
        }
        if cmd == "help" {
            self.push_term_line("help, neofetch, info, mem, uptime,".to_owned());
            self.push_term_line("clear, files, echo <txt>, open info/about/files".to_owned());
        } else if cmd == "neofetch" {
            let cpus = self.snapshot.online_cpus;
            let w = self.snapshot.fb_width;
            let h = self.snapshot.fb_height;
            let free = self.snapshot.free_ram_mib;
            let total = self.snapshot.total_ram_mib;
            self.push_term_line("  /\\   Zeld OS 0.2.0 Bloom".to_owned());
            self.push_term_line(format!(" /ZZ\\  Kernel: Rust x86_64 | CPU: {cpus}"));
            self.push_term_line(format!(" \\__/  GOP: {w}x{h} | RAM: {free}/{total}M"));
            self.push_term_line(format!(
                "       Uptime: {}s | DE: Zeld Glass",
                self.uptime_secs
            ));
        } else if cmd == "info" {
            let cpus = self.snapshot.online_cpus;
            let w = self.snapshot.fb_width;
            let h = self.snapshot.fb_height;
            self.push_term_line(format!("Zeld OS v0.2 | CPU:{cpus} | {w}x{h}"));
        } else if cmd == "mem" {
            let free = self.snapshot.free_ram_mib;
            let total = self.snapshot.total_ram_mib;
            let h_free = self.snapshot.heap_free_kib;
            let h_tot = self.snapshot.heap_total_kib;
            self.push_term_line(format!("RAM {free}/{total}M | Heap {h_free}/{h_tot}K"));
        } else if cmd == "uptime" {
            self.push_term_line(format!("Uptime: {} saniye", self.uptime_secs));
        } else if cmd == "clear" {
            self.term_lines.clear();
        } else if let Some(rest) = cmd.strip_prefix("echo ") {
            self.push_term_line(rest.to_owned());
        } else if cmd == "open info" {
            self.open_and_focus(WindowId::SysInfo);
            self.mark_window_dirty(WindowId::SysInfo);
            self.push_term_line("Sistem Monitoru acildi.".to_owned());
        } else if cmd == "open about" {
            self.open_and_focus(WindowId::About);
            self.mark_window_dirty(WindowId::About);
            self.push_term_line("Hakkinda acildi.".to_owned());
        } else if cmd == "files" || cmd == "open files" {
            self.open_and_focus(WindowId::Files);
            self.mark_window_dirty(WindowId::Files);
            self.push_term_line("Dosya Gezgini acildi.".to_owned());
        } else if cmd == "notepad" || cmd == "open notepad" {
            self.open_and_focus(WindowId::Notepad);
            self.mark_window_dirty(WindowId::Notepad);
            self.push_term_line("Not Defteri acildi.".to_owned());
        } else if let Some(name) = cmd.strip_prefix("save ") {
            self.notepad_filename = name.trim().to_owned();
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            match self.save_notepad_to_fat32() {
                Ok(()) => {
                    self.notepad_dirty = false;
                    self.push_term_line(format!("Not kaydedildi: {}", self.notepad_filename));
                }
                Err(err) => self.push_term_line(err.to_owned()),
            }
            #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
            {
                self.notepad_dirty = false;
                self.push_term_line(format!("Not kaydedildi: {}", self.notepad_filename));
            }
            self.mark_window_dirty(WindowId::Notepad);
        } else if let Some(name) = cmd
            .strip_prefix("open ")
            .filter(|name| name.ends_with(".txt") || name.ends_with(".TXT"))
        {
            self.notepad_filename = name.to_owned();
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            match self.open_notepad_from_fat32() {
                Ok(()) => self.push_term_line(format!("Dosya acildi: {}", self.notepad_filename)),
                Err(err) => self.push_term_line(err.to_owned()),
            }
            #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
            self.push_term_line(format!("Dosya acildi: {}", self.notepad_filename));
            self.mark_window_dirty(WindowId::Notepad);
        } else {
            self.push_term_line(format!("Bilinmeyen: '{cmd}' ('help' yazin)"));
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

    /// Topmost visible tabbed application.
    fn active_tabbed_window(&self) -> Option<WindowId> {
        self.windows
            .iter()
            .rev()
            .find(|w| {
                w.open
                    && !w.minimized
                    && matches!(
                        w.id,
                        WindowId::Terminal | WindowId::Files | WindowId::Notepad
                    )
            })
            .map(|w| w.id)
    }

    fn tab_titles(&self, id: WindowId) -> Vec<String> {
        match id {
            WindowId::Terminal => self.term_tabs.clone(),
            WindowId::Files => self.files_tabs.clone(),
            WindowId::Notepad => self
                .notepad_tabs
                .iter()
                .map(|(name, _, _)| name.clone())
                .collect(),
            _ => Vec::new(),
        }
    }

    fn active_tab(&self, id: WindowId) -> usize {
        match id {
            WindowId::Terminal => self.term_active,
            WindowId::Files => self.files_active,
            WindowId::Notepad => self.notepad_active,
            _ => 0,
        }
    }

    /// Persists the live notepad buffer into its tab slot.
    fn store_notepad_active(&mut self) {
        if let Some(slot) = self.notepad_tabs.get_mut(self.notepad_active) {
            slot.0 = self.notepad_filename.clone();
            slot.1 = self.notepad_text.clone();
            slot.2 = self.notepad_dirty;
        }
    }

    /// Loads a notepad tab slot into the live buffer.
    fn load_notepad_tab(&mut self, index: usize) {
        if let Some((name, text, dirty)) = self.notepad_tabs.get(index).cloned() {
            self.notepad_active = index;
            self.notepad_filename = name;
            self.notepad_text = text;
            self.notepad_dirty = dirty;
            self.notepad_selection = None;
        }
    }

    fn set_active_tab(&mut self, id: WindowId, index: usize) {
        match id {
            WindowId::Terminal => {
                if index < self.term_tabs.len() {
                    self.term_active = index;
                }
            }
            WindowId::Files => {
                if index < self.files_tabs.len() {
                    self.files_active = index;
                    self.files_selected = 0;
                }
            }
            WindowId::Notepad
                if index < self.notepad_tabs.len() && index != self.notepad_active =>
            {
                self.store_notepad_active();
                self.load_notepad_tab(index);
            }
            _ => {}
        }
        self.mark_window_dirty(id);
    }

    /// Opens a fresh tab in the active tabbed application.
    fn add_tab(&mut self, id: WindowId) {
        match id {
            WindowId::Terminal => {
                let n = self.term_tabs.len() + 1;
                self.term_tabs.push(format!("Terminal {n}"));
                self.term_active = self.term_tabs.len() - 1;
            }
            WindowId::Files => {
                let n = self.files_tabs.len() + 1;
                self.files_tabs.push(format!("Sekme {n}"));
                self.files_active = self.files_tabs.len() - 1;
                self.files_selected = 0;
            }
            WindowId::Notepad => {
                self.store_notepad_active();
                let n = self.notepad_tabs.len() + 1;
                self.notepad_tabs
                    .push((format!("yeni{n}.txt"), String::new(), false));
                self.notepad_active = self.notepad_tabs.len() - 1;
                self.notepad_filename = format!("yeni{n}.txt");
                self.notepad_text.clear();
                self.notepad_dirty = false;
                self.notepad_selection = None;
            }
            _ => return,
        }
        self.mark_window_dirty(id);
    }

    /// Closes one tab; the last tab of an app is never removed.
    fn close_tab(&mut self, id: WindowId, index: usize) {
        let len = match id {
            WindowId::Terminal => self.term_tabs.len(),
            WindowId::Files => self.files_tabs.len(),
            WindowId::Notepad => self.notepad_tabs.len(),
            _ => return,
        };
        if len <= 1 || index >= len {
            return;
        }
        match id {
            WindowId::Terminal => {
                self.term_tabs.remove(index);
                if self.term_active >= self.term_tabs.len() {
                    self.term_active = self.term_tabs.len() - 1;
                }
            }
            WindowId::Files => {
                self.files_tabs.remove(index);
                if self.files_active >= self.files_tabs.len() {
                    self.files_active = self.files_tabs.len() - 1;
                }
            }
            WindowId::Notepad => {
                self.store_notepad_active();
                self.notepad_tabs.remove(index);
                let next = if index >= self.notepad_tabs.len() {
                    self.notepad_tabs.len() - 1
                } else {
                    index
                };
                self.notepad_active = usize::MAX;
                self.load_notepad_tab(next);
            }
            _ => {}
        }
        self.mark_window_dirty(id);
    }

    /// Rectangle of tab `index` inside a window.
    fn tab_rect(&self, win: &Window, index: usize) -> Rect {
        Rect::new(
            win.x + 8 + index as i32 * (TAB_W + TAB_GAP),
            win.y + TITLEBAR_H + 3,
            TAB_W,
            TAB_STRIP_H - 5,
        )
    }

    /// Maps a click on the tab strip to `(index, close_zone)`.
    fn tab_hit(&self, win: &Window, px: i32, py: i32) -> Option<(usize, bool)> {
        if !(win.y + TITLEBAR_H..win.y + TITLEBAR_H + TAB_STRIP_H).contains(&py) {
            return None;
        }
        let count = self.tab_titles(win.id).len();
        for index in 0..count {
            let rect = self.tab_rect(win, index);
            if (rect.x..rect.x + rect.w).contains(&px) {
                let close = px >= rect.x + rect.w - 20;
                return Some((index, close));
            }
        }
        None
    }

    /// Files-list row under the cursor, if any.
    fn files_row_hit(&self, px: i32, py: i32) -> Option<usize> {
        let win = self
            .windows
            .iter()
            .rev()
            .find(|w| w.open && !w.minimized && w.id == WindowId::Files)?;
        let cy = win.y + TITLEBAR_H + TAB_STRIP_H + 6;
        let lx = win.x + 8 + FILES_SIDEBAR_W + 8;
        if px < lx || px >= win.x + win.w {
            return None;
        }
        let rows_y = cy + FILES_HEADER_H + 6;
        if py < rows_y || py >= win.y + win.h - 24 {
            return None;
        }
        let index = ((py - rows_y) / FILES_ROW_H) as usize;
        (index < self.files_rows().len()).then_some(index)
    }

    /// Resolves an in-flight file/icon drag against the drop targets.
    fn finish_drag(&mut self) {
        let mut full_redraw = false;
        let mut repaint = Rect::new(self.mouse_x - 160, self.mouse_y - 120, 320, 240);

        if let Some((index, _, _, active)) = self.file_drag.take()
            && active
        {
            let row = self.files_rows().get(index).cloned();
            if let Some((name, _, is_dir)) = row
                && !is_dir
                && self
                    .windows
                    .iter()
                    .rev()
                    .find(|w| w.open && !w.minimized)
                    .is_some_and(|w| {
                        w.id == WindowId::Notepad
                            && (w.x..w.x + w.w).contains(&self.mouse_x)
                            && (w.y..w.y + w.h).contains(&self.mouse_y)
                    })
            {
                match self.open_file_in_notepad(&name) {
                    Ok(()) => {
                        self.open_and_focus(WindowId::Notepad);
                        self.push_term_line(format!("Açıldı: {name}"));
                        self.mark_window_dirty(WindowId::Notepad);
                    }
                    Err(err) => self.push_term_line(err.to_owned()),
                }
            }
        }

        if let Some((id, sx, sy, active)) = self.icon_drag.take()
            && active
            && let Some(slot) = APP_ORDER.iter().position(|candidate| *candidate == id)
        {
            let (ox, oy) = self.icon_origin(slot);
            let (cell_w, cell_h) = self.icon_cell();
            let max_x = (self.width - cell_w).max(0);
            let max_y = (self.height - TASKBAR_H - cell_h).max(0);
            let nx = (ox + self.mouse_x - sx).clamp(0, max_x);
            let ny = (oy + self.mouse_y - sy).clamp(0, max_y);
            self.icon_positions[slot] = (nx, ny);
            full_redraw = true;
        }

        if full_redraw {
            repaint = Rect::new(0, 0, self.width, self.height);
        }
        self.mark_dirty_rect(repaint);
    }

    /// Middle-click closes the tab under the cursor.
    fn middle_click_tab(&mut self, px: i32, py: i32) {
        for idx in (0..self.windows.len()).rev() {
            let win = self.windows[idx];
            if !win.open || win.minimized {
                continue;
            }
            if !(win.x..win.x + win.w).contains(&px) || !(win.y..win.y + win.h).contains(&py) {
                continue;
            }
            if let Some((index, _)) = self.tab_hit(&win, px, py) {
                self.close_tab(win.id, index);
            }
            return;
        }
    }

    fn draw_tab_strip(&self, canvas: &mut Canvas, win: &Window, id: WindowId) {
        let titles = self.tab_titles(id);
        if titles.is_empty() {
            return;
        }
        let active = self.active_tab(id).min(titles.len() - 1);
        canvas.fill_rect_alpha(
            win.x + 6,
            win.y + TITLEBAR_H,
            win.w - 12,
            TAB_STRIP_H,
            0x0B1524,
            190,
        );
        for (index, title) in titles.iter().enumerate() {
            let rect = self.tab_rect(win, index);
            let selected = index == active;
            let bg = if selected { 0x1E3350 } else { 0x101B2D };
            canvas.fill_rounded_rect(rect.x, rect.y, rect.w, rect.h, 5, bg, 245);
            if selected {
                canvas.fill_rect_alpha(
                    rect.x + 8,
                    rect.y + rect.h - 2,
                    rect.w - 16,
                    2,
                    0x38BDF8,
                    230,
                );
            }
            let label: String = title.chars().take(8).collect();
            canvas.draw_text_scaled(
                rect.x + 8,
                rect.y + (rect.h - 16) / 2,
                &label,
                if selected { 0xF8FAFC } else { 0x94A3B8 },
                2,
            );
            canvas.draw_text_scaled(
                rect.x + rect.w - 18,
                rect.y + (rect.h - 16) / 2,
                "x",
                0x94A3B8,
                2,
            );
        }
    }

    fn open_and_focus(&mut self, id: WindowId) {
        if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
            win.open = true;
            win.minimized = false;
        }
        self.bring_to_front(id);
    }

    fn calc_value(&self) -> i64 {
        let mut value = 0i64;
        for byte in self.calc_display.bytes() {
            if byte.is_ascii_digit() {
                value = value
                    .saturating_mul(10)
                    .saturating_add(i64::from(byte - b'0'));
            }
        }
        value
    }

    fn calc_apply_pending(&mut self) {
        let rhs = self.calc_value();
        if let Some(op) = self.calc_pending {
            self.calc_acc = match op {
                '+' => self.calc_acc.saturating_add(rhs),
                '-' => self.calc_acc.saturating_sub(rhs),
                '*' => self.calc_acc.saturating_mul(rhs),
                '/' => {
                    if rhs == 0 {
                        self.calc_display = String::from("Hata");
                        self.calc_pending = None;
                        self.calc_fresh = true;
                        return;
                    }
                    self.calc_acc / rhs
                }
                _ => rhs,
            };
        } else {
            self.calc_acc = rhs;
        }
        self.calc_display = self.calc_acc.to_string();
        self.calc_fresh = true;
    }

    fn calc_reset(&mut self) {
        self.calc_display = String::from("0");
        self.calc_acc = 0;
        self.calc_pending = None;
        self.calc_fresh = true;
    }

    /// Handles calculator input; returns `true` when the key was consumed.
    fn handle_calculator_key(&mut self, key: KeyEvent) -> bool {
        match key {
            KeyEvent::Char(ch) => {
                if ch.is_ascii_digit() {
                    if self.calc_fresh || self.calc_display == "Hata" {
                        self.calc_display.clear();
                        self.calc_fresh = false;
                    }
                    if self.calc_display.len() < 15 {
                        self.calc_display.push(ch);
                    }
                } else if ch == '.' {
                    if self.calc_fresh || self.calc_display == "Hata" {
                        self.calc_display = String::from("0");
                        self.calc_fresh = false;
                    }
                    if !self.calc_display.contains('.') && self.calc_display.len() < 15 {
                        self.calc_display.push('.');
                    }
                } else if matches!(ch, '+' | '-' | '*' | '/') {
                    self.calc_apply_pending();
                    self.calc_pending = Some(ch);
                    self.calc_fresh = true;
                } else if ch == '=' {
                    self.calc_apply_pending();
                    self.calc_pending = None;
                } else if ch == 'c' || ch == 'C' {
                    self.calc_reset();
                } else if ch == '%' {
                    self.calc_display = (self.calc_value() / 100).to_string();
                    self.calc_fresh = true;
                } else {
                    return false;
                }
            }
            KeyEvent::Enter => {
                self.calc_apply_pending();
                self.calc_pending = None;
            }
            KeyEvent::Backspace => {
                if !self.calc_fresh {
                    self.calc_display.pop();
                    if self.calc_display.is_empty() || self.calc_display == "-" {
                        self.calc_display = String::from("0");
                        self.calc_fresh = true;
                    }
                }
            }
            KeyEvent::Escape => self.calc_reset(),
            _ => return false,
        }
        self.mark_window_dirty(WindowId::Calculator);
        true
    }

    /// Maps a click inside a calculator window to its key grid.
    fn calc_button_at(&self, win: &Window, px: i32, py: i32) -> Option<KeyEvent> {
        const KEYS: [[char; 4]; 5] = [
            ['C', '<', '/', '*'],
            ['7', '8', '9', '-'],
            ['4', '5', '6', '+'],
            ['1', '2', '3', '='],
            ['0', '0', '.', '%'],
        ];
        let pad = 10;
        let grid_x = win.x + pad;
        let grid_y = win.y + TITLEBAR_H + 74;
        let grid_w = win.w - pad * 2;
        let grid_h = win.h - TITLEBAR_H - 74 - pad;
        if px < grid_x || py < grid_y || px >= grid_x + grid_w || py >= grid_y + grid_h {
            return None;
        }
        let cell_w = grid_w / 4;
        let cell_h = grid_h / 5;
        let col = ((px - grid_x) / cell_w.max(1)).clamp(0, 3) as usize;
        let row = ((py - grid_y) / cell_h.max(1)).clamp(0, 4) as usize;
        // The zero key spans the first two columns of the last row.
        let ch = if row == 4 && col < 2 {
            '0'
        } else {
            KEYS[row][col]
        };
        Some(if ch == '<' {
            KeyEvent::Backspace
        } else {
            KeyEvent::Char(ch)
        })
    }

    /// Applies a popup-menu command to the shell.
    fn apply_menu_action(&mut self, action: MenuAction) {
        match action {
            MenuAction::Refresh => {
                self.refresh_files_from_disk();
                self.mark_dirty_rect(Rect::new(0, 0, self.width, self.height));
                self.push_term_line(String::from("Yenilendi"));
            }
            MenuAction::ViewMode(mode) => {
                self.set_icon_scale(if mode >= 2 { 2 } else { 1 });
            }
            MenuAction::ArrangeIcons => {
                self.arrange_icons();
                self.push_term_line(String::from("Simgeler hizalandi"));
            }
            MenuAction::SortMode(mode) => {
                self.files_sort = mode;
                self.files_selected = 0;
                self.mark_window_dirty(WindowId::Files);
            }
            MenuAction::NewFolder => {
                self.create_new_folder();
            }
            MenuAction::NewTextFile => {
                self.create_new_text_file();
            }
            MenuAction::OpenTerminal => {
                self.open_and_focus(WindowId::Terminal);
                self.mark_window_dirty(WindowId::Terminal);
            }
            MenuAction::OpenFiles => {
                self.open_and_focus(WindowId::Files);
                self.mark_window_dirty(WindowId::Files);
            }
            MenuAction::OpenNotepad => {
                self.open_and_focus(WindowId::Notepad);
                self.mark_window_dirty(WindowId::Notepad);
            }
            MenuAction::DisplaySettings => {
                self.settings_tab = 1;
                self.open_and_focus(WindowId::Settings);
                self.mark_window_dirty(WindowId::Settings);
            }
            MenuAction::TaskManager => {
                self.open_and_focus(WindowId::TaskManager);
                self.mark_window_dirty(WindowId::TaskManager);
            }
            MenuAction::TaskbarSettings => {
                self.settings_tab = 2;
                self.open_and_focus(WindowId::Settings);
                self.mark_window_dirty(WindowId::Settings);
            }
            MenuAction::ToggleStart => {
                self.start_menu_open = !self.start_menu_open;
                self.mark_dirty_rect(self.start_menu_bounds());
                self.mark_dirty_rect(self.taskbar_bounds());
            }
        }
        self.mark_dirty_rect(self.taskbar_center_bounds());
    }

    fn bring_to_front(&mut self, id: WindowId) {
        if let Some(pos) = self.windows.iter().position(|w| w.id == id) {
            let win = self.windows.remove(pos);
            self.windows.push(win);
        }
    }

    /// Renders only objects intersecting the dirty region into `canvas`, clipped to `dirty`.
    pub fn render_dirty(&mut self, canvas: &mut Canvas) -> Option<Rect> {
        let dirty = self.dirty_rect.take()?;

        canvas.set_clip(Some(dirty));
        canvas.blit_wallpaper_rect(&self.wallpaper, dirty);

        // Desktop icons can be repositioned freely, so redraw them every frame
        // (the canvas clip limits pixels to the dirty region).
        for (slot, id) in APP_ORDER.into_iter().enumerate() {
            let (ix, iy) = self.icon_origin(slot);
            self.draw_desktop_icon(canvas, ix, iy, id);
        }

        // Desktop watermark above the taskbar (windows still cover it when overlapping).
        let watermark = Rect::new(self.width - 214, self.height - TASKBAR_H - 26, 200, 20);
        if dirty.intersects(watermark) {
            let label = "Zeld OS - Bloom";
            let lx = self.width - label.len() as i32 * GLYPH_W as i32 - 18;
            let ly = self.height - TASKBAR_H - 22;
            canvas.draw_text(lx + 1, ly + 1, label, 0x020617);
            canvas.draw_text(lx, ly, label, 0x64748B);
        }

        // Floating windows in z-order (skip windows outside dirty rect for fast dragging).
        let active_id = self
            .windows
            .iter()
            .rfind(|w| w.open && !w.minimized)
            .map(|w| w.id);
        for win in &self.windows {
            if win.open && !win.minimized && dirty.intersects(win.bounds()) {
                self.draw_window(canvas, *win, active_id == Some(win.id));
            }
        }

        // Drag ghost for desktop icons and file rows.
        if let Some((id, _, _, true)) = self.icon_drag {
            let label = id.short_title();
            let w = label.chars().count() as i32 * GLYPH_W as i32 * 2 + 28;
            canvas.fill_rounded_rect(self.mouse_x + 10, self.mouse_y + 8, w, 32, 6, 0x1D4ED8, 235);
            canvas.draw_text_scaled(self.mouse_x + 22, self.mouse_y + 16, label, 0xF8FAFC, 2);
        }
        if let Some((index, _, _, true)) = self.file_drag
            && let Some((name, _, _)) = self.files_rows().get(index)
        {
            let label: String = name.chars().take(20).collect();
            let w = label.chars().count() as i32 * GLYPH_W as i32 * 2 + 28;
            canvas.fill_rounded_rect(self.mouse_x + 10, self.mouse_y + 8, w, 32, 6, 0x0D9488, 235);
            canvas.draw_text_scaled(self.mouse_x + 22, self.mouse_y + 16, &label, 0xF8FAFC, 2);
        }

        // Full-width Win11-style frosted dark glass taskbar.
        if dirty.intersects(self.taskbar_bounds()) {
            self.draw_taskbar(canvas, active_id);
        }

        // Centered Win11-style frosted Start Menu.
        if self.start_menu_open && dirty.intersects(self.start_menu_bounds()) {
            self.draw_start_menu(canvas);
        }

        if let Some(menu) = &self.context_menu {
            menu.render(canvas);
        }

        canvas.draw_cursor_scaled(self.mouse_x, self.mouse_y, self.cursor_scale());
        canvas.set_clip(None);
        self.compositor.present(Some(dirty));
        Some(dirty)
    }

    /// Renders the full screen into `canvas` (used for initial boot presentation).
    pub fn render(&mut self, canvas: &mut Canvas) {
        self.dirty_rect = Some(Rect::new(0, 0, self.width, self.height));
        let _ = self.render_dirty(canvas);
    }

    /// Draws an original multi-layered vector icon (no plain text boxes!).
    fn draw_vector_app_icon(&self, canvas: &mut Canvas, x: i32, y: i32, size: i32, id: WindowId) {
        let r = (size * 26) / 100;
        match id {
            WindowId::Terminal => {
                // Dark obsidian shell squircle + colored header + crisp prompt vector.
                canvas.fill_rounded_rect(x, y, size, size, r, 0x0F172A, 245);
                canvas.fill_rounded_rect(x + 2, y + 2, size - 4, size / 4, r / 2, 0x1E293B, 240);
                canvas.draw_rounded_outline(x, y, size, size, r, 0x38BDF8, 175);
                let mx = x + size / 4;
                let my = y + (size * 52) / 100;
                canvas.draw_line_aa(mx, my - 4, mx + 6, my, 1, 0x38BDF8, 255);
                canvas.draw_line_aa(mx + 6, my, mx, my + 4, 1, 0x38BDF8, 255);
                canvas.draw_line_aa(mx + 10, my + 4, mx + 17, my + 4, 1, 0xE2E8F0, 255);
            }
            WindowId::Files => {
                // Amber explorer folder with an open front flap and file lines.
                canvas.fill_rounded_rect(x, y, size, size, r, 0x7C2D12, 235);
                canvas.fill_rounded_rect(x + 2, y + 2, size - 4, size / 2, r / 2, 0xF59E0B, 120);
                canvas.draw_rounded_outline(x, y, size, size, r, 0xFCD34D, 200);
                canvas.fill_rounded_rect(x + 7, y + 12, size - 14, size - 19, 3, 0xFBBF24, 245);
                canvas.fill_rounded_rect(x + 7, y + 9, (size * 42) / 100, 5, 2, 0xFDE68A, 245);
                canvas.fill_rounded_rect(x + 9, y + 16, size - 18, size - 25, 2, 0xFFFBEB, 235);
                canvas.fill_rect_alpha(x + 13, y + 20, size - 26, 1, 0xD97706, 190);
                canvas.fill_rect_alpha(x + 13, y + 24, size - 30, 1, 0xD97706, 160);
            }
            WindowId::Notepad => {
                canvas.fill_rounded_rect(x, y, size, size, r, 0x2563EB, 245);
                canvas.draw_rounded_outline(x, y, size, size, r, 0xBFDBFE, 200);
                canvas.fill_rounded_rect(x + 8, y + 7, size - 16, size - 14, 2, 0xFFFFFF, 255);
                for row in 0..4 {
                    canvas.fill_rect_alpha(x + 13, y + 12 + row * 5, size - 26, 1, 0x64748B, 230);
                }
            }
            WindowId::SysInfo => {
                // Teal-blue glass card + rising metric bars + live EKG pulse line.
                canvas.fill_rounded_rect(x, y, size, size, r, 0x0F766E, 240);
                canvas.fill_rounded_rect(x + 2, y + 2, size - 4, size / 2, r / 2, 0x14B8A6, 120);
                canvas.draw_rounded_outline(x, y, size, size, r, 0x99F6E4, 190);
                let bw = (size / 7).max(3);
                let base_y = y + size - 7;
                canvas.fill_rounded_rect(x + 8, base_y - 8, bw, 8, 1, 0xCCFBF1, 220);
                canvas.fill_rounded_rect(x + 15, base_y - 14, bw, 14, 1, 0xFFFFFF, 240);
                canvas.fill_rounded_rect(x + 22, base_y - 10, bw, 10, 1, 0x99F6E4, 230);
                canvas.draw_line_aa(x + 6, y + 14, x + 13, y + 14, 1, 0xFFFFFF, 255);
                canvas.draw_line_aa(x + 13, y + 14, x + 17, y + 8, 1, 0xFEF08A, 255);
                canvas.draw_line_aa(x + 17, y + 8, x + 22, y + 17, 1, 0xFFFFFF, 255);
                canvas.draw_line_aa(x + 22, y + 17, x + size - 6, y + 12, 1, 0xFFFFFF, 255);
            }
            WindowId::Calculator => {
                // Violet calculator: pale display strip and key grid.
                canvas.fill_rounded_rect(x, y, size, size, r, 0x6D28D9, 245);
                canvas.draw_rounded_outline(x, y, size, size, r, 0xDDD6FE, 200);
                canvas.fill_rounded_rect(x + 5, y + 5, size - 10, size / 3, 2, 0xEDE9FE, 250);
                let cell = (size - 16) / 3;
                for row in 0..3 {
                    for col in 0..3 {
                        let px = x + 5 + col * (cell + 2);
                        let py = y + 7 + size / 3 + row * (cell + 2);
                        canvas.fill_rounded_rect(px, py, cell, cell, 1, 0xF5F3FF, 235);
                    }
                }
            }
            WindowId::Settings => {
                // Slate gear: outer ring + hub + four cardinal teeth.
                canvas.fill_rounded_rect(x, y, size, size, r, 0x475569, 245);
                canvas.draw_rounded_outline(x, y, size, size, r, 0xCBD5E1, 190);
                let cx = x + size / 2;
                let cy = y + size / 2;
                let tooth = (size / 6).max(3);
                for (dx, dy) in [(0i32, -1i32), (1, 0), (0, 1), (-1, 0)] {
                    canvas.fill_rounded_rect(
                        cx + dx * (size / 3) - tooth / 2,
                        cy + dy * (size / 3) - tooth / 2,
                        tooth,
                        tooth,
                        1,
                        0xCBD5E1,
                        235,
                    );
                }
                canvas.fill_circle_aa(cx, cy, size / 4, 0xCBD5E1, 235);
                canvas.fill_circle_aa(cx, cy, size / 9, 0x475569, 255);
            }
            WindowId::TaskManager => {
                // Teal performance graph with a pulse line.
                canvas.fill_rounded_rect(x, y, size, size, r, 0x0F766E, 245);
                canvas.draw_rounded_outline(x, y, size, size, r, 0x99F6E4, 190);
                let base = y + size - 7;
                for i in 0..4 {
                    let h = 5 + ((i * 7 + size) % (size / 2));
                    canvas.fill_rounded_rect(
                        x + 7 + i * ((size - 14) / 4),
                        base - h,
                        (size - 14) / 6,
                        h,
                        1,
                        0xCCFBF1,
                        220,
                    );
                }
            }
            WindowId::About => {
                // Cobalt-azure crystal medallion with inner 4-diamond Zeld emblem.
                canvas.fill_rounded_rect(x, y, size, size, r, 0x1D4ED8, 245);
                canvas.fill_rounded_rect(x + 2, y + 2, size - 4, size / 2, r / 2, 0x38BDF8, 110);
                canvas.draw_rounded_outline(x, y, size, size, r, 0xBAE6FD, 200);
                let cx = x + size / 2;
                let cy = y + size / 2;
                let s = (size / 6).max(4);
                canvas.fill_rounded_rect(cx - s - 1, cy - s - 1, s, s, 2, 0xFFFFFF, 245);
                canvas.fill_rounded_rect(cx + 1, cy - s - 1, s, s, 2, 0xBAE6FD, 245);
                canvas.fill_rounded_rect(cx - s - 1, cy + 1, s, s, 2, 0x7DD3FC, 245);
                canvas.fill_rounded_rect(cx + 1, cy + 1, s, s, 2, 0xE0F2FE, 245);
            }
        }
    }

    fn draw_desktop_icon(&self, canvas: &mut Canvas, x: i32, y: i32, id: WindowId) {
        let (cell_w, cell_h) = self.icon_cell();
        let large = self.icon_scale >= 2;
        let hovered = self.hover == HoverTarget::DesktopIcon(id);
        if hovered {
            canvas.fill_rounded_rect(x, y, cell_w, cell_h, 10, 0xCBD5E1, 38);
            canvas.draw_rounded_outline(x, y, cell_w, cell_h, 10, 0xBAE6FD, 140);
        }

        let icon_size = if large { 64 } else { 32 };
        let icon_x = x + (cell_w - icon_size) / 2;
        let icon_y = y + if large { 10 } else { 6 };
        self.draw_vector_app_icon(canvas, icon_x, icon_y, icon_size, id);

        let label = match id {
            WindowId::Terminal => "Terminal",
            WindowId::Files => "Dosyalar",
            WindowId::Notepad => "Not Defteri",
            WindowId::Calculator => "Hesap",
            WindowId::Settings => "Ayarlar",
            WindowId::TaskManager => "Görev",
            WindowId::SysInfo => "Monitör",
            WindowId::About => "Hakkında",
        };
        let scale = if large { 2 } else { 1 };
        let line_h = 8 * scale + 2;
        let mut lines: Vec<&str> = Vec::new();
        if large && let Some((first, second)) = label.split_once(' ') {
            lines.push(first);
            lines.push(second);
        } else {
            lines.push(label);
        }
        let text_top = icon_y + icon_size + 6;
        for (index, line) in lines.iter().take(2).enumerate() {
            let width = line.chars().count() as i32 * GLYPH_W as i32 * scale;
            let lx = x + (cell_w - width) / 2;
            let ly = text_top + index as i32 * line_h;
            let shadow = 0x050914;
            canvas.draw_text_scaled(lx + 1, ly + 1, line, shadow, scale as usize);
            canvas.draw_text_scaled(lx, ly, line, 0xF8FAFC, scale as usize);
        }
    }

    fn draw_taskbar(&self, canvas: &mut Canvas, active_id: Option<WindowId>) {
        let bar_y = self.height - TASKBAR_H;
        // Windows 11-inspired neutral acrylic taskbar: flat, low-contrast, no Bloom glow.
        canvas.fill_rect_alpha(0, bar_y, self.width, TASKBAR_H, 0x1F2A38, 238);
        canvas.fill_rect_alpha(0, bar_y, self.width, 1, 0x64748B, 125);

        // Centered Start button + app icons.
        let cluster_x = (self.width - DOCK_CLUSTER_W) / 2;
        // Windows 11-style centered app strip; no floating dock pill.
        canvas.fill_rounded_rect(cluster_x + 48, bar_y + 5, 272, 38, 8, 0x263445, 220);
        canvas.draw_rounded_outline(cluster_x + 48, bar_y + 5, 272, 38, 8, 0x46576A, 100);
        let start_bg = if self.start_menu_open {
            0x1D4ED8
        } else if self.hover == HoverTarget::StartBtn {
            0x1E293B
        } else {
            0x152036
        };
        canvas.fill_rounded_rect(cluster_x + 2, bar_y + 4, 38, 36, 9, start_bg, 220);
        if self.start_menu_open || self.hover == HoverTarget::StartBtn {
            canvas.draw_rounded_outline(cluster_x + 2, bar_y + 4, 38, 36, 9, 0x38BDF8, 180);
        }
        // Four-pane Windows Start emblem, built without an external glyph asset.
        let sx = cluster_x + 12;
        let sy = bar_y + 14;
        canvas.fill_rect(sx, sy, 9, 9, 0xE2E8F0);
        canvas.fill_rect(sx + 11, sy, 9, 9, 0xE2E8F0);
        canvas.fill_rect(sx, sy + 11, 9, 9, 0xE2E8F0);
        canvas.fill_rect(sx + 11, sy + 11, 9, 9, 0xE2E8F0);

        for (i, id) in APP_ORDER.into_iter().enumerate() {
            let ax = cluster_x + 56 + (i as i32) * DOCK_SLOT_W;
            let ay = bar_y + 4;
            let win = self.windows.iter().find(|w| w.id == id);
            let is_open = win.is_some_and(|w| w.open);
            let is_active = active_id == Some(id);
            let is_hover = self.hover == HoverTarget::DockApp(id);

            if is_active || is_hover {
                let bg = if is_active { 0x1E3A5F } else { 0x17243D };
                canvas.fill_rounded_rect(ax, ay, 44, 36, 9, bg, 225);
                if is_active {
                    canvas.draw_rounded_outline(ax, ay, 44, 36, 9, 0x38BDF8, 145);
                }
            }

            self.draw_vector_app_icon(canvas, ax + 8, ay + 4, 28, id);

            if is_open {
                let bar_w = if is_active { 18 } else { 8 };
                let bar_x = ax + (44 - bar_w) / 2;
                let bar_col = if is_active { 0x38BDF8 } else { 0x94A3B8 };
                canvas.fill_rounded_rect(bar_x, bar_y + TASKBAR_H - 4, bar_w, 3, 1, bar_col, 255);
            }
        }

        // Right system tray (CPU, RAM, live uptime clock).
        let mins = (self.uptime_secs / 60) % 100;
        let secs = self.uptime_secs % 60;
        let tray = format!(
            "CPU:{}  {}M  {:02}:{:02}",
            self.snapshot.online_cpus, self.snapshot.free_ram_mib, mins, secs
        );
        let tw = tray.len() as i32 * GLYPH_W as i32;
        let tx = self.width - tw - 16;
        if tx > cluster_x + 276 {
            canvas.fill_rounded_rect(tx - 22, bar_y + 8, tw + 30, 32, 8, 0x263445, 220);
            canvas.draw_rounded_outline(tx - 22, bar_y + 8, tw + 30, 32, 8, 0x46576A, 110);
            canvas.fill_circle_aa(tx - 10, bar_y + TASKBAR_H / 2, 3, 0x22C55E, 255);
            canvas.draw_text(tx, bar_y + 18, &tray, 0xE2E8F0);
        }
    }

    fn draw_start_menu(&self, canvas: &mut Canvas) {
        let mx = (self.width - START_MENU_W) / 2;
        let my = self.height - TASKBAR_H - START_MENU_H - 10;

        canvas.draw_soft_shadow(mx, my, START_MENU_W, START_MENU_H, 14, 2);
        canvas.fill_rounded_rect(mx, my, START_MENU_W, START_MENU_H, 12, 0x202C3A, 248);
        canvas.draw_rounded_outline(mx, my, START_MENU_W, START_MENU_H, 12, 0x64748B, 150);

        // Windows 11-style search and pinned app grid.
        canvas.fill_rounded_rect(mx + 18, my + 16, START_MENU_W - 36, 32, 8, 0x2D3A49, 255);
        canvas.draw_rounded_outline(mx + 18, my + 16, START_MENU_W - 36, 32, 8, 0x526174, 180);
        canvas.fill_circle_aa(mx + 34, my + 32, 5, 0x94A3B8, 255);
        let search_label = if self.start_search.is_empty() {
            "Uygulamalarda ara...".to_owned()
        } else {
            format!("Ara: {}", self.start_search)
        };
        canvas.draw_text(mx + 48, my + 28, &search_label, 0x94A3B8);

        canvas.draw_text(mx + 22, my + 64, "Sabitlenenler", 0xF8FAFC);

        let query = self.start_search.to_lowercase();
        let items: Vec<(WindowId, &str)> = APP_ORDER
            .into_iter()
            .map(|id| (id, id.short_title()))
            .filter(|(_, label)| query.is_empty() || label.to_lowercase().contains(&query))
            .take(8)
            .collect();
        for (i, (id, label)) in items.into_iter().enumerate() {
            let (tx, ty) = self.tile_origin(i as i32, mx, my);
            let hovered = self.hover == HoverTarget::StartItem(id);
            if hovered {
                canvas.fill_rounded_rect(tx, ty, START_TILE_W, START_TILE_H, 12, 0x1E3A5F, 240);
                canvas.draw_rounded_outline(tx, ty, START_TILE_W, START_TILE_H, 12, 0x38BDF8, 190);
            } else {
                canvas.fill_rounded_rect(tx, ty, START_TILE_W, START_TILE_H, 12, 0x15223C, 200);
                canvas.draw_rounded_outline(tx, ty, START_TILE_W, START_TILE_H, 12, 0x27354F, 150);
            }
            self.draw_vector_app_icon(canvas, tx + 20, ty + 12, 40, id);
            let lx = tx + (START_TILE_W - label.len() as i32 * GLYPH_W as i32) / 2;
            canvas.draw_text(lx, ty + 62, label, 0xE2E8F0);
        }

        // Divider above the power section.
        canvas.fill_rect_alpha(
            mx + 22,
            my + START_TILE_Y + START_TILE_ROW_STEP + START_TILE_H + 8,
            START_MENU_W - 44,
            1,
            0x334155,
            170,
        );

        // Restart / shutdown rows.
        for (i, action) in [PowerAction::Restart, PowerAction::Shutdown]
            .into_iter()
            .enumerate()
        {
            let ry = my + START_REC_Y + (i as i32) * START_REC_STEP;
            let rx = mx + 22;
            let hovered = self.hover == HoverTarget::PowerBtn(action);
            let accent = match action {
                PowerAction::Restart => 0x38BDF8,
                PowerAction::Shutdown => 0xF87171,
            };
            let bg = if hovered { 0x1C2C48 } else { 0x131F36 };
            canvas.fill_rounded_rect(rx, ry, START_REC_W, START_REC_H, 10, bg, 225);
            if hovered {
                canvas.draw_rounded_outline(rx, ry, START_REC_W, START_REC_H, 10, accent, 190);
            }
            let icon_cx = rx + 20;
            let icon_cy = ry + START_REC_H / 2;
            canvas.fill_circle_aa(icon_cx, icon_cy, 10, accent, hovered as u8 * 40 + 55);
            match action {
                PowerAction::Restart => {
                    // Circular restart arrow built from arcs + arrowhead.
                    canvas.draw_circle_outline_aa(icon_cx, icon_cy, 5, 1, accent, 255);
                    canvas.draw_line_aa(
                        icon_cx + 2,
                        icon_cy - 7,
                        icon_cx + 7,
                        icon_cy - 5,
                        1,
                        accent,
                        255,
                    );
                    canvas.draw_line_aa(
                        icon_cx + 7,
                        icon_cy - 5,
                        icon_cx + 4,
                        icon_cy - 1,
                        1,
                        accent,
                        255,
                    );
                }
                PowerAction::Shutdown => {
                    canvas.draw_circle_outline_aa(icon_cx, icon_cy, 5, 1, accent, 255);
                    canvas.draw_line_aa(icon_cx, icon_cy - 8, icon_cx, icon_cy - 1, 1, accent, 255);
                }
            }
            let label = match action {
                PowerAction::Restart => "Yeniden Baslat",
                PowerAction::Shutdown => "Kapat",
            };
            canvas.draw_text(rx + 40, ry + 8, label, 0xF1F5F9);
            let hint = match action {
                PowerAction::Restart => "Sistemi yeniden yukle",
                PowerAction::Shutdown => "Gucu kapat (ACPI S5)",
            };
            canvas.draw_text(rx + 40, ry + 19, hint, 0x7C8BA1);
        }

        // Bottom user profile bar.
        canvas.fill_rect_alpha(
            mx + 1,
            my + START_MENU_H - 48,
            START_MENU_W - 2,
            47,
            0x0B1224,
            235,
        );
        canvas.fill_rect_alpha(
            mx + 1,
            my + START_MENU_H - 48,
            START_MENU_W - 2,
            1,
            0x334155,
            190,
        );
        canvas.fill_circle_aa(mx + 34, my + START_MENU_H - 24, 11, 0x0284C7, 255);
        canvas.draw_text(mx + 31, my + START_MENU_H - 28, "Z", 0xFFFFFF);
        canvas.draw_text(mx + 54, my + START_MENU_H - 32, "Zeld Kullanici", 0xE2E8F0);
        canvas.draw_text(mx + 54, my + START_MENU_H - 19, "Yerel oturum", 0x7C8BA1);
    }

    fn draw_window(&self, canvas: &mut Canvas, win: Window, active: bool) {
        canvas.draw_soft_shadow(win.x, win.y, win.w, win.h, 12, 3);
        let body_alpha = if active { 238 } else { 222 };
        canvas.fill_rounded_rect(win.x, win.y, win.w, win.h, 10, 0x202C3A, body_alpha);

        let title_bg = if active { 0x263445 } else { 0x222D3B };
        canvas.fill_rounded_rect(win.x, win.y, win.w, TITLEBAR_H, 12, title_bg, 245);
        canvas.fill_rect_alpha(win.x + 14, win.y + 1, win.w - 28, 1, 0x93C5FD, 70);
        canvas.fill_rect_alpha(win.x, win.y + TITLEBAR_H - 8, win.w, 8, title_bg, 245);
        canvas.fill_rect_alpha(win.x + 1, win.y + TITLEBAR_H, win.w - 2, 1, 0x475569, 100);

        let border = if active { 0x64748B } else { 0x475569 };
        canvas.draw_rounded_outline(
            win.x,
            win.y,
            win.w,
            win.h,
            12,
            border,
            if active { 170 } else { 95 },
        );

        canvas.fill_circle_aa(win.x + 16, win.y + TITLEBAR_H / 2, 5, win.id.accent(), 255);
        canvas.draw_text_scaled(
            win.x + 28,
            win.y + (TITLEBAR_H - 16) / 2,
            win.id.title(),
            0xF8FAFC,
            2,
        );

        let cy = win.y + TITLEBAR_H / 2;
        let min_cx = win.x + win.w - 40;
        let close_cx = win.x + win.w - 18;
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
        canvas.fill_rect(min_cx - 10, cy - 10, 20, 20, min_col);
        canvas.fill_rect(min_cx - 4, cy, 8, 1, 0xF8FAFC);
        canvas.fill_rect(close_cx - 10, cy - 10, 20, 20, close_col);
        canvas.draw_text(close_cx - 3, cy - 4, "x", 0xFFFFFF);

        let bx = win.x + 14;
        let by = win.y + TITLEBAR_H + 12;
        match win.id {
            WindowId::Notepad => {
                self.draw_tab_strip(canvas, &win, WindowId::Notepad);
                let tab_top = win.y + TITLEBAR_H + TAB_STRIP_H;
                canvas.fill_rounded_rect(
                    win.x + 8,
                    tab_top + 4,
                    win.w - 16,
                    win.h - TITLEBAR_H - TAB_STRIP_H - 12,
                    6,
                    0xF8FAFC,
                    255,
                );
                canvas.fill_rounded_rect(bx, tab_top + 10, 76, 24, 5, 0xE2E8F0, 255);
                canvas.draw_text_scaled(bx + 14, tab_top + 14, "Aç", 0x1E293B, 2);
                canvas.fill_rounded_rect(bx + 84, tab_top + 10, 116, 24, 5, 0x2563EB, 255);
                canvas.draw_text_scaled(bx + 96, tab_top + 14, "Kaydet", 0xFFFFFF, 2);
                let mut ly = by + TAB_STRIP_H + 30;
                for line in self.notepad_text.lines().take(14) {
                    canvas.draw_text_scaled(
                        bx + 4,
                        ly,
                        &line.chars().take(38).collect::<String>(),
                        0x1E293B,
                        2,
                    );
                    ly += 20;
                }
                if let Some((start, end)) = self.notepad_selection {
                    let low = start.min(end).min(self.notepad_text.len());
                    let high = start.max(end).min(self.notepad_text.len());
                    if low < high {
                        let selected = &self.notepad_text[low..high];
                        let width = (selected.len() as i32 * GLYPH_W as i32 * 2).min(win.w - 24);
                        canvas.fill_rect_alpha(
                            bx + 4,
                            by + TAB_STRIP_H + 30,
                            width,
                            16,
                            0x2563EB,
                            110,
                        );
                    }
                }
                canvas.draw_text(
                    bx,
                    win.y + win.h - 22,
                    &format!(
                        "{}{}",
                        self.notepad_filename,
                        if self.notepad_dirty { "  *" } else { "" }
                    ),
                    0x64748B,
                );
                if self.notepad_context_open {
                    let mx = self.notepad_context_x.min(win.x + win.w - 150);
                    let my = self.notepad_context_y.min(win.y + win.h - 78);
                    canvas.draw_soft_shadow(mx, my, 140, 68, 8, 2);
                    canvas.fill_rounded_rect(mx, my, 140, 68, 8, 0xF8FAFC, 255);
                    canvas.draw_rounded_outline(mx, my, 140, 68, 8, 0x94A3B8, 160);
                    canvas.draw_text(mx + 12, my + 12, "Kes", 0x1E293B);
                    canvas.draw_text(mx + 12, my + 30, "Kopyala", 0x1E293B);
                    canvas.draw_text(mx + 12, my + 48, "Yapistir", 0x1E293B);
                }
            }
            WindowId::Files => {
                self.draw_tab_strip(canvas, &win, WindowId::Files);
                let cy = win.y + TITLEBAR_H + TAB_STRIP_H + 6;
                let content_h = win.h - TITLEBAR_H - TAB_STRIP_H - 14;
                canvas.fill_rounded_rect(
                    win.x + 8,
                    cy,
                    FILES_SIDEBAR_W,
                    content_h,
                    8,
                    0x0A1220,
                    235,
                );
                canvas.draw_rounded_outline(
                    win.x + 8,
                    cy,
                    FILES_SIDEBAR_W,
                    content_h,
                    8,
                    0x1E293B,
                    160,
                );
                let titles = ["Tümü", "ESP", "Sistem"];
                for (slot, title) in titles.iter().enumerate() {
                    let ry = cy + 34 + slot as i32 * FILES_SIDEBAR_ROW_H;
                    let selected = self.files_section == slot;
                    if selected {
                        canvas.fill_rounded_rect(
                            win.x + 12,
                            ry,
                            FILES_SIDEBAR_W - 8,
                            FILES_SIDEBAR_ROW_H - 6,
                            6,
                            0x1E3A5F,
                            235,
                        );
                    }
                    let dot = match slot {
                        0 => 0xF59E0B,
                        1 => 0x38BDF8,
                        _ => 0x14B8A6,
                    };
                    canvas.fill_circle_aa(
                        win.x + 24,
                        ry + FILES_SIDEBAR_ROW_H / 2 - 3,
                        5,
                        dot,
                        255,
                    );
                    canvas.draw_text_scaled(
                        win.x + 38,
                        ry + (FILES_SIDEBAR_ROW_H - 6 - 16) / 2 + 1,
                        title,
                        if selected { 0xF8FAFC } else { 0x94A3B8 },
                        2,
                    );
                }

                let lx = win.x + 8 + FILES_SIDEBAR_W + 8;
                let list_w = win.w - FILES_SIDEBAR_W - 24;
                canvas.fill_rounded_rect(lx, cy, list_w, FILES_HEADER_H, 7, 0x101C31, 235);
                canvas.draw_text_scaled(lx + 10, cy + 9, "zeld-vfs  /  esp", 0x7DD3FC, 2);

                let rows = self.files_rows();
                let mut ry = cy + FILES_HEADER_H + 6;
                for (index, (name, kind, is_dir)) in rows.iter().enumerate() {
                    if ry + FILES_ROW_H > win.y + win.h - 24 {
                        break;
                    }
                    let selected = index == self.files_selected;
                    if selected {
                        canvas.fill_rounded_rect(lx, ry, list_w, FILES_ROW_H - 2, 5, 0x1E3A5F, 220);
                    }
                    if *is_dir {
                        canvas.fill_rounded_rect(lx + 8, ry + 9, 18, 13, 2, 0xF59E0B, 235);
                        canvas.fill_rect(lx + 10, ry + 6, 8, 4, 0xFBBF24);
                    } else {
                        canvas.fill_rounded_rect(lx + 10, ry + 6, 14, 18, 2, 0x334155, 240);
                        canvas.fill_rect_alpha(lx + 13, ry + 11, 8, 1, 0x94A3B8, 200);
                        canvas.fill_rect_alpha(lx + 13, ry + 15, 8, 1, 0x94A3B8, 160);
                    }
                    let depth = name
                        .matches('/')
                        .count()
                        .saturating_sub(usize::from(*is_dir));
                    let display: String = name.chars().take(24).collect();
                    canvas.draw_text_scaled(
                        lx + 32 + depth as i32 * 14,
                        ry + 7,
                        &display,
                        if selected { 0xF8FAFC } else { 0xCBD5E1 },
                        2,
                    );
                    let kw = kind.chars().count() as i32 * GLYPH_W as i32 * 2;
                    canvas.draw_text_scaled(lx + list_w - kw - 10, ry + 7, kind, 0x64748B, 2);
                    ry += FILES_ROW_H;
                }
                let footer = format!("{} öğe  |  çift tık: aç", rows.len());
                canvas.draw_text(lx, win.y + win.h - 20, &footer, 0x64748B);
            }
            WindowId::Terminal => {
                self.draw_tab_strip(canvas, &win, WindowId::Terminal);
                canvas.fill_rounded_rect(
                    win.x + 6,
                    win.y + TITLEBAR_H + TAB_STRIP_H + 4,
                    win.w - 12,
                    win.h - TITLEBAR_H - TAB_STRIP_H - 10,
                    8,
                    0x060A13,
                    240,
                );
                let line_step = (GLYPH_H * 2 + 4) as i32;
                let max_visible =
                    ((win.h - TITLEBAR_H - TAB_STRIP_H - 38) / line_step).max(1) as usize;
                let max_chars = ((win.w - 40) / (GLYPH_W as i32 * 2)).max(8) as usize;
                let start = self.term_lines.len().saturating_sub(max_visible);
                let mut ly = by + TAB_STRIP_H;
                for line in &self.term_lines[start..] {
                    let color = if line.starts_with("zeld>") {
                        0x38BDF8
                    } else if line.starts_with(" /") || line.starts_with(" \\") {
                        0x14B8A6
                    } else {
                        0xCBD5E1
                    };
                    let clip: String = line.chars().take(max_chars).collect();
                    canvas.draw_text_scaled(bx, ly, &clip, color, 2);
                    ly += line_step;
                }
                let prompt = format!("zeld> {}_", self.term_input);
                let clip: String = prompt.chars().take(max_chars).collect();
                canvas.draw_text_scaled(bx, ly, &clip, 0x4ADE80, 2);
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
                let bar_w = win.w - 28;

                canvas.draw_text(
                    bx,
                    by,
                    &format!(
                        "RAM ({used_ram}/{}M) %{ram_pct}",
                        self.snapshot.total_ram_mib
                    ),
                    0xE2E8F0,
                );
                self.draw_progress_bar(
                    canvas,
                    Rect::new(bx, by + 13, bar_w, 10),
                    ram_pct,
                    0x38BDF8,
                );

                canvas.draw_text(
                    bx,
                    by + 34,
                    &format!(
                        "Heap ({used_heap}/{}K) %{heap_pct}",
                        self.snapshot.heap_total_kib
                    ),
                    0xE2E8F0,
                );
                self.draw_progress_bar(
                    canvas,
                    Rect::new(bx, by + 47, bar_w, 10),
                    heap_pct,
                    0x14B8A6,
                );

                let rows = [
                    "Sistem : Zeld OS 0.2 Bloom".to_owned(),
                    format!("CPU    : {} cekirdek", self.snapshot.online_cpus),
                    format!(
                        "Ekran  : {}x{} GOP",
                        self.snapshot.fb_width, self.snapshot.fb_height
                    ),
                    format!("LAPIC  : 0x{:x}", self.snapshot.lapic_addr),
                    format!("IOAPIC : {} IRQ hatti", self.snapshot.ioapic_redirs),
                    format!(
                        "Ring3  : {} surec / {} IPC",
                        self.snapshot.ring3_procs, self.snapshot.ipc_msgs
                    ),
                    format!("Sure   : {} sn", self.uptime_secs),
                ];
                for (i, row) in rows.iter().enumerate() {
                    canvas.draw_text(bx, by + 74 + (i as i32) * 21, row, 0xCBD5E1);
                }
            }
            WindowId::Calculator => {
                canvas.fill_rounded_rect(
                    win.x + 6,
                    win.y + TITLEBAR_H + 4,
                    win.w - 12,
                    win.h - TITLEBAR_H - 12,
                    8,
                    0x0B1220,
                    244,
                );
                let pad = 10;
                let display = Rect::new(win.x + pad, win.y + TITLEBAR_H + 10, win.w - pad * 2, 56);
                canvas.fill_rounded_rect(
                    display.x, display.y, display.w, display.h, 6, 0x111C33, 250,
                );
                canvas.draw_rounded_outline(
                    display.x, display.y, display.w, display.h, 6, 0x1F3352, 200,
                );
                let text_w = self.calc_display.chars().count() as i32 * GLYPH_W as i32;
                canvas.draw_text(
                    display.x + display.w - text_w - 10,
                    display.y + 20,
                    &self.calc_display,
                    0xE2F3FF,
                );
                if let Some(op) = self.calc_pending {
                    canvas.draw_text(display.x + 10, display.y + 8, &op.to_string(), 0x38BDF8);
                }

                let grid = Rect::new(
                    win.x + pad,
                    win.y + TITLEBAR_H + 74,
                    win.w - pad * 2,
                    win.h - TITLEBAR_H - 74 - pad,
                );
                let cell_w = grid.w / 4;
                let cell_h = grid.h / 5;
                let keys = [
                    ["C", "<", "/", "*"],
                    ["7", "8", "9", "-"],
                    ["4", "5", "6", "+"],
                    ["1", "2", "3", "="],
                    ["0", "", ".", "%"],
                ];
                for (row, line) in keys.iter().enumerate() {
                    for (col, label) in line.iter().enumerate() {
                        if label.is_empty() {
                            continue;
                        }
                        let x = grid.x + col as i32 * cell_w + 2;
                        let y = grid.y + row as i32 * cell_h + 2;
                        let w = if row == 4 && col == 0 {
                            cell_w * 2 - 4
                        } else {
                            cell_w - 4
                        };
                        let accent = matches!(*label, "=" | "/" | "*" | "-" | "+");
                        let bg = if accent {
                            0x1D4ED8
                        } else if *label == "C" {
                            0xB91C1C
                        } else {
                            0x1E293B
                        };
                        canvas.fill_rounded_rect(x, y, w, cell_h - 4, 5, bg, 240);
                        let lx = x + (w - label.len() as i32 * GLYPH_W as i32) / 2;
                        let ly = y + (cell_h - 4 - GLYPH_H as i32) / 2;
                        canvas.draw_text(lx, ly, label, 0xF8FAFC);
                    }
                }
            }
            WindowId::Settings => {
                canvas.fill_rounded_rect(
                    win.x + 8,
                    win.y + TITLEBAR_H + 4,
                    win.w - 16,
                    win.h - TITLEBAR_H - 12,
                    8,
                    0xF8FAFC,
                    252,
                );
                let tabs = ["Sistem", "Gorunum", "Gorev Cubugu"];
                let tab_w = (win.w - 28) / 3;
                for (i, title) in tabs.iter().enumerate() {
                    let tx = win.x + 14 + i as i32 * tab_w;
                    let selected = self.settings_tab == i;
                    let bg = if selected { 0x2563EB } else { 0xE2E8F0 };
                    let fg = if selected { 0xF8FAFC } else { 0x334155 };
                    canvas.fill_rounded_rect(tx, win.y + TITLEBAR_H + 8, tab_w - 4, 26, 5, bg, 240);
                    canvas.draw_text(tx + 10, win.y + TITLEBAR_H + 17, title, fg);
                }

                let mut ly = win.y + TITLEBAR_H + 52;
                let rows: [&str; 5] = match self.settings_tab {
                    0 => [
                        "Zeld OS 0.2 Bloom",
                        "Cekirdek : Rust no_std (monolitik)",
                        "Bellek   : 4 KiB sayfa, W^X",
                        "Grafik   : GOP framebuffer",
                        "Girdi    : PS/2 + IntelliMouse",
                    ],
                    1 => [
                        "Tema      : Aurora Bloom (koyu)",
                        "Vurgu     : Sky 500",
                        "Pencere   : Yuvarlatilmis 12 px",
                        "Yazi      : 8x8 bitmap (olcek 1)",
                        "Animasyon : Dirty-rect compositor",
                    ],
                    _ => [
                        "Konum     : Alt, ortalanmis",
                        "Yukseklik : 48 px cam panel",
                        "Simgeler  : 8 uygulama",
                        "Tiklama   : Tek tik odak, cift tik ac",
                        "Sag tik   : Win11 baglam menusu",
                    ],
                };
                for (i, row) in rows.iter().enumerate() {
                    if i % 2 == 0 {
                        canvas.fill_rounded_rect(
                            win.x + 14,
                            ly - 5,
                            win.w - 28,
                            24,
                            4,
                            0xEEF2F7,
                            255,
                        );
                    }
                    canvas.draw_text(win.x + 24, ly, row, 0x1E293B);
                    ly += 28;
                }
                canvas.draw_text(
                    win.x + 14,
                    win.y + win.h - 22,
                    "Ayarlar  -  degisiklikler aninda uygulanir",
                    0x64748B,
                );
            }
            WindowId::TaskManager => {
                canvas.fill_rounded_rect(
                    win.x + 8,
                    win.y + TITLEBAR_H + 4,
                    win.w - 16,
                    win.h - TITLEBAR_H - 12,
                    8,
                    0x0A1220,
                    246,
                );
                let tabs = ["Surecler", "Performans"];
                let tab_w = (win.w - 28) / 2;
                for (i, title) in tabs.iter().enumerate() {
                    let tx = win.x + 14 + i as i32 * tab_w;
                    let selected = self.task_tab == i;
                    let bg = if selected { 0x0D9488 } else { 0x1E293B };
                    let fg = if selected { 0xF8FAFC } else { 0x94A3B8 };
                    canvas.fill_rounded_rect(tx, win.y + TITLEBAR_H + 8, tab_w - 4, 26, 5, bg, 240);
                    canvas.draw_text(tx + 10, win.y + TITLEBAR_H + 17, title, fg);
                }

                if self.task_tab == 0 {
                    let rows: [(&str, i32, u32); 6] = [
                        ("zeld-kernel", 12, 0x38BDF8),
                        ("compositor", 7, 0x14B8A6),
                        ("ps2-input", 3, 0xA78BFA),
                        ("vfs-daemon", 2, 0xF59E0B),
                        ("ring3-shell", 6, 0x4ADE80),
                        ("idle", 70, 0x64748B),
                    ];
                    let mut ly = win.y + TITLEBAR_H + 46;
                    canvas.draw_text(win.x + 22, ly, "Surec", 0x7DD3FC);
                    canvas.draw_text(win.x + win.w - 90, ly, "CPU %", 0x7DD3FC);
                    ly += 20;
                    for (name, cpu, color) in rows {
                        canvas.fill_rounded_rect(
                            win.x + 16,
                            ly - 4,
                            win.w - 32,
                            22,
                            4,
                            0x111C33,
                            235,
                        );
                        canvas.draw_text(win.x + 22, ly + 1, name, 0xE2E8F0);
                        canvas.draw_text(win.x + win.w - 90, ly + 1, &format!("{cpu}"), 0xCBD5E1);
                        canvas.fill_rounded_rect(
                            win.x + win.w - 60,
                            ly + 3,
                            (cpu * 40 / 100).max(2),
                            8,
                            4,
                            color,
                            240,
                        );
                        ly += 30;
                    }
                } else {
                    let used_ram = self
                        .snapshot
                        .total_ram_mib
                        .saturating_sub(self.snapshot.free_ram_mib);
                    let ram_pct = (used_ram * 100)
                        .checked_div(self.snapshot.total_ram_mib)
                        .unwrap_or(0)
                        .min(100) as i32;
                    canvas.draw_text(
                        win.x + 22,
                        win.y + TITLEBAR_H + 48,
                        &format!(
                            "CPU  : {}/{} cekirdek",
                            self.snapshot.online_cpus, self.snapshot.online_cpus
                        ),
                        0xE2E8F0,
                    );
                    let bar_w = win.w - 44;
                    canvas.draw_text(
                        win.x + 22,
                        win.y + TITLEBAR_H + 72,
                        &format!(
                            "RAM  : {used_ram}/{} MiB  (%{ram_pct})",
                            self.snapshot.total_ram_mib
                        ),
                        0xE2E8F0,
                    );
                    self.draw_progress_bar(
                        canvas,
                        Rect::new(win.x + 22, win.y + TITLEBAR_H + 88, bar_w, 12),
                        ram_pct,
                        0x38BDF8,
                    );
                    let history: [i32; 14] =
                        [22, 34, 28, 41, 37, 52, 44, 61, 55, 48, 39, 33, 27, 24];
                    let base = win.y + win.h - 24;
                    let step = bar_w / history.len() as i32;
                    for (i, value) in history.iter().enumerate() {
                        let h = (value * (win.h - TITLEBAR_H - 130) / 100).max(4);
                        canvas.fill_rounded_rect(
                            win.x + 22 + i as i32 * step,
                            base - h,
                            (step - 3).max(2),
                            h,
                            2,
                            0x14B8A6,
                            220,
                        );
                    }
                }
            }
            WindowId::About => {
                self.draw_vector_app_icon(canvas, bx, by, 44, WindowId::About);
                canvas.draw_text(bx + 56, by + 8, "Zeld OS 0.2.0 Bloom", 0x38BDF8);
                canvas.draw_text(bx + 56, by + 26, "Ozgun Rust Mikrocekirdek", 0xE2E8F0);

                let lines = [
                    "Lisans : MIT OR Apache-2.0",
                    "Mimari : UEFI + W^X + APIC + PS/2",
                    "Motor  : Glass + Dirty-Rect",
                    "Ipucu  : Basliktan surukleyin",
                ];
                for (i, line) in lines.iter().enumerate() {
                    canvas.draw_text(bx, by + 62 + (i as i32) * 22, line, 0xCBD5E1);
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
            fb_width: 800,
            fb_height: 600,
            lapic_addr: 0xFEE0_0000,
            ioapic_redirs: 24,
            ring3_procs: 100,
            ipc_msgs: 100,
        }
    }

    #[test]
    fn file_explorer_lists_zeldfs_and_live_esp() {
        let mut desktop = DesktopState::new(800, 600, test_snapshot());
        desktop.set_esp_entries(vec![
            ("EFI".to_owned(), true),
            ("BOOTX64.EFI".to_owned(), false),
        ]);
        desktop.files_section = 1;
        assert_eq!(desktop.files_rows().len(), 2);

        let rows = desktop.files_rows();
        assert!(
            rows.iter()
                .any(|(name, kind, is_dir)| name == "EFI" && *is_dir && *kind == "KLASOR")
        );
        assert!(
            rows.iter()
                .any(|(name, kind, is_dir)| name == "BOOTX64.EFI" && !*is_dir && *kind == "DOSYA")
        );

        desktop.open_and_focus(WindowId::Files);
        let mut canvas = Canvas::new(800, 600);
        desktop.render(&mut canvas);
        assert!(desktop.is_visible(WindowId::Files));
    }

    #[test]
    fn desktop_drags_minimizes_restores_and_runs_neofetch() {
        let mut desktop = DesktopState::new(800, 600, test_snapshot());
        desktop.open_and_focus(WindowId::Terminal);
        let mut canvas = Canvas::new(800, 600);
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
                .any(|line| line.contains("0.2.0 Bloom"))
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
            wheel: 0,
        });
        desktop.handle_mouse(MouseEvent {
            dx: 36,
            dy: 24,
            left: true,
            right: false,
            middle: false,
            wheel: 0,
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
            wheel: 0,
        });
        desktop.mouse_x = moved.x + moved.w - 40;
        desktop.mouse_y = moved.y + TITLEBAR_H / 2;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
            wheel: 0,
        });
        assert!(!desktop.is_visible(WindowId::Terminal));
    }

    #[test]
    fn notepad_copy_cut_paste_selection() {
        let mut desktop = DesktopState::new(800, 600, test_snapshot());
        desktop.notepad_text = "ZELD NOT".to_owned();
        desktop.notepad_selection = Some((0, 4));
        desktop.copy_notepad_selection();
        assert_eq!(desktop.notepad_clipboard, "ZELD");
        desktop.cut_notepad_selection();
        assert_eq!(desktop.notepad_text, " NOT");
        desktop.notepad_selection = Some((1, 1));
        desktop.paste_notepad_selection();
        assert_eq!(desktop.notepad_text, " ZELDNOT");
    }

    #[test]
    fn desktop_starts_without_floating_app_windows() {
        let desktop = DesktopState::new(1280, 720, test_snapshot());
        assert!(desktop.windows.iter().all(|window| !window.open));
    }

    #[test]
    fn start_search_finds_notepad() {
        let mut desktop = DesktopState::new(800, 600, test_snapshot());
        let bar_y = 600 - TASKBAR_H;
        let cluster_x = (800 - DOCK_CLUSTER_W) / 2;
        desktop.mouse_x = cluster_x + 20;
        desktop.mouse_y = bar_y + 20;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
            wheel: 0,
        });
        assert!(desktop.start_menu_open);
        for ch in "not".chars() {
            desktop.handle_key(KeyEvent::Char(ch));
        }
        desktop.handle_key(KeyEvent::Enter);
        assert!(desktop.is_visible(WindowId::Notepad));
        assert!(!desktop.start_menu_open);
    }

    #[test]
    fn notepad_edits_saves_and_opens_from_ui_state() {
        let mut desktop = DesktopState::new(800, 600, test_snapshot());
        desktop.open_and_focus(WindowId::Notepad);
        assert!(desktop.is_visible(WindowId::Notepad));

        desktop.handle_key(KeyEvent::Enter);
        desktop.handle_key(KeyEvent::Char('A'));
        desktop.handle_key(KeyEvent::Char('B'));
        assert!(desktop.notepad_text.ends_with("AB\n") || desktop.notepad_text.ends_with("AB"));

        desktop.notepad_filename = "zeld.txt".to_owned();
        desktop.notepad_dirty = true;
        desktop.execute_command("save zeld.txt");
        assert_eq!(desktop.notepad_filename, "zeld.txt");

        desktop.execute_command("open zeld.txt");
        assert_eq!(desktop.notepad_filename, "zeld.txt");
    }

    #[test]
    fn start_menu_toggles_and_launches_about_window() {
        let mut desktop = DesktopState::new(800, 600, test_snapshot());
        assert!(!desktop.start_menu_open);

        // Click centered Start button in taskbar.
        let cluster_x = (800 - DOCK_CLUSTER_W) / 2;
        let bar_y = 600 - TASKBAR_H;
        desktop.mouse_x = cluster_x + 20;
        desktop.mouse_y = bar_y + 20;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
            wheel: 0,
        });
        assert!(desktop.start_menu_open);

        // Release, then click the "Hakkinda" tile (last slot, second row).
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: false,
            right: false,
            middle: false,
            wheel: 0,
        });
        let mx = (800 - START_MENU_W) / 2;
        let my = bar_y - START_MENU_H - 10;
        desktop.mouse_x = mx + 22 + 3 * START_TILE_STEP + START_TILE_W / 2;
        desktop.mouse_y = my + START_TILE_Y + START_TILE_ROW_STEP + START_TILE_H / 2;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: true,
            right: false,
            middle: false,
            wheel: 0,
        });
        assert!(!desktop.start_menu_open);
        assert!(desktop.is_visible(WindowId::About));
    }

    fn click_at(desktop: &mut DesktopState, x: i32, y: i32, left: bool) {
        desktop.mouse_x = x;
        desktop.mouse_y = y;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left,
            right: false,
            middle: false,
            wheel: 0,
        });
    }

    #[test]
    fn mouse_motion_marks_old_and_new_cursor_to_prevent_cursor_trails() {
        let mut desktop = DesktopState::new(800, 600, test_snapshot());
        desktop.dirty_rect = None;
        desktop.handle_mouse(MouseEvent {
            dx: 8,
            dy: 6,
            left: false,
            right: false,
            middle: false,
            wheel: 0,
        });
        let mut canvas = Canvas::new(800, 600);
        let dirty = desktop.render_dirty(&mut canvas).expect("cursor repaint");
        assert!(dirty.intersects(Rect::new(
            desktop.mouse_x - 4,
            desktop.mouse_y - 4,
            CURSOR_W + 8,
            CURSOR_H + 8,
        )));
    }

    #[test]
    fn start_menu_power_buttons_request_restart_and_shutdown() {
        let mut desktop = DesktopState::new(800, 600, test_snapshot());
        let cluster_x = (800 - DOCK_CLUSTER_W) / 2;
        let bar_y = 600 - TASKBAR_H;
        let mx = (800 - START_MENU_W) / 2;
        let my = bar_y - START_MENU_H - 10;

        for (row, expected) in [(0, PowerAction::Restart), (1, PowerAction::Shutdown)] {
            click_at(&mut desktop, cluster_x + 20, bar_y + 20, true);
            click_at(&mut desktop, cluster_x + 20, bar_y + 20, false);
            assert!(desktop.start_menu_open);
            assert_eq!(desktop.take_power_action(), None);

            let ry = my + START_REC_Y + row * START_REC_STEP + START_REC_H / 2;
            click_at(&mut desktop, mx + 22 + 20, ry, true);
            click_at(&mut desktop, mx + 22 + 20, ry, false);
            assert!(!desktop.start_menu_open);
            assert_eq!(desktop.take_power_action(), Some(expected));
            assert_eq!(desktop.take_power_action(), None);
        }
    }

    #[test]
    fn ctrl_t_opens_and_ctrl_w_closes_tabs() {
        let mut desktop = DesktopState::new(1280, 720, test_snapshot());
        desktop.open_and_focus(WindowId::Terminal);
        desktop.bring_to_front(WindowId::Terminal);
        assert_eq!(desktop.term_tabs.len(), 1);
        desktop.handle_key(KeyEvent::Ctrl('t'));
        assert_eq!(desktop.term_tabs.len(), 2);
        assert_eq!(desktop.term_active, 1);
        desktop.handle_key(KeyEvent::Ctrl('\t'));
        assert_eq!(desktop.term_active, 0);
        desktop.handle_key(KeyEvent::Ctrl('w'));
        assert_eq!(desktop.term_tabs.len(), 1);
        // The final tab is sticky.
        desktop.handle_key(KeyEvent::Ctrl('w'));
        assert_eq!(desktop.term_tabs.len(), 1);
        assert_eq!(desktop.term_active, 0);
    }

    #[test]
    fn notepad_tabs_keep_independent_buffers() {
        let mut desktop = DesktopState::new(1280, 720, test_snapshot());
        desktop.open_and_focus(WindowId::Notepad);
        desktop.notepad_text = String::from("tab one");
        desktop.notepad_dirty = true;
        desktop.add_tab(WindowId::Notepad);
        assert_eq!(desktop.notepad_text, "");
        desktop.notepad_text = String::from("tab two");
        desktop.set_active_tab(WindowId::Notepad, 0);
        assert_eq!(desktop.notepad_text, "tab one");
        assert!(desktop.notepad_dirty);
        desktop.set_active_tab(WindowId::Notepad, 1);
        assert_eq!(desktop.notepad_text, "tab two");
    }

    #[test]
    fn middle_click_closes_tab_under_cursor() {
        let mut desktop = DesktopState::new(1280, 720, test_snapshot());
        desktop.open_and_focus(WindowId::Files);
        desktop.add_tab(WindowId::Files);
        assert_eq!(desktop.files_tabs.len(), 2);
        let win = *desktop
            .windows
            .iter()
            .find(|w| w.id == WindowId::Files)
            .unwrap();
        let tab = desktop.tab_rect(&win, 0);
        desktop.middle_click_tab(tab.x + 10, tab.y + tab.h / 2);
        assert_eq!(desktop.files_tabs.len(), 1);
    }

    #[test]
    fn right_click_opens_win11_menu_and_escape_closes() {
        let mut desktop = DesktopState::new(1280, 720, test_snapshot());
        desktop.dirty_rect = None;
        desktop.mouse_x = 400;
        desktop.mouse_y = 200;
        desktop.handle_mouse(MouseEvent {
            dx: 0,
            dy: 0,
            left: false,
            right: true,
            middle: false,
            wheel: 0,
        });
        assert!(desktop.context_menu.is_some());
        assert!(desktop.is_dirty());
        desktop.handle_key(KeyEvent::Escape);
        assert!(desktop.context_menu.is_none());
    }
}
