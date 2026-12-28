//! Strategy chains: which strategy is responsible for a hostname's
//! certificate, and when responsibility moves on.
//!
//! Pure over its inputs: no database, no clock. [`super::state`] gathers the
//! facts and calls [`resolve`]; nothing else decides where a hostname has got
//! to in its chain.
//!
//! A chain runs in cycles. A cycle starts when a hostname has no usable
//! certificate or the one serving it reaches its renewal point, and within a
//! cycle each strategy gets half of the time left before the certificate being
//! replaced expires. The position the clock implies is computed here from the
//! certificate and the cycle's recorded start.
//!
//! The position of a cycle that has a certificate to replace is recorded as it
//! moves, because two things the clock cannot say depend on it: that a cycle
//! was under way when the certificate expired, and which strategy a hostname
//! had reached before its chain changed length. A refusal, a revocation and an
//! open order are recorded with it: see [`Row`].
//!
//! What is recorded survives a restart, and each of the questions that asks of
//! it has an answer:
//!
//! - **Who writes the row?** The Canopy engine, in one transaction with the
//!   certificate and attempt-log changes the answer it is recording caused;
//!   starting a cycle for an operator retry, in one transaction with consuming
//!   the retry; recording a cycle's position as it moves
//!   ([`super::store::record_position`]), which leaves what the engine recorded
//!   for the same certificate alone; and deleting a certificate, which drops the
//!   rows that were measuring it. Nothing else.
//! - **Which restart path reads it?** [`super::state::Snapshot::load`], on the
//!   next decision, which resolves the position from the row and the clock
//!   exactly as it did before the restart.
//! - **What does an abort leave?** Nothing: each writer is atomic, so the row,
//!   the certificate and the log are all as they were or all as the answer left
//!   them.
//! - **Which test severs memory between the write and the read?**
//!   `a_restart_between_the_request_and_the_collection_finds_the_same_key_and_position`
//!   in the Canopy engine's tests, and
//!   `a_cycle_goes_on_past_the_expiry_of_what_it_replaces_after_a_restart` in
//!   the issuance coordinator's.

/// One way of obtaining a hostname's certificate, in the order a chain tries
/// them. Declared in that order: a chain is sorted by it, and a strategy that
/// has left one is placed by comparing.
// spec: CHAIN#strategy-identifiers
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Strategy {
    /// A certificate from the host's Tailscale facility.
    Tailscale,
    /// The proxy's own internal CA.
    Internal,
    /// A certificate requested from Canopy.
    Canopy,
    /// A public certificate the runtime obtains over DNS-01.
    Acme,
    /// A public certificate the proxy obtains over HTTP-01.
    Http01,
}

impl Strategy {
    /// The strategies a policy can name. `tailscale` is not one: it is the only
    /// strategy of a tailnet name, whatever pins it.
    // spec: TLSM#policies
    pub const POLICY: [Self; 4] = [Self::Canopy, Self::Acme, Self::Http01, Self::Internal];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tailscale => "tailscale",
            Self::Internal => "internal",
            Self::Canopy => "canopy",
            Self::Acme => "acme",
            Self::Http01 => "http01",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "tailscale" => Some(Self::Tailscale),
            "internal" => Some(Self::Internal),
            "canopy" => Some(Self::Canopy),
            "acme" => Some(Self::Acme),
            "http01" => Some(Self::Http01),
            _ => None,
        }
    }

    /// Whether the proxy, not the runtime, carries this strategy out.
    // spec: CHAIN#proxy-strategies
    pub fn is_proxy(self) -> bool {
        matches!(self, Self::Http01 | Self::Internal)
    }
}

impl std::fmt::Display for Strategy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a hostname's name alone says of the strategies that can serve it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameKind {
    // spec: TLS#tailnet-name
    Tailnet,
    // spec: TLS#internal-name
    Internal,
    Public,
}

/// Whether a strategy can supply a certificate for a hostname, as far as can be
/// told without asking its issuing authority.
// spec: CHAIN#strategy-admission
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Admits,
    DoesNot,
    /// What it rests on could not be read, which is neither of the others: the
    /// strategy keeps its place in the chain and is not asked.
    Undetermined,
}

/// The chain of a hostname.
///
/// A tailnet name and an internal name have one strategy whatever pins them,
/// since no other authority can be asked about either.
// spec: CHAIN#default-chain
// spec: CHAIN#pinned-chains
pub fn chain_for(
    name: NameKind,
    pinned: Option<Strategy>,
    canopy: Admission,
    acme: Admission,
) -> Vec<Strategy> {
    match (name, pinned) {
        (NameKind::Tailnet, _) => vec![Strategy::Tailscale],
        (NameKind::Internal, _) => vec![Strategy::Internal],
        (NameKind::Public, Some(strategy)) => vec![strategy],
        (NameKind::Public, None) => [
            (Strategy::Canopy, canopy),
            (Strategy::Acme, acme),
            // Whether a challenge would reach the host cannot be told
            // beforehand, so HTTP-01 admits every public name.
            (Strategy::Http01, Admission::Admits),
        ]
        .into_iter()
        .filter(|(_, admission)| *admission != Admission::DoesNot)
        .map(|(strategy, _)| strategy)
        .collect(),
    }
}

