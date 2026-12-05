use rho_agent_types::AgentIdDomain;
use serde_json::json;

use super::*;

const BOT: u64 = 11;

fn agent(n: u64) -> AgentId {
    AgentId::from_counter(n, &AgentIdDomain(0)).unwrap()
}

/// A `message` event of the bot's queue: a message in `topic` of `stream`
/// from user 9, with the bot's flags on it.
fn message(stream: u64, topic: &str, mentioned: bool) -> Value {
    json!({
        "type": "message",
        "message": {
            "id": 100, "type": "stream", "sender_id": 9, "stream_id": stream,
            "subject": topic, "content": "hi", "display_recipient": "general",
        },
        "flags": if mentioned { json!(["mentioned"]) } else { json!([]) },
        "id": 3,
    })
}

fn reaction(user: u64, message: u64) -> Value {
    json!({"type": "reaction", "op": "add", "user_id": user, "message_id": message,
           "emoji_name": "tada", "emoji_code": "1f389", "reaction_type": "unicode_emoji", "id": 4})
}

async fn db() -> RhoDb {
    let db = RhoDb::in_memory();
    Routes::create_tables(&db).await;
    db
}

async fn hears(routes: &Routes<'_>, event: &Value) -> Option<AgentId> {
    routes
        .who_hears(event, BOT, false)
        .await
        .map(|(agent, _)| agent)
}

fn topic(stream: u64, name: &str) -> Topic {
    Topic {
        stream,
        name: name.to_owned(),
    }
}

#[tokio::test]
async fn a_mention_routes_its_topic_so_what_follows_arrives() {
    let db = db().await;
    let routes = Routes::of(&db);
    assert_eq!(hears(&routes, &message(3, "deploy", true)).await, None);
    routes
        .route_wide(Wide::Organization, agent(1), Mode::Mentions)
        .await;
    assert_eq!(hears(&routes, &message(3, "deploy", false)).await, None);
    assert_eq!(
        routes
            .who_hears(&message(3, "deploy", true), BOT, false)
            .await,
        Some((agent(1), topic(3, "deploy")))
    );
    assert_eq!(
        hears(&routes, &message(3, "deploy", false)).await,
        Some(agent(1))
    );
    // The same name in another stream is another topic.
    assert_eq!(hears(&routes, &message(4, "deploy", false)).await, None);
    assert_eq!(hears(&routes, &message(3, "deploy-2", false)).await, None);
}

#[tokio::test]
async fn a_streams_route_wins_over_the_organizations_and_modes_add_to_mentions() {
    let db = db().await;
    let routes = Routes::of(&db);
    routes
        .route_wide(Wide::Organization, agent(1), Mode::All)
        .await;
    routes
        .route_wide(Wide::Stream(5), agent(2), Mode::TopLevel)
        .await;
    assert_eq!(
        hears(&routes, &message(3, "a", false)).await,
        Some(agent(1))
    );
    // In stream 5, only a message that starts its topic, or a mention.
    assert_eq!(hears(&routes, &message(5, "b", false)).await, None);
    assert_eq!(
        routes.who_hears(&message(5, "b", false), BOT, true).await,
        Some((agent(2), topic(5, "b")))
    );
    // Hearing a topic's start does not route the topic: replies are not heard.
    assert_eq!(hears(&routes, &message(5, "b", false)).await, None);
    assert_eq!(hears(&routes, &message(5, "c", true)).await, Some(agent(2)));
    assert_eq!(routes.owner(Some(5), Some("c")), Some(agent(2)));
    assert_eq!(routes.owner(Some(5), Some("b")), Some(agent(2)));
    assert_eq!(routes.owner(Some(6), None), Some(agent(1)));
    assert_eq!(routes.owner(None, None), Some(agent(1)));
}

#[tokio::test]
async fn direct_messages_and_the_bots_own_posts_are_not_heard() {
    let db = db().await;
    let routes = Routes::of(&db);
    routes
        .route_wide(Wide::Organization, agent(1), Mode::All)
        .await;
    let mut direct = message(3, "", true);
    direct["message"]["type"] = json!("private");
    direct["message"]
        .as_object_mut()
        .unwrap()
        .remove("stream_id");
    assert_eq!(hears(&routes, &direct).await, None);
    let mut own = message(3, "deploy", true);
    own["message"]["sender_id"] = json!(BOT);
    assert_eq!(hears(&routes, &own).await, None);
    let mut other_bot = message(3, "deploy", false);
    other_bot["message"]["sender_id"] = json!(12);
    assert_eq!(hears(&routes, &other_bot).await, Some(agent(1)));
    for event in [
        json!({"type": "heartbeat"}),
        json!({"type": "subscription", "op": "add"}),
    ] {
        assert_eq!(hears(&routes, &event).await, None);
    }
}

