use std::num::NonZeroU8;

use kratos_crews::run::{
    AgentState, AgentWaitEvent, AutoCheckEvent, AutoCheckStatus, BaseBranchCheck, BaseBranchEvent,
    BlockerStatus, BoardPostId, BreakerTrip, BuilderQuestion, CrewMembers, CrewRules, CrewRun,
    CrewWork, DecisionEvent, DecisionQuestion, EndEvent, EndReason, FindingId, LandingEvent,
    LandingStep, NonEmpty, PartEvent, PartId, PartRun, PartState, Phase, PhaseEvent, PhaseSnapshot,
    PlanAnswer, PlanEvent, PlanQuestion, PrNumber, ProposalId, Refused, RestartEvent, ReviewEvent,
    ReviewerNeverAsks, RosterSlotId, Round, RoundLimit, RunEvent, RunState, UserRequestId, apply,
};
use kratos_protocol::{ApprovalId, QuestionId, Timestamp};

fn one() -> NonZeroU8 {
    NonZeroU8::MIN
}

fn two() -> NonZeroU8 {
    NonZeroU8::new(2).unwrap()
}

fn part(id: &str, builder: &str, state: PartState) -> PartRun {
    PartRun {
        part_id: PartId::new(id.to_owned()),
        builder: RosterSlotId::new(builder.to_owned()),
        state,
    }
}

fn working_part(id: &str) -> PartRun {
    part(id, "b1", PartState::BuilderWorking(AgentState::Running))
}

fn single_working() -> NonEmpty<PartRun> {
    NonEmpty::singleton(working_part("p1"))
}

fn declare_done(auto_check: AutoCheckStatus, blockers: BlockerStatus) -> RunEvent {
    RunEvent::Phase(PhaseEvent::Decision(DecisionEvent::DeclareDone {
        auto_check,
        blockers,
    }))
}

fn run_in_phase(members: CrewMembers, max_parallel: NonZeroU8, phase: Phase) -> CrewRun {
    CrewRun {
        members,
        rules: CrewRules::default(),
        round_limit: RoundLimit::DEFAULT,
        max_parallel_builders: max_parallel,
        state: RunState::NoPrYet(CrewWork::InPhase(phase)),
    }
}

fn run_deciding_round(round: u8) -> CrewRun {
    run_in_phase(
        CrewMembers::OrchestratorBuilderAndReviewer,
        one(),
        Phase::DecidingAfterReview {
            round: Round::new(round).unwrap(),
            decider: AgentState::Running,
        },
    )
}

fn ts() -> Timestamp {
    Timestamp::try_from("2026-12-20T15:40:00.000Z".to_owned()).unwrap()
}

#[test]
fn declare_done_is_refused_outside_deciding_after_review() {
    let r1 = Round::FIRST;
    let states = vec![
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::WritingPlan(AgentState::Running),
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::CheckingBaseBranch(BaseBranchCheck::TestsRunning),
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::Building {
                round: r1,
                parts: single_working(),
            },
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::AutoCheck { round: r1 },
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::Reviewing {
                round: r1,
                reviewer: AgentState::Running,
            },
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::Landing(LandingStep::UpdatingFromMain),
        ),
        CrewRun {
            members: CrewMembers::OrchestratorBuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::DEFAULT,
            max_parallel_builders: one(),
            state: RunState::NoPrYet(CrewWork::Finished),
        },
        CrewRun {
            members: CrewMembers::OrchestratorBuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::DEFAULT,
            max_parallel_builders: one(),
            state: RunState::NoPrYet(CrewWork::PausedByBreaker {
                paused_in: PhaseSnapshot::AutoCheck(r1),
                trip: BreakerTrip::RoundLimitReached,
            }),
        },
        CrewRun {
            members: CrewMembers::OrchestratorBuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::DEFAULT,
            max_parallel_builders: one(),
            state: RunState::Ended {
                ended_in: PhaseSnapshot::Building(r1),
                reason: EndReason::StoppedByYou,
            },
        },
    ];

    for run in states {
        assert_eq!(
            apply(
                &run,
                declare_done(AutoCheckStatus::Passed, BlockerStatus::NoneOpen),
            ),
            Err(Refused::NotInDecidingAfterReview),
            "expected refusal for state {:?}",
            run.state
        );
    }
}

#[test]
fn declare_done_is_refused_while_auto_check_fails() {
    let checking = run_in_phase(
        CrewMembers::OrchestratorBuilderAndReviewer,
        one(),
        Phase::AutoCheck {
            round: Round::FIRST,
        },
    );
    let back_to_building = apply(
        &checking,
        RunEvent::Phase(PhaseEvent::AutoCheck(AutoCheckEvent::Failed {
            parts: single_working(),
        })),
    )
    .unwrap();
    assert_eq!(
        apply(
            &back_to_building,
            declare_done(AutoCheckStatus::Passed, BlockerStatus::NoneOpen),
        ),
        Err(Refused::NotInDecidingAfterReview)
    );

    let deciding = run_deciding_round(1);
    assert_eq!(
        apply(
            &deciding,
            declare_done(AutoCheckStatus::Failed, BlockerStatus::NoneOpen),
        ),
        Err(Refused::AutoCheckFailed)
    );
}

