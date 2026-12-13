//! CTP request/response fields, return codes and SDK scalar conversion.

use anyhow::{Result, ensure};
use ctp2rs::v1alpha1::{CThostFtdcReqUserLoginField, CThostFtdcRspInfoField};

use crate::common::credential::CtpCredentials;
pub(super) use crate::common::sdk_decimal;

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
        if self.error_id != 0 {
            return Err(ProtocolError::Response {
                operation: operation.to_owned(),
                request_id: self.request_id,
                error_id: self.error_id,
                last: self.last,
            }.into());
        }
        Ok(())
    }
}

/// Submission return codes and response error IDs are distinct domains.
/// Keep the original facts for recovery decisions; format only on failure.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ProtocolError {
    Submission { operation: String, code: i32 },
    Response { operation: String, request_id: i32, error_id: i32, last: bool },
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Submission { operation, code } => write!(f, "CTP {operation} returned {code}"),
            Self::Response { operation, error_id, .. } => write!(f, "CTP {operation} error {error_id}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

pub(super) fn check_send(code: i32, operation: &str) -> Result<()> {
    if code != 0 {
        return Err(ProtocolError::Submission {
            operation: operation.to_owned(),
            code,
        }.into());
    }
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
    // Allocate the owned wire text once. Valid UTF-8 reuses the byte
    // buffer, instead of allocating a temporary Vec and then a String.
    let end = field.iter().position(|&byte| byte == 0).unwrap_or(field.len());
    let bytes: Vec<u8> = field[..end].iter().map(|&byte| byte as u8).collect();
    let mut text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    };
    text.truncate(text.trim_end().len());
    text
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
    use rust_decimal::Decimal;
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
    fn wire_text_preserves_previous_lossy_and_trim_semantics() {
        for field in [
            &[][..], &[0, 97], &[97, 98], &[32, 97, 32, 0, 98],
            &[-1, 32, 0], &[-30, -128, -125, 0], &[97, 9, 10, 0],
        ] {
            let bytes = field.iter().take_while(|&&byte| byte != 0)
                .map(|&byte| byte as u8).collect::<Vec<_>>();
            let expected = String::from_utf8_lossy(&bytes).trim_end().to_owned();
            assert_eq!(text(field), expected);
        }
    }

    #[test]
    fn immediate_submission_and_terminal_response_are_distinct_facts() {
        assert!(check_send(0, "query").is_ok());
        assert!(check_send(-3, "query").is_err());
        let info = CThostFtdcRspInfoField { ErrorID: 7, ..Default::default() };
        let response = Response::new(Some(&info), 42, true);
        assert_eq!(response.request_id, 42);
        assert!(response.last);
        let error = response.check("query").unwrap_err();
        assert_eq!(error.downcast_ref::<ProtocolError>(), Some(&ProtocolError::Response {
            operation: "query".into(),
            request_id: 42,
            error_id: 7,
            last: true,
        }));
        let error = check_send(-3, "query").unwrap_err();
        assert_eq!(error.downcast_ref::<ProtocolError>(), Some(&ProtocolError::Submission {
            operation: "query".into(),
            code: -3,
        }));

        // Missing response info is compatible with a successful SDK reply;
        // it is not evidence of a matching request or a terminal payload.
        let response = Response::new(None, 42, false);
        assert!(response.check("query").is_ok());
        assert!(!response.last);
    }
}
