//! Settings: pages with a search on the left, on the right rows with title
//! and explanation on the left and the control on the right. Everything applies at once.

use super::editor::pick;
use super::*;
use crate::themes;
use portius_core::model::{AppSettings, CursorStyle, FONT_SIZE_MAX, FONT_SIZE_MIN};

const SCROLLBACK_CHOICES: [u32; 5] = [1_000, 5_000, 10_000, 50_000, 100_000];
const LOCK_CHOICES: [u32; 7] = [0, 5, 10, 15, 30, 60, 240];
const NAV_W: f32 = 220.0;
const CONTENT_W: f32 = 700.0;
/// Below this room for the content, the pages shrink to icons.
const CONTENT_MIN_W: f32 = 420.0;

pub(super) const SHORTCUTS: [(&str, &str); 27] = [
    ("Ctrl+K", "Command palette (in the terminal Ctrl+Shift+K)"),
    ("Ctrl+Shift+T", "New connection"),
    ("Ctrl+Shift+L", "Local terminal"),
    ("Ctrl+Shift+W", "Close tab"),
    ("Ctrl+Tab", "Next tab"),
    ("Ctrl+Shift+Tab", "Previous tab"),
    (
        "Ctrl+1 to 9",
        "Go to the tab at that position (9: last tab)",
    ),
    ("Ctrl+F", "Search hosts or connect to user@address"),
    ("Ctrl+Shift+F", "Search in the terminal"),
    ("Ctrl+Shift+S", "Snippets in the terminal"),
    (
        "Ctrl+Shift+I",
        "Server overview: CPU, memory, disks, network",
    ),
    ("Ctrl+Space", "List of suggested commands at the prompt"),
    ("Right arrow", "Take the suggested command shown in gray"),
    ("Ctrl+Shift+D", "Split terminal side by side"),
    ("Ctrl+Shift+E", "Split terminal top and bottom"),
    ("Ctrl+Shift+B", "Broadcast to all panes"),
    ("Ctrl+Alt+Arrows", "Move between panes"),
    ("Ctrl+Plus / Minus / 0", "Font bigger, smaller, reset"),
    ("Ctrl+Mouse wheel", "Terminal font bigger or smaller"),
    ("Ctrl+Click", "Open link in the terminal"),
    (
        "Ctrl+C",
        "Copy if there is a selection, otherwise interrupt the shell",
    ),
    ("Ctrl+V", "Paste"),
    ("Esc", "Close editor or dialog"),
    ("Ctrl+N", "New host (in the overview)"),
    ("F2", "Edit selected host"),
    ("Del", "Delete selected host"),
    ("Ctrl+D", "Duplicate selected host"),
];

type PwResult = Result<VaultKey, String>;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PasswordStep {
    #[default]
    Change,
    /// The vault had none
    Set,
    Remove,
}

#[derive(Default)]
pub(super) struct PasswordChange {
    pub step: PasswordStep,
    pub old: SecretInput,
    pub new: SecretInput,
    pub confirm: SecretInput,
    pub show: bool,
    pub error: Option<String>,
    pub busy: Option<mpsc::Receiver<PwResult>>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum SettingsPage {
    #[default]
    Appearance,
    Terminal,
    Local,
    Security,
    History,
    Shortcuts,
    About,
}

impl SettingsPage {
    pub(super) const ALL: [SettingsPage; 7] = [
        SettingsPage::Appearance,
        SettingsPage::Terminal,
        SettingsPage::Local,
        SettingsPage::Security,
        SettingsPage::History,
        SettingsPage::Shortcuts,
        SettingsPage::About,
    ];

    pub(super) fn title(self) -> &'static str {
        match self {
            SettingsPage::Terminal => "Terminal",
            SettingsPage::Local => "Local terminal",
            SettingsPage::Appearance => "Appearance",
            SettingsPage::Security => "Security",
            SettingsPage::History => "History",
            SettingsPage::Shortcuts => "Keyboard shortcuts",
            SettingsPage::About => "About",
        }
    }

    fn intro(self) -> &'static str {
        match self {
            SettingsPage::Terminal => "How terminals behave.",
            SettingsPage::Local => {
                "Which program starts when you open a terminal on this computer."
            }
            SettingsPage::Appearance => {
                "The design of the app, and separately the colors and font of terminals."
            }
            SettingsPage::Security => "When the vault locks and how it is protected.",
            SettingsPage::History => "Which connections and commands Portius remembers.",
            SettingsPage::Shortcuts => "Everything important also works with the keyboard.",
            SettingsPage::About => "Version, storage location and what this app is about.",
        }
    }

    fn icon(self) -> Icon {
        match self {
            SettingsPage::Terminal | SettingsPage::Local => Icon::Terminal,
            SettingsPage::Appearance => Icon::Eye,
            SettingsPage::Security => Icon::Lock,
            SettingsPage::History => Icon::History,
            SettingsPage::Shortcuts => Icon::Grid,
            SettingsPage::About => Icon::Vault,
        }
    }
}

#[derive(Default)]
pub(super) struct SettingsUi {
    pub page: SettingsPage,
    /// Search across all pages
    pub query: String,
    pub password: Option<PasswordChange>,
    nav: anim::Glide,
    logo: Option<egui::TextureHandle>,
}

/// One settings row: where it lives, what it is called, how to find it.
struct Row {
    page: SettingsPage,
    group: &'static str,
    title: &'static str,
    hint: &'static str,
    words: &'static str,
}

