//! The inline add-repo panel on the repo grid.

use iced::widget::{button, column, pick_list, row, text, text_input};
use iced::{Element, Length};
use repoman_core::model::Source;

use crate::app::Message;

/// State of the add-repo panel. Sources are added in the add-source panel.
#[derive(Debug, Default, PartialEq)]
pub struct AddRepoForm {
    pub open: bool,
    /// The configured sources, loaded when the panel opens.
    pub sources: Vec<Source>,
    /// The name of the chosen source.
    pub source: Option<String>,
    /// What was typed, `owner/name`.
    pub full_name: String,
    /// An `AddRepo` request is in flight.
    pub submitting: bool,
    pub error: Option<String>,
}

const ADD_SOURCE_HINT: &str = "Add a source first.";

/// What the panel says when there are no sources to pick from.
#[derive(Debug, PartialEq)]
enum EmptyNotice<'a> {
    /// A load or connection error, which must not be hidden by the hint.
    Error(&'a str),
    AddSource,
}

fn empty_notice(form: &AddRepoForm) -> EmptyNotice<'_> {
    match &form.error {
        Some(e) => EmptyNotice::Error(e),
        None => EmptyNotice::AddSource,
    }
}

pub fn view(form: &AddRepoForm) -> Element<'_, Message> {
    if form.sources.is_empty() {
        let notice: Element<'_, Message> = match empty_notice(form) {
            EmptyNotice::Error(e) => text(e).style(text::danger).into(),
            EmptyNotice::AddSource => row![
                text(ADD_SOURCE_HINT),
                button("Add source…").on_press(Message::AddSourceOpen),
            ]
            .spacing(8)
            .into(),
        };
        return column![notice, button("Cancel").on_press(Message::AddRepoCancel)]
            .spacing(8)
            .into();
    }
    let names: Vec<String> = form.sources.iter().map(|s| s.name.clone()).collect();
    let label = if form.submitting { "Adding…" } else { "Add" };
    let add = button(label).on_press_maybe((!form.submitting).then_some(Message::AddRepoSubmit));
    let mut panel = column![
        row![
            pick_list(names, form.source.clone(), Message::AddRepoSource).placeholder("source"),
            text_input("owner/name", &form.full_name)
                .on_input(Message::AddRepoName)
                .on_submit(Message::AddRepoSubmit)
                .width(Length::Fill),
            add,
            button("Cancel")
                .style(button::secondary)
                .on_press(Message::AddRepoCancel),
        ]
        .spacing(8),
    ]
    .spacing(8);
    if let Some(e) = &form.error {
        panel = panel.push(text(e).style(text::danger));
    }
    panel.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_panel_shows_the_error_instead_of_the_hint() {
        let form = AddRepoForm {
            open: true,
            error: Some("service down".into()),
            ..AddRepoForm::default()
        };
        assert_eq!(empty_notice(&form), EmptyNotice::Error("service down"));
    }

    #[test]
    fn empty_panel_without_error_shows_the_hint() {
        let form = AddRepoForm {
            open: true,
            ..AddRepoForm::default()
        };
        assert_eq!(empty_notice(&form), EmptyNotice::AddSource);
    }
}
