//! Compact DX log and per-frequency transmission history.
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::ops::Range;

use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Painter, Rect, Stroke, Ui};

use super::super::decode_log::{is_grid4, table_text, SlotKey};
use super::super::decode_table::{header_height, DecodeTable, MessagePart, TableAction, TableItem};
use super::super::{norm, Ft8rsApp};
use super::{DxLog, DxStatus, Row};
use crate::i18n::Locale;

fn color(dark: bool, light: u32, night: u32) -> Color32 {
    let [_, r, g, b] = if dark { night } else { light }.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

#[derive(Clone, Copy)]
struct Theme {
    dark: bool,
    ink: Color32,
    muted: Color32,
    header: Color32,
    line: Color32,
    subtle: Color32,
    side: Color32,
}

impl Theme {
    fn new(dark: bool) -> Self {
        Self {
            dark,
            ink: color(dark, 0x222932, 0xedf0f4),
            muted: color(dark, 0x56616d, 0xb4bfcd),
            header: color(dark, 0xf1f2f4, 0x2d3035),
            line: color(dark, 0xcdd2d8, 0x454951),
            subtle: color(dark, 0xe2e5e9, 0x363b43),
            side: color(dark, 0xf6f7f8, 0x24272b),
        }
    }

    fn status(self, state: Option<DxStatus>) -> Color32 {
        match state {
            Some(DxStatus::Formal) => color(self.dark, 0x097b55, 0x67dca9),
            Some(DxStatus::Weak) => color(self.dark, 0x956000, 0xffd563),
            Some(DxStatus::Trace) => color(self.dark, 0xbd5014, 0xffa375),
            None => color(self.dark, 0x87909b, 0x939ca9),
        }
    }
}

fn icon(p: &Painter, center: egui::Pos2, state: Option<DxStatus>, theme: Theme) {
    let ink = theme.status(state);
    let point = |a: f32| center + vec2(a.cos(), a.sin()) * 5.4;
    let stroke = Stroke::new(1.6, ink);
    match state {
        Some(DxStatus::Formal) => {
            p.circle_filled(center, 5.8, ink);
        }
        Some(DxStatus::Weak) => {
            let half = (0..=12)
                .map(|i| point(FRAC_PI_2 + PI * i as f32 / 12.0))
                .collect();
            p.add(egui::Shape::convex_polygon(half, ink, Stroke::NONE));
            p.circle_stroke(center, 5.4, stroke);
        }
        Some(DxStatus::Trace) => {
            p.circle_stroke(center, 5.4, stroke);
        }
        None => {
            for i in 0..8 {
                let a = i as f32 * TAU / 8.0;
                p.line_segment([point(a), point(a + 0.45)], stroke);
            }
        }
    }
}

pub(in crate::app) fn paint_status(ui: &Ui, center: egui::Pos2, status: DxStatus) {
    icon(
        ui.painter(),
        center,
        Some(status),
        Theme::new(ui.visuals().dark_mode),
    );
}

fn split(area: Rect) -> (Rect, Rect) {
    let mut log = area;
    let mut side = area;
    if area.width() <= 726.0 {
        side.min.y = area.bottom() - (area.height() * 0.48).min(299.0);
        log.max.y = side.top();
    } else {
        side.min.x = area.right() - if area.width() <= 840.0 { 218.0 } else { 232.0 };
        log.max.x = side.left();
    }
    (log, side)
}

fn child(parent: &mut Ui, id: impl egui::AsIdSalt, rect: Rect) -> Ui {
    let mut ui = parent.new_child(egui::UiBuilder::new().id_salt(id).max_rect(rect));
    ui.shrink_clip_rect(rect);
    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
    ui
}

impl Ft8rsApp {
    pub(in crate::app) fn dx_view(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        let (left, right) = split(area);
        let theme = Theme::new(ui.visuals().dark_mode);
        let target = norm(&self.preferences.hiscall).unwrap_or_default();
        let mycall = norm(&self.preferences.mycall).unwrap_or_default();
        let running = self.is_monitoring();
        // Editing the bottom bar does not change the active reception target
        // until the user commits the field and accepts a target change.
        let mut preview = DxLog {
            target,
            operator: mycall,
            grid: norm(&self.preferences.hisgrid),
            ..DxLog::default()
        };
        let log = self
            .dx
            .as_mut()
            .filter(|log| {
                running || (log.target == preview.target && log.operator == preview.operator)
            })
            .unwrap_or(&mut preview);
        let mut left_ui = child(ui, ("dx-log", &log.target), left);
        let action = log.paint_log(&mut left_ui, self.locale);
        log.paint_side(&mut child(ui, "dx-rounds", right), theme, self.locale);
        if let Some((freq, grid)) = action {
            self.preferences.hiscall.clone_from(&log.target);
            if let Some(grid) = grid {
                self.preferences.hisgrid = grid;
            }
            self.preferences.nfqso = format!("{freq:.0}");
            self.apply_if_changed();
        }
    }
}

fn header(p: &Painter, area: Rect, theme: Theme) -> Rect {
    let rect = Rect::from_min_size(area.min, vec2(area.width(), header_height(p.ctx())));
    p.rect_filled(rect, 0.0, theme.header);
    p.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme.line),
    );
    rect
}

