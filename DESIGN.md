# Zeld OS Desktop Design

<!-- impeccable:design-schema 1 -->

## Design World

Windows 11-inspired desktop shell. Neutral, low-glass, flat taskbar and clear window hierarchy. Bloom/neon ornament removed.

## Direction Contract

### THESIS
Windows 11 familiarity with Zeld OS kernel reality, without neon Bloom decoration.

### OWN-WORLD
Neutral dark navy surfaces, slate borders, slate-blue accent, 12-16px window radii, flat taskbar and four-pane Start glyph.

### STORY
User scans Start/taskbar, opens familiar app, and controls windows by drag, minimize and close. Desktop remains a working OS, not a promotional page.

### FIRST VIEWPORT
1280x720 framebuffer. Bottom 48px taskbar. Centered Start/app cluster. Left desktop icons. Floating titlebar windows in neutral slate chrome.

### FORM
Native desktop operating surface. SEED REFERENCE: seededBy: none (pinned); Windows 11-style familiar affordance.

### FINISH
"unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance"

## Color Roles

- Desktop: deep slate/navy gradient, restrained.
- Taskbar/window chrome: #1F2A38 / #202C3A.
- Borders: #46576A / #64748B.
- Primary text: #F8FAFC.
- Secondary text: #CBD5E1 / #94A3B8.
- Accent: #1D4ED8 / #2563EB for selected and Windows affordances.

## Components

- Taskbar: 48px full-width neutral bar.
- Start: centered menu, search pill, pinned app grid, power rows.
- Window: 34px titlebar, 10px body radius, neutral border, flat minimize/close controls.
- Desktop icons: 68x74 hover box, vector app glyph, concise label.
- Dock/taskbar app strip: centered, 220px neutral strip.

## States

- Window active/minimized/closed.
- Start open/closed.
- Hover for Start, dock, desktop icon and window controls.
- Power restart/shutdown actions.

## Motion

- No decorative Bloom animation.
- Cursor and window state redraw only in dirty regions.
- Hover response is compositor-tick throttled to 60 Hz.
