//! Terminal view: alacritty_terminal emulates, egui draws.

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode, point_to_viewport, viewport_to_point};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb, StdSyncHandler};
use eframe::egui::{
    self, Color32, FontFamily, FontId, Key, Modifiers, Rect, Sense, Stroke, pos2, vec2,
};
use std::sync::mpsc;

use crate::suggest::{self, Tracker};
use crate::themes::{self, Palette};
use crate::widgets::MAX_TITLE;
use portius_core::model::CursorStyle;

/// Lines of scrollback. Higher costs memory (about 24 bytes per cell).
pub const SCROLLBACK: usize = 5000;
const FONT_SIZE: f32 = 14.0;
const PAD: f32 = 14.0;
pub const ZOOM_MIN: f32 = 8.0;
pub const ZOOM_MAX: f32 = 32.0;

/// Settings the UI passes to every terminal.
#[derive(Clone, Debug, PartialEq)]
pub struct TermSettings {
    pub palette: Palette,
    pub font_size: f32,
    pub scrollback: usize,
    pub cursor: CursorStyle,
    pub cursor_blink: bool,
    pub copy_on_select: bool,
    pub right_click_paste: bool,
    /// Ask before pasting several lines
    pub paste_warning: bool,
}

impl Default for TermSettings {
    fn default() -> Self {
        Self {
            palette: themes::by_name(themes::DEFAULT).clone(),
            font_size: FONT_SIZE,
            scrollback: SCROLLBACK,
            cursor: CursorStyle::Block,
            cursor_blink: false,
            copy_on_select: true,
            right_click_paste: false,
            paste_warning: true,
        }
    }
}

#[derive(Clone)]
pub struct Proxy(mpsc::Sender<TermEvent>);

impl EventListener for Proxy {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.send(event);
    }
}

pub struct TerminalView {
    term: Term<Proxy>,
    parser: Processor<StdSyncHandler>,
    events: mpsc::Receiver<TermEvent>,
    settings: TermSettings,
    cols: usize,
    rows: usize,
    /// Replies from the terminal to the server (e.g. to status queries).
    pending_writes: Vec<u8>,
    pub title: Option<String>,
    selecting: bool,
    scroll_accum: f32,
    /// The server rang the bell (BEL) since the UI last asked
    pub bell: bool,
    /// New output since the UI last looked
    pub activity: bool,
    /// Pasted text with line breaks waiting for confirmation
    pending_paste: Option<String>,
    /// Ctrl+mouse wheel, collected up to a whole step
    zoom_accum: f32,
    /// Follows the command line of the shell
    tracker: Tracker,
    /// Suggested command, its rest is shown in gray after the cursor
    pub preview: Option<String>,
    /// As of the last frame
    pub has_focus: bool,
    pub cursor_rect: Rect,
}

/// What the view wants to pass to the session after a frame.
#[derive(Default)]
pub struct Output {
    pub input: Vec<u8>,
    pub resize: Option<(u32, u32)>,
    pub copied: Option<String>,
    /// Clicked into the terminal (focus in split view)
    pub clicked: bool,
    /// Ctrl+mouse wheel: change the font size by this many steps
    pub zoom: i32,
    /// Ctrl+click on a link
    pub open_url: Option<String>,
    /// "Search" in the context menu
    pub search: bool,
    /// Commands sent with Enter
    pub commands: Vec<String>,
}