fn utc(slot: i64, colon: bool) -> String {
    let sec = (slot * 15).rem_euclid(86_400);
    let sep = if colon { ":" } else { "" };
    format!(
        "{:02}{sep}{:02}{sep}{:02}",
        sec / 3600,
        sec / 60 % 60,
        sec % 60
    )
}

impl DxLog {
    fn paint_side(&self, ui: &mut Ui, theme: Theme, locale: Locale) {
        let area = ui.max_rect();
        let p = ui.painter();
        p.rect_filled(area, 0.0, theme.side);
        let title = header(p, area, theme);
        p.text(
            pos2(area.left() + 14.0, title.center().y),
            Align2::LEFT_CENTER,
            locale.text("DX information"),
            FontId::monospace(14.0),
            theme.ink,
        );
        p.vline(
            area.left() + 0.5,
            area.y_range(),
            Stroke::new(1.0, theme.line),
        );
        let mut contents = area;
        contents.min.y = title.bottom().min(area.bottom());
        let mut body = child(ui, "dx-round-body", contents);
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(&mut body, |ui| {
                let (rect, _) = ui.allocate_exact_size(
                    vec2(
                        ui.available_width(),
                        101.0 + self.tracks.len() as f32 * 34.0,
                    ),
                    egui::Sense::hover(),
                );
                let p = ui.painter();
                let left = rect.left() + 14.0;
                let right = rect.right() - 14.0;
                let identity = rect.top() + 23.0;
                let grid = p.text(
                    pos2(right, identity),
                    Align2::RIGHT_CENTER,
                    self.grid.as_deref().unwrap_or("—"),
                    FontId::monospace(14.0),
                    theme.ink,
                );
                let label = p.text(
                    pos2(grid.left() - 6.0, identity),
                    Align2::RIGHT_CENTER,
                    locale.text("Grid"),
                    FontId::monospace(12.0),
                    theme.muted,
                );
                let target = if self.target.is_empty() {
                    "—"
                } else {
                    &self.target
                };
                let size = ((label.left() - left - 6.0) / (target.chars().count() as f32 * 0.64))
                    .clamp(11.0, 21.0);
                p.text(
                    pos2(left, identity),
                    Align2::LEFT_CENTER,
                    target,
                    FontId::monospace(size),
                    theme.ink,
                );
                let last = rect.top() + 51.0;
                p.text(
                    pos2(left, last),
                    Align2::LEFT_CENTER,
                    locale.text("Last decode"),
                    FontId::monospace(12.0),
                    theme.muted,
                );
                let when = self
                    .last_decode
                    .map_or_else(|| "—".to_owned(), |slot| format!("{} UTC", utc(slot, true)));
                p.text(
                    pos2(right, last),
                    Align2::RIGHT_CENTER,
                    when,
                    FontId::monospace(13.0),
                    theme.ink,
                );

                let top = rect.top() + 71.0;
                let width = (right - left) / 4.15;
                let x = |i: usize| left + (1.65 + i as f32) * width;
                let rule = |y, color| p.hline(left..=right, y, Stroke::new(1.0, color));
                p.rect_filled(
                    Rect::from_min_max(
                        pos2(right - width, top),
                        rect.right_bottom() - vec2(14.0, 0.0),
                    ),
                    0.0,
                    theme.ink.gamma_multiply(0.035),
                );
                rule(top, theme.line);
                let mono = FontId::monospace(13.0);
                p.text(
                    pos2(left, top + 15.0),
                    Align2::LEFT_CENTER,
                    "Hz",
                    mono.clone(),
                    theme.muted,
                );
                for (i, text) in ["T-2", "T-1", "T"].into_iter().enumerate() {
                    p.text(
                        pos2(x(i), top + 15.0),
                        Align2::CENTER_CENTER,
                        text,
                        mono.clone(),
                        if i == 2 { theme.ink } else { theme.muted },
                    );
                }
                rule(top + 30.0, theme.line);
                for (index, track) in self.tracks.iter().enumerate() {
                    let y = top + 47.0 + index as f32 * 34.0;
                    p.text(
                        pos2(left, y),
                        Align2::LEFT_CENTER,
                        format!("{:.0}", track.freq),
                        mono.clone(),
                        if track.rounds[2].is_some() {
                            theme.ink
                        } else {
                            theme.muted
                        },
                    );
                    for (i, state) in track.rounds.iter().enumerate() {
                        icon(p, pos2(x(i), y), *state, theme);
                    }
                    rule(y + 17.0, theme.subtle);
                }
            });
    }
}

