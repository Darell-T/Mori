use kratos_codex_client::{Codex, RequestError, methods, types};
use kratos_protocol::{Effort, OfferedModel, Provider};

use super::actor::{Actor, DeferrableCommand, Reply, ServerDone};
use super::servers::{OutstandingRequest, ServerKey};
use super::{ProviderError, wire};

impl Actor {
    pub(super) fn read_account(&self, key: &ServerKey) {
        let Some((codex, account_request)) = self.servers.codex_for_request(key) else {
            return;
        };
        let usage_request = account_request.clone();
        let reader = codex.clone();
        self.spawn(key, async move {
            let _outstanding = account_request;
            let plan = match reader
                .request::<methods::AccountRead>(&types::GetAccountParams::default())
                .await
            {
                Ok(read) => wire::plan(&read),
                Err(_) => None,
            };
            ServerDone::Account { plan }.into()
        });
        self.read_usage(key, codex, usage_request, None);
    }

    pub(super) fn refresh_usage(&mut self, reply: Reply<()>) {
        if let Some((key, codex, request)) = self.servers.any_up() {
            if let Some(running) = self.servers.running_mut(&key) {
                running.last_used = std::time::Instant::now();
            }
            self.read_usage(&key, codex, request, Some(reply));
            return;
        }
        match self.connection(&ServerKey::Account) {
            Ok(Some((codex, request))) => {
                self.read_usage(&ServerKey::Account, codex, request, Some(reply));
            }
            Ok(None) => self.servers.defer(
                &ServerKey::Account,
                DeferrableCommand::RefreshUsage { reply },
            ),
            Err(error) => drop(reply.send(Err(error))),
        }
    }

    pub(super) fn models(&mut self, reply: Reply<Vec<OfferedModel>>) {
        let (codex, pending_request) = match self.connection(&ServerKey::Account) {
            Ok(Some(connected)) => connected,
            Ok(None) => {
                self.servers
                    .defer(&ServerKey::Account, DeferrableCommand::Models { reply });
                return;
            }
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        tokio::spawn(async move {
            let _guard = pending_request;
            let _ = reply.send(offered_models(&codex).await);
        });
    }

    pub(super) fn read_usage(
        &self,
        key: &ServerKey,
        codex: Codex,
        pending_request: OutstandingRequest,
        reply: Option<Reply<()>>,
    ) {
        let tracker_generation = self.usage.generation(Provider::Codex);
        self.spawn(key, async move {
            let _guard = pending_request;
            let result = codex
                .request::<methods::RateLimitsRead>(&None)
                .await
                .map(Box::new);
            ServerDone::UsageRead {
                tracker_generation,
                result,
                reply,
            }
            .into()
        });
    }

    pub(super) fn on_usage_read(
        &mut self,
        tracker_generation: u64,
        result: Result<Box<types::GetAccountRateLimitsResponse>, RequestError>,
        reply: Option<Reply<()>>,
    ) {
        let result = result
            .map_err(|error| format!("Codex did not report the account's usage: {error}"))
            .and_then(|read| {
                wire::account_usage(&read, self.plan.clone())
                    .map_err(|error| format!("Kratos could not timestamp the usage read: {error}"))
            });
        let answer = match result {
            Ok(usage) => {
                self.usage.record_read(tracker_generation, usage);
                Ok(())
            }
            Err(reason) => {
                self.usage
                    .record_unavailable(Provider::Codex, reason.clone());
                Err(ProviderError::Unavailable(reason))
            }
        };
        if let Some(reply) = reply {
            let _ = reply.send(answer);
        }
    }
}

async fn offered_models(codex: &Codex) -> Result<Vec<OfferedModel>, ProviderError> {
    let mut models = Vec::new();
    let mut cursor = None;
    loop {
        let page = codex
            .request::<methods::ModelList>(&types::ModelListParams {
                cursor,
                ..types::ModelListParams::default()
            })
            .await
            .map_err(|error| {
                ProviderError::Unavailable(format!("Codex did not list its models: {error}"))
            })?;
        models.extend(page.data.into_iter().map(offered_model));
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => return Ok(models),
        }
    }
}

fn offered_model(model: types::Model) -> OfferedModel {
    let levels = model.supported_reasoning_efforts;
    let efforts = levels
        .iter()
        .filter_map(|level| Effort::named(level.reasoning_effort.as_str()))
        .collect();
    OfferedModel {
        id: model.model,
        name: model.display_name,
        efforts,
    }
}
