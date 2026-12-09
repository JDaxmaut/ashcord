use ashcord_ui::AshcordApp;

pub fn main() -> iced::Result {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    iced::application(AshcordApp::title, AshcordApp::update, AshcordApp::view)
        .theme(AshcordApp::theme)
        .subscription(AshcordApp::subscription)
        .window_size((1280.0, 780.0))
        .run_with(AshcordApp::new)
}
