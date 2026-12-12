//! Confirm with Slack, then apply the same idempotent change as the RTM echo.
use crate::{
    api::Client,
    rtm::Event,
    store::Store,
    sync::live::{self, Applied},
    Result,
};

pub async fn set(
    client: &Client,
    store: &Store,
    user: &str,
    channel: &str,
    ts: &str,
    name: &str,
    on: bool,
) -> Result<Applied> {
    let (ch, stamp) = (channel.to_owned(), ts.to_owned());
    store
        .read(move |c| crate::archive::require_live_for_conversation(c, &ch, &stamp))
        .await?;
    client.set_message_reaction(channel, ts, name, on).await?;
    let event = if on {
        Event::ReactionAdded {
            event_ts: None,
            channel: channel.into(),
            ts: ts.into(),
            name: name.into(),
            user: user.into(),
        }
    } else {
        Event::ReactionRemoved {
            channel: channel.into(),
            ts: ts.into(),
            name: name.into(),
            user: user.into(),
        }
    };
    live::apply(store, event).await
}
