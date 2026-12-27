//! Proxy persistence and connectivity checks.

use super::{
    Dialog, Visit,
    nm::{Failure, PROXY_FAILED, PROXY_INVALID},
    push,
    state::Nm,
};
use crate::ui::AppWindow;
use std::time::Duration;

impl Nm {
    /// Recheck the proxy after the primary connection changes.
    pub(super) fn recheck_proxy(&self, primary: String) {
        let (ui, uri) = (self.ui.clone(), self.check_uri());
        self.push(move |net| {
            if net.get_proxy_checked_on().as_str() == primary {
                return;
            }
            let Some(proxy) =
                libtaidan::proxy::Proxy::new(&net.get_proxy_url(), &net.get_proxy_bypass())
            else {
                return;
            };
            std::thread::spawn(move || ProxyCheck { proxy, uri, primary }.run(&ui));
        });
    }
}

/// Proxy input and persistence policy supplied by the network dialog.
pub(super) struct ProxySettings {
    pub url: String,
    pub bypass: String,
    pub persist: bool,
}

impl ProxySettings {
    /// Validate and check proxy input before updating the current dialog.
    pub(super) fn apply(self, nm: &Nm, visit: Visit) {
        let Self { url, bypass, persist } = self;
        let (uri, primary, ui) = (nm.check_uri(), nm.primary(), nm.ui.clone());
        std::thread::spawn(move || {
            let res = if url.is_empty() {
                Ok(None)
            } else {
                libtaidan::proxy::Proxy::new(&url, &bypass)
                    .ok_or(PROXY_INVALID)
                    .and_then(|proxy| check_proxy(&proxy, &uri).map(|()| Some(proxy)))
            };
            push(&ui, move |net| {
                let Some(proxy) = Dialog::Proxy.report(net, visit, res) else { return };
                let public = proxy.as_ref().map(libtaidan::proxy::Proxy::public_url);
                net.set_proxy_public(public.unwrap_or_default().into());
                let (url, bypass) = proxy.map_or_else(
                    || (String::new(), DEFAULT_BYPASS.to_owned()),
                    |p| (p.url, p.no_proxy.replace(',', ", ")),
                );
                net.set_proxy_checked_on(if url.is_empty() { "" } else { primary.as_str() }.into());
                net.set_proxy_url(url.into());
                net.set_proxy_persist(persist);
                net.set_proxy_bypass(bypass.into());
            });
        });
    }
}

/// Test the connectivity URI through a validated proxy.
pub(super) fn check_proxy(proxy: &libtaidan::proxy::Proxy, uri: &str) -> Result<(), Failure> {
    let client = proxy.client().map_err(|_| PROXY_INVALID)?;
    let res = crate::RT.block_on(async {
        client.get(uri).timeout(Duration::from_secs(15)).send().await?.error_for_status()
    });
    res.map(|_| ()).map_err(|e| {
        tracing::warn!(?e, uri, "cannot reach the internet through the proxy");
        PROXY_FAILED
    })
}

/// A connectivity check tied to a specific proxy and primary connection.
struct ProxyCheck {
    proxy: libtaidan::proxy::Proxy,
    uri: String,
    primary: String,
}

impl ProxyCheck {
    /// Mark a successful check only if the UI still uses the same proxy.
    fn run(self, ui: &slint::Weak<AppWindow>) {
        let Self { proxy, uri, primary } = self;
        if check_proxy(&proxy, &uri).is_ok() {
            push(ui, move |net| {
                if net.get_proxy_url().as_str() == proxy.url {
                    net.set_proxy_checked_on(primary.into());
                }
            });
        }
    }
}

pub(super) const DEFAULT_BYPASS: &str = "localhost, 127.0.0.1, ::1";
