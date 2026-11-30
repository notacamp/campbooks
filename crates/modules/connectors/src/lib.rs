//! `campbooks-connectors` — the only place that knows about providers
//! (ADR 0010).
//!
//! A **connection** is a member's authorisation for Campbooks to use one
//! outside account, with the **capabilities** it grants (`messages` today).
//! It belongs to the workspace and records who granted it; its credentials
//! are sealed at rest and never leave the module. Each capability (for
//! `messages`, each mailbox the grant reaches) is a **change stream** with a
//! **cursor**, run by one engine: a one-minute dispatcher over a due index,
//! one bounded page per job, adaptive intervals, request budgets, and
//! **health** (`ok`, `needs_reauth`, `throttled`, `failing`). **Adapters**
//! read a page from a cursor; the Gmail, Zoho Mail, IMAP and Microsoft
//! adapters produce
//! `MessageChangeBatch` v1 documents (`contracts/`) announced by
//! `connectors.messages_changed`. Members' changes
//! (`conversations.changes_requested`) are recorded as **outbound changes**
//! and made at the provider by the stream's next run before it reads
//! (`domain/push.rs` plans them, `gmail/write.rs` and `zoho/write.rs` make
//! them); a write never comes back as a change.
//!
//! Any other mailbox is connected over IMAP and SMTP with its password
//! (`imap/`: finding its servers and checking the password before it is
//! kept, then reading it, each message once wherever it is filed). Where
//! the server offers it, its Inbox is held in IDLE by a pool of sessions in
//! the processes that run sync ([`IdlePool`]), which asks for runs as mail
//! arrives.
//!
//! `lib.rs` assembles [`module`]; each use case is a slice under
//! `features/`, shared rules live in `domain/`, what the mail adapters share
//! in `mail/`, Google's HTTP in `google/`, the Gmail adapter in `gmail/`,
//! Zoho (HTTP and adapter) in `zoho/`, Microsoft's HTTP in `microsoft/`, and
//! the IMAP adapter in `imap/`. Microsoft Graph's change notifications
//! arrive at a public callback the server mounts beside the API
//! ([`notifications_router`]). The module is composed with its
//! dependencies ([`Deps`]): handlers reach them as an axum extension, jobs
//! and consumers own a copy.

#![forbid(unsafe_code)]

use axum::Extension;
use campbooks_kernel::{Background, Module, i18n::Catalogue};
use utoipa_axum::{router::OpenApiRouter, routes};

mod calendar;
pub mod config;
pub mod contract;
mod deps;
mod domain;
pub mod events;
mod features;
mod gmail;
mod google;
pub mod imap;
mod mail;
mod metrics;
mod microsoft;
pub mod notion;
mod provider;
#[cfg(test)]
mod rls_tests;
pub mod scopes;
#[cfg(test)]
mod testkit;
#[cfg(test)]
mod testkit_imap;
#[cfg(test)]
mod testkit_imap_mailbox;
#[cfg(test)]
mod testkit_microsoft;
#[cfg(test)]
#[allow(dead_code, reason = "a fake with more levers than any one test pulls")]
mod testkit_notion;
#[cfg(test)]
mod testkit_zoho;
/// The module's tracked events, generated from the tracking plan (ADR 0020).
#[path = "tracking.gen.rs"]
pub mod tracking;
#[cfg(test)]
mod tracking_tests;
mod zoho;

pub use deps::{CREDENTIALS_PURPOSE, Deps};
pub use domain::destinations::outbound_destinations;
pub use domain::intake::grant_intake;
pub use domain::model::{
    AuthorizationId, Capability, ConnectionId, ConnectionView, Health, InboxId, MailChoice, Phase,
    Provider, StreamId, StreamView,
};
/// The Notion webhook's verification token, kept sealed until the operator
/// reads it with the admin CLI.
pub use domain::notion_webhook as notion_webhook_token;
pub use features::imap_idle::IdlePool;
pub use google::{Endpoints, Google};
pub use microsoft::Microsoft;
pub use provider::ClientSecret;
pub use zoho::{ACCOUNTS_SERVERS as ZOHO_ACCOUNTS_SERVERS, Centres, Zoho};

/// Module name: crate directory, Postgres schema and OpenAPI tag.
pub const NAME: &str = "connectors";

/// The module's messages (`i18n/<locale>.json`): the reasons of its errors.
pub static MESSAGES: Catalogue = campbooks_kernel::catalogue!(NAME);

