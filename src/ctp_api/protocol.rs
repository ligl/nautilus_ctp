//! CTP request/response fields, return codes and SDK scalar conversion.

use anyhow::{Result, ensure};
use ctp2rs::v1alpha1::{CThostFtdcReqUserLoginField, CThostFtdcRspInfoField};
use rust_decimal::Decimal;

use crate::common::credential::CtpCredentials;

#[derive(Debug, Clone, Copy)]
pub(super) struct Response {
    pub(super) request_id: i32,
    pub(super) error_id: i32,
    pub(super) last: bool,
}

impl Response {
    pub(super) fn new(info: Option<&CThostFtdcRspInfoField>, request_id: i32, last: bool) -> Self {
        Self {
            request_id,
            error_id: info.map_or(0, |info| info.ErrorID),
            last,
        }
    }

    pub(super) fn check(self, operation: &str) -> Result<()> {
        ensure!(
            self.error_id == 0,
            "CTP {operation} error {}",
            self.error_id
        );
        Ok(())
    }
}

pub(super) fn check_send(code: i32, operation: &str) -> Result<()> {
    ensure!(code == 0, "CTP {operation} returned {code}");
    Ok(())
}

pub(super) fn put(field: &mut [i8], value: &str, label: &str) -> Result<()> {
    ensure!(
        value.is_ascii() && !value.as_bytes().contains(&0) && value.len() < field.len(),
        "Invalid CTP {label} field"
    );
    field.fill(0);
    for (destination, byte) in field.iter_mut().zip(value.bytes()) {
        *destination = byte as i8;
    }
    Ok(())
}

pub(super) fn text(field: &[i8]) -> String {
    let bytes = field
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect::<Vec<_>>();
    String::from_utf8_lossy(&bytes).trim_end().to_owned()
}

pub(super) fn sdk_decimal(value: f64) -> Option<Decimal> {
    // CTP exposes these fields as doubles and can return DBL_MAX for a missing price.
    if !value.is_finite() || value == f64::MAX || value == -f64::MAX {
        return None;
    }
    value.to_string().parse().ok()
}

pub(super) fn user_login(credentials: &CtpCredentials) -> Result<CThostFtdcReqUserLoginField> {
    let mut request = CThostFtdcReqUserLoginField::default();
    put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
    put(&mut request.UserID, &credentials.user_id, "UserID")?;
    put(
        &mut request.Password,
        credentials.password.expose_secret(),
        "Password",
    )?;
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rstest::rstest]
    fn sdk_price_sentinel_is_missing() {
        assert_eq!(sdk_decimal(f64::MAX), None);
        assert_eq!(sdk_decimal(-f64::MAX), None);
        assert_eq!(sdk_decimal(f64::NAN), None);
        assert_eq!(sdk_decimal(f64::INFINITY), None);
        assert_eq!(sdk_decimal(0.0), Some(Decimal::ZERO));
        assert_eq!(sdk_decimal(0.2), Some(Decimal::new(2, 1)));
    }

    #[test]
    fn request_fields_are_terminated_and_rejected_without_partial_write() {
        let mut field = [7; 4];
        for invalid in ["abcd", "a\0b", "非"] {
            assert!(put(&mut field, invalid, "test").is_err());
            assert_eq!(field, [7; 4]);
        }
        put(&mut field, "abc", "test").unwrap();
        assert_eq!(field, [97, 98, 99, 0]);
        put(&mut field, "a", "test").unwrap();
        assert_eq!(field, [97, 0, 0, 0]);
        assert_eq!(text(&[32, 97, 32, 0, 98]), " a");
    }

    #[test]
    fn immediate_submission_and_terminal_response_are_distinct_facts() {
        assert!(check_send(0, "query").is_ok());
        assert!(check_send(-3, "query").is_err());
        let info = CThostFtdcRspInfoField { ErrorID: 7, ..Default::default() };
        let response = Response::new(Some(&info), 42, true);
        assert_eq!(response.request_id, 42);
        assert!(response.last);
        assert!(response.check("query").is_err());

        // Missing response info is compatible with a successful SDK reply;
        // it is not evidence of a matching request or a terminal payload.
        let response = Response::new(None, 42, false);
        assert!(response.check("query").is_ok());
        assert!(!response.last);
    }
}
