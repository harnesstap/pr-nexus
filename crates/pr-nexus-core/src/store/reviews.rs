use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};

use crate::domain::{
    AccountId, CloseReason, DiscoveryOutcome, DiscoveryRun, PrId, ProviderRef, RequestSource,
    RequestStatus, ReviewMessage, ReviewMessageKind, ReviewMessageOrigin, ReviewMessagePr,
    ReviewRequest, ReviewRequestId, SendAttempt, SendOutcome,
};
use crate::error::CoreError;

use super::row::{conv, parse_enum};
use super::time::{format_ts, opt_ts_col, ts_col};
use super::{Store, db};

impl Store {
    pub fn insert_review_message(
        &self,
        message: ReviewMessage,
    ) -> Result<ReviewMessage, CoreError> {
        self.write(move |conn| insert_message(conn, &message))
    }

    pub fn get_review_message(&self, id: i64) -> Result<Option<ReviewMessage>, CoreError> {
        self.read(move |conn| load_message(conn, id))
    }

    pub fn delete_review_message(&self, id: i64) -> Result<(), CoreError> {
        self.write(move |conn| {
            conn.execute("DELETE FROM review_messages WHERE id = ?1", [id])
                .map_err(db)?;
            Ok(())
        })
    }

    /// The text of a message after it was edited in Slack (`chat.update`).
    /// Returns whether a row changed.
    pub fn set_review_message_text(&self, id: i64, text: String) -> Result<bool, CoreError> {
        self.write(move |conn| {
            let changed = conn
                .execute(
                    "UPDATE review_messages SET text = ?2 WHERE id = ?1",
                    params![id, text],
                )
                .map_err(db)?;
            Ok(changed > 0)
        })
    }

    /// Same as [`Self::set_review_message_text`] for the message an agent
    /// edited, found by account, channel and `ts`. Returns whether a stored
    /// message matched.
    pub fn set_review_message_text_at(
        &self,
        account: AccountId,
        channel_id: String,
        ts: String,
        text: String,
    ) -> Result<bool, CoreError> {
        self.write(move |conn| {
            let changed = conn
                .execute(
                    "UPDATE review_messages SET text = ?4
                     WHERE slack_account_id = ?1 AND channel_id = ?2 AND ts = ?3",
                    params![account.0, channel_id, ts, text],
                )
                .map_err(db)?;
            Ok(changed > 0)
        })
    }

