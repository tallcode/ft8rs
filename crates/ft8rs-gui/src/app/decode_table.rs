//! Shared, virtualized decode table and message highlighting.
use std::borrow::Cow;
use std::ops::Range;

use eframe::egui::{self, Color32};
use ft8rs::stream::profile::DxStatus;

use super::decode_log::{
    call_candidate, fill_target_context, slot_label, table_text, DecodeSource, DisplayItem, SlotKey,
};
use super::widgets::cap_height_sample;
use super::{dx, norm, Ft8rsApp};
use crate::i18n::Locale;

/// Slightly larger than WSJT-X's default 10 pt (~13.33 logical pixels at
/// Windows' 96-DPI baseline), for easier reading in the receive log.
pub(super) const DECODE_FONT_SIZE: f32 = 14.0;
const DECODE_ROW_PADDING_Y: f32 = 1.0;
const TABLE_PAD: f32 = 12.0;
const MESSAGE_START: usize = 24;

/// Virtual rows borrow the ordinary log or format just the visible DX entries.
/// A wrapped entry keeps the whole message for sender/recipient identification.
pub(super) enum TableItem<'a> {
    Separator(SlotKey, Option<&'static str>),
    Decode {
        text: Cow<'a, str>,
        source: Option<DecodeSource>,
        status: Option<DxStatus>,
        part: Option<&'a MessagePart>,
    },
}

pub(super) struct MessagePart {
    pub(super) words: Range<usize>,
    pub(super) first: bool,
    pub(super) stacked: bool,
}

pub(super) enum TableAction {
    Clear,
    DoubleClick(usize),
}

pub(super) struct DecodeTable<'a> {
    own: Option<&'a str>,
    target: Option<&'a str>,
    locale: Locale,
    confidence: Option<egui::Rect>,
}

impl Ft8rsApp {
    pub(super) fn row_height(ctx: &egui::Context) -> f32 {
        ctx.fonts_mut(|f| f.row_height(&egui::FontId::monospace(DECODE_FONT_SIZE)))
            + 2.0 * DECODE_ROW_PADDING_Y
    }

    pub(super) fn decode_rows(&mut self, ui: &mut egui::Ui) {
        let own = norm(&self.preferences.mycall);
        let target = norm(&self.preferences.hiscall);
        let table = DecodeTable::begin(ui, self.locale, own.as_deref(), target.as_deref(), false);
        let (rows, items) = self.decode_log.display();
        let action = table.rows(ui, items.len(), |index| match items[index] {
            DisplayItem::Separator(slot, band) => TableItem::Separator(slot, band),
            DisplayItem::Decode(i) => TableItem::Decode {
                text: Cow::Borrowed(&rows[i].text),
                source: self.preferences.udp_in_on.then_some(rows[i].source),
                status: None,
                part: None,
            },
        });
        match action {
            Some(TableAction::Clear) => self.decode_log.clear(),
            Some(TableAction::DoubleClick(index)) => {
                if let DisplayItem::Decode(i) = items[index] {
                    fill_target_context(
                        &mut self.preferences.hiscall,
                        &mut self.preferences.hisgrid,
                        &rows[i].tokens,
                    );
                    self.preferences.nfqso = format!("{}", rows[i].freq.round() as i64);
                    self.apply_if_changed();
                }
            }
            None => {}
        }
    }
}

pub(super) fn header_height(ctx: &egui::Context) -> f32 {
    Ft8rsApp::row_height(ctx) + 8.0
}

impl<'a> DecodeTable<'a> {
    /// Only the localized heading sets the width of the icon column.
    pub(super) fn message_columns(&self, ui: &egui::Ui) -> (usize, bool) {
        let font = egui::FontId::monospace(DECODE_FONT_SIZE);
        let width = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let reserved = self.confidence.map_or(0.0, |r| r.width() + TABLE_PAD);
        let available = ui.available_width() - 2.0 * TABLE_PAD - reserved;
        let columns = (available / width).floor() as usize;
        // Keep compound calls intact when the DX pane narrows the table.
        if columns < MESSAGE_START + 16 {
            (columns, true)
        } else {
            (columns - MESSAGE_START, false)
        }
    }

