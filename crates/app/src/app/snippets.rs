//! Snippets: saved commands, pasted or run in the terminal.

use super::drafts::Side;
use super::editor::{panel_body, panel_footer, panel_head};
use super::*;
use portius_core::model::Snippet;

/// Largest snippet in characters.
pub(super) const MAX_SCRIPT: usize = 64 * 1024;

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct SnippetPanel {
    pub id: Option<Id>,
    /// Id of a new snippet, fixed once, so saving twice never makes two
    pub new_id: Id,
    pub label: String,
    pub script: String,
    /// Package (folder), empty = none
    pub package: String,
    /// Hosts the snippet should run on (saved with the snippet)
    pub targets: Vec<Id>,
    #[serde(skip)]
    pub error: Option<String>,
}

pub(super) fn build_snippet(sp: &SnippetPanel) -> Result<Snippet, String> {
    let label = validate::label(&sp.label).map_err(|e| e.to_string())?;
    if sp.script.trim().is_empty() {
        return Err("The snippet needs at least one command.".into());
    }
    if sp.script.chars().count() > MAX_SCRIPT {
        return Err(format!(
            "The snippet is too long (at most {MAX_SCRIPT} characters)."
        ));
    }
    // Escape sequences could control the terminal instead of sending text
    if sp.script.contains('\x1b') {
        return Err("The snippet contains a control character (ESC).".into());
    }
    let package = sp.package.trim();
    let package = if package.is_empty() {
        String::new()
    } else {
        validate::label(package).map_err(|e| format!("Package: {e}"))?
    };
    Ok(Snippet {
        id: sp.id.clone().unwrap_or_else(|| sp.new_id.clone()),
        label,
        script: sp.script.clone(),
        package,
        targets: sp.targets.clone(),
    })
}

impl Workspace {
    pub(super) fn open_snippet_editor(&mut self, id: Option<&Id>) {
        let sp = match id.and_then(|i| self.data.snippet(i)) {
            Some(s) => SnippetPanel {
                id: Some(s.id.clone()),
                label: s.label.clone(),
                script: s.script.clone(),
                package: s.package.clone(),
                targets: s.targets.clone(),
                ..Default::default()
            },
            None => SnippetPanel::default(),
        };
        self.switch_side(Some(Side::Panel(Panel::Snippet(sp))), None);
    }