    pub fn insert_review_message_pr(&self, link: ReviewMessagePr) -> Result<(), CoreError> {
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO review_message_prs (message_id, pr_id, head_sha, teams_json)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    link.message_id,
                    link.pr_id.0,
                    link.head_sha,
                    link.teams_json
                ],
            )
            .map_err(db)?;
            Ok(())
        })
    }

    pub fn list_review_message_prs(
        &self,
        message_id: i64,
    ) -> Result<Vec<ReviewMessagePr>, CoreError> {
        self.read(move |conn| {
            let mut stmt = conn
                .prepare("SELECT * FROM review_message_prs WHERE message_id = ?1 ORDER BY pr_id")
                .map_err(db)?;
            let rows = stmt
                .query_map([message_id], map_message_pr)
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            Ok(rows)
        })
    }

    /// Messages linked to `pr` through `review_message_prs`, oldest first.
    pub fn list_review_messages_for_pr(&self, pr: PrId) -> Result<Vec<ReviewMessage>, CoreError> {
        self.read(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT m.* FROM review_messages m
                     JOIN review_message_prs l ON l.message_id = m.id
                     WHERE l.pr_id = ?1 ORDER BY m.posted_at, m.id",
                )
                .map_err(db)?;
            let rows = stmt
                .query_map([pr.0], map_message)
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            Ok(rows)
        })
    }

    pub fn insert_review_request(
        &self,
        request: ReviewRequest,
    ) -> Result<ReviewRequest, CoreError> {
        self.write(move |conn| insert_request(conn, &request))
    }

    pub fn get_review_request(
        &self,
        id: ReviewRequestId,
    ) -> Result<Option<ReviewRequest>, CoreError> {
        self.read(move |conn| load_request(conn, id))
    }

    /// Active review requests on pull requests of `account_id`.
    pub fn active_requests_for_account(
        &self,
        account_id: AccountId,
    ) -> Result<Vec<ReviewRequest>, CoreError> {
        self.read(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT rr.id FROM review_requests rr
                     JOIN pull_requests pr ON pr.id = rr.pr_id
                     JOIN repositories r ON r.id = pr.repo_id
                     WHERE rr.status = 'active' AND r.account_id = ?1
                     ORDER BY rr.id",
                )
                .map_err(db)?;
            let ids = stmt
                .query_map([account_id.0], |row| row.get::<_, i64>(0))
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            ids.into_iter()
                .map(|id| {
                    load_request(conn, ReviewRequestId(id))?
                        .ok_or_else(|| CoreError::Store(format!("review request {id} disappeared")))
                })
                .collect()
        })
    }

    pub fn list_review_requests(&self, pr: PrId) -> Result<Vec<ReviewRequest>, CoreError> {
        self.read(move |conn| {
            let accounts = slack_account_rows(conn)?;
            let mut stmt = conn
                .prepare("SELECT * FROM review_requests WHERE pr_id = ?1 ORDER BY id")
                .map_err(db)?;
            let mut rows = stmt
                .query_map([pr.0], map_request)
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            for request in &mut rows {
                request.root.account = resolve_slack_account(
                    &accounts,
                    request.team_id.as_deref(),
                    &request.workspace,
                );
            }
            Ok(rows)
        })
    }

    pub fn close_review_request(
        &self,
        id: ReviewRequestId,
        reason: CloseReason,
        at: DateTime<Utc>,
    ) -> Result<ReviewRequest, CoreError> {
        let at = format_ts(at);
        self.write(move |conn| {
            let changed = conn
                .execute(
                    "UPDATE review_requests
                     SET status = 'closed', close_reason = ?1, closed_at = ?2
                     WHERE id = ?3 AND status = 'active'",
                    params![reason.as_str(), at, id.0],
                )
                .map_err(db)?;
            if changed == 0 {
                return Err(CoreError::Validation(
                    "review request is not active".to_owned(),
                ));
            }
            load_request(conn, id)?
                .ok_or_else(|| CoreError::Store("closed review request disappeared".to_owned()))
        })
    }

    /// §7.4: closes every active request on these finished pull requests in
    /// one write and returns how many closed. A request that is already
    /// closed (a merge from the detail panel, say) is left alone.
    pub fn close_active_requests(
        &self,
        prs: Vec<(PrId, CloseReason)>,
        at: DateTime<Utc>,
    ) -> Result<usize, CoreError> {
        if prs.is_empty() {
            return Ok(0);
        }
        let at = format_ts(at);
        self.write(move |conn| {
            let tx = conn.transaction().map_err(db)?;
            let mut closed = 0;
            {
                let mut stmt = tx
                    .prepare(
                        "UPDATE review_requests
                         SET status = 'closed', close_reason = ?1, closed_at = ?2
                         WHERE pr_id = ?3 AND status = 'active'",
                    )
                    .map_err(db)?;
                for (pr, reason) in &prs {
                    closed += stmt
                        .execute(params![reason.as_str(), at, pr.0])
                        .map_err(db)?;
                }
            }
            tx.commit().map_err(db)?;
            Ok(closed)
        })
    }

    /// §7.4: a bump only moves `last_bumped_at` and `bump_count` on the
    /// active row. It never creates a row.
    pub fn record_bump(
        &self,
        id: ReviewRequestId,
        at: DateTime<Utc>,
    ) -> Result<ReviewRequest, CoreError> {
        let at = format_ts(at);
        self.write(move |conn| {
            let changed = conn
                .execute(
                    "UPDATE review_requests
                     SET last_bumped_at = ?1, bump_count = bump_count + 1
                     WHERE id = ?2 AND status = 'active'",
                    params![at, id.0],
                )
                .map_err(db)?;
            if changed == 0 {
                return Err(CoreError::Validation(
                    "review request is not active".to_owned(),
                ));
            }
            load_request(conn, id)?
                .ok_or_else(|| CoreError::Store("bumped review request disappeared".to_owned()))
        })
    }

    pub fn upsert_discovery_run(&self, run: DiscoveryRun) -> Result<(), CoreError> {
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO discovery_runs (pr_id, slack_workspace, ran_at, outcome)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(pr_id, slack_workspace) DO UPDATE SET
                    ran_at = excluded.ran_at,
                    outcome = excluded.outcome",
                params![
                    run.pr_id.0,
                    run.slack_workspace,
                    format_ts(run.ran_at),
                    run.outcome.as_str(),
                ],
            )
            .map_err(db)?;
            Ok(())
        })
    }

    pub fn get_discovery_run(
        &self,
        pr: PrId,
        workspace: String,
    ) -> Result<Option<DiscoveryRun>, CoreError> {
        self.read(move |conn| {
            conn.query_row(
                "SELECT * FROM discovery_runs WHERE pr_id = ?1 AND slack_workspace = ?2",
                params![pr.0, workspace],
                map_discovery,
            )
            .optional()
            .map_err(db)
        })
    }

    pub fn insert_send_attempt(&self, attempt: SendAttempt) -> Result<SendAttempt, CoreError> {
        self.write(move |conn| {
            let id: i64 = conn
                .query_row(
                    "INSERT INTO send_attempts (
                        batch_id, pr_id, channel_id, origin, outcome, detail, at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     RETURNING id",
                    params![
                        attempt.batch_id,
                        attempt.pr_id.map(|id| id.0),
                        attempt.channel_id,
                        attempt.origin,
                        attempt.outcome.as_str(),
                        attempt.detail,
                        format_ts(attempt.at),
                    ],
                    |row| row.get(0),
                )
                .map_err(db)?;
            conn.query_row(
                "SELECT * FROM send_attempts WHERE id = ?1",
                [id],
                map_attempt,
            )
            .map_err(db)
        })
    }
}