    /// Draw the fixed header once. Its actual bounds determine both wrapping
    /// and icon alignment, including when the scrollbar appears.
    pub(super) fn begin(
        ui: &mut egui::Ui,
        locale: Locale,
        own: Option<&'a str>,
        target: Option<&'a str>,
        show_confidence: bool,
    ) -> Self {
        // show_rows uses row_height + spacing for both indexing and scroll extent.
        ui.spacing_mut().item_spacing.y = 0.0;
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), header_height(ui.ctx())),
            egui::Sense::hover(),
        );
        let painter = ui.painter();
        let ink = ui.visuals().strong_text_color();
        let font = egui::FontId::monospace(DECODE_FONT_SIZE);
        painter.text(
            egui::pos2(rect.left() + TABLE_PAD, rect.center().y),
            egui::Align2::LEFT_CENTER,
            table_text("UTC", "dB", "DT", "Freq", "Message"),
            font.clone(),
            ink,
        );
        let confidence = show_confidence.then(|| {
            painter.text(
                egui::pos2(rect.right() - TABLE_PAD, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                locale.text("Confidence"),
                font,
                ink,
            )
        });
        let line = Color32::from_gray(if ui.visuals().dark_mode { 70 } else { 205 });
        painter.hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            egui::Stroke::new(1.0, line),
        );
        ui.shrink_clip_rect(ui.available_rect_before_wrap());
        Self {
            own,
            target,
            locale,
            confidence,
        }
    }

    pub(super) fn rows<'r>(
        &self,
        ui: &mut egui::Ui,
        count: usize,
        item: impl Fn(usize) -> TableItem<'r>,
    ) -> Option<TableAction> {
        let font = egui::FontId::monospace(DECODE_FONT_SIZE);
        let row_h = Ft8rsApp::row_height(ui.ctx());
        let dark = ui.visuals().dark_mode;
        let text_color = ui.visuals().text_color();
        let ink_center_y = cap_height_sample(ui.painter(), &font)
            .mesh_bounds
            .center()
            .y;
        let separator_bg = Color32::from_gray(if dark { 0xa2 } else { 0xd3 });
        let mut action = None;
        let confidence = self.confidence;
        egui::ScrollArea::vertical()
            .id_salt("decode-table")
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show_rows(ui, row_h, count, |ui, range| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                let width = ui.available_width();
                let mut content = ui.clip_rect();
                if let Some(heading) = confidence {
                    content.max.x = heading.left() - TABLE_PAD;
                }
                let message_painter = ui.painter().with_clip_rect(content);
                for index in range {
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::click());
                    let (text, source, status, part) = match item(index) {
                        TableItem::Decode {
                            text,
                            source,
                            status,
                            part,
                        } => (text, source, status, part),
                        TableItem::Separator(slot, band) => {
                            paint_decode_separator(
                                ui.painter(),
                                rect,
                                slot_label(slot, band),
                                font.clone(),
                                Color32::BLACK,
                                separator_bg,
                            );
                            continue;
                        }
                    };
                    let color = source.map_or(text_color, |s| source_color(s, dark, text_color));
                    let (job, highlights) = decode_highlight_job(
                        &text,
                        self.own,
                        self.target,
                        font.clone(),
                        color,
                        part,
                    );
                    paint_decode_row(
                        &message_painter,
                        rect,
                        job,
                        &highlights,
                        color,
                        ink_center_y,
                    );
                    if let (Some(heading), Some(status)) = (confidence, status) {
                        dx::paint_status(
                            ui,
                            egui::pos2(heading.center().x, rect.center().y),
                            status,
                        );
                    }
                    if resp.double_clicked() {
                        action = Some(TableAction::DoubleClick(index));
                    }
                    resp.context_menu(|ui| {
                        if ui.button(self.locale.text("Clear list")).clicked() {
                            action = Some(TableAction::Clear);
                        }
                    });
                }
            });
        action
    }
}

