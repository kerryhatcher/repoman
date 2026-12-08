//! The inline add-source panel on the repo grid.

use std::fmt;

use iced::widget::{button, column, pick_list, row, text, text_input};
use iced::{Element, Length};
use repoman_core::gor_login::GorLogin;
use repoman_core::model::SourceKind;
use repoman_core::secrets::Token;

use crate::app::Message;

const KINDS: [SourceKind; 3] = [SourceKind::GitHub, SourceKind::Emu, SourceKind::Ghes];

/// State of the add-source panel. The daemon validates the fields and checks
/// the token with GitHub; the only local check is that name and token are set.
#[derive(Default, PartialEq)]
pub struct AddSourceForm {
    pub open: bool,
    pub name: String,
    pub kind: Option<SourceKind>,
    /// Only used for GHES sources.
    pub host: String,
    /// Optional override, only used for EMU and GHES sources.
    pub api_url: String,
    /// What was typed. Cleared with the rest of the form on success.
    pub token: String,
    /// An `AddSource` request is in flight.
    pub submitting: bool,
    pub error: Option<String>,
    /// Logins stored by `gor auth login`, offered as a shortcut. Loaded when
    /// the panel opens; empty when there are none.
    pub gor_logins: Vec<GorLogin>,
}

// Hand-written so the token never reaches a log or a test failure message.
impl fmt::Debug for AddSourceForm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddSourceForm")
            .field("open", &self.open)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("api_url", &self.api_url)
            .field("token", &"<redacted>")
            .field("submitting", &self.submitting)
            .field("error", &self.error)
            .field("gor_logins", &self.gor_logins)
            .finish()
    }
}

/// The arguments of the `add_source` client call.
#[derive(Debug)]
pub struct SourceRequest {
    pub name: String,
    pub kind: SourceKind,
    pub host: Option<String>,
    pub api_url: Option<String>,
    pub token: Token,
}

impl AddSourceForm {
    /// Fills the form from a gor login and its token. The name is kept when
    /// one was already typed; everything else follows the login's host.
    pub fn apply_gor(&mut self, login: &GorLogin, token: &Token) {
        let params = login.source_params();
        if self.name.trim().is_empty() {
            self.name = login.suggested_name();
        }
        self.kind = Some(params.kind);
        self.host = params.host.unwrap_or_default();
        self.api_url = params.api_url.unwrap_or_default();
        self.token = token.expose().to_owned();
        self.error = None;
    }

    /// Whether the host field applies to the chosen kind.
    pub fn shows_host(&self) -> bool {
        self.kind == Some(SourceKind::Ghes)
    }

    /// Whether the API URL field applies to the chosen kind.
    pub fn shows_api_url(&self) -> bool {
        matches!(self.kind, Some(SourceKind::Emu | SourceKind::Ghes))
    }

    /// The request to send, or why there is none. A host is sent for GHES
    /// only and an API URL for EMU and GHES only, whatever was typed.
    pub fn request(&self) -> Result<SourceRequest, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("enter a name for the source".into());
        }
        let Some(kind) = self.kind else {
            return Err("choose a kind".into());
        };
        let token = self.token.trim();
        if token.is_empty() {
            return Err("enter a token".into());
        }
        let optional = |s: &str| {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_owned())
        };
        Ok(SourceRequest {
            name: name.to_owned(),
            kind,
            host: if self.shows_host() {
                optional(&self.host)
            } else {
                None
            },
            api_url: if self.shows_api_url() {
                optional(&self.api_url)
            } else {
                None
            },
            token: Token::new(token),
        })
    }
}

