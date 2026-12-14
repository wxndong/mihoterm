use thiserror::Error;

// The private launcher channel transmits only these structured errors. Keep
// raw core output, profile contents and credentials out of this type.
#[derive(Debug, Error, serde::Serialize, serde::Deserialize)]
pub enum RuntimeError {
    #[error("the active session or profile changed. Review the pairing again")]
    PeerChanged,

    #[error("invalid network scope. Select supported TCP nodes without a chained dialer")]
    PeerSettings,

    #[error(
        "specify an exact process name, host and deadline of at least two monitoring intervals (6s)"
    )]
    PeerGuard,

    #[error("idle guard requires the active paired profile and a compatible running transport")]
    PeerGuardUnavailable,

    #[error("use an owner-only state directory with a short SSH-safe path (up to 85 bytes)")]
    PeerDirectory,

    #[error("the managed profile conflicts with the reserved peer transport")]
    PeerConflict,

    #[error("server-side TUN and peer transport cannot share a managed session")]
    PeerTun,

    #[error(
        "desktop transport unavailable. Enroll a stopped profile with mihoterm network peer --profile <id>"
    )]
    PeerUnavailable,

    #[error(
        "TUN requires /dev/net/tun and administrator-provisioned CAP_NET_ADMIN and CAP_NET_RAW on the Mihomo core; no settings were changed"
    )]
    TunPermission,

    #[error("TUN settings must capture only the current user's UID")]
    TunScope,

    #[error("failed to obtain cryptographically secure random data")]
    Random,

    #[error("failed to reserve isolated loopback ports")]
    PortReservation,

    #[error("required local DNS listener {address} cannot be reserved")]
    DnsListenerReservation { address: std::net::SocketAddr },

    #[error("the Mihomo executable could not be found")]
    ExecutableNotFound,

    #[error("the Mihomo path is not an executable regular file")]
    ExecutableNotExecutable,

    #[error("failed to initialize the private runtime directory")]
    RuntimeInitialization,

    #[error("failed to seed bundled Mihomo data files")]
    BundledData,

    #[error("failed to read the managed profile")]
    ProfileRead,

    #[error("the managed profile exceeds 16 MiB")]
    ProfileTooLarge,

    #[error("the managed profile is not valid Mihomo YAML")]
    InvalidProfile,

    #[error("DNS main or bootstrap resolver references its own listener, causing a DNS cycle")]
    DnsListenerCycle,

    #[error(
        "node or direct DNS requires an independent provider upstream for the local DNS listener"
    )]
    DnsListenerUpstreams,

    #[error("the local DNS listener or its self-reference options cannot be safely preserved")]
    DnsListenerPolicy,

    #[error("failed to serialize the isolated runtime configuration")]
    ConfigurationSerialization,

    #[error("failed to write the private runtime configuration")]
    ConfigurationWrite,

    #[error("failed to launch Mihomo configuration validation")]
    ValidationLaunch,

    #[error("Mihomo configuration validation timed out")]
    ValidationTimeout,

    #[error("Mihomo rejected the isolated configuration (exit code {code:?})")]
    ValidationFailed { code: Option<i32> },

    #[error("failed to launch the isolated Mihomo child")]
    Launch,

    #[error("the managed child wrapper could not initialize")]
    ChildInitialization,

    #[error("the MihoTerm parent exited before the managed child initialized")]
    ParentExited,

    #[error("failed to replace the managed child with Mihomo")]
    ChildExec,

    #[error("failed to inspect the isolated Mihomo child")]
    ProcessStatus,

    #[error("failed to stop the isolated Mihomo child")]
    Stop,

    #[error("the isolated Mihomo controller did not become ready")]
    ControllerUnavailable,

    #[error("failed to initialize the isolated Mihomo API client")]
    ApiInitialization,

    #[error("failed to read or write durable managed-session state")]
    PersistentState,

    #[error("isolated Mihomo exited unexpectedly (exit code {code:?})")]
    UnexpectedExit { code: Option<i32> },

    #[error("failed to clean the private runtime directory")]
    RuntimeCleanup,

    #[error("failed to lock the managed proxy session")]
    SessionLock,

    #[error("the managed proxy session is busy")]
    SessionBusy,

    #[error("failed to read the managed proxy session")]
    SessionRead,

    #[error("the managed proxy session descriptor is invalid")]
    InvalidSession,

    #[error("failed to write the managed proxy session")]
    SessionWrite,

    #[error("a managed proxy supervisor is already running")]
    SessionAlreadyRunning,

    #[error("a different managed profile is already running; stop it before switching profiles")]
    SessionProfileConflict,

    #[error("no managed proxy session is running")]
    SessionNotRunning,

    #[error("failed to stop the managed proxy session")]
    SessionStop,

    #[error("failed to install managed proxy supervisor signal handlers")]
    SupervisorSignal,

    #[error("Mihomo exceeded the supervised restart limit (last exit code {code:?})")]
    SupervisorRestartLimit { code: Option<i32> },

    #[error("the managed proxy rejected the selected profile")]
    SessionReload,

    #[error("failed to roll back the managed profile switch")]
    SessionSwitchRollback,
}
