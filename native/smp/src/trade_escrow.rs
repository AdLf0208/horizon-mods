//! Two-phase, dupe-proof cross-region `/trade` escrow state machine.
//!
//! When two trading players live in different regions, no single region holds both inventories at
//! once. Instead of refusing with `"both players must be here"`, settlement runs as a strict
//! take-and-hold state machine:
//!
//! 1. `TakeA` — in A's owning region, verify A's offer + room for B's offer and remove A's offer
//!    atomically. On failure: abort with nothing moved.
//! 2. `TakeB` — A's encoded offer is held in escrow; in B's owning region, verify B's offer + room
//!    for A's offer and remove B's offer atomically. On failure or timeout: transition to `RefundA`.
//! 3. Atomic commit — once BOTH offers are in escrow, check balances, log the trade, and transfer
//!    net coins under `STATE`. On failure: transition to `RefundBoth`.
//! 4. `Deliver` — deliver B's items to A in A's region and A's items to B in B's region (falling
//!    back to `/ah claim` mail if a player's inventory filled or they disconnected).
//! 5. World close — `flush_to_mail` sends every held stack to its rightful owner's `/ah claim` mail
//!    before `save(smp)` so neither crash/shutdown nor disconnect can lose or duplicate any item.

use crate::smp_auction::Whole;

/// Ticks before an uncompleted take or offline delivery falls back cleanly (5 seconds at 20 TPS).
pub(crate) const ESCROW_TIMEOUT_TICKS: u32 = 100;

/// One participant's side of a cross-region trade escrow.
#[derive(Clone, Debug)]
pub(crate) struct EscrowSide<S> {
    pub uuid: u128,
    pub name: String,
    pub offer: Vec<(usize, S)>,
    pub offer_wholes: Vec<Whole>,
    pub money: i64,
}

/// Lifecycle phase of a cross-region trade escrow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EscrowPhase {
    /// Waiting for A's region to atomically verify and remove A's offer.
    TakeA,
    /// A's offer is held in escrow; waiting for B's region to verify and remove B's offer.
    TakeB,
    /// Money has committed; deliver B's offer to A and A's offer to B in their owning regions.
    Deliver { a_done: bool, b_done: bool },
    /// TakeB failed after A's offer was taken: refund A's offer in A's region.
    RefundA { why: String },
    /// Money commit failed after both offers were taken: refund both in their owning regions.
    RefundBoth {
        a_done: bool,
        b_done: bool,
        why: String,
    },
}

/// An active cross-region trade settlement.
#[derive(Clone, Debug)]
pub(crate) struct TradeEscrow<S> {
    pub id: u64,
    pub a: EscrowSide<S>,
    pub b: EscrowSide<S>,
    pub phase: EscrowPhase,
    pub ticks: u32,
    /// True while a region thread is executing a host inventory op for side A outside the lock.
    pub in_flight_a: bool,
    /// True while a region thread is executing a host inventory op for side B outside the lock.
    pub in_flight_b: bool,
}

/// Next local host action a region thread should run for an escrow (outside `STATE` lock).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EscrowStep {
    TakeA,
    TakeB,
    DeliverToA,
    DeliverToB,
    RefundA,
    RefundB,
}

/// Items to deliver to a player's `/ah claim` mail on offline fallback or world shutdown.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MailOut {
    pub uuid: u128,
    pub wholes: Vec<Whole>,
    pub why: &'static str,
}

impl<S> TradeEscrow<S> {
    pub(crate) fn new(id: u64, a: EscrowSide<S>, b: EscrowSide<S>) -> Self {
        Self {
            id,
            a,
            b,
            phase: EscrowPhase::TakeA,
            ticks: 0,
            in_flight_a: false,
            in_flight_b: false,
        }
    }

    pub(crate) fn involves(&self, uuid: u128) -> bool {
        self.a.uuid == uuid || self.b.uuid == uuid
    }

    pub(crate) fn is_done(&self) -> bool {
        matches!(
            self.phase,
            EscrowPhase::Deliver {
                a_done: true,
                b_done: true
            } | EscrowPhase::RefundBoth {
                a_done: true,
                b_done: true,
                ..
            }
        )
    }

