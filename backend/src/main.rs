#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    merchmix_api::run().await
}
