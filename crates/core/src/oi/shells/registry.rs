use std::{collections::HashMap, sync::Arc};

use ipnet::Ipv6Net;
use jiff::Timestamp;
use parking_lot::Mutex;
use seedling_protocol::actor::Actor;
use seedling_protocol::names::{AppName, SessionId};

use crate::{defs::pod::Declarations, runtime::barrier::CancelToken, system::types::RawPty};

/// Tells a session to end. Cloned into whoever must notice a stop, whether
/// that is async code waiting for it or the script's blocking thread.
#[derive(Clone)]
pub(crate) struct StopSignal {
    cancel: Arc<CancelToken>,
    requested: Arc<tokio::sync::watch::Sender<bool>>,
}

impl StopSignal {
    pub(crate) fn new() -> Self {
        Self {
            cancel: Arc::new(CancelToken::new()),
            requested: Arc::new(tokio::sync::watch::channel(false).0),
        }
    }

    pub(crate) fn request(&self) {
        self.cancel.request();
        self.requested.send_replace(true);
    }

    pub(crate) fn is_requested(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Resolves once a stop has been requested, however long ago.
    pub(crate) async fn requested(&self) {
        let mut rx = self.requested.subscribe();
        let _ = rx.wait_for(|stopped| *stopped).await;
    }

    /// The same signal for code that blocks a thread rather than awaiting.
    pub(crate) fn cancel_token(&self) -> Arc<CancelToken> {
        Arc::clone(&self.cancel)
    }
}

pub struct ShellSession {
    pub session_id: SessionId,
    pub app: AppName,
    pub name: String,
    pub opened_at: Timestamp,
    pub actor: Option<Actor>,
    /// The podman container name (display_name) for this session, once its
    /// container exists.
    pub container_name: Option<String>,
    /// The terminal size to apply to the pty: the latest one asked for, which
    /// is applied when the pty comes into being if it has not yet.
    size: (u16, u16),
    /// `None` until the session's job has started.
    pty_master_fd: Option<RawPty>,
    /// The pod network the session's job is connected to, from just before
    /// its container starts until it is detached.
    pub pod_network: Option<Ipv6Net>,
    /// The display name of the session's job instance, which names the job
    /// where it reports checks, for as long as its pod network is recorded.
    pub job_name: Option<String>,
    /// What the session's job declares for the metadata endpoint, as the
    /// evaluation that attached it declared it. Nothing while no job is
    /// attached.
    pub declarations: Declarations,
    /// Whether this is a volume shell, which belongs to no app.
    pub volume: bool,
    pub(crate) stop: StopSignal,
}

/// Who a connection from a shell session's pod network belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCaller {
    /// The job of an app's shell session, with what the evaluation that
    /// attached it declared.
    Job {
        app: AppName,
        /// The display name of the job's instance, which names the job where
        /// it reports checks.
        job_name: String,
        declarations: Declarations,
    },
    /// A volume shell, which belongs to no app and declares nothing.
    Volume,
}

impl ShellSession {
    /// A session that is open but whose job has not started yet. It can be
    /// listed, resized and stopped from the moment it is registered.
    pub(crate) fn starting(
        session_id: SessionId,
        app: AppName,
        name: String,
        actor: Option<Actor>,
        size: (u16, u16),
        stop: StopSignal,
    ) -> Self {
        Self {
            session_id,
            app,
            name,
            opened_at: Timestamp::now(),
            actor,
            container_name: None,
            size,
            pty_master_fd: None,
            pod_network: None,
            job_name: None,
            declarations: Declarations::default(),
            volume: false,
            stop,
        }
    }

    /// The same session, as a volume shell.
    pub(crate) fn volume(mut self) -> Self {
        self.volume = true;
        self
    }
}

#[cfg(unix)]
fn set_pty_size(fd: RawPty, (rows, cols): (u16, u16)) {
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: the caller holds the registry lock for a session whose pty is
    // still open, so `fd` is valid.
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws) };
}

#[cfg(not(unix))]
fn set_pty_size(_fd: RawPty, _size: (u16, u16)) {
    todo!("resizing a terminal on a platform without Unix ptys")
}

// spec: SHL#listing-sessions
pub struct ShellRecord {
    pub session_id: SessionId,
    pub app: AppName,
    pub name: String,
    pub opened_at: Timestamp,
    pub actor: Option<Actor>,
}

pub struct ShellRegistry {
    sessions: Mutex<HashMap<SessionId, ShellSession>>,
}

