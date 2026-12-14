//! Data-driven Windows 11 style popup menus.
//!
//! A menu is a single column of rows: actions, separators and submenus. The
//! renderer and the hit-tester share one layout function so hover, click and
//! keyboard navigation always agree with what is on screen.

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use super::canvas::{Canvas, Rect};

const ROW_H: i32 = 38;
const SEP_H: i32 = 9;
const PAD_Y: i32 = 5;
const PAD_X: i32 = 12;
const ICON: i32 = 16;
const TEXT_SCALE: usize = 1;
const TEXT_H: i32 = 8 * TEXT_SCALE as i32;
const MENU_RADIUS: i32 = 8;
const SUBMENU_OVERLAP: i32 = 4;
const HOVER_INSET: i32 = 5;

const SURFACE: u32 = 0xF4F4F5;
const SURFACE_ALPHA: u8 = 252;
const OUTLINE: u32 = 0xC7CBD1;
const TEXT: u32 = 0x1F2937;
const TEXT_DISABLED: u32 = 0xA1A7AF;
const SHORTCUT: u32 = 0x6B7280;
const HOVER: u32 = 0xE4E7EB;

/// Abstract command produced by a menu selection. The desktop shell maps it to
/// window and filesystem actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Refresh,
    ViewMode(u8),
    SortMode(u8),
    NewFolder,
    NewTextFile,
    NewShortcut,
    Paste,
    PasteShortcut,
    Undo,
    OpenTerminal,
    OpenFiles,
    OpenNotepad,
    DisplaySettings,
    Personalize,
    TaskManager,
    TaskbarSettings,
    ToggleStart,
}

/// Small vector glyphs used by the menu rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuIcon {
    Refresh,
    View,
    Sort,
    Paste,
    Undo,
    New,
    Folder,
    TextFile,
    Shortcut,
    Terminal,
    Files,
    Notepad,
    Display,
    Personalize,
    Monitor,
    Taskbar,
    Start,
}

/// A menu row. `children` is only meaningful for submenu rows.
pub struct MenuItem {
    pub label: String,
    pub shortcut: Option<String>,
    pub icon: Option<MenuIcon>,
    pub enabled: bool,
    pub checked: bool,
    pub action: Option<MenuAction>,
    pub children: Option<Box<Menu>>,
}

impl MenuItem {
    fn action(label: &str, action: MenuAction) -> Self {
        Self {
            label: String::from(label),
            shortcut: None,
            icon: None,
            enabled: true,
            checked: false,
            action: Some(action),
            children: None,
        }
    }

    fn shortcut(mut self, shortcut: &str) -> Self {
        self.shortcut = Some(String::from(shortcut));
        self
    }

    fn icon(mut self, icon: MenuIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    fn submenu(label: &str, icon: MenuIcon, children: Menu) -> Self {
        Self {
            label: String::from(label),
            shortcut: None,
            icon: Some(icon),
            enabled: true,
            checked: false,
            action: None,
            children: Some(Box::new(children)),
        }
    }

    fn separator() -> Self {
        Self {
            label: String::new(),
            shortcut: None,
            icon: None,
            enabled: false,
            checked: false,
            action: None,
            children: None,
        }
    }

    const fn is_separator(&self) -> bool {
        self.label.is_empty() && self.action.is_none() && self.children.is_none()
    }
}

/// One popup menu column.
pub struct Menu {
    pub width: i32,
    pub items: Vec<MenuItem>,
}

impl Menu {
    fn new(width: i32, items: Vec<MenuItem>) -> Self {
        Self { width, items }
    }

    fn height(&self) -> i32 {
        let mut h = PAD_Y * 2;
        for item in &self.items {
            h += if item.is_separator() { SEP_H } else { ROW_H };
        }
        h
    }

    /// Returns the rectangle of every row in screen coordinates.
    fn row_rects(&self, x: i32, y: i32) -> Vec<(Rect, usize)> {
        let mut out = Vec::with_capacity(self.items.len());
        let mut ry = y + PAD_Y;
        for (index, item) in self.items.iter().enumerate() {
            let h = if item.is_separator() { SEP_H } else { ROW_H };
            out.push((Rect::new(x, ry, self.width, h), index));
            ry += h;
        }
        out
    }

