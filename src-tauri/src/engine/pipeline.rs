use super::{disk, telemetry::Metrics, Engine};
use anyhow::{anyhow, Result};
use bytes::Bytes;
use std::{
    fs::File,
    sync::{atomic::Ordering::Relaxed, Arc},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};
const MAX_BLOCKS: usize = 64;
type Receipt = oneshot::Receiver<Result<i64, String>>;
struct Block {
    chunk: i64,
    offset: i64,
    data: Bytes,
    flush: bool,
    ack: oneshot::Sender<Result<i64, String>>,
}
#[derive(Clone)]
pub struct Writer {
    tx: mpsc::Sender<Block>,
    stats: Arc<Metrics>,
}
impl Writer {
    pub fn start(engine: Engine, id: i64, file: Arc<File>, stats: Arc<Metrics>) -> Self {
        let (tx, mut rx) = mpsc::channel::<Block>(MAX_BLOCKS);
        let m = stats.clone();
        tokio::spawn(async move {
            let mut since_sync = 0u64;
            while let Some(first) = rx.recv().await {
                let mut flush = first.flush;
                let mut batch = vec![first];
                // Micro-coalesce concurrent blocks without stalling high-speed transfers.
                let deadline = tokio::time::Instant::now() + Duration::from_millis(3);
                while batch.len() < MAX_BLOCKS {
                    let next = if flush || batch.len() >= 4 {
                        rx.try_recv().ok()
                    } else {
                        tokio::time::timeout_at(deadline, rx.recv())
                            .await
                            .ok()
                            .flatten()
                    };
                    let Some(b) = next else { break };
                    flush |= b.flush;
                    batch.push(b);
                }
                let batch_bytes: u64 = batch.iter().map(|b| b.data.len() as u64).sum();
                since_sync += batch_bytes;
                let sync_now =
                    since_sync >= 64 * 1024 * 1024 || (flush && rx.is_empty() && since_sync >= 4 * 1024 * 1024);
                let result = Self::persist(&engine, id, file.clone(), &batch, sync_now)
                    .await
                    .map_err(|e| format!("{e:#}"));
                if result.is_ok() && sync_now {
                    since_sync = 0;
                }
                m.depth.fetch_sub(batch.len(), Relaxed);
                for b in batch {
                    let _ = b.ack.send(result.clone().map(|_| b.data.len() as i64));
                }
                // A failed checkpoint breaks the contiguous offset chain. Reject all later blocks.
                if result.is_err() {
                    rx.close();
                    while let Some(b) = rx.recv().await {
                        m.depth.fetch_sub(1, Relaxed);
                        let _ = b.ack.send(Err("Disk writer stopped".into()));
                    }
                    break;
                }
            }
        });
        Self { tx, stats }
    }
    async fn persist(engine: &Engine, id: i64, file: Arc<File>, batch: &[Block], sync_now: bool) -> Result<()> {
        let mut writes = JoinSet::new();
        for group in batch.chunks(batch.len().div_ceil(8)) {
            let parts: Vec<_> = group.iter().map(|b| (b.offset, b.data.clone())).collect();
            let file = file.clone();
            writes.spawn_blocking(move || -> std::io::Result<()> {
                for (pos, bytes) in parts {
                    disk::write_at(&file, pos, &bytes)?;
                }
                Ok(())
            });
        }
        let mut failure = None;
        while let Some(result) = writes.join_next().await {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    failure.get_or_insert(anyhow!(e));
                }
                Err(e) => {
                    failure.get_or_insert(anyhow!(e));
                }
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        if sync_now {
            tokio::task::spawn_blocking(move || file.sync_data()).await??;
        }
        // Every block in this batch is durable. Checkpoint one contiguous run per
        // lane instead of repeating the ledger and offset transaction per buffer.
        let mut blocks: Vec<_> = batch.iter()
            .map(|b| (b.chunk, b.offset, b.data.len() as i64)).collect();
        blocks.sort_unstable_by_key(|&(chunk, offset, _)| (chunk, offset));
        let mut entries: Vec<(i64, i64, i64)> = Vec::with_capacity(blocks.len());
        for (chunk, offset, len) in blocks {
            if let Some((last, start, bytes)) = entries.last_mut() {
                if *last == chunk && *start + *bytes == offset {
                    *bytes += len;
                    continue;
                }
            }
            entries.push((chunk, offset, len));
        }
        engine.commit_batch(id, &entries).await
    }
    pub async fn push(&self, chunk: i64, offset: i64, data: Bytes, flush: bool) -> Result<Receipt> {
        let permit = self
            .tx
            .reserve()
            .await
            .map_err(|_| anyhow!("Disk writer stopped"))?;
        let (ack, rx) = oneshot::channel();
        self.stats.depth.fetch_add(1, Relaxed);
        permit.send(Block {
            chunk,
            offset,
            data,
            flush,
            ack,
        });
        Ok(rx)
    }
}