impl ShellRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            sessions: Mutex::new(HashMap::new()),
        })
    }

    pub fn insert(&self, session: ShellSession) {
        self.sessions.lock().insert(session.session_id, session);
    }

    pub fn remove(&self, id: &SessionId) {
        self.sessions.lock().remove(id);
    }

    /// Whether the session is registered: starting, running, or ending.
    pub fn contains(&self, id: &SessionId) -> bool {
        self.sessions.lock().contains_key(id)
    }

    /// Records the pod network a starting session's job is about to start on,
    /// the display name of its instance and what it declares, before its
    /// container starts,
    /// so that the job's first request to the metadata endpoint finds them.
    /// Returns `false` if the session is no longer registered, because it was
    /// stopped while its job was starting.
    pub(crate) fn prepare(
        &self,
        id: &SessionId,
        pod_network: Ipv6Net,
        job_name: String,
        declarations: Declarations,
    ) -> bool {
        let mut sessions = self.sessions.lock();
        let Some(session) = sessions.get_mut(id) else {
            return false;
        };
        // spec: META#callers
        session.pod_network = Some(pod_network);
        // spec: APPS#reporters
        session.job_name = Some(job_name);
        // spec: META#governing-declaration
        session.declarations = declarations;
        true
    }

    /// Gives a starting session its job: records the container and the pty,
    /// and puts the terminal size asked for so far on the pty. Returns
    /// `false` if the session is no longer registered, because it was
    /// stopped while its job was starting; the caller then owns tearing the
    /// job down.
    pub(crate) fn attach(
        &self,
        id: &SessionId,
        container_name: String,
        pty_master_fd: RawPty,
    ) -> bool {
        let mut sessions = self.sessions.lock();
        let Some(session) = sessions.get_mut(id) else {
            return false;
        };
        set_pty_size(pty_master_fd, session.size);
        session.container_name = Some(container_name);
        session.pty_master_fd = Some(pty_master_fd);
        true
    }

    /// Takes a session's job away again once its attachment has ended, or
    /// its container failed to start, while the session itself goes on: its
    /// pty is closed and must not be resized.
    pub(crate) fn detach(&self, id: &SessionId) {
        if let Some(session) = self.sessions.lock().get_mut(id) {
            session.container_name = None;
            session.pty_master_fd = None;
            session.pod_network = None;
            session.job_name = None;
            session.declarations = Declarations::default();
        }
    }

    /// Who a connection from `network` belongs to, when it is the pod network
    /// of a live session's job.
    // spec: META#callers
    pub fn caller_on(&self, network: &Ipv6Net) -> Option<SessionCaller> {
        let sessions = self.sessions.lock();
        let session = sessions
            .values()
            .find(|s| s.pod_network.as_ref() == Some(network))?;
        Some(if session.volume {
            SessionCaller::Volume
        } else {
            SessionCaller::Job {
                app: session.app.clone(),
                job_name: session.job_name.clone()?,
                declarations: session.declarations.clone(),
            }
        })
    }

    /// The live jobs of `app`'s sessions, each by the name it reports checks
    /// under, with what it declares.
    // spec: META#governing-declaration
    pub fn job_declarations(&self, app: &str) -> Vec<(String, Declarations)> {
        self.sessions
            .lock()
            .values()
            .filter(|s| !s.volume && s.app == app)
            .filter_map(|s| Some((s.job_name.clone()?, s.declarations.clone())))
            .collect()
    }

    // spec: SHL#resizing-a-terminal
    pub fn resize(&self, id: &SessionId, rows: u16, cols: u16) -> bool {
        let mut sessions = self.sessions.lock();
        let Some(session) = sessions.get_mut(id) else {
            return false;
        };
        session.size = (rows, cols);
        if let Some(fd) = session.pty_master_fd {
            set_pty_size(fd, session.size);
        }
        true
    }

    // spec: SHL#stopping-a-session
    pub fn stop(&self, id: &SessionId) -> bool {
        let mut sessions = self.sessions.lock();
        let Some(session) = sessions.remove(id) else {
            return false;
        };
        session.stop.request();
        true
    }

    // spec: SHL#session-end
    /// Stops every session of `app`, as [`stop`](Self::stop) does each one.
    pub fn stop_app(&self, app: &str) -> usize {
        let mut sessions = self.sessions.lock();
        let ids: Vec<SessionId> = sessions
            .values()
            .filter(|s| s.app == app)
            .map(|s| s.session_id)
            .collect();
        for id in &ids {
            if let Some(session) = sessions.remove(id) {
                session.stop.request();
            }
        }
        ids.len()
    }

    // spec: SHL#listing-sessions
    pub fn list(&self, app: Option<&str>) -> Vec<ShellRecord> {
        self.sessions
            .lock()
            .values()
            .filter(|s| app.is_none_or(|a| s.app == a))
            .map(|s| ShellRecord {
                session_id: s.session_id,
                app: s.app.clone(),
                name: s.name.clone(),
                opened_at: s.opened_at,
                actor: s.actor.clone(),
            })
            .collect()
    }

    /// Returns the set of container names for all currently active shell sessions.
    /// Used by the reconciler to identify stray shell containers after a restart.
    pub fn active_container_names(&self) -> std::collections::HashSet<String> {
        self.sessions
            .lock()
            .values()
            .filter_map(|s| s.container_name.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::defs::pod::CanopyOidc;

    use super::*;

    fn starting(registry: &ShellRegistry, size: (u16, u16)) -> (SessionId, StopSignal) {
        let id = SessionId::generate();
        let stop = StopSignal::new();
        registry.insert(ShellSession::starting(
            id,
            AppName::new_unchecked("app"),
            "shell".to_owned(),
            None,
            size,
            stop.clone(),
        ));
        (id, stop)
    }

    /// A pty whose master and slave are both ours, so its size can be read back.
    #[cfg(unix)]
    fn pty() -> (i32, i32) {
        let (mut master, mut slave) = (0, 0);
        // SAFETY: both out-pointers are valid, the rest may be null.
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, 0, "openpty");
        (master, slave)
    }

    #[cfg(unix)]
    fn size_of(fd: i32) -> (u16, u16) {
        let mut ws = libc::winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: `ws` is a valid winsize to write into.
        unsafe { libc::ioctl(fd, libc::TIOCGWINSZ as _, &mut ws) };
        (ws.ws_row, ws.ws_col)
    }

    // spec: SHL#session-end
    #[test]
    fn stopping_an_app_stops_only_its_sessions() {
        let registry = ShellRegistry::new();
        let (_, mine) = starting(&registry, (24, 80));
        let other = StopSignal::new();
        registry.insert(ShellSession::starting(
            SessionId::generate(),
            AppName::new_unchecked("elsewhere"),
            "shell".to_owned(),
            None,
            (24, 80),
            other.clone(),
        ));

        assert_eq!(registry.stop_app("app"), 1);
        assert!(mine.is_requested());
        assert!(!other.is_requested());
        assert_eq!(registry.list(None).len(), 1);
    }

    // spec: SHL#session-startup
    #[test]
    fn starting_session_is_listed_before_it_has_a_container() {
        let registry = ShellRegistry::new();
        let (id, _) = starting(&registry, (24, 80));

        let listed = registry.list(None);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].session_id, id);
        assert!(registry.active_container_names().is_empty());
    }

    // spec: SHL#session-startup
    // spec: SHL#resizing-a-terminal
    #[cfg(unix)]
    #[test]
    fn resize_while_starting_is_applied_when_the_terminal_exists() {
        let registry = ShellRegistry::new();
        let (id, _) = starting(&registry, (24, 80));

        assert!(registry.resize(&id, 50, 132));
        assert!(registry.resize(&id, 40, 120));

        let (master, slave) = pty();
        assert!(registry.attach(&id, "container".to_owned(), master));
        assert_eq!(size_of(slave), (40, 120), "the latest size wins");
        assert_eq!(
            registry.active_container_names(),
            ["container".to_owned()].into()
        );

        assert!(registry.resize(&id, 10, 20));
        assert_eq!(size_of(slave), (10, 20), "later resizes reach the terminal");

        // SAFETY: both fds were opened above and are not used again.
        unsafe {
            libc::close(master);
            libc::close(slave);
        }
    }

    // spec: SHL#session-startup
    #[cfg(unix)]
    #[test]
    fn initial_size_applies_when_nothing_resizes_it() {
        let registry = ShellRegistry::new();
        let (id, _) = starting(&registry, (30, 100));

        let (master, slave) = pty();
        assert!(registry.attach(&id, "container".to_owned(), master));
        assert_eq!(size_of(slave), (30, 100));

        // SAFETY: both fds were opened above and are not used again.
        unsafe {
            libc::close(master);
            libc::close(slave);
        }
    }

    // spec: SHL#session-startup
    // spec: SHL#stopping-a-session
    #[tokio::test]
    async fn stop_while_starting_signals_and_refuses_the_late_attach() {
        let registry = ShellRegistry::new();
        let (id, stop) = starting(&registry, (24, 80));
        assert!(!stop.is_requested());

        assert!(registry.stop(&id));
        assert!(stop.is_requested());
        tokio::time::timeout(std::time::Duration::from_secs(1), stop.requested())
            .await
            .expect("a stop requested earlier is still seen");
        assert!(registry.list(None).is_empty());

        assert!(
            !registry.attach(&id, "container".to_owned(), -1),
            "a stopped session has nothing to attach to"
        );
        assert!(!registry.stop(&id));
        assert!(!registry.resize(&id, 1, 1));
    }

    // spec: META#governing-declaration
    // spec: META#callers
    #[test]
    fn a_prepared_job_is_found_on_its_network_until_it_is_detached() {
        let registry = ShellRegistry::new();
        let (id, _) = starting(&registry, (24, 80));
        let network: Ipv6Net = "fd5e:1:2:301::/64".parse().unwrap();
        assert_eq!(registry.caller_on(&network), None);

        let declarations = Declarations {
            canopy_oidc: Some(CanopyOidc::Any),
            reports_checks: true,
        };
        assert!(registry.prepare(
            &id,
            network,
            "app-shell-5e55".to_owned(),
            declarations.clone()
        ));
        let job = SessionCaller::Job {
            app: AppName::new_unchecked("app"),
            job_name: "app-shell-5e55".to_owned(),
            declarations: declarations.clone(),
        };
        assert_eq!(registry.caller_on(&network), Some(job.clone()));
        assert_eq!(
            registry.caller_on(&"fd5e:1:2:302::/64".parse().unwrap()),
            None
        );

        assert!(registry.attach(&id, "container".to_owned(), -1));
        assert_eq!(
            registry.caller_on(&network),
            Some(job),
            "the declaration is held while the job runs"
        );

        assert_eq!(
            registry.job_declarations("app"),
            [("app-shell-5e55".to_owned(), declarations)],
            "the live job is listed by its instance's display name"
        );

        registry.detach(&id);
        assert_eq!(registry.caller_on(&network), None);
        assert!(
            registry.job_declarations("app").is_empty(),
            "a session whose job is detached has no live job"
        );
    }

    // spec: META#callers
    #[test]
    fn a_volume_shell_is_found_as_belonging_to_no_app() {
        let registry = ShellRegistry::new();
        let id = SessionId::generate();
        registry.insert(
            ShellSession::starting(
                id,
                AppName::new_unchecked("_volumes"),
                "volumes".to_owned(),
                None,
                (24, 80),
                StopSignal::new(),
            )
            .volume(),
        );
        let network: Ipv6Net = "fd5e:1:2:301::/64".parse().unwrap();
        assert!(registry.prepare(&id, network, "tools".to_owned(), Declarations::default()));
        assert_eq!(registry.caller_on(&network), Some(SessionCaller::Volume));
    }

    // spec: SHL#session-startup
    #[test]
    fn a_stopped_session_cannot_be_prepared() {
        let registry = ShellRegistry::new();
        let (id, _) = starting(&registry, (24, 80));
        assert!(registry.stop(&id));
        let network: Ipv6Net = "fd5e:1:2:301::/64".parse().unwrap();
        assert!(!registry.prepare(
            &id,
            network,
            "app-shell-5e55".to_owned(),
            Declarations::default()
        ));
        assert_eq!(registry.caller_on(&network), None);
    }

    // spec: SHL#session-end
    #[cfg(unix)]
    #[test]
    fn a_detached_session_stays_registered_without_a_terminal_to_resize() {
        let registry = ShellRegistry::new();
        let (id, _) = starting(&registry, (24, 80));

        let (master, slave) = pty();
        assert!(registry.attach(&id, "container".to_owned(), master));
        registry.detach(&id);

        // SAFETY: both fds were opened above and are not used again.
        unsafe {
            libc::close(master);
            libc::close(slave);
        }

        assert!(
            registry.resize(&id, 10, 20),
            "the session is still registered, and the closed pty is left alone"
        );
        assert_eq!(registry.list(None).len(), 1);
        assert!(registry.active_container_names().is_empty());
    }
}