const ROWS: &[Row] = &[
    Row {
        page: SettingsPage::Appearance,
        group: "INTERFACE",
        title: "Design",
        hint: "Colors of the app: windows, lists and buttons. Terminals keep their own theme.",
        words: "theme colors color scheme look skin dark light black plum midnight graphite forest ember daylight sand",
    },
    Row {
        page: SettingsPage::Appearance,
        group: "TERMINAL",
        title: "Theme",
        hint: "Colors inside terminals, whatever the design. A host or a tab can have its own.",
        words: "colors color scheme dark light dracula nord solarized gruvbox monokai",
    },
    Row {
        page: SettingsPage::Appearance,
        group: "TERMINAL",
        title: "Font size",
        hint: "Ctrl+Plus and Ctrl+Minus change it only in the current tab.",
        words: "font size zoom text point",
    },
    Row {
        page: SettingsPage::Terminal,
        group: "CURSOR",
        title: "Shape",
        hint: "What the cursor looks like.",
        words: "cursor block beam bar underline caret",
    },
    Row {
        page: SettingsPage::Terminal,
        group: "CURSOR",
        title: "Blink",
        hint: "Only blinks while the terminal has focus.",
        words: "cursor blink blinking",
    },
    Row {
        page: SettingsPage::Terminal,
        group: "MOUSE",
        title: "Copy on select",
        hint: "Selected text goes to the clipboard without Ctrl+C.",
        words: "copy selection mouse clipboard select",
    },
    Row {
        page: SettingsPage::Terminal,
        group: "MOUSE",
        title: "Right click",
        hint: "A menu with Copy, Paste, Find and Clear, or paste right away (with a selection: copy).",
        words: "paste right click mouse context menu",
    },
    Row {
        page: SettingsPage::Terminal,
        group: "PASTE",
        title: "Ask before pasting several lines",
        hint: "Shows pasted text with line breaks first, because every line break runs a line right away.",
        words: "paste lines warning security confirm ask multiline",
    },
    Row {
        page: SettingsPage::Terminal,
        group: "CONNECTION",
        title: "Reconnect automatically",
        hint: "If a connection drops, Portius tries up to ten times and waits longer each time.",
        words: "reconnect connect again dropped automatic disconnected",
    },
    Row {
        page: SettingsPage::Terminal,
        group: "SCROLLBACK",
        title: "Scrollback lines",
        hint: "More lines use more memory.",
        words: "scrollback history lines memory scroll back buffer",
    },
    Row {
        page: SettingsPage::Local,
        group: "SHELL",
        title: "Program",
        hint: "Starts with Ctrl+Shift+L or from the plus at the top.",
        words: "powershell cmd wsl pwsh bash zsh fish local shell command prompt linux",
    },
    Row {
        page: SettingsPage::Appearance,
        group: "INTERFACE",
        title: "Reduce motion",
        hint: "Short fades instead of motion. Applies right away and at the next start.",
        words: "animation animations motion calm reduce accessibility fast",
    },
    Row {
        page: SettingsPage::Security,
        group: "LOCK",
        title: "Lock automatically",
        hint: "After this much time without input. Locking disconnects all connections.",
        words: "lock idle timeout automatic",
    },
    Row {
        page: SettingsPage::Security,
        group: "MASTER PASSWORD",
        title: "Ask for a master password",
        hint: crate::platform::no_password::SETTING,
        words: "password none remove set off without passwordless",
    },
    Row {
        page: SettingsPage::Security,
        group: "MASTER PASSWORD",
        title: "Change master password",
        hint: "Your data stays, only the vault key is wrapped again.",
        words: "password change master passphrase",
    },
    Row {
        page: SettingsPage::Security,
        group: "BACKUP",
        title: "Create backup",
        hint: "An encrypted copy of the vault. Good for a second place.",
        words: "backup export copy save usb",
    },
    Row {
        page: SettingsPage::Security,
        group: "BACKUP",
        title: "Restore from backup",
        hint: "Replaces the contents with a backup. You can undo this right afterwards.",
        words: "backup import restore recover",
    },
    Row {
        page: SettingsPage::History,
        group: "CONNECTIONS",
        title: "Keep history",
        hint: "At most 500 entries, encrypted in the vault.",
        words: "history log remember",
    },
    Row {
        page: SettingsPage::History,
        group: "SESSION LOGS",
        title: "Record sessions",
        hint: "Encrypted next to the vault, the newest per host (at most 4 MB). View, bookmark or save as text under Logs.",
        words: "log logs recording record session output",
    },
    Row {
        page: SettingsPage::History,
        group: "SESSION LOGS",
        title: "Delete all logs",
        hint: "Removes all logs, bookmarked ones too.",
        words: "logs delete recordings remove clear",
    },
    Row {
        page: SettingsPage::History,
        group: "COMMANDS",
        title: "Suggest commands",
        hint: "Remembers what you type at a prompt (at most 1000 commands, encrypted in the vault) and suggests it again. Passwords you type at a question are never kept, nor are lines that start with a space.",
        words: "autocomplete complete suggestion history shell type preview",
    },
    Row {
        page: SettingsPage::History,
        group: "COMMANDS",
        title: "Forget commands",
        hint: "Removes all remembered commands. You can undo this right afterwards.",
        words: "delete clear suggestions history remove",
    },
    Row {
        page: SettingsPage::Terminal,
        group: "CONNECTION",
        title: "Keep-alive",
        hint: "Regularly sends a sign of life so routers and firewalls do not drop idle connections. With Off, a dead connection is never noticed, so Portius cannot reconnect by itself.",
        words: "keepalive keep alive heartbeat timeout disconnect idle",
    },
    Row {
        page: SettingsPage::History,
        group: "CONNECTIONS",
        title: "Clear history",
        hint: "Removes all entries. You can undo this right afterwards.",
        words: "history delete clear",
    },
];

/// Does the row match the search? Every word has to appear somewhere.
fn row_matches(r: &Row, q: &str) -> bool {
    let hay = format!(
        "{} {} {} {} {}",
        r.title,
        r.hint,
        r.group,
        r.words,
        r.page.title()
    )
    .to_lowercase();
    q.split_whitespace()
        .all(|w| hay.contains(&w.to_lowercase()))
}

/// Path for display without the user name.
fn short_path(p: &std::path::Path) -> String {
    match std::env::home_dir() {
        Some(h) => match p.strip_prefix(&h) {
            Ok(rest) => format!("{}{}", crate::platform::TILDE, rest.display()),
            Err(_) => p.display().to_string(),
        },
        None => p.display().to_string(),
    }
}

