//! The `campbooks` command line.
//!
//! It signs a person in through the instance's normal browser sign-in (the
//! first-party public client `campbooks-cli`: code + PKCE over a loopback
//! redirect, RFC 8252), keeps the refresh token on their machine, and calls
//! the API with a short-lived access token. It is an API client: it depends
//! on no other Campbooks crate and reads responses as JSON.
//!
//! Tokens are never logged, printed (except by `campbooks token`), put in an
//! error message, or sent to any host but the profile's instance origin.

#![forbid(unsafe_code)]

mod api;
mod callback;
mod cli;
mod commands;
mod config;
mod ctx;
mod dates;
mod day;
mod discovery;
mod error;
mod fsutil;
mod i18n;
mod login;
mod net;
mod origin;
mod output;
mod pkce;
mod read;
mod secrets;
mod session;
mod table;
mod workspaces;

#[cfg(test)]
mod day_tests;
#[cfg(test)]
mod flow_tests;
#[cfg(test)]
mod schema;

pub use cli::execute;
pub use ctx::Runtime;
