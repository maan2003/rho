//! Who in the workset hears a Zulip message, or a reaction to one of the
//! bot's posts: the Zulip side of what [`super::slack`] does for Slack
//! ([ARCH-agent-host](../../../specs/ARCH-agent-host.md#zulip)).
//!
//! Zulip's channels are streams, named here by id, and a thread is a topic
//! of a stream, named by the stream and the topic's name. A route gives
//! the organization, a stream or one topic to an agent; the most specific
//! route wins, and a topic route follows its topic when someone renames or
//! moves the whole topic. The database also keeps which agent wrote each
//! of the bot's posts, and where the post is now. Python polls the host's
//! Zulip events and asks [`Routes::who_hears`] which agent gets one.

use redb::TableDefinition;
use rho_agent_types::AgentId;
use rho_db::{RhoDb, Sen, SenValue};
use senax_encoder::{Decode, Encode};
use serde_json::Value;

pub(crate) use super::slack::Mode;

/// The organization and stream routes, each with the agent and what it
/// hears.
const WIDE: TableDefinition<Sen<Wide>, Sen<(AgentId, Mode)>> =
    TableDefinition::new("zulip_wide_routes");
/// `(stream, topic key)` to the agent that hears the whole topic, and the
/// topic's name as it was last routed or renamed.
const TOPICS: TableDefinition<(u64, &str), Sen<(AgentId, String)>> =
    TableDefinition::new("zulip_topic_routes");
/// The id of each of the bot's posts from an agent's notebook to that agent
/// and the post's stream and topic.
const POSTS: TableDefinition<u64, Sen<(AgentId, u64, String)>> =
    TableDefinition::new("zulip_posts");

/// A scope wider than a topic.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub(crate) enum Wide {
    Organization,
    Stream(u64),
}

/// Which topic of a stream a name is, as Zulip decides: Zulip finds a
/// topic by `subject__iexact`, which Postgres runs as `UPPER(a) =
/// UPPER(b)`, so "Release" and "release" are one topic. `UPPER` maps each
/// character to one character, and leaves alone one that has no
/// one-character upper case. Postgres in Zulip's docker image (musl) also
/// maps "ß" to "ẞ". Its tables differ from Unicode's on about a hundred
/// rarer characters, such as the circled letters, which it leaves alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TopicKey(String);

impl TopicKey {
    pub(crate) fn of(name: &str) -> Self {
        Self(
            name.chars()
                .map(|c| {
                    if c == 'ß' {
                        return 'ẞ';
                    }
                    let mut upper = c.to_uppercase();
                    match (upper.next(), upper.next()) {
                        (Some(upper), None) => upper,
                        _ => c,
                    }
                })
                .collect(),
        )
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

/// Where a message is: its stream and topic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Topic {
    pub stream: u64,
    pub name: String,
}

/// A Zulip message as routing reads it.
#[derive(Debug, PartialEq, Eq)]
struct Message<'a> {
    stream: u64,
    topic: &'a str,
    mentions_bot: bool,
}

impl<'a> Message<'a> {
    /// The message a `message` event delivers, if routing reads it: one in
    /// a stream, not from the bot. An edit comes as the message as edited,
    /// in the same shape (`rho.zulip` makes it). The bot's own flags on
    /// the message say whether it mentions the bot.
    fn of(event: &'a Value, bot: u64) -> Option<Self> {
        if event.get("type").and_then(Value::as_str) != Some("message") {
            return None;
        }
        let message = event.get("message")?;
        if message.get("type").and_then(Value::as_str) != Some("stream")
            || message.get("sender_id").and_then(Value::as_u64) == Some(bot)
        {
            return None;
        }
        let flags = event.get("flags").and_then(Value::as_array);
        Some(Self {
            stream: message.get("stream_id")?.as_u64()?,
            topic: message.get("subject")?.as_str()?,
            mentions_bot: flags.is_some_and(|flags| flags.iter().any(|flag| flag == "mentioned")),
        })
    }
}

/// A reaction as routing reads it, added or removed: someone's, not the
/// bot's. Its message id.
fn reaction(event: &Value, bot: u64) -> Option<u64> {
    if event.get("type").and_then(Value::as_str) != Some("reaction")
        || event.get("user_id").and_then(Value::as_u64) == Some(bot)
    {
        return None;
    }
    event.get("message_id")?.as_u64()
}

