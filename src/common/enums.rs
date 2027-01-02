//! Exchange identifiers used by the CTP futures API.

use std::{fmt, str::FromStr};

use anyhow::{Result, ensure};
use nautilus_model::identifiers::{InstrumentId, Symbol, Venue};
use serde::{Deserialize, Serialize};

/// Exchanges connected through the domestic CTP futures API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CtpExchange {
    Shfe,
    Ine,
    Dce,
    Czce,
    Cffex,
    Gfex,
}

impl CtpExchange {
    /// Returns the native exchange code used in CTP requests.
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

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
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

// Legacy physical-market label conversion retained for source compatibility.
// Not the adapter venue: use ctp_venue() for routing and future_id()/mic()
// for contract identity. The legacy conversion must not authorize a route.
impl From<CtpExchange> for Venue {
    fn from(exchange: CtpExchange) -> Self {
        Self::from(exchange.as_str())
    }
}

// Inverse of the legacy physical-market label only. A CTP Venue has no
// unique exchange; recover that attribute from the instrument identity.
impl TryFrom<Venue> for CtpExchange {
    type Error = UnknownCtpExchange;

    fn try_from(venue: Venue) -> std::result::Result<Self, Self::Error> {
        venue.as_str().parse()
    }
}

/// The execution and market-data access boundary, independent of physical exchange.
#[must_use]
pub fn ctp_venue() -> Venue {
    Venue::from("CTP")
}

impl CtpExchange {
    /// ISO 10383 market identifier used in standardized contract symbols.
    #[must_use]
    pub const fn mic(self) -> &'static str {
        match self {
            Self::Shfe => "XSGE",
            Self::Ine => "XINE",
            Self::Dce => "XDCE",
            Self::Czce => "XZCE",
            Self::Cffex => "CCFX",
            Self::Gfex => "GFEX",
        }
    }

    pub fn from_mic(value: &str) -> Result<Self> {
        match value {
            "XSGE" => Ok(Self::Shfe),
            "XINE" => Ok(Self::Ine),
            "XDCE" => Ok(Self::Dce),
            "XZCE" => Ok(Self::Czce),
            "CCFX" => Ok(Self::Cffex),
            "GFEX" => Ok(Self::Gfex),
            _ => anyhow::bail!("Unknown CTP market MIC {value:?}"),
        }
    }
}

/// Construct the canonical identity using authoritative contract delivery fields.
/// YYMM is an identity component, never derived from the process clock or expiry.
pub fn future_id(
    exchange: CtpExchange,
    product: &str,
    delivery_year: i32,
    delivery_month: i32,
) -> Result<InstrumentId> {
    ensure!(!product.is_empty() && product.bytes().all(|b| b.is_ascii_alphabetic()),
        "Invalid CTP futures product");
    ensure!((1000..=9999).contains(&delivery_year) && (1..=12).contains(&delivery_month),
        "Invalid CTP futures delivery year/month");
    let symbol = Symbol::new_checked(format!(
        "{product}{:02}{delivery_month:02}-{}", delivery_year % 100, exchange.mic()
    ))?;
    Ok(InstrumentId::new(symbol, ctp_venue()))
}

/// Decode the standardized contract and its physical market, not the native symbol.
/// A native symbol must be taken from the authoritative definition (RawSymbol).
pub fn split_future_id(id: &InstrumentId) -> Result<(&str, CtpExchange)> {
    ensure!(id.venue == ctp_venue(), "Not a CTP instrument: {id}");
    let symbol = id.symbol.as_str();
    let (contract, mic) = symbol.rsplit_once('-')
        .ok_or_else(|| anyhow::anyhow!("Missing CTP market MIC: {id}"))?;
    ensure!(contract.is_ascii() && contract.len() > 4, "Invalid CTP futures symbol: {id}");
    let (product, yymm) = contract.split_at(contract.len() - 4);
    ensure!(product.bytes().all(|b| b.is_ascii_alphabetic())
        && yymm.bytes().all(|b| b.is_ascii_digit())
        && (1..=12).contains(&yymm[2..].parse::<u8>()?),
        "Invalid CTP futures symbol: {id}");
    Ok((contract, CtpExchange::from_mic(mic)?))
}

/// Candidate native code for a canonical ordinary futures contract.
/// Callers acquiring definitions must verify it against the returned RawSymbol
/// and delivery fields. Existing contracts must be validated before routing.
pub(crate) fn native_future_symbol(id: &InstrumentId) -> Result<std::borrow::Cow<'_, str>> {
    let (contract, market) = split_future_id(id)?;
    if market == CtpExchange::Czce {
        let (product, yymm) = contract.split_at(contract.len() - 4);
        Ok(std::borrow::Cow::Owned(format!("{product}{}", &yymm[1..])))
    } else {
        Ok(std::borrow::Cow::Borrowed(contract))
    }
}

/// Domestic futures open/close instruction. Not a Nautilus OrderSide or SDK code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Offset {
    Open,
    Close,
    CloseToday,
    CloseYesterday,
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn canonical_future_identity_round_trips_all_markets() {
        for (market, mic) in [
            (CtpExchange::Shfe, "XSGE"), (CtpExchange::Ine, "XINE"),
            (CtpExchange::Dce, "XDCE"), (CtpExchange::Czce, "XZCE"),
            (CtpExchange::Cffex, "CCFX"), (CtpExchange::Gfex, "GFEX"),
        ] {
            let id = future_id(market, "SR", 2027, 1).unwrap();
            assert_eq!(id.to_string(), format!("SR2701-{mic}.CTP"));
            assert_eq!(split_future_id(&id).unwrap(), ("SR2701", market));
        }
    }

    #[test]
    fn invalid_delivery_and_identity_are_rejected() {
        assert!(future_id(CtpExchange::Czce, "SR", 2027, 13).is_err());
        assert!(future_id(CtpExchange::Czce, "SR", 0, 1).is_err());
        for value in ["SR701-XZCE.CTP", "SR2700-XZCE.CTP",
            "SR2701.CZCE", "SR2701-CZCE.CTP", "SR2701.XZCE.CTP"] {
            if let Ok(id) = value.parse::<InstrumentId>() {
                assert!(split_future_id(&id).is_err(), "{value}");
            }
        }
    }
}
