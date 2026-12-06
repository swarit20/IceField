use crate::engine::Engine;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use tauri::{Manager, State};

#[derive(Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    #[default]
    None,
    Sleep,
    Shutdown,
}
#[derive(Default)]
pub struct QueuePower {
    action: Action,
    finished: bool,
    announced: bool,
    deadline: Option<Instant>,
    last_seen: Option<Instant>,
}
impl QueuePower {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn ended(&mut self, success: bool, last: bool) {
        if !success {
            self.reset();
        } else if self.action != Action::None {
            self.finished = last;
        }
    }
    pub fn started(&mut self) {
        self.finished = false;
        self.announced = false;
        self.deadline = None;
    }
}
#[derive(Serialize)]
pub struct View {
    action: Action,
    seconds: Option<u64>,
}
#[tauri::command]
pub fn set_queue_power(e: State<Engine>, action: Action) {
    *e.queue_power.lock().unwrap() = QueuePower {
        action,
        ..Default::default()
    };
}
async fn unfinished(e: &Engine) -> Result<bool, String> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM downloads WHERE status IN ('queued','active','verifying','probing')) OR EXISTS(SELECT 1 FROM download_packages k WHERE k.mode='running' AND (k.extraction_state='extracting' OR (k.auto_extract AND k.extraction_state='pending') OR EXISTS(SELECT 1 FROM package_parts p LEFT JOIN downloads d ON d.id=p.download_id WHERE p.package_id=k.id AND (d.status IS NULL OR d.status<>'completed'))))").fetch_one(&e.db).await.map_err(|e|e.to_string())
}
pub async fn show_countdown_if_ready(app: &tauri::AppHandle, e: &Engine) {
    {
        let q = e.queue_power.lock().unwrap();
        if !q.finished || q.announced {
            return;
        }
    }
    if unfinished(e).await.unwrap_or(true) {
        return;
    }
    {
        let mut q = e.queue_power.lock().unwrap();
        if !q.finished || q.announced {
            return;
        }
        q.announced = true;
    }
    crate::restore(app);
}

#[tauri::command]
pub async fn queue_power_status(
    window: tauri::WebviewWindow,
    e: State<'_, Engine>,
    banner_visible: bool,
) -> Result<View, String> {
    if window.label() != "main" {
        return Err("Main window required".into());
    }
    let _control = e.control.lock().await;
    let ready = e.queue_power.lock().unwrap().finished;
    let clear = ready && !unfinished(&e).await?;
    let focused = window.is_focused().unwrap_or(false) && window.is_visible().unwrap_or(false);
    let (view, fire) = {
        let mut q = e.queue_power.lock().unwrap();
        if !clear
            || !focused
            || q.last_seen
                .is_none_or(|at| at.elapsed() > Duration::from_secs(3))
        {
            q.deadline = None;
        }
        q.last_seen = Some(Instant::now());
        let mut fire = None;
        let mut seconds = None;
        if clear && focused && q.finished && q.action != Action::None {
            seconds = Some(30);
            if banner_visible {
                let end = *q
                    .deadline
                    .get_or_insert_with(|| Instant::now() + Duration::from_secs(30));
                let remaining = end.saturating_duration_since(Instant::now());
                seconds = Some(remaining.as_secs_f64().ceil() as u64);
                if remaining.is_zero() {
                    fire = Some(q.action);
                    q.reset();
                }
            } else {
                q.deadline = None;
            }
        }
        (
            View {
                action: q.action,
                seconds,
            },
            fire,
        )
    };
    if let Some(action) = fire {
        crate::dashboard::power(
            window.app_handle(),
            match action {
                Action::Sleep => "sleep",
                Action::Shutdown => "shutdown",
                Action::None => return Ok(view),
            },
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(view)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_final_natural_completion_arms() {
        let mut q = QueuePower::default();
        assert!(!q.finished);
        q.action = Action::Sleep;
        q.ended(true, false);
        assert!(!q.finished);
        q.ended(true, true);
        assert!(q.finished);
        q.started();
        assert!(!q.finished);
        q.ended(false, true);
        assert!(q.action == Action::None);
        q.ended(true, true);
        assert!(!q.finished);
    }
}