/// The strategy after `strategy` in `chain`, if there is one.
pub fn next_after(chain: &[Strategy], strategy: Strategy) -> Option<Strategy> {
    let at = chain.iter().position(|s| *s == strategy)?;
    chain.get(at + 1).copied()
}

/// Which certificate a cycle is replacing.
///
/// A certificate the runtime stores is named by its id; one the proxy holds
/// has none, and is told apart from another by its expiry. Both `None` means
/// there was no certificate to replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub cert_id: Option<i64>,
    pub not_after: Option<i64>,
}

impl Identity {
    pub const NONE: Self = Self {
        cert_id: None,
        not_after: None,
    };

    pub fn is_none(&self) -> bool {
        *self == Self::NONE
    }
}

/// The certificate currently serving a hostname, if it is usable: inside its
/// validity window and not revoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Serving {
    pub identity: Identity,
    /// When a cycle starts for it: the start of the CA's suggested window when
    /// it supplied one, otherwise when a third of its lifetime remains.
    // spec: CHAIN#cycles
    pub renewal_point: i64,
}

/// What is recorded for a hostname, for the cases the clock cannot answer.
///
/// A row whose `identity` is not the certificate being replaced belongs to an
/// earlier cycle and is ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub identity: Identity,
    /// The strategy responsible as of `since`.
    pub strategy: Strategy,
    /// When that strategy became responsible, or becomes so for a cycle that has
    /// not [begun](Self::begun).
    pub since: i64,
    /// When a Canopy order was opened, if one is open.
    pub open_order_since: Option<i64>,
    /// The earliest Canopy is asked again after a refusal or a failed order.
    pub retry_not_before: Option<i64>,
}

