//! Full Scan consent belongs to the current conversation and evidence.
//! Provider text can only suggest a scan. Admission and the continuation
//! are one service operation so they cannot race one another in the shell.
use super::{AppService, DispatchOutcome, PendingAiIntent, RejectReason};
use crate::{AppEvent, ChatEvent, FullScanRequest, SnapshotChanges};
use wfdiag_native_diagnostics::ScanKind;

impl AppService {
    /// Invalidate both an existing offer and one still travelling back
    /// from the chat worker, including rechecks that keep the session ID.
    pub(super) fn retire_scan_offer(&mut self) {
        self.scan_question = None;
        if self.snapshot.ai.chat.full_scan_request.take().is_some() {
            self.queue.mark_changes(SnapshotChanges::AI_CHAT);
        }
    }

    fn current_scan_source(&self, source: &str) -> bool {
        !source.is_empty()
            && !self.snapshot.ai.summary_only
            && self.findings_current()
            && self.scan.committed_snapshot().session_id.as_deref() == Some(source)
            && self
                .scan
                .committed_snapshot()
                .scan_kind
                .is_some_and(|kind| kind != ScanKind::Full)
    }

    pub(super) fn offer_full_scan(&mut self, source_scan_id: String, reason: String) {
        let Some((turn, _)) = &self.scan_question else {
            return;
        };
        if self.chat_turn != Some(*turn)
            || !self.current_scan_source(&source_scan_id)
            || self.snapshot.ai.chat.full_scan_request.is_some()
        {
            return;
        }
        self.snapshot.ai.chat.full_scan_request = Some(FullScanRequest {
            turn: Some(*turn),
            source_scan_id: source_scan_id.clone(),
            scope: self.assistant_scan_summary(ScanKind::Full),
            reason: reason.clone(),
        });
        self.queue
            .push(AppEvent::Chat(ChatEvent::FullScanRequested {
                source_scan_id,
                reason,
            }));
    }

    /// Both a click and a typed answer arrive here. Never infer permission
    /// from a model message or carry an answer forward to a later offer.
    pub(super) fn answer_full_scan(
        &mut self,
        request: &FullScanRequest,
        approve: bool,
    ) -> DispatchOutcome {
        let Some((turn, prompt)) = &self.scan_question else {
            return DispatchOutcome::Ignored {
                detail: "No Full Scan request is pending.",
            };
        };
        if self.snapshot.ai.chat.full_scan_request.as_ref() != Some(request)
            || self.chat_turn != Some(*turn)
            || request.turn != Some(*turn)
        {
            return DispatchOutcome::Ignored {
                detail: "The Full Scan request changed.",
            };
        }
        if !approve {
            self.retire_scan_offer();
            return DispatchOutcome::accepted();
        }
        if !self.current_scan_source(&request.source_scan_id)
            || !self.snapshot.settings.ai_enabled
            || request.scope != self.assistant_scan_summary(ScanKind::Full)
        {
            self.retire_scan_offer();
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail:
                    "The scan or assistant settings changed. Ask again before running a Full Scan."
                        .into(),
            });
        }
        if self.chat_pending.is_some()
            || self.pending_intent.is_some()
            || self.snapshot.ai.review.is_some()
            || self.chat_consent.is_some()
            || self.chat_policy_write.is_some()
        {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "Finish the pending AI request before starting a Full Scan.".into(),
            });
        }
        let prompt = prompt.clone();
        let started = self.start_assistant_scan(ScanKind::Full, None, false);
        if !started.is_accepted() {
            return started;
        }
        // start_scan retired this exact decision. Only a committed Full
        // Scan and its matching issue projection may release the question.
        self.queue.mark_changes(SnapshotChanges::SCAN);
        self.park_intent(
            &PendingAiIntent::AfterFullScan { prompt },
            "Running a Full Scan. Your original question will continue when the results are ready.",
        )
    }
}
