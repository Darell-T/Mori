use kratos_crews::findings::{FindingRefused, StoredFinding};
use kratos_crews::run::{self, DecisionEvent, PhaseEvent, Refused, RunEvent};
use kratos_protocol::crews::{
    AgentState, CrewFeedKind, CrewRole, CrewRun, CrewRunId, CrewWork, DecisionQuestion,
    DisputeRuling, DisputeRulingRequest, FindingId, Phase, RosterSlotId, RunState,
};
use kratos_store::{NewFeedEntry, StoreError, StoredCrewRun};

use crate::crews::contract_change::members_ready_for_answer;
use crate::crews::prompts::finding_line;
use crate::crews::restart::feed_entry;
use crate::crews::runner::{CrewRunContext, CrewRunnerError, transition_with_feed};
use crate::crews::tools::{current_round, finding_writes, saved_findings};

pub(super) enum Disagreement {
    None,
    WaitsForUser(Box<StoredCrewRun>),
}

pub(super) async fn ask_user_about_deadlock(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    orchestrator_slot: &RosterSlotId,
) -> Result<Disagreement, CrewRunnerError> {
    let lookup = run_id.clone();
    let (stored, findings) = ctx
        .store
        .call(move |store| {
            Ok::<_, StoreError>((store.crew_run(&lookup)?, saved_findings(store, &lookup)?))
        })
        .await?;
    if asked_finding(&stored.run).is_some() {
        return Ok(Disagreement::WaitsForUser(Box::new(stored)));
    }
    let Some((id, finding)) = findings.next_for_user(stored.run.rules.disputes_before_asking)
    else {
        return Ok(Disagreement::None);
    };
    let entry = NewFeedEntry {
        slot_id: orchestrator_slot.clone(),
        role: CrewRole::Orchestrator,
        kind: CrewFeedKind::QuestionAsked,
        summary: question(id, finding),
    };
    let question = DecisionEvent::AskQuestion(DecisionQuestion::DisputedBlocker(id));
    let asking = RunEvent::Phase(PhaseEvent::Decision(question));
    let waiting = transition_with_feed(ctx, run_id, asking, entry).await?;
    Ok(Disagreement::WaitsForUser(Box::new(waiting)))
}

fn question(id: FindingId, finding: &StoredFinding) -> String {
    format!(
        "The crew could not agree on {id}. Should it be fixed, or left as it is?\n{}",
        finding_line(id, finding)
    )
}

fn asked_finding(run: &CrewRun) -> Option<FindingId> {
    let (RunState::NoPrYet(CrewWork::InPhase(phase))
    | RunState::PrOpen {
        work: CrewWork::InPhase(phase),
        ..
    }) = &run.state
    else {
        return None;
    };
    if let Phase::DecidingAfterReview {
        decider: AgentState::NeedsYou(DecisionQuestion::DisputedBlocker(id)),
        ..
    } = phase
    {
        Some(*id)
    } else {
        None
    }
}

pub(super) async fn save_ruling(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    request: DisputeRulingRequest,
) -> Result<StoredCrewRun, CrewRunnerError> {
    let members = members_ready_for_answer(ctx, run_id).await?;
    let DisputeRulingRequest { finding_id, ruling } = request;
    let decision = match ruling {
        DisputeRuling::FixIt => "has to be fixed",
        DisputeRuling::LeaveIt => "stays as it is",
    };
    let entry = feed_entry(
        &members,
        CrewRole::Orchestrator,
        CrewFeedKind::QuestionResolved,
        &format!("You decided that {finding_id} {decision}."),
    );
    let run_id = run_id.clone();
    ctx.store
        .call(move |store| {
            let round = current_round(&store.crew_run(&run_id)?.run);
            let before = saved_findings(store, &run_id)?;
            let mut after = before.clone();
            let ruled = after.rule(finding_id, round, ruling);
            let writes = finding_writes(&before, &after);
            store.transition_crew_run_with_findings(&run_id, &writes, &entry, |current| {
                ruled.map_err(|_: FindingRefused| Refused::MismatchedAnswer)?;
                if asked_finding(current) != Some(finding_id) {
                    return Err(Refused::MismatchedAnswer);
                }
                run::apply(
                    current,
                    RunEvent::Phase(PhaseEvent::Decision(DecisionEvent::AnswerQuestion)),
                )
            })
        })
        .await?
        .map_err(|_| CrewRunnerError::QuestionClosed)
}