/// The public callback Microsoft Graph posts change notifications to
/// (`POST /hooks/microsoft/mail`, campbooks-cloud#316), over `state` and
/// `deps`, ready for the server to merge beside the module's API. Outside
/// the operation catalogue; empty unless this instance takes Microsoft
/// notifications.
pub fn notifications_router(state: campbooks_kernel::AppState, deps: Deps) -> axum::Router {
    features::microsoft_notifications::router(state, deps)
}

/// The public routes of Notion (campbooks-cloud#376), over `state` and
/// `deps`, ready for the server to merge beside the module's API: the
/// browser's round trip to Notion and back (`/auth/start/notion`,
/// `/auth/callback/notion`) and Notion's webhook (`POST /hooks/notion`).
/// Outside the operation catalogue; empty unless Notion is offered (and,
/// for the webhook, its secret is set).
pub fn notion_router(state: campbooks_kernel::AppState, deps: Deps) -> axum::Router {
    features::notion_connect::router(state.clone(), deps.clone())
        .merge(features::notion_hook::router(state, deps))
}

/// The connectors module, composed with `deps`, ready for the server to
/// mount.
pub fn module(deps: Deps) -> Module {
    let background = Background::new()
        .publishes::<events::ConnectionAdded>()
        .publishes::<events::CapabilityGranted>()
        .publishes::<events::ConnectionNeedsReauth>()
        .publishes::<events::ConnectionRemoved>()
        .publishes::<events::MessagesChanged>()
        .publishes::<events::CalendarChanged>()
        .publishes::<events::CalendarListRead>()
        .publishes::<events::CalendarChangeCompleted>()
        .publishes::<events::NotionPageRead>()
        .publishes::<events::NotionLinkStopped>()
        .publishes::<events::NotionChangesCompleted>()
        .publishes::<events::NotionDataSourceRead>()
        .publishes::<events::NotionTableChangesCompleted>()
        .publishes::<events::SendCompleted>()
        .handler(features::sync_stream::SyncStream::new(deps.clone()))
        .handler(features::send_message::SendMessage::new(deps.clone()))
        .handler(features::send_address_check::SendAddressCheck::new(
            deps.clone(),
        ))
        .consumer(features::queue_send::QueueSend)
        .handler(features::sync_stream::history::ReadHistory::new(
            deps.clone(),
        ))
        .schedule_with(
            features::dispatch_due::DispatchDue {
                history: deps.config.history.settings().enabled,
            },
            features::dispatch_due::EVERY,
        )
        .rekey::<features::retag_bindings::RetagBindings>()
        .consumer(features::member_left::RevokeDepartedGrants::new(
            deps.clone(),
        ))
        .consumer(features::request_changes::RequestChanges::new(deps.clone()))
        .consumer(features::record_calendar_change::RecordCalendarChange::new(
            deps.clone(),
        ))
        .consumer(features::apply_calendar_sync::ApplyCalendarSync::new(
            deps.clone(),
        ))
        .consumer(features::link_notion_page::LinkNotionPage::new(
            deps.clone(),
        ))
        .consumer(features::unlink_notion_page::UnlinkNotionPage)
        .consumer(features::record_notion_changes::RecordNotionChanges::new(
            deps.clone(),
        ))
        .consumer(features::workspace_deleting::RevokeWorkspaceGrants::new(
            deps.clone(),
        ));
    let background = background.consumer(
        features::record_notion_table_changes::RecordNotionTableChanges::new(deps.clone()),
    );
    Module {
        name: NAME,
        scopes: scopes::ALL,
        router: OpenApiRouter::new()
            .routes(routes!(features::list_connections::handler))
            .routes(routes!(features::start_connection::handler))
            .routes(routes!(features::start_notion::handler))
            .routes(routes!(features::list_notion_pages::handler))
            .routes(routes!(features::list_notion_data_sources::handler))
            .routes(routes!(features::discover_imap::handler))
            .routes(routes!(features::connect_imap::handler))
            .routes(routes!(
                features::get_connection::handler,
                features::disconnect::handler
            ))
            .routes(routes!(features::sync_now::handler))
            .routes(routes!(features::check_address::handler))
            .layer(Extension(deps)),
        admin_router: Some(
            OpenApiRouter::new().routes(routes!(features::admin_list_connections::handler)),
        ),
        background,
        resources: domain::resources::resources(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn module_is_named_after_its_schema() {
        assert_eq!(super::module(super::Deps::default()).name, "connectors");
    }

    #[test]
    fn catalogue_is_at_parity() {
        assert_eq!(super::MESSAGES.check(), Vec::<String>::new());
    }
}