    fn item_at(&self, x: i32, y: i32, px: i32, py: i32) -> Option<usize> {
        self.row_rects(x, y)
            .into_iter()
            .find(|(rect, index)| {
                !self.items[*index].is_separator()
                    && (rect.x..rect.x + rect.w).contains(&px)
                    && (rect.y..rect.y + rect.h).contains(&py)
            })
            .map(|(_, index)| index)
    }
}

/// Open menu stack: the anchor point plus the chain of opened submenus.
pub struct MenuState {
    root: Menu,
    anchor_x: i32,
    anchor_y: i32,
    /// Item index per level that opened the next level.
    path: Vec<usize>,
    /// Hovered row in the deepest open menu.
    hover: Option<usize>,
    closed: bool,
}

/// Result of a mouse move: keeps the caller from closing on internal motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverResult {
    Inside,
    Outside,
}

impl MenuState {
    #[must_use]
    pub fn new(root: Menu, x: i32, y: i32) -> Self {
        Self {
            root,
            anchor_x: x,
            anchor_y: y,
            path: Vec::new(),
            hover: None,
            closed: false,
        }
    }

    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// Position and menu for every open level, root first.
    fn levels(&self) -> Vec<(&Menu, i32, i32)> {
        let mut out = Vec::with_capacity(self.path.len() + 1);
        let mut menu = &self.root;
        let mut x = self.anchor_x;
        let mut y = self.anchor_y;
        out.push((menu, x, y));
        for &opened in &self.path {
            let Some(child) = menu
                .items
                .get(opened)
                .and_then(|item| item.children.as_deref())
            else {
                break;
            };
            let row_y = y + PAD_Y;
            let mut item_y = row_y;
            for item in menu.items.iter().take(opened) {
                item_y += if item.is_separator() { SEP_H } else { ROW_H };
            }
            x = x + menu.width - SUBMENU_OVERLAP;
            y = item_y - PAD_Y;
            menu = child;
            out.push((menu, x, y));
        }
        out
    }

    /// Clamps the whole stack into the screen so menus never leave the glass.
    pub fn clamp_to(&mut self, width: i32, height: i32) {
        let levels = self.levels();
        let mut max_right = 0;
        let mut max_bottom = 0;
        for (menu, x, y) in &levels {
            max_right = max_right.max(*x + menu.width);
            max_bottom = max_bottom.max(*y + menu.height());
        }
        if max_right > width {
            self.anchor_x -= max_right - width + 4;
        }
        if max_bottom > height {
            self.anchor_y -= max_bottom - height + 4;
        }
        self.anchor_x = self.anchor_x.max(4);
        self.anchor_y = self.anchor_y.max(4);
    }

    fn level_at(&self, px: i32, py: i32) -> Option<(usize, &Menu, i32, i32)> {
        let levels = self.levels();
        for (level, (menu, x, y)) in levels.iter().enumerate().rev() {
            if (px >= *x && px < x + menu.width) && (py >= *y && py < y + menu.height()) {
                return Some((level, menu, *x, *y));
            }
        }
        None
    }

    /// Updates hover/submenu state from pointer position.
    pub fn on_move(&mut self, px: i32, py: i32) -> HoverResult {
        let Some((level, menu, x, y)) = self.level_at(px, py) else {
            self.hover = None;
            return HoverResult::Outside;
        };
        let Some(index) = menu.item_at(x, y, px, py) else {
            self.hover = None;
            return HoverResult::Inside;
        };

        let (has_children, enabled) = {
            let item = &menu.items[index];
            (item.children.is_some(), item.enabled)
        };

        // Moving back into an ancestor closes deeper flyouts.
        if level < self.path.len() {
            self.path.truncate(level);
        }
        self.hover = Some(index);

        if has_children && enabled {
            if self.path.len() > level {
                self.path.truncate(level);
            }
            if self.path.get(level).copied() != Some(index) {
                self.path.push(index);
                self.hover = Some(index);
            }
        } else if self.path.len() > level {
            self.path.truncate(level);
        }
        HoverResult::Inside
    }

