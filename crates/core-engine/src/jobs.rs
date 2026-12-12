//! Async job queue with bounded concurrency, progress events and cancellation.
//! The desktop app forwards events as Tauri events, the server as SSE.
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex},
};

use serde::Serialize;
use tokio::sync::{broadcast, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running { progress: f32 },
    /// `output` is a doc id (server) or a file path (desktop).
    Done { output: String },
    Failed { error: String },
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobEvent {
    pub id: Uuid,
    pub name: String,
    #[serde(flatten)]
    pub state: JobState,
}

/// Handed to a running job so it can report progress and notice cancellation.
#[derive(Clone)]
pub struct JobCtx {
    id: Uuid,
    name: String,
    cancel: CancellationToken,
    queue: Arc<Inner>,
}

impl JobCtx {
    pub fn progress(&self, progress: f32) {
        self.queue.emit(self.id, &self.name, JobState::Running { progress: progress.clamp(0.0, 1.0) });
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

struct Inner {
    events: broadcast::Sender<JobEvent>,
    latest: Mutex<HashMap<Uuid, JobEvent>>,
    tokens: Mutex<HashMap<Uuid, CancellationToken>>,
}

impl Inner {
    fn emit(&self, id: Uuid, name: &str, state: JobState) {
        let event = JobEvent { id, name: name.to_owned(), state };
        self.latest.lock().unwrap_or_else(|e| e.into_inner()).insert(id, event.clone());
        let _ = self.events.send(event); // no subscribers is fine
    }
}

#[derive(Clone)]
pub struct JobQueue {
    slots: Arc<Semaphore>,
    inner: Arc<Inner>,
}

impl JobQueue {
    /// `workers` caps concurrent jobs (each LibreOffice instance can take hundreds of MB).
    pub fn new(workers: usize) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(workers.max(1))),
            inner: Arc::new(Inner {
                events: broadcast::channel(256).0,
                latest: Mutex::default(),
                tokens: Mutex::default(),
            }),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<JobEvent> {
        self.inner.events.subscribe()
    }

    /// Latest state of every job, for clients that connect late.
    pub fn snapshot(&self) -> Vec<JobEvent> {
        self.inner.latest.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect()
    }

    pub fn cancel(&self, id: Uuid) -> bool {
        match self.inner.tokens.lock().unwrap_or_else(|e| e.into_inner()).get(&id) {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// Queues `job`; it starts when a worker slot is free. Must be called inside a Tokio runtime.
    pub fn submit<F, Fut>(&self, name: impl Into<String>, job: F) -> Uuid
    where
        F: FnOnce(JobCtx) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<String>> + Send + 'static,
    {
        let id = Uuid::new_v4();
        let name = name.into();
        let cancel = CancellationToken::new();
        self.inner.tokens.lock().unwrap_or_else(|e| e.into_inner()).insert(id, cancel.clone());
        self.inner.emit(id, &name, JobState::Queued);

        let (slots, inner) = (self.slots.clone(), self.inner.clone());
        tokio::spawn(async move {
            let ctx = JobCtx { id, name: name.clone(), cancel: cancel.clone(), queue: inner.clone() };
            let state = tokio::select! {
                _ = cancel.cancelled() => JobState::Cancelled,
                permit = slots.acquire_owned() => {
                    let _permit = permit.expect("semaphore never closed");
                    inner.emit(id, &name, JobState::Running { progress: 0.0 });
                    tokio::select! {
                        // Dropping the job future kills child processes (kill_on_drop).
                        _ = cancel.cancelled() => JobState::Cancelled,
                        result = job(ctx) => match result {
                            Ok(output) => JobState::Done { output },
                            Err(e) => JobState::Failed { error: format!("{e:#}") },
                        },
                    }
                }
            };
            inner.tokens.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            inner.emit(id, &name, state);
        });
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn last_state(rx: &mut broadcast::Receiver<JobEvent>, id: Uuid) -> JobState {
        loop {
            let e = rx.recv().await.unwrap();
            if e.id == id && !matches!(e.state, JobState::Queued | JobState::Running { .. }) {
                return e.state;
            }
        }
    }

    #[tokio::test]
    async fn runs_fails_and_cancels() {
        let q = JobQueue::new(1);
        let mut rx = q.subscribe();

        let ok = q.submit("ok", |ctx| async move {
            ctx.progress(0.5);
            Ok("out".into())
        });
        assert_eq!(last_state(&mut rx, ok).await, JobState::Done { output: "out".into() });

        let bad = q.submit("bad", |_| async { anyhow::bail!("boom") });
        assert_eq!(last_state(&mut rx, bad).await, JobState::Failed { error: "boom".into() });

        // A slow job holds the only slot; the queued one is cancelled before it starts.
        let slow = q.submit("slow", |_| async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(String::new())
        });
        let queued = q.submit("queued", |_| async { Ok(String::new()) });
        assert!(q.cancel(queued));
        assert_eq!(last_state(&mut rx, queued).await, JobState::Cancelled);
        assert!(q.cancel(slow));
        assert_eq!(last_state(&mut rx, slow).await, JobState::Cancelled);
        assert_eq!(q.snapshot().len(), 4);
    }
}
