//! Host key prompts for all connections (terminal, SFTP, forwards).
//!
//! Every hop of a connection (jump hosts too) asks on its own. Prompts
//! wait in a queue, the dialog always shows the first one.

use super::*;

/// Who asked, so the answer and the focus land in the right place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PromptSource {
    /// Pane of a terminal tab (pane id)
    Pane(u64),
    Forward(Id),
    Sftp,
}

pub(super) struct HostKeyPrompt {
    pub source: PromptSource,
    pub host: String,
    pub port: u16,
    pub info: HostKeyInfo,
    pub changed_from: Option<String>,
    pub reply: Option<oneshot::Sender<bool>>,
}

impl Workspace {
    /// Checks a presented host key against the known hosts. Known: yes right
    /// away. Changed: no right away, plus a warning. Unknown: prompt is queued.
    /// Returns `false` if the connection is aborted.
    pub(super) fn handle_host_key(
        &mut self,
        source: PromptSource,
        host: String,
        port: u16,
        info: HostKeyInfo,
        reply: oneshot::Sender<bool>,
    ) -> bool {
        match self
            .data
            .known_hosts
            .check(&host, port, &info.algorithm, &info.key_base64)
        {
            HostKeyStatus::Trusted => {
                let _ = reply.send(true);
                true
            }
            HostKeyStatus::Unknown => {
                self.queue_prompt(HostKeyPrompt {
                    source,
                    host,
                    port,
                    info,
                    changed_from: None,
                    reply: Some(reply),
                });
                true
            }
            HostKeyStatus::Changed { previous } => {
                let _ = reply.send(false);
                let old = fingerprint_of_known(&previous.algorithm, &previous.key_base64)
                    .unwrap_or_else(|| previous.algorithm.clone());
                self.queue_prompt(HostKeyPrompt {
                    source,
                    host,
                    port,
                    info,
                    changed_from: Some(old),
                    reply: None,
                });
                false
            }
        }
    }

    pub(super) fn queue_prompt(&mut self, p: HostKeyPrompt) {
        if self.prompt.is_none() {
            self.focus_prompt_source(&p.source);
            self.prompt = Some(p);
        } else {
            self.prompt_queue.push(p);
        }
    }

    /// Shows the place that asked (tab, SFTP or port forwarding).
    fn focus_prompt_source(&mut self, source: &PromptSource) {
        match source {
            PromptSource::Pane(pane) => {
                if let Some(t) = self
                    .tabs
                    .iter()
                    .find(|t| t.panes.iter().any(|p| p.id == *pane))
                {
                    self.active = Active::Tab(t.id);
                }
            }
            PromptSource::Sftp => self.active = Active::Sftp,
            PromptSource::Forward(_) => {
                self.active = Active::Vault;
                self.section = Section::PortForwarding;
            }
        }
    }

    /// Drops prompts from a source that is gone (tab closed).
    pub(super) fn drop_prompts(&mut self, keep: impl Fn(&PromptSource) -> bool) {
        if self.prompt.as_ref().is_some_and(|p| !keep(&p.source)) {
            self.prompt = None;
        }
        self.prompt_queue.retain(|p| keep(&p.source));
        self.next_prompt();
    }

    fn next_prompt(&mut self) {
        if self.prompt.is_none() && !self.prompt_queue.is_empty() {
            let p = self.prompt_queue.remove(0);
            // Confirmed in the meantime (second prompt for the same server)? Then yes right away.
            if p.changed_from.is_none()
                && self.data.known_hosts.check(
                    &p.host,
                    p.port,
                    &p.info.algorithm,
                    &p.info.key_base64,
                ) == HostKeyStatus::Trusted
            {
                if let Some(r) = p.reply {
                    let _ = r.send(true);
                }
                self.next_prompt();
                return;
            }
            self.focus_prompt_source(&p.source);
            self.prompt = Some(p);
        }
    }

