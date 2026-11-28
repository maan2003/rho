//! Dealing: what the dealer hands the user next, what the user says back,
//! and the lamp and chime that say something is waiting.
//!
//! The frame holds no queue. Every pull ranks the world as it stands
//! (`rho_dealer::rank`) over the claims every system makes, passes over
//! the card in view, and opens the top of the rest. A verdict is a fact
//! in the ledger, said once and synced; `space u` takes the last one
//! back by retracting that fact.

use std::collections::BTreeSet;

use gpui::{Context, Window};
use jiff::{Timestamp, Zoned};
use rho_dealer::facts::Seen;
use rho_dealer::rank::{CardKind, Hand, Sources, Trace};
use rho_dealer::{Address, Card, Claim};
use rho_window::style::StyleClass;

use crate::attention::{Attention, Takeback, Undo, Verdict, Write, journal_verdict};
use crate::awake::Awake;
use crate::desk::{HostsAway, desk_rows};
use crate::focus::DealerFocus;
use crate::frame::Frame;
use crate::phone::Layout;
use crate::system::Project;
use crate::when::{SnoozeUnit, snooze_said, snooze_target};

/// The lamp and the chime, as last evaluated.
#[derive(Default)]
pub(crate) struct Signals {
    pub lamp_on: bool,
    /// The cards above the chime line as of the last evaluation, wherever
    /// the reader was; `None` before the first, which rings for nothing.
    /// The chime rings for a card that crosses the line, once.
    above_chime: Option<BTreeSet<Address>>,
    scheduled: bool,
    /// Ranks again when the hand next changes with nobody touching
    /// anything, such as a card's words saying another age.
    next_change: Option<gpui::Task<()>>,
    /// The ranking as of the last change: what the status line, Desk and
    /// a verdict read. Ranking asks every system for its claims and walks
    /// every host's chat, so it happens once per change, never per draw.
    pub hand: Hand,
    /// When the window slept, so the chime counts only waiting the user
    /// could have noticed.
    pub(crate) awake: Awake,
}

impl Frame {
    /// Everything every system says wants the user, as it stands.
    fn claims(&self, trace: Option<&mut Trace>, cx: &gpui::App) -> Vec<Claim> {
        let now = Timestamp::now();
        let mut claims = Vec::new();
        let mut trace = trace;
        for system in &self.systems {
            claims.extend(system.claims(&self.attention.marks, now, trace.as_deref_mut(), cx));
        }
        claims
    }

    /// What an address is called and where it is, from the system that
    /// owns it.
    pub fn name_of(&self, address: &Address, cx: &gpui::App) -> Option<(String, String)> {
        self.systems
            .iter()
            .find(|system| system.opens(address, cx))
            .and_then(|system| system.name(address, &self.attention.marks, cx))
    }

    /// The project `address` is in, or is, from the system that keeps
    /// projects.
    pub fn project_of(&self, address: &Address, cx: &gpui::App) -> Option<Project> {
        self.systems
            .iter()
            .find_map(|system| system.project(address, cx))
    }

    /// The host `address` lives on, from the system that owns it.
    pub(crate) fn host_of(
        &self,
        address: &Address,
        cx: &gpui::App,
    ) -> Option<rho_agent_hosts::HostId> {
        self.systems
            .iter()
            .find(|system| system.opens(address, cx))
            .and_then(|system| system.host(address, cx))
    }

    /// The screen that shows `address` as one of its lines, from the
    /// system that owns it.
    pub fn shown_in(&self, address: &Address, cx: &gpui::App) -> Option<Address> {
        self.systems
            .iter()
            .find(|system| system.opens(address, cx))
            .and_then(|system| system.shown_in(address, cx))
    }