impl Row {
    /// Whether the cycle recorded has begun. One that has not is recorded for
    /// what was learnt ahead of it, and where it starts is the serving
    /// certificate's to say until it does.
    pub fn begun(&self, now: i64) -> bool {
        self.since <= now
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub chain: &'a [Strategy],
    pub now: i64,
    pub serving: Option<Serving>,
    /// The expiry of the latest-expiring certificate the hostname has that has
    /// already expired, for a hostname nothing usable serves.
    pub expired_at: Option<i64>,
    pub row: Option<&'a Row>,
    /// Whether the host is known not to be enrolled in Canopy, which decides
    /// whether a hostname with nothing to replace skips Canopy. A registration
    /// that cannot be read is not this: Canopy stays responsible, and the
    /// hostname waits, with no request made, until the registration is read,
    /// replaced or discarded.
    pub canopy_not_enrolled: bool,
    /// An operator retry is queued: a cycle starts now whatever the certificate
    /// says.
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cycle {
    /// A usable certificate that has not reached its renewal point.
    Idle {
        next_cycle_at: i64,
        /// A Canopy order is open for the cycle that starts then: one for a key
        /// that is to replace the one in use, or one a certificate arrived
        /// ahead of.
        open_order: bool,
    },
    Running(Running),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub identity: Identity,
    pub responsible: Strategy,
    /// When the responsible strategy became responsible.
    pub since: i64,
    /// When the next strategy takes over, if there is one and the certificate
    /// being replaced has an expiry to measure it from.
    pub fall_through_at: Option<i64>,
    /// A Canopy order is open.
    pub open_order: bool,
}

/// Where a hostname stands in its chain.
// spec: CHAIN#cycles
// spec: CHAIN#fall-through
// spec: CHAIN#hostnames-with-no-certificate
// spec: CHAIN#return-to-the-first-strategy
pub fn resolve(inputs: &Inputs<'_>) -> Cycle {
    let Inputs {
        chain,
        now,
        serving,
        expired_at,
        row,
        canopy_not_enrolled,
        force,
    } = *inputs;
    assert!(!chain.is_empty(), "a chain has at least one strategy");
    assert!(
        chain.is_sorted(),
        "a chain is in the order it tries its strategies"
    );

    if let Some(serving) = serving {
        let row = row.filter(|r| r.identity == serving.identity);
        // spec: CHAIN#return-to-the-first-strategy
        // An operator retry starts the cycle again from the first strategy,
        // whatever a refusal or the clock had already moved the hostname to.
        let (at, since) = match row {
            _ if force => (0, now),
            Some(r) if r.begun(now) => place(chain, r, now),
            // spec: CHAIN#cycles
            _ => (0, serving.renewal_point),
        };
        if since > now {
            return Cycle::Idle {
                next_cycle_at: since,
                open_order: open_order(chain, row),
            };
        }
        return running(chain, serving.identity, at, since, now, row);
    }

    // A certificate that is no longer usable is still the one being replaced
    // where a row says a cycle was replacing it: one revoked by its issuer, and
    // one that expired before the cycle produced another.
    // spec: TCAN#revocation
    // spec: CHAIN#fall-through
    if let Some(r) = row
        && let Some(expiry) = r.identity.not_after
        // A later certificate has come and gone since the row was written, and
        // no cycle was started to replace that one.
        && expired_at.is_none_or(|at| at <= expiry)
        // spec: CHAIN#return-to-the-first-strategy
        && !(force && expiry <= now)
    {
        let (at, since) = if force {
            (0, now)
        } else {
            place(chain, r, now)
        };
        return running(chain, r.identity, at, since, now, Some(r));
    }

    let ordered = row.filter(|r| {
        r.identity.is_none() && r.open_order_since.is_some() && chain.contains(&r.strategy)
    });
    let responsible = match ordered {
        Some(r) => r.strategy,
        None => chain
            .iter()
            .copied()
            .find(|s| available(*s, chain.len(), canopy_not_enrolled))
            .unwrap_or(chain[chain.len() - 1]),
    };
    Cycle::Running(Running {
        identity: Identity::NONE,
        responsible,
        since: ordered.map_or(now, |r| r.since),
        fall_through_at: None,
        open_order: ordered.is_some(),
    })
}

/// Where in `chain` the recorded strategy is, and since when.
///
/// One that has left the chain hands over at once to the first after it that is
/// still there, or to the first of all where none is.
// spec: CHAIN#fall-through
fn place(chain: &[Strategy], row: &Row, now: i64) -> (usize, i64) {
    match chain.iter().position(|s| *s == row.strategy) {
        Some(at) => (at, row.since),
        None => (
            chain.iter().position(|s| *s > row.strategy).unwrap_or(0),
            now,
        ),
    }
}

/// When the proxy may start ordering a certificate for a hostname.
///
/// The proxy carries out the HTTP-01 and internal-CA strategies on its own
/// schedule, so left alone it would order or renew the moment its own renewal
/// point arrived, ahead of the strategies before it. This says when it is
/// allowed to instead.
// spec: CHAIN#proxy-strategies
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyFrom {
    /// Whenever it likes: a proxy strategy is responsible, or first in the chain.
    Always,
    /// Not before this time, when the strategies ahead of it have run out of
    /// theirs.
    At(i64),
    /// No clock says: the hostname has nothing to replace and an earlier
    /// strategy is responsible, so it stays with that strategy.
    Unknown,
    /// Never: the chain has no proxy strategy.
    Never,
}

/// When the proxy may start ordering, given where the hostname stands.
// spec: CHAIN#proxy-strategies
pub fn proxy_from(chain: &[Strategy], serving: Option<Serving>, cycle: &Cycle) -> ProxyFrom {
    let Some(proxy_at) = chain.iter().position(|s| s.is_proxy()) else {
        return ProxyFrom::Never;
    };
    if proxy_at == 0 {
        return ProxyFrom::Always;
    }
    let (identity, mut at, mut since) = match cycle {
        Cycle::Running(r) => {
            let at = chain.iter().position(|s| *s == r.responsible).unwrap_or(0);
            if at >= proxy_at {
                return ProxyFrom::Always;
            }
            (r.identity, at, r.since)
        }
        // Nothing is running, so what is next is the start of the next cycle
        // and the ladder from there.
        Cycle::Idle { next_cycle_at, .. } => match serving {
            Some(s) => (s.identity, 0, *next_cycle_at),
            None => return ProxyFrom::Unknown,
        },
    };
    let Some(expiry) = identity.not_after else {
        return ProxyFrom::Unknown;
    };
    while at < proxy_at {
        since = halfway(since, expiry);
        at += 1;
    }
    ProxyFrom::At(since)
}

/// Whether a strategy can be asked right now, for a hostname with nothing to
/// replace. Only Canopy can be unavailable, and not when it is the whole
/// chain: a hostname pinned to Canopy is never moved on because the host is not
/// enrolled.
// spec: CHAIN#hostnames-with-no-certificate
fn available(strategy: Strategy, chain_len: usize, canopy_not_enrolled: bool) -> bool {
    match strategy {
        Strategy::Canopy => !canopy_not_enrolled || chain_len == 1,
        Strategy::Tailscale | Strategy::Internal | Strategy::Acme | Strategy::Http01 => true,
    }
}

fn running(
    chain: &[Strategy],
    identity: Identity,
    at: usize,
    since: i64,
    now: i64,
    row: Option<&Row>,
) -> Cycle {
    let (at, since) = advance(chain.len(), at, since, identity.not_after, now);
    Cycle::Running(Running {
        identity,
        responsible: chain[at],
        since,
        fall_through_at: identity
            .not_after
            .filter(|expiry| at + 1 < chain.len() && since < *expiry)
            .map(|expiry| halfway(since, expiry)),
        open_order: open_order(chain, row),
    })
}

/// Whether an order is open with a strategy in the chain. Only Canopy opens
/// orders that outlast a request, and one it has no place in the chain to
/// deliver is discarded.
// spec: CHAIN#fall-through
fn open_order(chain: &[Strategy], row: Option<&Row>) -> bool {
    chain.contains(&Strategy::Canopy) && row.is_some_and(|r| r.open_order_since.is_some())
}

/// When the strategy that became responsible at `since` falls through: halfway
/// between then and the expiry of what is being replaced.
// spec: CHAIN#fall-through
fn halfway(since: i64, expiry: i64) -> i64 {
    since + (expiry - since).max(0) / 2
}

/// Move down the chain for each fall-through point the clock has passed. Each
/// strategy becomes responsible at the point its predecessor fell through, not
/// at the moment this runs, so the answer does not depend on when it is asked.
///
/// A strategy that became responsible after what is being replaced expired has
/// no fall-through point, and stays responsible.
fn advance(
    len: usize,
    mut at: usize,
    mut since: i64,
    expiry: Option<i64>,
    now: i64,
) -> (usize, i64) {
    let Some(expiry) = expiry else {
        return (at, since);
    };
    while at + 1 < len && since < expiry {
        let passes = halfway(since, expiry);
        if passes > now {
            break;
        }
        at += 1;
        since = passes;
    }
    (at, since)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;

    fn ident(id: i64, not_after: i64) -> Identity {
        Identity {
            cert_id: Some(id),
            not_after: Some(not_after),
        }
    }

    /// A 90 day certificate issued at 0 whose renewal point is two thirds of
    /// the way through.
    fn serving() -> Serving {
        Serving {
            identity: ident(1, 90 * DAY),
            renewal_point: 60 * DAY,
        }
    }

    fn inputs<'a>(
        chain: &'a [Strategy],
        now: i64,
        serving: Option<Serving>,
        row: Option<&'a Row>,
    ) -> Inputs<'a> {
        Inputs {
            chain,
            now,
            serving,
            expired_at: None,
            row,
            canopy_not_enrolled: false,
            force: false,
        }
    }

