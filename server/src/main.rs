use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use std::path::PathBuf;
use std::time::Duration;

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn fail(msg: &str) -> ! {
    eprintln!("drtasks-server: {msg}");
    std::process::exit(1);
}

#[tokio::main]
async fn main() {
    let token = match std::env::var("DRTASKS_TOKEN") {
        Ok(t) if !t.is_empty() => t,
        _ => fail("DRTASKS_TOKEN is required (set it in the environment or in .env)"),
    };
    let db_path = env_or("DRTASKS_DB", "/data/drtasks.db");
    let prompts_dir = PathBuf::from(env_or("DRTASKS_PROMPTS", "/prompts"));
    let bind = env_or("DRTASKS_BIND", "0.0.0.0:8787");
    let wait_secs: u64 = env_or("DRTASKS_WAIT_SECS", "1500")
        .parse()
        .unwrap_or_else(|_| fail("DRTASKS_WAIT_SECS must be a whole number of seconds"));

    let ping = drtasks_server::settings::PingSettings::from_env(|k| std::env::var(k).ok())
        .unwrap_or_else(|e| fail(&e));
    if let Some(notice) = &ping.deprecation_notice {
        eprintln!("drtasks-server: {notice}");
    }
    let attachments = drtasks_server::settings::AttachmentSettings::from_env(|k| std::env::var(k).ok())
        .unwrap_or_else(|e| fail(&e));
    let mut db = Db::open(&db_path).unwrap_or_else(|e| fail(&format!("cannot open {db_path}: {e}")));
    db.set_ping_after_secs(ping.after_secs);
    db.set_ping_timeout_secs(ping.timeout_secs);
    db.set_attachment_limits(attachments.limits);
    let limits = drtasks_server::settings::LimitSettings::from_env(|k| std::env::var(k).ok())
        .unwrap_or_else(|e| fail(&e));
    db.set_limit_settings(limits);
    let review = drtasks_server::settings::ReviewSettings::from_env(|k| std::env::var(k).ok())
        .unwrap_or_else(|e| fail(&e));
    db.set_review_settings(review);
    let codex = drtasks_server::settings::CodexSettings::from_env(|k| std::env::var(k).ok())
        .unwrap_or_else(|e| fail(&e));
    db.set_codex_settings(codex);
    let state = AppState::new(db, token, prompts_dir, Duration::from_secs(wait_secs));
    state.spawn_ping_timer(Duration::from_secs(ping.check_secs));
    let app = router(state);

    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .unwrap_or_else(|e| fail(&format!("cannot listen on {bind}: {e}")));

    // Stop immediately on SIGTERM / Ctrl-C (as PID 1 in Docker there is no default handler).
    // Waiting requests are long polls, so a graceful drain would only delay `docker stop`.
    // SQLite commits are atomic, so exiting between requests is safe.
    tokio::spawn(async {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        std::process::exit(0);
    });

    println!("drtasks-server listening on {bind}, db {db_path}");
    axum::serve(listener, app)
        .await
        .unwrap_or_else(|e| fail(&format!("server error: {e}")));
}
