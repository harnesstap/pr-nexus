-- The Slack member a GitHub login is, per Slack workspace (team ID). Picked
-- or confirmed once by the user in the re-review dialog (§7.15).
CREATE TABLE IF NOT EXISTS slack_person (
    github_login TEXT NOT NULL COLLATE NOCASE,
    team_id TEXT NOT NULL,
    member_id TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    workspace TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    PRIMARY KEY (github_login, team_id)
);

-- The last Slack re-review request per pull request and reviewer.
CREATE TABLE IF NOT EXISTS rereview_ask (
    pr_id INTEGER NOT NULL REFERENCES pull_requests(id) ON DELETE CASCADE,
    github_login TEXT NOT NULL COLLATE NOCASE,
    asked_at TEXT NOT NULL,
    PRIMARY KEY (pr_id, github_login)
);