struct DecodeHighlight {
    bytes: std::ops::Range<usize>,
    background: Color32,
}

fn decode_text_origin(row: egui::Rect, ink_center_y: f32, pixels_per_point: f32) -> egui::Pos2 {
    use egui::emath::GuiRounding as _;

    egui::pos2(row.left() + TABLE_PAD, row.center().y - ink_center_y)
        .round_to_pixels(pixels_per_point)
}

fn paint_decode_separator(
    painter: &egui::Painter,
    row: egui::Rect,
    label: String,
    font: egui::FontId,
    color: Color32,
    background: Color32,
) {
    use egui::emath::GuiRounding as _;

    let pixels_per_point = painter.pixels_per_point();
    let row = row.round_to_pixels(pixels_per_point);
    let galley = painter.layout_no_wrap(label, font, color);
    let pos = decode_text_origin(row, galley.mesh_bounds.center().y, pixels_per_point);
    painter.rect_filled(row, 0.0, background);
    painter.galley(pos, galley, color);
}

fn paint_decode_row(
    painter: &egui::Painter,
    row: egui::Rect,
    job: egui::text::LayoutJob,
    highlights: &[DecodeHighlight],
    color: Color32,
    ink_center_y: f32,
) {
    use egui::emath::GuiRounding as _;
    use egui::text::CCursor;

    let galley = painter.layout_job(job);
    let pixels_per_point = painter.pixels_per_point();
    let row = row.round_to_pixels(pixels_per_point);
    let pos = decode_text_origin(row, ink_center_y, pixels_per_point);
    let padding = DECODE_ROW_PADDING_Y.round_to_pixels(pixels_per_point);
    let inset = row.shrink2(egui::vec2(0.0, padding));
    for highlight in highlights {
        let x = |byte| {
            let cursor = CCursor::end_of_str(&galley.job.text[..byte]);
            pos.x + galley.pos_from_cursor(cursor).left()
        };
        // Keep the width tied to the token and the height tied to the table row.
        let background = egui::Rect::from_min_max(
            egui::pos2(x(highlight.bytes.start) - 1.0, inset.top()),
            egui::pos2(x(highlight.bytes.end) + 1.0, inset.bottom()),
        )
        .round_to_pixels(pixels_per_point);
        painter.rect_filled(background, 0.0, highlight.background);
    }
    painter.galley(pos, galley, color);
}