    const TWO: [Strategy; 2] = [Strategy::Canopy, Strategy::Http01];

    fn running_of(cycle: Cycle) -> Running {
        match cycle {
            Cycle::Running(r) => r,
            other => panic!("expected a running cycle, got {other:?}"),
        }
    }

    // spec: CHAIN#default-chain
    #[test]
    fn strategies_are_ordered_as_a_chain_tries_them() {
        assert!(
            [
                Strategy::Tailscale,
                Strategy::Internal,
                Strategy::Canopy,
                Strategy::Acme,
                Strategy::Http01,
            ]
            .is_sorted()
        );
        let default = chain_for(NameKind::Public, None, Admission::Admits, Admission::Admits);
        assert_eq!(
            default,
            [Strategy::Canopy, Strategy::Acme, Strategy::Http01]
        );
    }

    // spec: CHAIN#cycles
    #[test]
    fn a_usable_certificate_before_its_renewal_point_is_left_alone() {
        let cycle = resolve(&inputs(&TWO, 59 * DAY, Some(serving()), None));
        assert_eq!(
            cycle,
            Cycle::Idle {
                next_cycle_at: 60 * DAY,
                open_order: false,
            }
        );
    }

    // spec: CHAIN#cycles
    // spec: CHAIN#fall-through
    #[test]
    fn the_first_strategy_is_responsible_from_the_renewal_point() {
        let r = running_of(resolve(&inputs(&TWO, 60 * DAY, Some(serving()), None)));
        assert_eq!(r.responsible, Strategy::Canopy);
        assert_eq!(r.since, 60 * DAY);
        assert_eq!(r.fall_through_at, Some(75 * DAY));
    }

    // spec: CHAIN#fall-through
    #[test]
    fn the_second_strategy_takes_over_five_sixths_through() {
        let r = running_of(resolve(&inputs(&TWO, 75 * DAY, Some(serving()), None)));
        assert_eq!(r.responsible, Strategy::Http01);
        assert_eq!(r.since, 75 * DAY);
        assert_eq!(r.fall_through_at, None);
    }

    // spec: CHAIN#fall-through
    #[test]
    fn each_step_halves_what_is_left_for_a_longer_chain() {
        let chain = [Strategy::Canopy, Strategy::Acme, Strategy::Http01];
        let at = |now| running_of(resolve(&inputs(&chain, now, Some(serving()), None)));

        let first = at(60 * DAY);
        assert_eq!(first.fall_through_at, Some(75 * DAY));
        let second = at(75 * DAY);
        assert_eq!(second.responsible, Strategy::Acme);
        assert_eq!(second.fall_through_at, Some(82 * DAY + DAY / 2));
        let third = at(83 * DAY);
        assert_eq!(third.responsible, Strategy::Http01);
        assert_eq!(third.fall_through_at, None);
    }