    /// Picks the next unlocked step for a region that holds players matching `is_local`,
    /// marking the corresponding `in_flight_*` guard before returning.
    pub(crate) fn claim_step(
        &mut self,
        mut is_local: impl FnMut(u128) -> bool,
    ) -> Option<EscrowStep> {
        match &self.phase {
            EscrowPhase::TakeA if !self.in_flight_a && is_local(self.a.uuid) => {
                self.in_flight_a = true;
                Some(EscrowStep::TakeA)
            }
            EscrowPhase::TakeB if !self.in_flight_b && is_local(self.b.uuid) => {
                self.in_flight_b = true;
                Some(EscrowStep::TakeB)
            }
            EscrowPhase::Deliver { a_done, b_done } => {
                if !a_done && !self.in_flight_a && is_local(self.a.uuid) {
                    self.in_flight_a = true;
                    Some(EscrowStep::DeliverToA)
                } else if !b_done && !self.in_flight_b && is_local(self.b.uuid) {
                    self.in_flight_b = true;
                    Some(EscrowStep::DeliverToB)
                } else {
                    None
                }
            }
            EscrowPhase::RefundA { .. } if !self.in_flight_a && is_local(self.a.uuid) => {
                self.in_flight_a = true;
                Some(EscrowStep::RefundA)
            }
            EscrowPhase::RefundBoth { a_done, b_done, .. } => {
                if !a_done && !self.in_flight_a && is_local(self.a.uuid) {
                    self.in_flight_a = true;
                    Some(EscrowStep::RefundA)
                } else if !b_done && !self.in_flight_b && is_local(self.b.uuid) {
                    self.in_flight_b = true;
                    Some(EscrowStep::RefundB)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Completes `TakeA`. Returns `Err(why)` when the escrow should be removed (nothing was taken).
    pub(crate) fn finish_take_a(&mut self, result: Result<(), String>) -> Result<(), String> {
        self.in_flight_a = false;
        match result {
            Ok(()) => {
                self.phase = EscrowPhase::TakeB;
                self.ticks = 0;
                Ok(())
            }
            Err(why) => Err(why),
        }
    }

    /// Completes `TakeB` and runs `commit` (atomic balance check + transfer + audit log).
    /// Returns `Ok(())` if committed (now in `Deliver`), or `Err(why)` if transitioned to
    /// `RefundA` or `RefundBoth` (items still safely held in escrow until refunded).
    pub(crate) fn finish_take_b(
        &mut self,
        take_result: Result<(), String>,
        commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.in_flight_b = false;
        if let Err(why) = take_result {
            self.phase = EscrowPhase::RefundA { why: why.clone() };
            self.ticks = 0;
            return Err(why);
        }
        match commit() {
            Ok(()) => {
                self.phase = EscrowPhase::Deliver {
                    a_done: false,
                    b_done: false,
                };
                self.ticks = 0;
                Ok(())
            }
            Err(why) => {
                self.phase = EscrowPhase::RefundBoth {
                    a_done: false,
                    b_done: false,
                    why: why.clone(),
                };
                self.ticks = 0;
                Err(why)
            }
        }
    }

    /// Marks delivery to side A or B complete. Returns `true` when the escrow is finished.
    pub(crate) fn finish_deliver(&mut self, to_a: bool) -> bool {
        if to_a {
            self.in_flight_a = false;
        } else {
            self.in_flight_b = false;
        }
        if let EscrowPhase::Deliver { a_done, b_done } = &mut self.phase {
            if to_a {
                *a_done = true;
            } else {
                *b_done = true;
            }
        }
        self.is_done()
    }

    /// Marks refund to side A or B complete. Returns `Some(why)` when all refunds are finished
    /// and the escrow can be removed.
    pub(crate) fn finish_refund(&mut self, to_a: bool) -> Option<String> {
        if to_a {
            self.in_flight_a = false;
        } else {
            self.in_flight_b = false;
        }
        match &mut self.phase {
            EscrowPhase::RefundA { why } if to_a => Some(why.clone()),
            EscrowPhase::RefundBoth {
                a_done,
                b_done,
                why,
            } => {
                if to_a {
                    *a_done = true;
                } else {
                    *b_done = true;
                }
                (*a_done && *b_done).then(|| why.clone())
            }
            _ => None,
        }
    }

    /// Global tick maintenance: handles disconnects and timeouts without losing or duping items.
    /// Returns `(remove_escrow, abort_reason_for_both, mail_fallbacks)`.
    pub(crate) fn tick_global(
        &mut self,
        mut is_online: impl FnMut(u128) -> bool,
    ) -> (bool, Option<String>, Vec<MailOut>) {
        self.ticks = self.ticks.saturating_add(1);
        let mut mailed = Vec::new();
        match &mut self.phase {
            EscrowPhase::TakeA => {
                if !self.in_flight_a
                    && (!is_online(self.a.uuid) || self.ticks >= ESCROW_TIMEOUT_TICKS)
                {
                    let why = if !is_online(self.a.uuid) {
                        format!("{} is gone", self.a.name)
                    } else {
                        "trade timed out".into()
                    };
                    return (true, Some(why), mailed);
                }
            }
            EscrowPhase::TakeB => {
                if !self.in_flight_b
                    && (!is_online(self.b.uuid) || self.ticks >= ESCROW_TIMEOUT_TICKS)
                {
                    let why = if !is_online(self.b.uuid) {
                        format!("{} is gone", self.b.name)
                    } else {
                        "trade timed out".into()
                    };
                    self.phase = EscrowPhase::RefundA { why };
                    self.ticks = 0;
                }
            }
            EscrowPhase::Deliver { a_done, b_done } => {
                if !*a_done
                    && !self.in_flight_a
                    && (!is_online(self.a.uuid) || self.ticks >= ESCROW_TIMEOUT_TICKS)
                {
                    if !self.b.offer_wholes.is_empty() {
                        mailed.push(MailOut {
                            uuid: self.a.uuid,
                            wholes: std::mem::take(&mut self.b.offer_wholes),
                            why: "trade delivery",
                        });
                    }
                    *a_done = true;
                }
                if !*b_done
                    && !self.in_flight_b
                    && (!is_online(self.b.uuid) || self.ticks >= ESCROW_TIMEOUT_TICKS)
                {
                    if !self.a.offer_wholes.is_empty() {
                        mailed.push(MailOut {
                            uuid: self.b.uuid,
                            wholes: std::mem::take(&mut self.a.offer_wholes),
                            why: "trade delivery",
                        });
                    }
                    *b_done = true;
                }
                if *a_done && *b_done {
                    return (true, None, mailed);
                }
            }
            EscrowPhase::RefundA { why } => {
                if !self.in_flight_a
                    && (!is_online(self.a.uuid) || self.ticks >= ESCROW_TIMEOUT_TICKS)
                {
                    if !self.a.offer_wholes.is_empty() {
                        mailed.push(MailOut {
                            uuid: self.a.uuid,
                            wholes: std::mem::take(&mut self.a.offer_wholes),
                            why: "trade refund",
                        });
                    }
                    return (true, Some(why.clone()), mailed);
                }
            }
            EscrowPhase::RefundBoth {
                a_done,
                b_done,
                why,
            } => {
                if !*a_done
                    && !self.in_flight_a
                    && (!is_online(self.a.uuid) || self.ticks >= ESCROW_TIMEOUT_TICKS)
                {
                    if !self.a.offer_wholes.is_empty() {
                        mailed.push(MailOut {
                            uuid: self.a.uuid,
                            wholes: std::mem::take(&mut self.a.offer_wholes),
                            why: "trade refund",
                        });
                    }
                    *a_done = true;
                }
                if !*b_done
                    && !self.in_flight_b
                    && (!is_online(self.b.uuid) || self.ticks >= ESCROW_TIMEOUT_TICKS)
                {
                    if !self.b.offer_wholes.is_empty() {
                        mailed.push(MailOut {
                            uuid: self.b.uuid,
                            wholes: std::mem::take(&mut self.b.offer_wholes),
                            why: "trade refund",
                        });
                    }
                    *b_done = true;
                }
                if *a_done && *b_done {
                    return (true, Some(why.clone()), mailed);
                }
            }
        }
        (false, None, mailed)
    }

    /// World closing: return every held stack to its rightful owner's `/ah claim` mail.
    pub(crate) fn flush_to_mail(self) -> Vec<MailOut> {
        let mut out = Vec::new();
        match self.phase {
            EscrowPhase::TakeA => {}
            EscrowPhase::TakeB | EscrowPhase::RefundA { .. } => {
                if !self.a.offer_wholes.is_empty() {
                    out.push(MailOut {
                        uuid: self.a.uuid,
                        wholes: self.a.offer_wholes,
                        why: "trade refund",
                    });
                }
            }
            EscrowPhase::RefundBoth { a_done, b_done, .. } => {
                if !a_done && !self.a.offer_wholes.is_empty() {
                    out.push(MailOut {
                        uuid: self.a.uuid,
                        wholes: self.a.offer_wholes,
                        why: "trade refund",
                    });
                }
                if !b_done && !self.b.offer_wholes.is_empty() {
                    out.push(MailOut {
                        uuid: self.b.uuid,
                        wholes: self.b.offer_wholes,
                        why: "trade refund",
                    });
                }
            }
            EscrowPhase::Deliver { a_done, b_done } => {
                if !a_done && !self.b.offer_wholes.is_empty() {
                    out.push(MailOut {
                        uuid: self.a.uuid,
                        wholes: self.b.offer_wholes,
                        why: "trade delivery",
                    });
                }
                if !b_done && !self.a.offer_wholes.is_empty() {
                    out.push(MailOut {
                        uuid: self.b.uuid,
                        wholes: self.a.offer_wholes,
                        why: "trade delivery",
                    });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u128 = 1;
    const B: u128 = 2;

    fn whole(item: &str, count: u32) -> Whole {
        Whole {
            item: item.into(),
            count,
            data: format!("{item}:{count}"),
        }
    }

    fn escrow() -> TradeEscrow<&'static str> {
        TradeEscrow::new(
            1,
            EscrowSide {
                uuid: A,
                name: "Alex".into(),
                offer: vec![(0, "diamond")],
                offer_wholes: vec![whole("minecraft:diamond", 4)],
                money: 50,
            },
            EscrowSide {
                uuid: B,
                name: "Steve".into(),
                offer: vec![(1, "emerald")],
                offer_wholes: vec![whole("minecraft:emerald", 2)],
                money: 0,
            },
        )
    }

    #[test]
    fn cross_region_happy_path_takes_commits_and_delivers_once_each() {
        let mut e = escrow();
        // Region B cannot claim TakeA.
        assert_eq!(e.claim_step(|u| u == B), None);
        // Region A claims TakeA; concurrent claim blocked while in_flight_a.
        assert_eq!(e.claim_step(|u| u == A), Some(EscrowStep::TakeA));
        assert_eq!(e.claim_step(|u| u == A), None);
        assert!(e.finish_take_a(Ok(())).is_ok());
        assert_eq!(e.phase, EscrowPhase::TakeB);

        // Region A cannot claim TakeB; Region B claims TakeB and commits.
        assert_eq!(e.claim_step(|u| u == A), None);
        assert_eq!(e.claim_step(|u| u == B), Some(EscrowStep::TakeB));
        let mut committed = false;
        assert!(
            e.finish_take_b(Ok(()), || {
                committed = true;
                Ok(())
            })
            .is_ok()
        );
        assert!(committed);
        assert_eq!(
            e.phase,
            EscrowPhase::Deliver {
                a_done: false,
                b_done: false
            }
        );

        // Deliver to A in Region A, then to B in Region B.
        assert_eq!(e.claim_step(|u| u == A), Some(EscrowStep::DeliverToA));
        assert!(!e.finish_deliver(true));
        // Already delivered to A: cannot double-deliver!
        assert_eq!(e.claim_step(|u| u == A), None);

        assert_eq!(e.claim_step(|u| u == B), Some(EscrowStep::DeliverToB));
        assert!(e.finish_deliver(false));
        assert!(e.is_done());
    }

    #[test]
    fn take_b_failure_refunds_a_without_moving_money_or_losing_items() {
        let mut e = escrow();
        assert_eq!(e.claim_step(|u| u == A), Some(EscrowStep::TakeA));
        assert!(e.finish_take_a(Ok(())).is_ok());

        assert_eq!(e.claim_step(|u| u == B), Some(EscrowStep::TakeB));
        let mut commit_called = false;
        let err = e
            .finish_take_b(Err("Steve no longer holds their offer".into()), || {
                commit_called = true;
                Ok(())
            })
            .unwrap_err();
        assert!(!commit_called, "commit must never run when TakeB fails");
        assert!(err.contains("no longer holds"));
        assert!(matches!(e.phase, EscrowPhase::RefundA { .. }));

        // Region A refunds A's held items and finishes the escrow.
        assert_eq!(e.claim_step(|u| u == B), None);
        assert_eq!(e.claim_step(|u| u == A), Some(EscrowStep::RefundA));
        let done_why = e.finish_refund(true).expect("refund completes escrow");
        assert!(done_why.contains("no longer holds"));
    }

    #[test]
    fn commit_failure_after_both_takes_refunds_both_sides() {
        let mut e = escrow();
        assert_eq!(e.claim_step(|u| u == A), Some(EscrowStep::TakeA));
        assert!(e.finish_take_a(Ok(())).is_ok());
        assert_eq!(e.claim_step(|u| u == B), Some(EscrowStep::TakeB));
        let err = e
            .finish_take_b(Ok(()), || Err("insufficient balance".into()))
            .unwrap_err();
        assert!(err.contains("insufficient balance"));
        assert!(matches!(
            e.phase,
            EscrowPhase::RefundBoth {
                a_done: false,
                b_done: false,
                ..
            }
        ));

        assert_eq!(e.claim_step(|u| u == A), Some(EscrowStep::RefundA));
        assert!(e.finish_refund(true).is_none());
        assert_eq!(e.claim_step(|u| u == B), Some(EscrowStep::RefundB));
        assert!(e.finish_refund(false).is_some());
    }

    #[test]
    fn disconnect_and_shutdown_mail_held_items_to_rightful_owners_without_dupe() {
        // 1. Shutdown while in TakeB: only A's items were taken -> mailed to A only.
        let mut e1 = escrow();
        e1.claim_step(|u| u == A);
        e1.finish_take_a(Ok(())).unwrap();
        let mail1 = e1.flush_to_mail();
        assert_eq!(mail1.len(), 1);
        assert_eq!(mail1[0].uuid, A);
        assert_eq!(mail1[0].wholes[0].item, "minecraft:diamond");

        // 2. Shutdown after Commit while A already received B's items, B has not received A's:
        // ONLY B gets A's items via mail (A is already done -> zero duplication!).
        let mut e2 = escrow();
        e2.claim_step(|u| u == A);
        e2.finish_take_a(Ok(())).unwrap();
        e2.claim_step(|u| u == B);
        e2.finish_take_b(Ok(()), || Ok(())).unwrap();
        e2.claim_step(|u| u == A);
        assert!(!e2.finish_deliver(true));
        let mail2 = e2.flush_to_mail();
        assert_eq!(mail2.len(), 1);
        assert_eq!(mail2[0].uuid, B);
        assert_eq!(mail2[0].wholes[0].item, "minecraft:diamond");

        // 3. Player B disconnects during TakeB: tick_global transitions to RefundA; then A disconnects -> mailed to A.
        let mut e3 = escrow();
        e3.claim_step(|u| u == A);
        e3.finish_take_a(Ok(())).unwrap();
        let (done, _, mail) = e3.tick_global(|u| u == A);
        assert!(!done);
        assert!(mail.is_empty());
        assert!(matches!(e3.phase, EscrowPhase::RefundA { .. }));
        let (done, why, mail) = e3.tick_global(|_| false);
        assert!(done);
        assert!(why.is_some());
        assert_eq!(mail.len(), 1);
        assert_eq!(mail[0].uuid, A);
    }
}
