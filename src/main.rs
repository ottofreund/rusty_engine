use rusty_engine::{
    bench, datagen, game::cpu_game::CpuGame, repr::types::VERSION, uci::command_listener::listen,
};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let result = match args.next().as_deref() {
        Some("bench") => {
            let result = bench::run();
            println!("{} nodes {} nps", result.nodes, result.nps);
            Ok(())
        }
        Some("datagen") => datagen::run_cli(args).await,
        Some(command) if command.split_whitespace().next() == Some("genfens") => {
            datagen::genfens(command)
        }
        _ => {
            println!("Rusty Engine v{} by Otto Freund", VERSION);
            listen(CpuGame::default()).await;
            Ok(())
        }
    };

    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