#[test]
fn declare_done_is_refused_while_blocker_is_open() {
    let deciding = run_deciding_round(1);
    let blocker = FindingId::new(1).unwrap();
    assert_eq!(
        apply(
            &deciding,
            declare_done(
                AutoCheckStatus::Passed,
                BlockerStatus::Open(NonEmpty::singleton(blocker)),
            ),
        ),
        Err(Refused::OpenBlockers)
    );
}

#[test]
fn round_limit_grows_by_one_per_one_more_round() {
    let deciding_r3 = run_deciding_round(3);
    assert_eq!(deciding_r3.round_limit, RoundLimit::new(3).unwrap());

    let paused_r3 = apply(
        &deciding_r3,
        RunEvent::Phase(PhaseEvent::Decision(DecisionEvent::SendBack {
            parts: single_working(),
        })),
    )
    .unwrap();
    assert_eq!(
        paused_r3.state,
        RunState::NoPrYet(CrewWork::PausedByBreaker {
            paused_in: PhaseSnapshot::DecidingAfterReview(Round::new(3).unwrap()),
            trip: BreakerTrip::RoundLimitReached,
        })
    );

    let round_4 = apply(
        &paused_r3,
        RunEvent::OneMoreRound {
            parts: single_working(),
        },
    )
    .unwrap();
    assert_eq!(round_4.round_limit, RoundLimit::new(4).unwrap());
    assert_eq!(
        round_4.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::Building {
            round: Round::new(4).unwrap(),
            parts: single_working(),
        }))
    );

    let deciding_r4 = CrewRun {
        state: RunState::NoPrYet(CrewWork::InPhase(Phase::DecidingAfterReview {
            round: Round::new(4).unwrap(),
            decider: AgentState::Running,
        })),
        ..round_4
    };
    let paused_r4 = apply(
        &deciding_r4,
        RunEvent::Phase(PhaseEvent::Decision(DecisionEvent::SendBack {
            parts: single_working(),
        })),
    )
    .unwrap();
    let round_5 = apply(
        &paused_r4,
        RunEvent::OneMoreRound {
            parts: single_working(),
        },
    )
    .unwrap();
    assert_eq!(round_5.round_limit, RoundLimit::new(5).unwrap());
    assert_eq!(
        round_5.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::Building {
            round: Round::new(5).unwrap(),
            parts: single_working(),
        }))
    );
}

#[test]
fn a_follow_up_starts_with_its_own_limit_of_three() {
    let pr = PrNumber::new(42).unwrap();
    let ready_with_limit_4 = CrewRun {
        members: CrewMembers::OrchestratorBuilderAndReviewer,
        rules: CrewRules::default(),
        round_limit: RoundLimit::new(4).unwrap(),
        max_parallel_builders: one(),
        state: RunState::NoPrYet(CrewWork::Finished),
    };
    let follow_up_no_pr = apply(&ready_with_limit_4, RunEvent::StartFollowUp).unwrap();
    assert_eq!(follow_up_no_pr.round_limit, RoundLimit::DEFAULT);
    assert_eq!(
        follow_up_no_pr.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(AgentState::Running)))
    );

    let pr_open_with_limit_5 = CrewRun {
        members: CrewMembers::OrchestratorBuilderAndReviewer,
        rules: CrewRules::default(),
        round_limit: RoundLimit::new(5).unwrap(),
        max_parallel_builders: one(),
        state: RunState::PrOpen {
            pr,
            work: CrewWork::Finished,
        },
    };
    let follow_up_pr_open = apply(&pr_open_with_limit_5, RunEvent::StartFollowUp).unwrap();
    assert_eq!(follow_up_pr_open.round_limit, RoundLimit::DEFAULT);
    assert_eq!(
        follow_up_pr_open.state,
        RunState::PrOpen {
            pr,
            work: CrewWork::InPhase(Phase::WritingPlan(AgentState::Running)),
        }
    );
}

