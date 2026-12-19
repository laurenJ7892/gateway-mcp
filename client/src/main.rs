use gateway_client::ClientError;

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
    let text = args.join(" ");
    let result = gateway_client::count_words(&gateway, &text).await?;
    println!("{result}");
    Ok(())
}