fn lock_label(m: u32) -> String {
    match m {
        0 => "Never".into(),
        60 => "After 1 hour".into(),
        240 => "After 4 hours".into(),
        m => format!("After {m} minutes"),
    }
}

/// Small heading of a group (monospace, letter-spaced).
fn group_heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(14.0);
    ui.label(
        RichText::new(text)
            .monospace()
            .size(11.0)
            .color(theme::muted()),
    );
    ui.add_space(4.0);
}

/// Card for a group of rows.
fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::card())
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::symmetric(16, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Least room for the title and explanation of a row next to its control.
const ROW_TEXT_MIN_W: f32 = 220.0;

/// Row: title and explanation on the left, control on the right (`control_w`
/// wide). In a narrow window the control goes below the text.
fn row_layout(
    ui: &mut egui::Ui,
    first: bool,
    title: &str,
    hint: &str,
    control_w: f32,
    control: impl FnOnce(&mut egui::Ui),
) {
    if !first {
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(line, 0.0, theme::border());
    }
    ui.add_space(10.0);
    let text = |ui: &mut egui::Ui| {
        ui.add(egui::Label::new(RichText::new(title).size(14.0).color(theme::text())).wrap());
        ui.add(egui::Label::new(RichText::new(hint).size(12.5).color(theme::muted())).wrap());
    };
    if ui.available_width() < control_w + 16.0 + ROW_TEXT_MIN_W {
        text(ui);
        if control_w > 0.0 {
            ui.add_space(6.0);
            ui.horizontal_wrapped(control);
        }
    } else {
        ui.horizontal(|ui| {
            let text_w = ui.available_width() - control_w - 16.0;
            ui.allocate_ui_with_layout(
                vec2(text_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                text,
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.set_width(control_w);
                control(ui);
            });
        });
    }
    ui.add_space(10.0);
}

impl Workspace {
    pub(super) fn settings_view(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        store: &VaultStore,
    ) {
        let before = self.data.settings.clone();
        let area = ui.available_rect_before_wrap();
        // Narrow window: the pages as icons, the search above the content
        let compact = area.width() < NAV_W + 28.0 + CONTENT_MIN_W;
        let (nav_w, nav_gap) = if compact { (40.0, 16.0) } else { (NAV_W, 28.0) };
        let nav = egui::Rect::from_min_size(area.min, vec2(nav_w, area.height()));
        let mut content =
            egui::Rect::from_min_max(pos2(area.min.x + nav_w + nav_gap, area.min.y), area.max);

        let search = |ui: &mut egui::Ui, query: &mut String| {
            let r = ui.add(
                egui::TextEdit::singleline(query)
                    .hint_text("Search")
                    .desired_width(f32::INFINITY)
                    .margin(vec2(32.0, 7.0)),
            );
            icons::paint(
                ui.painter(),
                icons::square(pos2(r.rect.min.x + 17.0, r.rect.center().y), 14.0),
                Icon::Search,
                theme::muted(),
                theme::field(),
            );
            ui.add_space(10.0);
        };
        if compact {
            let top = ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
                search(ui, &mut self.settings_ui.query)
            });
            content.min.y = top.response.rect.max.y;
        }

        // Left: search and pages with a sliding marker
        ui.scope_builder(egui::UiBuilder::new().max_rect(nav), |ui| {
            if !compact {
                search(ui, &mut self.settings_ui.query);
            }
            let searching = !self.settings_ui.query.trim().is_empty();
            egui::ScrollArea::vertical()
                .id_salt("settings-pages")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if compact {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        for p in SettingsPage::ALL {
                            let on = !searching && p == self.settings_ui.page;
                            if widgets::icon_toggle(ui, p.icon(), 18.0, p.title(), on).clicked() {
                                self.settings_ui.page = p;
                                self.settings_ui.query.clear();
                            }
                        }
                        return;
                    }
                    let idx = SettingsPage::ALL
                        .iter()
                        .position(|p| *p == self.settings_ui.page)
                        .unwrap_or(0);
                    let step = widgets::NAV_ITEM_H + ui.spacing().item_spacing.y;
                    let top = ui.cursor().min.y;
                    if !searching {
                        let now = ui.input(|i| i.time);
                        let y = top + self.settings_ui.nav.value(idx as f32 * step, now);
                        if self.settings_ui.nav.moving(now) {
                            ui.ctx().request_repaint();
                        }
                        ui.painter().rect_filled(
                            egui::Rect::from_min_size(
                                pos2(ui.max_rect().min.x, y),
                                vec2(ui.available_width(), widgets::NAV_ITEM_H),
                            ),
                            theme::RADIUS,
                            theme::selected(),
                        );
                    }
                    for p in SettingsPage::ALL {
                        let on = !searching && p == self.settings_ui.page;
                        if widgets::nav_item(ui, p.icon(), p.title(), on).clicked() {
                            self.settings_ui.page = p;
                            self.settings_ui.query.clear();
                        }
                    }
                });
        });

        // Right: page or search results
        let mut actions = Vec::new();
        ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
            egui::ScrollArea::vertical()
                // Every page starts at its top
                .id_salt(("settings-page", self.settings_ui.page.title()))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // Never wider than the view: that would cut off the right side
                    ui.set_max_width(CONTENT_W.min(ui.available_width()));
                    let q = self.settings_ui.query.trim().to_string();
                    if !q.is_empty() {
                        ui.label(RichText::new("Search results").font(theme::display_font(28.0)));
                        let hits: Vec<&Row> = ROWS
                            .iter()
                            .filter(|r| self.has_row(r) && row_matches(r, &q))
                            .collect();
                        if hits.is_empty() {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(format!("Nothing found for \"{q}\"."))
                                    .color(theme::muted()),
                            );
                        }
                        for page in SettingsPage::ALL {
                            let rows: Vec<&Row> =
                                hits.iter().copied().filter(|r| r.page == page).collect();
                            if !rows.is_empty() {
                                group_heading(ui, &page.title().to_uppercase());
                                card(ui, |ui| {
                                    for (i, r) in rows.iter().enumerate() {
                                        self.setting_row(ctx, ui, r, i == 0, &mut actions);
                                    }
                                });
                            }
                        }
                        return;
                    }
                    let page = self.settings_ui.page;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(page.title()).font(theme::display_font(30.0)));
                        let resettable = ROWS.iter().any(|r| {
                            r.page == page
                                && r.title != "Clear history"
                                && r.title != "Change master password"
                        });
                        if resettable {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if widgets::secondary_button(ui, "Reset to defaults").clicked()
                                    {
                                        actions.push(Action::Reset(page));
                                    }
                                },
                            );
                        }
                    });
                    ui.label(RichText::new(page.intro()).color(theme::muted()));
                    match page {
                        SettingsPage::Shortcuts => self.shortcuts_page(ui),
                        SettingsPage::About => self.about_page(ctx, ui, store),
                        _ => {
                            let mut groups: Vec<&str> = Vec::new();
                            for r in ROWS.iter().filter(|r| r.page == page) {
                                if !groups.contains(&r.group) {
                                    groups.push(r.group);
                                }
                            }
                            for g in groups {
                                group_heading(ui, g);
                                card(ui, |ui| {
                                    for (i, r) in ROWS
                                        .iter()
                                        .filter(|r| {
                                            r.page == page && r.group == g && self.has_row(r)
                                        })
                                        .collect::<Vec<_>>()
                                        .into_iter()
                                        .enumerate()
                                    {
                                        self.setting_row(ctx, ui, r, i == 0, &mut actions);
                                    }
                                });
                            }
                        }
                    }
                    ui.add_space(24.0);
                });
        });

        for a in actions {
            match a {
                Action::Password(step) => {
                    self.settings_ui.password = Some(PasswordChange {
                        step,
                        ..Default::default()
                    })
                }
                Action::ClearHistory => self.confirm_delete = Some(DeleteTarget::History),
                Action::ForgetCommands => {
                    let undo = self.data.clone();
                    self.data.commands.clear();
                    self.toast_undo(ctx, "Commands forgotten.", undo);
                    self.needs_save = true;
                }
                Action::ClearLogs => self.confirm_delete = Some(DeleteTarget::Logs),
                Action::Backup(restore) => {
                    let home = super::user_home().unwrap_or_default();
                    let path = if restore {
                        String::new()
                    } else {
                        let p = super::dialogs::default_backup_path(&home, super::now_unix());
                        match p.strip_prefix(&home) {
                            Ok(rest) => format!("{}{}", crate::platform::TILDE, rest.display()),
                            Err(_) => p.display().to_string(),
                        }
                    };
                    self.backup = Some(super::dialogs::BackupDialog {
                        restore,
                        path,
                        ..Default::default()
                    });
                }
                Action::Reset(page) => {
                    let d = AppSettings::default();
                    let s = &mut self.data.settings;
                    match page {
                        SettingsPage::Appearance => {
                            s.design = d.design;
                            s.terminal_theme = d.terminal_theme;
                            s.font_size = d.font_size;
                            s.reduce_motion = d.reduce_motion;
                        }
                        SettingsPage::Terminal => {
                            s.cursor_style = d.cursor_style;
                            s.cursor_blink = d.cursor_blink;
                            s.copy_on_select = d.copy_on_select;
                            s.right_click_paste = d.right_click_paste;
                            s.paste_warning = d.paste_warning;
                            s.auto_reconnect = d.auto_reconnect;
                            s.keepalive_secs = d.keepalive_secs;
                            s.scrollback = d.scrollback;
                        }
                        SettingsPage::Local => s.local_shell = d.local_shell,
                        SettingsPage::Security => s.auto_lock_minutes = d.auto_lock_minutes,
                        SettingsPage::History => {
                            s.keep_history = d.keep_history;
                            s.session_logs = d.session_logs;
                            s.suggest_commands = d.suggest_commands;
                        }
                        SettingsPage::Shortcuts | SettingsPage::About => {}
                    }
                    if self.data.settings != before {
                        // Undo brings back the settings, everything else as it is now
                        let mut undo = self.data.clone();
                        undo.settings = before.clone();
                        self.toast_undo(ctx, "Reset to defaults.", undo);
                    }
                }
            }
        }
        if self.data.settings.reduce_motion != before.reduce_motion
            && let Some(m) = super::motion_marker(store)
        {
            let r = if self.data.settings.reduce_motion {
                std::fs::write(&m, b"1")
            } else {
                std::fs::remove_file(&m).or_else(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => Ok(()),
                    _ => Err(e),
                })
            };
            if let Err(e) = r {
                self.toast(
                    ctx,
                    format!(
                        "Could not remember the setting for the next start: {}",
                        portius_ssh::io_text(&e)
                    ),
                    false,
                );
            }
        }
        if self.data.settings != before {
            self.data.settings = self.data.settings.clone().clamped();
            self.needs_save = true;
        }
        self.password_dialog(ctx, store);
    }

    fn has_row(&self, r: &Row) -> bool {
        !(self.no_password && r.title == "Change master password")
    }

    /// A row with its matching control.
    fn setting_row(
        &mut self,
        _ctx: &egui::Context,
        ui: &mut egui::Ui,
        r: &Row,
        first: bool,
        actions: &mut Vec<Action>,
    ) {
        let has_logs = !self.data.logs.is_empty();
        let no_password = self.no_password;
        let s = &mut self.data.settings;
        match r.title {
            "Design" => {
                row_layout(ui, first, r.title, r.hint, 0.0, |_| {});
                design_gallery(ui, &mut s.design);
                ui.add_space(10.0);
            }
            "Theme" => {
                row_layout(ui, first, r.title, r.hint, 0.0, |_| {});
                theme_gallery(ui, &mut s.terminal_theme);
                ui.add_space(10.0);
            }
            "Font size" => {
                row_layout(ui, first, r.title, r.hint, 260.0, |ui| {
                    ui.label(RichText::new(format!("{} pt", s.font_size)).font(bold_font(13.5)));
                    ui.spacing_mut().slider_width = 180.0;
                    ui.add(
                        egui::Slider::new(&mut s.font_size, FONT_SIZE_MIN..=FONT_SIZE_MAX)
                            .show_value(false),
                    );
                });
                font_preview(ui, s.font_size, themes::by_name(&s.terminal_theme));
                ui.add_space(10.0);
            }
            "Shape" => row_layout(ui, first, r.title, r.hint, 300.0, |ui| {
                widgets::segmented(
                    ui,
                    "set-cursor",
                    &mut s.cursor_style,
                    &[
                        (CursorStyle::Block, "Block"),
                        (CursorStyle::Beam, "Bar"),
                        (CursorStyle::Underline, "Underline"),
                    ],
                );
            }),
            "Blink" => row_layout(ui, first, r.title, r.hint, 60.0, |ui| {
                widgets::switch(ui, &mut s.cursor_blink, "Blinking cursor");
            }),
            "Copy on select" => row_layout(ui, first, r.title, r.hint, 60.0, |ui| {
                widgets::switch(ui, &mut s.copy_on_select, r.title);
            }),
            "Right click" => row_layout(ui, first, r.title, r.hint, 220.0, |ui| {
                widgets::segmented(
                    ui,
                    "set-right-click",
                    &mut s.right_click_paste,
                    &[(false, "Menu"), (true, "Paste")],
                );
            }),
            "Ask before pasting several lines" => {
                row_layout(ui, first, r.title, r.hint, 60.0, |ui| {
                    widgets::switch(ui, &mut s.paste_warning, r.title);
                })
            }
            "Reconnect automatically" => row_layout(ui, first, r.title, r.hint, 60.0, |ui| {
                widgets::switch(ui, &mut s.auto_reconnect, r.title);
            }),
            "Scrollback lines" => {
                let hint = scrollback_hint(s.scrollback);
                row_layout(ui, first, r.title, &hint, 200.0, |ui| {
                    let opts: Vec<(u32, String)> = SCROLLBACK_CHOICES
                        .iter()
                        .map(|n| (*n, format!("{} lines", fmt_thousands(*n))))
                        .collect();
                    let mut cur = Some(s.scrollback);
                    ui.allocate_ui(vec2(200.0, 32.0), |ui| {
                        pick(ui, "set-scrollback", &mut cur, "5,000 lines", &opts)
                    });
                    s.scrollback = cur.unwrap_or(5_000);
                })
            }
            "Program" => row_layout(ui, first, r.title, r.hint, 380.0, |ui| {
                let shells = crate::local_pty::SHELLS;
                let known = shells.iter().find(|(k, ..)| *k == s.local_shell);
                let mut key = known.unwrap_or(&shells[0]).0.to_string();
                let opts = shells.map(|(k, _, short)| (k.to_string(), short));
                if widgets::segmented(ui, "set-shell", &mut key, &opts) {
                    s.local_shell = key;
                }
            }),
            "Reduce motion" => row_layout(ui, first, r.title, r.hint, 60.0, |ui| {
                widgets::switch(ui, &mut s.reduce_motion, r.title);
            }),
            "Ask for a master password" => row_layout(ui, first, r.title, r.hint, 60.0, |ui| {
                // The dialog does the switching
                let mut on = !no_password;
                if widgets::switch(ui, &mut on, r.title).clicked() {
                    actions.push(Action::Password(if no_password {
                        PasswordStep::Set
                    } else {
                        PasswordStep::Remove
                    }));
                }
            }),
            "Lock automatically" if no_password => {
                let hint = "Needs a master password, otherwise a lock keeps nobody out.";
                row_layout(ui, first, r.title, hint, 0.0, |_| {});
            }
            "Lock automatically" => row_layout(ui, first, r.title, r.hint, 200.0, |ui| {
                let opts: Vec<(u32, String)> =
                    LOCK_CHOICES.iter().map(|m| (*m, lock_label(*m))).collect();
                let mut cur = Some(s.auto_lock_minutes);
                ui.allocate_ui(vec2(200.0, 32.0), |ui| {
                    pick(ui, "set-lock", &mut cur, "Never", &opts)
                });
                s.auto_lock_minutes = cur.unwrap_or(0);
            }),
            "Change master password" => row_layout(ui, first, r.title, r.hint, 200.0, |ui| {
                if widgets::secondary_button(ui, "Change master password").clicked() {
                    actions.push(Action::Password(PasswordStep::Change));
                }
            }),
            "Create backup" => row_layout(ui, first, r.title, r.hint, 200.0, |ui| {
                if widgets::secondary_button(ui, "Create backup").clicked() {
                    actions.push(Action::Backup(false));
                }
            }),
            "Restore from backup" => row_layout(ui, first, r.title, r.hint, 200.0, |ui| {
                if widgets::secondary_button(ui, "Restore").clicked() {
                    actions.push(Action::Backup(true));
                }
            }),
            "Record sessions" => row_layout(ui, first, r.title, r.hint, 60.0, |ui| {
                widgets::switch(ui, &mut s.session_logs, r.title);
            }),
            "Delete all logs" => row_layout(ui, first, r.title, r.hint, 200.0, |ui| {
                if widgets::button(ui, Kind::Danger, "Delete all logs", None, has_logs).clicked() {
                    actions.push(Action::ClearLogs);
                }
            }),
            "Keep-alive" => row_layout(ui, first, r.title, r.hint, 200.0, |ui| {
                let opts: Vec<(u32, String)> = [0u32, 15, 30, 60, 120]
                    .iter()
                    .map(|n| {
                        (
                            *n,
                            if *n == 0 {
                                "Off".to_string()
                            } else {
                                format!("every {n} s")
                            },
                        )
                    })
                    .collect();
                let mut cur = Some(s.keepalive_secs);
                ui.allocate_ui(vec2(200.0, 32.0), |ui| {
                    pick(ui, "set-keepalive", &mut cur, "every 30 s", &opts)
                });
                s.keepalive_secs = cur.unwrap_or(30);
            }),
            "Keep history" => row_layout(ui, first, r.title, r.hint, 60.0, |ui| {
                widgets::switch(
                    ui,
                    &mut s.keep_history,
                    "Keep history (at most 500 entries)",
                );
            }),
            "Suggest commands" => row_layout(ui, first, r.title, r.hint, 60.0, |ui| {
                widgets::switch(ui, &mut s.suggest_commands, r.title);
            }),
            "Forget commands" => {
                let any = !self.data.commands.is_empty();
                row_layout(ui, first, r.title, r.hint, 200.0, |ui| {
                    if widgets::button(ui, Kind::Danger, r.title, None, any).clicked() {
                        actions.push(Action::ForgetCommands);
                    }
                });
            }
            "Clear history" => {
                let empty = self.data.history.is_empty();
                row_layout(ui, first, r.title, r.hint, 200.0, |ui| {
                    if widgets::button(ui, Kind::Danger, "Clear history", None, !empty).clicked() {
                        actions.push(Action::ClearHistory);
                    }
                });
            }
            _ => row_layout(ui, first, r.title, r.hint, 0.0, |_| {}),
        }
    }

    fn shortcuts_page(&mut self, ui: &mut egui::Ui) {
        if cfg!(target_os = "macos") {
            ui.label("Cmd works too: Cmd+K, Cmd+T, Cmd+W, Cmd+F and so on.");
            ui.add_space(8.0);
        }
        group_heading(ui, "KEYS");
        card(ui, |ui| {
            for (i, (keys, what)) in SHORTCUTS.iter().enumerate() {
                if i > 0 {
                    let (line, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().rect_filled(line, 0.0, theme::border());
                }
                ui.horizontal(|ui| {
                    ui.set_min_height(34.0);
                    ui.label(RichText::new(*what).color(theme::text()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        for part in keys.split('+').rev() {
                            widgets::badge(ui, part.trim(), theme::selected(), theme::text());
                        }
                    });
                });
            }
        });
    }

    fn about_page(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, store: &VaultStore) {
        ui.add_space(18.0);
        let tex = self.settings_ui.logo.get_or_insert_with(|| {
            let px = (72.0 * ctx.pixels_per_point()).round() as usize;
            ctx.load_texture(
                "about-logo",
                crate::logo::image(px, crate::logo::Progress::DONE),
                egui::TextureOptions::LINEAR,
            )
        });
        ui.horizontal(|ui| {
            ui.add(egui::Image::new((tex.id(), vec2(72.0, 72.0))));
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.add_space(6.0);
                ui.label(RichText::new(portius_core::APP_NAME).font(theme::display_font(30.0)));
                ui.label(
                    RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                        .color(theme::muted()),
                );
            });
        });
        group_heading(ui, "UPDATES");
        card(ui, |ui| {
            row_layout(
                ui,
                true,
                "Update automatically",
                "Looks on GitHub for a new version now and then and downloads it. You install it with one click on the button at the top right.",
                60.0,
                |ui| {
                    let on = &mut self.data.settings.auto_update;
                    if widgets::switch(ui, on, "Update automatically").clicked() {
                        self.needs_save = true;
                    }
                },
            );
            let installed = self.updates.install.is_some();
            let hint = if installed {
                "Asks GitHub right away."
            } else {
                "Not possible here: this is a development build, or Portius may not write to its folder."
            };
            let mut check = false;
            row_layout(ui, false, "Check for updates", hint, 200.0, |ui| {
                let busy = self.updates.checking();
                let text = if busy { "Checking" } else { "Check now" };
                check =
                    widgets::button(ui, Kind::Secondary, text, None, installed && !busy).clicked();
            });
            if check {
                self.updates.check();
            }
            if let Some(dir) = self.updates.install_dir.clone() {
                let mut open = false;
                let hint = "For computers without internet: a folder with newer setups.";
                row_layout(ui, false, "Update folder", hint, 200.0, |ui| {
                    open = widgets::secondary_button(ui, "Open the updater").clicked();
                });
                if open && let Err(e) = super::updates::start_updater(&dir) {
                    self.toast(ctx, e, false);
                }
            }
        });
        group_heading(ui, "WHAT THIS APP IS ABOUT");
        card(ui, |ui| {
            let points = [
                (
                    "Local",
                    "No account, no cloud, no telemetry. Portius only talks to your servers, and to GitHub for updates.",
                ),
                (
                    "Encrypted",
                    "The vault is protected with Argon2id and XChaCha20-Poly1305. The master password is never stored.",
                ),
                (
                    "Careful",
                    "Every server key is confirmed the first time. If it changes, the connection is aborted.",
                ),
            ];
            for (i, (t, d)) in points.iter().enumerate() {
                row_layout(ui, i == 0, t, d, 0.0, |_| {});
            }
        });
        group_heading(ui, "STORAGE LOCATION");
        card(ui, |ui| {
            row_layout(
                ui,
                true,
                "Vault file",
                &short_path(store.path()),
                0.0,
                |_| {},
            );
        });
    }
}