    // spec: CHAIN#fall-through
    #[test]
    fn the_answer_does_not_depend_on_when_it_is_asked() {
        let late = running_of(resolve(&inputs(&TWO, 89 * DAY, Some(serving()), None)));
        assert_eq!(late.responsible, Strategy::Http01);
        assert_eq!(
            late.since,
            75 * DAY,
            "it became responsible at the point, not when asked"
        );
    }

    // spec: CHAIN#fall-through
    #[test]
    fn a_suggested_window_moves_the_whole_ladder() {
        let s = Serving {
            identity: ident(1, 90 * DAY),
            renewal_point: 40 * DAY,
        };
        let r = running_of(resolve(&inputs(&TWO, 40 * DAY, Some(s), None)));
        assert_eq!(r.fall_through_at, Some(65 * DAY));
    }

    // spec: CHAIN#refusal-handling
    #[test]
    fn a_recorded_refusal_moves_a_hostname_on_ahead_of_the_clock() {
        let row = Row {
            identity: serving().identity,
            strategy: Strategy::Http01,
            since: 61 * DAY,
            open_order_since: None,
            retry_not_before: None,
        };
        let r = running_of(resolve(&inputs(
            &TWO,
            62 * DAY,
            Some(serving()),
            Some(&row),
        )));
        assert_eq!(r.responsible, Strategy::Http01);
        assert_eq!(r.since, 61 * DAY);
    }

    fn row(strategy: Strategy, since: i64) -> Row {
        Row {
            identity: serving().identity,
            strategy,
            since,
            open_order_since: None,
            retry_not_before: None,
        }
    }

    const THREE: [Strategy; 3] = [Strategy::Canopy, Strategy::Acme, Strategy::Http01];

    // spec: CHAIN#fall-through
    #[test]
    fn a_strategy_that_leaves_the_chain_hands_over_to_the_next_at_once() {
        let r = running_of(resolve(&inputs(
            &TWO,
            62 * DAY,
            Some(serving()),
            Some(&row(Strategy::Acme, 61 * DAY)),
        )));
        assert_eq!(r.responsible, Strategy::Http01);
        assert_eq!(r.since, 62 * DAY);
    }

    // spec: CHAIN#fall-through
    #[test]
    fn a_strategy_that_leaves_with_none_after_it_hands_over_to_the_first() {
        let chain = [Strategy::Canopy];
        let r = running_of(resolve(&inputs(
            &chain,
            76 * DAY,
            Some(serving()),
            Some(&row(Strategy::Http01, 75 * DAY)),
        )));
        assert_eq!(r.responsible, Strategy::Canopy);
        assert_eq!(r.since, 76 * DAY);
    }

    // spec: CHAIN#fall-through
    #[test]
    fn a_strategy_that_joins_ahead_does_not_take_over_a_cycle_under_way() {
        let r = running_of(resolve(&inputs(
            &THREE,
            62 * DAY,
            Some(serving()),
            Some(&row(Strategy::Http01, 61 * DAY)),
        )));
        assert_eq!(r.responsible, Strategy::Http01);
    }

    // spec: CHAIN#fall-through
    #[test]
    fn a_certificate_that_expires_during_a_cycle_leaves_it_where_it_got_to() {
        let recorded = row(Strategy::Canopy, 60 * DAY);
        let mut i = inputs(&THREE, 91 * DAY, None, Some(&recorded));
        i.expired_at = Some(90 * DAY);
        let r = running_of(resolve(&i));
        assert_eq!(r.responsible, Strategy::Http01);
        assert_eq!(r.identity, recorded.identity);
        assert_eq!(r.fall_through_at, None);
    }

    // spec: CHAIN#fall-through
    #[test]
    fn a_strategy_responsible_since_after_the_expiry_is_not_moved_on_by_the_clock() {
        let recorded = row(Strategy::Canopy, 91 * DAY);
        let mut i = inputs(&TWO, 95 * DAY, None, Some(&recorded));
        i.expired_at = Some(90 * DAY);
        let r = running_of(resolve(&i));
        assert_eq!(r.responsible, Strategy::Canopy);
        assert_eq!(r.fall_through_at, None);
    }

    // spec: CHAIN#hostnames-with-no-certificate
    #[test]
    fn a_certificate_that_expired_with_no_cycle_started_is_nothing_to_replace() {
        let mut i = inputs(&THREE, 91 * DAY, None, None);
        i.expired_at = Some(90 * DAY);
        let r = running_of(resolve(&i));
        assert!(r.identity.is_none());
        assert_eq!(r.responsible, Strategy::Canopy);
    }

    // spec: CHAIN#hostnames-with-no-certificate
    #[test]
    fn a_cycle_for_an_older_certificate_says_nothing_of_one_that_expired_since() {
        let recorded = row(Strategy::Http01, 75 * DAY);
        let mut i = inputs(&THREE, 200 * DAY, None, Some(&recorded));
        i.expired_at = Some(190 * DAY);
        let r = running_of(resolve(&i));
        assert!(r.identity.is_none());
        assert_eq!(r.responsible, Strategy::Canopy);
    }

