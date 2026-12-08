mod app;
mod screens;

use app::App;

fn main() -> iced::Result {
    iced::application(App::new, App::update, App::view)
        .subscription(App::subscription)
        .title("repoman")
        .run()
}
