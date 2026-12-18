fn main() -> iced::Result {
    if std::env::args().nth(1).as_deref() == Some("bench") {
        let result = rusty_engine::bench::run();
        println!("{} nodes {} nps", result.nodes, result.nps);
        return Ok(());
    }
    rusty_engine::ui::app::run_fr()
}
