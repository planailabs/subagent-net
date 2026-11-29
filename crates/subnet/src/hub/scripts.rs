//! Scripts from outside (`run_script`, `script_skill`, `search_tools`): a
//! mixture's scripting, for callers that aren't its agents.

use std::time::Duration;

use serde_json::Value;
use subnet_core::addr::Addr;
use subnet_core::agent::{Phase, Spec};

use super::{Hub, HubError, bad};
use crate::api::{ScriptRunResult, Spawned};

/// How long `run_script` waits by default, and at most.
const WAIT_MS: u64 = 30_000;
const WAIT_MAX_MS: u64 = 120_000;

impl Hub {
    /// A mixture's spec, as an agent of it would get (it must list `scripting`).
    async fn scripting_spec(&self, mixture: &str, tenant: Option<String>) -> Result<Spec, HubError> {
        let st = self.st.lock().await;
        let (spec, _) = self.spec_for(&st, mixture, None, tenant)?;
        if !spec.tools.iter().any(|t| t.name == subnet_core::scripting::RUN) {
            return bad(format!("{mixture:?} doesn't list scripting in its mcp"));
        }
        Ok(spec)
    }

    /// Runs `code` (the body of an async function) as a short-lived script
    /// agent of `mixture`: its tools, hooks and approvals, for `tenant`.
    /// Waits up to `wait_ms` for its result; a run that waits longer (an
    /// approval, a sleep, a client tool) is followed by its agent.
    pub async fn run_script(&self, caller: &Addr, mixture: &str, code: &str, tenant: Option<String>, wait_ms: Option<u64>) -> Result<ScriptRunResult, HubError> {
        if tenant.is_some() && matches!(caller, Addr::Agent(_)) {
            return Err(HubError::Forbidden("agents' children inherit their tenant".into()));
        }
        let mut spec = self.scripting_spec(mixture, tenant).await?;
        spec.script = Some(format!("async function main(msg, ctx) {{\n{code}\n}}\n"));
        let mut notices = self.notices.subscribe();
        let Spawned { id, .. } = {
            let mut st = self.st.lock().await;
            self.spawn_spec(&mut st, caller, spec, 0, String::new()).await?
        };
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms.unwrap_or(WAIT_MS).min(WAIT_MAX_MS));
        loop {
            if let Some(r) = self.script_result(id).await {
                return Ok(r);
            }
            // Any event of it might be the end.
            loop {
                match tokio::time::timeout_at(deadline, notices.recv()).await {
                    Err(_) => return Ok(ScriptRunResult { agent: id, done: false, value: None, console: None, error: None }),
                    Ok(Ok(super::Notice::Agent { agent, .. })) if agent == id => break,
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => break,
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => return bad("the hub is shutting down"),
                    Ok(_) => continue,
                }
            }
        }
    }

    /// A `run_script` agent's result, once its turn is over.
    async fn script_result(&self, id: subnet_core::addr::AgentId) -> Option<ScriptRunResult> {
        let st = self.st.lock().await;
        let r = st.agents.get(&id)?;
        let full = match self.full_state(id, r).await {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(agent = %id, error = %e, "reading a script agent's state");
                return None;
            }
        };
        let a = full.as_ref().unwrap_or(&r.a);
        if let Phase::Failed { error } = &a.phase {
            return Some(ScriptRunResult { agent: id, done: true, value: None, console: None, error: Some(error.clone()) });
        }
        if a.turns == 0 || a.turn.is_some() {
            return None;
        }
        let content = a.messages.iter().rev().find(|m| m.tool_call_id.as_deref() == Some("turn0"))?.content.clone().unwrap_or_default();
        Some(match serde_json::from_str::<Value>(&content) {
            // A failed run: its error, and what it logged before.
            Ok(v) if v["error"].is_string() => ScriptRunResult { agent: id, done: true, value: None, console: v["console"].as_str().map(String::from), error: v["error"].as_str().map(String::from) },
            Ok(mut v) => ScriptRunResult { agent: id, done: true, value: Some(v["value"].take()), console: v["console"].as_str().map(String::from), error: None },
            Err(_) => ScriptRunResult { agent: id, done: true, value: None, console: None, error: Some(content.strip_prefix("error: ").unwrap_or(&content).to_string()) },
        })
    }

    /// `scripting.get_skill` for a mixture's agents.
    pub async fn script_skill(&self, mixture: &str, name: &str) -> Result<String, HubError> {
        let spec = self.scripting_spec(mixture, None).await?;
        subnet_core::scripting::guide(name, &spec.tools, &spec.client_tools).ok_or_else(|| HubError::NotFound(format!("no guide {name:?}")))
    }

    /// `scripting.search` for a mixture's agents.
    pub async fn search_mixture_tools(&self, mixture: &str, query: &str) -> Result<Value, HubError> {
        let spec = self.scripting_spec(mixture, None).await?;
        self.search_spec(&spec, query).await
    }
}
