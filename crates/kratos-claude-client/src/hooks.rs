use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookStage {
    Started,
    Progressed,
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookNews {
    pub hook_id: String,
    pub event: String,
    pub stage: HookStage,
}

impl HookNews {
    pub(crate) fn of(raw: &Value) -> Option<HookNews> {
        let stage = match raw["subtype"].as_str()? {
            "hook_started" => HookStage::Started,
            "hook_progress" => HookStage::Progressed,
            "hook_response" => HookStage::Finished,
            _ => return None,
        };
        Some(HookNews {
            hook_id: raw["hook_id"].as_str()?.to_owned(),
            event: raw["hook_event"].as_str()?.to_owned(),
            stage,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::StreamMessage;

    const TWO_STOP_HOOKS_AT_ONCE: &str =
        include_str!("../tests/transcripts/s12-stop-hooks/stdout.jsonl");

    #[test]
    fn a_real_turn_reports_each_stop_hook_from_its_start_to_its_end() {
        let news: Vec<(String, HookStage)> = TWO_STOP_HOOKS_AT_ONCE
            .lines()
            .map(|line| StreamMessage::parse(serde_json::from_str(line).unwrap()).unwrap())
            .filter_map(|message| match message {
                StreamMessage::Hook(news) => {
                    assert_eq!(news.event, "Stop");
                    Some((news.hook_id, news.stage))
                }
                _ => None,
            })
            .collect();
        let (slow, quick) = ("hook-slow".to_owned(), "hook-quick".to_owned());
        assert_eq!(
            news,
            [
                (slow.clone(), HookStage::Started),
                (quick.clone(), HookStage::Started),
                (quick, HookStage::Finished),
                (slow.clone(), HookStage::Progressed),
                (slow, HookStage::Finished),
            ]
        );
    }

    #[test]
    fn a_hook_message_without_an_id_is_passed_over_and_never_an_error() {
        let raw = json!({ "type": "system", "subtype": "hook_started", "hook_event": "Stop" });
        assert!(matches!(
            StreamMessage::parse(raw).unwrap(),
            StreamMessage::Unrecognized { .. }
        ));
    }
}