enum Action {
    Password(PasswordStep),
    /// Backup: false = create, true = restore
    Backup(bool),
    ClearLogs,
    ClearHistory,
    ForgetCommands,
    Reset(SettingsPage),
}

/// Tiles with a small preview each. Returns the index of the clicked one.
fn gallery<T>(
    ui: &mut egui::Ui,
    kind: &str,
    items: &[T],
    name: impl Fn(&T) -> &'static str,
    selected: &str,
    preview: impl Fn(&egui::Painter, egui::Rect, &T),
) -> Option<usize> {
    let mut clicked = None;
    let w = 124.0;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
        for (i, item) in items.iter().enumerate() {
            let name = name(item);
            let (rect, resp) = ui.allocate_exact_size(vec2(w, 82.0), Sense::click());
            let on = selected == name;
            let h = anim::hover(ui.ctx(), resp.id, resp.hovered());
            let s = anim::select(ui.ctx(), resp.id, on);
            let lift = rect.translate(vec2(0.0, -h));
            let area = egui::Rect::from_min_size(lift.min, vec2(w, 54.0));
            let painter = ui.painter();
            preview(painter, area, item);
            let ring = anim::lerp_color(
                anim::lerp_color(theme::border(), theme::selected_hover(), h),
                theme::accent(),
                s,
            );
            painter.rect_stroke(
                area,
                10.0,
                egui::Stroke::new(1.0 + s, ring),
                egui::StrokeKind::Outside,
            );
            painter.text(
                pos2(lift.min.x + 2.0, area.max.y + 15.0),
                Align2::LEFT_CENTER,
                name,
                FontId::proportional(13.0),
                if on { theme::text() } else { theme::muted() },
            );
            if on {
                let b = icons::square(pos2(area.max.x - 14.0, area.min.y + 14.0), 18.0);
                painter.circle_filled(b.center(), 9.0, theme::accent());
                icons::paint(
                    painter,
                    icons::square(b.center(), 11.0),
                    Icon::Check,
                    theme::on_accent(),
                    theme::accent(),
                );
            }
            widgets::focus_ring(ui, &resp, 10);
            widgets::describe_toggle(&resp, &format!("{kind} {name}"), on);
            if resp
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                clicked = Some(i);
            }
        }
    });
    clicked
}