    /// Handles a left click. Returns the chosen action, if any.
    pub fn on_click(&mut self, px: i32, py: i32) -> Option<MenuAction> {
        let Some((level, menu, x, y)) = self.level_at(px, py) else {
            self.closed = true;
            return None;
        };
        let Some(index) = menu.item_at(x, y, px, py) else {
            self.closed = true;
            return None;
        };
        let (enabled, has_children, action) = {
            let item = &menu.items[index];
            (item.enabled, item.children.is_some(), item.action)
        };
        if !enabled {
            return None;
        }
        if has_children {
            self.path.truncate(level);
            self.path.push(index);
            self.hover = Some(index);
            return None;
        }
        if action.is_some() {
            self.closed = true;
        }
        action
    }

    /// Keyboard navigation: Up/Down/Right/Left/Enter/Escape.
    pub fn on_key(&mut self, key: crate::drivers::ps2::KeyEvent) -> Option<MenuAction> {
        use crate::drivers::ps2::KeyEvent;
        let levels = self.levels();
        let (menu, _, _) = levels.last().copied().unwrap_or((&self.root, 0, 0));
        let actionable: Vec<usize> = menu
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.is_separator() && item.enabled)
            .map(|(index, _)| index)
            .collect();

        match key {
            KeyEvent::Escape => {
                if self.path.is_empty() {
                    self.closed = true;
                } else {
                    self.path.pop();
                    self.hover = None;
                }
            }
            KeyEvent::Tab | KeyEvent::Char('j') => self.move_hover(&actionable, 1),
            KeyEvent::Char('k') => self.move_hover(&actionable, -1),
            KeyEvent::Enter | KeyEvent::Char(' ') => {
                let index = self.hover?;
                let item = &menu.items[index];
                if item.children.is_some() {
                    self.path.push(index);
                    self.hover = None;
                } else {
                    let action = item.action;
                    if action.is_some() {
                        self.closed = true;
                    }
                    return action;
                }
            }
            _ => {}
        }
        None
    }

    fn move_hover(&mut self, actionable: &[usize], direction: i32) {
        if actionable.is_empty() {
            return;
        }
        let current = self
            .hover
            .and_then(|index| actionable.iter().position(|&candidate| candidate == index));
        let next = match current {
            Some(position) => {
                let len = actionable.len() as i32;
                (position as i32 + direction).rem_euclid(len) as usize
            }
            None => {
                if direction > 0 {
                    0
                } else {
                    actionable.len() - 1
                }
            }
        };
        self.hover = Some(actionable[next]);
    }

    /// Draws the whole open stack, back to front.
    pub fn render(&self, canvas: &mut Canvas) {
        let levels = self.levels();
        for (level, (menu, x, y)) in levels.iter().enumerate() {
            let deepest = level + 1 == levels.len();
            let hovered = if deepest {
                self.hover
            } else {
                self.path.get(level).copied()
            };
            draw_menu(canvas, menu, *x, *y, hovered);
        }
    }
}

fn draw_menu(canvas: &mut Canvas, menu: &Menu, x: i32, y: i32, hover: Option<usize>) {
    let h = menu.height();
    canvas.draw_soft_shadow(x, y, menu.width, h, 12, 3);
    canvas.fill_rounded_rect(x, y, menu.width, h, MENU_RADIUS, SURFACE, SURFACE_ALPHA);
    canvas.draw_rounded_outline(x, y, menu.width, h, MENU_RADIUS, OUTLINE, 210);

    let mut ry = y + PAD_Y;
    for (index, item) in menu.items.iter().enumerate() {
        if item.is_separator() {
            canvas.fill_rect_alpha(
                x + PAD_X,
                ry + SEP_H / 2,
                menu.width - PAD_X * 2,
                1,
                OUTLINE,
                170,
            );
            ry += SEP_H;
            continue;
        }

        if hover == Some(index) {
            canvas.fill_rounded_rect(
                x + HOVER_INSET,
                ry + 1,
                menu.width - HOVER_INSET * 2,
                ROW_H - 2,
                5,
                HOVER,
                255,
            );
        }

        let text_y = ry + (ROW_H - TEXT_H) / 2;
        let text_x = if item.icon.is_some() {
            if let Some(icon) = item.icon {
                draw_icon(
                    canvas,
                    icon,
                    x + PAD_X,
                    ry + (ROW_H - ICON) / 2,
                    item.enabled,
                );
            }
            x + PAD_X + ICON + 8
        } else {
            x + PAD_X + 4
        };
        let color = if item.enabled { TEXT } else { TEXT_DISABLED };
        canvas.draw_text_scaled(text_x, text_y, &item.label, color, TEXT_SCALE);

        if item.checked {
            canvas.fill_circle_aa(x + menu.width - 22, ry + ROW_H / 2, 3, 0x2563EB, 255);
        }

        if let Some(shortcut) = &item.shortcut {
            let width = shortcut.chars().count() as i32 * 8 * TEXT_SCALE as i32;
            canvas.draw_text_scaled(
                x + menu.width - PAD_X - width,
                text_y,
                shortcut,
                SHORTCUT,
                TEXT_SCALE,
            );
        }

        if item.children.is_some() {
            let cx = x + menu.width - PAD_X - 8;
            let cy = ry + ROW_H / 2;
            let color = if item.enabled { TEXT } else { TEXT_DISABLED };
            canvas.draw_line_aa(cx - 2, cy - 4, cx + 2, cy, 1, color, 255);
            canvas.draw_line_aa(cx + 2, cy, cx - 2, cy + 4, 1, color, 255);
        }

        ry += ROW_H;
    }
}

