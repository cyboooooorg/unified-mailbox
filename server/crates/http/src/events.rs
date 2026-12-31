//! The event stream: server-sent events telling clients what changed.

use std::convert::Infallible;
use std::future::ready;
use std::time::Duration;

use axum::extract::State;
use axum::http::HeaderName;
use axum::response::IntoResponse;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use domain::{BudgetAlert, DeviceId, Event};
use futures_util::{StreamExt, stream};
use ports::BusMessage;
use serde::Serialize;
use utoipa::openapi::schema::{Discriminator, Schema};
use utoipa::openapi::{OpenApi, RefOr};
use utoipa::{Modify, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::jobs::JobDto;
use crate::state::AppState;

/// How long a client waits before reconnecting, sent first on the stream.
const RETRY: Duration = Duration::from_millis(3000);

/// One event of the stream, the JSON of a `data:` line, tagged by `type`.
#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventDto {
    /// A job was created, progressed or finished.
    Job { job: JobDto },
    /// A device was paired: reload the device list.
    DevicePaired { device_id: i64 },
    /// A device was revoked: a hint to reload the device list.
    DeviceRevoked { device_id: i64 },
    /// The settings changed: reload them.
    SettingsChanged,
    /// The tags changed: reload them.
    TagsChanged,
    /// An account was added, reconnected, removed or needs reconnecting:
    /// clients reload the accounts.
    AccountsChanged,
    /// The trusted senders changed: reload them.
    TrustedSendersChanged,
    /// The monthly classifier budget crossed a threshold: reload
    /// `GET /api/v1/classifier/status`.
    ClassifierBudget { level: BudgetAlertDto },
    /// The sync state changed: reload the accounts and the sync status.
    SyncChanged,
    /// Mails arrived, changed or left the index: reload the lists of mails
    /// and the folders. At most one a second.
    MailsChanged,
    /// A one-time code came: reload `GET /api/v1/codes`.
    CodesChanged,
    /// The subscriber missed events: reload what is shown. The stream ends
    /// right after it; reconnect.
    Resync,
}

/// How far the monthly classifier budget is spent.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BudgetAlertDto {
    /// The warning threshold was crossed.
    Warning,
    /// The budget is used up.
    Reached,
}

impl From<BudgetAlert> for BudgetAlertDto {
    fn from(alert: BudgetAlert) -> Self {
        match alert {
            BudgetAlert::Warning => Self::Warning,
            BudgetAlert::Reached => Self::Reached,
        }
    }
}

/// Adds the `type` discriminator to the `EventDto` schema: utoipa derives
/// a discriminator only for untagged enums of references, not for an
/// internally tagged enum like this one.
pub(crate) struct EventDiscriminator;

impl Modify for EventDiscriminator {
    fn modify(&self, openapi: &mut OpenApi) {
        let schema = openapi
            .components
            .as_mut()
            .and_then(|components| components.schemas.get_mut("EventDto"));
        match schema {
            Some(RefOr::T(Schema::OneOf(one_of))) => {
                one_of.discriminator = Some(Discriminator::new("type"));
            }
            _ => panic!("EventDto is registered as a oneOf schema"),
        }
    }
}

/// What the stream does with one bus message.
#[derive(Debug)]
enum Next {
    /// Send the event and go on.
    Send(EventDto),
    /// Send the event, then end the stream.
    Last(EventDto),
    /// End the stream without sending anything.
    End,
}