/// How much of a topic a move took, as Zulip's `propagate_mode` says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Moved {
    /// One message.
    One,
    /// A message and the ones after it.
    Later,
    /// The whole topic.
    All,
}

impl Moved {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "change_one" => Some(Self::One),
            "change_later" => Some(Self::Later),
            "change_all" => Some(Self::All),
            _ => None,
        }
    }
}

/// Every route of the workset, for `rho.zulip.routes()`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct All {
    pub wide: Vec<(Wide, AgentId, Mode)>,
    pub topics: Vec<((u64, String), AgentId)>,
}

pub(crate) struct Routes<'db> {
    db: &'db RhoDb,
}

impl<'db> Routes<'db> {
    /// Make the tables in the workset's database, if new. Once, when it
    /// opens.
    pub(crate) async fn create_tables(db: &RhoDb) {
        let mut write = db.write().await;
        write.open_table(WIDE);
        write.open_table(TOPICS);
        write.open_table(POSTS);
        write.commit();
    }

    /// The routes in `db`, the workset's database, whose tables exist.
    pub(crate) fn of(db: &'db RhoDb) -> Self {
        Self { db }
    }

    /// The agent a new message, or a reaction added to or removed from one
    /// of the bot's posts, goes to, if anyone hears it, with the topic it
    /// is in. `bot` is the bot's user id; `starts_topic` says whether the
    /// message is its topic's first, which Zulip's event does not say. A
    /// reaction goes to the agent that wrote the post. A topic route hears
    /// every message of its topic; otherwise the stream's route, else the
    /// organization's, hears mentions of the bot and what its mode adds,
    /// `top_level` being a message that starts a topic. A mention in a
    /// topic with no route routes the topic to the agent it goes to.
    pub(crate) async fn who_hears(
        &self,
        event: &Value,
        bot: u64,
        starts_topic: bool,
    ) -> Option<(AgentId, Topic)> {
        if let Some(post) = reaction(event, bot) {
            let read = self.db.read();
            let posts = read.open_table(POSTS);
            let (agent, stream, name) = posts.get(post)?.value().into_owned();
            return Some((agent, Topic { stream, name }));
        }
        let message = Message::of(event, bot)?;
        let topic = Topic {
            stream: message.stream,
            name: message.topic.to_owned(),
        };
        let key = TopicKey::of(message.topic);
        let key = (message.stream, key.as_str());
        let mut write = self.db.write().await;
        if let Some(route) = write.open_table(TOPICS).get(key) {
            return Some((route.value().into_owned().0, topic));
        }
        let (agent, mode) = {
            let wide = write.open_table(WIDE);
            let stream = wide.get(SenValue::owned(Wide::Stream(message.stream)));
            let route = match stream {
                Some(route) => route,
                None => wide.get(SenValue::owned(Wide::Organization))?,
            };
            route.value().into_owned()
        };
        let heard = message.mentions_bot
            || match mode {
                Mode::Mentions => false,
                Mode::TopLevel => starts_topic,
                Mode::All => true,
            };
        if !heard {
            return None;
        }
        if message.mentions_bot {
            write
                .open_table(TOPICS)
                .insert(key, SenValue::owned((agent, message.topic.to_owned())));
            write.commit();
        }
        Some((agent, topic))
    }

