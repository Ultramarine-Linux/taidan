//! Replacement of saved profiles with explicit commit and rollback.

use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use super::{
    nm::{self, FAILED, Failure},
    state::Nm,
};

/// Device and previous profiles retained until a replacement connects successfully.
pub(super) struct ConnectionPlan {
    pub device: OwnedObjectPath,
    pub previous: Vec<OwnedObjectPath>,
    pub was_active: Option<OwnedObjectPath>,
}

/// A newly created profile whose activation has not yet been committed.
struct ConnectionAttempt<W> {
    plan: ConnectionPlan,
    profile: OwnedObjectPath,
    active: OwnedObjectPath,
    watch: W,
}

/// Narrow backend boundary for testing replacement without a live network service.
trait ConnectionBackend {
    type Watch;

    fn watch(&mut self, device: &ObjectPath<'_>) -> Self::Watch;
    fn add(
        &mut self,
        device: &ObjectPath<'_>,
        settings: nm::ConnSettings<'_>,
    ) -> Result<(OwnedObjectPath, OwnedObjectPath), Failure>;
    fn wait(
        &mut self,
        active: &ObjectPath<'_>,
        device: &ObjectPath<'_>,
        watch: Self::Watch,
    ) -> Result<(), Failure>;
    fn delete(&mut self, profile: &ObjectPath<'_>);
    fn restore(&mut self, profile: &ObjectPath<'_>, device: &ObjectPath<'_>);
}

impl ConnectionPlan {
    /// Add a replacement and commit it only after activation succeeds.
    pub fn connect(self, nm: &mut Nm, settings: nm::ConnSettings<'_>) -> Result<(), Failure> {
        self.execute(nm, settings)
    }

    /// Subscribe before activation so short-lived device failures are not missed.
    fn execute<B: ConnectionBackend>(
        self,
        backend: &mut B,
        settings: nm::ConnSettings<'_>,
    ) -> Result<(), Failure> {
        let watch = backend.watch(&self.device);
        let (profile, active) = backend.add(&self.device, settings)?;
        ConnectionAttempt { plan: self, profile, active, watch }.finish(backend)
    }

    /// Delete previous profiles after the new connection is working.
    fn commit<B: ConnectionBackend>(self, backend: &mut B) {
        for profile in self.previous {
            backend.delete(&profile);
        }
    }

    /// Remove the failed replacement and best-effort restore the previously active profile.
    fn rollback<B: ConnectionBackend>(self, backend: &mut B, replacement: &ObjectPath<'_>) {
        backend.delete(replacement);
        if let Some(profile) = self.was_active {
            backend.restore(&profile, &self.device);
        }
    }
}

impl<W> ConnectionAttempt<W> {
    /// Consume the attempt, preserving the activation error after rollback.
    fn finish<B: ConnectionBackend<Watch = W>>(self, backend: &mut B) -> Result<(), Failure> {
        let Self { plan, profile, active, watch } = self;
        match backend.wait(&active, &plan.device, watch) {
            Ok(()) => {
                plan.commit(backend);
                Ok(())
            }
            Err(failure) => {
                plan.rollback(backend, &profile);
                Err(failure)
            }
        }
    }
}

impl ConnectionBackend for Nm {
    type Watch = Option<zbus::proxy::SignalStream<'static>>;

    fn watch(&mut self, device: &ObjectPath<'_>) -> Self::Watch {
        Self::watch(self, device)
    }

    fn add(
        &mut self,
        device: &ObjectPath<'_>,
        settings: nm::ConnSettings<'_>,
    ) -> Result<(OwnedObjectPath, OwnedObjectPath), Failure> {
        let root = ObjectPath::from_static_str_unchecked("/");
        self.manager.add_and_activate_connection(settings, device, &root).map_err(|e| {
            tracing::error!(?e, "cannot add connection");
            FAILED
        })
    }

    fn wait(
        &mut self,
        active: &ObjectPath<'_>,
        device: &ObjectPath<'_>,
        watch: Self::Watch,
    ) -> Result<(), Failure> {
        Self::wait(self, active, device, watch)
    }

    fn delete(&mut self, profile: &ObjectPath<'_>) {
        Self::delete(self, profile);
    }

    fn restore(&mut self, profile: &ObjectPath<'_>, device: &ObjectPath<'_>) {
        let root = ObjectPath::from_static_str_unchecked("/");
        if let Err(e) = self.manager.activate_connection(profile, device, &root) {
            tracing::warn!(?e, "cannot reactivate the previous connection");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::nm::{FAILED_SECRETS, FAILED_TIMEOUT};
    use super::*;

    struct Backend {
        added: Result<(), Failure>,
        activated: Result<(), Failure>,
        events: Vec<String>,
    }

    impl ConnectionBackend for Backend {
        type Watch = ();

        fn watch(&mut self, device: &ObjectPath<'_>) {
            self.events.push(format!("watch {device}"));
        }

        fn add(
            &mut self,
            device: &ObjectPath<'_>,
            _: nm::ConnSettings<'_>,
        ) -> Result<(OwnedObjectPath, OwnedObjectPath), Failure> {
            self.events.push(format!("add {device}"));
            self.added?;
            Ok((path("/new"), path("/active")))
        }

        fn wait(
            &mut self,
            active: &ObjectPath<'_>,
            device: &ObjectPath<'_>,
            (): (),
        ) -> Result<(), Failure> {
            self.events.push(format!("wait {active} {device}"));
            self.activated
        }

        fn delete(&mut self, profile: &ObjectPath<'_>) {
            self.events.push(format!("delete {profile}"));
        }

        fn restore(&mut self, profile: &ObjectPath<'_>, device: &ObjectPath<'_>) {
            self.events.push(format!("restore {profile} {device}"));
        }
    }

    fn path(value: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(value.to_owned()).unwrap()
    }

    fn plan(was_active: bool) -> ConnectionPlan {
        ConnectionPlan {
            device: path("/device"),
            previous: vec![path("/old"), path("/other")],
            was_active: was_active.then(|| path("/old")),
        }
    }

    #[test]
    fn successful_activation_commits_previous_profile_removal() {
        let mut backend = Backend { added: Ok(()), activated: Ok(()), events: vec![] };
        assert_eq!(plan(true).execute(&mut backend, HashMap::default()), Ok(()));
        assert_eq!(
            backend.events,
            [
                "watch /device",
                "add /device",
                "wait /active /device",
                "delete /old",
                "delete /other",
            ]
        );
    }

    #[test]
    fn activation_failures_roll_back_without_deleting_previous_profiles() {
        for failure in [FAILED, FAILED_SECRETS, FAILED_TIMEOUT] {
            let mut backend = Backend { added: Ok(()), activated: Err(failure), events: vec![] };
            assert_eq!(plan(true).execute(&mut backend, HashMap::default()), Err(failure));
            assert_eq!(
                backend.events,
                [
                    "watch /device",
                    "add /device",
                    "wait /active /device",
                    "delete /new",
                    "restore /old /device",
                ]
            );
        }
    }

    #[test]
    fn failed_addition_leaves_saved_profiles_untouched() {
        let mut backend = Backend { added: Err(FAILED), activated: Ok(()), events: vec![] };
        assert_eq!(plan(true).execute(&mut backend, HashMap::default()), Err(FAILED));
        assert_eq!(backend.events, ["watch /device", "add /device"]);
    }

    #[test]
    fn rollback_without_a_previous_active_profile_only_removes_the_new_profile() {
        let mut backend = Backend { added: Ok(()), activated: Err(FAILED), events: vec![] };
        assert_eq!(plan(false).execute(&mut backend, HashMap::default()), Err(FAILED));
        assert_eq!(
            backend.events,
            ["watch /device", "add /device", "wait /active /device", "delete /new",]
        );
    }
}
