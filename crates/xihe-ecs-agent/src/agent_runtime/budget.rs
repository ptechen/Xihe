//! Per-turn budgets with optional extensions for a host-selected tool subset.

/// Independent ceilings for model rounds and tool invocations.
#[derive(Clone, Copy, Debug)]
pub struct ToolLimits {
    /// Number of model requests, including the final answer.
    pub rounds: usize,
    /// Maximum number of calls across all batches.
    pub calls: usize,
}

/// Tools the host may advertise on a model request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoundAccess {
    /// Use the normal authorized catalog.
    Standard,
    /// Keep only the subset eligible for an extension.
    Restricted,
    /// Reserve the last round for an answer without tool calls.
    TextOnly,
}

/// Account only completed dispatch attempts, preflighting the full batch before dispatch.
#[derive(Debug)]
pub struct ToolBudget {
    standard: ToolLimits,
    extended: ToolLimits,
    rounds: usize,
    calls: usize,
    eligible: bool,
    access: Option<RoundAccess>,
}

impl ToolBudget {
    /// Begin a turn. Extension ceilings cannot decrease the ordinary budget.
    pub fn new(standard: ToolLimits, extended: ToolLimits) -> Self {
        Self {
            standard,
            extended: ToolLimits {
                rounds: extended.rounds.max(standard.rounds),
                calls: extended.calls.max(standard.calls),
            },
            rounds: 0,
            calls: 0,
            eligible: false,
            access: None,
        }
    }

    fn limits(&self) -> ToolLimits {
        if self.eligible {
            self.extended
        } else {
            self.standard
        }
    }

    /// Whether another model request may begin.
    pub fn has_round(&self) -> bool {
        self.rounds < self.limits().rounds
    }

    /// Charge one round, returning the applicable catalog restriction.
    pub fn begin_round(&mut self) -> Option<RoundAccess> {
        self.access = None;
        if !self.has_round() {
            return None;
        }
        self.rounds += 1;
        self.access = Some(if !self.eligible {
            RoundAccess::Standard
        } else if self.rounds == self.extended.rounds || self.calls >= self.extended.calls {
            RoundAccess::TextOnly
        } else if self.rounds > self.standard.rounds || self.calls >= self.standard.calls {
            RoundAccess::Restricted
        } else {
            RoundAccess::Standard
        });
        self.access
    }

    /// Preflight all calls. The host supplies eligibility from actual bindings, never a name prefix.
    pub fn begin_batch(&mut self, count: usize, eligible: bool) -> Result<(), &'static str> {
        if !self.tools_allowed() || count == 0 {
            return Err("当前轮次不接受工具调用");
        }
        let extended = eligible && (self.calls == 0 || self.eligible);
        if !extended && self.rounds > self.standard.rounds {
            return Err("达到工具调用轮次上限");
        }
        let limits = if extended {
            self.extended
        } else {
            self.standard
        };
        if count > limits.calls.saturating_sub(self.calls) {
            return Err("本轮工具调用已达上限");
        }
        self.eligible = extended;
        Ok(())
    }

    fn tools_allowed(&self) -> bool {
        matches!(
            self.access,
            Some(RoundAccess::Standard | RoundAccess::Restricted)
        )
    }

    /// Check a group without spending its budget. Direct skill commands can
    /// spend the ordinary call allowance before the first model request.
    pub fn allows(&self, count: usize) -> bool {
        (self.rounds == 0 || self.tools_allowed())
            && count <= self.limits().calls.saturating_sub(self.calls)
    }

    /// Charge one invocation, including direct dispatch without a model round.
    pub fn record_call(&mut self) -> Result<(), &'static str> {
        if !self.allows(1) {
            return Err("本轮工具调用已达上限");
        }
        self.calls += 1;
        Ok(())
    }

    /// Count of charged calls.
    pub fn calls(&self) -> usize {
        self.calls
    }
}

#[test]
fn rejected_batches_do_not_consume_capacity_or_extend_the_turn() {
    let mut budget = ToolBudget::new(
        ToolLimits {
            rounds: 1,
            calls: 1,
        },
        ToolLimits {
            rounds: 3,
            calls: 2,
        },
    );
    assert!(budget.begin_batch(1, true).is_err());
    assert_eq!(budget.begin_round(), Some(RoundAccess::Standard));
    assert!(budget.begin_batch(usize::MAX, true).is_err());
    assert!(!budget.has_round());
    assert_eq!(budget.calls(), 0);
    budget.begin_batch(1, true).unwrap();
    budget.record_call().unwrap();
    assert_eq!(budget.begin_round(), Some(RoundAccess::Restricted));
    assert!(budget.begin_batch(1, false).is_err());
    assert_eq!(budget.begin_round(), Some(RoundAccess::TextOnly));
    assert!(budget.begin_batch(1, true).is_err());
    assert!(budget.record_call().is_err());
    assert_eq!(budget.begin_round(), None);
}

#[test]
fn direct_commands_spend_calls_without_spending_or_extending_rounds() {
    let mut budget = ToolBudget::new(
        ToolLimits {
            rounds: 1,
            calls: 1,
        },
        ToolLimits {
            rounds: 3,
            calls: 4,
        },
    );
    budget.record_call().unwrap();
    assert_eq!(budget.calls(), 1);
    assert!(budget.record_call().is_err());
    assert_eq!(budget.begin_round(), Some(RoundAccess::Standard));
    assert!(budget.begin_batch(1, true).is_err());
    assert_eq!(budget.begin_round(), None);
}
