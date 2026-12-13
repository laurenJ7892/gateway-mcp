use std::env;
use std::path::PathBuf;
use std::time::Duration;

use gateway_server::Gateway;
use gateway_server::grants;
use gateway_server::pins::{self, default_pins_path};
use gateway_server::tools::builtin_tools;
use rmcp::ServiceExt;
use rmcp::transport::stdio;

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let code = if args.is_empty() {
        match serve().await {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("{error}");
                1
            }
        }
    } else if args.len() == 1 && matches!(args[0].as_str(), "submit" | "grant" | "bind" | "clear") {
        grants::run_command(&args[0])
    } else {
        accept_command(&args)
    };
    std::process::exit(code);
}

async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let request_file = env::var("GATEWAY_USER_REQUEST_FILE").unwrap_or_default();
    if request_file.is_empty() {
        eprintln!(
            "GATEWAY_USER_REQUEST_FILE is unset. Start the server with .cursor/run-gateway-mcp.sh."
        );
        std::process::exit(1);
    }
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .with_level(false)
        .without_time()
        .with_max_level(tracing::Level::INFO)
        .init();
    let mut gateway = Gateway::new(default_pins_path());
    if let Ok(raw) = env::var("GATEWAY_TOOL_DELAY_MS") {
        if let Ok(millis) = raw.parse::<u64>() {
            gateway.tool_delay = Duration::from_millis(millis);
        }
    }
    let running = gateway.serve(stdio()).await?;
    running.waiting().await?;
    Ok(())
}

fn accept_command(args: &[String]) -> i32 {
    let mut pins = default_pins_path();
    let mut names = Vec::new();
    let mut saw_accept = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--pins" => {
                index += 1;
                if index >= args.len() {
                    eprintln!("usage: gateway [--pins PATH] accept NAME...");
                    return 2;
                }
                pins = PathBuf::from(&args[index]);
            }
            "accept" => saw_accept = true,
            other if saw_accept => names.push(other.to_string()),
            _ => {
                eprintln!("usage: gateway [--pins PATH] accept NAME...");
                return 2;
            }
        }
        index += 1;
    }
    if !saw_accept || names.is_empty() {
        eprintln!("usage: gateway [--pins PATH] accept NAME...");
        return 2;
    }
    let report = pins::accept(&pins, &names, &builtin_tools());
    for line in &report.lines {
        println!("{line}");
    }
    for error in &report.errors {
        eprintln!("{error}");
    }
    report.code
}
