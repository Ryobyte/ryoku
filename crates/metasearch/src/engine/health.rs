use crate::engine::EngineError;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Default, Clone)]
struct Entry {
    failures: u32,
    suspended_until: Option<Instant>,
    reason: String,
}

/// Remembers which engines are blocking us so that a search skips them at once,
/// instead of waiting for the same CAPTCHA or timeout on every query.
#[derive(Clone, Default)]
pub struct EngineHealth {
    entries: Arc<Mutex<HashMap<String, Entry>>>,
}

impl EngineHealth {
    /// Remaining pause and its reason, if the engine is currently suspended.
    pub fn suspension(&self, engine: &str) -> Option<(Duration, String)> {
        let map = self.entries.lock().ok()?;
        let entry = map.get(engine)?;
        let left = entry.suspended_until?.checked_duration_since(Instant::now())?;
        (!left.is_zero()).then(|| (left, entry.reason.clone()))
    }

    /// Whether the engine itself refuses us, rather than the network failing.
    pub fn is_blocked(&self, engine: &str) -> bool {
        self.suspension(engine)
            .is_some_and(|(_, why)| !matches!(why.as_str(), "timeout" | "connection error"))
    }

    pub fn record_success(&self, engine: &str) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(engine);
        }
    }

    pub fn record_failure(&self, engine: &str, err: &EngineError) {
        let Ok(mut map) = self.entries.lock() else {
            return;
        };
        let entry = map.entry(engine.to_string()).or_default();
        entry.failures += 1;
        let n = entry.failures;
        let pause = match err {
            EngineError::Captcha => Some(30 * 60),
            EngineError::RateLimited | EngineError::HttpStatus(403 | 429) => {
                Some((5 * 60 * 2u64.pow(n.min(5) - 1)).min(3_600))
            }
            EngineError::Standby(_) => None,
            // Ordinary network trouble: allow one miss, then pause for longer each time.
            _ => (n >= 2).then(|| (60 * 2u64.pow(n.min(6) - 2)).min(15 * 60)),
        };
        if let Some(secs) = pause {
            entry.suspended_until = Some(Instant::now() + Duration::from_secs(secs));
            entry.reason = err.short_reason().to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspends_blocked_engines_and_recovers() {
        let h = EngineHealth::default();
        h.record_failure("a", &EngineError::Captcha);
        assert_eq!(h.suspension("a").unwrap().1, "CAPTCHA");
        h.record_success("a");
        assert!(h.suspension("a").is_none());

        h.record_failure("b", &EngineError::Timeout);
        assert!(h.suspension("b").is_none());
        h.record_failure("b", &EngineError::Timeout);
        assert!(h.suspension("b").is_some());
        assert!(!h.is_blocked("b"));
        for _ in 0..40 {
            h.record_failure("c", &EngineError::RateLimited);
        }
        assert!(h.suspension("c").unwrap().0 <= Duration::from_secs(3_600));
    }
}