impl TerminalView {
    pub fn new(cols: usize, rows: usize) -> Self {
        let (tx, rx) = mpsc::channel();
        let config = Config {
            scrolling_history: SCROLLBACK,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &TermSize::new(cols, rows), Proxy(tx)),
            parser: Processor::new(),
            events: rx,
            settings: TermSettings::default(),
            cols,
            rows,
            pending_writes: Vec::new(),
            title: None,
            selecting: false,
            scroll_accum: 0.0,
            bell: false,
            activity: false,
            pending_paste: None,
            zoom_accum: 1.0,
            tracker: Tracker::default(),
            preview: None,
            has_focus: false,
            cursor_rect: Rect::ZERO,
        }
    }

    pub fn settings(&self) -> &TermSettings {
        &self.settings
    }

    /// Applies new settings (theme, font, scrollback, cursor).
    pub fn apply_settings(&mut self, s: &TermSettings) {
        if self.settings.scrollback != s.scrollback {
            self.term.set_options(Config {
                scrolling_history: s.scrollback,
                ..Config::default()
            });
        }
        let mut s = s.clone();
        s.font_size = s.font_size.clamp(ZOOM_MIN, ZOOM_MAX);
        self.settings = s;
    }

    pub fn bg(&self) -> Color32 {
        self.settings.palette.bg
    }

    /// Searches `query` (case insensitive) from the current selection and selects
    /// the match. `false` if nothing was found.
    pub fn search(&mut self, query: &str, forward: bool) -> bool {
        if query.is_empty() {
            self.term.selection = None;
            return false;
        }
        let pattern = format!("(?i){}", escape_regex(query));
        let Ok(mut regex) = RegexSearch::new(&pattern) else {
            return false;
        };
        let grid = self.term.grid();
        let origin = match self
            .term
            .selection
            .as_ref()
            .and_then(|s| s.to_range(&self.term))
        {
            Some(r) if forward => r.end,
            Some(r) => r.start,
            None if forward => Point::new(grid.topmost_line(), Column(0)),
            None => Point::new(grid.bottommost_line(), grid.last_column()),
        };
        let (dir, side) = if forward {
            (Direction::Right, Side::Right)
        } else {
            (Direction::Left, Side::Left)
        };
        let start = if self.term.selection.is_some() {
            origin.add(&self.term, Boundary::None, if forward { 1 } else { 0 })
        } else {
            origin
        };
        match self.term.search_next(&mut regex, start, dir, side, None) {
            Some(m) => {
                let mut sel = Selection::new(SelectionType::Simple, *m.start(), Side::Left);
                sel.update(*m.end(), Side::Right);
                self.term.selection = Some(sel);
                self.term.scroll_to_point(*m.start());
                true
            }
            None => false,
        }
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    #[cfg(test)]
    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    pub fn size(&self) -> (u32, u32) {
        (self.cols as u32, self.rows as u32)
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.activity = true;
            self.tracker.output();
        }
        self.parser.advance(&mut self.term, bytes);
        while let Ok(ev) = self.events.try_recv() {
            match ev {
                TermEvent::PtyWrite(s) => self.pending_writes.extend_from_slice(s.as_bytes()),
                TermEvent::Title(t) => {
                    // Cut first: sanitizing a huge title would take long too
                    let t = crate::widgets::cap(&t, 4 * MAX_TITLE);
                    let clean = portius_core::validate::sanitize_display(t);
                    self.title = Some(crate::widgets::cap(&clean, MAX_TITLE).to_owned())
                }
                TermEvent::ResetTitle => self.title = None,
                TermEvent::Bell => self.bell = true,
                _ => {}
            }
        }
    }

    /// Writes a local notice into the terminal (gray, on its own line).
    pub fn notice(&mut self, text: &str) {
        let clean = portius_core::validate::sanitize_display(text);
        // Our own notices do not count as new output
        let before = self.activity;
        self.feed(format!("\r\n\x1b[90m{clean}\x1b[0m\r\n").as_bytes());
        self.activity = before;
    }

    /// Puts text up for confirmation as if it had been pasted (for screenshots).
    #[cfg(feature = "dev-tools")]
    pub fn queue_paste(&mut self, text: &str) {
        self.pending_paste = Some(text.to_string());
    }

    pub fn pending_paste(&self) -> Option<&str> {
        self.pending_paste.as_deref()
    }

    /// Confirms or discards the waiting text; returns the bytes for the server.
    pub fn resolve_paste(&mut self, accept: bool) -> Vec<u8> {
        match self.pending_paste.take() {
            Some(t) if accept => self.paste_bytes(&t),
            _ => Vec::new(),
        }
    }

    fn paste_bytes(&self, t: &str) -> Vec<u8> {
        // Prevent control character tricks when pasting: strip ESC
        let t = t
            .replace('\x1b', "")
            .replace("\r\n", "\r")
            .replace('\n', "\r");
        let mut out = Vec::new();
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            out.extend_from_slice(b"\x1b[200~");
            out.extend_from_slice(t.as_bytes());
            out.extend_from_slice(b"\x1b[201~");
        } else {
            out.extend_from_slice(t.as_bytes());
        }
        out
    }

    /// All text including scrollback, line by line, without trailing spaces.
    pub fn all_text(&self) -> String {
        let grid = self.term.grid();
        let mut out = String::new();
        let top = grid.topmost_line().0;
        let bottom = grid.bottommost_line().0;
        for line in top..=bottom {
            let row = &grid[alacritty_terminal::index::Line(line)];
            let mut s = String::new();
            for c in 0..self.cols {
                let cell = &row[Column(c)];
                if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    s.push_str(&cell_text(cell.c, cell.zerowidth()));
                }
            }
            out.push_str(s.trim_end());
            out.push('\n');
        }
        let trimmed = out.trim_end_matches('\n').len();
        out.truncate(trimmed);
        out.push('\n');
        out
    }

    /// Selects everything, including the scrollback.
    pub fn select_all(&mut self) {
        let grid = self.term.grid();
        let start = Point::new(grid.topmost_line(), Column(0));
        let end = Point::new(grid.bottommost_line(), grid.last_column());
        let mut sel = Selection::new(SelectionType::Simple, start, Side::Left);
        sel.update(end, Side::Right);
        self.term.selection = Some(sel);
    }

    /// Clears screen and scrollback here; the shell redraws its line (Ctrl+L).
    pub fn clear(&mut self) -> Vec<u8> {
        self.parser.advance(&mut self.term, b"\x1b[3J");
        self.term.selection = None;
        vec![0x0c]
    }

    /// Text of the visible line `row`, one char per column (placeholder for wide chars).
    fn visible_line(&self, row: usize) -> Vec<char> {
        let grid = self.term.grid();
        let line = viewport_to_point(grid.display_offset(), Point::new(row, Column(0))).line;
        (0..self.cols)
            .map(|c| {
                let cell = &grid[line][Column(c)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    '\0'
                } else {
                    cell.c
                }
            })
            .collect()
    }

    /// The line with the cursor up to the cursor, wrapped rows joined.
    fn text_to_cursor(&self) -> String {
        const MAX_ROWS: i32 = 20;
        let grid = self.term.grid();
        let cursor = &grid.cursor;
        let (end, last) = (cursor.point.line, Column(self.cols - 1));
        let mut start = end;
        while start > self.term.topmost_line()
            && end - start < MAX_ROWS
            && grid[start - 1i32][last].flags.contains(Flags::WRAPLINE)
        {
            start -= 1i32;
        }
        let mut out = String::new();
        for line in start.0..=end.0 {
            let cols = if line < end.0 || cursor.input_needs_wrap {
                self.cols
            } else {
                cursor.point.column.0
            };
            for c in 0..cols {
                let cell = &grid[Line(line)][Column(c)];
                if !cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    out.push_str(&cell_text(cell.c, cell.zerowidth()));
                }
            }
        }
        out
    }

    /// The typed command, if there is a prompt and nothing after the cursor
    /// (where zsh, fish and PowerShell show their own suggestions).
    pub fn command_line(&self) -> suggest::Line {
        let grid = self.term.grid();
        let at = grid.cursor.point;
        let free = grid.display_offset() == 0
            && self.pending_paste.is_none()
            && !self.term.mode().contains(TermMode::ALT_SCREEN)
            && (at.column.0..self.cols)
                .all(|c| grid.cursor.input_needs_wrap || grid[at.line][Column(c)].c == ' ');
        if !free {
            return suggest::Line::Unknown;
        }
        self.tracker.line(&self.text_to_cursor())
    }

    /// Replaces the typed text by `command`; returns the bytes for the server.
    pub fn complete(&mut self, command: &str) -> Vec<u8> {
        let now = self.text_to_cursor();
        self.tracker.complete(command, &now).unwrap_or_default()
    }

    fn color(&self, c: Color, fg: bool) -> Color32 {
        let palette = &self.settings.palette;
        let colors = self.term.colors();
        let rgb = |r: Rgb| Color32::from_rgb(r.r, r.g, r.b);
        match c {
            Color::Spec(r) => rgb(r),
            Color::Indexed(i) => colors[i as usize]
                .map(rgb)
                .unwrap_or_else(|| palette.indexed(i)),
            Color::Named(n) => {
                if let Some(r) = colors[n] {
                    return rgb(r);
                }
                match n {
                    NamedColor::Foreground | NamedColor::BrightForeground => palette.fg,
                    NamedColor::Background => palette.bg,
                    NamedColor::Cursor => palette.cursor,
                    NamedColor::DimForeground => palette.fg.gamma_multiply(0.7),
                    n if (n as usize) < 16 => palette.ansi[n as usize],
                    n if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize)
                        .contains(&(n as usize)) =>
                    {
                        palette.ansi[n as usize - NamedColor::DimBlack as usize].gamma_multiply(0.7)
                    }
                    _ => {
                        if fg {
                            palette.fg
                        } else {
                            palette.bg
                        }
                    }
                }
            }
        }
    }

    fn cell_size(&self, ui: &egui::Ui) -> (FontId, f32, f32) {
        let font = FontId::new(self.settings.font_size, FontFamily::Monospace);
        let (w, h) = ui.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
        (font, w.max(1.0), h.ceil().max(1.0))
    }

    /// Draws the terminal into the available space and collects input.
    pub fn show(&mut self, ui: &mut egui::Ui, focused_hint: bool) -> Output {
        let mut out = Output::default();
        let (font, cw, ch) = self.cell_size(ui);
        let avail = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(avail, Sense::click_and_drag());
        let id = response.id;
        if focused_hint || response.clicked() || response.drag_started() {
            response.request_focus();
        }
        out.clicked = response.clicked() || response.drag_started() || response.secondary_clicked();
        let has_focus = response.has_focus();
        if has_focus {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
        }

        let cols = (((rect.width() - 2.0 * PAD) / cw).floor() as usize).max(2);
        let rows = (((rect.height() - 2.0 * PAD) / ch).floor() as usize).max(1);
        if (cols, rows) != (self.cols, self.rows) {
            self.cols = cols;
            self.rows = rows;
            self.term.resize(TermSize::new(cols, rows));
            out.resize = Some((cols as u32, rows as u32));
        }

        let origin = rect.min + vec2(PAD, PAD);
        let to_point = |pos: egui::Pos2, term: &Term<Proxy>| -> (Point, Side) {
            let x = ((pos.x - origin.x) / cw).max(0.0);
            let col = (x as usize).min(cols - 1);
            let row = (((pos.y - origin.y) / ch).max(0.0) as usize).min(rows - 1);
            let side = if x.fract() < 0.5 {
                Side::Left
            } else {
                Side::Right
            };
            let p = viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col)));
            (p, side)
        };

        // Mouse: selection, copy on select, wheel for the scrollback
        if response.drag_started() {
            if let Some(pos) = response.interact_pointer_pos() {
                let (p, side) = to_point(pos, &self.term);
                self.term.selection = Some(Selection::new(SelectionType::Simple, p, side));
                self.selecting = true;
            }
        } else if self.selecting
            && response.dragged()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let (p, side) = to_point(pos, &self.term);
            if let Some(sel) = self.term.selection.as_mut() {
                sel.update(p, side);
            }
        }
        if self.selecting && response.drag_stopped() {
            self.selecting = false;
            if self.settings.copy_on_select {
                out.copied = self.term.selection_to_string().filter(|s| !s.is_empty());
            }
        } else if response.clicked() {
            self.term.selection = None;
        }
        if response.double_clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let (p, side) = to_point(pos, &self.term);
            self.term.selection = Some(Selection::new(SelectionType::Semantic, p, side));
            if self.settings.copy_on_select {
                out.copied = self.term.selection_to_string().filter(|s| !s.is_empty());
            }
        }
        // Ctrl+mouse wheel: egui reports this as zoom, not as scrolling
        if response.hovered() {
            let z = ui.input(|i| i.zoom_delta());
            if z != 1.0 {
                self.zoom_accum *= z;
                if self.zoom_accum > 1.08 {
                    out.zoom = 1;
                    self.zoom_accum = 1.0;
                } else if self.zoom_accum < 1.0 / 1.08 {
                    out.zoom = -1;
                    self.zoom_accum = 1.0;
                }
            }
        }
        // Links: underlined and opened with Ctrl+click
        let mut link: Option<(usize, usize, usize, String)> = None;
        if let Some(pos) = response.hover_pos() {
            let x = ((pos.x - origin.x) / cw).max(0.0) as usize;
            let row = (((pos.y - origin.y) / ch).max(0.0) as usize).min(rows - 1);
            if x < cols
                && let Some((a, b, url)) = find_url(&self.visible_line(row), x)
            {
                link = Some((row, a, b, url));
            }
        }
        let ctrl = ui.input(|i| i.modifiers.command);
        if let Some((_, _, _, url)) = &link
            && ctrl
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            if response.clicked() {
                out.open_url = Some(url.clone());
            }
        }
        if response.hovered() {
            self.scroll_accum += ui.input(|i| i.smooth_scroll_delta.y);
            let lines = (self.scroll_accum / ch).trunc();
            if lines != 0.0 {
                self.scroll_accum -= lines * ch;
                self.term.scroll_display(Scroll::Delta(lines as i32));
            }
        }
        if !self.settings.right_click_paste {
            let has_sel = self
                .term
                .selection_to_string()
                .is_some_and(|s| !s.is_empty());
            let mut paste = false;
            response.context_menu(|ui| {
                let item = |ui: &mut egui::Ui, icon, text: &str, enabled: bool| {
                    ui.add_enabled_ui(enabled, |ui| {
                        crate::widgets::menu_item(ui, Some(icon), text, false).clicked()
                    })
                    .inner
                };
                use crate::icons::Icon;
                if item(ui, Icon::Copy, "Copy", has_sel) {
                    out.copied = self.term.selection_to_string();
                    ui.close();
                }
                if item(ui, Icon::Paste, "Paste", true) {
                    paste = true;
                    ui.close();
                }
                if item(ui, Icon::SelectAll, "Select all", true) {
                    self.select_all();
                    ui.close();
                }
                ui.separator();
                if item(ui, Icon::Search, "Search", true) {
                    out.search = true;
                    ui.close();
                }
                if item(ui, Icon::Trash, "Clear terminal", true) {
                    let mut b = self.clear();
                    out.input.append(&mut b);
                    ui.close();
                }
            });
            if paste {
                response.request_focus();
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
        }
        if response.secondary_clicked() && self.settings.right_click_paste {
            if let Some(text) = self.term.selection_to_string().filter(|s| !s.is_empty()) {
                out.copied = Some(text);
                self.term.selection = None;
            } else {
                response.request_focus();
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
        }

        self.has_focus = has_focus;
        if has_focus {
            self.collect_input(ui, &mut out);
        }
        out.input.append(&mut self.pending_writes);
        if !out.input.is_empty() {
            self.term.scroll_display(Scroll::Bottom);
        }

        self.paint(ui, rect, origin, &font, cw, ch, has_focus);
        let at = self.term.grid().cursor.point;
        let corner = origin + vec2(at.column.0 as f32 * cw, at.line.0 as f32 * ch);
        self.cursor_rect = Rect::from_min_size(corner, vec2(cw, ch));
        if has_focus && let suggest::Line::Text(line) = self.command_line() {
            self.paint_preview(ui, rect, &font, &line);
        }
        if let Some((row, a, b, _)) = link
            && ctrl
        {
            let y = origin.y + (row as f32 + 1.0) * ch - 1.5;
            let color = self.settings.palette.ansi[4];
            ui.painter().line_segment(
                [
                    pos2(origin.x + a as f32 * cw, y),
                    pos2(origin.x + b as f32 * cw, y),
                ],
                Stroke::new(1.0, color),
            );
        }
        out
    }

    fn collect_input(&mut self, ui: &egui::Ui, out: &mut Output) {
        let mode = *self.term.mode();
        let app_cursor = mode.contains(TermMode::APP_CURSOR);
        let events = ui.input(|i| i.events.clone());
        for ev in events {
            // While pasted text waits for confirmation, only Enter and Esc count
            if self.pending_paste.is_some() {
                if let egui::Event::Key {
                    key, pressed: true, ..
                } = ev
                {
                    match key {
                        Key::Enter => {
                            let mut b = self.resolve_paste(true);
                            out.input.append(&mut b);
                        }
                        Key::Escape => {
                            self.resolve_paste(false);
                        }
                        _ => {}
                    }
                }
                continue;
            }
            match ev {
                egui::Event::Text(t) => {
                    let line = self.text_to_cursor();
                    self.tracker.text(&t, || line);
                    out.input.extend_from_slice(t.as_bytes())
                }
                egui::Event::Paste(t) => {
                    if self.settings.paste_warning && (t.contains('\n') || t.contains('\r')) {
                        self.pending_paste = Some(t);
                    } else {
                        let mut b = self.paste_bytes(&t);
                        if t.contains(['\n', '\r']) {
                            self.tracker.reset();
                        } else {
                            let line = self.text_to_cursor();
                            self.tracker.text(&t.replace('\x1b', ""), || line);
                        }
                        out.input.append(&mut b);
                    }
                }
                egui::Event::Copy => {
                    // Ctrl+C: copy if there is a selection, otherwise interrupt to the server
                    match self.term.selection_to_string().filter(|s| !s.is_empty()) {
                        Some(s) => {
                            out.copied = Some(s);
                            self.term.selection = None;
                        }
                        // On macOS this is Cmd+C, and Ctrl+C comes as a key
                        None if cfg!(target_os = "macos") => {}
                        None => {
                            self.tracker.reset();
                            out.input.push(0x03)
                        }
                    }
                }
                egui::Event::Cut if cfg!(not(target_os = "macos")) => out.input.push(0x18),
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    // Right arrow at the end of the line: take the preview
                    if key == Key::ArrowRight
                        && modifiers.is_none()
                        && let Some(command) = self.preview.take()
                    {
                        let bytes = self.complete(&command);
                        if !bytes.is_empty() {
                            out.input.extend(bytes);
                            continue;
                        }
                    }
                    if let Some(bytes) = key_bytes(key, modifiers, app_cursor) {
                        let line = self.text_to_cursor();
                        if mode.contains(TermMode::ALT_SCREEN) {
                            self.tracker.reset();
                        } else if key == Key::Enter {
                            out.commands.extend(self.tracker.submit(&line));
                        } else {
                            self.tracker.key(key, modifiers, || line);
                        }
                        out.input.extend_from_slice(&bytes);
                    }
                }
                _ => {}
            }
        }
    }

    /// The rest of the suggested command in gray, cut at the edge.
    fn paint_preview(&self, ui: &egui::Ui, rect: Rect, font: &FontId, line: &str) {
        let rest = self.preview.as_deref().and_then(|p| p.strip_prefix(line));
        let Some(rest) = rest.filter(|_| !line.is_empty()) else {
            return;
        };
        let palette = &self.settings.palette;
        let (cell, room) = (self.cursor_rect, self.cols - self.cursor_col());
        for (i, c) in rest.chars().take(room).enumerate() {
            // The first one is under the block cursor
            let on_block = i == 0 && self.settings.cursor == CursorStyle::Block;
            let color = if on_block {
                palette.bg
            } else {
                palette.fg.gamma_multiply(0.45)
            };
            let pos = cell.min + vec2(i as f32 * cell.width(), 0.0);
            ui.painter_at(rect)
                .text(pos, egui::Align2::LEFT_TOP, c, font.clone(), color);
        }
    }

    fn cursor_col(&self) -> usize {
        self.term.grid().cursor.point.column.0
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(
        &self,
        ui: &egui::Ui,
        rect: Rect,
        origin: egui::Pos2,
        font: &FontId,
        cw: f32,
        ch: f32,
        focused: bool,
    ) {
        let palette = &self.settings.palette;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, palette.bg);
        let content = self.term.renderable_content();
        let offset = content.display_offset;
        let selection = content.selection;

        for cell in content.display_iter {
            let Some(vp) = point_to_viewport(offset, cell.point) else {
                continue;
            };
            let flags = cell.flags;
            if flags.contains(Flags::WIDE_CHAR_SPACER)
                || flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let mut fg = self.color(cell.fg, true);
            let mut bg = self.color(cell.bg, false);
            if flags.contains(Flags::BOLD)
                && let Color::Named(n) = cell.fg
                && (n as usize) < 8
            {
                fg = palette.ansi[n as usize + 8];
            }
            if flags.contains(Flags::DIM) {
                fg = fg.gamma_multiply(0.7);
            }
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let selected = selection.is_some_and(|s| s.contains(cell.point));
            if selected {
                bg = palette.selection;
                if bg == palette.bg {
                    bg = palette.fg.gamma_multiply(0.3);
                }
            }
            let width = if flags.contains(Flags::WIDE_CHAR) {
                2.0
            } else {
                1.0
            };
            let x = origin.x + vp.column.0 as f32 * cw;
            let y = origin.y + vp.line as f32 * ch;
            let cell_rect = Rect::from_min_size(pos2(x, y), vec2(cw * width, ch));
            if bg != palette.bg {
                painter.rect_filled(cell_rect.expand(0.5), 0.0, bg);
            }
            let marks = cell.zerowidth();
            let blank = (cell.c == ' ' || cell.c == '\t') && marks.is_none();
            if !blank && !flags.contains(Flags::HIDDEN) {
                let text = cell_text(cell.c, marks);
                painter.text(pos2(x, y), egui::Align2::LEFT_TOP, text, font.clone(), fg);
            }
            if flags.intersects(Flags::ALL_UNDERLINES) {
                painter.hline(x..=x + cw * width, y + ch - 1.5, Stroke::new(1.0, fg));
            }
            if flags.contains(Flags::STRIKEOUT) {
                painter.hline(x..=x + cw * width, y + ch * 0.55, Stroke::new(1.0, fg));
            }
        }

        let cur = content.cursor;
        if let Some(vp) = point_to_viewport(offset, cur.point)
            && cur.shape != alacritty_terminal::vte::ansi::CursorShape::Hidden
        {
            let r = Rect::from_min_size(
                pos2(
                    origin.x + vp.column.0 as f32 * cw,
                    origin.y + vp.line as f32 * ch,
                ),
                vec2(cw, ch),
            );
            // Blink only with focus and when enabled: then one frame every 0.53 s
            let blink_off = focused && self.settings.cursor_blink && {
                let t = ui.input(|i| i.time);
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(530));
                (t / 0.53) as u64 % 2 == 1
            };
            if blink_off {
                // invisible in this half
            } else if focused {
                match self.settings.cursor {
                    CursorStyle::Block => {
                        painter.rect_filled(r, 1.0, palette.cursor.gamma_multiply(0.85));
                        let cell = &self.term.grid()[cur.point];
                        if cell.c != ' ' {
                            painter.text(
                                r.min,
                                egui::Align2::LEFT_TOP,
                                cell_text(cell.c, cell.zerowidth()),
                                font.clone(),
                                palette.bg,
                            );
                        }
                    }
                    CursorStyle::Beam => {
                        let bar = Rect::from_min_size(r.min, vec2(2.0, ch));
                        painter.rect_filled(bar, 0.0, palette.cursor);
                    }
                    CursorStyle::Underline => {
                        let bar = Rect::from_min_max(pos2(r.min.x, r.max.y - 2.0), r.max);
                        painter.rect_filled(bar, 0.0, palette.cursor);
                    }
                }
            } else {
                painter.rect_stroke(
                    r,
                    1.0,
                    Stroke::new(1.0, palette.cursor),
                    egui::StrokeKind::Inside,
                );
            }
        }

        // Hint when scrolled back in the scrollback
        if offset > 0 {
            let total = self.term.grid().history_size();
            let label = format!("{offset} / {total}");
            let pos = pos2(rect.max.x - 12.0, rect.min.y + 8.0);
            painter.text(
                pos,
                egui::Align2::RIGHT_TOP,
                label,
                FontId::proportional(12.0),
                palette.fg.gamma_multiply(0.7),
            );
        }
    }
}