/// App designs: a small window with sidebar, cards and a button.
fn design_gallery(ui: &mut egui::Ui, current: &mut String) {
    let selected = theme::design_by_name(current).name;
    let clicked = gallery(
        ui,
        "Design",
        &theme::DESIGNS,
        |d| d.name,
        selected,
        |p, r, d| {
            let part = |x: f32, y: f32, w: f32, h: f32| {
                egui::Rect::from_min_size(r.min + vec2(x, y), vec2(w, h))
            };
            p.rect_filled(r, 10.0, d.bg);
            p.rect_filled(part(6.0, 6.0, 26.0, 42.0), 5.0, d.panel);
            p.rect_filled(part(10.0, 11.0, 18.0, 6.0), 3.0, d.selected);
            p.rect_filled(part(10.0, 21.0, 14.0, 3.0), 1.5, d.muted);
            p.rect_filled(part(10.0, 29.0, 16.0, 3.0), 1.5, d.muted);
            p.rect_filled(part(36.0, 6.0, 82.0, 42.0), 5.0, d.panel);
            p.rect_filled(part(41.0, 11.0, 22.0, 7.0), 3.5, d.accent);
            for x in [41.0, 79.0] {
                p.rect_filled(part(x, 24.0, 34.0, 18.0), 4.0, d.card);
                p.rect_filled(part(x + 5.0, 29.0, 20.0, 3.0), 1.5, d.text);
                p.rect_filled(part(x + 5.0, 35.0, 14.0, 3.0), 1.5, d.muted);
            }
        },
    );
    if let Some(i) = clicked {
        *current = theme::DESIGNS[i].name.to_string();
    }
}

