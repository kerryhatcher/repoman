//! The diff pane: one collapsible section per file, with line-number gutters.

use std::collections::HashSet;

use iced::widget::{Column, button, column, container, row, scrollable, text};
use iced::{Color, Element, Font, Length, Theme};
use repoman_core::diff::{DiffLine, FileDiff, FileStatus, Hunk, LineKind};

use crate::app::{DiffState, Message};

/// Width of each line-number gutter.
const GUTTER: f32 = 56.0;

pub fn view<'a>(diff: &'a DiffState, collapsed: &HashSet<usize>) -> Element<'a, Message> {
    match diff {
        DiffState::NotLoaded => column![].into(),
        DiffState::Loading => text("Loading diff…").into(),
        DiffState::Failed(msg) => container(text(msg).style(text::danger))
            .padding(8)
            .width(Length::Fill)
            .style(container::bordered_box)
            .into(),
        DiffState::Loaded(diff) if diff.files.is_empty() => text("No changes.").into(),
        DiffState::Loaded(diff) => scrollable(
            column(
                diff.files
                    .iter()
                    .enumerate()
                    .map(|(i, f)| file_section(i, f, collapsed.contains(&i))),
            )
            .spacing(8)
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .into(),
    }
}

fn file_section(index: usize, file: &FileDiff, collapsed: bool) -> Element<'_, Message> {
    let marker = if collapsed { "▸" } else { "▾" };
    let header = button(
        row![
            text(marker).width(16),
            text(file.display_path()).width(Length::Fill),
            text(status_label(&file.status)).style(text::secondary),
            text(format!("+{}", file.additions())).style(text::success),
            text(format!("−{}", file.deletions())).style(text::danger),
        ]
        .spacing(12),
    )
    .width(Length::Fill)
    .style(button::secondary)
    .on_press(Message::ToggleFile(index));

    if collapsed {
        // Collapsed files build no line widgets at all.
        return header.into();
    }
    let body: Element<'_, Message> = if file.status == FileStatus::Binary {
        text("Binary file not shown").style(text::secondary).into()
    } else {
        Column::with_children(file.hunks.iter().map(hunk)).into()
    };
    column![header, container(body).padding([4, 0])].into()
}

fn status_label(status: &FileStatus) -> &'static str {
    match status {
        FileStatus::Added => "added",
        FileStatus::Deleted => "deleted",
        FileStatus::Modified => "modified",
        FileStatus::Renamed => "renamed",
        FileStatus::Binary => "binary",
    }
}

fn hunk(hunk: &Hunk) -> Element<'_, Message> {
    let header = text(&hunk.header)
        .font(Font::MONOSPACE)
        .style(text::secondary);
    let mut lines = Column::with_capacity(hunk.lines.len() + 1).push(header);
    for l in &hunk.lines {
        lines = lines.push(line(l));
    }
    lines.into()
}

fn line(line: &DiffLine) -> Element<'_, Message> {
    let gutter = |n: Option<u32>| {
        text(n.map(|n| n.to_string()).unwrap_or_default())
            .font(Font::MONOSPACE)
            .style(text::secondary)
            .width(GUTTER)
            .align_x(iced::alignment::Horizontal::Right)
    };
    let prefix = match line.kind {
        LineKind::Added => "+",
        LineKind::Removed => "-",
        LineKind::Context => " ",
        LineKind::NoNewline | LineKind::Meta => "",
    };
    let mut content = text(format!("{prefix}{}", line.text)).font(Font::MONOSPACE);
    if matches!(line.kind, LineKind::NoNewline | LineKind::Meta) {
        content = content.style(text::secondary);
    }
    let kind = line.kind.clone();
    container(
        row![
            gutter(line.old_line),
            gutter(line.new_line),
            content.width(Length::Fill)
        ]
        .spacing(8),
    )
    .width(Length::Fill)
    .style(move |theme: &Theme| tint(theme, &kind))
    .into()
}

/// Green behind added lines, red behind removed ones.
fn tint(theme: &Theme, kind: &LineKind) -> container::Style {
    let palette = theme.extended_palette();
    let base = match kind {
        LineKind::Added => palette.success.base.color,
        LineKind::Removed => palette.danger.base.color,
        _ => return container::Style::default(),
    };
    container::Style::default().background(Color { a: 0.18, ..base })
}