#[test]
fn stop_run_from_any_live_state_ends_and_keeps_the_phase_snapshot() {
    let r2 = Round::new(2).unwrap();
    let pr = PrNumber::new(7).unwrap();
    let cases = vec![
        (
            run_in_phase(
                CrewMembers::OrchestratorBuilderAndReviewer,
                one(),
                Phase::WritingPlan(AgentState::Running),
            ),
            PhaseSnapshot::WritingPlan,
        ),
        (
            run_in_phase(
                CrewMembers::OrchestratorBuilderAndReviewer,
                one(),
                Phase::CheckingBaseBranch(BaseBranchCheck::TestsRunning),
            ),
            PhaseSnapshot::CheckingBaseBranch,
        ),
        (
            run_in_phase(
                CrewMembers::OrchestratorBuilderAndReviewer,
                one(),
                Phase::Building {
                    round: r2,
                    parts: single_working(),
                },
            ),
            PhaseSnapshot::Building(r2),
        ),
        (
            run_in_phase(
                CrewMembers::OrchestratorBuilderAndReviewer,
                one(),
                Phase::AutoCheck { round: r2 },
            ),
            PhaseSnapshot::AutoCheck(r2),
        ),
        (
            run_in_phase(
                CrewMembers::OrchestratorBuilderAndReviewer,
                one(),
                Phase::Reviewing {
                    round: r2,
                    reviewer: AgentState::Running,
                },
            ),
            PhaseSnapshot::Reviewing(r2),
        ),
        (
            run_in_phase(
                CrewMembers::OrchestratorBuilderAndReviewer,
                one(),
                Phase::DecidingAfterReview {
                    round: r2,
                    decider: AgentState::Running,
                },
            ),
            PhaseSnapshot::DecidingAfterReview(r2),
        ),
        (
            run_in_phase(
                CrewMembers::OrchestratorBuilderAndReviewer,
                one(),
                Phase::Landing(LandingStep::UpdatingFromMain),
            ),
            PhaseSnapshot::Landing,
        ),
        (
            CrewRun {
                members: CrewMembers::OrchestratorBuilderAndReviewer,
                rules: CrewRules::default(),
                round_limit: RoundLimit::DEFAULT,
                max_parallel_builders: one(),
                state: RunState::NoPrYet(CrewWork::PausedByBreaker {
                    paused_in: PhaseSnapshot::AutoCheck(r2),
                    trip: BreakerTrip::NoBlockerResolved,
                }),
            },
            PhaseSnapshot::AutoCheck(r2),
        ),
        (
            CrewRun {
                members: CrewMembers::OrchestratorBuilderAndReviewer,
                rules: CrewRules::default(),
                round_limit: RoundLimit::DEFAULT,
                max_parallel_builders: one(),
                state: RunState::PrOpen {
                    pr,
                    work: CrewWork::InPhase(Phase::Reviewing {
                        round: r2,
                        reviewer: AgentState::PausedForUsageLimit {
                            resume: kratos_protocol::crews::UsageLimitResume::At(ts()),
                        },
                    }),
                },
            },
            PhaseSnapshot::Reviewing(r2),
        ),
    ];

    for (run, expected_snapshot) in cases {
        let ended = apply(&run, RunEvent::End(EndEvent::StopRun)).unwrap();
        assert_eq!(
            ended.state,
            RunState::Ended {
                ended_in: expected_snapshot,
                reason: EndReason::StoppedByYou,
            }
        );
    }

    let already_ended = CrewRun {
        members: CrewMembers::OrchestratorBuilderAndReviewer,
        rules: CrewRules::default(),
        round_limit: RoundLimit::DEFAULT,
        max_parallel_builders: one(),
        state: RunState::Ended {
            ended_in: PhaseSnapshot::Landing,
            reason: EndReason::StoppedByYou,
        },
    };
    assert_eq!(
        apply(&already_ended, RunEvent::End(EndEvent::StopRun)),
        Err(Refused::InvalidTransition)
    );

    let merged = CrewRun {
        members: CrewMembers::OrchestratorBuilderAndReviewer,
        rules: CrewRules::default(),
        round_limit: RoundLimit::DEFAULT,
        max_parallel_builders: one(),
        state: RunState::PrMerged { pr },
    };
    assert_eq!(
        apply(&merged, RunEvent::End(EndEvent::StopRun)),
        Err(Refused::InvalidTransition)
    );
}

#[test]
fn approve_plan_is_refused_in_a_three_member_crew() {
    let run = CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, one());
    assert_eq!(
        apply(
            &run,
            RunEvent::Phase(PhaseEvent::Plan(PlanEvent::AskQuestion(
                PlanQuestion::ApprovePlan,
            ))),
        ),
        Err(Refused::OnlyInTwoMemberCrew)
    );
}

#[test]
fn declare_done_question_is_refused_in_a_three_member_crew() {
    let run = run_deciding_round(1);
    assert_eq!(
        apply(
            &run,
            RunEvent::Phase(PhaseEvent::Decision(DecisionEvent::AskQuestion(
                DecisionQuestion::DeclareDone,
            ))),
        ),
        Err(Refused::OnlyInTwoMemberCrew)
    );
}

#[test]
fn two_member_crew_accepts_approve_plan_and_declare_done_questions() {
    let run = CrewRun::start(CrewMembers::BuilderAndReviewer, one());
    let awaiting_plan = apply(&run, RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Ready))).unwrap();
    assert_eq!(
        awaiting_plan.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(AgentState::NeedsYou(
            PlanQuestion::ApprovePlan
        ),)))
    );

    let checking = apply(
        &awaiting_plan,
        RunEvent::Phase(PhaseEvent::Plan(PlanEvent::AnswerQuestion(
            PlanAnswer::Approve,
        ))),
    )
    .unwrap();
    assert_eq!(
        checking.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::CheckingBaseBranch(
            BaseBranchCheck::TestsRunning,
        )))
    );

    let deciding = run_in_phase(
        CrewMembers::BuilderAndReviewer,
        one(),
        Phase::DecidingAfterReview {
            round: Round::FIRST,
            decider: AgentState::Running,
        },
    );
    let awaiting_done = apply(
        &deciding,
        RunEvent::Phase(PhaseEvent::Decision(DecisionEvent::AskQuestion(
            DecisionQuestion::DeclareDone,
        ))),
    )
    .unwrap();
    assert_eq!(
        awaiting_done.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::DecidingAfterReview {
            round: Round::FIRST,
            decider: AgentState::NeedsYou(DecisionQuestion::DeclareDone),
        }))
    );

    let landing = apply(
        &awaiting_done,
        declare_done(AutoCheckStatus::Passed, BlockerStatus::NoneOpen),
    )
    .unwrap();
    assert_eq!(
        landing.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::Landing(
            LandingStep::UpdatingFromMain,
        )))
    );
}