/// What a cell shows: its character and the marks on it (combining accents
/// and other zero-width characters the terminal keeps with the cell).
fn cell_text(c: char, marks: Option<&[char]>) -> String {
    let mut s = String::from(c);
    s.extend(marks.into_iter().flatten());
    s
}

/// Finds a link (http or https) in a line that contains column `col`.
/// Returns start, end (exclusive) and the link without trailing punctuation.
pub fn find_url(line: &[char], col: usize) -> Option<(usize, usize, String)> {
    let is_url_char = |c: char| c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'*+,;=%".contains(c);
    if col >= line.len() || !is_url_char(line[col]) {
        return None;
    }
    let mut a = col;
    while a > 0 && is_url_char(line[a - 1]) {
        a -= 1;
    }
    let mut b = col + 1;
    while b < line.len() && is_url_char(line[b]) {
        b += 1;
    }
    let word: String = line[a..b].iter().collect();
    // The link may start in the middle of a word, e.g. "(https://..."
    let start = word.find("https://").or_else(|| word.find("http://"))?;
    let a = a + word[..start].chars().count();
    let mut url: String = word[start..].to_string();
    while url.ends_with(['.', ',', ';', ':', '!', '?', '\'', ')', ']']) {
        url.pop();
    }
    let b = a + url.chars().count();
    let scheme_len = if url.starts_with("https://") { 8 } else { 7 };
    if url.len() <= scheme_len || col < a || col >= b {
        return None;
    }
    Some((a, b, url))
}

