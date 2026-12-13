//! The command line: its options, and running a command.

use std::ffi::OsString;

use clap::{Parser, Subcommand};

use crate::{
    api::{self, Request},
    commands,
    ctx::{Ctx, Globals, Runtime},
    day::{self, InboxOptions, TaskOptions, Which},
    error::{EXIT_USAGE, Error},
    i18n::{Locale, Messages},
    login::{self, Options},
    output::Out,
};

/// Sign in to Campbooks from the terminal and call its API.
///
/// Every command takes `--json` for stable machine output. The environment
/// variable `CAMPBOOKS_TOKEN` supplies an access token directly (no sign-in,
/// nothing stored).
#[derive(Parser)]
#[command(name = "campbooks", version, propagate_version = true)]
struct Cli {
    /// Print stable JSON instead of text (never translated).
    #[arg(long, global = true)]
    json: bool,
    /// The language of messages: en, pt-PT, es-ES or fr (else the variables
    /// `CAMPBOOKS_LOCALE`, `LC_ALL`, `LC_MESSAGES` and `LANG`).
    #[arg(long, global = true, value_name = "LOCALE")]
    locale: Option<String>,
    /// The Campbooks instance (else `CAMPBOOKS_INSTANCE`, else the one signed
    /// in last, else Campbooks' own cloud when signing in).
    #[arg(long, global = true, value_name = "URL")]
    instance: Option<String>,
    /// The workspace to act in, by id or name (else `CAMPBOOKS_WORKSPACE`,
    /// else the default).
    #[arg(long, global = true, value_name = "ID_OR_NAME")]
    workspace: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in through the browser.
    Login {
        /// Print the address to open instead of opening a browser.
        #[arg(long)]
        no_browser: bool,
        /// Ask for more than read-only access (repeatable).
        #[arg(long = "scope", value_name = "SCOPE")]
        scopes: Vec<String>,
    },
    /// Revoke the sign-in and forget it on this computer.
    Logout,
    /// Show who is signed in, to which instance and workspace.
    Whoami,
    /// List your workspaces, or choose the default one.
    Workspaces {
        #[command(subcommand)]
        action: Option<WorkspacesAction>,
    },
    /// What needs you, in Home's order and bands.
    Home,
    /// Your inbox, newest first.
    Inbox {
        /// Only this stream (primary, updates, receipts or newsletters).
        #[arg(long, value_name = "STREAM")]
        stream: Option<String>,
        /// Only conversations with unread messages.
        #[arg(long)]
        unread: bool,
        /// Show at most this many.
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
    },
    /// Your open tasks, overdue first.
    Tasks {
        /// Only overdue tasks.
        #[arg(long)]
        overdue: bool,
        /// Only tasks due this day: today, tomorrow or YYYY-MM-DD.
        #[arg(long, value_name = "DAY", conflicts_with_all = ["undated", "overdue"])]
        due: Option<String>,
        /// Only tasks with no due day.
        #[arg(long, conflicts_with = "overdue")]
        undated: bool,
    },
    /// Today: the calendar, the tasks due and what needs an answer.
    Today,
    /// Tomorrow, the same way.
    Tomorrow,
    /// Any day, the same way: campbooks day 2026-12-01
    Day {
        /// The day: YYYY-MM-DD, today or tomorrow.
        date: String,
    },
    /// Print a fresh access token, for curl.
    Token,
    /// Call the API: campbooks api GET '/api/v1/w/{ws}/conversations' -f limit=5
    Api {
        /// GET, POST, PUT, PATCH or DELETE.
        method: String,
        /// A path under /api/. `{workspace_id}` and `{ws}` become the selected
        /// workspace.
        path: String,
        /// key=value (numbers, true, false and null are typed) or key:=json.
        /// Query parameters for a GET, a JSON body otherwise.
        #[arg(short = 'f', long = "field", value_name = "KEY=VALUE")]
        fields: Vec<String>,
        /// Send this file as the JSON body (or - for standard input).
        #[arg(long, value_name = "FILE")]
        input: Option<String>,
    },
}