/// Terminal themes with a line of text and their colors.
fn theme_gallery(ui: &mut egui::Ui, current: &mut String) {
    let selected = themes::display_name(current);
    let clicked = gallery(
        ui,
        "Theme",
        &themes::THEMES,
        |(name, _)| name,
        selected,
        |painter, r, (_, p)| {
            painter.rect_filled(r, 10.0, p.bg);
            painter.text(
                pos2(r.min.x + 10.0, r.min.y + 12.0),
                Align2::LEFT_TOP,
                "user@host:~$",
                FontId::monospace(11.0),
                p.fg,
            );
            for i in 0..8 {
                let c = icons::square(pos2(r.min.x + 13.0 + i as f32 * 13.0, r.max.y - 12.0), 7.0);
                painter.rect_filled(c, 2.0, p.ansi[i + 1]);
            }
        },
    );
    if let Some(i) = clicked {
        *current = themes::THEMES[i].0.to_string();
    }
}

/// Preview of a terminal line in the chosen size and theme colors.
fn font_preview(ui: &mut egui::Ui, size: u8, p: &themes::Palette) {
    egui::Frame::new()
        .fill(p.bg)
        .corner_radius(theme::RADIUS)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("deploy@web01:~$ systemctl status nginx")
                    .font(FontId::monospace(size as f32))
                    .color(p.fg),
            );
        });
}