/// Translates keys into xterm control sequences.
pub fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let csi_mod = |final_: &str, code: Option<u8>| -> Vec<u8> {
        let modv = 1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.ctrl as u8);
        match (code, modv) {
            (None, 1) => if app_cursor {
                format!("\x1bO{final_}")
            } else {
                format!("\x1b[{final_}")
            }
            .into_bytes(),
            (None, mv) => format!("\x1b[1;{mv}{final_}").into_bytes(),
            (Some(c), 1) => format!("\x1b[{c}~").into_bytes(),
            (Some(c), mv) => format!("\x1b[{c};{mv}~").into_bytes(),
        }
    };
    let bytes = match key {
        Key::Enter => b"\r".to_vec(),
        Key::Tab if m.shift => b"\x1b[Z".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::Backspace if m.ctrl => b"\x08".to_vec(),
        Key::Backspace if m.alt => b"\x1b\x7f".to_vec(),
        Key::Backspace => b"\x7f".to_vec(),
        Key::Escape => b"\x1b".to_vec(),
        Key::ArrowUp => csi_mod("A", None),
        Key::ArrowDown => csi_mod("B", None),
        Key::ArrowRight => csi_mod("C", None),
        Key::ArrowLeft => csi_mod("D", None),
        Key::Home => csi_mod("H", None),
        Key::End => csi_mod("F", None),
        Key::Insert => csi_mod("", Some(2)),
        Key::Delete => csi_mod("", Some(3)),
        Key::PageUp => csi_mod("", Some(5)),
        Key::PageDown => csi_mod("", Some(6)),
        Key::F1 => b"\x1bOP".to_vec(),
        Key::F2 => b"\x1bOQ".to_vec(),
        Key::F3 => b"\x1bOR".to_vec(),
        Key::F4 => b"\x1bOS".to_vec(),
        Key::F5 => csi_mod("", Some(15)),
        Key::F6 => csi_mod("", Some(17)),
        Key::F7 => csi_mod("", Some(18)),
        Key::F8 => csi_mod("", Some(19)),
        Key::F9 => csi_mod("", Some(20)),
        Key::F10 => csi_mod("", Some(21)),
        Key::F11 => csi_mod("", Some(23)),
        Key::F12 => csi_mod("", Some(24)),
        // Ctrl+letter: control character (Ctrl+C arrives as a Copy event)
        k if m.ctrl && !m.shift => {
            let name = k.name();
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => {
                    let b = (c.to_ascii_lowercase() as u8) & 0x1f;
                    if m.alt { vec![0x1b, b] } else { vec![b] }
                }
                _ => match k {
                    Key::OpenBracket => vec![0x1b],
                    Key::Backslash => vec![0x1c],
                    Key::CloseBracket => vec![0x1d],
                    Key::Space => vec![0x00],
                    _ => return None,
                },
            }
        }
        _ => return None,
    };
    Some(bytes)
}