fn insert_message(conn: &Connection, message: &ReviewMessage) -> Result<ReviewMessage, CoreError> {
    let id: i64 = conn
        .query_row(
            "INSERT INTO review_messages (
                slack_account_id, channel_id, channel_name, ts, thread_root_ts,
                kind, origin, permalink, text, batch_id, posted_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             RETURNING id",
            params![
                message.slack_account_id.0,
                message.channel_id,
                message.channel_name,
                message.ts,
                message.thread_root_ts,
                message.kind.as_str(),
                message.origin.as_str(),
                message.permalink,
                message.text,
                message.batch_id,
                format_ts(message.posted_at),
            ],
            |row| row.get(0),
        )
        .map_err(db)?;
    load_message(conn, id)?
        .ok_or_else(|| CoreError::Store("inserted review message disappeared".to_owned()))
}

fn load_message(conn: &Connection, id: i64) -> Result<Option<ReviewMessage>, CoreError> {
    conn.query_row(
        "SELECT * FROM review_messages WHERE id = ?1",
        [id],
        map_message,
    )
    .optional()
    .map_err(db)
}

fn map_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReviewMessage> {
    Ok(ReviewMessage {
        id: row.get("id")?,
        slack_account_id: AccountId(row.get("slack_account_id")?),
        channel_id: row.get("channel_id")?,
        channel_name: row.get("channel_name")?,
        ts: row.get("ts")?,
        thread_root_ts: row.get("thread_root_ts")?,
        kind: parse_enum::<ReviewMessageKind>(row.get("kind")?)?,
        origin: parse_enum::<ReviewMessageOrigin>(row.get("origin")?)?,
        permalink: row.get("permalink")?,
        text: row.get("text")?,
        batch_id: row.get("batch_id")?,
        posted_at: ts_col(row.get("posted_at")?)?,
    })
}

