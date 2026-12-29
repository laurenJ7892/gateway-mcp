use gateway_client::{ClientError, Transcript, load_env, log_directory, read_config};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        if let Err(error) = load_env() {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    let code = match runtime.block_on(run(args)) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    };
    std::process::exit(code);
}

async fn run(args: Vec<String>) -> Result<(), ClientError> {
    let gateway = gateway_client::gateway_binary(None)?;
    if args.is_empty() {
        for name in gateway_client::list_tool_names(&gateway).await? {
            println!("{name}");
        }
        return Ok(());
    }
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
