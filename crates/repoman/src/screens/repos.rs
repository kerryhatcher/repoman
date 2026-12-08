//! The repo grid: one card per watched repo, with a draft filter.

use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Element, Length};
use repoman_core::model::{DraftFilter, RepoSummary};

use crate::app::{App, Connection, Message};
use crate::screens::{add_repo, add_source};

pub fn view(app: &App) -> Element<'_, Message> {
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

    let status: Element<'_, Message> = match &app.connection {
        Connection::Connecting => text("connecting…").into(),
        Connection::Connected => text("connected").style(text::success).into(),
        Connection::Disconnected(msg) => text(format!("disconnected: {msg}"))
            .style(text::danger)
            .into(),
    };

    let mut header = row![
        filters,
        button("Refresh").on_press(Message::Refresh),
        button("Add repo").on_press(Message::AddRepoOpen),
        button("Add source").on_press(Message::AddSourceOpen),
    ]
    .spacing(12);
    if app.repos_loading {
        header = header.push(text("Loading…"));
    }
    let header = header.push(Space::new().width(Length::Fill)).push(status);

    let body: Element<'_, Message> = if app.repos.is_empty() {
        text("No watched repos. Add one with the Add repo button or `repoman-cli repo add <source> <owner/name>`.").into()
    } else {
        scrollable(
            row(app.repos.iter().map(|s| card(s, app.filter)))
                .spacing(12)
                .wrap()
                .vertical_spacing(12),
        )
        .width(Length::Fill)
        .into()
    };

    let mut page = column![header].spacing(16);
    if app.add_repo.open {
        page = page.push(add_repo::view(&app.add_repo));
    }
    if app.add_source.open {
        page = page.push(add_source::view(&app.add_source));
    }
    page.push(body).into()
}

fn card(summary: &RepoSummary, filter: DraftFilter) -> Element<'_, Message> {
    let repo = &summary.repo;
    let mut content = column![
        text(&repo.source_name).size(12),
        text(repo.full_name()).size(18),
        text(format!("{} open PRs", summary.open_count(filter))),
    ]
    .spacing(4);
    if let Some(e) = &repo.last_error {
        content = content.push(text(e).style(text::danger).size(12));
    }
    button(container(content).width(240).padding(8))
        .style(button::secondary)
        .on_press(Message::OpenRepo(repo.id))
        .into()
}