fn map_message_pr(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReviewMessagePr> {
    Ok(ReviewMessagePr {
        message_id: row.get("message_id")?,
        pr_id: PrId(row.get("pr_id")?),
        head_sha: row.get("head_sha")?,
        teams_json: row.get("teams_json")?,
    })
}

fn insert_request(conn: &Connection, request: &ReviewRequest) -> Result<ReviewRequest, CoreError> {
    let (status, reason, closed_at) = status_columns(request)?;
    let id: i64 = conn
        .query_row(
            "INSERT INTO review_requests (
                pr_id, slack_workspace, channel_id, channel_name, root_ts, permalink,
                requested_at, last_bumped_at, bump_count, status, close_reason, closed_at, source,
                slack_team_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             RETURNING id",
            params![
                request.pr.0,
                request.workspace,
                request.channel_id,
                request.channel_name,
                request.root_ts,
                request.permalink,
                format_ts(request.requested_at),
                request.last_bumped_at.map(format_ts),
                request.bump_count,
                status,
                reason,
                closed_at,
                request.source.as_str(),
                request.team_id,
            ],
            |row| row.get(0),
        )
        .map_err(db)?;
    load_request(conn, ReviewRequestId(id))?
        .ok_or_else(|| CoreError::Store("inserted review request disappeared".to_owned()))
}

fn status_columns(
    request: &ReviewRequest,
) -> Result<(&'static str, Option<&'static str>, Option<String>), CoreError> {
    match (request.status, request.closed_at) {
        (RequestStatus::Active, None) => Ok(("active", None, None)),
        (RequestStatus::Active, Some(_)) => Err(CoreError::Validation(
            "active review request cannot set closed_at".to_owned(),
        )),
        (RequestStatus::Closed(reason), Some(at)) => {
            Ok(("closed", Some(reason.as_str()), Some(format_ts(at))))
        }
        (RequestStatus::Closed(_), None) => Err(CoreError::Validation(
            "closed review request requires closed_at".to_owned(),
        )),
    }
}

fn load_request(
    conn: &Connection,
    id: ReviewRequestId,
) -> Result<Option<ReviewRequest>, CoreError> {
    let Some(mut request) = conn
        .query_row(
            "SELECT * FROM review_requests WHERE id = ?1",
            [id.0],
            map_request,
        )
        .optional()
        .map_err(db)?
    else {
        return Ok(None);
    };
    request.root.account =
        slack_account(conn, request.team_id.as_deref(), &request.workspace).map_err(db)?;
    Ok(Some(request))
}

pub(super) fn map_request(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReviewRequest> {
    let workspace: String = row.get("slack_workspace")?;
    let channel_id: String = row.get("channel_id")?;
    let root_ts: String = row.get("root_ts")?;
    let status: String = row.get("status")?;
    let close_reason: Option<String> = row.get("close_reason")?;
    let status = match status.as_str() {
        "active" => RequestStatus::Active,
        "closed" => {
            let reason = close_reason.ok_or_else(|| {
                conv(CoreError::Validation(
                    "closed review request is missing close_reason".to_owned(),
                ))
            })?;
            RequestStatus::Closed(parse_enum::<CloseReason>(reason)?)
        }
        other => {
            return Err(conv(CoreError::Validation(format!(
                "unknown review request status {other}"
            ))));
        }
    };
    Ok(ReviewRequest {
        id: ReviewRequestId(row.get("id")?),
        pr: PrId(row.get("pr_id")?),
        root: ProviderRef {
            account: AccountId(0),
            id: format!("{channel_id}:{root_ts}"),
        },
        workspace,
        team_id: row.get("slack_team_id")?,
        channel_id,
        channel_name: row.get("channel_name")?,
        root_ts,
        permalink: row.get("permalink")?,
        requested_at: ts_col(row.get("requested_at")?)?,
        last_bumped_at: opt_ts_col(row.get("last_bumped_at")?)?,
        bump_count: row.get::<_, i64>("bump_count")? as u32,
        status,
        closed_at: opt_ts_col(row.get("closed_at")?)?,
        source: parse_enum::<RequestSource>(row.get("source")?)?,
    })
}

struct SlackAccountRow {
    id: i64,
    external_id: String,
    workspace: Option<String>,
}

fn slack_account_rows(conn: &Connection) -> Result<Vec<SlackAccountRow>, CoreError> {
    let mut stmt = conn
        .prepare("SELECT id, external_id, slack_workspace FROM accounts WHERE kind = 'slack'")
        .map_err(db)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(SlackAccountRow {
                id: row.get(0)?,
                external_id: row.get(1)?,
                workspace: row.get(2)?,
            })
        })
        .map_err(db)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db)?;
    Ok(rows)
}