    pub(super) fn snippets_view(&mut self, _ctx: &egui::Context, ui: &mut egui::Ui) {
        if self.data.snippets.is_empty() {
            if (widgets::Empty {
                ghost: Some("Snippets"),
                icon: Icon::Snippets,
                title: "No snippets yet",
                title_soft: None,
                text: "Save commands you use often and run them in the terminal with one click.",
                actions: &["New snippet"],
            })
            .show(ui)
            .is_some()
            {
                self.open_snippet_editor(None);
            }
            return;
        }
        let snippets = self.data.snippets.clone();
        let selected = match &self.panel {
            Some(Panel::Snippet(s)) => s.id.clone(),
            _ => None,
        };
        let active_tab = match self.active {
            Active::Tab(t) => Some(t),
            _ => self.tabs.last().map(|t| t.id),
        };
        let mut run: Option<(u64, String)> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail = (ui.available_width() - 1.0).floor();
                let card_w = widgets::grid_columns(avail, widgets::CARD_MIN_W, widgets::CARD_GAP)
                    .1
                    .floor();
                // Packages work like folders: first the ones without a package, then packages by name
                let mut packages: Vec<String> =
                    snippets.iter().map(|s| s.package.clone()).collect();
                packages.sort_by_key(|p| (!p.is_empty(), p.to_lowercase()));
                packages.dedup();
                for package in &packages {
                    let in_package: Vec<&Snippet> =
                        snippets.iter().filter(|s| &s.package == package).collect();
                    let title = if package.is_empty() {
                        "Snippets"
                    } else {
                        package.as_str()
                    };
                    widgets::section_title(ui, title, Some(in_package.len()));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(widgets::CARD_GAP, widgets::CARD_GAP);
                        for s in in_package {
                            let first = s.script.lines().next().unwrap_or_default();
                            let first = widgets::cap(first, widgets::MAX_TITLE).to_string();
                            let resp = Card {
                                icon: Icon::Snippets,
                                icon_bg: theme::icon_tile(),
                                title: &s.label,
                                subtitle: &first,
                                selected: selected.as_ref() == Some(&s.id),
                                width: card_w,
                                appear: 1.0,
                                status: None,
                                action: None,
                            }
                            .show(ui);
                            if resp.clicked() {
                                self.open_snippet_editor(Some(&s.id));
                            }
                            resp.context_menu(|ui| {
                                if let Some(t) = active_tab
                                    && widgets::menu_item(
                                        ui,
                                        Some(Icon::Play),
                                        "Run in terminal",
                                        false,
                                    )
                                    .clicked()
                                {
                                    run = Some((t, s.script.clone()));
                                    ui.close();
                                }
                                if widgets::menu_item(ui, Some(Icon::Edit), "Edit", false).clicked()
                                {
                                    self.open_snippet_editor(Some(&s.id));
                                    ui.close();
                                }
                                ui.separator();
                                if widgets::menu_item(ui, Some(Icon::Trash), "Delete", true)
                                    .clicked()
                                {
                                    self.confirm_delete = Some(DeleteTarget::Snippet(s.id.clone()));
                                    ui.close();
                                }
                            });
                        }
                    });
                    ui.add_space(18.0);
                }
            });
        if let Some((tab, script)) = run {
            self.active = Active::Tab(tab);
            self.send_snippet(tab, &script, true);
        }
    }

    pub(super) fn snippet_panel_ui(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        store: &VaultStore,
        esc: bool,
    ) {
        let hosts: Vec<(Id, String)> = self
            .data
            .hosts
            .iter()
            .filter(|h| h.protocol == portius_core::model::Protocol::Ssh)
            .map(|h| (h.id.clone(), format!("{} ({})", h.label, h.address)))
            .collect();
        let mut packages: Vec<String> = self
            .data
            .snippets
            .iter()
            .map(|s| s.package.clone())
            .filter(|p| !p.is_empty())
            .collect();
        packages.sort_by_key(|p| p.to_lowercase());
        packages.dedup();
        let Some(Panel::Snippet(sp)) = &mut self.panel else {
            return;
        };
        let title = if sp.id.is_some() {
            "Edit snippet"
        } else {
            "New snippet"
        };
        let mut close = esc | panel_head(ui, title);
        let mut run_now = false;
        panel_body(ui, |ui| {
            editor_heading(ui, "GENERAL");
            widgets::field(ui, "Name", &mut sp.label, "e.g. Check disk space");
            widgets::field(ui, "Package", &mut sp.package, "e.g. Deployment (optional)");
            if !packages.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for p in &packages {
                        if widgets::chip(ui, p, sp.package.trim() == p).clicked() {
                            sp.package = p.clone();
                        }
                    }
                });
            }
            widgets::field_label(ui, "Commands");
            ui.add(
                egui::TextEdit::multiline(&mut sp.script)
                    .hint_text("df -h\nfree -m")
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(8)
                    .desired_width(f32::INFINITY),
            );
            ui.label(
                RichText::new(
                    "Each line is sent with Enter, as if typed. For placeholders like \
                     {{path}}, Portius asks before running.",
                )
                .size(12.5)
                .color(theme::muted()),
            );
            let vars = portius_core::model::snippet_variables(&sp.script);
            if !vars.is_empty() {
                ui.label(
                    RichText::new(format!("Placeholders: {}", vars.join(", ")))
                        .size(12.5)
                        .color(theme::accent()),
                );
            }
            ui.add_space(12.0);
            editor_heading(ui, "RUN ON HOSTS");
            ui.label(
                RichText::new("Opens the selected hosts together in one tab and runs the snippet there. The selection is saved with the snippet.")
                    .size(12.5)
                    .color(theme::muted()),
            );
            egui::ScrollArea::vertical()
                .id_salt("snippet-targets")
                .max_height(170.0)
                .show(ui, |ui| {
                    for (id, name) in &hosts {
                        let mut on = sp.targets.contains(id);
                        if widgets::checkbox(ui, &mut on, name).changed() {
                            if on {
                                sp.targets.push(id.clone());
                            } else {
                                sp.targets.retain(|x| x != id);
                            }
                        }
                    }
                });
            let n = sp.targets.len();
            if n > 0 {
                let text = if n == 1 {
                    "Run on 1 host".to_string()
                } else {
                    format!("Run on {n} hosts")
                };
                if widgets::secondary_button(ui, &text).clicked() {
                    run_now = true;
                }
            }
            if let Some(e) = &sp.error {
                ui.add_space(8.0);
                widgets::banner(ui, e, theme::danger());
            }
        });
        let save = panel_footer(ui, None, "Save").is_some();
        if run_now {
            match build_snippet(sp) {
                Ok(s) => {
                    self.pending.push(Pending::RunOnHosts {
                        hosts: s.targets.clone(),
                        command: s.script.clone(),
                    });
                    // Remember the chosen targets right away if the snippet is already saved
                    if let Some(x) = self.data.snippets.iter_mut().find(|x| x.id == s.id) {
                        x.targets = s.targets;
                        self.needs_save = true;
                    }
                }
                Err(e) => sp.error = Some(e),
            }
            return;
        }
        if save {
            close = false;
            let gone = sp
                .id
                .as_ref()
                .is_some_and(|id| self.data.snippet(id).is_none());
            match build_snippet(sp) {
                Ok(_) if gone => {
                    sp.error = Some("This snippet was deleted in the meantime.".into())
                }
                Ok(s) => {
                    match self.data.snippets.iter_mut().find(|x| x.id == s.id) {
                        Some(e) => *e = s,
                        None => self.data.snippets.push(s),
                    }
                    if self.save(ctx, store) {
                        self.panel = None;
                        self.toast(ctx, "Snippet saved.", true);
                    }
                }
                Err(e) => sp.error = Some(e),
            }
        }
        if close {
            self.switch_side(None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_needs_name_and_commands() {
        let mut sp = SnippetPanel::default();
        assert!(build_snippet(&sp).is_err());
        sp.label = "Space".into();
        sp.script = "   \n".into();
        assert!(build_snippet(&sp).is_err());
        sp.script = "df -h".into();
        let s = build_snippet(&sp).unwrap();
        assert_eq!(s.script, "df -h");
    }

    #[test]
    fn snippet_rejects_escape_and_huge_text() {
        let mut sp = SnippetPanel {
            label: "x".into(),
            script: "echo \x1b[2J".into(),
            ..Default::default()
        };
        assert!(build_snippet(&sp).unwrap_err().contains("ESC"));
        sp.script = "a".repeat(MAX_SCRIPT + 1);
        assert!(build_snippet(&sp).is_err());
    }
}
