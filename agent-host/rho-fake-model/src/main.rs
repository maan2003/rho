use std::net::SocketAddr;

use clap::Parser;
use rho_fake_model::{FakeModel, FakeModelConfig, Scenario, TimingMode};

#[derive(Parser)]
#[command(
    name = "rho-fake-model",
    about = "Deterministic OpenAI and Anthropic protocol server for Rho QA"
)]
struct Args {
    #[arg(long, default_value_t = 0)]
    seed: u64,
    #[arg(long, value_enum, default_value_t)]
    scenario: Scenario,
    #[arg(long, default_value = "127.0.0.1:0")]
    bind: SocketAddr,
    #[arg(long)]
    wall_clock_timing: bool,
    /// Disable injected terminal faults for throughput/proof runs.
    #[arg(long)]
    no_faults: bool,
    /// Report a weekly allowance on Responses WebSocket turns.
    #[arg(long)]
    report_allowance: bool,
    /// Sequential tool exchanges in the real-tool-rounds scenario.
    #[arg(long, default_value_t = rho_fake_model::REAL_TOOL_ROUNDS)]
    rounds: usize,
    /// A file whose text is the words of every final answer.
    #[arg(long)]
    reply_file: Option<std::path::PathBuf>,
    /// A file of Python the final exec call runs in place of sending the
    /// answer; `{thread}` in it is the thread's number.
    #[arg(long)]
    code_file: Option<std::path::PathBuf>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let mut config = FakeModelConfig::seeded(args.seed);
    config.bind = args.bind;
    config.scenario = args.scenario;
    config.real_tool_rounds = args.rounds;
    config.report_allowance = args.report_allowance;
    config.reply = args.reply_file.map(std::fs::read_to_string).transpose()?;
    config.code = args.code_file.map(std::fs::read_to_string).transpose()?;
    if args.wall_clock_timing || args.scenario == Scenario::SlowTrickle {
        config.timing.mode = TimingMode::Timed;
    }
    if args.no_faults {
        config.distribution.rate_limit_bps = 0;
        config.distribution.usage_limit_bps = 0;
        config.distribution.overload_bps = 0;
        config.distribution.disconnect_bps = 0;
    }
    let model = FakeModel::start(config).await?;
    println!(
        "{}",
        serde_json::json!({
            "ready": true,
            "openai_base_url": model.openai_base_url(),
            "anthropic_base_url": model.anthropic_base_url(),
            "pid": std::process::id(),
        })
    );
    tokio::signal::ctrl_c().await?;
    model.shutdown().await
}
