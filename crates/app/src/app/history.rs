//! History: every connection with time, duration and result.

use super::*;
use portius_core::model::{HistoryEntry, HistoryOutcome};

/// "just now", "5 min ago", "3 h ago", "2 days ago", otherwise the date.
/// A time in the future (imported data, a clock that was wrong) shows its date.
pub(super) fn when(started: u64, now: u64) -> String {
    if started > now + 60 {
        return date(started);
    }
    let ago = now.saturating_sub(started);
    match ago {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", ago / 60),
        3600..=86_399 => format!("{} h ago", ago / 3600),
        86_400..=172_799 => "yesterday".into(),
        172_800..=604_799 => format!("{} days ago", ago / 86_400),
        _ => date(started),
    }
}

/// Sort key for "most recent first": a time in the future counts as now and
/// never comes before a real entry from now.
pub(super) fn recent_key(t: u64, now: u64) -> (u64, bool) {
    (t.min(now), t <= now)
}

/// Date (UTC) as "Dec 21, 2026".
pub(super) fn date(unix: u64) -> String {
    // Days since 1970 to a calendar date (Howard Hinnant's algorithm)
    let z = (unix / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!("{} {d}, {y}", MONTHS[(m - 1) as usize])
}

/// Duration as "45 s", "12 min", "2 h 5 min".
pub(super) fn duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs / 60),
        _ => format!("{} h {} min", secs / 3600, (secs % 3600) / 60),
    }
}

impl Workspace {
    pub(super) fn history_view(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
    ) {
        if !self.data.settings.keep_history {
            ui.label(RichText::new("History is turned off in Settings.").color(theme::muted()));
            ui.add_space(12.0);
        }
        if self.data.history.is_empty() {
            widgets::Empty {
                ghost: Some("History"),
                icon: Icon::History,
                title: "No connections yet",
                title_soft: None,
                text: "Every connection shows up here with its time, duration and result.",
                actions: &[],
            }
            .show(ui);
            return;
        }
        let now = now_unix();
        let entries: Vec<HistoryEntry> = self.data.history.clone();
        let mut reconnect: Option<Id> = None;
        let mut remove: Option<Id> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for e in &entries {
                    egui::Frame::new()
                        .fill(theme::card())
                        .corner_radius(theme::CARD_RADIUS)
                        .inner_margin(10)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let (ir, _) =
                                    ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                                let tile = match e.outcome {
                                    HistoryOutcome::Failed => theme::danger_bg(),
                                    HistoryOutcome::Ok => theme::icon_tile(),
                                };
                                ui.painter().rect_filled(ir, 9.0, tile);
                                let icon = match e.kind.as_str() {
                                    "local" => Icon::Terminal,
                                    "sftp" => Icon::Folder,
                                    _ => Icon::Server,
                                };
                                icons::paint(
                                    ui.painter(),
                                    icons::square(ir.center(), 18.0),
                                    icon,
                                    theme::ink_on(tile),
                                    tile,
                                );
                                let text = |ui: &mut egui::Ui| {
                                    widgets::line(
                                        ui,
                                        RichText::new(&e.label).font(bold_font(14.0)),
                                    );
                                    let target = match e.kind.as_str() {
                                        "local" => "Local terminal".to_string(),
                                        _ if e.username.is_empty() => {
                                            format!("{}:{}", e.address, e.port)
                                        }
                                        _ => format!("{}@{}:{}", e.username, e.address, e.port),
                                    };
                                    let mut line = format!(
                                        "{}, {target}, {}",
                                        e.kind.to_uppercase(),
                                        when(e.started_unix, now)
                                    );
                                    if let Some(end) = e.ended_unix {
                                        line.push_str(&format!(
                                            ", {}",
                                            duration(end.saturating_sub(e.started_unix))
                                        ));
                                    } else {
                                        line.push_str(", running");
                                    }
                                    widgets::line(
                                        ui,
                                        RichText::new(line).size(12.5).color(theme::muted()),
                                    );
                                    if let Some(err) = &e.error {
                                        widgets::line(
                                            ui,
                                            RichText::new(err).size(12.5).color(theme::danger()),
                                        );
                                    }
                                };
                                widgets::row_end(ui, text, |ui| {
                                    if widgets::icon_button(
                                        ui,
                                        Icon::Trash,
                                        14.0,
                                        &format!("Remove entry: {}", e.label),
                                    )
                                    .clicked()
                                    {
                                        remove = Some(e.id.clone());
                                    }
                                    if let Some(h) =
                                        e.host.as_ref().filter(|h| self.data.host(h).is_some())
                                        && widgets::secondary_button(ui, "Reconnect")
                                            .on_hover_text(format!("Connect to {}", e.label))
                                            .clicked()
                                    {
                                        reconnect = Some(h.clone());
                                    }
                                });
                            });
                        });
                    ui.add_space(5.0);
                }
            });
        if let Some(h) = reconnect {
            self.open_session(ctx, rt, &h);
        }
        if let Some(id) = remove {
            self.data.history.retain(|e| e.id != id);
            self.needs_save = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times() {
        let now = 1_000_000_000;
        assert_eq!(when(now, now), "just now");
        assert_eq!(when(now - 300, now), "5 min ago");
        assert_eq!(when(now - 3 * 3600, now), "3 h ago");
        assert_eq!(when(now - 90_000, now), "yesterday");
        assert_eq!(when(now - 3 * 86_400, now), "3 days ago");
        assert_eq!(when(now + 50, now), "just now", "clock skew: no nonsense");
        assert_eq!(
            when(1_797_811_200, 1_797_811_200 - 86_400 * 30),
            "Dec 21, 2026"
        );
    }

    #[test]
    fn future_times_never_sort_above_now() {
        let now = 1_000_000;
        let mut times = vec![now - 10, now + 999_999, now, now - 5000];
        times.sort_by_key(|t| std::cmp::Reverse(recent_key(*t, now)));
        assert_eq!(times, [now, now + 999_999, now - 10, now - 5000]);
    }

    #[test]
    fn dates_are_correct() {
        assert_eq!(date(0), "Jan 1, 1970");
        assert_eq!(date(951_782_400), "Feb 29, 2000");
        // Dec 21, 2026 00:00 UTC
        assert_eq!(date(1_797_811_200), "Dec 21, 2026");
    }

    #[test]
    fn durations() {
        assert_eq!(duration(42), "42 s");
        assert_eq!(duration(125), "2 min");
        assert_eq!(duration(7500), "2 h 5 min");
    }
}
