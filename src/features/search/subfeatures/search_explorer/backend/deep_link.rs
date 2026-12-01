//! slack:// deep links (PSD 6.2, tasks.json `P3-04`).
//!
//! The Thread Inspector Drawer exposes two links per thread: the
//! `slack://` URI scheme (opens the Slack desktop client) and the
//! `https://app.slack.com` web fallback (opens a browser).

/// Slack message stamp: ts → `p` + digits (no dot), e.g.
/// `1760440500.000200` → `p1760440500000200`.
fn stamp(ts: &str) -> String {
    format!("p{}", ts.replace('.', ""))
}

/// `slack://channel?team=…&id=…` (+ `&message=…` for thread roots).
pub fn slack_deep_link(team_id: &str, channel_id: &str, thread_ts: Option<&str>) -> String {
    let mut link = format!("slack://channel?team={team_id}&id={channel_id}");
    if let Some(ts) = thread_ts {
        link.push_str(&format!("&message={}", stamp(ts)));
    }
    link
}

/// Web fallback: `https://app.slack.com/client/{team}/{channel}[/{stamp}]`.
pub fn slack_web_url(team_id: &str, channel_id: &str, thread_ts: Option<&str>) -> String {
    let mut url = format!("https://app.slack.com/client/{team_id}/{channel_id}");
    if let Some(ts) = thread_ts {
        url.push('/');
        url.push_str(&stamp(ts));
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEAM: &str = "T08ACME99";
    const CHANNEL: &str = "C01PLAT01";
    const TS: &str = "1760440500.000200";

    #[test]
    fn deep_link_without_thread_is_the_channel() {
        assert_eq!(
            slack_deep_link(TEAM, CHANNEL, None),
            "slack://channel?team=T08ACME99&id=C01PLAT01"
        );
    }

    #[test]
    fn deep_link_with_thread_carries_the_message_stamp() {
        assert_eq!(
            slack_deep_link(TEAM, CHANNEL, Some(TS)),
            "slack://channel?team=T08ACME99&id=C01PLAT01&message=p1760440500000200"
        );
    }

    #[test]
    fn web_url_mirrors_the_stamp() {
        assert_eq!(
            slack_web_url(TEAM, CHANNEL, Some(TS)),
            "https://app.slack.com/client/T08ACME99/C01PLAT01/p1760440500000200"
        );
        assert_eq!(
            slack_web_url(TEAM, CHANNEL, None),
            "https://app.slack.com/client/T08ACME99/C01PLAT01"
        );
    }
}
