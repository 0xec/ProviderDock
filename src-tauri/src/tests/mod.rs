//! Black-box tests, split by domain. Shared fixtures (temp HOME guard,
//! PlanCtx builder) live here; domain tests live in sibling modules.

pub(crate) mod agents;
pub(crate) mod gateway;
pub(crate) mod ops;
pub(crate) mod paths;
pub(crate) mod protocol;
pub(crate) mod providers;
pub(crate) mod regression;

use crate::model::{AgentConfigPlan, SubscriptionAccount};

// ---------- Shared fixtures ----------

pub(crate) struct TempHomeGuard {
    prev: Option<std::ffi::OsString>,
    var: &'static str,
    _lock: std::sync::MutexGuard<'static, ()>,
}

static TEST_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl TempHomeGuard {
    pub(crate) fn set(path: &std::path::Path) -> Self {
        let lock = TEST_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(unix)]
        let key = "HOME";
        #[cfg(windows)]
        let key = "USERPROFILE";
        let prev = std::env::var_os(key);
        std::env::set_var(key, path);
        Self {
            prev,
            var: key,
            _lock: lock,
        }
    }
}

impl Drop for TempHomeGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var(self.var, v),
            None => std::env::remove_var(self.var),
        }
    }
}

pub(crate) trait PlanCtxHelper {
    fn pipe_ctx<'a>(&'a self, subs: &'a [SubscriptionAccount]) -> crate::agents::PlanCtx<'a>;
}

impl PlanCtxHelper for AgentConfigPlan {
    fn pipe_ctx<'a>(&'a self, subs: &'a [SubscriptionAccount]) -> crate::agents::PlanCtx<'a> {
        crate::agents::PlanCtx {
            plan: self,
            subscriptions: subs,
        }
    }
}