/// Highlight our callsign in either role, and the target only as the sender.
/// Time, signal, grid and provenance keep their existing compare-mode color.
fn decode_highlight_job(
    text: &str,
    own_call: Option<&str>,
    target_call: Option<&str>,
    font_id: egui::FontId,
    color: Color32,
    part: Option<&MessagePart>,
) -> (egui::text::LayoutJob, Vec<DecodeHighlight>) {
    let mut job = egui::text::LayoutJob::default();
    let mut highlights = Vec::new();
    let plain = egui::TextFormat {
        font_id,
        color,
        ..Default::default()
    };
    // The placeholder for an absent SNR is a multi-byte em dash.
    let message_start = text
        .char_indices()
        .nth(MESSAGE_START)
        .map_or(text.len(), |(i, _)| i);
    let body = &text[message_start..];
    let mut cursor = 0;
    let words = part.map_or(0..usize::MAX, |p| p.words.clone());
    if let Some(part) = part {
        if part.first {
            job.append(&text[..message_start], 0.0, plain.clone());
        } else if !part.stacked {
            job.append(&" ".repeat(MESSAGE_START), 0.0, plain.clone());
        }
    }
    if !words.is_empty() {
        let tokens: Vec<_> = body.split_whitespace().collect();
        // Directed FT8 messages are TO FROM ..., while CQ [modifier] FROM ...
        // puts the sender after CQ and any directional/frequency modifier.
        let sender_index = match tokens.as_slice() {
            ["CQ", ..] => tokens
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, token)| call_candidate(token).is_some())
                .map(|(index, _)| index),
            ["TU;", ..] => Some(2),
            [_, "RR73;", ..] => Some(3),
            _ => Some(1),
        };
        let mut body_cursor = 0;
        for (index, token) in tokens
            .into_iter()
            .enumerate()
            .take(words.end)
            .skip(words.start)
        {
            if part.is_some() {
                if index != words.start {
                    job.append(" ", 0.0, plain.clone());
                }
            } else {
                let start = message_start + body_cursor + body[body_cursor..].find(token).unwrap();
                if start > cursor {
                    job.append(&text[cursor..start], 0.0, plain.clone());
                }
                cursor = start + token.len();
                body_cursor = cursor - message_start;
            }
            let start = job.text.len();
            let normalized = token.trim_matches(['<', '>']).to_ascii_uppercase();
            let background =
                if own_call == Some(normalized.as_str()) && call_candidate(&normalized).is_some() {
                    Some((Color32::YELLOW, Color32::BLACK))
                } else if target_call == Some(normalized.as_str())
                    && sender_index == Some(index)
                    && call_candidate(&normalized).is_some()
                {
                    Some((Color32::from_rgb(0xe0, 0x22, 0x22), Color32::WHITE))
                } else {
                    None
                };
            let format = if let Some((background, foreground)) = background {
                highlights.push(DecodeHighlight {
                    bytes: start..start + token.len(),
                    background,
                });
                egui::TextFormat {
                    color: foreground,
                    ..plain.clone()
                }
            } else {
                plain.clone()
            };
            job.append(token, 0.0, format);
        }
    }
    if part.is_none() && cursor < text.len() {
        job.append(&text[cursor..], 0.0, plain);
    }
    (job, highlights)
}

