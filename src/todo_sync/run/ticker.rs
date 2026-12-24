//! The minute ticker over every user with an account.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::if_due;
use crate::error::Result;
use crate::tenants::Tenants;

const PERIOD: Duration = Duration::from_secs(60);

/// Shutdown does not wait for a pass: one that stops anywhere is made up for by the next.
pub fn spawn_ticker(tenants: Arc<Tenants>, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(PERIOD);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let run = async {
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    () = tenants.todo_sync_woken() => {}
                }
                every_account(&tenants).await;
            }
        };
        tokio::select! {
            // A sender that is gone counts as a shutdown too.
            _ = shutdown.wait_for(|s| *s) => {}
            () = run => {}
        }
        tracing::info!("to-do sync ticker stopped");
    })
}

/// One user after the other. The erasing of removed accounts depends on this call alone, so it
/// comes first and waits for no account.
pub(super) async fn every_account(tenants: &Tenants) {
    let control = tenants.control();
    if let Err(e) = control.purge_removed_nextcloud(crate::store::now()).await {
        tracing::warn!(error = %e, "could not erase the removed Nextcloud accounts");
    }
    let subjects = match control.nextcloud_subjects().await {
        Ok(subjects) => subjects,
        Err(e) => {
            tracing::warn!(error = %e, "could not list the users with a Nextcloud account");
            return;
        }
    };
    for subject in subjects {
        if let Err(e) = one_account(tenants, &subject).await {
            tracing::warn!(subject = %subject, error = %e, "could not run the to-do sync");
        }
    }
}

async fn one_account(tenants: &Tenants, subject: &str) -> Result<()> {
    let tenant = tenants.get_transient(subject).await?;
    // Reads the account of this base's own user, also where one tenant answers for everybody.
    if_due(&tenant.core, tenants.config().server.public_url.as_deref()).await
}
