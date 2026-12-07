use super::{now, Engine, Task, WINDOW};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use sqlx::{Sqlite, Transaction};
use std::sync::atomic::Ordering;
type Tx<'a> = Transaction<'a, Sqlite>;


#[derive(Clone, Debug)]
pub struct Lease {
    pub chunk: i64,
    pub start: i64,
    pub stop: i64,
}
pub enum Claim {
    Work(Lease),
    Done,
    Wait,
    Limit,
}
pub enum WaveClaim {
    Work(Vec<(i64, Lease)>),
    Empty,
    Limit,
}
#[derive(Deserialize, Clone)]
pub struct Policy {
    pub enabled: bool,
    pub limit_bytes: i64,
    pub cycle: String,
    pub warn_first: i64,
    pub warn_second: i64,
    pub speed_bps: Option<i64>,
}
#[derive(Serialize)]
pub struct Usage {
    pub period_id: i64,
    pub enabled: bool,
    pub limit_bytes: i64,
    pub confirmed: i64,
    pub uncertain: i64,
    pub reserved: i64,
    pub cycle: String,
    pub warn_first: i64,
    pub warn_second: i64,
    pub speed_bps: Option<i64>,
    pub session_override: bool,
    pub received_this_session: u64,
}

pub async fn rotate(tx: &mut Tx<'_>, force: Option<&str>, startup: bool) -> Result<()> {
    let (id,cycle,due):(i64,String,bool)=sqlx::query_as("SELECT id,cycle, CASE cycle WHEN 'daily' THEN date(started_ms/1000,'unixepoch')<>date('now') WHEN 'monthly' THEN strftime('%Y-%m',started_ms/1000,'unixepoch')<>strftime('%Y-%m','now') ELSE 0 END FROM usage_periods WHERE ended_ms IS NULL").fetch_one(&mut **tx).await?;
    if force.is_some() || due || (startup && cycle == "session") {
        sqlx::query("UPDATE usage_periods SET ended_ms=MAX(started_ms,?) WHERE id=?")
            .bind(now())
            .bind(id)
            .execute(&mut **tx)
            .await?;
        let new = sqlx::query("INSERT INTO usage_periods(cycle,started_ms) VALUES(?,?)")
            .bind(force.unwrap_or(&cycle))
            .bind(now())
            .execute(&mut **tx)
            .await?
            .last_insert_rowid();
        sqlx::query("UPDATE quota_policy SET active_period=? WHERE id=1")
            .bind(new)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}
async fn totals(tx: &mut Tx<'_>, p: i64) -> Result<(i64, i64, i64)> {
    Ok(sqlx::query_as("SELECT (SELECT confirmed_bytes FROM usage_periods WHERE id=?),(SELECT COALESCE(SUM(bytes),0) FROM interrupted_reservations WHERE period_id=?),(SELECT COALESCE(SUM(held),0) FROM leases WHERE period_id=?)").bind(p).bind(p).bind(p).fetch_one(&mut **tx).await?)
}
impl Engine {
    pub async fn set_speed(&self, bps: Option<i64>) -> Result<()> {
        let bps=bps.filter(|n|*n!=0);
        ensure!(bps.is_none_or(|n| n > 0), "Speed must be positive");
        let _guard = self.gate.lock().await;
        sqlx::query("UPDATE quota_policy SET speed_bps=?")
            .bind(bps)
            .execute(&self.db)
            .await?;
        self.speed.store(bps.unwrap_or(0) as u64, Ordering::SeqCst);
        self.next_permit_us.store(0, Ordering::Relaxed);
        Ok(())
    }
    pub async fn usage(&self) -> Result<Usage> {
        let _guard = self.gate.lock().await;
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        rotate(&mut tx, None, false).await?;
        let (id,cycle,enabled,limit_bytes,warn_first,warn_second,speed_bps):(i64,String,bool,i64,i64,i64,Option<i64>)=sqlx::query_as("SELECT p.id,p.cycle,q.enabled,q.limit_bytes,q.warn_first,q.warn_second,q.speed_bps FROM quota_policy q JOIN usage_periods p ON p.id=q.active_period").fetch_one(&mut *tx).await?;
        let (confirmed, uncertain, reserved) = totals(&mut tx, id).await?;
        tx.commit().await?;
        Ok(Usage {
            period_id: id,
            enabled,
            limit_bytes,
            cycle,
            warn_first,
            warn_second,
            speed_bps,
            confirmed,
            uncertain,
            reserved,
            session_override: self.bypass.load(Ordering::SeqCst),
            received_this_session: self.received.load(Ordering::SeqCst),
        })
    }
    pub async fn set_policy(&self, policy: &Policy, reset: bool) -> Result<()> {
        ensure!(
            matches!(
                policy.cycle.as_str(),
                "daily" | "session" | "monthly" | "manual"
            ) && policy.limit_bytes >= 0
                && policy.warn_first > 0
                && policy.warn_second > policy.warn_first
                && policy.warn_second <= 100
                && policy.speed_bps.is_none_or(|n| n > 0),
            "Invalid quota settings"
        );
        let _guard = self.gate.lock().await;
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        let old: String =
            sqlx::query_scalar("SELECT cycle FROM usage_periods WHERE ended_ms IS NULL")
                .fetch_one(&mut *tx)
                .await?;
        rotate(
            &mut tx,
            if reset || old != policy.cycle {
                Some(&policy.cycle)
            } else {
                None
            },
            false,
        )
        .await?;
        sqlx::query("UPDATE quota_policy SET enabled=?,limit_bytes=?,warn_first=?,warn_second=?,speed_bps=?").bind(policy.enabled).bind(policy.limit_bytes).bind(policy.warn_first).bind(policy.warn_second).bind(policy.speed_bps).execute(&mut *tx).await?;
        tx.commit().await?;
        if self
            .speed
            .swap(policy.speed_bps.unwrap_or(0) as u64, Ordering::SeqCst)
            != policy.speed_bps.unwrap_or(0) as u64
        {
            self.next_permit_us.store(0, Ordering::Relaxed);
        }
        Ok(())
    }
    async fn split_largest(tx: &mut Tx<'_>, t: &Task) -> Result<Option<(i64, i64, i64)>> {
        let leases:Vec<(i64,i64,i64,i64,i64)>=sqlx::query_as("SELECT c.id,l.worker,c.next_byte,l.stop_byte,c.end_byte FROM chunks c JOIN leases l ON c.id=l.chunk_id WHERE c.download_id=?")
                .bind(t.id).fetch_all(&mut **tx).await?;
        let victim = leases
            .into_iter()
            .map(|(id, w, next, stop, end)| {
                let cursor = &t.stats.slots[w as usize];
                let protected = next.max(cursor.protected.load(Ordering::SeqCst));
                (end - protected, id, w, stop, end, protected)
            })
            .max_by_key(|v| v.0);
        let Some((remaining, owner, w, original_end, end, protected)) = victim else {
            return Ok(None);
        };
        if remaining <= WINDOW {
            return Ok(None);
        }
        let split = protected + remaining / 2;
        if split < original_end {
            let cursor = &t.stats.slots[w as usize];
            cursor.limit.store(split, Ordering::SeqCst);
            // A reader publishes its next read horizon before inspecting the limit.
            // If it crossed our proposal, retry without moving any persisted boundary.
            if cursor.protected.load(Ordering::SeqCst) > split {
                cursor.limit.store(original_end, Ordering::SeqCst);
                return Ok(None);
            }
            sqlx::query("UPDATE leases SET stop_byte=?,held=held-? WHERE chunk_id=?")
                .bind(split)
                .bind(original_end - split)
                .bind(owner)
                .execute(&mut **tx)
                .await?;
        }
        sqlx::query("UPDATE chunks SET end_byte=? WHERE id=?")
            .bind(split)
            .bind(owner)
            .execute(&mut **tx)
            .await?;
        let id = sqlx::query(
            "INSERT INTO chunks(download_id,start_byte,next_byte,end_byte) VALUES(?,?,?,?)",
        )
        .bind(t.id)
        .bind(split)
        .bind(split)
        .bind(end)
        .execute(&mut **tx)
        .await?
        .last_insert_rowid();
        t.stats.slots[w as usize]
            .end
            .store(split, Ordering::Relaxed);
        Ok(Some((id, split, end)))
    }
    pub(super) async fn prepare_tail(&self, t: &Task) -> Result<()> {
        let _guard = self.gate.lock().await;
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        let pending:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM chunks c LEFT JOIN leases l ON c.id=l.chunk_id WHERE c.download_id=? AND l.chunk_id IS NULL AND c.next_byte<c.end_byte)").bind(t.id).fetch_one(&mut *tx).await?;
        if !pending && Self::split_largest(&mut tx, t).await?.is_some() {
            tx.commit().await?;
            t.stats.stolen.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
    async fn quota_budget(
        &self,
        tx: &mut Tx<'_>,
        t: &Task,
    ) -> Result<(i64, bool, Option<i64>, i64, bool)> {
        let (period, enabled, _global, budget): (i64, bool, i64, Option<i64>) = sqlx::query_as(
            "SELECT active_period,enabled,limit_bytes,budget_bytes FROM quota_policy,downloads WHERE downloads.id=?",
        )
        .bind(t.id)
        .fetch_one(&mut **tx)
        .await?;
        let mut available = i64::MAX;
        let mut exhausted = false;
        if enabled && !self.bypass.load(Ordering::SeqCst) {
            let (used, uncertain, held) = totals(tx, period).await?;
            let remaining = _global.saturating_sub(used).saturating_sub(uncertain);
            available = remaining.saturating_sub(held);
            exhausted = remaining <= 0;
        }
        if let Some(cap) = budget {
            let (used, held): (i64, i64) = sqlx::query_as(
                "SELECT (SELECT charged_bytes FROM downloads WHERE id=?)+(SELECT COALESCE(SUM(bytes),0) FROM interrupted_reservations WHERE download_id=?),(SELECT COALESCE(SUM(held),0) FROM leases l JOIN chunks c ON c.id=l.chunk_id WHERE c.download_id=?)",
            )
            .bind(t.id)
            .bind(t.id)
            .bind(t.id)
            .fetch_one(&mut **tx)
            .await?;
            available = available.min(cap.saturating_sub(used).saturating_sub(held));
            exhausted |= used >= cap;
        }
        Ok((period, enabled, budget, available, exhausted))
    }
    fn lease_quantum(
        &self,
        t: &Task,
        enabled: bool,
        budget: Option<i64>,
        available: i64,
        span: i64,
    ) -> i64 {
        if !t.ranged {
            return span;
        }
        let rate = self.speed.load(Ordering::SeqCst);
        // Pacing runs inside the response stream. Hold full chunk leases when
        // uncapped so fast sockets never restart TCP Slow Start mid-chunk.
        let quantum = if !enabled && budget.is_none() {
            span
        } else if rate == 0 {
            let share = (available / t.threads.max(1)).max(WINDOW);
            span.min((16 * WINDOW).min(share))
        } else {
            (rate as i64 / 8).clamp(1, WINDOW)
        };
        span.min(quantum).min(available)
    }
    #[allow(clippy::too_many_arguments)]
    async fn insert_lease(
        tx: &mut Tx<'_>,
        t: &Task,
        slot: i64,
        period: i64,
        chunk: i64,
        start: i64,
        end: i64,
        n: i64,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO leases(chunk_id,period_id,stop_byte,held,worker) VALUES(?,?,?,?,?)",
        )
        .bind(chunk)
        .bind(period)
        .bind(start + n)
        .bind(if t.length.is_none() { 0 } else { n })
        .bind(slot)
        .execute(&mut **tx)
        .await?;
        let lane = &t.stats.slots[slot as usize];
        lane.protected.store(start, Ordering::SeqCst);
        lane.limit.store(start + n, Ordering::SeqCst);
        lane.end.store(end, Ordering::Relaxed);
        Ok(())
    }
    pub(super) async fn claim_wave(&self, t: &Task, count: usize) -> Result<WaveClaim> {
        if count == 0 {
            return Ok(WaveClaim::Work(Vec::new()));
        }
        let _guard = self.gate.lock().await;
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        rotate(&mut tx, None, false).await?;
        let pending: Vec<(i64, i64, i64)> = sqlx::query_as(
            "SELECT c.id,next_byte,end_byte FROM chunks c LEFT JOIN leases l ON c.id=l.chunk_id WHERE download_id=? AND l.chunk_id IS NULL AND next_byte<end_byte ORDER BY end_byte-next_byte DESC LIMIT ?",
        )
        .bind(t.id)
        .bind(count as i64)
        .fetch_all(&mut *tx)
        .await?;
        if pending.is_empty() {
            return Ok(WaveClaim::Empty);
        }
        let (period, enabled, budget, mut available, exhausted) =
            self.quota_budget(&mut tx, t).await?;
        if exhausted {
            return Ok(WaveClaim::Limit);
        }
        if available <= 0 {
            return Ok(WaveClaim::Empty);
        }
        let mut leases = Vec::with_capacity(pending.len());
        for (idx, (chunk, start, end)) in pending.into_iter().enumerate() {
            let span = end - start;
            if !t.ranged && available < span {
                return Ok(WaveClaim::Limit);
            }
            let n = self.lease_quantum(t, enabled, budget, available, span);
            if n <= 0 {
                break;
            }
            let slot = idx as i64;
            Self::insert_lease(&mut tx, t, slot, period, chunk, start, end, n).await?;
            leases.push((
                slot,
                Lease {
                    chunk,
                    start,
                    stop: start + n,
                },
            ));
            available = available.saturating_sub(n);
            if available <= 0 {
                break;
            }
        }
        tx.commit().await?;
        Ok(WaveClaim::Work(leases))
    }
    pub(super) async fn claim(&self, t: &Task, slot: i64) -> Result<Claim> {
        let _guard = self.gate.lock().await;
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        rotate(&mut tx, None, false).await?;
        let pending:Option<(i64,i64,i64)>=sqlx::query_as("SELECT c.id,next_byte,end_byte FROM chunks c LEFT JOIN leases l ON c.id=l.chunk_id WHERE download_id=? AND l.chunk_id IS NULL AND next_byte<end_byte ORDER BY end_byte-next_byte DESC LIMIT 1").bind(t.id).fetch_optional(&mut *tx).await?;
        let (chunk, start, end) = if let Some(p) = pending {
            p
        } else {
            if !t.ranged {
                return Ok(Claim::Done);
            }
            let Some(suffix) = Self::split_largest(&mut tx, t).await? else {
                return Ok(Claim::Done);
            };
            suffix
        };
        let (period, enabled, budget, available, exhausted) =
            self.quota_budget(&mut tx, t).await?;
        if exhausted {
            return Ok(Claim::Limit);
        }
        if available <= 0 {
            return Ok(Claim::Wait);
        }
        let span = end - start;
        if !t.ranged && available < span {
            return Ok(Claim::Limit);
        }
        let n = self.lease_quantum(t, enabled, budget, available, span);
        Self::insert_lease(&mut tx, t, slot, period, chunk, start, end, n).await?;
        tx.commit().await?;
        if pending.is_none() {
            t.stats.stolen.fetch_add(1, Ordering::Relaxed);
        }
        Ok(Claim::Work(Lease {
            chunk,
            start,
            stop: start + n,
        }))
    }
    pub(super) async fn commit_batch(&self, id: i64, entries: &[(i64, i64, i64)]) -> Result<()> {
        let _guard = self.gate.lock().await;
        let mut tx = self.checkpoints.begin_with("BEGIN IMMEDIATE").await?;
        let mut last_period = 0;
        for &(chunk, pos, n) in entries {
            let key:String=sqlx::query_scalar("UPDATE downloads SET checkpoint_sequence=checkpoint_sequence+1,updated_ms=? WHERE id=? RETURNING ledger_key || ':' || checkpoint_sequence").bind(now()).bind(id).fetch_one(&mut *tx).await?;
            let period: i64 = sqlx::query_scalar(
                "UPDATE leases SET held=MAX(0,held-?) WHERE chunk_id=? RETURNING period_id",
            )
            .bind(n)
            .bind(chunk)
            .fetch_one(&mut *tx)
            .await?;
            let changed =
                sqlx::query("UPDATE chunks SET next_byte=next_byte+? WHERE id=? AND next_byte=?")
                    .bind(n)
                    .bind(chunk)
                    .bind(pos)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
            ensure!(changed == 1, "Checkpoint offset changed unexpectedly");
            // Each committed checkpoint has a stable sequence within its task.
            sqlx::query("INSERT INTO usage_ledger(period_id,download_id,checkpoint_key,bytes,recorded_ms) VALUES(?,?,?, ?,?)").bind(period).bind(id).bind(key).bind(n).bind(now()).execute(&mut *tx).await?;
            last_period = period;
        }
        let period = last_period;
        let notice:Option<(i64,i64,i64,i64,i64)>=sqlx::query_as("SELECT limit_bytes,warn_first,warn_second,warned,p.confirmed_bytes FROM quota_policy q JOIN usage_periods p ON p.id=q.active_period WHERE enabled=1 AND p.id=?").bind(period).fetch_optional(&mut *tx).await?;
        let mut alert = None;
        if let Some((cap, first, second, old, used)) = notice {
            let percentage = if cap == 0 {
                100
            } else {
                (used as i128 * 100 / cap as i128).min(100) as i64
            };
            let level = if percentage >= second {
                second
            } else if percentage >= first {
                first
            } else {
                0
            };
            if level > old && !self.bypass.load(Ordering::SeqCst) {
                sqlx::query("UPDATE usage_periods SET warned=? WHERE id=?")
                    .bind(level)
                    .bind(period)
                    .execute(&mut *tx)
                    .await?;
                alert = Some(format!("{level}% of your data allowance has been used."));
            }
        }
        tx.commit().await?;
        if let Some(msg) = alert {
            (self.notice)(&msg)
        }
        Ok(())
    }
}