fn draw_icon(canvas: &mut Canvas, icon: MenuIcon, x: i32, y: i32, enabled: bool) {
    let alpha = if enabled { 255 } else { 110 };
    match icon {
        MenuIcon::Folder | MenuIcon::New | MenuIcon::Files => {
            canvas.fill_rounded_rect(x, y + 3, ICON, ICON - 4, 2, 0xF59E0B, alpha);
            canvas.fill_rect(x + 2, y + 1, 7, 3, 0xFBBF24);
            canvas.fill_rect_alpha(x + 4, y + 7, 8, 1, 0xFEF3C7, alpha);
        }
        MenuIcon::TextFile | MenuIcon::Notepad => {
            canvas.fill_rounded_rect(x + 1, y, ICON - 2, ICON, 2, 0xF8FAFC, alpha);
            canvas.draw_rounded_outline(x + 1, y, ICON - 2, ICON, 2, 0x94A3B8, alpha);
            for row in 0..4 {
                canvas.fill_rect_alpha(x + 4, y + 4 + row * 3, ICON - 8, 1, 0x64748B, alpha);
            }
        }
        MenuIcon::Display | MenuIcon::Monitor => {
            canvas.fill_rounded_rect(x + 1, y + 1, ICON - 2, ICON - 6, 2, 0x0EA5E9, alpha);
            canvas.fill_rect(x + 6, y + ICON - 4, 4, 3, 0x475569);
            canvas.fill_rect(x + 3, y + ICON - 1, 10, 1, 0x475569);
        }
        MenuIcon::Personalize => {
            canvas.fill_circle_aa(x + ICON / 2, y + ICON / 2, ICON / 2, 0x8B5CF6, alpha);
            canvas.fill_circle_aa(x + ICON / 2, y + ICON / 2, ICON / 3, 0xFDE68A, alpha);
        }
        MenuIcon::Refresh => {
            canvas.draw_circle_outline_aa(
                x + ICON / 2,
                y + ICON / 2,
                ICON / 2 - 1,
                1,
                0x2563EB,
                alpha,
            );
            canvas.fill_rect(x + ICON / 2 + 2, y + 1, 3, 3, 0x2563EB);
        }
        MenuIcon::View => {
            canvas.draw_circle_outline_aa(
                x + ICON / 2,
                y + ICON / 2,
                ICON / 2 - 1,
                1,
                0x0EA5E9,
                alpha,
            );
            canvas.fill_circle_aa(x + ICON / 2, y + ICON / 2, 2, 0x0EA5E9, alpha);
        }
        MenuIcon::Sort => {
            for row in 0..3 {
                canvas.fill_rect(x + 1, y + 2 + row * 5, ICON - 6 + row * 2, 2, 0x64748B);
            }
        }
        MenuIcon::Paste | MenuIcon::Undo | MenuIcon::Shortcut => {
            canvas.fill_rounded_rect(x + 2, y + 2, ICON - 4, ICON - 3, 2, 0x94A3B8, alpha);
            canvas.fill_rounded_rect(x + 5, y, ICON - 10, 5, 1, 0x475569, alpha);
        }
        MenuIcon::Terminal => {
            canvas.fill_rounded_rect(x, y + 1, ICON, ICON - 2, 2, 0x0F172A, alpha);
            canvas.draw_line_aa(x + 4, y + 5, x + 7, y + 8, 1, 0x38BDF8, alpha);
            canvas.draw_line_aa(x + 7, y + 8, x + 4, y + 11, 1, 0x38BDF8, alpha);
            canvas.fill_rect(x + 8, y + 10, 4, 1, 0xE2E8F0);
        }
        MenuIcon::Taskbar | MenuIcon::Start => {
            canvas.fill_rect(x, y + ICON - 4, ICON, 3, 0x2563EB);
            canvas.fill_rect(x + 2, y + 2, 4, 4, 0x3B82F6);
            canvas.fill_rect(x + 8, y + 2, 4, 4, 0x3B82F6);
        }
    }
}

