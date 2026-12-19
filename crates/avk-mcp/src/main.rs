//! `avk-mcp` CLI binary — Avalokite (观世音) MCP JSON-RPC 2.0 server.
//!
//! Usage:
//!   avk-mcp [--stdio] [--tier readonly|manage|admin] [--tools <csv>] [--pumen-url http://127.0.0.1:17890]
//!   avk-mcp --http 17891 [--tier readonly|manage|admin] [--tools <csv>] [--pumen-url http://127.0.0.1:17890]
//!   avk-mcp --list-tools [--tools <csv>]

use avk_core::APP_VERSION;
use avk_mcp::{
    list_tools_summary, parse_permission_tier, parse_tool_filter, run_stdio, start_http_server,
    tier_label, McpConfig, McpServer,
};
use avk_runtime::AvalokiteRuntime;
use clap::Parser;
use std::path::PathBuf;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "avk-mcp",
    version = APP_VERSION,
    about = "Avalokite (观世音) Model Context Protocol (MCP) JSON-RPC 2.0 server"
)]
struct Args {
    /// Serve line-delimited JSON-RPC 2.0 over stdin/stdout (default transport).
    #[arg(long, conflicts_with = "http")]
    stdio: bool,

    /// Serve JSON-RPC 2.0 over loopback HTTP at http://127.0.0.1:<PORT>/mcp.
    #[arg(long, value_name = "PORT")]
    http: Option<u16>,

    /// Permission tier gate: readonly | manage | admin (default: manage).
    #[arg(long, default_value = "manage", value_name = "TIER")]
    tier: String,

    /// Comma-separated tool names, prefixes (e.g. avk_page_*), or group aliases
    /// (core,agent,extract,fast,bidi,script,proxy,geek) to expose via tools/list and tools/call.
    #[arg(long, value_name = "CSV")]
    tools: Option<String>,

    /// Print JSON catalog of matching MCP tool names, tiers, and annotations and exit 0.
    #[arg(long)]
    list_tools: bool,

    /// Proxy tool calls to a running loopback Pumen daemon instead of opening local storage.
    #[arg(long, value_name = "URL")]
    pumen_url: Option<String>,

    /// Override Avalokite local data directory (ignored when --pumen-url is set).
    #[arg(long, value_name = "PATH")]
    data_dir: Option<PathBuf>,
}

#[tokio::main]
async fn main() {
    // Route all diagnostic logs strictly to stderr so stdio MCP framing stays pure.
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let args = Args::parse();

    let allowed_tools = args
        .tools
        .as_deref()
        .map(parse_tool_filter)
        .unwrap_or_default();

    if args.list_tools {
        let summary = list_tools_summary(&allowed_tools);
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).unwrap_or_else(|_| "{}".to_string())
        );
        std::process::exit(0);
    }

    let tier = match parse_permission_tier(&args.tier) {
        Ok(t) => t,
        Err(msg) => {
            eprintln!("error: {msg}");
            std::process::exit(2);
        }
    };

    let config = McpConfig { allowed_tools };

    let server = if let Some(ref url) = args.pumen_url {
        if let Err(msg) = avk_mcp::parse_loopback_http_url(url, "/pumen") {
            eprintln!("error: invalid --pumen-url: {msg}");
            std::process::exit(2);
        }
        Arc::new(McpServer::new_remote_with_config(url.clone(), tier, config))
    } else {
        let (default_data, kernels_dir, hook_dll) = AvalokiteRuntime::default_paths();
        let data_root = args.data_dir.unwrap_or(default_data);
        let rt = match AvalokiteRuntime::open(data_root, kernels_dir, hook_dll) {
            Ok(rt) => rt,
            Err(e) => {
                eprintln!("error: failed to initialize Avalokite runtime: {e}");
                std::process::exit(1);
            }
        };
        Arc::new(McpServer::new_local_with_config(rt, tier, config))
    };

    let result = if let Some(port) = args.http {
        match start_http_server(server.clone(), port).await {
            Ok((actual_port, handle)) => {
                eprintln!(
                    "Avalokite MCP HTTP server v{} ready on http://127.0.0.1:{}/mcp (tier={})",
                    APP_VERSION,
                    actual_port,
                    tier_label(tier)
                );
                let _ = tokio::signal::ctrl_c().await;
                handle.abort();
                Ok(())
            }
            Err(e) => Err(e),
        }
    } else {
        let _ = args.stdio;
        run_stdio(server).await
    };

    if let Err(e) = result {
        eprintln!("error: MCP server terminated: {e}");
        std::process::exit(1);
    }
}
