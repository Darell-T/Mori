use kratos_protocol::{
    AgentItem, CappedText, Helper, HelperEnd, HelperId, HelperMessageDirection, ThreadEventBody,
};
use kratos_store::{StoreError, ThreadWrite};

use super::changes::OUTPUT_BYTES;

pub(super) enum HelperNews {
    Started(Helper),
    Ended(HelperId, HelperEnd),
    Event(ThreadEventBody),
}

impl HelperNews {
    pub(super) fn step(helper_id: HelperId, item: AgentItem, reason: Option<String>) -> HelperNews {
        Self::Event(ThreadEventBody::HelperStep {
            helper_id,
            item,
            reason,
        })
    }

    fn record(self, write: &mut ThreadWrite<'_>) -> Result<(), StoreError> {
        match self {
            Self::Started(helper) => write.start_helper(helper),
            Self::Ended(helper_id, end) => write.end_helper(helper_id, end),
            Self::Event(event) => write.append(event).map(drop),
        }
    }
}

pub(super) fn record_all(
    write: &mut ThreadWrite<'_>,
    news: Vec<HelperNews>,
) -> Result<(), StoreError> {
    news.into_iter().try_for_each(|news| news.record(write))
}

pub(crate) fn message(
    helper_id: HelperId,
    direction: HelperMessageDirection,
    text: &str,
) -> ThreadEventBody {
    ThreadEventBody::HelperMessaged {
        helper_id,
        direction,
        text: CappedText::new(text, OUTPUT_BYTES),
    }
}