/// Root desktop context menu matching the Windows 11 layout.
#[must_use]
pub fn desktop_menu(paste_enabled: bool, undo_enabled: bool) -> Menu {
    let view = Menu::new(
        200,
        alloc::vec![
            MenuItem::action("Büyük simgeler", MenuAction::ViewMode(0)).checked(false),
            MenuItem::action("Orta boy simgeler", MenuAction::ViewMode(1)).checked(true),
            MenuItem::action("Küçük simgeler", MenuAction::ViewMode(2)),
            MenuItem::separator(),
            MenuItem::action("Otomatik düzenle", MenuAction::ViewMode(3)),
        ],
    );
    let sort = Menu::new(
        210,
        alloc::vec![
            MenuItem::action("Ad", MenuAction::SortMode(0)).checked(true),
            MenuItem::action("Boyut", MenuAction::SortMode(1)),
            MenuItem::action("Öge türü", MenuAction::SortMode(2)),
            MenuItem::action("Değiştirme tarihi", MenuAction::SortMode(3)),
        ],
    );
    let new = Menu::new(
        190,
        alloc::vec![
            MenuItem::action("Klasör", MenuAction::NewFolder).icon(MenuIcon::Folder),
            MenuItem::action("Metin belgesi", MenuAction::NewTextFile).icon(MenuIcon::TextFile),
            MenuItem::action("Kısayol", MenuAction::NewShortcut).icon(MenuIcon::Shortcut),
        ],
    );

    let mut paste = MenuItem::action("Yapıştır", MenuAction::Paste).icon(MenuIcon::Paste);
    if !paste_enabled {
        paste = paste.disabled();
    }
    let mut paste_shortcut = MenuItem::action("Kısayol yapıştır", MenuAction::PasteShortcut);
    if !paste_enabled {
        paste_shortcut = paste_shortcut.disabled();
    }
    let mut undo = MenuItem::action("Geri Al", MenuAction::Undo)
        .icon(MenuIcon::Undo)
        .shortcut("Ctrl+Z");
    if !undo_enabled {
        undo = undo.disabled();
    }

    Menu::new(
        320,
        alloc::vec![
            MenuItem::submenu("Görünüm", MenuIcon::View, view),
            MenuItem::submenu("Sıralama ölçütü", MenuIcon::Sort, sort),
            MenuItem::action("Yenile", MenuAction::Refresh).icon(MenuIcon::Refresh),
            MenuItem::separator(),
            paste,
            paste_shortcut,
            undo,
            MenuItem::separator(),
            MenuItem::action("Zeld Terminal ile aç", MenuAction::OpenTerminal)
                .icon(MenuIcon::Terminal),
            MenuItem::action("Dosya Gezgini'nde aç", MenuAction::OpenFiles).icon(MenuIcon::Files),
            MenuItem::action("Not Defteri ile aç", MenuAction::OpenNotepad).icon(MenuIcon::Notepad),
            MenuItem::separator(),
            MenuItem::submenu("Yeni", MenuIcon::New, new),
            MenuItem::separator(),
            MenuItem::action("Görüntü ayarları", MenuAction::DisplaySettings)
                .icon(MenuIcon::Display),
            MenuItem::action("Kişiselleştir", MenuAction::Personalize).icon(MenuIcon::Personalize),
        ],
    )
}

