//! A command as `Commands` lists it (`window.Commands`): a flat verb-noun
//! name, the other words that mean it, what it acts on right now, the
//! keys that run it without `Commands`, and what it does.
//!
//! The commands are the one directory of every action. A key after
//! `space` is a command's key ([`Command::keys`]): `space d` runs the
//! command whose keys are `space d`, so a verdict a system offers is a
//! command it lists with that key, and the same command runs from `:`.

use std::rc::Rc;

use crate::Frame;

/// What a command is called. Each system spells its commands once, as
/// constants, so their words are data a test can rank.
#[derive(Debug)]
pub struct Spelling {
    /// Verb, then the object noun: `set agent runtime`, never
    /// `agent › runtime` or `set runtime`.
    pub name: &'static str,
    /// Other words that mean it, each with how surely, from 1 (loose) to
    /// 9 (what the user almost always means by it).
    pub aliases: &'static [(&'static str, u8)],
    /// What may follow the name on the line: `runtime` for
    /// `set agent runtime sol-medium`. `None` when nothing may.
    pub argument: Option<&'static str>,
}

/// How a command was asked to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    /// From `Commands`. A command whose target is not here asks for one
    /// with a [`crate::Prompt`].
    Commands,
    /// By its keys. A command whose target is not here says why on the
    /// echo line (`not waiting here`) and does nothing.
    Keys,
}

/// What a row says the command acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Its current value, or what it acts on, which words typed after its
    /// name never change: `lab · online`.
    Shown(String),
    /// What it acts on from the place in view; words typed after its name
    /// name another target instead.
    Here(String),
    /// Nothing here: the row reads `pick <noun>…` and running it asks.
    Pick(&'static str),
}

pub type Run = Rc<dyn Fn(Frame, Via, Option<String>)>;

/// One row of `Commands`.
#[derive(Clone)]
pub struct Command {
    pub spelling: &'static Spelling,
    pub target: Option<Target>,
    /// The keys that run it, shown flush-right: `space d`, `tab`, `enter`.
    /// The frame binds those starting `space `; others are the screen's to
    /// handle and are shown for discovery.
    pub keys: Option<&'static str>,
    /// It acts on the screen in view: among commands the words mean as
    /// surely, it comes first.
    pub here: bool,
    pub run: Run,
}

impl Command {
    /// `run` gets the words typed after the name, which only a spelling
    /// with an [`Spelling::argument`] ever receives.
    pub fn new(
        spelling: &'static Spelling,
        run: impl Fn(Frame, Via, Option<String>) + 'static,
    ) -> Self {
        Self {
            spelling,
            target: None,
            keys: None,
            here: false,
            run: Rc::new(run),
        }
    }

    pub fn target(mut self, target: Target) -> Self {
        self.target = Some(target);
        self
    }

    pub fn keys(mut self, keys: &'static str) -> Self {
        self.keys = Some(keys);
        self
    }

    pub fn here(mut self) -> Self {
        self.here = true;
        self
    }

    /// Whether words typed after its name name a place to act from, as
    /// they do for a command that acts on what is here and takes no
    /// value.
    pub(crate) fn takes_place(&self) -> bool {
        matches!(self.target, Some(Target::Here(_))) && self.spelling.argument.is_none()
    }

    /// The letter after `space` that runs it, when it has one.
    pub(crate) fn chord(&self) -> Option<&'static str> {
        self.keys?.strip_prefix("space ")
    }
}