#[test]
fn stop_run_and_keep_work_after_breaker_end_with_different_reasons() {
    let snapshot = PhaseSnapshot::Reviewing(Round::new(2).unwrap());
    let paused = CrewRun {
        members: CrewMembers::OrchestratorBuilderAndReviewer,
        rules: CrewRules::default(),
        round_limit: RoundLimit::DEFAULT,
        max_parallel_builders: one(),
        state: RunState::NoPrYet(CrewWork::PausedByBreaker {
            paused_in: snapshot,
            trip: BreakerTrip::BlockerSurvivedTwoRounds,
        }),
    };

    let stopped = apply(&paused, RunEvent::End(EndEvent::StopRun)).unwrap();
    assert_eq!(
        stopped.state,
        RunState::Ended {
            ended_in: snapshot,
            reason: EndReason::StoppedByYou,
        }
    );

    let kept = apply(&paused, RunEvent::End(EndEvent::KeepWorkAfterBreaker)).unwrap();
    assert_eq!(
        kept.state,
        RunState::Ended {
            ended_in: snapshot,
            reason: EndReason::KeptWorkAfterBreaker,
        }
    );

    let live = run_deciding_round(1);
    assert_eq!(
        apply(&live, RunEvent::End(EndEvent::KeepWorkAfterBreaker)),
        Err(Refused::InvalidTransition)
    );
}

#[test]
fn stop_on_error_ends_live_and_breaker_runs_with_phase_snapshot() {
    let r2 = Round::new(2).unwrap();
    let building = run_in_phase(
        CrewMembers::OrchestratorBuilderAndReviewer,
        one(),
        Phase::Building {
            round: r2,
            parts: single_working(),
        },
    );
    let stopped_building = apply(&building, RunEvent::End(EndEvent::StopOnError)).unwrap();
    assert_eq!(
        stopped_building.state,
        RunState::Ended {
            ended_in: PhaseSnapshot::Building(r2),
            reason: EndReason::StoppedOnError,
        }
    );

    let deciding = run_deciding_round(2);
    let stopped_deciding = apply(&deciding, RunEvent::End(EndEvent::StopOnError)).unwrap();
    assert_eq!(
        stopped_deciding.state,
        RunState::Ended {
            ended_in: PhaseSnapshot::DecidingAfterReview(r2),
            reason: EndReason::StoppedOnError,
        }
    );

    let paused = CrewRun {
        members: CrewMembers::OrchestratorBuilderAndReviewer,
        rules: CrewRules::default(),
        round_limit: RoundLimit::DEFAULT,
        max_parallel_builders: one(),
        state: RunState::NoPrYet(CrewWork::PausedByBreaker {
            paused_in: PhaseSnapshot::AutoCheck(r2),
            trip: BreakerTrip::TooManyCheckFailures,
        }),
    };
    let stopped_paused = apply(&paused, RunEvent::End(EndEvent::StopOnError)).unwrap();
    assert_eq!(
        stopped_paused.state,
        RunState::Ended {
            ended_in: PhaseSnapshot::AutoCheck(r2),
            reason: EndReason::StoppedOnError,
        }
    );

    assert_eq!(
        apply(&stopped_paused, RunEvent::End(EndEvent::StopOnError)),
        Err(Refused::InvalidTransition)
    );
}

