//! The session state machine (ADR-015 decision 10).
//!
//! Most of the protocol's risk lives here rather than in the codec, and all of
//! it is decidable without a pipe: this is a pure transition function over
//! events, so every transition — including every violation — is table-tested on
//! the development platform (ADR-015 decision 11).
//!
//! The rules are deliberately rigid. Exactly one `Hello`, first. Exactly one
//! request in flight. Strictly increasing ids. A violation is not recoverable:
//! the session ends, the pipe closes, and the process exits with a code that
//! names the cause. Being permissive here would buy nothing — the peer is the
//! app, which is compiled from the same tree — and would cost a class of
//! state-confusion bugs in a process running as administrator.

use crate::protocol::{ErrorCode, Hello, OpClass, RefusalCode, Request, MAX_REQUESTS_PER_SESSION};

/// Why the session must end. Each carries the [`ErrorCode`] the helper reports
/// before closing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub code: ErrorCode,
    pub reason: &'static str,
}

impl Violation {
    fn protocol(reason: &'static str) -> Self {
        Self {
            code: ErrorCode::ProtocolViolation,
            reason,
        }
    }
}

/// What the caller should do with an accepted request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disposition {
    /// Carry it out.
    Run,
    /// Answer with a refusal; the session continues.
    Refuse(RefusalCode, &'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    AwaitingHello,
    Idle,
    InFlight(u64),
}

/// One connection's worth of protocol state.
#[derive(Debug)]
pub struct Session {
    phase: Phase,
    /// The class fixed on the command line at launch. Requests outside it are
    /// refused however well-formed they are (ADR-015 decision 6).
    class: OpClass,
    last_id: Option<u64>,
    served: u64,
}

impl Session {
    pub fn new(class: OpClass) -> Self {
        Self {
            phase: Phase::AwaitingHello,
            class,
            last_id: None,
            served: 0,
        }
    }

    pub fn op_class(&self) -> OpClass {
        self.class
    }

    /// Number of requests accepted so far.
    pub fn served(&self) -> u64 {
        self.served
    }

    pub fn is_in_flight(&self) -> bool {
        matches!(self.phase, Phase::InFlight(_))
    }

    /// The opening frame. Version mismatch is reported as
    /// [`ErrorCode::ProtocolMismatch`] rather than a generic violation, because
    /// the app turns it into "the helper is from a different build" instead of
    /// "something went wrong".
    pub fn on_hello(&mut self, hello: &Hello) -> Result<(), Violation> {
        if self.phase != Phase::AwaitingHello {
            return Err(Violation::protocol("a second hello frame"));
        }
        crate::protocol::negotiate(hello.protocol).map_err(|_| Violation {
            code: ErrorCode::ProtocolMismatch,
            reason: "peer speaks a different protocol version",
        })?;
        self.phase = Phase::Idle;
        Ok(())
    }

    /// Admit a request, or end the session.
    ///
    /// Ordering, uniqueness and concurrency are violations. Being outside the
    /// launch operation class is only a refusal: the frame is well-formed and
    /// the session can continue, it simply will not be carried out.
    pub fn on_request(&mut self, request: &Request) -> Result<Disposition, Violation> {
        match self.phase {
            Phase::AwaitingHello => return Err(Violation::protocol("request before hello")),
            Phase::InFlight(_) => {
                return Err(Violation::protocol(
                    "a second request while one is in flight",
                ))
            }
            Phase::Idle => {}
        }
        if let Some(last) = self.last_id {
            if request.id <= last {
                return Err(Violation::protocol("request id did not increase"));
            }
        }
        if self.served >= MAX_REQUESTS_PER_SESSION {
            return Err(Violation::protocol("too many requests in one session"));
        }
        self.last_id = Some(request.id);
        self.served += 1;
        self.phase = Phase::InFlight(request.id);

        if request.op.class() != self.class {
            return Ok(Disposition::Refuse(
                RefusalCode::WrongOpClass,
                "this helper was not elevated for that kind of work",
            ));
        }
        Ok(Disposition::Run)
    }

    /// Cancel the in-flight request. Cancelling anything else is a violation:
    /// there is only ever one candidate, so a mismatched id means the peer has
    /// lost track of the session.
    pub fn on_cancel(&mut self, id: u64) -> Result<(), Violation> {
        match self.phase {
            Phase::InFlight(current) if current == id => Ok(()),
            Phase::InFlight(_) => Err(Violation::protocol("cancel for a request not in flight")),
            _ => Err(Violation::protocol("cancel with nothing in flight")),
        }
    }

