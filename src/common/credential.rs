//! Credentials and optional authentication shared by CTP clients.

use std::fmt;

use nautilus_core::string::secret::SecretString;

/// Credentials shared by CTP MD and Trader sessions.
#[derive(Clone)]
pub struct CtpCredentials {
    pub broker_id: String,
    pub user_id: String,
    pub password: SecretString,
    pub authentication: Option<CtpAuthentication>,
}

impl fmt::Debug for CtpCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CtpCredentials").finish_non_exhaustive()
    }
}

/// Optional Trader authentication before login.
#[derive(Clone)]
pub struct CtpAuthentication {
    pub app_id: String,
    pub auth_code: SecretString,
}

impl fmt::Debug for CtpAuthentication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CtpAuthentication").finish_non_exhaustive()
    }
}
