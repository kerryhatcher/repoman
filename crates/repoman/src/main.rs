use iced::Element;
use iced::widget::{center, text};

#[derive(Default)]
struct App;

#[derive(Debug, Clone)]
enum Message {}

impl App {
    fn update(&mut self, message: Message) {
        match message {}
    }

    fn view(&self) -> Element<'_, Message> {
        center(text(repoman_core::greeting()).size(32)).into()
    }
}

fn main() -> iced::Result {
    iced::application(App::default, App::update, App::view)
        .title("repoman")
        .run()
}