#[tokio::test]
async fn a_reaction_to_a_post_goes_to_its_writer_with_where_the_post_is_now() {
    let db = db().await;
    let routes = Routes::of(&db);
    routes.route_topic(3, "deploy", agent(1)).await;
    // The topic keeps its route; the post's writer gets reactions to it.
    assert_eq!(routes.posted(50, 3, "deploy", agent(2)).await, agent(1));
    assert_eq!(routes.posted(51, 3, "new", agent(2)).await, agent(2));
    assert_eq!(routes.owner(Some(3), Some("new")), Some(agent(2)));
    assert_eq!(
        routes.who_hears(&reaction(9, 50), BOT, false).await,
        Some((agent(2), topic(3, "deploy")))
    );
    assert_eq!(hears(&routes, &reaction(BOT, 50)).await, None);
    assert_eq!(hears(&routes, &reaction(9, 49)).await, None);
    routes
        .moved((3, "deploy"), (4, "deploy"), &[49, 50], Moved::One)
        .await;
    assert_eq!(
        routes.who_hears(&reaction(9, 50), BOT, false).await,
        Some((agent(2), topic(4, "deploy")))
    );
}

#[tokio::test]
async fn a_topic_route_follows_its_topic_when_the_whole_topic_moves() {
    let db = db().await;
    let routes = Routes::of(&db);
    routes.route_topic(3, "deploy", agent(1)).await;
    routes.route_topic(3, "other", agent(2)).await;
    routes.route_topic(4, "taken", agent(3)).await;

    routes
        .moved((3, "deploy"), (3, "✔ deploy"), &[], Moved::All)
        .await;
    assert_eq!(
        hears(&routes, &message(3, "✔ deploy", false)).await,
        Some(agent(1))
    );
    assert_eq!(hears(&routes, &message(3, "deploy", false)).await, None);

    // One message moved: the route stays where the conversation is.
    routes
        .moved((3, "other"), (5, "other"), &[], Moved::One)
        .await;
    assert_eq!(routes.owner(Some(3), Some("other")), Some(agent(2)));
    assert_eq!(routes.owner(Some(5), Some("other")), None);

    // From a message on: the route covers both.
    routes
        .moved((3, "other"), (5, "split"), &[], Moved::Later)
        .await;
    assert_eq!(routes.owner(Some(3), Some("other")), Some(agent(2)));
    assert_eq!(routes.owner(Some(5), Some("split")), Some(agent(2)));

    // Into a topic with a route: that route stays.
    routes
        .moved((3, "✔ deploy"), (4, "taken"), &[], Moved::All)
        .await;
    assert_eq!(routes.owner(Some(4), Some("taken")), Some(agent(3)));
    assert_eq!(
        routes.all().topics,
        vec![
            ((3, "other".to_owned()), agent(2)),
            ((4, "taken".to_owned()), agent(3)),
            ((5, "split".to_owned()), agent(2)),
        ]
    );
}

#[tokio::test]
async fn routes_and_unroutes_list_as_they_are() {
    let db = db().await;
    let routes = Routes::of(&db);
    routes
        .route_wide(Wide::Organization, agent(1), Mode::Mentions)
        .await;
    routes
        .route_wide(Wide::Stream(7), agent(2), Mode::All)
        .await;
    routes.route_topic(7, "x", agent(3)).await;
    routes.unroute_wide(Wide::Organization).await;
    routes.unroute_topic(7, "x").await;
    assert_eq!(
        routes.all(),
        All {
            wide: vec![(Wide::Stream(7), agent(2), Mode::All)],
            topics: vec![],
        }
    );
    assert_eq!(routes.owner(Some(8), None), None);
}

#[tokio::test]
async fn a_topic_is_one_whatever_the_case_of_its_name() {
    let db = db().await;
    let routes = Routes::of(&db);
    routes.route_topic(3, "Release", agent(1)).await;
    // Zulip shows "release" as the same topic: the route hears it, and
    // gives the name the message has.
    assert_eq!(
        routes
            .who_hears(&message(3, "release", false), BOT, false)
            .await,
        Some((agent(1), topic(3, "release")))
    );
    assert_eq!(routes.owner(Some(3), Some("RELEASE")), Some(agent(1)));
    // A post in another case of the name keeps the topic's route.
    assert_eq!(routes.posted(60, 3, "rElease", agent(2)).await, agent(1));

    // Renamed whole, by a name in another case: the route moves.
    routes
        .moved((3, "RELEASE"), (3, "shipped"), &[60], Moved::All)
        .await;
    assert_eq!(routes.owner(Some(3), Some("Shipped")), Some(agent(1)));
    assert_eq!(routes.owner(Some(3), Some("release")), None);
    // Renamed in case only: the same topic, listed by its new name.
    routes
        .moved((3, "shipped"), (3, "Shipped"), &[], Moved::All)
        .await;
    assert_eq!(
        routes.all().topics,
        vec![((3, "Shipped".to_owned()), agent(1))]
    );
    routes.unroute_topic(3, "SHIPPED").await;
    assert_eq!(routes.all().topics, vec![]);
}

#[test]
fn topic_names_fold_as_postgres_upper_does() {
    let same = |a: &str, b: &str| TopicKey::of(a) == TopicKey::of(b);
    assert!(same("Straße", "STRAẞE"));
    assert!(same("Ärger", "ärger"));
    // UPPER maps one character to one: "ß" is not "SS", nor "ﬁ" "FI".
    assert!(!same("Straße", "STRASSE"));
    assert!(!same("ﬁx", "FIX"));
    assert!(!same("release", "release "));
}
