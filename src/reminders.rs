//! 日期提醒 as system notifications: one look for the whole app over every window's pages (a
//! window's open document read live, unsaved edits too), each reminder posted once however many
//! windows show it. Until the next one falls due, looked at least every minute (#497), and only
//! what fell due since the last look: not what was missed while the app was closed.
use crate::app::Workspace;
use gpui::{App, AsyncApp, Entity};
use std::time::Duration;

struct Started;
impl gpui::Global for Started {}

/// Once a launch, with the first window.
pub fn start(cx: &mut App) {
    if cx.has_global::<Started>() { return }
    cx.set_global(Started);
    cx.spawn(async |cx: &mut AsyncApp| {
        let mut last = crate::time::now_ms() as i64;
        loop {
            let next = cx.update(|cx| workspaces(cx).iter().filter_map(|w| w.read(cx).next_reminder(last, cx)).min());
            let wait = next.map_or(60_000, |t| (t - last).clamp(250, 60_000)) as u64;
            cx.background_executor().timer(Duration::from_millis(wait)).await;
            let now = crate::time::now_ms() as i64;
            cx.update(|cx| {
                let _s = crate::devtools::span("reminders");
                let mut posted: Vec<(String, i64, String)> = vec![];
                for w in workspaces(cx) {
                    for (id, title, at, text) in w.read(cx).due_reminders(last, now, cx) {
                        let key = (id, at, text);
                        if posted.contains(&key) { continue }
                        crate::app::notify_system(&title, &key.2);
                        posted.push(key);
                    }
                }
            });
            last = now;
        }
    }).detach();
}

fn workspaces(cx: &App) -> Vec<Entity<Workspace>> {
    cx.windows().into_iter().filter_map(|w| w.downcast::<Workspace>()?.entity(cx).ok()).collect()
}
