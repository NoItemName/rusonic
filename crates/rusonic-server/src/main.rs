//! rusonic-server: binario del servidor. Solo delega en la fachada `Server`.

#[tokio::main]
async fn main() {
    let addr = std::env::var("RUSONIC_LISTEN").unwrap_or_else(|_| "0.0.0.0:4040".into());
    if let Err(e) = rusonic_server::Server::run(&addr).await {
        eprintln!("rusonic-server: {e}");
        std::process::exit(1);
    }
}