    // spec: CHAIN#return-to-the-first-strategy
    #[test]
    fn a_retry_after_the_certificate_expired_starts_as_with_none() {
        let recorded = row(Strategy::Http01, 75 * DAY);
        let mut i = inputs(&THREE, 91 * DAY, None, Some(&recorded));
        i.expired_at = Some(90 * DAY);
        i.force = true;
        let r = running_of(resolve(&i));
        assert!(r.identity.is_none());
        assert_eq!(r.responsible, Strategy::Canopy);
        assert_eq!(r.fall_through_at, None);
    }

    // spec: CHAIN#return-to-the-first-strategy
    // spec: TCAN#revocation
    #[test]
    fn a_retry_of_a_revoked_certificate_starts_its_cycle_again() {
        let recorded = row(Strategy::Http01, 61 * DAY);
        let mut i = inputs(&TWO, 62 * DAY, None, Some(&recorded));
        i.force = true;
        let r = running_of(resolve(&i));
        assert_eq!(r.identity, recorded.identity);
        assert_eq!(r.responsible, Strategy::Canopy);
        assert_eq!(r.since, 62 * DAY);
    }

    // spec: CHAIN#return-to-the-first-strategy
    #[test]
    fn a_row_for_an_earlier_certificate_is_ignored() {
        let row = Row {
            identity: ident(7, 30 * DAY),
            strategy: Strategy::Http01,
            since: 20 * DAY,
            open_order_since: None,
            retry_not_before: None,
        };
        let cycle = resolve(&inputs(&TWO, 10 * DAY, Some(serving()), Some(&row)));
        assert_eq!(
            cycle,
            Cycle::Idle {
                next_cycle_at: 60 * DAY,
                open_order: false,
            },
            "a new certificate starts the next cycle from the first strategy"
        );
    }

    // spec: TLS#retry-blocks-and-retries
    // spec: CHAIN#return-to-the-first-strategy
    #[test]
    fn an_operator_retry_starts_a_cycle_at_once_from_the_first_strategy() {
        let mut i = inputs(&TWO, 10 * DAY, Some(serving()), None);
        i.force = true;
        let r = running_of(resolve(&i));
        assert_eq!(r.responsible, Strategy::Canopy);
        assert_eq!(r.since, 10 * DAY);
        assert_eq!(r.fall_through_at, Some(50 * DAY));
    }

    // spec: CHAIN#cycles
    #[test]
    fn a_cycle_to_come_starts_at_the_serving_certificates_renewal_point_not_the_recorded_one() {
        let ahead = Row {
            open_order_since: Some(5 * DAY),
            ..row(Strategy::Canopy, 60 * DAY)
        };
        let moved = |renewal_point| Serving {
            renewal_point,
            ..serving()
        };

        let sooner = moved(40 * DAY);
        assert_eq!(
            resolve(&inputs(&TWO, 39 * DAY, Some(sooner), Some(&ahead))),
            Cycle::Idle {
                next_cycle_at: 40 * DAY,
                open_order: true,
            }
        );
        let r = running_of(resolve(&inputs(&TWO, 41 * DAY, Some(sooner), Some(&ahead))));
        assert_eq!((r.responsible, r.since), (Strategy::Canopy, 40 * DAY));
        assert!(r.open_order);

        assert_eq!(
            resolve(&inputs(&TWO, 59 * DAY, Some(moved(70 * DAY)), Some(&ahead))),
            Cycle::Idle {
                next_cycle_at: 70 * DAY,
                open_order: true,
            }
        );
    }

    // spec: CHAIN#cycles
    #[test]
    fn a_cycle_that_has_begun_keeps_its_start_when_the_renewal_point_moves() {
        let begun = row(Strategy::Http01, 61 * DAY);
        let later = Serving {
            renewal_point: 80 * DAY,
            ..serving()
        };
        let r = running_of(resolve(&inputs(&TWO, 62 * DAY, Some(later), Some(&begun))));
        assert_eq!((r.responsible, r.since), (Strategy::Http01, 61 * DAY));
    }

    // spec: CHAIN#cycles
    #[test]
    fn a_cycle_started_early_by_a_retry_goes_on_running() {
        let row = Row {
            identity: serving().identity,
            strategy: Strategy::Canopy,
            since: 10 * DAY,
            open_order_since: None,
            retry_not_before: None,
        };
        let r = running_of(resolve(&inputs(
            &TWO,
            20 * DAY,
            Some(serving()),
            Some(&row),
        )));
        assert_eq!(r.responsible, Strategy::Canopy);
    }

    // spec: CHAIN#hostnames-with-no-certificate
    #[test]
    fn nothing_to_replace_starts_with_the_first_available_strategy() {
        let r = running_of(resolve(&inputs(&TWO, 5, None, None)));
        assert_eq!(r.responsible, Strategy::Canopy);
        assert_eq!(
            r.fall_through_at, None,
            "there is no expiry to measure from"
        );
    }

