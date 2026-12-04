use anyhow::bail;
use rho_agent_hosts::protocol::{PlatformSecretsSet, PlatformStatus};

use crate::github::prompt_token;
use crate::{ZulipArgs, ZulipCommand, host_call};

pub(crate) async fn run(args: ZulipArgs) -> anyhow::Result<()> {
    match args.command {
        ZulipCommand::Init => init(args.runtime_dir).await,
    }
}

async fn init(runtime_dir: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    eprintln!(
        "This host acts as one Zulip bot: a generic bot an organization administrator creates \
         (Personal settings > Bots), subscribed to the channels it works in."
    );
    let site = prompt_token("Zulip organization URL (https://...): ")?;
    anyhow::ensure!(
        site.starts_with("https://") || site.starts_with("http://"),
        "a Zulip organization URL starts with https://"
    );
    let email = prompt_token("The bot's email (...-bot@...): ")?;
    anyhow::ensure!(email.contains('@'), "a Zulip bot email has an @");
    let key = prompt_token("The bot's API key: ")?;
    let paths = rho_rpc::protocol::RuntimePaths::resolve(runtime_dir)?;
    let call = PlatformSecretsSet {
        secrets: vec![
            ("ZULIP_SITE".to_owned(), site),
            ("ZULIP_EMAIL".to_owned(), email),
            ("ZULIP_API_KEY".to_owned(), key),
        ],
    };
    match host_call(&paths, call).await? {
        PlatformStatus {
            running: true,
            detail,
        } => {
            eprintln!("Zulip configured: {detail}");
            Ok(())
        }
        PlatformStatus { detail, .. } => bail!(detail),
    }
}
