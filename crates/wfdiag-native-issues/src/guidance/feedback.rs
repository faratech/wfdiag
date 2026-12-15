//! Human feedback is separate from measured outcomes. A sequence identifies a
//! recheck even if two observations share a timestamp or old rows roll off.
use super::{Case, Symptom};
use crate::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub session_id: String,
    pub sequence: u64,
    pub at: Timestamp,
}

impl Checkpoint {
    #[must_use]
    pub fn label(&self) -> String {
        format!(
            "Recheck {} · {} UTC",
            self.sequence,
            self.at.format("%Y-%m-%d %H:%M:%S")
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymptomFeedback {
    pub checkpoint: Checkpoint,
    pub at: Timestamp,
    pub answer: SymptomAnswer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymptomAnswer {
    Fixed,
    Better,
    Same,
    Worse,
    CameBack,
    NotTried,
}

impl SymptomAnswer {
    pub const ALL: [Self; 6] = [
        Self::Fixed,
        Self::Better,
        Self::Same,
        Self::Worse,
        Self::CameBack,
        Self::NotTried,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fixed => "Fixed",
            Self::Better => "Better",
            Self::Same => "Same",
            Self::Worse => "Worse",
            Self::CameBack => "Came back",
            Self::NotTried => "Haven’t tried yet",
        }
    }
}

impl Case {
    /// Derive stable identities for old cases with no saved sequence counter.
    #[must_use]
    pub fn checkpoint(&self, index: usize) -> Option<Checkpoint> {
        let row = self.rechecks.get(index)?;
        let count = self.rechecks.len() as u64;
        Some(Checkpoint {
            at: row.at,
            session_id: self.session_id.clone(),
            sequence: self.recheck_sequence.max(count) - count + index as u64 + 1,
        })
    }

    #[must_use]
    pub fn latest_checkpoint(&self) -> Option<Checkpoint> {
        self.checkpoint(self.rechecks.len().checked_sub(1)?)
    }

    /// An old callback cannot rate a new session, even after clearing History.
    pub fn rate_recheck(
        &mut self,
        target: &Checkpoint,
        answer: SymptomAnswer,
        at: Timestamp,
    ) -> bool {
        if self.latest_checkpoint().as_ref() != Some(target) {
            return false;
        }
        if matches!(
            answer,
            SymptomAnswer::Same
                | SymptomAnswer::Worse
                | SymptomAnswer::CameBack
                | SymptomAnswer::Better
        ) {
            self.symptom_resolved = false;
        }
        if self
            .feedback
            .last()
            .is_some_and(|last| &last.checkpoint == target && last.answer == answer)
        {
            return true;
        }
        self.feedback.push(SymptomFeedback {
            checkpoint: target.clone(),
            at,
            answer,
        });
        self.feedback
            .drain(..self.feedback.len().saturating_sub(24));
        true
    }

    /// Suggest an observation before repeating an action that did not help.
    #[must_use]
    pub fn recurrence_advice(&self) -> Option<&'static str> {
        if self.symptom_resolved
            || !matches!(
                self.feedback.last()?.answer,
                SymptomAnswer::Same | SymptomAnswer::Worse | SymptomAnswer::CameBack
            )
        {
            return None;
        }
        Some(match self.symptom {
            Some(Symptom::Slow | Symptom::Gaming) => {
                "Mark the next delay in a new performance recording. Compare the readings around the mark before repeating a change."
            }
            Some(Symptom::Internet) => {
                "Check whether another device loses its connection at the same time before changing this PC again."
            }
            Some(Symptom::Audio | Symptom::Printer) => {
                "Compare the affected device with another available device before repeating a service change."
            }
            Some(Symptom::Battery) => {
                "Compare the same workload on battery and external power. Note the charge before and after."
            }
            Some(Symptom::Space) => {
                "Compare measured storage categories with a previous scan before removing anything else."
            }
            _ => {
                "Find the time the symptom returned on the timeline. Compare nearby events with the last attempt before repeating it."
            }
        })
    }
}