    pub(super) fn host_key_dialog(&mut self, ctx: &egui::Context, store: &VaultStore) {
        let (motion, since) = if self.prompt.is_some() {
            let now = ctx.input(|i| i.time);
            let since = self.clock.since("hostkey", now);
            (anim::enter(ctx, since, anim::dur::D3), since)
        } else {
            (1.0, 0.0)
        };
        let Some(p) = &mut self.prompt else { return };
        let mut accept = false;
        let mut cancel = false;
        let changed = p.changed_from.is_some();
        let title = if changed {
            "Host key changed"
        } else {
            "Unknown server"
        };
        let modal = egui::Modal::new(egui::Id::unique("hostkey"))
            .frame(widgets::dialog_frame())
            .show(ctx, |ui| {
                ui.multiply_opacity(motion);
                widgets::dialog_body(ui, 520.0, |ui| {
                    if changed {
                        widgets::dialog_header(ui, Icon::Warning, theme::danger_bg(), title);
                    } else {
                        widgets::dialog_header(ui, Icon::Fingerprint, theme::icon_tile(), title);
                    }

                    if let Some(old) = &p.changed_from {
                        ui.label(format!(
                            "The key of {}:{} is different from last time. \
                         This can be a reinstall, but also an attack \
                         (man in the middle). The connection was aborted.",
                            p.host, p.port
                        ));
                        ui.add_space(12.0);
                        fingerprint_box(ui, "Before", old, theme::text());
                        ui.add_space(8.0);
                        let now = format!("{}  {}", p.info.algorithm, p.info.fingerprint);
                        fingerprint_box(ui, "Now", &now, theme::danger());
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(
                                "If the change is intended: remove the entry under \
                             Vault › Known hosts and connect again.",
                            )
                            .size(12.5)
                            .color(theme::muted()),
                        );
                        widgets::dialog_buttons(ui, |ui| {
                            if widgets::primary_button(ui, "Got it").clicked() {
                                cancel = true;
                            }
                        });
                    } else {
                        let via = match &p.source {
                            PromptSource::Forward(_) => " (for a forward)",
                            PromptSource::Sftp => " (for SFTP)",
                            PromptSource::Pane(_) => "",
                        };
                        ui.label(format!(
                            "You are connecting to {}:{}{via} for the first time. Compare the \
                         fingerprint with the one your server admin gives you.",
                            p.host, p.port
                        ));
                        ui.add_space(12.0);
                        fingerprint_box(ui, &p.info.algorithm, &p.info.fingerprint, theme::text());
                        widgets::dialog_buttons(ui, |ui| {
                            if widgets::primary_button(ui, "Trust and connect").clicked() {
                                accept = true;
                            }
                            if widgets::secondary_button(ui, "Cancel").clicked() {
                                cancel = true;
                            }
                        });
                    }
                })
            });
        // The dialog rises in, a brass light runs around the edge exactly once,
        // then everything stays calm.
        let rect = modal.response.rect;
        anim::move_layer(
            ctx,
            modal.response.layer_id,
            rect.center(),
            motion,
            anim::rise::SMALL,
            0.98,
        );
        let run = anim::progress(since, ctx.input(|i| i.time), anim::dur::D5);
        if run < 1.0 {
            anim::keep_running(ctx, run);
            let painter = ctx.layer_painter(modal.response.layer_id);
            widgets::light_run(&painter, rect, 14.0, anim::ease_in_out(run), theme::brass());
        }
        if accept {
            let (host, port, info) = (p.host.clone(), p.port, p.info.clone());
            let reply = p.reply.take();
            self.data.known_hosts.trust_new(
                &host,
                port,
                &info.algorithm,
                &info.key_base64,
                now_unix(),
            );
            let saved = self.save(ctx, store);
            if let Some(r) = reply {
                let _ = r.send(saved);
            }
            self.prompt = None;
            self.next_prompt();
        } else if cancel {
            if let Some(r) = p.reply.take() {
                let _ = r.send(false);
            }
            self.prompt = None;
            self.next_prompt();
        }
    }
}

/// Fingerprint in a dark box with a small caption above it.
pub(super) fn fingerprint_box(ui: &mut egui::Ui, label: &str, value: &str, color: Color32) {
    ui.label(RichText::new(label).size(12.0).color(theme::muted()));
    egui::Frame::new()
        .fill(theme::field())
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .corner_radius(theme::RADIUS)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(RichText::new(value).monospace().size(13.0).color(color)).wrap(),
            );
        });
}