impl Workspace {
    fn password_dialog(&mut self, ctx: &egui::Context, store: &VaultStore) {
        let motion = if self.settings_ui.password.is_some() {
            self.dialog_t(ctx, "pw-change")
        } else {
            1.0
        };
        let Some(pc) = &mut self.settings_ui.password else {
            return;
        };
        let mut done: Option<PwResult> = None;
        if let Some(rx) = &pc.busy {
            match rx.try_recv() {
                Ok(r) => done = Some(r),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => done = Some(Err("Cancelled.".into())),
            }
        }
        let busy = pc.busy.is_some();
        let step = pc.step;
        let (title, go) = match step {
            PasswordStep::Change => ("Change master password", "Change"),
            PasswordStep::Set => ("Set a master password", "Set password"),
            PasswordStep::Remove => ("Remove the master password?", "Remove password"),
        };
        let mut submit = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::unique("pw-change"))
            .frame(widgets::dialog_frame())
            .show(ctx, |ui| {
                ui.multiply_opacity(motion);
                widgets::dialog_body(ui, 420.0, |ui| {
                    widgets::dialog_header(ui, Icon::Lock, theme::icon_tile(), title);
                    let text = match step {
                        PasswordStep::Change => "",
                        PasswordStep::Set => {
                            "Portius asks for it from the next start on. It is not stored \
                             anywhere: if you forget it, the vault can no longer be opened."
                        }
                        PasswordStep::Remove => crate::platform::no_password::REMOVE,
                    };
                    if !text.is_empty() {
                        ui.label(RichText::new(text).color(theme::text()));
                        ui.add_space(6.0);
                    }
                    ui.add_enabled_ui(!busy, |ui| {
                        if step != PasswordStep::Set {
                            widgets::password_field(
                                ui,
                                "Current password",
                                &mut pc.old.0,
                                "your current password",
                                &mut pc.show,
                            );
                        }
                        if step == PasswordStep::Remove {
                            return;
                        }
                        widgets::password_field(
                            ui,
                            "New password",
                            &mut pc.new.0,
                            "at least 10 characters",
                            &mut pc.show,
                        );
                        widgets::strength_meter(ui, &pc.new.0);
                        widgets::password_field(
                            ui,
                            "Repeat new password",
                            &mut pc.confirm.0,
                            "enter it again",
                            &mut pc.show,
                        );
                    });
                    if let Some(e) = &pc.error {
                        ui.add_space(8.0);
                        widgets::banner(ui, e, theme::danger());
                    }
                    widgets::dialog_buttons(ui, |ui| {
                        if busy {
                            widgets::button(ui, Kind::Primary, "Please wait", None, false);
                        } else {
                            submit = widgets::primary_button(ui, go).clicked();
                            cancel = widgets::secondary_button(ui, "Cancel").clicked();
                        }
                    });
                })
            });
        anim::move_layer(
            ctx,
            modal.response.layer_id,
            modal.response.rect.center(),
            motion,
            anim::rise::SETTLE,
            0.98,
        );
        let changed = !(pc.old.0.is_empty() && pc.new.0.is_empty() && pc.confirm.0.is_empty());
        if !busy && self.dialog_closes("pw-change", modal.should_close(), changed) {
            cancel = true;
        }
        let Some(pc) = &mut self.settings_ui.password else {
            return;
        };
        if submit {
            pc.error = if step != PasswordStep::Set && pc.old.0.is_empty() {
                Some("Please enter the current password.".into())
            } else if step == PasswordStep::Remove {
                None
            } else {
                check_master_password(true, &pc.new.0, &pc.confirm.0)
            };
            if pc.error.is_none() {
                let old = Secret::new(std::mem::take(&mut pc.old.0));
                let new = Secret::new(std::mem::take(&mut pc.new.0));
                pc.confirm.0.zeroize();
                let kdf = self.key.kdf();
                // Not a clone: saving still has to notice a file changed by others
                let dir = store.path().parent().unwrap_or(store.path());
                let store = VaultStore::in_dir(dir);
                let (tx, rx) = mpsc::channel();
                pc.busy = Some(rx);
                let ctx2 = ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(rewrap(&store, step, old, new, kdf));
                    ctx2.request_repaint();
                });
            }
        }
        match done {
            Some(Ok(key)) => {
                let old = std::mem::replace(&mut self.key, key);
                if self.save(ctx, store) {
                    // Once more, so the `.bak` does not keep the old password
                    self.save(ctx, store);
                    if step == PasswordStep::Set {
                        keyfile::remove(store);
                    }
                    self.no_password = step == PasswordStep::Remove;
                    let text = match step {
                        PasswordStep::Change => "Master password changed.",
                        PasswordStep::Set => "Master password set.",
                        PasswordStep::Remove => "Master password removed.",
                    };
                    self.toast(ctx, text, true);
                    self.settings_ui.password = None;
                } else {
                    // Nothing on disk changed, so the old way in stays
                    self.key = old;
                    if step == PasswordStep::Remove {
                        keyfile::remove(store);
                    }
                    if let Some(pc) = &mut self.settings_ui.password {
                        pc.busy = None;
                        pc.error = Some("The vault could not be saved. Nothing changed.".into());
                    }
                }
            }
            Some(Err(e)) => {
                if let Some(pc) = &mut self.settings_ui.password {
                    pc.busy = None;
                    pc.error = Some(e);
                }
            }
            None if cancel => self.settings_ui.password = None,
            None => {}
        }
    }
}

