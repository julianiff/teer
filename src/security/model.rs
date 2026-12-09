//! What teer finds in a change without an agent ([`Fact`]). Plain data,
//! saved with the review.

use serde::{Deserialize, Serialize};

use crate::review::model::{Range, Side};

/// What a fact or a finding is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// An authorization or authentication check removed, weakened, or
    /// missing where its siblings have it.
    Authorization,
    /// A route, controller action, command, consumer or webhook: new, or
    /// with a new signature.
    EntryPoint,
    /// Untrusted input reaching a sink: SQL, shell, eval, deserialization,
    /// file paths, outgoing HTTP, templates, redirects.
    Injection,
    /// A credential in the code.
    Secret,
    /// Sensitive data leaving the process: logs, responses, events.
    Exposure,
    /// Packages added, bumped or locked differently; install scripts.
    SupplyChain,
    /// CI workflows and infrastructure as code.
    Ci,
    /// Security configuration: CORS, cookies, TLS verification, CSP, debug.
    Config,
    /// Weak randomness, hashing or comparison where a secret is involved.
    Crypto,
    /// Model output reaching a sink, tools handed to an agent, untrusted
    /// text in a prompt.
    Llm,
}

/// How much a fact weighs: the least level it puts its unit at.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Weight {
    /// Shown as a reason; the level stays.
    #[default]
    Note,
    /// At least worth a look.
    Look,
    /// Needs a close look.
    Attention,
}

/// A security fact about a unit, found in the change without an agent.
/// Facts set levels: an agent never removes one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub class: Class,
    pub weight: Weight,
    /// One short sentence, as "why this level" lists it:
    /// "denyAccessUnlessGranted is gone".
    pub text: String,
    /// The side its lines are on: a removed check is on the old side.
    pub side: Side,
    /// The lines in the unit's file that show it, when there are some.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Range>,
    /// What it is about, by name: the check, the sink, the package, the
    /// route. Empty when there is no one name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subject: String,
}
