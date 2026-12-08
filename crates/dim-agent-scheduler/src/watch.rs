use crate::runs::Delivery;
use dim_agent_capabilities::methods::{Caller, Progress};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct Watchers(Mutex<HashMap<String, Arc<Watch>>>);

struct Watch {
    progress: Progress,
    seq: Mutex<u64>,
    replaced: CancellationToken,
}

impl Watch {
    fn send(&self, mut item: Value) {
        let Some(fields) = item.as_object_mut() else {
            return;
        };
        let mut seq = self.seq.lock().unwrap();
        fields.insert("seq".into(), json!(*seq));
        *seq += 1;
        self.progress.send(item);
    }
}

impl Watchers {
    pub(crate) async fn watch(
        &self,
        caller: Caller,
        progress: Progress,
        cancel: &CancellationToken,
    ) {
        let connection = caller.id().to_owned();
        let watch = Arc::new(Watch {
            progress,
            seq: Mutex::new(0),
            replaced: CancellationToken::new(),
        });
        let earlier = {
            let mut watchers = self.0.lock().unwrap();
            let earlier = watchers.insert(connection.clone(), watch.clone());
            watch.send(json!({"kind": "watching"}));
            earlier
        };
        if let Some(earlier) = earlier {
            earlier.replaced.cancel();
        }
        tokio::select! {
            _ = cancel.cancelled() => {}
            _ = caller.closed() => {}
            _ = watch.replaced.cancelled() => {}
        }
        let mut watchers = self.0.lock().unwrap();
        if watchers
            .get(&connection)
            .is_some_and(|current| Arc::ptr_eq(current, &watch))
        {
            watchers.remove(&connection);
        }
    }

    pub(crate) fn jobs(&self) {
        self.send(json!({"kind": "jobs"}));
    }

    pub(crate) fn run(&self, run: &Delivery) {
        self.send(json!({
            "kind": "run",
            "jobId": run.job_id,
            "runId": run.run_id,
            "state": run.state.name(),
            "terminal": run.state.is_terminal(),
        }));
    }

    fn send(&self, item: Value) {
        let watchers: Vec<Arc<Watch>> = self.0.lock().unwrap().values().cloned().collect();
        for watch in watchers {
            watch.send(item.clone());
        }
    }
}
