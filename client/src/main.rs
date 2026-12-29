use gateway_client::{ClientError, Transcript, load_env, log_directory, read_config};

#[tokio::main]
async fn main() {
    let code = match run().await {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    };
    std::process::exit(code);
}

async fn run() -> Result<(), ClientError> {
    let gateway = gateway_client::gateway_binary(None)?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        for name in gateway_client::list_tool_names(&gateway).await? {
            println!("{name}");
        }
        return Ok(());
    }
    load_env()?;
    let log = Transcript::create(&log_directory()?)?;
    let outcome = async {
        let settings = read_config()?;
        let prompt = args.join(" ");
        gateway_client::run_prompt(&gateway, &prompt, &settings.api_key, settings.tries, &log).await
    }
    .await;
    match outcome {
        Ok(text) => {
            println!("{text}");
            print_log_path(&log);
            Ok(())
        }
        Err(error) => {
            print_log_path(&log);
            Err(error)
        }
    }
}

fn print_log_path(log: &Transcript) {
    if log.path().is_file()
        && log
            .path()
            .metadata()
            .map(|meta| meta.len() > 0)
            .unwrap_or(false)
    {
        eprintln!("{}", log.path().display());
    }
}
