//! One request, until it is answered or given up.
use super::gate::{Gate, Permit};
use super::retry::{GIVE_UP_AFTER, next_delay};
use super::size::text_size;
use crate::base::request_wait::{RequestWait, report_wait};
use crate::base::sha256;
use crate::domain::client::Model;
use crate::domain::ui_port::say;
use crate::infra::client::providers::provider::RequestData;
use crate::infra::client::transport::rate_limited::RateLimited;

use anyhow::{Error, Result};

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Shorter waits are not worth a line.
const WORTH_TELLING: Duration = Duration::from_secs(1);

pub struct Turn {
    gate: Arc<Gate>,
    model: String,
    size: usize,
    limit: Option<u64>,
    retries: usize,
    refused_at: Option<Instant>,
    permit: Option<Permit>,
}

impl Turn {
    pub fn new(request: &RequestData, model: &Model) -> Self {
        let limit = model.tokens_per_minute();
        Self {
            gate: Gate::of(limit_key(request, model.real_name())),
            model: model.id(),
            // It costs a walk through the whole request.
            size: limit.map_or(0, |_| text_size(&request.body)),
            limit,
            retries: 0,
            refused_at: None,
            permit: None,
        }
    }

    /// Waits until the request can be sent.
    pub async fn wait(&mut self) {
        let start = Instant::now();
        let mut was_full = false;
        let (model, limit) = (&self.model, self.limit.unwrap_or_default());
        let on_full = || {
            was_full = true;
            say!(
                Dim,
                "{model}: waiting for room in {limit} tokens per minute."
            );
        };
        let permit = self.gate.enter(self.size, self.limit, on_full).await;
        self.permit = Some(permit);
        let waited = start.elapsed();
        if was_full && waited >= WORTH_TELLING {
            report_wait(&RequestWait::Throttled { waited, limit });
        }
    }

    pub fn answered(&mut self, used: Option<(u64, u64)>) {
        if let Some(permit) = self.permit.take() {
            permit.done(used);
        }
    }

    /// `Ok` when the request is to be sent again, after `wait`.
    pub fn failed(&mut self, err: Error) -> Result<()> {
        let permit = self.permit.take();
        // Only what was refused before the reply began: nothing of it was shown.
        let Some(refusal) = err.downcast_ref::<RateLimited>() else {
            return Err(err);
        };
        if let Some(permit) = permit {
            permit.refused();
        }
        if refusal.is_final {
            return Err(err);
        }
        let waited = self.refused_at.get_or_insert_with(Instant::now).elapsed();
        let retry = self.retries + 1;
        let Some(delay) = next_delay(retry, refusal.retry_after, waited, spread()) else {
            let asked = refusal
                .retry_after
                .map(|v| format!(", and asks to wait {}s", v.as_secs()))
                .unwrap_or_default();
            return Err(err.context(format!(
                "{} is rate limited{asked}: PenPen waits {}s at most",
                self.model,
                GIVE_UP_AFTER.as_secs()
            )));
        };
        self.retries = retry;
        self.gate.pause(delay);
        say!(
            Warning,
            "{} is rate limited: trying again in {:.1}s (retry {retry}).",
            self.model,
            delay.as_secs_f64()
        );
        report_wait(&RequestWait::Refused {
            retry,
            delay,
            reason: refusal.message.clone(),
        });
        Ok(())
    }
}

/// One for a model, a server and a key, however many clients and names they have. Not the
/// path, which can change when streaming.
fn limit_key(request: &RequestData, real_name: &str) -> String {
    let server = request.url.split('/').take(3).collect::<Vec<_>>().join("/");
    let headers: String = request
        .headers
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    sha256(&format!("{server}\n{real_name}\n{headers}"))
}

fn spread() -> f64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0.0, |v| f64::from(v.subsec_micros() % 1000) / 1000.0)
}