#[derive(Subcommand)]
enum WorkspacesAction {
    /// Make a workspace the default.
    Use {
        /// Its id or its name.
        selector: String,
    },
}

/// Run `args` (the program name first) and return the exit code: 0 ok, 1 an
/// API error, 2 usage, 3 not signed in or the sign-in ended, 4 network.
pub async fn execute(args: Vec<OsString>, mut runtime: Runtime) -> i32 {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => return usage_failure(&error, &mut runtime),
    };
    let globals = Globals {
        json: cli.json,
        locale: cli.locale,
        instance: cli.instance,
        workspace: cli.workspace,
    };
    let mut ctx = match Ctx::new(runtime, globals) {
        Ok(ctx) => ctx,
        Err(failure) => {
            let (mut out, error) = *failure;
            report(&mut out, &error);
            out.flush();
            return error.exit;
        }
    };
    let result = dispatch(&mut ctx, cli.command).await;
    let code = match result {
        Ok(()) => 0,
        Err(error) => {
            report(&mut ctx.out, &error);
            error.exit
        }
    };
    ctx.out.flush();
    code
}

async fn dispatch(ctx: &mut Ctx, command: Command) -> Result<(), Error> {
    match command {
        Command::Login { no_browser, scopes } => {
            login::run(ctx, &Options { no_browser, scopes }).await
        }
        Command::Logout => commands::logout(ctx).await,
        Command::Whoami => commands::whoami(ctx).await,
        Command::Workspaces { action: None } => commands::workspaces(ctx).await,
        Command::Workspaces {
            action: Some(WorkspacesAction::Use { selector }),
        } => commands::workspaces_use(ctx, &selector).await,
        Command::Home => day::home(ctx).await,
        Command::Inbox {
            stream,
            unread,
            limit,
        } => {
            day::inbox(
                ctx,
                &InboxOptions {
                    stream,
                    unread,
                    limit,
                },
            )
            .await
        }
        Command::Tasks {
            overdue,
            due,
            undated,
        } => {
            day::tasks(
                ctx,
                &TaskOptions {
                    overdue,
                    due,
                    undated,
                },
            )
            .await
        }
        Command::Today => day::day(ctx, &Which::Today).await,
        Command::Tomorrow => day::day(ctx, &Which::Tomorrow).await,
        Command::Day { date } => day::day(ctx, &Which::On(date)).await,
        Command::Token => commands::token(ctx).await,
        Command::Api {
            method,
            path,
            fields,
            input,
        } => {
            api::run(
                ctx,
                &Request {
                    method,
                    path,
                    fields,
                    input,
                },
            )
            .await
        }
    }
}

/// Say what went wrong: a line in the person's language, or JSON under
/// `--json` (the instance's own problem document when it sent one).
fn report(out: &mut Out, error: &Error) {
    if out.json {
        let document = error
            .problem
            .clone()
            .unwrap_or_else(|| serde_json::json!({ "error": { "code": error.code } }));
        if let Ok(text) = serde_json::to_string(&document) {
            out.note(&text);
        }
    } else {
        let text = out.red(&error.message);
        out.note(&text);
    }
}

/// A command line that doesn't parse: help and version go to standard
/// output, everything else is a usage error.
fn usage_failure(error: &clap::Error, runtime: &mut Runtime) -> i32 {
    let text = error.render().to_string();
    if !error.use_stderr() {
        runtime.out.line(text.trim_end());
        runtime.out.flush();
        return 0;
    }
    let m = Messages::new(Locale::detect(None, &runtime.vars));
    runtime.out.note(text.trim_end());
    runtime.out.note(&m.t("errors.usage_hint", &[]));
    runtime.out.flush();
    EXIT_USAGE
}
