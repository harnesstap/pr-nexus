//! Slack people picked for GitHub logins, and re-review asks (§7.15).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};

use crate::domain::{AccountId, PrId};
use crate::error::CoreError;
use crate::rereview::RereviewAsk;

use super::time::{format_ts, ts_col};
use super::{Store, db};

/// The Slack member the user picked for a GitHub login in one workspace.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SlackPerson {
    pub github_login: String,
    /// Slack team (`T…`).
    pub team_id: String,
    /// Slack member (`U…` or `W…`).
    pub member_id: String,
    pub display_name: String,
    /// Workspace domain, for display and routing hints.
    pub workspace: String,
}

impl Store {
    /// Saves (or replaces) the member picked for `person.github_login` in
    /// `person.team_id`.
    pub fn save_slack_person(&self, person: &SlackPerson) -> Result<(), CoreError> {
        let person = person.clone();
        let now = format_ts(Utc::now());
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO slack_person
                   (github_login, team_id, member_id, display_name, workspace, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(github_login, team_id) DO UPDATE SET
                   member_id = excluded.member_id,
                   display_name = excluded.display_name,
                   workspace = excluded.workspace,
                   updated_at = excluded.updated_at",
                params![
                    person.github_login,
                    person.team_id,
                    person.member_id,
                    person.display_name,
                    person.workspace,
                    now
                ],
            )
            .map_err(db)?;
            Ok(())
        })
    }

    /// Members saved for a login, most recently confirmed first.
    pub fn slack_people(&self, github_login: &str) -> Result<Vec<SlackPerson>, CoreError> {
        let login = github_login.trim().to_owned();
        self.read(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT github_login, team_id, member_id, display_name, workspace
                     FROM slack_person WHERE github_login = ?1
                     ORDER BY updated_at DESC, team_id",
                )
                .map_err(db)?;
            let rows = stmt
                .query_map([login], |row| {
                    Ok(SlackPerson {
                        github_login: row.get(0)?,
                        team_id: row.get(1)?,
                        member_id: row.get(2)?,
                        display_name: row.get(3)?,
                        workspace: row.get(4)?,
                    })
                })
                .map_err(db)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(db)?);
            }
            Ok(out)
        })
    }

    /// Forgets the member saved for a login in one workspace.
    pub fn forget_slack_person(&self, github_login: &str, team_id: &str) -> Result<(), CoreError> {
        let login = github_login.trim().to_owned();
        let team = team_id.trim().to_owned();
        self.write(move |conn| {
            conn.execute(
                "DELETE FROM slack_person WHERE github_login = ?1 AND team_id = ?2",
                params![login, team],
            )
            .map_err(db)?;
            Ok(())
        })
    }

    /// Records that the user asked `github_login` to re-review `pr`.
    pub fn record_rereview_ask(
        &self,
        pr: PrId,
        github_login: &str,
        at: DateTime<Utc>,
    ) -> Result<(), CoreError> {
        let login = github_login.trim().to_owned();
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO rereview_ask (pr_id, github_login, asked_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(pr_id, github_login) DO UPDATE SET asked_at = excluded.asked_at",
                params![pr.0, login, format_ts(at)],
            )
            .map_err(db)?;
            Ok(())
        })
    }

    pub fn rereview_asks(&self, pr: PrId) -> Result<Vec<RereviewAsk>, CoreError> {
        self.read(move |conn| {
            let mut stmt = conn
                .prepare("SELECT github_login, asked_at FROM rereview_ask WHERE pr_id = ?1")
                .map_err(db)?;
            let rows = stmt
                .query_map([pr.0], |row| {
                    Ok(RereviewAsk {
                        login: row.get(0)?,
                        at: ts_col(row.get(1)?)?,
                    })
                })
                .map_err(db)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(db)?);
            }
            Ok(out)
        })
    }
}

pub(super) fn asks_for(
    conn: &Connection,
    account_id: AccountId,
) -> Result<HashMap<PrId, Vec<RereviewAsk>>, CoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT a.pr_id, a.github_login, a.asked_at
             FROM rereview_ask a
             JOIN pull_requests pr ON pr.id = a.pr_id
             JOIN repositories r ON r.id = pr.repo_id
             WHERE r.account_id = ?1",
        )
        .map_err(db)?;
    let rows = stmt
        .query_map([account_id.0], |row| {
            Ok((
                PrId(row.get(0)?),
                RereviewAsk {
                    login: row.get(1)?,
                    at: ts_col(row.get(2)?)?,
                },
            ))
        })
        .map_err(db)?;
    let mut out: HashMap<PrId, Vec<RereviewAsk>> = HashMap::new();
    for row in rows {
        let (id, ask) = row.map_err(db)?;
        out.entry(id).or_default().push(ask);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picked_person_is_saved_per_workspace_and_can_be_changed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("t.db")).unwrap();
        let person = |team: &str, member: &str| SlackPerson {
            github_login: "ana-dev".into(),
            team_id: team.into(),
            member_id: member.into(),
            display_name: "Ana".into(),
            workspace: "acme".into(),
        };
        store
            .save_slack_person(&person("T0ACME0001", "U0ANA00001"))
            .unwrap();
        store
            .save_slack_person(&person("T0LABS0001", "U0ANA00002"))
            .unwrap();
        store
            .save_slack_person(&person("T0ACME0001", "U0ANA00003"))
            .unwrap();
        let saved = store.slack_people("ANA-DEV").unwrap();
        assert_eq!(saved.len(), 2);
        assert!(
            saved
                .iter()
                .any(|p| p.team_id == "T0ACME0001" && p.member_id == "U0ANA00003")
        );
        store.forget_slack_person("ana-dev", "T0ACME0001").unwrap();
        assert_eq!(store.slack_people("ana-dev").unwrap().len(), 1);
    }
}
