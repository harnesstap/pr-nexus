//! Reviews that were dismissed and not given again, for "Ask to re-review"
//! (§7.15).
//!
//! GitHub dismisses a review when a maintainer does, or when a push makes an
//! approval stale. The author can then ask that reviewer, in a Slack direct
//! message, to look again. Nothing is sent on its own: the app only offers
//! the action.
//!
//! Who counts: any human reviewer other than the author. GitHub does not say
//! cheaply whether the reviewer belongs to a requested or code-owner team
//! (that needs a team-membership read per review), so team membership is not
//! checked.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::review_clock::ReviewClock;

/// One reviewer whose review was dismissed and who has not reviewed since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissedReview {
    pub login: String,
    /// GitHub display name, when known.
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    pub dismissed_at: DateTime<Utc>,
    /// `approved`, `changes_requested`, `commented`, or `None` when unknown.
    pub previous_state: Option<String>,
    /// When the user last asked this reviewer to re-review in Slack, if that
    /// was after the dismissal.
    pub asked_at: Option<DateTime<Utc>>,
}

/// A re-review request sent in Slack: to whom and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RereviewAsk {
    pub login: String,
    pub at: DateTime<Utc>,
}

/// What [`dismissed_reviews`] needs about the pull request.
pub struct DismissedQuery<'a> {
    pub clock: Option<&'a ReviewClock>,
    pub author_login: &'a str,
    pub viewer_login: &'a str,
    pub open: bool,
    pub asks: &'a [RereviewAsk],
}

/// Dismissed reviews to offer a re-review for, by dismissal time.
///
/// Only on open pull requests the viewer authored. A reviewer counts when
/// their latest review event is a dismissal: a review submitted after it
/// means they already looked again. Bots and the author are left out.
pub fn dismissed_reviews(query: &DismissedQuery<'_>) -> Vec<DismissedReview> {
    let viewer = query.viewer_login.trim();
    if !query.open || viewer.is_empty() || !query.author_login.eq_ignore_ascii_case(viewer) {
        return Vec::new();
    }
    let Some(clock) = query.clock else {
        return Vec::new();
    };
    let mut out: Vec<DismissedReview> = Vec::new();
    for login in reviewer_logins(clock) {
        if login.eq_ignore_ascii_case(query.author_login) || is_bot(&login) {
            continue;
        }
        let Some(found) = dismissal_of(clock, &login) else {
            continue;
        };
        let reviewed_since = clock.reviews.iter().any(|review| {
            review.login.eq_ignore_ascii_case(&login)
                && review.at > found.at
                && review.state.as_deref() != Some("dismissed")
                && review.state.as_deref() != Some("pending")
        });
        if reviewed_since {
            continue;
        }
        let profile = clock
            .reviews
            .iter()
            .rev()
            .find(|review| review.login.eq_ignore_ascii_case(&login));
        let asked_at = query
            .asks
            .iter()
            .filter(|ask| ask.login.eq_ignore_ascii_case(&login) && ask.at >= found.at)
            .map(|ask| ask.at)
            .max();
        out.push(DismissedReview {
            login: profile.map_or(login.clone(), |review| review.login.clone()),
            name: profile.and_then(|review| review.name.clone()),
            avatar_url: profile.and_then(|review| review.avatar_url.clone()),
            dismissed_at: found.at,
            previous_state: found.previous_state,
            asked_at,
        });
    }
    out.sort_by(|a, b| {
        a.dismissed_at
            .cmp(&b.dismissed_at)
            .then(a.login.cmp(&b.login))
    });
    out
}

struct Found {
    at: DateTime<Utc>,
    previous_state: Option<String>,
}

/// The latest dismissal of `login`'s review. A dismissal event is exact. A
/// review whose state is `dismissed` without its event in the slice (an
/// older event fell out of it) counts from when the review was submitted.
fn dismissal_of(clock: &ReviewClock, login: &str) -> Option<Found> {
    let event = clock
        .dismissals
        .iter()
        .filter(|event| event.login.eq_ignore_ascii_case(login))
        .max_by_key(|event| event.at)
        .map(|event| Found {
            at: event.at,
            previous_state: event.previous_state.clone(),
        });
    if event.is_some() {
        return event;
    }
    clock
        .reviews
        .iter()
        .filter(|review| {
            review.login.eq_ignore_ascii_case(login) && review.state.as_deref() == Some("dismissed")
        })
        .max_by_key(|review| review.at)
        .map(|review| Found {
            at: review.at,
            previous_state: None,
        })
}

/// Each reviewer once, in first-seen order.
fn reviewer_logins(clock: &ReviewClock) -> Vec<String> {
    let mut logins: Vec<String> = Vec::new();
    let seen = clock
        .dismissals
        .iter()
        .map(|event| &event.login)
        .chain(clock.reviews.iter().map(|review| &review.login));
    for login in seen {
        if !logins.iter().any(|kept| kept.eq_ignore_ascii_case(login)) {
            logins.push(login.clone());
        }
    }
    logins
}

fn is_bot(login: &str) -> bool {
    login.to_ascii_lowercase().ends_with("[bot]")
}

