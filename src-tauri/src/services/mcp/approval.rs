//! The user's approval for a destructive action at the Manage level, call
//! by call (TahapMCP-09).
//!
//! Asked one of three ways, in this order (TahapMCP-01's findings):
//!
//! 1. **An AI app on MCP 2026-07-28 that can show a form**: the call
//!    answers `input_required` with an elicitation (SEP-2322), and the app
//!    calls again with the user's answer. The `requestState` it echoes is
//!    only a handle to an approval Rezure holds ([`Approvals::hold`]): it
//!    carries nothing Rezure trusts, and it's good once, for the same
//!    session, tool and arguments, for [`WAIT`].
//! 2. **An older app that can show a form**: `elicitation/create`, waiting
//!    up to [`WAIT`].
//! 3. **Anything else**: Rezure's own dialog ([`Approvals::open`]), its
//!    window brought forward with a Windows notification, answered through
//!    [`respond`].
//!
//! Nothing the AI app sends can approve anything: no tool has a `confirm`
//! argument, the answer comes from the app's form (shown to the user, not
//! the model) or Rezure's window, and it covers that one call only. No
//! answer within [`WAIT`] is a no.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rmcp::model::{
    BooleanSchema, ElicitRequestParams, ElicitResult, ElicitationAction, ElicitationSchema,
};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::oneshot;

use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::ops_lock;
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// How long an approval waits for its answer.
pub const WAIT: Duration = Duration::from_secs(120);

/// Sent with a [`Request`] when Rezure's own dialog has to ask.
pub const ASK_EVENT: &str = "mcp://approval";
/// Sent with `{ id, outcome }` once a dialog's question is settled
/// (answered, or out of time), so the window can close it.
pub const SETTLED_EVENT: &str = "mcp://approval-settled";

/// The field of the approval form the user ticks.
pub const APPROVE_FIELD: &str = "approve";

/// What's about to happen, from the state it would happen to — the size
/// of the database, the version still in use — not a generic sentence.
/// Each destructive tool gives one (`ToolDef::summary`, TahapMCP-10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalSummary {
    /// "Drop database shop_dev".
    pub action: String,
    /// What it costs: "124 MB in 38 tables, gone for good".
    pub impact: Option<String>,
}

impl ApprovalSummary {
    /// The question as the AI app's form shows it.
    pub fn question(&self, client: &str) -> String {
        let mut text = format!("{client} wants to: {}", self.action);
        if let Some(impact) = &self.impact {
            text.push_str(&format!("\n{impact}"));
        }
        text.push_str(
            "\n\nRezure asks for each call like this one because it can't be undone. Tick \
             Allow to let this one call through.",
        );
        text
    }
}

/// A question for Rezure's own dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub id: String,
    /// The AI app asking.
    pub client: String,
    pub tool: String,
    pub action: String,
    pub impact: Option<String>,
    /// When it stops waiting, in milliseconds since the Unix epoch.
    pub expires_at: u64,
}

/// How a question was answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Allowed,
    Denied,
    TimedOut,
}

impl Answer {
    pub fn as_str(self) -> &'static str {
        match self {
            Answer::Allowed => "allowed",
            Answer::Denied => "denied",
            Answer::TimedOut => "timed_out",
        }
    }
}

/// The questions waiting for an answer: Rezure's dialogs, and the handles
/// of MCP 2026-07-28 elicitations out with an AI app. Memory only.
///
/// A cheap handle like the rest of `Ctx` (it travels in `ctx.mcp`).
#[derive(Clone, Default)]
pub struct Approvals(Arc<Mutex<Pending>>);

#[derive(Default)]
struct Pending {
    dialogs: HashMap<String, (Request, oneshot::Sender<bool>)>,
    held: HashMap<String, Held>,
}

/// An elicitation out with an AI app, waiting for it to call again.
struct Held {
    session: String,
    tool: String,
    args: Value,
    until: Instant,
}

/// Why a handle an AI app sent back can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redeem {
    /// Never issued, already used, or for another session, tool or
    /// arguments.
    Unknown,
    /// Issued, but its time ran out.
    Expired,
}

impl Approvals {
    pub fn new() -> Self {
        Self::default()
    }

    /// Puts `request` up for Rezure's dialog. The receiver gets the user's
    /// answer; it errors if the question is withdrawn ([`Approvals::close`]).
    pub fn open(&self, request: Request) -> oneshot::Receiver<bool> {
        let (answer, answered) = oneshot::channel();
        lock(&self.0)
            .dialogs
            .insert(request.id.clone(), (request, answer));
        answered
    }

    /// Withdraws the dialog `id` (its time ran out). Whether it was there.
    pub fn close(&self, id: &str) -> bool {
        lock(&self.0).dialogs.remove(id).is_some()
    }