/// Opens the vault the old way and wraps its key the new way.
fn rewrap(
    store: &VaultStore,
    step: PasswordStep,
    old: Secret,
    new: Secret,
    kdf: KdfParams,
) -> PwResult {
    let old = if step == PasswordStep::Set {
        keyfile::read(store).ok_or("The key file next to the vault can no longer be read.")?
    } else {
        old
    };
    let (key, _) = store.unlock(old.expose().as_bytes()).map_err(|e| match e {
        StoreError::Crypto(_) if step != PasswordStep::Set => {
            "The current password is wrong.".to_string()
        }
        e => e.to_string(),
    })?;
    let new = if step == PasswordStep::Remove {
        keyfile::write(store).map_err(|e| portius_ssh::io_text(&e))?
    } else {
        new
    };
    key.change_password(new.expose().as_bytes(), kdf)
        .map_err(|e| e.to_string())
}

/// What a scrollback of `lines` costs: a cell takes about 24 bytes, a wide
/// terminal has about 200 columns.
fn scrollback_hint(lines: u32) -> String {
    let mb = u64::from(lines) * 200 * 24 / 1_000_000;
    format!("More lines use more memory: up to about {mb} MB for each wide terminal.")
}

pub(super) fn fmt_thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scrollback_setting_says_what_it_costs() {
        assert!(scrollback_hint(5_000).contains("about 24 MB"));
        assert!(scrollback_hint(100_000).contains("about 480 MB"));
    }

    #[test]
    fn thousands_separator() {
        assert_eq!(fmt_thousands(1000), "1,000");
        assert_eq!(fmt_thousands(100_000), "100,000");
        assert_eq!(fmt_thousands(999), "999");
    }

    #[test]
    fn lock_labels() {
        assert_eq!(lock_label(0), "Never");
        assert_eq!(lock_label(15), "After 15 minutes");
        assert_eq!(lock_label(60), "After 1 hour");
    }

    #[test]
    fn shortcuts_have_no_dashes() {
        for (k, w) in SHORTCUTS {
            assert!(!k.contains('\u{2013}') && !w.contains('\u{2013}') && !w.contains(" - "));
        }
    }
}