    // spec: CHAIN#hostnames-with-no-certificate
    #[test]
    fn nothing_to_replace_skips_canopy_at_once_while_not_enrolled() {
        let mut i = inputs(&TWO, 5, None, None);
        i.canopy_not_enrolled = true;
        let r = running_of(resolve(&i));
        assert_eq!(r.responsible, Strategy::Http01);
    }

    // spec: CHAIN#hostnames-with-no-certificate
    #[test]
    fn nothing_to_replace_stays_with_a_strategy_that_keeps_failing() {
        let row = Row {
            identity: Identity::NONE,
            strategy: Strategy::Canopy,
            since: 1,
            open_order_since: None,
            retry_not_before: None,
        };
        let r = running_of(resolve(&inputs(&TWO, 10 * DAY, None, Some(&row))));
        assert_eq!(
            r.responsible,
            Strategy::Canopy,
            "no clock moves a hostname with nothing to replace"
        );
    }

    // spec: CHAIN#hostnames-with-no-certificate
    #[test]
    fn an_open_order_keeps_a_hostname_with_its_strategy_when_the_host_unenrols() {
        let row = Row {
            identity: Identity::NONE,
            strategy: Strategy::Canopy,
            since: 1,
            open_order_since: Some(1),
            retry_not_before: None,
        };
        let mut i = inputs(&TWO, 100, None, Some(&row));
        i.canopy_not_enrolled = true;
        let r = running_of(resolve(&i));
        assert_eq!(r.responsible, Strategy::Canopy);
        assert!(r.open_order);
    }

    // spec: TCAN#hostnames-pinned-to-canopy
    #[test]
    fn a_canopy_only_chain_is_never_skipped_while_not_enrolled() {
        let chain = [Strategy::Canopy];
        let mut i = inputs(&chain, 5, None, None);
        i.canopy_not_enrolled = true;
        let r = running_of(resolve(&i));
        assert_eq!(r.responsible, Strategy::Canopy);
    }

    // spec: TCAN#hostnames-pinned-to-canopy
    #[test]
    fn a_canopy_only_chain_has_no_fall_through_point() {
        let chain = [Strategy::Canopy];
        let r = running_of(resolve(&inputs(&chain, 89 * DAY, Some(serving()), None)));
        assert_eq!(r.responsible, Strategy::Canopy);
        assert_eq!(r.fall_through_at, None);
    }

    // spec: TCAN#revocation
    #[test]
    fn a_revoked_certificate_is_still_the_one_being_replaced() {
        let row = Row {
            identity: ident(1, 90 * DAY),
            strategy: Strategy::Http01,
            since: 30 * DAY,
            open_order_since: None,
            retry_not_before: None,
        };
        let r = running_of(resolve(&inputs(&TWO, 31 * DAY, None, Some(&row))));
        assert_eq!(r.responsible, Strategy::Http01);
        assert_eq!(r.identity, row.identity);
    }

    // spec: CHAIN#fall-through
    // spec: TCAN#revocation
    #[test]
    fn a_revoked_certificate_that_has_since_expired_keeps_its_cycle() {
        let row = Row {
            identity: ident(1, 30 * DAY),
            strategy: Strategy::Http01,
            since: 20 * DAY,
            open_order_since: None,
            retry_not_before: None,
        };
        let r = running_of(resolve(&inputs(&TWO, 31 * DAY, None, Some(&row))));
        assert_eq!(r.identity, row.identity);
        assert_eq!(r.responsible, Strategy::Http01);
    }

    // spec: CHAIN#default-chain
    // spec: CHAIN#strategy-admission
    #[test]
    fn the_default_chain_holds_what_admits_the_hostname_in_order() {
        use Admission::*;
        let public = |canopy, acme| chain_for(NameKind::Public, None, canopy, acme);
        assert_eq!(public(Admits, Admits), THREE);
        assert_eq!(public(Admits, DoesNot), TWO);
        assert_eq!(public(DoesNot, Admits), [Strategy::Acme, Strategy::Http01]);
        assert_eq!(public(DoesNot, DoesNot), [Strategy::Http01]);
        assert_eq!(
            public(DoesNot, Undetermined),
            [Strategy::Acme, Strategy::Http01],
            "not knowing is not the strategy not admitting the hostname"
        );
    }

    // spec: CHAIN#default-chain
    // spec: CHAIN#pinned-chains
    #[test]
    fn names_no_public_authority_can_serve_have_one_strategy_whatever_pins_them() {
        for pinned in [None, Some(Strategy::Canopy), Some(Strategy::Acme)] {
            let chain = |name| chain_for(name, pinned, Admission::Admits, Admission::Admits);
            assert_eq!(chain(NameKind::Tailnet), [Strategy::Tailscale]);
            assert_eq!(chain(NameKind::Internal), [Strategy::Internal]);
        }
    }