#[test]
fn waiting_for_user_transitions_and_resolves_across_phases() {
    let approval = UserRequestId::Approval(ApprovalId::new("a-1".to_owned()));
    let question = UserRequestId::Question(QuestionId::new("q-1".to_owned()));
    let plan = CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, one());
    let plan_waiting = apply(
        &plan,
        RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Wait(
            AgentWaitEvent::UserInputRequested {
                request: approval.clone(),
            },
        ))),
    )
    .unwrap();
    assert_eq!(
        plan_waiting.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(
            AgentState::WaitingForUser(NonEmpty::singleton(approval.clone()))
        )))
    );
    assert_eq!(
        apply(
            &plan_waiting,
            RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Ready))
        ),
        Err(Refused::InvalidTransition)
    );
    let plan_both = apply(
        &plan_waiting,
        RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Wait(
            AgentWaitEvent::UserInputRequested {
                request: question.clone(),
            },
        ))),
    )
    .unwrap();
    assert_eq!(
        plan_both.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(
            AgentState::WaitingForUser(NonEmpty::new(approval.clone(), vec![question.clone()]))
        )))
    );
    let unknown = UserRequestId::Question(QuestionId::new("missing".to_owned()));
    assert_eq!(
        apply(
            &plan_both,
            RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Wait(
                AgentWaitEvent::UserInputResolved { request: unknown }
            )))
        ),
        Err(Refused::InvalidTransition)
    );
    let plan_only_question = apply(
        &plan_both,
        RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Wait(
            AgentWaitEvent::UserInputResolved {
                request: approval.clone(),
            },
        ))),
    )
    .unwrap();
    assert_eq!(
        plan_only_question.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(
            AgentState::WaitingForUser(NonEmpty::singleton(question.clone()))
        )))
    );
    let plan_running = apply(
        &plan_only_question,
        RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Wait(
            AgentWaitEvent::UserInputResolved { request: question },
        ))),
    )
    .unwrap();
    assert_eq!(plan_running, plan);

    let r1 = Round::FIRST;
    let building = run_in_phase(
        CrewMembers::OrchestratorBuilderAndReviewer,
        one(),
        Phase::Building {
            round: r1,
            parts: single_working(),
        },
    );
    let builder_waiting = apply(
        &building,
        RunEvent::Phase(PhaseEvent::Part {
            part_id: PartId::new("p1".to_owned()),
            event: PartEvent::Wait(AgentWaitEvent::UserInputRequested {
                request: approval.clone(),
            }),
        }),
    )
    .unwrap();
    let builder_back = apply(
        &builder_waiting,
        RunEvent::Phase(PhaseEvent::Part {
            part_id: PartId::new("p1".to_owned()),
            event: PartEvent::Wait(AgentWaitEvent::UserInputResolved {
                request: approval.clone(),
            }),
        }),
    )
    .unwrap();
    assert_eq!(builder_back, building);

    let reviewing = run_in_phase(
        CrewMembers::OrchestratorBuilderAndReviewer,
        one(),
        Phase::Reviewing {
            round: r1,
            reviewer: AgentState::Running,
        },
    );
    let reviewer_waiting = apply(
        &reviewing,
        RunEvent::Phase(PhaseEvent::Review(ReviewEvent::Wait(
            AgentWaitEvent::UserInputRequested {
                request: approval.clone(),
            },
        ))),
    )
    .unwrap();
    let reviewer_back = apply(
        &reviewer_waiting,
        RunEvent::Phase(PhaseEvent::Review(ReviewEvent::Wait(
            AgentWaitEvent::UserInputResolved {
                request: approval.clone(),
            },
        ))),
    )
    .unwrap();
    assert_eq!(reviewer_back, reviewing);

    let deciding = run_deciding_round(1);
    let deciding_waiting = apply(
        &deciding,
        RunEvent::Phase(PhaseEvent::Decision(DecisionEvent::Wait(
            AgentWaitEvent::UserInputRequested {
                request: approval.clone(),
            },
        ))),
    )
    .unwrap();
    let deciding_back = apply(
        &deciding_waiting,
        RunEvent::Phase(PhaseEvent::Decision(DecisionEvent::Wait(
            AgentWaitEvent::UserInputResolved {
                request: approval.clone(),
            },
        ))),
    )
    .unwrap();
    assert_eq!(deciding_back, deciding);

    let landing = run_in_phase(
        CrewMembers::OrchestratorBuilderAndReviewer,
        one(),
        Phase::Landing(LandingStep::FixingConflictWithMain(AgentState::Running)),
    );
    let landing_waiting = apply(
        &landing,
        RunEvent::Phase(PhaseEvent::Landing(LandingEvent::Wait(
            AgentWaitEvent::UserInputRequested {
                request: approval.clone(),
            },
        ))),
    )
    .unwrap();
    let landing_back = apply(
        &landing_waiting,
        RunEvent::Phase(PhaseEvent::Landing(LandingEvent::Wait(
            AgentWaitEvent::UserInputResolved { request: approval },
        ))),
    )
    .unwrap();
    assert_eq!(landing_back, landing);
}

#[test]
fn wait_for_other_crew_pr_is_accepted_only_when_finished() {
    let r1 = Round::FIRST;
    let other_crew_pr = PrNumber::new(77).unwrap();
    let refused_states = vec![
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::WritingPlan(AgentState::Running),
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::CheckingBaseBranch(BaseBranchCheck::TestsRunning),
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::Building {
                round: r1,
                parts: single_working(),
            },
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::AutoCheck { round: r1 },
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::Reviewing {
                round: r1,
                reviewer: AgentState::Running,
            },
        ),
        run_deciding_round(1),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::Landing(LandingStep::UpdatingFromMain),
        ),
        CrewRun {
            members: CrewMembers::OrchestratorBuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::DEFAULT,
            max_parallel_builders: one(),
            state: RunState::NoPrYet(CrewWork::PausedByBreaker {
                paused_in: PhaseSnapshot::AutoCheck(r1),
                trip: BreakerTrip::TooManyCheckFailures,
            }),
        },
        CrewRun {
            members: CrewMembers::OrchestratorBuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::DEFAULT,
            max_parallel_builders: one(),
            state: RunState::PrOpen {
                pr: PrNumber::new(12).unwrap(),
                work: CrewWork::Finished,
            },
        },
        CrewRun {
            members: CrewMembers::OrchestratorBuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::DEFAULT,
            max_parallel_builders: one(),
            state: RunState::Ended {
                ended_in: PhaseSnapshot::Building(r1),
                reason: EndReason::StoppedByYou,
            },
        },
    ];
    for state in refused_states {
        assert_eq!(
            apply(&state, RunEvent::WaitForOtherCrewPr { other_crew_pr }),
            Err(Refused::InvalidTransition),
            "expected refusal for {:?}",
            state.state
        );
    }

    let finished = CrewRun {
        members: CrewMembers::OrchestratorBuilderAndReviewer,
        rules: CrewRules::default(),
        round_limit: RoundLimit::DEFAULT,
        max_parallel_builders: one(),
        state: RunState::NoPrYet(CrewWork::Finished),
    };
    let waiting = apply(&finished, RunEvent::WaitForOtherCrewPr { other_crew_pr }).unwrap();
    assert_eq!(
        waiting.state,
        RunState::WaitingForOtherCrewPr { other_crew_pr }
    );
}