    /// Someone moved `messages` from `from` to `to`, `moved` saying how
    /// much of the topic went. Posts among them are where they went. When
    /// the whole topic went, its route goes with it; when it went from a
    /// message on, the conversation goes on in `to`, which the route then
    /// covers too. A route `to` has already stays.
    pub(crate) async fn moved(
        &self,
        from: (u64, &str),
        to: (u64, &str),
        messages: &[u64],
        moved: Moved,
    ) {
        let mut write = self.db.write().await;
        {
            let mut posts = write.open_table(POSTS);
            for &id in messages {
                let Some(post) = posts.get(id).map(|post| post.value().into_owned()) else {
                    continue;
                };
                posts.insert(id, SenValue::owned((post.0, to.0, to.1.to_owned())));
            }
        }
        if moved != Moved::One {
            let (from_key, to_key) = (TopicKey::of(from.1), TopicKey::of(to.1));
            let (from_key, to_key) = ((from.0, from_key.as_str()), (to.0, to_key.as_str()));
            let mut topics = write.open_table(TOPICS);
            let route = topics
                .get(from_key)
                .map(|route| route.value().into_owned().0);
            if let Some(agent) = route {
                if from_key == to_key {
                    // Renamed in case only: the same topic, by its new name.
                    topics.insert(to_key, SenValue::owned((agent, to.1.to_owned())));
                } else {
                    if topics.get(to_key).is_none() {
                        topics.insert(to_key, SenValue::owned((agent, to.1.to_owned())));
                    }
                    if moved == Moved::All {
                        topics.remove(from_key);
                    }
                }
            }
        }
        write.commit();
    }

    /// The agent of the most specific route that covers a topic, or with
    /// no topic a stream, or with neither the organization.
    pub(crate) fn owner(&self, stream: Option<u64>, topic: Option<&str>) -> Option<AgentId> {
        let read = self.db.read();
        if let (Some(stream), Some(topic)) = (stream, topic)
            && let Some(route) = read
                .open_table(TOPICS)
                .get((stream, TopicKey::of(topic).as_str()))
        {
            return Some(route.value().into_owned().0);
        }
        let wide = read.open_table(WIDE);
        stream
            .and_then(|stream| wide.get(SenValue::owned(Wide::Stream(stream))))
            .or_else(|| wide.get(SenValue::owned(Wide::Organization)))
            .map(|route| route.value().into_owned().0)
    }

    pub(crate) async fn route_wide(&self, scope: Wide, agent: AgentId, mode: Mode) {
        let mut write = self.db.write().await;
        write
            .open_table(WIDE)
            .insert(SenValue::owned(scope), SenValue::owned((agent, mode)));
        write.commit();
    }

    pub(crate) async fn route_topic(&self, stream: u64, topic: &str, agent: AgentId) {
        let mut write = self.db.write().await;
        write.open_table(TOPICS).insert(
            (stream, TopicKey::of(topic).as_str()),
            SenValue::owned((agent, topic.to_owned())),
        );
        write.commit();
    }

    /// `agent` wrote the bot's post `id` in `topic` of `stream`: reactions
    /// to it go to `agent`, and the topic is routed to `agent` unless it
    /// has a route. Returns the agent the topic routes to.
    pub(crate) async fn posted(
        &self,
        id: u64,
        stream: u64,
        topic: &str,
        agent: AgentId,
    ) -> AgentId {
        let mut write = self.db.write().await;
        write
            .open_table(POSTS)
            .insert(id, SenValue::owned((agent, stream, topic.to_owned())));
        let mut topics = write.open_table(TOPICS);
        let key = TopicKey::of(topic);
        let routed = topics
            .get((stream, key.as_str()))
            .map(|route| route.value().into_owned().0);
        let owner = routed.unwrap_or_else(|| {
            topics.insert(
                (stream, key.as_str()),
                SenValue::owned((agent, topic.to_owned())),
            );
            agent
        });
        drop(topics);
        write.commit();
        owner
    }

    pub(crate) async fn unroute_wide(&self, scope: Wide) {
        let mut write = self.db.write().await;
        write.open_table(WIDE).remove(SenValue::owned(scope));
        write.commit();
    }

    pub(crate) async fn unroute_topic(&self, stream: u64, topic: &str) {
        let mut write = self.db.write().await;
        write
            .open_table(TOPICS)
            .remove((stream, TopicKey::of(topic).as_str()));
        write.commit();
    }

    pub(crate) fn all(&self) -> All {
        let read = self.db.read();
        All {
            wide: read
                .open_table(WIDE)
                .iter()
                .map(|(scope, route)| {
                    let (agent, mode) = route.value().into_owned();
                    (scope.value().into_owned(), agent, mode)
                })
                .collect(),
            topics: read
                .open_table(TOPICS)
                .iter()
                .map(|(key, route)| {
                    let (stream, _) = key.value();
                    let (agent, name) = route.value().into_owned();
                    ((stream, name), agent)
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests;
