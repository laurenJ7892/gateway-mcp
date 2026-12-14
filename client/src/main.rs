use gateway_client::ClientError;

#[tokio::main]
async fn main() {
    let code = match run().await {
        Ok(names) => {
            for name in names {
                println!("{name}");
            }
            0
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    };
    std::process::exit(code);
}

async fn run() -> Result<Vec<String>, ClientError> {
    let gateway = gateway_client::gateway_binary(std::env::args().nth(1))?;
    gateway_client::list_tool_names(&gateway).await
}