/// Escapes characters that mean something in a regular expression.
fn escape_regex(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for c in s.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(view: &TerminalView, row: usize) -> String {
        let grid = view.term.grid();
        (0..view.cols)
            .map(|c| grid[Point::new(alacritty_terminal::index::Line(row as i32), Column(c))].c)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn plain_text_and_newlines_land_in_grid() {
        let mut v = TerminalView::new(40, 5);
        v.feed(b"hello\r\nworld");
        assert_eq!(text_of(&v, 0), "hello");
        assert_eq!(text_of(&v, 1), "world");
    }

    #[test]
    fn colors_are_parsed() {
        let mut v = TerminalView::new(20, 2);
        v.feed(b"\x1b[31mR\x1b[38;2;1;2;3mT");
        let grid = v.term.grid();
        let p = |c| Point::new(alacritty_terminal::index::Line(0), Column(c));
        assert_eq!(grid[p(0)].fg, Color::Named(NamedColor::Red));
        assert_eq!(grid[p(1)].fg, Color::Spec(Rgb { r: 1, g: 2, b: 3 }));
    }

    #[test]
    fn device_status_query_is_answered_to_server() {
        let mut v = TerminalView::new(20, 5);
        v.feed(b"\x1b[6n");
        assert_eq!(v.pending_writes, b"\x1b[1;1R");
    }

    #[test]
    fn title_is_sanitized() {
        let mut v = TerminalView::new(20, 2);
        v.feed(b"\x1b]0;web01\x07evil\x07");
        assert_eq!(v.title.as_deref(), Some("web01"));
    }

    #[test]
    fn combining_marks_stay_on_their_letter() {
        let mut v = TerminalView::new(80, 24);
        v.feed("Cafe\u{301} n\u{303}o\r\n".as_bytes());
        assert!(v.all_text().starts_with("Cafe\u{301} n\u{303}o"));
    }

    #[test]
    fn a_huge_title_is_cut() {
        let mut v = TerminalView::new(80, 24);
        v.feed(format!("\x1b]0;{}\x07", "ä".repeat(50_000)).as_bytes());
        assert_eq!(v.title, Some("ä".repeat(MAX_TITLE)));
    }

    #[test]
    fn notice_cannot_inject_escape_sequences() {
        let mut v = TerminalView::new(40, 4);
        v.notice("Error\x1b[2J gone");
        assert!(text_of(&v, 1).contains("Error[2J gone"));
    }

    #[test]
    fn keys_map_to_xterm_sequences() {
        let none = Modifiers::NONE;
        assert_eq!(key_bytes(Key::Enter, none, false).unwrap(), b"\r");
        assert_eq!(key_bytes(Key::ArrowUp, none, false).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes(Key::ArrowUp, none, true).unwrap(), b"\x1bOA");
        assert_eq!(
            key_bytes(Key::ArrowLeft, Modifiers::CTRL, false).unwrap(),
            b"\x1b[1;5D"
        );
        assert_eq!(key_bytes(Key::Delete, none, false).unwrap(), b"\x1b[3~");
        assert_eq!(
            key_bytes(Key::D, Modifiers::CTRL, false).unwrap(),
            vec![0x04]
        );
        assert_eq!(
            key_bytes(Key::L, Modifiers::CTRL, false).unwrap(),
            vec![0x0c]
        );
        assert_eq!(
            key_bytes(Key::Tab, Modifiers::SHIFT, false).unwrap(),
            b"\x1b[Z"
        );
        assert_eq!(key_bytes(Key::F5, none, false).unwrap(), b"\x1b[15~");
        assert_eq!(
            key_bytes(Key::A, none, false),
            None,
            "letters arrive as text"
        );
    }

    #[test]
    fn search_finds_and_cycles_through_matches() {
        let mut v = TerminalView::new(40, 6);
        v.feed(b"alpha\r\nBeta\r\nalpha beta\r\n");
        assert!(v.search("beta", true));
        assert_eq!(v.selection_text().as_deref(), Some("Beta"));
        assert!(v.search("beta", true));
        assert_eq!(v.selection_text().as_deref(), Some("beta"));
        assert!(!v.search("notthere", true));
        assert!(!v.search("", true));
        assert_eq!(v.selection_text(), None);
    }

    #[test]
    fn search_treats_regex_characters_literally() {
        let mut v = TerminalView::new(40, 4);
        v.feed(b"a.b axb (x)\r\n");
        assert!(v.search("a.b", true));
        assert_eq!(v.selection_text().as_deref(), Some("a.b"));
        assert!(v.search("(x)", true));
        assert_eq!(v.selection_text().as_deref(), Some("(x)"));
    }

    #[test]
    fn settings_are_applied_and_zoom_is_clamped() {
        let mut v = TerminalView::new(20, 4);
        let s = TermSettings {
            palette: themes::by_name("Nord").clone(),
            font_size: 100.0,
            scrollback: 10,
            ..Default::default()
        };
        v.apply_settings(&s);
        assert_eq!(v.bg(), themes::by_name("Nord").bg);
        assert_eq!(v.settings().font_size, ZOOM_MAX);
        for i in 0..50 {
            v.feed(format!("{i}\r\n").as_bytes());
        }
        assert!(v.term.grid().history_size() <= 10);
    }

    #[test]
    fn links_are_found_under_the_pointer() {
        let line: Vec<char> = "visit (https://example.com/a?b=1). and http://x.de"
            .chars()
            .collect();
        let (a, b, url) = find_url(&line, 10).unwrap();
        assert_eq!(url, "https://example.com/a?b=1");
        assert_eq!((a, b), (7, 7 + url.len()));
        assert!(find_url(&line, 2).is_none(), "no link under visit");
        assert!(
            find_url(&line, b).is_none(),
            "parenthesis and period are not part of it"
        );
        assert_eq!(find_url(&line, line.len() - 1).unwrap().2, "http://x.de");
        let bare: Vec<char> = "https://".chars().collect();
        assert!(find_url(&bare, 3).is_none());
        let other: Vec<char> = "ftp://a.b javascript:alert(1)".chars().collect();
        assert!(find_url(&other, 2).is_none() && find_url(&other, 12).is_none());
    }

    #[test]
    fn multi_line_paste_waits_for_confirmation() {
        let mut v = TerminalView::new(40, 5);
        v.pending_paste = Some("ls\nrm -rf x\n".into());
        assert_eq!(v.pending_paste(), Some("ls\nrm -rf x\n"));
        assert!(v.resolve_paste(false).is_empty());
        assert!(v.pending_paste().is_none());
        v.pending_paste = Some("a\r\nb\x1b".into());
        assert_eq!(v.resolve_paste(true), b"a\rb");
    }

    #[test]
    fn output_marks_activity_but_own_notices_do_not() {
        let mut v = TerminalView::new(40, 5);
        v.notice("Connecting");
        assert!(!v.activity);
        v.feed(b"hello");
        assert!(v.activity);
    }

    #[test]
    fn clear_empties_the_history_and_asks_the_shell_to_redraw() {
        let mut v = TerminalView::new(20, 3);
        for i in 0..30 {
            v.feed(format!("line {i}\r\n").as_bytes());
        }
        assert!(v.term.grid().history_size() > 0);
        assert_eq!(v.clear(), vec![0x0c]);
        assert_eq!(v.term.grid().history_size(), 0);
        v.select_all();
        assert!(v.term.selection.is_some());
    }

    #[test]
    fn all_text_includes_history_without_trailing_spaces() {
        let mut v = TerminalView::new(20, 3);
        for i in 0..6 {
            v.feed(format!("line {i}   \r\n").as_bytes());
        }
        let t = v.all_text();
        assert!(t.starts_with("line 0\nline 1\n"), "{t:?}");
        assert!(t.contains("line 5\n"));
        assert!(!t.contains("   \n"));
    }

    #[test]
    fn bell_is_reported() {
        let mut v = TerminalView::new(20, 2);
        assert!(!v.bell);
        v.feed(b"\x07");
        assert!(v.bell);
    }
}