    /// Every question Rezure's dialog has to show, oldest first.
    pub fn pending(&self) -> Vec<Request> {
        let mut pending: Vec<Request> = lock(&self.0)
            .dialogs
            .values()
            .map(|(request, _)| request.clone())
            .collect();
        pending.sort_by_key(|request| request.expires_at);
        pending
    }

    /// Answers the dialog `id`. Unknown: it was answered, or ran out.
    fn answer(&self, id: &str, allow: bool) -> Result<(), AppError> {
        let (_, answer) =
            lock(&self.0)
                .dialogs
                .remove(id)
                .ok_or_else(|| AppError::InvalidArgument {
                    name: "id".to_string(),
                    reason: "that approval was already answered or ran out of time".to_string(),
                })?;
        // The asking call may have just given up; then the answer is moot.
        let _ = answer.send(allow);
        Ok(())
    }

    /// Holds an approval for an elicitation out with an AI app, for `tool`
    /// with `args` in `session`, for `wait`. Returns its handle, the
    /// `requestState` the app echoes back.
    pub fn hold(&self, session: &str, tool: &str, args: &Value, wait: Duration) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut pending = lock(&self.0);
        let now = Instant::now();
        pending.held.retain(|_, held| held.until > now);
        pending.held.insert(
            id.clone(),
            Held {
                session: session.to_string(),
                tool: tool.to_string(),
                args: args.clone(),
                until: now + wait,
            },
        );
        id
    }

    /// Uses up the handle `id` for `tool` with `args` in `session`. Good
    /// once: whatever the outcome, it's gone.
    pub fn redeem(&self, id: &str, session: &str, tool: &str, args: &Value) -> Result<(), Redeem> {
        let held = lock(&self.0).held.remove(id).ok_or(Redeem::Unknown)?;
        if held.session != session || held.tool != tool || held.args != *args {
            return Err(Redeem::Unknown);
        }
        if Instant::now() >= held.until {
            return Err(Redeem::Expired);
        }
        Ok(())
    }
}

/// The user's answer to the dialog `id`, from Rezure's window — the only
/// door it may come through: any other actor is refused.
pub fn respond(ctx: &Ctx, id: &str, allow: bool, actor: Actor) -> Result<(), AppError> {
    if actor != Actor::Ui {
        return Err(AppError::SettingLocked {
            field: "an MCP approval".to_string(),
            by: ops_lock::actor_label(&actor),
        });
    }
    ctx.mcp.approvals.answer(id, allow)?;
    settled(
        ctx,
        id,
        if allow {
            Answer::Allowed
        } else {
            Answer::Denied
        },
    );
    Ok(())
}

/// Tells the window the dialog `id` is settled.
pub fn settled(ctx: &Ctx, id: &str, answer: Answer) {
    ctx.emit(
        SETTLED_EVENT,
        &serde_json::json!({ "id": id, "outcome": answer.as_str() }),
    );
}

/// The elicitation that asks, as a form with one box to tick.
pub fn elicitation(summary: &ApprovalSummary, client: &str) -> ElicitRequestParams {
    let schema = ElicitationSchema::builder()
        .required_bool_property(APPROVE_FIELD, |field: BooleanSchema| {
            field
                .title("Allow")
                .description("Allow this one call. Leave it unticked, or decline, to refuse.")
                .with_default(false)
        })
        .title("Rezure needs your approval")
        .build_unchecked();
    ElicitRequestParams::FormElicitationParams {
        meta: None,
        message: crate::services::mcp::redact::text(&summary.question(client)),
        requested_schema: schema,
    }
}

/// What an answer to [`elicitation`] means: allowed only when the user
/// accepted the form with the box ticked. Declined, cancelled, unticked or
/// malformed is a no.
pub fn read_answer(result: &ElicitResult) -> Answer {
    let ticked = result
        .content
        .as_ref()
        .and_then(|content| content.get(APPROVE_FIELD))
        .and_then(Value::as_bool)
        == Some(true);
    if result.action == ElicitationAction::Accept && ticked {
        Answer::Allowed
    } else {
        Answer::Denied
    }
}

/// [`read_answer`] for an answer that came back as JSON (an MCP 2026-07-28
/// retry's `inputResponses`). Anything that isn't an elicitation result is
/// a no.
pub fn read_answer_value(value: Option<&Value>) -> Answer {
    value
        .and_then(|value| serde_json::from_value::<ElicitResult>(value.clone()).ok())
        .map_or(Answer::Denied, |result| read_answer(&result))
}