/// The first word of a display name, else the login: "Hi Ana".
pub fn first_name(name: Option<&str>, login: &str) -> String {
    name.and_then(|name| name.split_whitespace().next())
        .map_or_else(|| login.to_owned(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};

    use super::*;
    use crate::review_clock::{ReviewDismissal, SubmittedReview};

    fn at(hours: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0).unwrap() + Duration::hours(hours)
    }

    fn review(login: &str, hours: i64, state: &str) -> SubmittedReview {
        SubmittedReview {
            at: at(hours),
            login: login.into(),
            state: Some(state.into()),
            name: Some(format!("{login} Example")),
            avatar_url: Some(format!("https://avatars.example.test/{login}")),
        }
    }

    fn dismissed(login: &str, hours: i64) -> ReviewDismissal {
        ReviewDismissal {
            at: at(hours),
            login: login.into(),
            previous_state: Some("approved".into()),
        }
    }

    fn query<'a>(clock: &'a ReviewClock, asks: &'a [RereviewAsk]) -> DismissedQuery<'a> {
        DismissedQuery {
            clock: Some(clock),
            author_login: "octo-author",
            viewer_login: "octo-author",
            open: true,
            asks,
        }
    }

    #[test]
    fn an_approval_dismissed_by_a_push_is_offered() {
        let clock = ReviewClock {
            reviews: vec![review("ana-dev", 1, "dismissed")],
            dismissals: vec![dismissed("ana-dev", 2)],
            ..ReviewClock::default()
        };
        let found = dismissed_reviews(&query(&clock, &[]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].login, "ana-dev");
        assert_eq!(found[0].dismissed_at, at(2));
        assert_eq!(found[0].previous_state.as_deref(), Some("approved"));
        assert_eq!(found[0].name.as_deref(), Some("ana-dev Example"));
        assert!(found[0].asked_at.is_none());
    }

    #[test]
    fn a_review_after_the_dismissal_clears_it() {
        let clock = ReviewClock {
            reviews: vec![
                review("ana-dev", 1, "dismissed"),
                review("ana-dev", 3, "approved"),
            ],
            dismissals: vec![dismissed("ana-dev", 2)],
            ..ReviewClock::default()
        };
        assert!(dismissed_reviews(&query(&clock, &[])).is_empty());
    }

    #[test]
    fn a_second_dismissal_brings_it_back() {
        let clock = ReviewClock {
            reviews: vec![
                review("ana-dev", 1, "dismissed"),
                review("ana-dev", 3, "dismissed"),
            ],
            dismissals: vec![dismissed("ana-dev", 2), dismissed("ana-dev", 4)],
            ..ReviewClock::default()
        };
        let found = dismissed_reviews(&query(&clock, &[]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].dismissed_at, at(4));
    }

    #[test]
    fn only_the_authors_open_pull_requests_count() {
        let clock = ReviewClock {
            dismissals: vec![dismissed("ana-dev", 2)],
            ..ReviewClock::default()
        };
        let mut other = query(&clock, &[]);
        other.viewer_login = "someone-else";
        assert!(dismissed_reviews(&other).is_empty());
        let mut closed = query(&clock, &[]);
        closed.open = false;
        assert!(dismissed_reviews(&closed).is_empty());
        let mut unknown = query(&clock, &[]);
        unknown.clock = None;
        assert!(dismissed_reviews(&unknown).is_empty());
    }

    #[test]
    fn bots_and_the_author_are_left_out() {
        let clock = ReviewClock {
            dismissals: vec![dismissed("helper[bot]", 2), dismissed("Octo-Author", 3)],
            ..ReviewClock::default()
        };
        assert!(dismissed_reviews(&query(&clock, &[])).is_empty());
    }

    #[test]
    fn a_dismissed_review_without_its_event_counts_from_its_submission() {
        let clock = ReviewClock {
            reviews: vec![review("sam-dev", 5, "dismissed")],
            ..ReviewClock::default()
        };
        let found = dismissed_reviews(&query(&clock, &[]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].dismissed_at, at(5));
        assert!(found[0].previous_state.is_none());
    }

    #[test]
    fn an_ask_after_the_dismissal_marks_it_requested() {
        let clock = ReviewClock {
            dismissals: vec![dismissed("ana-dev", 2)],
            ..ReviewClock::default()
        };
        let asks = [
            RereviewAsk {
                login: "ana-dev".into(),
                at: at(1),
            },
            RereviewAsk {
                login: "ANA-DEV".into(),
                at: at(6),
            },
        ];
        let found = dismissed_reviews(&query(&clock, &asks));
        assert_eq!(found[0].asked_at, Some(at(6)));

        let stale = [RereviewAsk {
            login: "ana-dev".into(),
            at: at(1),
        }];
        assert!(
            dismissed_reviews(&query(&clock, &stale))[0]
                .asked_at
                .is_none()
        );
    }

    #[test]
    fn first_name_falls_back_to_the_login() {
        assert_eq!(first_name(Some("Ana Example"), "ana-dev"), "Ana");
        assert_eq!(first_name(Some("  "), "ana-dev"), "ana-dev");
        assert_eq!(first_name(None, "ana-dev"), "ana-dev");
    }
}