#[test]
fn a_one_builder_run_allows_at_most_one_working_part() {
    let base = run_in_phase(
        CrewMembers::OrchestratorBuilderAndReviewer,
        one(),
        Phase::CheckingBaseBranch(BaseBranchCheck::TestsRunning),
    );
    let building = apply(
        &base,
        RunEvent::Phase(PhaseEvent::BaseBranch(BaseBranchEvent::Passed {
            parts: single_working(),
        })),
    )
    .unwrap();
    let RunState::NoPrYet(CrewWork::InPhase(Phase::Building { round, parts })) = &building.state
    else {
        panic!("expected Building phase, got {:?}", building.state);
    };
    assert_eq!(*round, Round::FIRST);
    assert_eq!(parts.len(), 1);

    let two_working = NonEmpty::new(working_part("p1"), vec![working_part("p2")]);
    assert_eq!(
        apply(
            &base,
            RunEvent::Phase(PhaseEvent::BaseBranch(BaseBranchEvent::Passed {
                parts: two_working,
            })),
        ),
        Err(Refused::ParallelBuilderLimitExceeded)
    );
}

#[test]
fn parallel_builder_limit_and_single_merge_check_are_enforced() {
    let base = run_in_phase(
        CrewMembers::OrchestratorBuilderAndReviewer,
        two(),
        Phase::CheckingBaseBranch(BaseBranchCheck::TestsRunning),
    );
    let p1 = working_part("p1");
    let p2 = part("p2", "b2", PartState::BuilderWorking(AgentState::Running));
    let p3 = part(
        "p3",
        "b3",
        PartState::WaitingForParts(NonEmpty::singleton(PartId::new("p1".to_owned()))),
    );
    let building = apply(
        &base,
        RunEvent::Phase(PhaseEvent::BaseBranch(BaseBranchEvent::Passed {
            parts: NonEmpty::new(p1, vec![p2, p3]),
        })),
    )
    .unwrap();

    let p1_checking = apply(
        &building,
        RunEvent::Phase(PhaseEvent::Part {
            part_id: PartId::new("p1".to_owned()),
            event: PartEvent::ReadyForMergeCheck,
        }),
    )
    .unwrap();
    assert_eq!(
        apply(
            &p1_checking,
            RunEvent::Phase(PhaseEvent::Part {
                part_id: PartId::new("p2".to_owned()),
                event: PartEvent::ReadyForMergeCheck,
            }),
        ),
        Err(Refused::MergeCheckAlreadyRunning)
    );

    let p1_merged = apply(
        &p1_checking,
        RunEvent::Phase(PhaseEvent::Part {
            part_id: PartId::new("p1".to_owned()),
            event: PartEvent::Merged,
        }),
    )
    .unwrap();
    let RunState::NoPrYet(CrewWork::InPhase(Phase::Building { parts, .. })) = &p1_merged.state
    else {
        panic!("expected Building phase, got {:?}", p1_merged.state);
    };
    let p3_after = parts.iter().find(|p| p.part_id.as_str() == "p3").unwrap();
    assert_eq!(p3_after.state, PartState::WaitingForFreeBuilder);

    let three_working = NonEmpty::new(
        working_part("p1"),
        vec![
            part("p2", "b2", PartState::BuilderWorking(AgentState::Running)),
            part("p3", "b3", PartState::BuilderWorking(AgentState::Running)),
        ],
    );
    assert_eq!(
        apply(
            &base,
            RunEvent::Phase(PhaseEvent::BaseBranch(BaseBranchEvent::Passed {
                parts: three_working,
            })),
        ),
        Err(Refused::ParallelBuilderLimitExceeded)
    );
}