// Only the visible lines are painted. Keep word boundaries when a long
// compound message or a narrow window requires a continuation line.
struct Line {
    row: usize,
    // A missing part is the shared UTC slot separator.
    part: Option<MessagePart>,
}

#[derive(Default)]
pub(super) struct Layout {
    columns: usize,
    stacked: bool,
    indexed: usize,
    lines: Vec<Line>,
}

impl Layout {
    pub(super) fn invalidate(&mut self, first: usize) {
        self.indexed = self.indexed.min(first);
        self.lines
            .truncate(self.lines.partition_point(|line| line.row < first));
    }

    fn sync(&mut self, rows: &std::collections::VecDeque<Row>, columns: usize, stacked: bool) {
        if self.columns != columns || self.stacked != stacked {
            self.invalidate(0);
            self.columns = columns;
            self.stacked = stacked;
        }
        for (row, r) in rows.iter().enumerate().skip(self.indexed) {
            if row == 0 || rows[row - 1].slot != r.slot {
                self.lines.push(Line { row, part: None });
            }
            let mut first = true;
            let mut add = |words: Range<usize>| {
                self.lines.push(Line {
                    row,
                    part: Some(MessagePart {
                        words,
                        first,
                        stacked,
                    }),
                });
                first = false;
            };
            if stacked {
                add(0..0);
            }
            let mut start = 0;
            let mut end = 0;
            let mut used = 0;
            let mut words = r.words().enumerate().peekable();
            while let Some((i, (word, _))) = words.next() {
                let len = word.chars().count();
                // Keep the small provenance suffix beside the final field.
                let suffix = match words.peek() {
                    Some((_, (tag, true))) => tag.len() + 1,
                    _ => 0,
                };
                if used > 0 && used + len + suffix > columns {
                    add(start..i);
                    start = i;
                    used = 0;
                }
                used += len + 1;
                end = i + 1;
            }
            add(start..end);
        }
        self.indexed = rows.len();
    }
}

impl Row {
    fn words(&self) -> impl Iterator<Item = (&str, bool)> {
        let trace = self.status == DxStatus::Trace;
        let body = if trace { "—" } else { self.body.as_str() };
        body.split_whitespace()
            .map(|s| (s, false))
            .chain((!trace && !self.source.is_empty()).then_some((self.source, true)))
    }