/// Milliseconds since the Unix epoch, `wait` from now.
pub fn expires_in(wait: Duration) -> u64 {
    SystemTime::now()
        .checked_add(wait)
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map(|at| at.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::services::ServiceManager;

    fn request(id: &str) -> Request {
        Request {
            id: id.to_string(),
            client: "Claude Code".to_string(),
            tool: "drop_database".to_string(),
            action: "Drop database shop_dev".to_string(),
            impact: Some("124 MB in 38 tables".to_string()),
            expires_at: 1,
        }
    }

    #[tokio::test]
    async fn the_user_answers_a_dialog_once() {
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let answered = ctx.mcp.approvals.open(request("a-1"));
        assert_eq!(ctx.mcp.approvals.pending().len(), 1);

        respond(&ctx, "a-1", true, Actor::Ui).unwrap();

        assert!(answered.await.unwrap());
        assert!(ctx.mcp.approvals.pending().is_empty());
        assert!(respond(&ctx, "a-1", false, Actor::Ui).is_err());
    }

    #[test]
    fn only_the_user_in_rezure_can_answer() {
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let _answered = ctx.mcp.approvals.open(request("a-1"));

        let err = respond(
            &ctx,
            "a-1",
            true,
            Actor::Mcp {
                client: "Claude Code".to_string(),
            },
        )
        .unwrap_err();

        assert!(matches!(err, AppError::SettingLocked { .. }), "{err:?}");
        assert_eq!(ctx.mcp.approvals.pending().len(), 1);
    }

    #[tokio::test]
    async fn a_withdrawn_dialog_answers_nothing() {
        let approvals = Approvals::new();
        let answered = approvals.open(request("a-1"));

        assert!(approvals.close("a-1"));

        assert!(answered.await.is_err());
        assert!(!approvals.close("a-1"));
    }

    #[test]
    fn a_held_approval_is_good_once_for_the_same_call_only() {
        let approvals = Approvals::new();
        let args = json!({ "database": "shop_dev" });
        let id = approvals.hold("s-1", "drop_database", &args, WAIT);

        // Another session, tool or arguments can't use it — and trying
        // uses it up.
        assert_eq!(
            approvals.redeem(&id, "s-2", "drop_database", &args),
            Err(Redeem::Unknown)
        );
        let id = approvals.hold("s-1", "drop_database", &args, WAIT);
        assert_eq!(
            approvals.redeem(&id, "s-1", "drop_database", &json!({ "database": "prod" })),
            Err(Redeem::Unknown)
        );

        let id = approvals.hold("s-1", "drop_database", &args, WAIT);
        assert_eq!(approvals.redeem(&id, "s-1", "drop_database", &args), Ok(()));
        assert_eq!(
            approvals.redeem(&id, "s-1", "drop_database", &args),
            Err(Redeem::Unknown)
        );
        assert_eq!(
            approvals.redeem("forged", "s-1", "drop_database", &args),
            Err(Redeem::Unknown)
        );
    }

    #[test]
    fn a_held_approval_runs_out() {
        let approvals = Approvals::new();
        let args = json!({});
        let id = approvals.hold("s-1", "drop_database", &args, Duration::ZERO);

        assert_eq!(
            approvals.redeem(&id, "s-1", "drop_database", &args),
            Err(Redeem::Expired)
        );
    }

    #[test]
    fn only_an_accepted_form_with_the_box_ticked_allows() {
        let accept =
            |content: Value| ElicitResult::new(ElicitationAction::Accept).with_content(content);

        assert_eq!(
            read_answer(&accept(json!({ "approve": true }))),
            Answer::Allowed
        );
        assert_eq!(
            read_answer(&accept(json!({ "approve": false }))),
            Answer::Denied
        );
        assert_eq!(
            read_answer(&accept(json!({ "approve": "yes" }))),
            Answer::Denied
        );
        assert_eq!(read_answer(&accept(json!({}))), Answer::Denied);
        assert_eq!(
            read_answer(&ElicitResult::new(ElicitationAction::Accept)),
            Answer::Denied
        );
        assert_eq!(
            read_answer(
                &ElicitResult::new(ElicitationAction::Decline)
                    .with_content(json!({ "approve": true }))
            ),
            Answer::Denied
        );
        assert_eq!(
            read_answer(&ElicitResult::new(ElicitationAction::Cancel)),
            Answer::Denied
        );
        assert_eq!(
            read_answer_value(Some(
                &json!({ "action": "accept", "content": { "approve": true } })
            )),
            Answer::Allowed
        );
        assert_eq!(read_answer_value(Some(&json!("yes"))), Answer::Denied);
        assert_eq!(read_answer_value(None), Answer::Denied);
    }

    #[test]
    fn the_form_says_what_and_what_it_costs() {
        let summary = ApprovalSummary {
            action: "Drop database shop_dev".to_string(),
            impact: Some("124 MB in 38 tables".to_string()),
        };

        let ElicitRequestParams::FormElicitationParams {
            message,
            requested_schema,
            ..
        } = elicitation(&summary, "Claude Code")
        else {
            panic!("a form");
        };

        assert!(message.starts_with("Claude Code wants to: Drop database shop_dev\n124 MB"));
        assert_eq!(
            requested_schema.required,
            Some(vec![APPROVE_FIELD.to_string()])
        );
    }
}