#[test]
fn full_happy_path_from_writing_plan_through_landing_to_pr_merged() {
    let run = CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, one());
    let run = apply(&run, RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Ready))).unwrap();
    let run = apply(
        &run,
        RunEvent::Phase(PhaseEvent::BaseBranch(BaseBranchEvent::Passed {
            parts: single_working(),
        })),
    )
    .unwrap();
    let run = apply(
        &run,
        RunEvent::Phase(PhaseEvent::Part {
            part_id: PartId::new("p1".to_owned()),
            event: PartEvent::ReadyForMergeCheck,
        }),
    )
    .unwrap();
    let run = apply(
        &run,
        RunEvent::Phase(PhaseEvent::Part {
            part_id: PartId::new("p1".to_owned()),
            event: PartEvent::Merged,
        }),
    )
    .unwrap();
    let run = apply(
        &run,
        RunEvent::Phase(PhaseEvent::AutoCheck(AutoCheckEvent::Passed)),
    )
    .unwrap();
    let run = apply(
        &run,
        RunEvent::Phase(PhaseEvent::Review(ReviewEvent::Submitted)),
    )
    .unwrap();
    let run = apply(
        &run,
        declare_done(AutoCheckStatus::Passed, BlockerStatus::NoneOpen),
    )
    .unwrap();
    let run = apply(
        &run,
        RunEvent::Phase(PhaseEvent::Landing(
            LandingEvent::MainUpdateNeedsKeepTestAnswer,
        )),
    )
    .unwrap();
    let run = apply(
        &run,
        RunEvent::Phase(PhaseEvent::Landing(LandingEvent::KeepFinishLineTest)),
    )
    .unwrap();
    let run = apply(
        &run,
        RunEvent::Phase(PhaseEvent::Landing(LandingEvent::FinishLineTestFitted)),
    )
    .unwrap();
    assert_eq!(run.state, RunState::NoPrYet(CrewWork::Finished));

    let pr = PrNumber::new(101).unwrap();
    let run = apply(&run, RunEvent::OpenPr { pr }).unwrap();
    assert_eq!(
        run.state,
        RunState::PrOpen {
            pr,
            work: CrewWork::Finished,
        }
    );

    let run = apply(&run, RunEvent::PrMerged).unwrap();
    assert_eq!(run.state, RunState::PrMerged { pr });
}

#[test]
fn serde_round_trip_preserves_every_state_shape() {
    let r2 = Round::new(2).unwrap();
    let samples = vec![
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::Building {
                round: r2,
                parts: NonEmpty::new(
                    part(
                        "p1",
                        "b1",
                        PartState::BuilderWorking(AgentState::NeedsYou(
                            BuilderQuestion::OpenQuestion(BoardPostId::new("post-1".to_owned())),
                        )),
                    ),
                    vec![part(
                        "p2",
                        "b2",
                        PartState::WaitingForParts(NonEmpty::singleton(PartId::new(
                            "p1".to_owned(),
                        ))),
                    )],
                ),
            },
        ),
        run_in_phase(
            CrewMembers::BuilderAndReviewer,
            two(),
            Phase::Reviewing {
                round: r2,
                reviewer: AgentState::PausedForUsageLimit {
                    resume: kratos_protocol::crews::UsageLimitResume::At(ts()),
                },
            },
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::WritingPlan(AgentState::PausedForUsageLimit {
                resume: kratos_protocol::crews::UsageLimitResume::ResetTimeUnknown,
            }),
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::DecidingAfterReview {
                round: r2,
                decider: AgentState::NeedsYou(DecisionQuestion::WeakenContract(ProposalId::new(
                    "prop-1".to_owned(),
                ))),
            },
        ),
        run_in_phase(
            CrewMembers::OrchestratorBuilderAndReviewer,
            one(),
            Phase::Landing(LandingStep::FittingFinishLineTestIntoSuite(
                AgentState::NeedsYou(BuilderQuestion::WontfixRequest(FindingId::new(3).unwrap())),
            )),
        ),
        CrewRun {
            members: CrewMembers::OrchestratorBuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::DEFAULT,
            max_parallel_builders: one(),
            state: RunState::NoPrYet(CrewWork::PausedByBreaker {
                paused_in: PhaseSnapshot::AutoCheck(r2),
                trip: BreakerTrip::TooManyCheckFailures,
            }),
        },
        CrewRun {
            members: CrewMembers::OrchestratorBuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::DEFAULT,
            max_parallel_builders: one(),
            state: RunState::NoPrYet(CrewWork::PausedByRestart {
                phase: Phase::AutoCheck { round: r2 },
            }),
        },
        CrewRun {
            members: CrewMembers::OrchestratorBuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::DEFAULT,
            max_parallel_builders: one(),
            state: RunState::Ended {
                ended_in: PhaseSnapshot::AutoCheck(r2),
                reason: EndReason::KeptWorkAfterBreaker,
            },
        },
    ];

    for sample in samples {
        let json = serde_json::to_string(&sample).unwrap();
        let back: CrewRun = serde_json::from_str(&json).unwrap();
        assert_eq!(back, sample);
    }

    assert!(serde_json::from_str::<NonEmpty<u8>>("[]").is_err());
    let forbidden_reviewer = serde_json::json!({
        "kind": "needs_you",
        "data": {}
    });
    assert!(serde_json::from_value::<AgentState<ReviewerNeverAsks>>(forbidden_reviewer).is_err());
}