    /// Record that the in-flight request has been answered.
    pub fn on_completed(&mut self, id: u64) -> Result<(), Violation> {
        match self.phase {
            Phase::InFlight(current) if current == id => {
                self.phase = Phase::Idle;
                Ok(())
            }
            _ => Err(Violation::protocol(
                "completed a request that was not in flight",
            )),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::protocol::{Op, PROTOCOL_VERSION};

    fn hello() -> Hello {
        Hello {
            protocol: PROTOCOL_VERSION,
        }
    }

    fn enumerate(id: u64) -> Request {
        Request {
            id,
            op: Op::EnumerateDir {
                path: r"C:\Users\bob".into(),
            },
        }
    }

    fn ready() -> Session {
        let mut session = Session::new(OpClass::Enumerate);
        session.on_hello(&hello()).unwrap();
        session
    }

    #[test]
    fn the_happy_path_is_hello_then_alternating_requests() {
        let mut session = ready();
        for id in 1..=3 {
            assert_eq!(
                session.on_request(&enumerate(id)).unwrap(),
                Disposition::Run
            );
            assert!(session.is_in_flight());
            session.on_completed(id).unwrap();
            assert!(!session.is_in_flight());
        }
        assert_eq!(session.served(), 3);
    }

    #[test]
    fn a_request_before_hello_ends_the_session() {
        let mut session = Session::new(OpClass::Enumerate);
        assert_eq!(
            session.on_request(&enumerate(1)),
            Err(Violation::protocol("request before hello"))
        );
    }

    #[test]
    fn a_second_hello_ends_the_session() {
        let mut session = ready();
        assert_eq!(
            session.on_hello(&hello()),
            Err(Violation::protocol("a second hello frame"))
        );
    }

    #[test]
    fn a_mismatched_protocol_version_is_reported_as_a_mismatch() {
        let mut session = Session::new(OpClass::Enumerate);
        let violation = session
            .on_hello(&Hello {
                protocol: PROTOCOL_VERSION + 1,
            })
            .expect_err("a different version must not be accepted");
        assert_eq!(violation.code, ErrorCode::ProtocolMismatch);
    }

    #[test]
    fn a_second_request_while_one_is_in_flight_ends_the_session() {
        let mut session = ready();
        session.on_request(&enumerate(1)).unwrap();
        assert_eq!(
            session.on_request(&enumerate(2)),
            Err(Violation::protocol(
                "a second request while one is in flight"
            ))
        );
    }

    #[test]
    fn a_replayed_or_reordered_id_ends_the_session() {
        let mut session = ready();
        session.on_request(&enumerate(5)).unwrap();
        session.on_completed(5).unwrap();
        for id in [5, 4, 0] {
            let mut replay = Session::new(OpClass::Enumerate);
            replay.on_hello(&hello()).unwrap();
            replay.on_request(&enumerate(5)).unwrap();
            replay.on_completed(5).unwrap();
            assert_eq!(
                replay.on_request(&enumerate(id)),
                Err(Violation::protocol("request id did not increase")),
                "id {id} should not be accepted after 5"
            );
        }
    }

    #[test]
    fn ids_may_skip_forward() {
        let mut session = ready();
        session.on_request(&enumerate(1)).unwrap();
        session.on_completed(1).unwrap();
        assert_eq!(
            session.on_request(&enumerate(9_999)).unwrap(),
            Disposition::Run
        );
    }

    #[test]
    fn cancelling_the_in_flight_request_is_allowed() {
        let mut session = ready();
        session.on_request(&enumerate(1)).unwrap();
        assert_eq!(session.on_cancel(1), Ok(()));
    }

    #[test]
    fn cancelling_an_unknown_id_ends_the_session() {
        let mut session = ready();
        session.on_request(&enumerate(1)).unwrap();
        assert_eq!(
            session.on_cancel(2),
            Err(Violation::protocol("cancel for a request not in flight"))
        );
    }

    #[test]
    fn cancelling_with_nothing_in_flight_ends_the_session() {
        let mut session = ready();
        assert_eq!(
            session.on_cancel(1),
            Err(Violation::protocol("cancel with nothing in flight"))
        );
    }

    #[test]
    fn completing_something_that_is_not_in_flight_ends_the_session() {
        let mut session = ready();
        assert!(session.on_completed(1).is_err());
        session.on_request(&enumerate(1)).unwrap();
        assert!(session.on_completed(2).is_err());
    }

    #[test]
    fn a_session_will_not_serve_unbounded_requests() {
        let mut session = ready();
        for id in 1..=MAX_REQUESTS_PER_SESSION {
            session.on_request(&enumerate(id)).unwrap();
            session.on_completed(id).unwrap();
        }
        assert_eq!(
            session.on_request(&enumerate(MAX_REQUESTS_PER_SESSION + 1)),
            Err(Violation::protocol("too many requests in one session"))
        );
    }

    /// A helper elevated to enumerate cannot be talked into mutating, even by a
    /// perfectly well-formed frame. In a default build the variant does not
    /// exist to send; this covers the signed build where it does.
    #[cfg(feature = "elevated-writes")]
    #[test]
    fn a_scan_elevation_refuses_a_write_verb() {
        let mut session = ready();
        let request = Request {
            id: 1,
            op: Op::Delete {
                path: r"C:\Users\bob\file.txt".into(),
            },
        };
        assert_eq!(
            session.on_request(&request).unwrap(),
            Disposition::Refuse(
                RefusalCode::WrongOpClass,
                "this helper was not elevated for that kind of work"
            )
        );
    }

    #[cfg(feature = "elevated-writes")]
    #[test]
    fn a_mutation_elevation_refuses_an_enumerate_verb() {
        let mut session = Session::new(OpClass::Mutate);
        session.on_hello(&hello()).unwrap();
        assert!(matches!(
            session.on_request(&enumerate(1)).unwrap(),
            Disposition::Refuse(RefusalCode::WrongOpClass, _)
        ));
    }

    /// A refusal is not a violation: the session survives it, which is what
    /// lets the app report per-item outcomes instead of losing the batch.
    #[cfg(feature = "elevated-writes")]
    #[test]
    fn a_refusal_does_not_end_the_session() {
        let mut session = ready();
        let request = Request {
            id: 1,
            op: Op::Delete {
                path: r"C:\Users\bob\file.txt".into(),
            },
        };
        session.on_request(&request).unwrap();
        session.on_completed(1).unwrap();
        assert_eq!(session.on_request(&enumerate(2)).unwrap(), Disposition::Run);
    }
}
