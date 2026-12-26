//! Persistence and cleanup of root-owned proxy configuration.

use super::{Ctx, Operate, exited_0};

/// Persist the proxy supplied with this request.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProxyPersist;

impl Operate for ProxyPersist {
    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.request_proxy()?.persist_as_root().map(|()| 0)
    }
}

/// Write per-repository overrides for the request's proxy.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProxyRepoOverrides;

impl Operate for ProxyRepoOverrides {
    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        exited_0(
            ctx.request_proxy()?.write_repo_overrides_as_root(),
            "cannot write the dnf proxy overrides",
        )
    }
}

/// Remove saved proxy configuration.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProxyClear;

impl Operate for ProxyClear {
    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        exited_0(crate::proxy::clear_as_root(), "cannot remove the saved proxy")
    }
}

impl Ctx {
    /// Require a proxy in the current request.
    fn request_proxy(&self) -> Result<&crate::proxy::Proxy, String> {
        self.proxy.as_ref().ok_or_else(|| "the request has no proxy".to_owned())
    }
}