    fn table_text(&self) -> String {
        let time = utc(self.slot, false);
        if self.status == DxStatus::Trace {
            return table_text(&time, "—", "—", "—", "—");
        }
        let snr = self.snr.map_or_else(|| "—".into(), |s| format!("{s:.0}"));
        let gap = if self.source.is_empty() { "" } else { " " };
        table_text(
            &time,
            snr,
            format!("{:.1}", self.dt),
            self.freq.round() as i64,
            format_args!("{}{gap}{}", self.body, self.source),
        )
    }
}

impl DxLog {
    fn paint_log(&mut self, ui: &mut Ui, locale: Locale) -> Option<(f64, Option<String>)> {
        // All rows already belong to the target. Only our call needs emphasis.
        let table = DecodeTable::begin(ui, locale, Some(&self.operator), None, true);
        let (columns, stacked) = table.message_columns(ui);
        self.layout.sync(&self.rows, columns, stacked);
        let action = table.rows(ui, self.layout.lines.len(), |i| {
            let line = &self.layout.lines[i];
            let row = &self.rows[line.row];
            let Some(part) = &line.part else {
                return TableItem::Separator(SlotKey::utc(row.slot as u64), row.slot_band);
            };
            TableItem::Decode {
                text: row.table_text().into(),
                source: None,
                status: part.first.then_some(row.status),
                part: Some(part),
            }
        });
        match action? {
            TableAction::Clear => {
                self.clear();
                None
            }
            TableAction::DoubleClick(index) => {
                let row = &self.rows[self.layout.lines[index].row];
                if row.status != DxStatus::Formal {
                    return None;
                }
                let grid = row
                    .body
                    .split_whitespace()
                    .next_back()
                    .filter(|s| *s != "RR73" && is_grid4(s))
                    .map(str::to_owned);
                Some((row.freq, grid))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DxStatus::{Formal, Trace};

    fn sample(status: DxStatus) -> Row {
        Row {
            slot: 1,
            slot_band: Some("20m"),
            id: 1,
            status,
            freq: 444.0,
            dt: 0.2,
            snr: Some(-20.0),
            body: "K8VAR RR73; W9XYZ <EA8/DL1ABC> +04".into(),
            source: "exp",
        }
    }

    #[test]
    fn traces_never_leak_coordinates_or_provenance() {
        assert_eq!(sample(Formal).words().last(), Some(("exp", true)));
        let trace = sample(Trace);
        assert_eq!(trace.table_text(), "000015   —     —     —  —");
        assert_eq!(trace.words().collect::<Vec<_>>(), vec![("—", false)]);
    }

    #[test]
    fn confidence_is_icon_only_and_only_our_call_is_highlighted() {
        let mut log = DxLog {
            target: "3B8FF".into(),
            operator: "K8VAR".into(),
            ..DxLog::default()
        };
        for status in [Formal, DxStatus::Weak, Trace] {
            let mut row = sample(status);
            row.body = "K8VAR 3B8FF -09".into();
            if status == Formal {
                row.source = "NN";
            } else {
                row.snr = None;
            }
            log.rows.push_back(row);
        }
        let ctx = egui::Context::default();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            log.paint_log(ui, Locale::Chinese);
        });
        let mut labels = Vec::new();
        let mut icons = Vec::new();
        let mut fills = Vec::new();
        let red = Color32::from_rgb(0xe0, 0x22, 0x22);
        for shape in &output.shapes {
            match &shape.shape {
                egui::Shape::Text(t) => labels.push(t.galley.job.text.as_str()),
                egui::Shape::Circle(c) => icons.push(c),
                egui::Shape::Rect(r) if r.fill == red || r.fill == Color32::YELLOW => {
                    fills.push(r.fill);
                }
                _ => {}
            }
        }
        assert_eq!(
            labels,
            [
                "UTC     dB    DT  Freq  Message",
                "可信度",
                "------ 1970-01-01 - 00:00:15 UTC - 20m - FT8 ------",
                "000015 -20   0.2   444  K8VAR 3B8FF -09 NN",
                "000015   —   0.2   444  K8VAR 3B8FF -09 exp",
                "000015   —     —     —  —",
            ]
        );
        assert_eq!(fills, [Color32::YELLOW, Color32::YELLOW]);
        assert_eq!(icons.len(), 3);
        assert!(icons.iter().all(|c| c.center.x == icons[0].center.x));
        assert_ne!(icons[0].fill, Color32::TRANSPARENT);
        assert_eq!(icons[1].fill, Color32::TRANSPARENT);
        assert_eq!(icons[2].fill, Color32::TRANSPARENT);
        assert_ne!(icons[1].stroke.color, icons[2].stroke.color);
    }

    #[test]
    fn long_messages_wrap_without_losing_the_source_and_reflow_on_upgrade() {
        let mut log = DxLog::default();
        log.rows.push_back(sample(Trace));
        log.layout.sync(&log.rows, 21, false);
        assert_eq!(log.layout.lines.len(), 2);
        log.rows[0] = sample(Formal);
        log.layout.invalidate(0);
        log.layout.sync(&log.rows, 21, false);
        assert!(log.layout.lines.len() > 2);
        let all: Vec<_> = log
            .layout
            .lines
            .iter()
            .filter_map(|l| l.part.as_ref())
            .flat_map(|p| p.words.clone())
            .collect();
        assert_eq!(all, (0..log.rows[0].words().count()).collect::<Vec<_>>());
        log.layout.sync(&log.rows, 80, false);
        assert_eq!(log.layout.lines.len(), 2);
        log.layout.sync(&log.rows, 80, true);
        assert!(log.layout.lines[1].part.as_ref().unwrap().words.is_empty());
        assert!(!log.layout.lines[2].part.as_ref().unwrap().first);
    }

    #[test]
    fn stacked_and_side_by_side_panels_paint_inside_the_window() {
        for width in [400.0, 480.0, 726.0, 727.0, 820.0, 1024.0] {
            let ctx = egui::Context::default();
            let mut log = DxLog {
                target: "EA8/DL1ABC".into(),
                operator: "W9XYZ".into(),
                ..DxLog::default()
            };
            log.observe(1, None, Some(sample(Formal)));
            let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 394.0));
            let (left, right) = split(area);
            if width <= 726.0 {
                assert_eq!(left.bottom(), right.top());
                assert_eq!(left.width(), width);
            } else {
                assert_eq!(left.right(), right.left());
                assert!(left.width() > 500.0);
            }
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(area),
                    ..Default::default()
                },
                |ui| {
                    let theme = Theme::new(width < 800.0);
                    let mut left_ui = child(ui, "left", left);
                    log.paint_log(&mut left_ui, Locale::English);
                    log.paint_side(&mut child(ui, "right", right), theme, Locale::English);
                },
            );
            let text = |word: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) if t.galley.job.text == word => {
                            Some(Rect::from_min_size(t.pos, t.galley.size()))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {word} at width {width}"))
            };
            if width > 726.0 {
                assert!(
                    (text("DX information").center().y - text("Confidence").center().y).abs() < 1.0
                );
            }
            let column = text("Confidence");
            let markers = output
                .shapes
                .iter()
                .filter(|shape| match &shape.shape {
                    egui::Shape::Circle(c) => {
                        (c.center.x - column.center().x).abs() < 1.0 && left.contains(c.center)
                    }
                    _ => false,
                })
                .count();
            assert_eq!(markers, 1, "one marker per message, including wrapped rows");
            assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Text(t) if matches!(t.galley.job.text.as_str(), "Decoded" | "Weak" | "Trace" | "Status")
            )));
            let message = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.job.text.ends_with("+04 exp") => Some(t),
                    _ => None,
                })
                .expect("the provenance tag stays beside the report");
            assert!(message.pos.x + message.galley.size().x < column.left());
            assert!(right.contains(text("T-2").center()));
            assert!(text("T-2").right() < text("T-1").left());
            assert!(text("T-1").right() < text("T").left());
        }
    }
}
