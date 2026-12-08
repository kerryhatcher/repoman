//! The inline add-repo panel on the repo grid.

use iced::widget::{button, column, pick_list, row, text, text_input};
use iced::{Element, Length};
use repoman_core::model::Source;

use crate::app::Message;

/// State of the add-repo panel. Sources and tokens are added with the CLI.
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

pub fn view(form: &AddRepoForm) -> Element<'_, Message> {
    if form.sources.is_empty() {
        return column![
            text("Add a source first: `repoman-cli source add <name> --kind github|emu|ghes`"),
            button("Cancel").on_press(Message::AddRepoCancel),
        ]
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
