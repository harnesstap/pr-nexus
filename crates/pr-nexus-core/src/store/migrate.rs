//! Apply `migrations/NNNN_*.sql` in one transaction.
//!
//! `PRAGMA user_version` is the schema version. A failed migration rolls the
//! version back with the schema change.

use rusqlite::Connection;

use crate::error::CoreError;

use super::db;

const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/0001_initial.sql"),
    include_str!("../../migrations/0002_list_search.sql"),
    include_str!("../../migrations/0003_reviewer_profiles.sql"),
    include_str!("../../migrations/0004_search_fold_v2.sql"),
    include_str!("../../migrations/0005_pr_overview_cache.sql"),
    include_str!("../../migrations/0006_slack_team_ids.sql"),
    include_str!("../../migrations/0007_project_info.sql"),
    include_str!("../../migrations/0008_mcp_audit.sql"),
    include_str!("../../migrations/0009_mcp_audit_link.sql"),
    include_str!("../../migrations/0010_pr_close_notes.sql"),
    include_str!("../../migrations/0011_pr_attention.sql"),
    include_str!("../../migrations/0012_pr_merge_queue.sql"),
    include_str!("../../migrations/0013_bot_comment_count.sql"),
    include_str!("../../migrations/0014_pr_assignees.sql"),
    include_str!("../../migrations/0015_detail_fetched_at.sql"),
    include_str!("../../migrations/0016_pr_failing_checks.sql"),
    include_str!("../../migrations/0017_pr_review_clock.sql"),
    include_str!("../../migrations/0018_drop_orgless_team_reviewers.sql"),
    include_str!("../../migrations/0019_rereview_dm.sql"),
];

