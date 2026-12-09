use clap::Parser;

#[tokio::main]
async fn main() {
    let args = match teer::cli::Args::try_parse() {
        Ok(args) => args,
        // A hook never breaks its agent: `teer notify` with arguments
        // this teer does not know exits 0, as it does on each failure.
        Err(e) if e.use_stderr() && std::env::args().nth(1).as_deref() == Some("notify") => {
            if std::env::var_os("TEER_DEBUG").is_some() {
                eprintln!("teer notify: {e}");
            }
            return;
        }
        Err(e) => e.exit(),
    };
    if let Err(e) = teer::cli::run(args).await {
        eprintln!("teer: {e:#}");
        std::process::exit(1);
    }
}