#[test]
fn paused_for_usage_limit_tracks_resume_mode_and_refuses_user_requests() {
    use kratos_protocol::ContinuationId;
    use kratos_protocol::crews::UsageLimitResume;

    let run = CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, one());
    let waiting = apply(
        &run,
        RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Wait(
            AgentWaitEvent::UsageLimitHit {
                resume: UsageLimitResume::ResetTimeUnknown,
            },
        ))),
    )
    .unwrap();
    assert_eq!(
        waiting.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(
            AgentState::PausedForUsageLimit {
                resume: UsageLimitResume::ResetTimeUnknown,
            }
        )))
    );
    let at_ts = apply(
        &waiting,
        RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Wait(
            AgentWaitEvent::UsageLimitHit {
                resume: UsageLimitResume::At(ts()),
            },
        ))),
    )
    .unwrap();
    assert_eq!(
        at_ts.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(
            AgentState::PausedForUsageLimit {
                resume: UsageLimitResume::At(ts()),
            }
        )))
    );
    let cont = ContinuationId::new("c-1".to_owned());
    let needs_you = apply(
        &at_ts,
        RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Wait(
            AgentWaitEvent::UsageLimitHit {
                resume: UsageLimitResume::NeedsYou(cont.clone()),
            },
        ))),
    )
    .unwrap();
    assert_eq!(
        needs_you.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(
            AgentState::PausedForUsageLimit {
                resume: UsageLimitResume::NeedsYou(cont),
            }
        )))
    );
    let refused = apply(
        &needs_you,
        RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Wait(
            AgentWaitEvent::UserInputRequested {
                request: UserRequestId::Approval(ApprovalId::new("a-1".to_owned())),
            },
        ))),
    );
    assert_eq!(refused, Err(Refused::InvalidTransition));
    let resumed = apply(
        &needs_you,
        RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Wait(
            AgentWaitEvent::UsageLimitResumed,
        ))),
    )
    .unwrap();
    assert_eq!(
        resumed.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(AgentState::Running)))
    );
}

fn paused_by_restart(run: &CrewRun) -> CrewRun {
    apply(run, RunEvent::Restart(RestartEvent::EngineRestarted)).unwrap()
}

#[test]
fn a_restart_pauses_the_phase_and_resume_returns_to_it_with_the_agent_running() {
    let r2 = Round::new(2).unwrap();
    let limited = run_in_phase(
        CrewMembers::OrchestratorBuilderAndReviewer,
        one(),
        Phase::Reviewing {
            round: r2,
            reviewer: AgentState::PausedForUsageLimit {
                resume: kratos_protocol::crews::UsageLimitResume::At(ts()),
            },
        },
    );
    let running = Phase::Reviewing {
        round: r2,
        reviewer: AgentState::Running,
    };

    let paused = paused_by_restart(&limited);
    assert_eq!(
        paused.state,
        RunState::NoPrYet(CrewWork::PausedByRestart {
            phase: running.clone()
        })
    );
    let resumed = apply(&paused, RunEvent::Restart(RestartEvent::UserResumed)).unwrap();
    assert_eq!(resumed.state, RunState::NoPrYet(CrewWork::InPhase(running)));
    assert_eq!(resumed.round_limit, limited.round_limit);
}

#[test]
fn a_restart_keeps_which_parts_were_waiting_and_which_were_working() {
    let waiting = part("p2", "b2", PartState::WaitingForFreeBuilder);
    let building = run_in_phase(
        CrewMembers::OrchestratorBuilderAndReviewer,
        one(),
        Phase::Building {
            round: Round::FIRST,
            parts: NonEmpty::new(
                part(
                    "p1",
                    "b1",
                    PartState::BuilderWorking(AgentState::NeedsYou(BuilderQuestion::OpenQuestion(
                        BoardPostId::new("post-1".to_owned()),
                    ))),
                ),
                vec![waiting],
            ),
        },
    );
    let resumed = apply(
        &paused_by_restart(&building),
        RunEvent::Restart(RestartEvent::UserResumed),
    )
    .unwrap();
    assert_eq!(resumed, building);
}

#[test]
fn only_a_run_paused_by_a_restart_can_be_resumed_after_one() {
    let deciding = run_deciding_round(1);
    let paused = paused_by_restart(&deciding);
    let refused = Err(Refused::InvalidTransition);
    assert_eq!(
        apply(&deciding, RunEvent::Restart(RestartEvent::UserResumed)),
        refused
    );
    assert_eq!(
        apply(&paused, RunEvent::Restart(RestartEvent::EngineRestarted)),
        refused
    );

    let stopped = apply(&paused, RunEvent::End(EndEvent::StopRun)).unwrap();
    assert_eq!(
        stopped.state,
        RunState::Ended {
            ended_in: PhaseSnapshot::DecidingAfterReview(Round::FIRST),
            reason: EndReason::StoppedByYou,
        }
    );
    assert_eq!(
        apply(&stopped, RunEvent::Restart(RestartEvent::EngineRestarted)),
        refused
    );
    assert_eq!(
        apply(&stopped, RunEvent::Restart(RestartEvent::UserResumed)),
        refused
    );
}