pub(super) fn migrate(conn: &mut Connection) -> Result<(), CoreError> {
    let current: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(db)?;
    if current < 0 {
        return Err(CoreError::Store(format!(
            "invalid schema version {current}"
        )));
    }
    let current = usize::try_from(current)
        .map_err(|_| CoreError::Store(format!("invalid schema version {current}")))?;
    if current > MIGRATIONS.len() {
        return Err(CoreError::Store(format!(
            "database schema version {current} is newer than this build ({})",
            MIGRATIONS.len()
        )));
    }
    if current == MIGRATIONS.len() {
        return Ok(());
    }

    let tx = conn.transaction().map_err(db)?;
    for (offset, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        tx.execute_batch(sql).map_err(db)?;
        tx.pragma_update(None, "user_version", (offset + 1) as i64)
            .map_err(db)?;
    }
    tx.commit().map_err(db)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviewer_profiles_upgrade_keeps_existing_requests() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..2] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 2_i64).unwrap();
        // The row stands in for one synced before the upgrade; no PR row is needed.
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        conn.execute(
            "INSERT INTO pr_requested_reviewers (pr_id, kind, org, login_or_slug)
             VALUES (1, 'user', NULL, 'octo')",
            [],
        )
        .unwrap();

        migrate(&mut conn).unwrap();

        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as i64);
        let (login, name, avatar): (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT login_or_slug, name, avatar_url FROM pr_requested_reviewers",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(login, "octo");
        assert_eq!(name, None);
        assert_eq!(avatar, None);
    }

    #[test]
    fn orgless_team_reviewers_are_dropped_and_their_pr_resynced() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..17] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 17_i64).unwrap();
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        conn.execute_batch(
            "INSERT INTO pull_requests (id, repo_id, number, node_id, title, url, author_login, state, is_draft,
                head_ref, base_ref, head_sha, checks_state, mergeable, merge_state, unresolved_threads,
                total_threads, involvement, created_at, updated_at, last_activity_at, synced_at, detail_fetched_at)
             VALUES
               (1, 1, 1, 'PR_1', 't', 'u', 'ada', 'open', 0, 'h', 'main', 's', 'none', 'unknown', 'unknown', 0, 0, 2, 'x', 'x', 'x', 'x', 'x'),
               (2, 1, 2, 'PR_2', 't', 'u', 'ada', 'open', 0, 'h', 'main', 's', 'none', 'unknown', 'unknown', 0, 0, 2, 'x', 'x', 'x', 'x', 'x');
             INSERT INTO pr_requested_reviewers (pr_id, kind, org, login_or_slug) VALUES
               (1, 'team', '', 'platform'),
               (1, 'user', NULL, 'octo'),
               (2, 'team', 'acme', 'platform');",
        )
        .unwrap();

        migrate(&mut conn).unwrap();

        let rows: Vec<(i64, String, Option<String>, String)> = conn
            .prepare("SELECT pr_id, kind, org, login_or_slug FROM pr_requested_reviewers ORDER BY pr_id, kind")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (1, "user".to_owned(), None, "octo".to_owned()),
                (
                    2,
                    "team".to_owned(),
                    Some("acme".to_owned()),
                    "platform".to_owned()
                ),
            ]
        );
        let fetched: Vec<Option<String>> = conn
            .prepare("SELECT detail_fetched_at FROM pull_requests ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(fetched, vec![None, Some("x".to_owned())]);
    }

    #[test]
    fn team_ids_backfill_unique_domains_only() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..5] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 5_i64).unwrap();
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        conn.execute_batch(
            "INSERT INTO accounts (kind, display_name, host, external_id, slack_workspace, login, auth_mode, created_at) VALUES
               ('slack', 'acme', 'acme-xyz.slack.com', 'T0ACME0001:U0ALICE', 'acme-xyz', 'U0ALICE', 'slack_mcp_oauth', 'x'),
               ('slack', 'acme-labs', 'acme.slack.com', 'T0LABS0001:U0ALICE', 'acme', 'U0ALICE', 'slack_mcp_oauth', 'x'),
               ('slack', 'twin', 'Acme.slack.com', 'T0TWIN0001:U0ALICE', 'Acme', 'U0ALICE', 'slack_mcp_oauth', 'x');
             INSERT INTO review_requests (pr_id, slack_workspace, channel_id, channel_name, root_ts, requested_at, status, source) VALUES
               (1, 'acme-xyz', 'C0TEAM0001', 'team-web', '1.1', 'x', 'active', 'app'),
               (2, 'acme', 'C0TEAM0001', 'team-web', '1.2', 'x', 'active', 'app'),
               (3, 'gone', 'C0TEAM0001', 'team-web', '1.3', 'x', 'active', 'app');
             INSERT INTO team_channel_mappings (layer, github_org, team_slug, slack_workspace, updated_at) VALUES
               ('user', 'acme', 'web', 'acme-xyz', 'x');",
        )
        .unwrap();

        migrate(&mut conn).unwrap();

        let teams: Vec<Option<String>> = conn
            .prepare("SELECT slack_team_id FROM review_requests ORDER BY pr_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // `acme` and `Acme` are two accounts: ambiguous, resolved at send time.
        assert_eq!(teams, [Some("T0ACME0001".to_owned()), None, None]);
        let mapping: Option<String> = conn
            .query_row(
                "SELECT slack_team_id FROM team_channel_mappings",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(mapping, None, "mappings resolve on their first send");
        // Two accounts may now share a domain.
        conn.execute(
            "INSERT INTO accounts (kind, display_name, host, external_id, slack_workspace, login, auth_mode, created_at)
             VALUES ('slack', 'other', 'acme.slack.com', 'T0OTHR0001:U0ALICE', 'acme', 'U0ALICE', 'slack_mcp_oauth', 'x')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn audit_link_upgrade_keeps_rows_without_a_link() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..8] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 8_i64).unwrap();
        conn.execute(
            "INSERT INTO mcp_audit (at, tool, capability, outcome) \
             VALUES ('x', 'slack_send_message', 'slack_sends', 'allowed')",
            [],
        )
        .unwrap();

        migrate(&mut conn).unwrap();

        let link: Option<String> = conn
            .query_row("SELECT link FROM mcp_audit", [], |row| row.get(0))
            .unwrap();
        assert_eq!(link, None);
    }
}
