# PR Nexus

[![Latest release](https://img.shields.io/github/v/release/harnesstap/pr-nexus?sort=semver)](https://github.com/harnesstap/pr-nexus/releases/latest)
[![Platforms: macOS, Linux, Windows](https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-black)](#install)
[![License: MIT](https://img.shields.io/github/license/harnesstap/pr-nexus)](LICENSE)

All your open GitHub pull requests in one desktop app, grouped by project. Ask the right team for a review on Slack in one click.

![PR Nexus demo](docs/media/pr-nexus-demo.webp)

## What it does

- **One list for your PRs.** It shows the PRs you opened and the ones waiting for your review, across the GitHub orgs you pick, and you can save your own views. It refreshes in the background. Views that search GitHub keep their last result, so switching back is instant, and **Refresh this view** updates just that view without a full sync.
- **Grouped by project.** You put PRs into projects by hand or with rules (repo, label, branch, title, ticket key), and can link projects to Jira.
- **Find a view or project.** The search icon at the right of the sidebar header opens a small search box next to the logo. Type to filter the sidebar's views and projects by name. Enter opens the first match, and Esc closes the search.
- **Keep To review for other people's PRs.** To review, and views under it, hide the PRs you opened by default, such as one where your team was asked to review. Untick **Exclude my PRs** in the filter menu to see them again.
- **Spot stuck PRs.** Quick filters and row cues show failing checks, conflicts, drafts, requested changes and reviews that have waited too long.
- **Review requests on Slack.** PR Nexus finds the owning teams from CODEOWNERS, maps each team to its Slack channel, and previews the message before it sends it. Later you can bump the same thread, or fix a typo with **Edit Slack request…** in the PR's **…** menu. It also works in bulk across several PRs.
- **Ask again after a dismissed review.** When a push dismisses an approval on your PR, the row shows **Approval dismissed** with the reviewer's avatar. One click opens a Slack DM to that reviewer, prefilled and editable, asking them to take another look. PR Nexus remembers which Slack person matches each GitHub login, per workspace. If the reviewer is away, you can choose **Ask the review team** instead, which bumps the existing Slack thread or posts a new request in the team channel. Nothing is sent until you click Send. When several reviewers' approvals were dismissed, one **Ask N reviewers to re-review** button opens a list with checkboxes and sends one DM to each checked reviewer.
- **Act on a PR without leaving the app.** You can mark a PR ready, convert it to draft, toggle auto-merge, update the branch, and keep notes and stars.
- **Approve in batches.** Select several PRs, such as a set of dependency bumps, and approve them in one go. PR Nexus checks each one on GitHub first and tells you which it skips and why.
- **Keyboard first.** <kbd>⌘K</kbd> (<kbd>Ctrl+K</kbd> on Linux and Windows) opens the command palette. Press <kbd>?</kbd> to list the shortcuts.
- **Works with AI assistants.** An optional local MCP server lets Cursor, VS Code and other MCP clients read your PRs and, if you allow it, propose Slack messages for you to approve.

![The PR list grouped by project, with quick status filters and the Slack review status of each PR](docs/assets/screenshot-list.png)

## Install

Downloads for macOS (Apple Silicon), Linux (x86_64, arm64) and Windows (x64) are on the [Releases](https://github.com/harnesstap/pr-nexus/releases/latest) page, with a `SHA256SUMS` file. Linux and Windows builds start with v0.1.1. The builds are not notarized or code signed yet, so each OS warns you the first time you open the app (see [Troubleshooting](#troubleshooting)).

**Updates.** When a new version is out, a bar at the top of the app says so. Click **Update & restart** to download, install and restart without leaving the app (macOS, Windows and the Linux AppImage; the update is signature-checked). Deb and rpm installs, and versions up to 0.7.1, use **Open release** or your package manager instead.

### macOS

```bash
brew install --cask harnesstap/tap/pr-nexus
```

Upgrade with `brew upgrade --cask pr-nexus`. Or download the `.dmg` from Releases.

### Linux

```bash
curl -fsSL https://raw.githubusercontent.com/harnesstap/pr-nexus/main/scripts/install.sh | sh
```

The script installs the `.deb` (Debian, Ubuntu) or the `.rpm` (Fedora, RHEL, openSUSE). On other distributions it installs the AppImage in `~/.local/bin`. It checks every download against `SHA256SUMS`, and running it again upgrades the app. Set `PR_NEXUS_DRY_RUN=1` to see what it would do, or `PR_NEXUS_METHOD=deb|rpm|appimage` to choose the package type.

You can also install a package from Releases yourself:

```bash
sudo apt install ./PR-Nexus_X.Y.Z_amd64.deb          # Debian, Ubuntu
sudo dnf install ./PR-Nexus-X.Y.Z-1.x86_64.rpm       # Fedora, RHEL
chmod +x PR-Nexus_X.Y.Z_amd64.AppImage && ./PR-Nexus_X.Y.Z_amd64.AppImage
```

On ARM64, use the `_arm64.deb`, `-1.aarch64.rpm` and `_aarch64.AppImage` files instead.

### Windows

Download `PR-Nexus_X.Y.Z_x64-setup.exe` (installs for your user only) or `PR-Nexus_X.Y.Z_x64_en-US.msi` from Releases. A WinGet package is coming soon.

## Getting started

On first launch, a short setup wizard walks you through these steps:

1. **Connect GitHub.** Use your `gh` CLI login, paste a personal access token, or sign in with the device flow.
2. **Pick the orgs to track**, and choose whether to include your personal repos.
3. **Connect Slack (optional).** Sign in to one or more workspaces. You can skip this step and do it later in Settings.
4. **Import a team → channel mapping (optional).** Import a CSV such as `acme,web-team,Web Team,web-reviews,C0123456789`, or skip it and pick channels as you go.

Then the first sync runs. Create projects from the sidebar, and drag PRs into them or add rules. To run the setup again, open Settings → About.

## Profiles

Keep work and side projects apart with profiles. Each profile has its own GitHub account, Slack workspaces, projects, templates, agent send policy and activity. Theme and other preferences are shared. Switch profiles, or add one, from the account menu at the bottom left. A new profile can copy items from your other profiles and then runs the setup steps for the rest. Copies are independent of the original. If `gh` is logged in to several accounts, you can pick which one a profile uses. Rename or delete profiles in **Settings → Profiles**.

## Using with AI assistants

The MCP server is off by default. To turn it on, open **Settings → MCP server**. The server listens only on `127.0.0.1`, and clients need a token to connect. `127.0.0.1`, `localhost`, and `[::1]` are accepted. A client that uses another name, such as `host.docker.internal` from Docker Desktop on macOS or Windows, needs that name under **Extra allowed hosts** on the same screen. A name with a port, such as `host.docker.internal:49708`, matches only that port. The token is still required. The same screen shows the config to paste into your client (Cursor, VS Code, Claude Code, …). You choose what agents can do:

- read PRs and projects;
- write local data (notes, stars, projects);
- read Slack in the workspaces you expose, including screenshots and other pictures shared there;
- send Slack messages, including review requests for several PRs at once (`request_reviews`);
- create Slack canvases (`slack_create_canvas`), for example a list of PRs waiting for review. It needs the `canvases:write` scope, so sign in to the workspace again after updating.
- update an existing Slack canvas (`slack_update_canvas`): insert, replace or delete content, or rename it. PR Nexus calls Slack's `canvases.edit` directly with the same sign-in, using the `canvases:write` scope.
- edit a Slack message you posted (`slack_update_message`). Slack's MCP server can't edit messages, so PR Nexus calls Slack's `chat.update` directly with the same sign-in.
- take back an emoji reaction you added (`slack_remove_reaction`). Slack's MCP server can only add reactions, so PR Nexus calls Slack's `reactions.remove` directly with the same sign-in; no new scope.
- save a Slack draft (`slack_send_message_draft`). Slack keeps one draft per channel and offers no way to delete one, so when the channel already has a draft the agent is told to ask you to delete or send it from Drafts & Sent in Slack.
- schedule a Slack message (`slack_schedule_message`), list what is still scheduled (`slack_list_scheduled_messages`) and cancel one (`slack_delete_scheduled_message`). Slack's MCP server can't list or cancel, so PR Nexus calls Slack's `chat.scheduleMessage`, `chat.scheduledMessages.list` and `chat.deleteScheduledMessage` directly with the same sign-in; no new scope. Slack lists only messages scheduled this way, not ones you scheduled in the Slack app, and refuses to cancel one due within a minute.

When you connect your first Slack workspace and have never saved MCP server settings, the "Slack reads" and "Slack sends" switches and every Slack send tool are on, including canvases, edits and send tools added in later versions, and that workspace is ticked under "Workspaces agents may read". Slack workspaces you connect later are ticked too. You can switch any of this off or untick a workspace afterwards, and it stays that way. If you already used Slack with PR Nexus, your "Slack reads" and "Slack sends" switches stay as they were, but every Slack send tool under them is on, including canvases, edits and send tools added in later versions. A tool you switch off stays off after later updates. Slack messages and edits wait for your approval unless you allow specific channels. Canvases always wait for your approval unless you choose fully automatic sends. Every call is listed in the activity log on that screen. Its **Stats** tab shows how fast your own PRs get a first review and who you ask most (7, 30 or 90 days, per repo or org); agents can read the same numbers with `get_review_stats`. Tools act on the active profile unless the agent passes a `profile`.

## Privacy and security

Tokens are stored in your OS keychain: the macOS Keychain, the Linux Secret Service, or the Windows Credential Manager. Everything else stays in a local database on your computer. PR Nexus talks only to GitHub and to the Slack workspaces you connect, and it sends no telemetry.

## Troubleshooting

- **macOS says the app can't be opened or is damaged.** Open **System Settings → Privacy & Security** and click **Open Anyway** once. If you download the DMG with `gh release download`, macOS does not show this warning.
- **macOS asks to use the keychain item `dev.pr-nexus`.** Click **Always Allow**. The prompt can come back once after an update.
- **Linux shows a keyring banner and tokens are not saved.** A Secret Service is needed (GNOME Keyring or KWallet). Install and start one, then click Retry.
- **Windows shows "Windows protected your PC".** Click **More info**, then **Run anyway**.
- **A GitHub org is missing or shows an SSO hint.** Authorize your token for that org's SAML SSO on GitHub, then run the setup again.

## Contributing

To build from source or work on the code, read [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT. See [LICENSE](LICENSE).
