#[tokio::main]
async fn main() {
    if let Err(e) = ibex::cli::run_main().await {
        eprintln!("goat error: {e}");
        std::process::exit(1);
    }
}