/// Same account `slack_account` would pick, from one read of the Slack rows.
fn resolve_slack_account(
    rows: &[SlackAccountRow],
    team_id: Option<&str>,
    workspace: &str,
) -> AccountId {
    let ids: Vec<i64> = match team_id {
        Some(team) => rows
            .iter()
            .filter(|row| team_prefix(&row.external_id) == team)
            .map(|row| row.id)
            .collect(),
        None => rows
            .iter()
            .filter(|row| {
                row.workspace
                    .as_deref()
                    .is_some_and(|stored| stored.eq_ignore_ascii_case(workspace))
            })
            .map(|row| row.id)
            .collect(),
    };
    AccountId(match ids.as_slice() {
        [one] => *one,
        _ => 0,
    })
}

/// `substr(external_id, 1, instr(external_id, ':') - 1)`.
/// No colon makes that length negative, and SQLite then returns an empty string.
fn team_prefix(external_id: &str) -> String {
    match external_id.find(':') {
        Some(index) => external_id[..index].to_owned(),
        None => String::new(),
    }
}

/// The Slack account behind a request: by team when known, else by a domain
/// only one account holds. `0` when none (or several) match.
pub(super) fn slack_account(
    conn: &Connection,
    team_id: Option<&str>,
    workspace: &str,
) -> rusqlite::Result<AccountId> {
    let ids: Vec<i64> = match team_id {
        Some(team) => {
            let mut stmt = conn.prepare(
                "SELECT id FROM accounts WHERE kind = 'slack'
                 AND substr(external_id, 1, instr(external_id, ':') - 1) = ?1",
            )?;
            stmt.query_map([team], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        }
        None => {
            let mut stmt = conn.prepare(
                "SELECT id FROM accounts WHERE kind = 'slack' AND lower(slack_workspace) = lower(?1)",
            )?;
            stmt.query_map([workspace], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        }
    };
    Ok(AccountId(match ids.as_slice() {
        [one] => *one,
        _ => 0,
    }))
}

fn map_discovery(row: &rusqlite::Row<'_>) -> rusqlite::Result<DiscoveryRun> {
    Ok(DiscoveryRun {
        pr_id: PrId(row.get("pr_id")?),
        slack_workspace: row.get("slack_workspace")?,
        ran_at: ts_col(row.get("ran_at")?)?,
        outcome: parse_enum::<DiscoveryOutcome>(row.get("outcome")?)?,
    })
}

fn map_attempt(row: &rusqlite::Row<'_>) -> rusqlite::Result<SendAttempt> {
    let pr_id: Option<i64> = row.get("pr_id")?;
    Ok(SendAttempt {
        id: row.get("id")?,
        batch_id: row.get("batch_id")?,
        pr_id: pr_id.map(PrId),
        channel_id: row.get("channel_id")?,
        origin: row.get("origin")?,
        outcome: parse_enum::<SendOutcome>(row.get("outcome")?)?,
        detail: row.get("detail")?,
        at: ts_col(row.get("at")?)?,
    })
}