    fn with_sources<R>(
        &self,
        trace: Option<&mut Trace>,
        cx: &gpui::App,
        read: impl FnOnce(&Sources<'_>) -> R,
    ) -> R {
        let claims = self.claims(trace, cx);
        let sources = Sources {
            claims: &claims,
            marks: &self.attention.marks,
            skips: &self.attention.skips,
        };
        read(&sources)
    }

    /// Ranks everything now. The result is kept as [`Signals::hand`] by
    /// whoever asked, so the next reader needs no rank of its own.
    fn rank(&self, cx: &gpui::App) -> Hand {
        let now = Zoned::now();
        self.with_sources(None, cx, |sources| rho_dealer::rank::rank(sources, &now))
    }

    /// The cards of `hand` that the dealer focus lets deal, in its order.
    fn dealable(&self, hand: &Hand, cx: &gpui::App) -> Hand {
        let now = Timestamp::now();
        Hand {
            cards: hand
                .cards
                .iter()
                .filter(|card| self.focus_admits(card, now, cx))
                .cloned()
                .collect(),
            next_change: hand.next_change,
        }
    }

    /// Whether the dealer focus lets `card` deal and signal.
    fn focus_admits(&self, card: &Card, now: Timestamp, cx: &gpui::App) -> bool {
        let project = self.project_of(&card.address, cx);
        self.dealer_focus.admits(
            &card.address,
            project.as_ref().map(|project| &project.address),
            now,
        )
    }

    /// The ranking as of the last change.
    pub fn hand(&self) -> &Hand {
        &self.signals.hand
    }

    /// The ranking with everything it weighed, into the journal.
    pub(crate) fn journal_deal(&self, dealt: Option<&Address>, cx: &gpui::App) {
        let now = Zoned::now();
        let mut trace = Trace::default();
        let (hand, trace) = self.with_sources(Some(&mut trace), cx, |sources| {
            rho_dealer::rank::rank_traced(sources, &now, Trace::default())
        });
        rho_journal::record(rho_journal::Event::Deal {
            trigger: rho_journal::DealTrigger::Pull,
            occurred_at: now.timestamp().to_string(),
            zone: now.time_zone().iana_name().unwrap_or("unnamed").to_owned(),
            dealt: dealt.map(journal_card),
            hand: hand
                .cards
                .iter()
                .map(|card| rho_journal::DealtCard {
                    card: journal_card(&card.address),
                    kind: journal_kind(&card.address),
                    priority: card.priority,
                    label: card.label.clone(),
                    title: card.title.clone(),
                    context: card.context.clone(),
                    cursor: card.cursor.clone(),
                    skipped: card.skipped,
                })
                .collect(),
            weighed: trace
                .nodes
                .into_iter()
                .map(|(address, weighed)| rho_journal::WeighedNode {
                    card: journal_card(&address),
                    outcome: weighed.outcome,
                    inputs: weighed
                        .inputs
                        .into_iter()
                        .map(|(key, value)| rho_journal::Input {
                            key: key.to_owned(),
                            value,
                        })
                        .collect(),
                    parts: weighed.parts,
                })
                .collect(),
            next_change: hand.next_change.map(|at| at.to_string()),
        });
    }

    /// The card for an address: its card in the hand, or the address
    /// itself when the hand holds none, because reading a thing can be
    /// what quiets it and a verdict on what is on screen still lands.
    pub fn card_for(&self, address: &Address, cx: &gpui::App) -> Card {
        if let Some(card) = self
            .hand()
            .cards
            .iter()
            .find(|card| &card.address == address)
        {
            return card.clone();
        }
        let (title, context) = self
            .name_of(address, cx)
            .unwrap_or_else(|| (address.key().to_owned(), String::new()));
        Card {
            address: address.clone(),
            title,
            context,
            label: String::new(),
            kind: CardKind::Other,
            priority: f64::NEG_INFINITY,
            cursor: String::new(),
            seen: Seen::Whole,
            skipped: false,
        }
    }

    /// What the echo line calls a card: a note by its first line, anything
    /// else by the name its system gives it, and by the card's title
    /// when its system names nothing.
    fn called(&self, address: &Address, cx: &gpui::App) -> String {
        match self.attention.marks.get(address).title() {
            "" => self
                .name_of(address, cx)
                .map(|(name, _)| name)
                .unwrap_or_else(|| self.card_for(address, cx).title),
            title => title.to_owned(),
        }
    }

    /// What a verdict settles: what the reader has seen of the card, or
    /// the whole of a card that does not wait, such as a thread muted
    /// before it asks.
    fn seen(&self, address: &Address, cx: &gpui::App) -> Seen {
        self.card_seen(address, cx).unwrap_or(Seen::Whole)
    }

    /// Says `writes`, and returns what takes them back.
    pub fn write_marks(&mut self, writes: Vec<Write>, cx: &mut Context<Self>) -> Vec<Takeback> {
        if writes.is_empty() {
            return Vec::new();
        }
        let (takeback, touched) = self.attention.say(writes);
        self.marks_moved(touched, cx);
        takeback
    }

    pub(crate) fn marks_moved(&mut self, touched: BTreeSet<Address>, cx: &mut Context<Self>) {
        if touched.is_empty() {
            return;
        }
        for system in self.systems.clone() {
            system.marks_moved(&touched, cx);
        }
        self.systems_changed(cx);
    }

    /// A verdict on `address`, said in `verb`'s words. The surface showing
    /// the card closes and the next is dealt; a row on Desk stays where
    /// the reader is, and so does a screen that was no waiting card, such
    /// as a note the user sets a reminder on.
    pub fn verdict(
        &mut self,
        address: &Address,
        verdict: Verdict,
        verb: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::debug!(address = %address, ?verdict, "verdict");
        let waited = self.waits(address);
        let called = self.called(address, cx);
        let seen = self.seen(address, cx);
        let fact = Attention::fact(address, &verdict, seen);
        let takeback = self.write_marks(vec![Write::Fact(fact)], cx);
        let journal = journal_verdict(&verdict);
        self.undo.push(Undo {
            verb: verb.clone(),
            takeback,
            address: address.clone(),
            verdict: journal.clone(),
        });
        self.attention.skips.clear(address);
        rho_journal::record(rho_journal::Event::Dealer {
            card: journal_card(address),
            kind: journal_kind(address),
            verdict: journal,
            occurred_at: Timestamp::now().to_string(),
            skip_until: None,
        });
        let said = format!("{verb}: {called}");
        if matches!(verdict, Verdict::Unmute) || !waited {
            self.echo(&said, StyleClass::SystemInfo, cx);
            self.systems_changed(cx);
            return;
        }
        let empty_first = matches!(verdict, Verdict::Done)
            && Layout::of(window.viewport_size().width) == Layout::Phone;
        self.put_away(address, said, empty_first, window, cx);
    }

    /// `address` was answered by the system that owns it, such as a push
    /// the user approved, and the echo line says `said`. As after a
    /// verdict, the screen showing it closes and the next card is dealt; a
    /// row on Desk stays where the reader is. Nothing is written to the
    /// ledger, so there is nothing to undo.
    pub fn answered(
        &mut self,
        address: &Address,
        said: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attention.skips.clear(address);
        self.put_away(address, said, false, window, cx);
    }

    /// Says `said`, and when the screen in view is the card at `address`,
    /// closes it and deals the next. The last card put away says the deal
    /// is empty too, after `said` or, when `empty_first`, before it.
    fn put_away(
        &mut self,
        address: &Address,
        said: String,
        empty_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.own_card(cx).as_ref() != Some(address) {
            self.echo(&said, StyleClass::SystemInfo, cx);
            self.systems_changed(cx);
            return;
        }
        self.close_current(window, cx);
        // The answer and what comes of it, on one line.
        match self.deal_next(None, window, cx) {
            true => self.echo(&said, StyleClass::SystemInfo, cx),
            false => {
                let nothing = self.nothing_waits(cx);
                let words = match empty_first {
                    true => format!("{nothing} · {said}"),
                    false => format!("{said} · {nothing}"),
                };
                self.echo(&words, StyleClass::SystemInfo, cx);
            }
        }
    }

    /// `space u`: the last verdict, taken back.
    pub fn undo_verdict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(undo) = self.undo.pop() else {
            self.echo("nothing to undo", StyleClass::SystemInfo, cx);
            return;
        };
        let Undo {
            verb,
            takeback,
            address,
            verdict,
        } = undo;
        self.write_marks(takeback.into_iter().map(Takeback::write).collect(), cx);
        self.attention.skips.clear(&address);
        let called = self.called(&address, cx);
        rho_journal::record(rho_journal::Event::VerdictUndone {
            card: journal_card(&address),
            verdict,
        });
        self.echo(
            &format!("undid {verb}: {called}"),
            StyleClass::SystemInfo,
            cx,
        );
        if !self.current_surface().inspects_card(cx) {
            self.open(address, window, cx);
        }
        self.systems_changed(cx);
    }