/// Taskbar context menu.
#[must_use]
pub fn taskbar_menu(start_visible: bool) -> Menu {
    let start_label = if start_visible {
        "Start'ı gizle"
    } else {
        "Start'ı göster"
    };
    Menu::new(
        260,
        alloc::vec![
            MenuItem::action("Görev Yöneticisi", MenuAction::TaskManager).icon(MenuIcon::Monitor),
            MenuItem::action(start_label, MenuAction::ToggleStart).icon(MenuIcon::Start),
            MenuItem::action("Görev çubuğu ayarları", MenuAction::TaskbarSettings)
                .icon(MenuIcon::Taskbar),
            MenuItem::separator(),
            MenuItem::action("Görüntü ayarları", MenuAction::DisplaySettings)
                .icon(MenuIcon::Display),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yeni_row_y() -> i32 {
        let menu = desktop_menu(false, false);
        let rows = menu.row_rects(0, 0);
        rows.iter()
            .find(|(_, index)| menu.items[*index].label == "Yeni")
            .map(|(rect, _)| rect.y + rect.h / 2)
            .expect("Yeni row")
    }

    #[test]
    fn desktop_menu_matches_win11_shape() {
        let menu = desktop_menu(false, false);
        let labels: Vec<&str> = menu.items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Görünüm",
                "Sıralama ölçütü",
                "Yenile",
                "",
                "Yapıştır",
                "Kısayol yapıştır",
                "Geri Al",
                "",
                "Zeld Terminal ile aç",
                "Dosya Gezgini'nde aç",
                "Not Defteri ile aç",
                "",
                "Yeni",
                "",
                "Görüntü ayarları",
                "Kişiselleştir",
            ]
        );
        assert_eq!(menu.width, 320);
        assert!(menu.items[4].icon.is_some());
        assert!(menu.items[4].shortcut.is_none());
        assert_eq!(menu.items[6].shortcut.as_deref(), Some("Ctrl+Z"));
    }

    #[test]
    fn hover_opens_submenu_and_click_selects_child_action() {
        let menu = desktop_menu(false, false);
        let y = yeni_row_y();
        let mut state = MenuState::new(menu, 10, 10);
        assert_eq!(state.on_move(20, 10 + y), HoverResult::Inside);
        assert_eq!(state.path.len(), 1);
        let levels = state.levels();
        assert_eq!(levels.len(), 2);
        let (child, cx, cy) = levels[1];
        let (row, _) = child
            .row_rects(cx, cy)
            .into_iter()
            .find(|(_, index)| child.items[*index].label == "Metin belgesi")
            .expect("Metin belgesi row");
        let action = state.on_click(row.x + 10, row.y + 5);
        assert_eq!(action, Some(MenuAction::NewTextFile));
        assert!(state.is_closed());
    }

    #[test]
    fn disabled_rows_do_not_dispatch_actions() {
        let menu = desktop_menu(false, false);
        let mut state = MenuState::new(menu, 10, 10);
        let (rect, _) = state
            .levels()
            .first()
            .map(|(menu, x, y)| {
                menu.row_rects(*x, *y)
                    .into_iter()
                    .find(|(_, index)| menu.items[*index].label == "Yapıştır")
                    .expect("Yapistir row")
            })
            .expect("root level");
        assert_eq!(state.on_click(rect.x + 8, rect.y + 8), None);
        assert!(!state.is_closed());
    }

    #[test]
    fn keyboard_navigation_and_escape() {
        let menu = desktop_menu(false, false);
        let mut state = MenuState::new(menu, 10, 10);
        state.on_key(crate::drivers::ps2::KeyEvent::Char('j'));
        assert_eq!(state.hover, Some(0));
        state.on_key(crate::drivers::ps2::KeyEvent::Enter);
        assert_eq!(state.path.len(), 1);
        state.on_key(crate::drivers::ps2::KeyEvent::Escape);
        assert!(state.path.is_empty());
        state.on_key(crate::drivers::ps2::KeyEvent::Escape);
        assert!(state.is_closed());
    }

    #[test]
    fn menu_clamps_into_screen() {
        let menu = desktop_menu(false, false);
        let mut state = MenuState::new(menu, 1200, 700);
        state.clamp_to(1280, 720);
        let (menu, x, y) = state.levels()[0];
        assert!(x + menu.width <= 1284);
        assert!(y + menu.height() <= 724);
        assert!(x >= 4);
        assert!(y >= 4);
    }
}
