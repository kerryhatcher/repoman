use rmcp::{ServiceExt, tool, tool_router, transport::stdio};

#[derive(Clone)]
struct Repoman;

#[tool_router(server_handler)]
impl Repoman {
    #[tool(description = "Return the repoman greeting")]
    fn greeting(&self) -> String {
        repoman_core::greeting().to_string()
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let service = Repoman.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