/// What to do with one bus message for the stream of `caller`.
///
/// The stream ends on the caller's own revocation (its reconnection gets a
/// 401), and after `resync` on a lag: a lost event may be that revocation,
/// and the reconnection authenticates the caller again.
fn forward(message: BusMessage, caller: DeviceId) -> Next {
    match message {
        BusMessage::Event(Event::Job(job)) => Next::Send(EventDto::Job { job: job.into() }),
        BusMessage::Event(Event::DevicePaired(id)) => Next::Send(EventDto::DevicePaired {
            device_id: id.get(),
        }),
        BusMessage::Event(Event::DeviceRevoked(id)) if id == caller => Next::End,
        BusMessage::Event(Event::DeviceRevoked(id)) => Next::Send(EventDto::DeviceRevoked {
            device_id: id.get(),
        }),
        BusMessage::Event(Event::SettingsChanged) => Next::Send(EventDto::SettingsChanged),
        BusMessage::Event(Event::TagsChanged) => Next::Send(EventDto::TagsChanged),
        BusMessage::Event(Event::SyncChanged) => Next::Send(EventDto::SyncChanged),
        BusMessage::Event(Event::MailsChanged) => Next::Send(EventDto::MailsChanged),
        BusMessage::Event(Event::CodesChanged) => Next::Send(EventDto::CodesChanged),
        BusMessage::Event(Event::AccountsChanged) => Next::Send(EventDto::AccountsChanged),
        BusMessage::Event(Event::TrustedSendersChanged) => {
            Next::Send(EventDto::TrustedSendersChanged)
        }
        BusMessage::Event(Event::ClassifierBudget(alert)) => {
            Next::Send(EventDto::ClassifierBudget {
                level: alert.into(),
            })
        }
        BusMessage::Lagged => Next::Last(EventDto::Resync),
    }
}

fn sse_event(event: &EventDto) -> SseEvent {
    // An `EventDto` always serializes: no map with non-string keys, no
    // failing `Serialize` impl.
    SseEvent::default()
        .json_data(event)
        .expect("EventDto serializes to JSON")
}

/// Streams the server's events as server-sent events.
///
/// The stream starts with `retry: 3000`, then sends each event as one
/// `data:` line holding an `EventDto` as JSON, and a `: ping` comment when
/// idle. It ends when the caller's device is revoked (its reconnection then
/// gets a 401), after a `resync` event, and when the server shuts down.
///
/// The client reads it with `fetch` and the bearer token (`EventSource`
/// cannot send the header). On every connect and reconnect, and on every
/// `resync` event, it reloads what it shows (and `GET /jobs/{id}` for a job
/// it follows): events only tell what changed since. After `resync` the
/// stream ends: the client reconnects.
#[utoipa::path(get, path = "/events", operation_id = "stream_events",
    responses(
        (status = 200,
            description = "A stream of server-sent events: `retry: 3000` first, then one `data:` line per event holding an `EventDto` as JSON, and a `: ping` comment when idle",
            content_type = "text/event-stream", body = String),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn stream_events(
    caller: CurrentDevice,
    State(state): State<AppState>,
) -> Result<impl IntoResponse, ApiError> {
    // Subscribed before the response is sent, so the `retry` frame proves
    // the subscription exists.
    let messages = state.subscribe_events.execute();
    // A revocation between the authentication of this request and the
    // subscription published its event before the stream could get it:
    // check again, now that later ones cannot be missed.
    let active = state.device_is_active.execute(caller.id).await?;
    let messages = if active {
        messages
    } else {
        stream::empty().boxed()
    };
    let events = messages.scan(false, move |ended, message| {
        if *ended {
            return ready(None);
        }
        let event = match forward(message, caller.id) {
            Next::Send(event) => event,
            Next::Last(event) => {
                *ended = true;
                event
            }
            Next::End => return ready(None),
        };
        ready(Some(sse_event(&event)))
    });
    let mut shutdown = state.shutdown.clone();
    // A dropped sender counts as a shutdown too.
    let shut_down = async move {
        let _ = shutdown.wait_for(|stopping| *stopping).await;
    };
    let body = stream::once(ready(SseEvent::default().retry(RETRY)))
        .chain(events)
        .take_until(shut_down)
        .map(Ok::<_, Infallible>);
    Ok((
        [
            (HeaderName::from_static("x-accel-buffering"), "no"),
            // `Sse` says `no-cache`; the API's rule is `no-store`.
            (HeaderName::from_static("cache-control"), "no-store"),
        ],
        Sse::new(body).keep_alive(KeepAlive::new().interval(state.ping_interval).text("ping")),
    ))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(stream_events))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "EventDto is registered as a oneOf schema")]
    fn discriminator_needs_the_event_schema() {
        EventDiscriminator.modify(&mut OpenApi::default());
    }
}