    /// One pull: rank everything, pass over the card in view, and open
    /// the most important of the rest. Nothing is retained, so two pulls
    /// in a row see the same world and the skip is what moves them on.
    /// With nothing to deal, Desk opens and the echo line says so. The
    /// card in view that is all that waits stays, unskipped: passing over
    /// it would only deal it again.
    pub fn pull_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A quiet holds every card until it ends: `space-j` shows Desk and
        // says how long is left, and skips nothing.
        if let Some(quiet) = self.dealer_focus.quiet_left(Timestamp::now()) {
            if !self.desk_in_view() {
                self.open_desk(window, cx);
            }
            return self.echo(&quiet, StyleClass::SystemInfo, cx);
        }
        let in_view = self.card_in_view(cx);
        let hand = self.dealable(&self.rank(cx), cx);
        let held = in_view
            .as_ref()
            .and_then(|address| hand.cards.iter().find(|card| &card.address == address))
            .cloned();
        if let Some(held) = &held
            && hand.top(Some(&held.address)).is_none()
        {
            let called = self.called(&held.address, cx);
            self.echo(
                &format!("only waiting card: {called}"),
                StyleClass::SystemInfo,
                cx,
            );
            return;
        }
        // Reading a card and pulling again is what a skip is: the card is
        // still owed, it is just not what to look at next.
        let skipped = held.map(|held| {
            let now = Timestamp::now();
            self.attention
                .skips
                .skip(held.address.clone(), held.cursor.clone(), now);
            rho_journal::record(rho_journal::Event::Dealer {
                card: journal_card(&held.address),
                kind: journal_kind(&held.address),
                verdict: rho_journal::DealerVerdict::Skip,
                occurred_at: now.to_string(),
                skip_until: Some((now + rho_dealer::curve::SKIP_HOLD).to_string()),
            });
            self.called(&held.address, cx)
        });
        let words = match self.deal_next(in_view, window, cx) {
            true => skipped.map(|called| format!("skipped: {called}")),
            false => Some(self.nothing_waits(cx)),
        };
        if let Some(words) = words {
            self.echo(&words, StyleClass::SystemInfo, cx);
        }
    }

    /// Whether a card opened. An explicit pull passes over its open card,
    /// which it has already skipped; a verdict already put that card away
    /// and passes over nothing else. Empty lands on Desk, since there is
    /// nothing to deal.
    fn deal_next(
        &mut self,
        in_view: Option<Address>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // A pull ranks afresh: the skip just said moves it on, and time
        // has passed since the last change. Only what the focus lets deal
        // is dealt; Desk keeps the whole hand.
        let hand = self.rank(cx);
        let card = self.dealable(&hand, cx).top(in_view.as_ref()).cloned();
        if card.is_none() {
            // Focus Desk against the empty deal, not the previous hand.
            self.refresh_desk(&hand, true, cx);
        }
        self.signals.hand = hand;
        let Some(card) = card else {
            if !self.desk_in_view() {
                self.open_desk(window, cx);
            }
            return false;
        };
        self.journal_deal(Some(&card.address), cx);
        self.open_card(card, window, cx);
        true
    }

    pub fn open_card(&mut self, card: Card, window: &mut Window, cx: &mut Context<Self>) {
        self.show_dealt_card(&card, window, cx);
        self.systems_changed(cx);
    }

    /// A snooze of `count` of `unit`, or one.
    pub fn snooze(
        &mut self,
        address: &Address,
        unit: SnoozeUnit,
        count: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (until, _) = snooze_target(unit, count.map_or(1, i64::from), &Zoned::now());
        self.snooze_until(address, until, window, cx);
    }

    /// Puts the card at `address` away until `until`, as `snooze thread`
    /// and `snooze note` do.
    pub fn snooze_until(
        &mut self,
        address: &Address,
        until: rho_dealer::Until,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Zoned::now();
        let said = snooze_said(&until.resolve(&now).to_zoned(now.time_zone().clone()), &now);
        self.verdict(address, Verdict::Snooze(until), said, window, cx);
    }

    /// Schedules one evaluation of the lamp, the chime and the desk for the
    /// end of this effect cycle, however many changes asked.
    pub fn systems_changed(&mut self, cx: &mut Context<Self>) {
        if self.signals.scheduled {
            return;
        }
        self.signals.scheduled = true;
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| {
                this.signals.scheduled = false;
                this.evaluate_signals(cx);
            });
        })
        .detach();
    }

    fn evaluate_signals(&mut self, cx: &mut Context<Self>) {
        self.signals.awake.observe_now();
        let now = Zoned::now();
        let at = now.timestamp();
        let claims = self.claims(None, cx);
        let rank = |claims: &[Claim]| {
            let sources = Sources {
                claims,
                marks: &self.attention.marks,
                skips: &self.attention.skips,
            };
            rho_dealer::rank::rank(&sources, &now)
        };
        let hand = rank(&claims);
        // The chime hears the hand as if the window had not slept: a card
        // presses for the time it waited while the user could notice it.
        let awake = &self.signals.awake;
        let chime_hand = match awake.has_slept() {
            false => hand.clone(),
            true => rank(
                &claims
                    .iter()
                    .cloned()
                    .map(|mut claim| {
                        claim.curve = claim.curve.awake(|since| awake.slept_since(since));
                        claim
                    })
                    .collect::<Vec<_>>(),
            ),
        };
        self.refresh_desk(&hand, true, cx);
        let next_change = [hand.next_change, self.dealer_focus.next_change(at)]
            .into_iter()
            .flatten()
            .min();
        self.signals.next_change = next_change.map(|at| {
            // Ranked a moment ago, so a change already due is due now.
            let wait = std::time::Duration::try_from(Timestamp::now().duration_until(at))
                .unwrap_or_default();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| this.systems_changed(cx));
            })
        });
        // The lamp and the chime signal a card only when it cannot already
        // be read here, and only one the dealer focus lets signal. Desk is
        // itself a view of the hand, including its overflow, so on Desk
        // neither signals anything. A card an away host's cache holds
        // counts and deals, but signals nothing: it is only what the host
        // last said.
        let in_view = self.card_in_view(cx);
        let on_desk = self.desk_in_view();
        let elsewhere: Vec<&Card> = hand
            .cards
            .iter()
            .filter(|card| !on_desk && Some(&card.address) != in_view.as_ref())
            .filter(|card| self.focus_admits(card, at, cx))
            .filter(|card| self.away_host(&card.address, cx).is_none())
            .collect();
        let top = elsewhere
            .iter()
            .max_by(|a, b| a.priority.total_cmp(&b.priority));
        let max_priority = top.map(|card| card.priority);
        let card = top.map(|card| journal_card(&card.address));
        let above_chime: BTreeSet<Address> = chime_hand
            .cards
            .iter()
            .filter(|card| card.priority >= rho_dealer::curve::CHIME_THRESHOLD)
            .map(|card| card.address.clone())
            .collect();
        // Only a crossing rings. A card already above the line last time
        // rings no more, even when it crossed on Desk, in view, or out of
        // focus, and a card long above the line holds back no other card's
        // crossing.
        let crossed = self.signals.above_chime.as_ref().and_then(|before| {
            elsewhere
                .iter()
                .filter(|card| above_chime.contains(&card.address))
                .filter(|card| !before.contains(&card.address))
                .max_by(|a, b| a.priority.total_cmp(&b.priority))
                .map(|card| (card.priority, journal_card(&card.address)))
        });
        self.signals.above_chime = Some(above_chime);
        self.signals.hand = hand;
        let lamp_on =
            max_priority.is_some_and(|priority| priority >= rho_dealer::curve::LAMP_THRESHOLD);
        if lamp_on != self.signals.lamp_on {
            self.signals.lamp_on = lamp_on;
            rho_journal::record(rho_journal::Event::LampTransition {
                state: match lamp_on {
                    true => rho_journal::SignalState::On,
                    false => rho_journal::SignalState::Off,
                },
                top_priority: max_priority,
                card: card.clone(),
            });
        }
        if let Some((priority, card)) = crossed {
            (self.chime)();
            rho_journal::record(rho_journal::Event::ChimeRing {
                top_priority: priority,
                card,
            });
        }
        cx.notify();
    }

    /// Desk is a window onto the same ranking, rebuilt wherever the dealer
    /// is invalidated or the hand changes by itself, never on a timer of
    /// its own.
    /// What the echo line says when a pull finds nothing to deal: and,
    /// calmly, which hosts are away, so an empty deal is not taken for an
    /// empty desk.
    fn nothing_waits(&self, cx: &gpui::App) -> String {
        // In a quiet, cards may wait: they are held, and it says for how
        // long.
        if let Some(quiet) = self.dealer_focus.quiet_left(Timestamp::now()) {
            return quiet;
        }
        let focus = match self.dealer_focus() {
            DealerFocus::Project(project) => Some(self.project_name(project, cx)),
            DealerFocus::All | DealerFocus::QuietUntil(_) => None,
        };
        HostsAway::of(&self.hosts).nothing_waits(focus.as_deref())
    }

    pub(crate) fn refresh_desk(&mut self, hand: &Hand, hold: bool, cx: &mut Context<Self>) {
        let rows = desk_rows(
            hand,
            |card| {
                self.project_of(&card.address, cx)
                    .map(|project| project.name)
            },
            |address| {
                self.systems
                    .iter()
                    .find_map(|system| system.desk_context(address, cx))
            },
            |address| self.away_host(address, cx).is_some(),
        );
        self.desk
            .update(cx, |desk, cx| desk.set_rows(rows, hold, cx));
    }
}

/// The dealer's policy constants as the journal records them at session
/// start.
pub fn dealer_policy_snapshot() -> rho_journal::DealerPolicySnapshot {
    use rho_dealer::curve::*;
    rho_journal::DealerPolicySnapshot {
        skip_cooldown_minutes: SKIP_HOLD.as_mins(),
        blocked_reply_head_start: AGENT_BLOCKED_HEAD_START,
        blocked_reply_slope_per_day: WAITING_SLOPE_PER_DAY,
        lamp_threshold: LAMP_THRESHOLD,
        chime_threshold: CHIME_THRESHOLD,
        agent_recency_bonus: AGENT_RECENCY_BONUS,
        agent_recency_window_ms: AGENT_RECENCY_WINDOW.as_millis() as i64,
    }
}

pub(crate) fn journal_card(address: &Address) -> rho_journal::DealerCardIdentity {
    rho_journal::DealerCardIdentity {
        host: 0,
        node_id: address.clone().into(),
    }
}

fn journal_kind(address: &Address) -> rho_journal::DealerCardKind {
    match address.kind() {
        "thread" => rho_journal::DealerCardKind::Thread,
        "note" => rho_journal::DealerCardKind::Note,
        _ => rho_journal::DealerCardKind::Topic,
    }
}