/// Compare-mode row color: external-only = sky, local-only = rose (tailwind,
/// lighter -300 on dark themes / darker -900 on light), both = default.
pub(super) fn source_color(source: DecodeSource, dark: bool, default: Color32) -> Color32 {
    match source {
        DecodeSource::Both => default,
        DecodeSource::External => {
            if dark {
                Color32::from_rgb(0x7d, 0xd3, 0xfc) // sky-300
            } else {
                Color32::from_rgb(0x0c, 0x4a, 0x6e) // sky-900
            }
        }
        DecodeSource::Local => {
            if dark {
                Color32::from_rgb(0xfd, 0xa4, 0xaf) // rose-300
            } else {
                Color32::from_rgb(0x88, 0x13, 0x37) // rose-900
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_highlight_only_marks_complete_message_tokens() {
        let text = format!(
            "{:<6} {:>3} {:>5.1} {:>5}  {:<20} {}",
            "020045", -25, -0.4, 1256, "5R8IC ZY7H HI06", "a7"
        );
        let (job, highlights) = decode_highlight_job(
            &text,
            None,
            Some("ZY7H"),
            egui::FontId::monospace(14.0),
            Color32::BLACK,
            None,
        );
        let marked: Vec<_> = highlights
            .iter()
            .map(|highlight| &job.text[highlight.bytes.clone()])
            .collect();
        assert_eq!(marked, ["ZY7H"]);
        assert_eq!(job.text, text);

        let similar = text.replace("ZY7H", "ZY7H/P").replace("HI06", "HI06AA");
        let (_, highlights) = decode_highlight_job(
            &similar,
            None,
            Some("ZY7H"),
            egui::FontId::monospace(14.0),
            Color32::BLACK,
            None,
        );
        assert!(highlights.is_empty());
    }

    #[test]
    fn own_callsign_is_yellow_in_both_roles_and_grids_are_unmarked() {
        for message in ["CQ BG5ATV PM00", "E51A BG5ATV -10", "BG5ATV VK3AMP PM00"] {
            let text = format!(
                "{:<6} {:>3} {:>5.1} {:>5}  {:<20} {}",
                "020045", -18, -0.4, 1108, message, ""
            );
            let (job, highlights) = decode_highlight_job(
                &text,
                Some("BG5ATV"),
                Some("BG5ATV"), // Our yellow takes priority even if also targeted.
                egui::FontId::monospace(14.0),
                Color32::WHITE,
                None,
            );
            assert_eq!(highlights.len(), 1, "{message}");
            assert_eq!(&job.text[highlights[0].bytes.clone()], "BG5ATV");
            assert_eq!(highlights[0].background, Color32::YELLOW);
            let marked = job
                .sections
                .iter()
                .find(|section| section.byte_range.start.0 == highlights[0].bytes.start)
                .unwrap();
            assert_eq!(marked.format.color, Color32::BLACK);
            assert_eq!(job.text, text);
        }
    }

    #[test]
    fn target_callsign_is_red_only_as_sender() {
        for (message, expected) in [
            ("E51A VK3AMP R-14", None),
            ("E51A JA1FWS QM05", None),
            ("JA1FWS E51A +02", Some("E51A")),
            ("JF1RDH E51A RR73", Some("E51A")),
            ("CQ E51A RG37", Some("E51A")),
            ("CQ DX E51A RG37", Some("E51A")),
            ("CQ 072 E51A RG37", Some("E51A")),
            ("JA1FWS <E51A> +02", Some("<E51A>")),
            ("<E51A> JA1FWS +02", None),
            ("TU; E51A JA1FWS R 579 MA", None),
            ("TU; JA1FWS E51A R 579 MA", Some("E51A")),
            ("E51A RR73; JA1FWS <KH1/KH7Z> -08", None),
            ("K1ABC RR73; JA1FWS <E51A> -08", Some("<E51A>")),
        ] {
            let text = format!("020045 -18  -0.4  1108  {message}");
            let (job, highlights) = decode_highlight_job(
                &text,
                None,
                Some("E51A"),
                egui::FontId::monospace(14.0),
                Color32::BLACK,
                None,
            );
            let marked: Vec<_> = highlights
                .iter()
                .map(|highlight| &job.text[highlight.bytes.clone()])
                .collect();
            assert_eq!(
                marked,
                expected.into_iter().collect::<Vec<_>>(),
                "{message}"
            );
            for highlight in &highlights {
                assert_eq!(highlight.background, Color32::from_rgb(0xe0, 0x22, 0x22));
            }
            assert_eq!(job.text, text);
        }
    }

    #[test]
    fn own_and_target_callsigns_keep_their_separate_colors() {
        for (message, expected) in [
            (
                "BG5ATV E51A -10",
                vec![Color32::YELLOW, Color32::from_rgb(0xe0, 0x22, 0x22)],
            ),
            ("E51A BG5ATV R-10", vec![Color32::YELLOW]),
        ] {
            let text = format!("020045 -18  -0.4  1108  {message}");
            let (_, highlights) = decode_highlight_job(
                &text,
                Some("BG5ATV"),
                Some("E51A"),
                egui::FontId::monospace(14.0),
                Color32::BLACK,
                None,
            );
            assert_eq!(
                highlights.iter().map(|h| h.background).collect::<Vec<_>>(),
                expected,
                "{message}"
            );
        }
    }

    #[test]
    fn wrapping_preserves_callsign_roles_across_a_fox_double_reply() {
        let text = table_text(
            "020045",
            "—",
            "-0.4",
            1108,
            "K8VAR RR73; W9XYZ <EA8/DL1ABC> +04 exp",
        );
        for own in ["K8VAR", "W9XYZ"] {
            let marked = |part: Option<&MessagePart>| {
                let (job, highlights) = decode_highlight_job(
                    &text,
                    Some(own),
                    Some("EA8/DL1ABC"),
                    egui::FontId::monospace(DECODE_FONT_SIZE),
                    Color32::BLACK,
                    part,
                );
                highlights
                    .into_iter()
                    .map(|h| (job.text[h.bytes].to_string(), h.background))
                    .collect::<Vec<_>>()
            };
            let mut wrapped = marked(Some(&MessagePart {
                words: 0..3,
                first: true,
                stacked: false,
            }));
            wrapped.extend(marked(Some(&MessagePart {
                words: 3..6,
                first: false,
                stacked: false,
            })));
            assert_eq!(wrapped, marked(None));
            assert_eq!(
                wrapped,
                [
                    (own.to_owned(), Color32::YELLOW),
                    (
                        "<EA8/DL1ABC>".to_owned(),
                        Color32::from_rgb(0xe0, 0x22, 0x22)
                    ),
                ]
            );
        }
    }

    #[test]
    fn decode_highlight_and_separator_center_rendered_glyphs() {
        let red = Color32::from_rgb(0xe0, 0x22, 0x22);
        let gray = Color32::from_gray(210);
        let separator_text = Color32::from_gray(40);
        for system_font in [false, true] {
            for scale in [1.0, 1.25, 1.5, 2.0] {
                let ctx = egui::Context::default();
                if system_font {
                    crate::fonts::install(&ctx);
                }
                let mut input = egui::RawInput::default();
                input
                    .viewports
                    .get_mut(&input.viewport_id)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                let output = ctx.run_ui(input, |ui| {
                    assert_eq!(ui.pixels_per_point(), scale);
                    let size = egui::vec2(450.0, Ft8rsApp::row_height(ui.ctx()));
                    let separator = egui::Rect::from_min_size(egui::pos2(12.0, 30.25), size);
                    let font = egui::FontId::monospace(DECODE_FONT_SIZE);
                    paint_decode_separator(
                        ui.painter(),
                        separator,
                        "------ 2026-11-08 - 03:07:30 UTC - FT8 ------".into(),
                        font.clone(),
                        separator_text,
                        gray,
                    );

                    let (job, highlights) = decode_highlight_job(
                        "030730   0  -0.1  1838  UA0FF ZZ5UNO -11",
                        None,
                        Some("ZZ5UNO"),
                        font.clone(),
                        Color32::BLACK,
                        None,
                    );
                    assert_eq!(&job.text[highlights[0].bytes.clone()], "ZZ5UNO");
                    paint_decode_row(
                        ui.painter(),
                        separator.translate(egui::vec2(0.0, size.y)),
                        job,
                        &highlights,
                        Color32::BLACK,
                        cap_height_sample(ui.painter(), &font)
                            .mesh_bounds
                            .center()
                            .y,
                    );
                });
                let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
                let bounds = |color| {
                    let mut bounds = egui::Rect::NOTHING;
                    for primitive in &meshes {
                        if let egui::epaint::Primitive::Mesh(mesh) = &primitive.primitive {
                            for vertex in
                                mesh.vertices.iter().filter(|vertex| vertex.color == color)
                            {
                                bounds.extend_with(vertex.pos);
                            }
                        }
                    }
                    assert!(bounds.is_positive(), "missing rendered color {color:?}");
                    bounds
                };
                for (text, fill, tolerance) in
                    [(Color32::WHITE, red, 1.0), (separator_text, gray, 0.5)]
                {
                    let text = bounds(text);
                    let fill = bounds(fill);
                    let offset = (text.center().y - fill.center().y).abs() * scale;
                    assert!(
                        offset <= tolerance + 1e-4,
                        "ink shifted {offset} physical pixels at {scale}x (system font: {system_font})",
                    );
                }
            }
        }
    }
}
