use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gateway_server::Gateway;
use gateway_server::grants;
use gateway_server::pins;
use gateway_server::tools::builtin_tools;
use rmcp::ServiceExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

struct Config {
    pins: PathBuf,
    request_file: Option<PathBuf>,
}

impl Config {
    fn load() -> Self {
        Self {
            pins: pins_path(),
            request_file: request_file_value(env::var("GATEWAY_USER_REQUEST_FILE")),
        }
    }

    fn request_path(&self) -> PathBuf {
        self.request_file
            .clone()
            .unwrap_or_else(grants::default_request_path)
    }
}

fn request_file_value(raw: Result<String, env::VarError>) -> Option<PathBuf> {
    raw.ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn pins_path() -> PathBuf {
    let mut starts = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            starts.push(dir.to_path_buf());
        }
    }
    if let Ok(cwd) = env::current_dir() {
        starts.push(cwd);
    }
    for start in starts {
        if let Some(path) = nearest_pins(&start) {
            return path;
        }
    }
    PathBuf::from("pins.json")
}

fn nearest_pins(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(current) = dir {
        let candidate = current.join("pins.json");
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = current.parent();
    }
    None
}

#[tokio::main]
async fn main() {
    let config = Config::load();
    let args: Vec<String> = env::args().skip(1).collect();
    let code = if args.is_empty() {
        match serve(&config).await {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("{error}");
                1
            }
        }
    } else if args.len() == 1 && matches!(args[0].as_str(), "submit" | "grant" | "bind" | "clear") {
        grants::run_command(&args[0], &config.request_path())
    } else {
        accept_command(&args, &config)
    };
    std::process::exit(code);
}

async fn serve(config: &Config) -> Result<(), Box<dyn std::error::Error>> {
    let Some(request_file) = config.request_file.clone() else {
        eprintln!(
            "GATEWAY_USER_REQUEST_FILE is unset. Start the server with .cursor/run-gateway-mcp.sh."
        );
        std::process::exit(1);
    };
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .with_level(false)
        .without_time()
        .with_max_level(tracing::Level::INFO)
        .init();
    let mut gateway = Gateway::new(config.pins.clone());
    gateway.request_file = Some(request_file);
    if let Ok(raw) = env::var("GATEWAY_TOOL_DELAY_MS") {
        if let Ok(millis) = raw.parse::<u64>() {
            gateway.tool_delay = Duration::from_millis(millis);
        }
    }
    let running = gateway.serve(guarded_stdio()).await?;
    running.waiting().await?;
    Ok(())
}

fn guarded_stdio() -> (tokio::io::DuplexStream, tokio::io::DuplexStream) {
    let (server_read, mut stdin_forward) = tokio::io::duplex(1024 * 1024);
    let (stdout_forward, mut server_write) = tokio::io::duplex(1024 * 1024);
    let stdout = Arc::new(Mutex::new(tokio::io::stdout()));

    let stdout_from_server = Arc::clone(&stdout);
    tokio::spawn(async move {
        let mut buf = vec![0; 8192];
        loop {
            match server_write.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut out = stdout_from_server.lock().await;
                    if out.write_all(&buf[..n]).await.is_err() || out.flush().await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    let stdout_from_filter = Arc::clone(&stdout);
    tokio::spawn(async move {
        let mut stdin = BufReader::new(tokio::io::stdin());
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if let Some(error) = nesting_error(&line) {
                let mut out = stdout_from_filter.lock().await;
                if out.write_all(error.as_bytes()).await.is_err() || out.flush().await.is_err() {
                    break;
                }
                continue;
            }
            if stdin_forward.write_all(line.as_bytes()).await.is_err()
                || stdin_forward.flush().await.is_err()
            {
                break;
            }
        }
    });

    (server_read, stdout_forward)
}

fn nesting_error(line: &str) -> Option<String> {
    let payload = line.trim_end_matches(['\r', '\n']);
    if payload.is_empty() {
        return None;
    }
    let error = serde_json::from_str::<Value>(payload).err()?;
    let message = error.to_string();
    if !(message.contains("recursion limit exceeded")
        || message.contains("unsupported nesting of RawValue"))
    {
        return None;
    }
    let body = json!({
        "jsonrpc": "2.0",
        "error": {
            "code": -32700,
            "message": message,
        },
        "id": null,
    });
    Some(format!("{body}\n"))
}

fn accept_command(args: &[String], config: &Config) -> i32 {
    let mut pins = config.pins.clone();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_file_keeps_a_path_and_drops_an_empty_value() {
        assert_eq!(
            request_file_value(Ok("/tmp/gateway-request-path".to_string())),
            Some(PathBuf::from("/tmp/gateway-request-path"))
        );
        assert_eq!(request_file_value(Ok(String::new())), None);
        assert_eq!(request_file_value(Err(env::VarError::NotPresent)), None);
    }

    #[test]
    fn pins_path_finds_the_repo_file() {
        let path = pins_path();
        assert!(path.is_file(), "{}", path.display());
        assert!(path.ends_with("pins.json"));
    }

    #[test]
    fn nesting_error_reports_recursion_limit() {
        let nested = format!("{}1{}", "[".repeat(129), "]".repeat(129));
        let error = nesting_error(&nested).expect("deep arrays");
        assert!(error.contains("recursion limit exceeded"), "{error}");
        assert!(error.contains("\"code\":-32700"), "{error}");
    }

    #[test]
    fn nesting_error_reports_raw_value_nesting() {
        let payload = raw_value_nesting(2);
        let error = nesting_error(&payload).expect("nested RawValue");
        assert!(error.contains("unsupported nesting of RawValue"), "{error}");
        assert!(error.contains("\"code\":-32700"), "{error}");
    }

    #[test]
    fn nesting_error_forwards_ordinary_json() {
        assert_eq!(nesting_error("{\"jsonrpc\":\"2.0\",\"id\":1}"), None);
        assert_eq!(nesting_error("not json"), None);
        assert_eq!(nesting_error(""), None);
    }

    fn raw_value_nesting(layers: usize) -> String {
        let mut nested = "1".to_string();
        for _ in 0..layers {
            let inner = format!("{}{nested}{}", "[".repeat(120), "]".repeat(120));
            let escaped = inner.replace('\\', "\\u005c").replace('"', "\\u0022");
            nested = format!(r#"{{"$serde_json::private::RawValue":"{escaped}"}}"#);
        }
        nested
    }
}