pub fn view(form: &AddSourceForm) -> Element<'_, Message> {
    let label = if form.submitting { "Adding…" } else { "Add" };
    let add = button(label).on_press_maybe((!form.submitting).then_some(Message::AddSourceSubmit));
    let mut fields = row![
        text_input("name", &form.name)
            .on_input(Message::AddSourceName)
            .on_submit(Message::AddSourceSubmit)
            .width(Length::FillPortion(2)),
        pick_list(KINDS, form.kind, Message::AddSourceKind).placeholder("kind"),
    ]
    .spacing(8);
    if form.shows_host() {
        fields = fields.push(
            text_input("host (ghes.example.com)", &form.host)
                .on_input(Message::AddSourceHost)
                .on_submit(Message::AddSourceSubmit)
                .width(Length::FillPortion(2)),
        );
    }
    if form.shows_api_url() {
        fields = fields.push(
            text_input("API URL (optional)", &form.api_url)
                .on_input(Message::AddSourceApiUrl)
                .on_submit(Message::AddSourceSubmit)
                .width(Length::FillPortion(2)),
        );
    }
    fields = fields
        .push(
            text_input("token", &form.token)
                .secure(true)
                .on_input(|s| Message::AddSourceToken(Token::new(s)))
                .on_submit(Message::AddSourceSubmit)
                .width(Length::FillPortion(2)),
        )
        .push(add)
        .push(
            button("Cancel")
                .style(button::secondary)
                .on_press(Message::AddSourceCancel),
        );
    let mut panel = column![fields].spacing(8);
    if !form.gor_logins.is_empty() {
        let mut logins = row![text("Reuse a gor login:")]
            .spacing(8)
            .align_y(iced::Alignment::Center);
        for login in &form.gor_logins {
            let label = match &login.user {
                Some(user) => format!("{} ({user})", login.host),
                None => login.host.clone(),
            };
            logins = logins.push(button(text(label)).style(button::secondary).on_press_maybe(
                (!form.submitting).then(|| Message::AddSourceUseGor(login.clone())),
            ));
        }
        panel = panel.push(logins);
    }
    if let Some(e) = &form.error {
        panel = panel.push(text(e).style(text::danger));
    }
    panel.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(kind: SourceKind) -> AddSourceForm {
        AddSourceForm {
            open: true,
            name: "work".into(),
            kind: Some(kind),
            host: "ghes.example.com".into(),
            api_url: "https://api.example.com/".into(),
            token: "ghp_secret123".into(),
            ..AddSourceForm::default()
        }
    }

    #[test]
    fn github_sends_neither_host_nor_api_url() {
        let req = filled(SourceKind::GitHub).request().unwrap();
        assert_eq!((req.host, req.api_url), (None, None));
    }

    #[test]
    fn emu_sends_api_url_but_not_host() {
        let req = filled(SourceKind::Emu).request().unwrap();
        assert_eq!(req.host, None);
        assert_eq!(req.api_url.as_deref(), Some("https://api.example.com/"));
    }

    #[test]
    fn ghes_sends_host_and_api_url() {
        let req = filled(SourceKind::Ghes).request().unwrap();
        assert_eq!(req.host.as_deref(), Some("ghes.example.com"));
        assert_eq!(req.api_url.as_deref(), Some("https://api.example.com/"));
    }

    #[test]
    fn blank_optional_fields_are_not_sent() {
        let mut form = filled(SourceKind::Ghes);
        form.host = "  ".into();
        form.api_url.clear();
        let req = form.request().unwrap();
        assert_eq!((req.host, req.api_url), (None, None));
    }

    #[test]
    fn host_and_api_url_fields_follow_the_kind() {
        let mut form = AddSourceForm::default();
        assert!(!form.shows_host() && !form.shows_api_url());
        form.kind = Some(SourceKind::GitHub);
        assert!(!form.shows_host() && !form.shows_api_url());
        form.kind = Some(SourceKind::Emu);
        assert!(!form.shows_host() && form.shows_api_url());
        form.kind = Some(SourceKind::Ghes);
        assert!(form.shows_host() && form.shows_api_url());
    }

    #[test]
    fn name_kind_and_token_are_required() {
        let mut form = filled(SourceKind::GitHub);
        form.name = " ".into();
        assert!(form.request().is_err());
        let mut form = filled(SourceKind::GitHub);
        form.token = " ".into();
        assert!(form.request().is_err());
        let mut form = filled(SourceKind::GitHub);
        form.kind = None;
        assert!(form.request().is_err());
    }

    fn login(host: &str) -> GorLogin {
        GorLogin {
            host: host.into(),
            user: Some("octo".into()),
        }
    }

    #[test]
    fn gor_login_for_github_com_fills_a_plain_github_source() {
        let mut form = AddSourceForm {
            host: "stale.example.com".into(),
            api_url: "https://stale/".into(),
            error: Some("old".into()),
            ..AddSourceForm::default()
        };
        form.apply_gor(&login("github.com"), &Token::new("gor-tok"));
        assert_eq!(form.name, "github");
        assert_eq!(form.kind, Some(SourceKind::GitHub));
        assert_eq!((form.host.as_str(), form.api_url.as_str()), ("", ""));
        assert_eq!(form.token, "gor-tok");
        assert_eq!(form.error, None);
        let req = form.request().unwrap();
        assert_eq!((req.host, req.api_url), (None, None));
    }

    #[test]
    fn gor_login_for_a_ghes_host_fills_kind_and_host() {
        let mut form = AddSourceForm::default();
        form.apply_gor(&login("ghe.example.com"), &Token::new("t"));
        assert_eq!(form.kind, Some(SourceKind::Ghes));
        let req = form.request().unwrap();
        assert_eq!(req.name, "ghe-example-com");
        assert_eq!(req.host.as_deref(), Some("ghe.example.com"));
        assert_eq!(req.api_url, None);
    }

    #[test]
    fn gor_login_for_a_data_residency_host_sends_the_api_url() {
        let mut form = AddSourceForm::default();
        form.apply_gor(&login("acme.ghe.com"), &Token::new("t"));
        let req = form.request().unwrap();
        assert_eq!(req.api_url.as_deref(), Some("https://api.acme.ghe.com/"));
    }

    #[test]
    fn a_typed_name_survives_picking_a_gor_login() {
        let mut form = AddSourceForm {
            name: "mine".into(),
            ..AddSourceForm::default()
        };
        form.apply_gor(&login("github.com"), &Token::new("t"));
        assert_eq!(form.name, "mine");
    }

    #[test]
    fn debug_output_never_contains_the_token() {
        let form = filled(SourceKind::GitHub);
        assert!(!format!("{form:?}").contains("ghp_secret123"));
        assert!(format!("{form:?}").contains("<redacted>"));
        let req = form.request().unwrap();
        assert!(!format!("{req:?}").contains("ghp_secret123"));
    }
}
