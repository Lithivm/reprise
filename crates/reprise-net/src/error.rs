use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<reprise_crypto::Error> for Error {
    fn from(value: reprise_crypto::Error) -> Self {
        Self(value.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

const SERVICE_ERROR_HINTS: [(&str, &str, &str); 8] = [
    (
        "-22947",
        "Two-factor authentication (2FA) code required",
        "Check your trusted device for the 6-digit code and supply it via --two-factor file:<path> or interactive prompt; if an enrolled device triggered 2FA unexpectedly, verify that the store profile uses a full 111-byte guid.",
    ),
    (
        "-29004",
        "Invalid device state",
        "Run `reprise device verify` to inspect the store profile under --store-state, and reprovision or import a valid profile if needed.",
    ),
    (
        "3058",
        "Authorized device slot limit reached",
        "Remove an unused device via `reprise device slots` / `reprise device unbind` to free a slot, or retry with an already-enrolled store profile.",
    ),
    (
        "AMD-Action:subPlaybackDispatch:SM",
        "AMD device/OTP verification rejected on subPlaybackDispatch",
        "Check system clock synchronization (or stale CDN clock skew), run `reprise device verify` to inspect the store profile, or re-run `reprise login`.",
    ),
    (
        "5113",
        "FairPlay subscription keybag/sbsync refresh refused",
        "Verify that the store profile User-Agent carries (dt:66) matching sbsync/device state and that the account has an active subscription, then re-run `reprise login` to refresh the session.",
    ),
    (
        "3077",
        "Playback asset unavailable for this account or storefront",
        "Verify storefront availability for this track, or retry with `--source enhanced-hls`.",
    ),
    (
        "3046",
        "Item playback not permitted in the current storefront or region",
        "Verify that your account storefront matches the track region.",
    ),
    (
        "3006",
        "Account authorization refused for playback",
        "Re-run `reprise login` to refresh account credentials and verify subscription eligibility.",
    ),
];

/// Return a user-facing diagnosis and recovery guidance for known service error codes.
pub fn service_error_hint(codes: &[&str]) -> String {
    for raw in codes {
        let key = raw.trim();
        if let Some((_, summary, guidance)) = SERVICE_ERROR_HINTS.iter().find(|(c, _, _)| *c == key) {
            return format!("[{key}] {summary}. Next: {guidance}");
        }
    }
    String::new()
}
