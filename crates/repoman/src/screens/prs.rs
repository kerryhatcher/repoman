//! The PR grid for one repo.

use chrono::Utc;
use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Element, Length};
use repoman_core::model::{DraftFilter, PullRequest, relative_time};

use crate::app::{App, Message};

pub fn view(app: &App, repo_id: i64) -> Element<'_, Message> {
    let title = app
        .repos
        .iter()
        .find(|s| s.repo.id == repo_id)
        .map(|s| format!("{} {}", s.repo.source_name, s.repo.full_name()))
        .unwrap_or_else(|| format!("repo {repo_id}"));

    let filters = row(DraftFilter::ALL.into_iter().map(|f| {
        let style = if f == app.filter {
            button::primary
        } else {
            button::secondary
        };
        button(text(f.as_str()))
            .style(style)
            .on_press(Message::FilterChanged(f))
            .into()
    }))
    .spacing(4);

    let mut header = row![
        button("Back").on_press(Message::Back),
        text(title).size(18),
        filters,
        button("Refresh").on_press(Message::Refresh),
    ]
    .spacing(12);
    if app.prs_loading {
        header = header.push(text("Loading…"));
    }
    let header = header.push(Space::new().width(Length::Fill));

    let body: Element<'_, Message> = if app.prs_loading && app.prs.is_empty() {
        Space::new().into()
    } else if app.prs.is_empty() {
        text("No open PRs match this filter.").into()
    } else {
        let now = Utc::now();
        scrollable(
            column(app.prs.iter().map(|pr| pr_row(pr, now)))
                .spacing(4)
                .width(Length::Fill),
        )
        .width(Length::Fill)
        .into()
    };

    column![header, body].spacing(16).into()
}

fn pr_row(pr: &PullRequest, now: chrono::DateTime<Utc>) -> Element<'_, Message> {
    let mut line = row![
        text(format!("#{}", pr.number)).width(60),
        text(&pr.title).width(Length::Fill),
        text(&pr.author).width(140),
    ]
    .spacing(12);
    line = line.push(if pr.draft {
        Element::from(text("draft").style(text::secondary).width(60))
    } else {
        Space::new().width(60).into()
    });
    line = line
        .push(text(&pr.head_sha[..pr.head_sha.len().min(7)]).width(70))
        .push(text(relative_time(pr.updated_at, now)).width(90));
    button(container(line).padding(6))
        .width(Length::Fill)
        .style(button::secondary)
        .on_press(Message::OpenPr(pr.repo_id, pr.number))
        .into()
}
