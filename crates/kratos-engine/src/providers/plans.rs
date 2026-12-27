use kratos_protocol::{
    AgentItem, MessageId, MessageInput, MessageOrigin, Permission, RequiredText, ThreadId,
    ThreadSettings, TurnId,
};
use kratos_store::{Store, StoreError};
use serde_json::Value;

use super::commands::CommonActor;
use super::queue;

const BUILD_THE_PLAN: &str = "Build the plan you just finished. You may change files now.";

pub(crate) const INTRODUCE_PLANS: &str = "When you present a plan, first introduce it in one or two short sentences of your own, as normal text right before the plan.";

pub(crate) const INTRODUCE_PLANS_TO_CODEX: &str = "When you present a plan in a <proposed_plan> block, first introduce it: write one or two short sentences of your own in the same reply, before the opening <proposed_plan> tag. Never send a reply that holds only the block.";

pub(crate) const PLAN_RECEIVED: &str = "Kratos has your plan and is showing it to the user. End your turn now without changing anything. The next message will ask you to build the plan or to change it.";

pub(crate) fn proposed_plan(tool_use_id: &str, input: &Value) -> Option<AgentItem> {
    let text = input["plan"].as_str()?;
    (!text.trim().is_empty()).then(|| AgentItem::Plan {
        id: tool_use_id.to_owned(),
        text: text.to_owned(),
    })
}

pub(crate) async fn build_finished_plan<A: CommonActor>(
    actor: &mut A,
    thread_id: &ThreadId,
    turn_id: &TurnId,
) {
    let (lookup, turn) = (thread_id.clone(), turn_id.clone());
    let settings = actor
        .store()
        .call(move |store| settings_to_build_with(store, &lookup, &turn))
        .await;
    let Ok(Some(settings)) = settings else {
        return;
    };
    if let Err(error) = actor.set_settings(thread_id, settings).await {
        eprintln!("Kratos could not start the plan of thread {thread_id}: {error}");
        return;
    }
    let message_id = MessageId::new(uuid::Uuid::new_v4().to_string());
    let input = vec![MessageInput::Text {
        text: RequiredText::new(BUILD_THE_PLAN).expect("the text is not blank"),
    }];
    let sent = queue::send(
        actor,
        thread_id,
        message_id,
        input,
        MessageOrigin::FinishedPlan,
    )
    .await;
    if let Err(error) = sent {
        eprintln!("Kratos could not start the plan of thread {thread_id}: {error}");
    }
}

fn settings_to_build_with(
    store: &Store,
    thread_id: &ThreadId,
    turn_id: &TurnId,
) -> Result<Option<ThreadSettings>, StoreError> {
    let settings = store.thread_details(thread_id)?.settings;
    if !settings.plan_mode || settings.permission == Permission::AskMe {
        return Ok(None);
    }
    let has_nothing_else_to_do = store.crew_member_by_thread(thread_id)?.is_none()
        && store.pending_messages(thread_id)?.is_empty();
    let starts_now = has_nothing_else_to_do && has_a_plan_to_build(store, thread_id, turn_id)?;
    Ok(starts_now.then_some(ThreadSettings {
        plan_mode: false,
        ..settings
    }))
}

fn has_a_plan_to_build(
    store: &Store,
    thread_id: &ThreadId,
    turn_id: &TurnId,
) -> Result<bool, StoreError> {
    let asked_by_user = store
        .origins_of_turn(thread_id, turn_id)?
        .iter()
        .all(|origin| origin.limit().is_none());
    let only_reads = store.side_chat_of(thread_id)?.is_some()
        || store
            .helper_of(thread_id)?
            .is_some_and(|helper| helper.kind.only_reads());
    Ok(asked_by_user && !only_reads && store.finished_plan(thread_id, turn_id)?)
}
