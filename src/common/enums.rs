//! Exchange identifiers used by the CTP futures API.

use std::{fmt, str::FromStr};

use nautilus_model::identifiers::Venue;

/// Exchanges connected through the domestic CTP futures API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CtpExchange {
    Shfe,
    Ine,
    Dce,
    Czce,
    Cffex,
    Gfex,
}

impl CtpExchange {
    /// Returns the exchange code used in CTP requests and Nautilus venues.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shfe => "SHFE",
            Self::Ine => "INE",
            Self::Dce => "DCE",
            Self::Czce => "CZCE",
            Self::Cffex => "CFFEX",
            Self::Gfex => "GFEX",
        }
    }
}

impl fmt::Display for CtpExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A venue code outside the scope of the domestic CTP futures API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCtpExchange(String);

impl fmt::Display for UnknownCtpExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Unknown CTP futures exchange {:?}", self.0)
    }
}

impl std::error::Error for UnknownCtpExchange {}

impl FromStr for CtpExchange {
    type Err = UnknownCtpExchange;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "SHFE" => Ok(Self::Shfe),
            "INE" => Ok(Self::Ine),
            "DCE" => Ok(Self::Dce),
            "CZCE" => Ok(Self::Czce),
            "CFFEX" => Ok(Self::Cffex),
            "GFEX" => Ok(Self::Gfex),
            _ => Err(UnknownCtpExchange(value.to_owned())),
        }
    }
}

impl From<CtpExchange> for Venue {
    fn from(exchange: CtpExchange) -> Self {
        Self::from(exchange.as_str())
    }
}

impl TryFrom<Venue> for CtpExchange {
    type Error = UnknownCtpExchange;

    fn try_from(venue: Venue) -> Result<Self, Self::Error> {
        venue.as_str().parse()
    }
}
