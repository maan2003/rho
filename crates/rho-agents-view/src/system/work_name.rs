//! A transcript's heading as the frame draws it, from what its work is
//! called ([`rho_agents_client::work_name`]).

use rho_agents_client::work_name::WorkName;
pub(super) use rho_agents_client::work_name::{distinct, tool_title};
use rho_chat::ui::sheet::Heading;

pub(super) fn transcript_heading(
    name: &WorkName,
    narrowed: bool,
    runtime: Option<&str>,
) -> Heading {
    let said = rho_agents_client::work_name::transcript_heading(name, narrowed, runtime);
    said.context
        .into_iter()
        .fold(Heading::new(said.title), Heading::context)
}
