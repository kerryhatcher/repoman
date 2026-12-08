//! One PR: its description, then its diff.

use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Element, Length};

use crate::app::{App, Message};
use crate::screens::diff;

/// The description block scrolls once it is taller than this.
const BODY_MAX_HEIGHT: f32 = 200.0;

pub fn view(app: &App, number: u64) -> Element<'_, Message> {
    let back = button("Back").on_press(Message::Back);
    let Some(pr) = &app.pr else {
        let status = match &app.pr_error {
            Some(e) => text(e).style(text::danger),
            None => text("Loading PR…"),
        };
        return column![
            row![back, text(format!("#{number}")).size(18), status].spacing(12),
            diff::view(&app.diff, &app.collapsed),
        ]
        .spacing(12)
        .into();
    };

    let badge = if pr.draft {
        text("draft").style(text::secondary)
    } else {
        text("ready").style(text::success)
    };
    let header = row![
        back,
        text(format!("#{} {}", pr.number, pr.title))
            .size(18)
            .width(Length::Fill),
        badge,
    ]
    .spacing(12);
    let sha7 = &pr.head_sha[..pr.head_sha.len().min(7)];
    let meta = row![
        text(format!("by {}", pr.author)),
        text(format!("{} → {} @ {sha7}", pr.head_ref, pr.base_ref)),
    ]
    .spacing(16);
    // An input with no `on_input` is read-only but still selectable.
    let url = text_input("", &pr.html_url);
    let body = container(scrollable(
        text(pr.body.as_deref().unwrap_or("No description.")).width(Length::Fill),
    ))
    .padding(8)
    .max_height(BODY_MAX_HEIGHT)
    .width(Length::Fill)
    .style(container::bordered_box);

    column![
        header,
        meta,
        url,
        body,
        text("Review: not started").style(text::secondary),
        diff::view(&app.diff, &app.collapsed),
    ]
    .spacing(12)
    .into()
}