    // spec: CHAIN#pinned-chains
    #[test]
    fn a_pinned_hostname_has_its_strategy_alone_whether_or_not_it_admits() {
        for pin in [
            Strategy::Internal,
            Strategy::Canopy,
            Strategy::Acme,
            Strategy::Http01,
        ] {
            assert_eq!(
                chain_for(
                    NameKind::Public,
                    Some(pin),
                    Admission::DoesNot,
                    Admission::DoesNot
                ),
                [pin]
            );
        }
    }

    // spec: CHAIN#strategy-identifiers
    #[test]
    fn a_strategy_is_read_back_from_its_identifier() {
        for strategy in [
            Strategy::Tailscale,
            Strategy::Internal,
            Strategy::Canopy,
            Strategy::Acme,
            Strategy::Http01,
        ] {
            assert_eq!(Strategy::parse(strategy.as_str()), Some(strategy));
        }
        assert_eq!(Strategy::parse("acme_http01"), None);
    }

    // spec: CHAIN#proxy-strategies
    #[test]
    fn the_proxy_waits_for_every_strategy_ahead_of_it() {
        let idle = resolve(&inputs(&THREE, 10 * DAY, Some(serving()), None));
        assert_eq!(
            proxy_from(&THREE, Some(serving()), &idle),
            ProxyFrom::At(82 * DAY + DAY / 2)
        );
    }

    // spec: CHAIN#proxy-strategies
    #[test]
    fn the_proxy_may_order_from_the_point_canopy_falls_through() {
        let serving = serving();
        let idle = resolve(&inputs(&TWO, 10 * DAY, Some(serving), None));
        assert_eq!(
            proxy_from(&TWO, Some(serving), &idle),
            ProxyFrom::At(75 * DAY),
            "known before the cycle starts, so the proxy's own renewal can be held off"
        );
        let running = resolve(&inputs(&TWO, 61 * DAY, Some(serving), None));
        assert_eq!(
            proxy_from(&TWO, Some(serving), &running),
            ProxyFrom::At(75 * DAY)
        );
        let fallen = resolve(&inputs(&TWO, 76 * DAY, Some(serving), None));
        assert_eq!(proxy_from(&TWO, Some(serving), &fallen), ProxyFrom::Always);
    }

    // spec: CHAIN#proxy-strategies
    #[test]
    fn the_proxy_may_order_as_soon_as_a_refusal_makes_it_responsible() {
        let row = Row {
            identity: serving().identity,
            strategy: Strategy::Http01,
            since: 61 * DAY,
            open_order_since: None,
            retry_not_before: None,
        };
        let cycle = resolve(&inputs(&TWO, 62 * DAY, Some(serving()), Some(&row)));
        assert_eq!(
            proxy_from(&TWO, Some(serving()), &cycle),
            ProxyFrom::Always,
            "Canopy's fall-through point is later, but it is no longer responsible"
        );
    }

    // spec: CHAIN#proxy-strategies
    #[test]
    fn a_chain_with_no_earlier_strategy_leaves_the_proxy_alone() {
        let chain = [Strategy::Http01];
        let idle = resolve(&inputs(&chain, 10 * DAY, Some(serving()), None));
        assert_eq!(
            proxy_from(&chain, Some(serving()), &idle),
            ProxyFrom::Always
        );
    }

    // spec: CHAIN#proxy-strategies
    // spec: TCAN#hostnames-pinned-to-canopy
    #[test]
    fn a_canopy_only_chain_never_lets_the_proxy_order() {
        let chain = [Strategy::Canopy];
        let idle = resolve(&inputs(&chain, 10 * DAY, Some(serving()), None));
        assert_eq!(proxy_from(&chain, Some(serving()), &idle), ProxyFrom::Never);
    }

    // spec: CHAIN#proxy-strategies
    #[test]
    fn with_nothing_to_replace_no_clock_says_when_the_proxy_may_order() {
        let cycle = resolve(&inputs(&TWO, 5, None, None));
        assert_eq!(proxy_from(&TWO, None, &cycle), ProxyFrom::Unknown);
    }

    // spec: CHAIN#return-to-the-first-strategy
    // spec: TLS#retry-blocks-and-retries
    #[test]
    fn an_operator_retry_restarts_a_hostname_a_refusal_had_moved_on() {
        let row = Row {
            identity: serving().identity,
            strategy: Strategy::Http01,
            since: 61 * DAY,
            open_order_since: None,
            retry_not_before: Some(62 * DAY),
        };
        let mut i = inputs(&TWO, 62 * DAY, Some(serving()), Some(&row));
        i.force = true;
        let r = running_of(resolve(&i));
        assert_eq!(r.responsible, Strategy::Canopy, "asks Canopy again");
        assert_eq!(r.since, 62 * DAY);
        assert_eq!(r.fall_through_at, Some(76 * DAY));
    }
}
